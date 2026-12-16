//! Scroll of Identity: character renaming through the native name dialog.
//!
//! The native client owns the dialog and its texts (`WIZ_NAME_CHANGE` 0x6E:
//! server sub 1 shows it, 2 invalid/taken, 3 success, 4 in a clan; client sub 0
//! sends the name). The scroll has no effect skill, so it cannot be activated
//! from the inventory or hotbar; `/rename` stands in for the missing trigger.
use crate::{characters, inventory, lobby::Lobby, operator_chat, starter, world_entry::Session};
use rusqlite::params;
use std::net::SocketAddr;
use tokio::net::TcpStream;

pub(crate) const SCROLL_OF_IDENTITY: u32 = 800032000;
const SHOW_DIALOG: u8 = 1;
const INVALID_NAME: u8 = 2;
const SUCCESS: u8 = 3;
const IN_CLAN: u8 = 4;

fn owns_scroll(session: &Session) -> bool {
    session
        .inventory
        .iter()
        .any(|item| item.id == SCROLL_OF_IDENTITY && item.count > 0)
}

/// Live event state, monster credit and loot ownership are keyed by the
/// character name, so renaming is limited to towns outside events and the
/// session closes afterwards to rebuild them under the new name.
fn blocked(lobby: &Lobby, session: &Session) -> bool {
    if !session.entered || session.zone_loading || session.skills.hp == 0 {
        return true;
    }
    if !matches!(session.position.zone, 1 | 2 | 21) {
        return true;
    }
    let name = session.character.name.to_ascii_lowercase();
    let hub = lobby.social.lock().unwrap();
    hub.events.gates.bdw.is_some()
        || hub.events.bdw_rooms.contains_key(&name)
        || hub.events.pending.contains(&name)
}

/// `/rename`: opens the native dialog when a scroll is owned and no clan blocks it.
pub(crate) async fn command(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
) {
    let _ = account;
    let reply: Vec<u8> = if blocked(lobby, session) {
        operator_chat::notice(
            b"You can change your name only in a town, outside events and with no event rewards waiting.",
        )
    } else if !owns_scroll(session) {
        operator_chat::notice(b"You need a Name Change Scroll.")
    } else if session.clan.id != 0 {
        vec![0x6e, IN_CLAN]
    } else {
        vec![0x6e, SHOW_DIALOG]
    };
    crate::send_response(sock, peer, &None, &reply, "NAME_CHANGE_DIALOG").await;
}

/// Native request `6E 00 <len:u16> <name>`.
pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) {
    if payload.len() < 4 || payload[1] != 0 || blocked(lobby, session) {
        return;
    }
    let len = usize::from(u16::from_le_bytes([payload[2], payload[3]]));
    if payload.len() != 4 + len {
        return;
    }
    let name = &payload[4..];
    if len == 0 || len > 20 || !characters::valid_name_chars(name) {
        crate::send_response(sock, peer, &None, &[0x6e, INVALID_NAME], "NAME_INVALID").await;
        return;
    }
    if session.clan.id != 0 {
        crate::send_response(sock, peer, &None, &[0x6e, IN_CLAN], "NAME_IN_CLAN").await;
        return;
    }
    if !owns_scroll(session) {
        return;
    }
    let new_name = String::from_utf8_lossy(name).into_owned();
    let result = {
        let db = lobby.db.lock().unwrap();
        change(
            &db,
            account,
            session.character.slot,
            &session.character.name,
            &new_name,
        )
        .and_then(|changed| {
            Ok((
                changed,
                starter::inventory(&db, account, session.character.slot)?,
            ))
        })
    };
    match result {
        Ok((changed, bag)) => {
            session.character.name = new_name.clone();
            session.inventory = bag;
            crate::send_response(
                sock,
                peer,
                &None,
                &inventory::count_packet(&changed),
                "NAME_SCROLL",
            )
            .await;
            crate::send_response(sock, peer, &None, &[0x6e, SUCCESS], "NAME_CHANGED").await;
            lobby.social.lock().unwrap().synchronize(account, session);
            tracing::info!(%peer, name = %new_name, "character renamed");
            // Close the session so name-keyed monster credit, loot ownership
            // and the client's own nameplate rebuild on the next login.
            lobby.request_disconnect(account);
        }
        Err(error) => {
            if !matches!(error, rusqlite::Error::InvalidQuery) {
                tracing::info!(%peer, %error, "rename refused");
            }
            crate::send_response(sock, peer, &None, &[0x6e, INVALID_NAME], "NAME_TAKEN").await;
        }
    }
}

