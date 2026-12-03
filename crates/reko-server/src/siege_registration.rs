//! Castle Siege War registration at the Moradon siege NPC (Arendil), the
//! native `WIZ_SIEGE (0x6D)` sub-opcode 3 dialogs.
//!
//! Native client protocol (decoded from the client, not the 1453 server, which
//! never answers these requests): the NPC opens the menu with `[6D,3,7]`. The
//! petition dialog sends `[6D,3,1,1]` to apply and `[6D,3,4]` / `[6D,3,5]` to
//! read the challenger and defender lists. Replies are `[6D,3,kind,code:i16,..]`
//! with `1` as success and `-5..-1` selecting texts 10210-10213 and 1702
//! (no clan, closed, not chief, castle owner, too few Coins). A type 4 reply
//! also opens the petition window, so the menu's second button (`[6D,3,3]`)
//! answers with it. Only registered clans (not the owner or its alliance) may damage the
//! Center Artifact; the list resets when the siege ends.

use crate::{events, lobby::Lobby, world_entry::Session};
use chrono::Weekday;
use rusqlite::{Connection, OptionalExtension, params};

/// Registration fee shown by the native petition dialog.
pub(crate) const FEE: u32 = 1_000_000;
/// "Take challenges from 20 Knights" (native dialog text).
const MAX_CLANS: i64 = 20;
const NO_CLAN: i16 = -5;
const CLOSED: i16 = -4;
const NOT_CHIEF: i16 = -3;
const OWNER: i16 = -2;
const NO_COINS: i16 = -1;
/// Native weekday numbering: Sunday is 1.
const SUNDAY: u8 = 1;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS castle_siege_registration (
        clan_id INTEGER PRIMARY KEY REFERENCES clans(id) ON DELETE CASCADE,
        registered TEXT NOT NULL,
        fee INTEGER NOT NULL);",
    )
}

/// Registered clan IDs, in registration order.
pub(crate) fn registered(db: &Connection) -> Vec<u16> {
    db.prepare("SELECT clan_id FROM castle_siege_registration ORDER BY rowid")
        .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
        .unwrap_or_default()
}

/// Clears the list after a siege (or an operator stop).
pub(crate) fn reset(db: &Connection) {
    if let Err(error) = db.execute("DELETE FROM castle_siege_registration", []) {
        tracing::warn!(%error, "siege registration reset failed");
    }
}

/// Applications are open Monday to Saturday; Sunday is the siege day.
fn open_day(weekday: Weekday) -> bool {
    weekday != Weekday::Sun
}

fn is_arendil(lobby: &Lobby, s: &Session, id: Option<u16>) -> bool {
    lobby
        .merchants
        .iter()
        .find(|m| Some(m.id) == id)
        .is_some_and(|m| m.kind == 44 && m.zone() == events::MORADON && m.nearby(s))
}

/// Opens the native Arendil menu.
pub(crate) fn open(lobby: &Lobby, s: &mut Session, npc: u16) -> Option<Vec<u8>> {
    s.merchant = None;
    if !is_arendil(lobby, s, Some(npc)) {
        return None;
    }
    s.merchant = Some(npc);
    Some(vec![0x6d, 3, 7])
}

fn entry(out: &mut Vec<u8>, name: &str, nation: u8, members: i64) {
    let bytes: Vec<u8> = name.chars().take(255).map(|c| c as u8).collect();
    out.push(bytes.len() as u8);
    out.extend(bytes);
    out.push(nation);
    out.push(members.clamp(0, 255) as u8);
}

fn clan_rows(db: &Connection, owner_only: bool) -> Vec<(String, u8, i64)> {
    let sql = if owner_only {
        "SELECT c.name,c.nation,(SELECT COUNT(*) FROM clan_members m WHERE m.clan_id=c.id)
         FROM castle_siege_owner o JOIN clans c ON c.id=o.clan_id WHERE o.castle=1"
    } else {
        "SELECT c.name,c.nation,(SELECT COUNT(*) FROM clan_members m WHERE m.clan_id=c.id)
         FROM castle_siege_registration r JOIN clans c ON c.id=r.clan_id ORDER BY r.rowid"
    };
    db.prepare(sql)
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })
        .unwrap_or_default()
}

