//! Native `WIZ_FRIEND_PROCESS (0x49)` buddy list, stored per character.
//!
//! The 1453 client sends `[0x49, sub, ...]` with `sub` 1 request list, 2 status
//! report, 3 add, 4 remove; names carry a 16-bit length. Replies reuse the same
//! sub-opcodes. Known 1453 server behavior keeps at most 24 friends, only adds a
//! friend who is online, and never pushes presence: the client polls with sub 2.
use crate::{lobby::Lobby, social, world_entry::Session};
use rusqlite::{Connection, params};

/// Most friends one character can keep (known 1453 server `MAX_FRIEND_COUNT`).
pub(crate) const MAX_FRIENDS: usize = 24;
const REQUEST: u8 = 1;
const REPORT: u8 = 2;
const ADD: u8 = 3;
const REMOVE: u8 = 4;
const OK: u8 = 0;
const ERROR: u8 = 1;
/// Add: list full. Remove: name not on the list.
const FULL_OR_MISSING: u8 = 2;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    // Keyed by (account, slot) so character deletion removes the rows.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_friends (
        account TEXT NOT NULL,
        slot INTEGER NOT NULL,
        friend TEXT NOT NULL COLLATE NOCASE,
        added_at INTEGER NOT NULL DEFAULT (strftime('%s','now')),
        PRIMARY KEY(account, slot, friend));",
    )
}

pub(crate) fn list(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT friend FROM character_friends WHERE account=?1 AND slot=?2 ORDER BY added_at, rowid",
    )?
    .query_map(params![account, slot], |r| r.get(0))?
    .collect()
}

/// Reads `u16 length + name`; the name must be a valid character name.
fn read_name(p: &[u8]) -> Option<(&str, &[u8])> {
    let size = u16::from_le_bytes(p.get(..2)?.try_into().ok()?) as usize;
    let text = std::str::from_utf8(p.get(2..2 + size)?).ok()?;
    let valid =
        (1..=20).contains(&size) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    valid.then(|| (text, &p[2 + size..]))
}

/// `(socket id or -1, status)`; status bit 0 online, bit 1 in a party.
fn status(hub: &social::Hub, viewer: u16, name: &str) -> (i16, u8) {
    let online = hub.named(name).filter(|id| {
        hub.players
            .get(id)
            .is_some_and(|p| p.s.entered && hub.identity_visible(viewer, *id))
    });
    match online {
        Some(id) => (id as i16, if hub.party(id).is_some() { 3 } else { 1 }),
        None => (-1, 0),
    }
}

fn entry(packet: &mut Vec<u8>, hub: &social::Hub, viewer: u16, name: &str) {
    let (id, state) = status(hub, viewer, name);
    social::string(packet, name);
    packet.extend(id.to_le_bytes());
    packet.push(state);
}

fn report(lobby: &Lobby, viewer: u16, names: &[String]) -> Vec<u8> {
    let mut packet = vec![0x49, REPORT];
    packet.extend((names.len() as u16).to_le_bytes());
    let hub = lobby.social.lock().unwrap();
    for name in names {
        entry(&mut packet, &hub, viewer, name);
    }
    packet
}

/// Handles one client packet and returns the replies to send.
pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    session: &Session,
    payload: &[u8],
) -> Vec<Vec<u8>> {
    if !session.entered || session.zone_loading {
        return Vec::new();
    }
    let (me, slot) = (session.player_id, session.character.slot);
    match payload {
        [0x49, REQUEST] => {
            let names = list(&lobby.db.lock().unwrap(), account, slot).unwrap_or_default();
            vec![report(lobby, me, &names)]
        }
        [0x49, REPORT, count @ ..] if count.len() >= 2 => {
            let n = u16::from_le_bytes([count[0], count[1]]) as usize;
            let mut rest = &count[2..];
            let mut names = Vec::new();
            if n > MAX_FRIENDS {
                return Vec::new();
            }
            for _ in 0..n {
                let Some((name, tail)) = read_name(rest) else {
                    return Vec::new();
                };
                names.push(name.to_string());
                rest = tail;
            }
            if !rest.is_empty() {
                return Vec::new();
            }
            vec![report(lobby, me, &names)]
        }
        [0x49, sub @ (ADD | REMOVE), rest @ ..] => {
            let Some((name, tail)) = read_name(rest).filter(|(_, tail)| tail.is_empty()) else {
                return Vec::new();
            };
            let _ = tail;
            if *sub == ADD {
                vec![add(lobby, account, session, name)]
            } else {
                vec![remove(lobby, account, session, name)]
            }
        }
        _ => Vec::new(),
    }
}

fn add(lobby: &Lobby, account: &str, session: &Session, name: &str) -> Vec<u8> {
    let mut reply = vec![0x49, ADD, ERROR];
    // The target must be a visible online character other than the sender.
    // Resolve it under the social lock, then release it before the database.
    let target = {
        let hub = lobby.social.lock().unwrap();
        hub.named(name)
            .filter(|id| *id != session.player_id && status(&hub, session.player_id, name).0 >= 0)
            .and_then(|id| hub.players.get(&id).map(|p| p.s.character.name.clone()))
    };
    let Some(target) = target else {
        social::string(&mut reply, name);
        reply.extend((-1i16).to_le_bytes());
        reply.push(0);
        return reply;
    };
    let result = (|| -> rusqlite::Result<u8> {
        let db = lobby.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let slot = session.character.slot;
        let (count, exists): (i64, bool) = tx.query_row(
            "SELECT count(*), coalesce(max(friend=?3),0) FROM character_friends
            WHERE account=?1 AND slot=?2",
            params![account, slot, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if exists {
            return Ok(ERROR);
        }
        if count as usize >= MAX_FRIENDS {
            return Ok(FULL_OR_MISSING);
        }
        tx.execute(
            "INSERT INTO character_friends(account,slot,friend) VALUES(?1,?2,?3)",
            params![account, slot, target],
        )?;
        tx.commit()?;
        Ok(OK)
    })();
    reply[2] = result.unwrap_or_else(|error| {
        tracing::error!(%error, "friend add failed");
        ERROR
    });
    let hub = lobby.social.lock().unwrap();
    entry(&mut reply, &hub, session.player_id, &target);
    reply
}

fn remove(lobby: &Lobby, account: &str, session: &Session, name: &str) -> Vec<u8> {
    let result = lobby.db.lock().unwrap().execute(
        "DELETE FROM character_friends WHERE account=?1 AND slot=?2 AND friend=?3",
        params![account, session.character.slot, name],
    );
    let code = match result {
        Ok(0) => FULL_OR_MISSING,
        Ok(_) => OK,
        Err(error) => {
            tracing::error!(%error, "friend remove failed");
            ERROR
        }
    };
    let mut reply = vec![0x49, REMOVE, code];
    let hub = lobby.social.lock().unwrap();
    entry(&mut reply, &hub, session.player_id, name);
    reply
}

#[cfg(test)]
#[path = "friends_tests.rs"]
mod tests;