/// Atomically renames the character, repoints friend entries and consumes one scroll.
fn change(
    db: &rusqlite::Connection,
    account: &str,
    slot: u8,
    old: &str,
    new: &str,
) -> rusqlite::Result<Vec<(usize, starter::Item)>> {
    let tx = db.unchecked_transaction()?;
    // Unique (case-insensitive) names are enforced by the table; a clash fails here.
    if old.eq_ignore_ascii_case(new) || crate::bots::name_reserved(new) {
        return Err(rusqlite::Error::StatementChangedRows(0));
    }
    let updated = tx.execute(
        "UPDATE lobby_characters SET name=?3 WHERE account=?1 AND slot=?2 AND name=?4",
        params![account, slot, new, old],
    )?;
    if updated != 1 {
        return Err(rusqlite::Error::StatementChangedRows(updated));
    }
    tx.execute(
        "DELETE FROM character_friends WHERE friend=?1 COLLATE NOCASE",
        [new],
    )?;
    tx.execute(
        "UPDATE character_friends SET friend=?2 WHERE friend=?1 COLLATE NOCASE",
        params![old, new],
    )?;
    let letters: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='character_letters')",
        [],
        |r| r.get(0),
    )?;
    if letters {
        tx.execute(
            "UPDATE character_letters SET sender=?3 WHERE sender_account=?1 AND sender_slot=?2",
            params![account, slot, new],
        )?;
    }
    let changed = inventory::consume(&tx, account, slot, SCROLL_OF_IDENTITY, 1)?;
    tx.commit()?;
    crate::bots::note_character_name(new);
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};

    async fn pair() -> (TcpStream, TcpStream, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, peer) = listener.accept().await.unwrap();
        (server, client, peer)
    }

    async fn frames(client: &mut TcpStream, count: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for _ in 0..count {
            let mut header = [0; 4];
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                client.read_exact(&mut header),
            )
            .await
            .unwrap()
            .unwrap();
            let len = usize::from(u16::from_le_bytes([header[2], header[3]]));
            let mut body = vec![0; len + 2];
            client.read_exact(&mut body).await.unwrap();
            body.truncate(len);
            out.push(body);
        }
        out
    }

    fn request(name: &str) -> Vec<u8> {
        let mut p = vec![0x6e, 0];
        p.extend((name.len() as u16).to_le_bytes());
        p.extend(name.as_bytes());
        p
    }

    fn give_scrolls(lobby: &Lobby, s: &mut Session, count: u16) {
        let db = lobby.db.lock().unwrap();
        db.execute(
            "DELETE FROM character_inventory WHERE account='test' AND slot=0",
            [],
        )
        .unwrap();
        if count > 0 {
            db.execute(
                "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,?1,1,?2)",
                params![SCROLL_OF_IDENTITY, count],
            )
            .unwrap();
        }
        s.inventory = starter::inventory(&db, "test", 0).unwrap();
    }

    fn stored_name(lobby: &Lobby) -> String {
        lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT name FROM lobby_characters WHERE account='test' AND slot=0",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn scroll_renames_atomically_with_validation() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let (mut server, mut client, peer) = pair().await;
        let me = s.player_id;
        lobby.social.lock().unwrap().synchronize("test", &s);
        {
            let db = lobby.db.lock().unwrap();
            db.execute("CREATE TABLE IF NOT EXISTS character_friends (account TEXT NOT NULL, slot INTEGER NOT NULL, friend TEXT NOT NULL COLLATE NOCASE, added_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(account,slot,friend))", []).unwrap();
            db.execute(
                "INSERT INTO character_friends VALUES('other',0,'servicetest',0)",
                [],
            )
            .unwrap();
        }

        // No scroll: dialog refused, request ignored, nothing changes.
        give_scrolls(&lobby, &mut s, 0);
        command(&mut server, peer, &lobby, "test", &mut s).await;
        assert_eq!(frames(&mut client, 1).await[0][0], 0x10);
        handle(
            &mut server,
            peer,
            &lobby,
            "test",
            &mut s,
            &request("NewName"),
        )
        .await;
        assert_eq!(stored_name(&lobby), "ServiceTest");

        // Owned scroll opens the native dialog; clan membership blocks it.
        give_scrolls(&lobby, &mut s, 2);
        command(&mut server, peer, &lobby, "test", &mut s).await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 1]);
        s.clan.id = 7;
        command(&mut server, peer, &lobby, "test", &mut s).await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 4]);
        handle(
            &mut server,
            peer,
            &lobby,
            "test",
            &mut s,
            &request("NewName"),
        )
        .await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 4]);
        s.clan.id = 0;

        // Invalid characters, empty and over-long names are rejected without cost.
        for bad in ["Bad Name", "Bad-Name", &"x".repeat(21)] {
            handle(&mut server, peer, &lobby, "test", &mut s, &request(bad)).await;
            assert_eq!(frames(&mut client, 1).await[0], [0x6e, 2]);
        }
        handle(&mut server, peer, &lobby, "test", &mut s, &[0x6e, 0, 0, 0]).await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 2]);
        assert_eq!(s.inventory[0].count, 2);

        // A name used by another character (any case) is refused without cost.
        {
            let mut db = lobby.db.lock().unwrap();
            characters::create(
                &mut db,
                "test",
                &characters::Character {
                    slot: 1,
                    name: "Taken".into(),
                    race: 2,
                    class: 108,
                    face: 0,
                    hair: 0,
                    stats: [60, 150, 255, 50, 50],
                },
            )
            .unwrap();
        }
        handle(&mut server, peer, &lobby, "test", &mut s, &request("tAKEN")).await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 2]);
        assert_eq!(
            (s.inventory[0].count, stored_name(&lobby)),
            (2, "ServiceTest".into())
        );

        // A name a server-only bot uses (any case) is refused without cost.
        crate::bots::reserve("BotHeld");
        handle(
            &mut server,
            peer,
            &lobby,
            "test",
            &mut s,
            &request("boTHELD"),
        )
        .await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 2]);
        assert_eq!(
            (s.inventory[0].count, stored_name(&lobby)),
            (2, "ServiceTest".into())
        );

        // Success consumes exactly one scroll, persists, repoints friends and updates the hub.
        handle(
            &mut server,
            peer,
            &lobby,
            "test",
            &mut s,
            &request("NewName"),
        )
        .await;
        let replies = frames(&mut client, 2).await;
        assert_eq!(replies[0][0], 0x3d);
        assert_eq!(replies[1], [0x6e, 3]);
        assert_eq!(s.character.name, "NewName");
        assert_eq!(stored_name(&lobby), "NewName");
        assert_eq!(s.inventory[0].count, 1);
        {
            let db = lobby.db.lock().unwrap();
            assert_eq!(starter::inventory(&db, "test", 0).unwrap()[0].count, 1);
            let friend: String = db
                .query_row("SELECT friend FROM character_friends", [], |r| r.get(0))
                .unwrap();
            assert_eq!(friend, "NewName");
        }
        assert_eq!(
            lobby.social.lock().unwrap().players[&me].s.character.name,
            "NewName"
        );

        // Replaying the request with the same name is a clash; the last scroll stays.
        handle(
            &mut server,
            peer,
            &lobby,
            "test",
            &mut s,
            &request("NewName"),
        )
        .await;
        assert_eq!(frames(&mut client, 1).await[0], [0x6e, 2]);
        assert_eq!(s.inventory[0].count, 1);
    }

    #[tokio::test]
    async fn rename_is_visible_to_observers_as_a_reentry() {
        let Some((lobby, s)) = crate::world_service_tests::setup() else {
            return;
        };
        let mut renamed = s.clone();
        renamed.character.name = "Other".into();
        let mut hub = crate::social::Hub::default();
        hub.synchronize("test", &s);
        let before = hub.user_in(s.player_id);
        hub.synchronize("test", &renamed);
        let after = hub.user_in(s.player_id);
        assert_ne!(before, after);
        assert_eq!(&after[5..5 + 5], b"Other");
        drop(lobby);
    }
}