fn challengers(db: &Connection) -> Vec<u8> {
    let rows = clan_rows(db, false);
    let mut p = vec![0x6d, 3, 4, 1, 0, rows.len() as u8];
    for (name, nation, members) in &rows {
        entry(&mut p, name, *nation, *members);
    }
    // Signed-up total, clans chosen, fee, then the registration period
    // (Monday 00:00 until Saturday 24:00; the end time is fixed by the client).
    p.extend([rows.len() as u8, 1]);
    p.extend(FEE.to_le_bytes());
    p.extend([SUNDAY + 1, 0, 0, SUNDAY + 6]);
    p
}

fn defenders(db: &Connection) -> Vec<u8> {
    let rows = clan_rows(db, true);
    let mut p = vec![0x6d, 3, 5, 1, 0, rows.len() as u8];
    for (name, nation, members) in &rows {
        entry(&mut p, name, *nation, *members);
    }
    p
}

/// `[kind(2), code, count, (war, day, hour, minute)..]`: one Sunday siege.
fn schedule(db: &Connection) -> Vec<u8> {
    let (hour, minute) = db
        .query_row(
            "SELECT json_extract(data,'$.time'),json_extract(data,'$.countdown_minutes')
             FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' AND rule_id=5",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
        )
        .ok()
        .and_then(|(time, countdown)| {
            let (h, m) = time.split_once(':')?;
            let total = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()? + countdown?;
            Some(((total / 60) % 24, total % 60))
        })
        .unwrap_or((20, 0));
    vec![0x6d, 3, 2, 1, 0, 1, 1, SUNDAY, hour as u8, minute as u8]
}

fn apply(lobby: &Lobby, account: &str, s: &mut Session, weekday: Weekday) -> (i16, Vec<u8>) {
    let slot = s.character.slot;
    let db = lobby.db.lock().unwrap();
    let fail = |code| (code, Vec::new());
    let Ok(tx) = db.unchecked_transaction() else {
        return fail(CLOSED);
    };
    let member: Option<(u16, i64)> = tx
        .query_row(
            "SELECT clan_id,fame FROM clan_members WHERE account=?1 AND slot=?2",
            params![account, slot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap_or(None);
    let Some((clan, fame)) = member else {
        return fail(NO_CLAN);
    };
    if fame != 1 {
        return fail(NOT_CHIEF);
    }
    let owner = tx
        .query_row(
            "SELECT 1 FROM castle_siege_owner o WHERE o.castle=1 AND (o.clan_id=?1
             OR o.clan_id IN (SELECT alliance_id FROM clan_alliance_members WHERE clan_id=?1))",
            [clan],
            |_| Ok(()),
        )
        .optional()
        .unwrap_or(None)
        .is_some();
    if owner {
        return fail(OWNER);
    }
    let listed: i64 = tx
        .query_row("SELECT COUNT(*) FROM castle_siege_registration", [], |r| {
            r.get(0)
        })
        .unwrap_or(MAX_CLANS);
    let already = registered(&tx).contains(&clan);
    if !open_day(weekday) || already || listed >= MAX_CLANS {
        return fail(CLOSED);
    }
    let Ok(coins) = crate::starter::coins(&tx, account, slot) else {
        return fail(CLOSED);
    };
    if coins < FEE {
        return fail(NO_COINS);
    }
    let paid = tx.execute(
        "UPDATE character_wallets SET coins=coins-?3 WHERE account=?1 AND slot=?2 AND coins>=?3",
        params![account, slot, FEE],
    );
    let listed = tx.execute(
        "INSERT INTO castle_siege_registration(clan_id,registered,fee) VALUES(?1,?2,?3)",
        params![clan, chrono::Local::now().to_rfc3339(), FEE],
    );
    if paid != Ok(1) || listed.is_err() || tx.commit().is_err() {
        return fail(CLOSED);
    }
    let before = s.coins;
    s.coins = coins - FEE;
    tracing::info!(account, clan, fee = FEE, "castle siege registration");
    (1, crate::wallet::change(before, s.coins))
}

/// Handles the Arendil requests (`payload[1] == 3`). `weekday` is today's local day.
pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    payload: &[u8],
    weekday: Weekday,
) -> Vec<Vec<u8>> {
    if !(s.entered && s.skills.hp > 0 && is_arendil(lobby, s, s.merchant)) {
        return Vec::new();
    }
    let (Some(&kind), len) = (payload.get(2), payload.len()) else {
        return Vec::new();
    };
    match (kind, len) {
        (2, 3) => vec![schedule(&lobby.db.lock().unwrap())],
        (3 | 4, 3) => vec![challengers(&lobby.db.lock().unwrap())],
        (5, 3) => vec![defenders(&lobby.db.lock().unwrap())],
        (1, 4) if payload[3] == 1 => {
            let (code, wallet) = apply(lobby, account, s, weekday);
            let mut out = Vec::new();
            if !wallet.is_empty() {
                out.push(wallet);
            }
            let mut reply = vec![0x6d, 3, 1];
            reply.extend(code.to_le_bytes());
            out.push(reply);
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{movement::Position, population::Spawn, shops, social::tests};

    fn arendil(position: Position) -> shops::Merchant {
        shops::merchant(Spawn {
            id: 12208,
            monster: false,
            position,
            prototype: 521,
            appearance: 100,
            name: "[CastleSiege Warfare]Arendil".into(),
            kind: 44,
            group: 0,
            nation: 3,
            level: 50,
            size: 100,
            weapons: [0; 2],
            direction: 0,
            bounds: [0; 4],
            route: None,
            hp: 1,
            armor: 0,
            resistance: [0; 6],
            respawn_ms: 0,
            regen_type: 0,
            move_type: 0,
        })
    }

    fn setup() -> (Lobby, Session) {
        let mut lobby = tests::lobby();
        let mut chief = tests::player(&lobby, "Chief", 1, 80);
        chief.position = Position {
            zone: events::MORADON,
            x: 3750,
            z: 3180,
            y: 0,
        };
        lobby.merchants.push(arendil(chief.position));
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO clans VALUES(4,'Keepers',1);
                 INSERT INTO clans VALUES(5,'Raiders',1);
                 INSERT INTO clan_members VALUES('Chief',0,5,1);",
            )
            .unwrap();
        (lobby, chief)
    }

    fn give(lobby: &Lobby, s: &mut Session, coins: u32) {
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                params!["Chief", 0, coins],
            )
            .unwrap();
        s.coins = coins;
    }

    fn code(reply: &[Vec<u8>]) -> Vec<u8> {
        reply.last().unwrap()[3..5].to_vec()
    }

    #[test]
    fn menu_opens_only_near_arendil() {
        let (lobby, mut chief) = setup();
        assert_eq!(open(&lobby, &mut chief, 12208), Some(vec![0x6d, 3, 7]));
        assert_eq!(chief.merchant, Some(12208));
        chief.position.x += 500;
        assert!(open(&lobby, &mut chief, 12208).is_none());
        assert!(chief.merchant.is_none());
        assert!(process(&lobby, "Chief", &mut chief, &[0x6d, 3, 4], Weekday::Mon).is_empty());
    }

    #[test]
    fn chief_registers_once_pays_the_fee_and_the_list_resets() {
        let (lobby, mut chief) = setup();
        open(&lobby, &mut chief, 12208).unwrap();
        let apply =
            |lobby: &Lobby, s: &mut Session, day| process(lobby, "Chief", s, &[0x6d, 3, 1, 1], day);
        give(&lobby, &mut chief, FEE - 1);
        assert_eq!(
            code(&apply(&lobby, &mut chief, Weekday::Mon)),
            (-1i16).to_le_bytes()
        );
        give(&lobby, &mut chief, FEE + 5);
        // Sunday is the siege day: closed, nothing charged.
        assert_eq!(
            code(&apply(&lobby, &mut chief, Weekday::Sun)),
            (-4i16).to_le_bytes()
        );
        assert_eq!(chief.coins, FEE + 5);
        let reply = apply(&lobby, &mut chief, Weekday::Wed);
        assert_eq!(reply.len(), 2, "wallet change and result");
        assert_eq!(reply[0], crate::wallet::change(FEE + 5, 5));
        assert_eq!(reply[1], vec![0x6d, 3, 1, 1, 0]);
        assert_eq!(chief.coins, 5);
        assert_eq!(registered(&lobby.db.lock().unwrap()), vec![5]);
        // A repeat is refused without a second charge.
        give(&lobby, &mut chief, FEE);
        assert_eq!(
            code(&apply(&lobby, &mut chief, Weekday::Wed)),
            (-4i16).to_le_bytes()
        );
        assert_eq!(chief.coins, FEE);
        // The native list shows the clan: name, nation, members, then totals.
        let list = &process(&lobby, "Chief", &mut chief, &[0x6d, 3, 4], Weekday::Wed)[0];
        let mut expected = vec![0x6d, 3, 4, 1, 0, 1, 7];
        expected.extend(b"Raiders");
        expected.extend([1, 1, 1, 1]);
        expected.extend(FEE.to_le_bytes());
        expected.extend([2, 0, 0, 7]);
        assert_eq!(list, &expected);
        assert_eq!(
            process(&lobby, "Chief", &mut chief, &[0x6d, 3, 3], Weekday::Wed)[0],
            expected
        );
        reset(&lobby.db.lock().unwrap());
        assert!(registered(&lobby.db.lock().unwrap()).is_empty());
    }

    #[test]
    fn only_clan_chiefs_that_do_not_own_the_castle_may_apply() {
        let (lobby, mut chief) = setup();
        open(&lobby, &mut chief, 12208).unwrap();
        give(&lobby, &mut chief, FEE);
        let db = |sql: &str| lobby.db.lock().unwrap().execute_batch(sql).unwrap();
        let apply =
            |s: &mut Session| code(&process(&lobby, "Chief", s, &[0x6d, 3, 1, 1], Weekday::Tue));
        db("UPDATE clan_members SET fame=2 WHERE account='Chief'");
        assert_eq!(apply(&mut chief), (-3i16).to_le_bytes());
        db(
            "UPDATE clan_members SET fame=1 WHERE account='Chief'; INSERT INTO castle_siege_owner VALUES(1,5,'t')",
        );
        assert_eq!(apply(&mut chief), (-2i16).to_le_bytes());
        db("DELETE FROM clan_members WHERE account='Chief'");
        assert_eq!(apply(&mut chief), (-5i16).to_le_bytes());
        assert_eq!(chief.coins, FEE);
        assert!(registered(&lobby.db.lock().unwrap()).is_empty());
        // Malformed requests are ignored.
        assert!(process(&lobby, "Chief", &mut chief, &[0x6d, 3, 1, 0], Weekday::Tue).is_empty());
        assert!(process(&lobby, "Chief", &mut chief, &[0x6d, 3, 1], Weekday::Tue).is_empty());
    }

    #[test]
    fn a_clan_allied_with_the_castle_owner_may_not_apply() {
        let (lobby, mut chief) = setup();
        open(&lobby, &mut chief, 12208).unwrap();
        give(&lobby, &mut chief, FEE);
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO castle_siege_owner VALUES(1,4,'t');
                 INSERT INTO clan_alliances VALUES(4);
                 INSERT INTO clan_alliance_members VALUES(4,4,0),(5,4,1);",
            )
            .unwrap();
        let reply = process(&lobby, "Chief", &mut chief, &[0x6d, 3, 1, 1], Weekday::Tue);
        assert_eq!(code(&reply), (-2i16).to_le_bytes());
        assert_eq!(chief.coins, FEE);
        assert!(registered(&lobby.db.lock().unwrap()).is_empty());
        lobby
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM clan_alliance_members WHERE clan_id=5", [])
            .unwrap();
        let reply = process(&lobby, "Chief", &mut chief, &[0x6d, 3, 1, 1], Weekday::Tue);
        assert_eq!(code(&reply), 1i16.to_le_bytes());
    }

    #[test]
    fn schedule_and_defender_views_follow_the_native_layouts() {
        let (lobby, mut chief) = setup();
        open(&lobby, &mut chief, 12208).unwrap();
        let schedule = &process(&lobby, "Chief", &mut chief, &[0x6d, 3, 2], Weekday::Tue)[0];
        assert_eq!(schedule[..8], [0x6d, 3, 2, 1, 0, 1, 1, 1]);
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch("INSERT INTO castle_siege_owner VALUES(1,4,'t')")
            .unwrap();
        let defenders = &process(&lobby, "Chief", &mut chief, &[0x6d, 3, 5], Weekday::Tue)[0];
        let mut expected = vec![0x6d, 3, 5, 1, 0, 1, 7];
        expected.extend(b"Keepers");
        expected.extend([1, 0]);
        assert_eq!(defenders, &expected);
    }
}
