//! Persisted unspent attribute points and authoritative one-point allocation.

use crate::{characters::Character, lobby::Lobby, skills, world_entry::Session};
use rusqlite::{Connection, params};
use std::net::SocketAddr;
use tokio::net::TcpStream;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_stat_points (
        account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
        remaining INTEGER NOT NULL CHECK(remaining BETWEEN 0 AND 65535),
        PRIMARY KEY(account,slot),
        FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);",
    )
}

pub(crate) fn load(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<u16> {
    db.query_row("SELECT COALESCE((SELECT remaining FROM character_stat_points WHERE account=?1 AND slot=?2),0)", params![account,slot], |row| row.get(0))
}

fn allocate(
    db: &Connection,
    account: &str,
    character: &Character,
    kind: u8,
    amount: i16,
) -> rusqlite::Result<Option<(Character, u16)>> {
    if !(1..=5).contains(&kind) || amount != 1 {
        return Ok(None);
    }
    let tx = db.unchecked_transaction()?;
    let remaining = load(&tx, account, character.slot)?;
    let stats: Vec<u8> = tx.query_row(
        "SELECT stats FROM lobby_characters WHERE account=?1 AND slot=?2",
        params![account, character.slot],
        |row| row.get(0),
    )?;
    let mut next = character.clone();
    next.stats = stats
        .try_into()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let stat = &mut next.stats[usize::from(kind - 1)];
    if remaining == 0 || *stat == 255 {
        return Ok(None);
    }
    *stat += 1;
    tx.execute(
        "UPDATE lobby_characters SET stats=?3 WHERE account=?1 AND slot=?2",
        params![account, character.slot, next.stats.as_slice()],
    )?;
    tx.execute(
        "UPDATE character_stat_points SET remaining=remaining-1 WHERE account=?1 AND slot=?2",
        params![account, character.slot],
    )?;
    tx.commit()?;
    Ok(Some((next, remaining - 1)))
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) {
    if payload.len() != 4 || !session.entered || session.skills.hp == 0 {
        return;
    }
    let Some(catalog) = lobby.combat.as_ref() else {
        return;
    };
    let result = allocate(
        &lobby.db.lock().unwrap(),
        account,
        &session.character,
        payload[1],
        i16::from_le_bytes([payload[2], payload[3]]),
    );
    match result {
        Ok(Some((character, remaining))) => {
            let current = (session.skills.hp, session.skills.mana);
            session.character = character;
            session.stat_points = remaining;
            let Ok(mut base) =
                catalog.calculate(&session.character, &session.progress, &session.equipment)
            else {
                return;
            };
            base.weight = base
                .weight
                .saturating_add(catalog.bag_weight(&session.inventory));
            session.base_combat = base;
            crate::utility::refresh(session, lobby.skills.as_ref(), lobby.combat.as_ref());
            session
                .skills
                .set_limits(session.combat.hp, session.combat.mp);
            session.skills.hp = current.0.min(session.skills.max_hp);
            session.skills.mana = current.1.min(session.skills.max_mana);
            if skills::save(
                &lobby.db.lock().unwrap(),
                account,
                session.character.slot,
                &session.skills,
            )
            .is_err()
            {
                return;
            }
            let mut packet = vec![0x28, payload[1]];
            for value in [
                u16::from(session.character.stats[usize::from(payload[1] - 1)]),
                session.skills.max_hp,
                session.skills.max_mana,
                session.combat.attack,
                session.combat.max_weight,
            ] {
                packet.extend(value.to_le_bytes());
            }
            super::send_response(sock, peer, &None, &packet, "STAT_POINT").await;
            super::send_response(
                sock,
                peer,
                &None,
                &session.skills.hp_packet(0),
                "STAT_POINT_HEALTH",
            )
            .await;
            super::send_response(
                sock,
                peer,
                &None,
                &session.skills.mana_packet(),
                "STAT_POINT_MANA",
            )
            .await;
        }
        Ok(None) => tracing::info!(%peer,"stat allocation refused"),
        Err(error) => tracing::error!(%peer,%error,"stat allocation failed"),
    }
}

/// `WIZ_CLASS_CHANGE (0x34)` subcodes of the native stat/skill reset window.
const RESET_STATS: u8 = 3;
const RESET_SKILLS: u8 = 4;
const RESET_FEE: u8 = 5;

/// Known 1453 reset fee, shared by both resets: `(level * 2) ^ 3.4` in single
/// precision, 40 percent below level 30 and 150 percent from level 60. The
/// optional 1453 war discounts are not configured in RE-KO.
pub(crate) fn reset_fee(level: u8) -> u32 {
    let money = ((f64::from(level) * 2.0).powf(3.4) as f32) as u32;
    let scale = match level {
        0..30 => 0.4f32,
        60.. => 1.5,
        _ => return money,
    };
    (money as f32 * scale) as u32
}

/// Unspent points after a stat reset: the 10 creation points, 3 per level
/// through 60 and 5 per level afterwards.
pub(crate) fn stat_budget(level: u8) -> u16 {
    10 + 3 * u16::from(level.saturating_sub(1)) + 2 * u16::from(level.saturating_sub(60))
}

#[derive(Debug, PartialEq, Eq)]
enum Reset {
    Stats {
        stats: [u8; 5],
        points: u16,
        coins: u32,
    },
    Skills {
        points: [u8; 9],
        coins: u32,
    },
}

/// Applies one paid reset inside the caller's transaction. Returns the fee and
/// either the new state or the native refusal code: 0 not enough Noah (or
/// level below 10 for skills), 2 nothing to reset, 4 items still equipped.
fn apply(
    tx: &Connection,
    account: &str,
    slot: u8,
    rules: &crate::characters::CreationRules,
    kind: u8,
) -> anyhow::Result<(u32, Result<Reset, u8>)> {
    let mut progress = crate::progress::load(tx, account, slot)?;
    let fee = reset_fee(progress.level);
    let coins = crate::starter::coins(tx, account, slot)?;
    let reset = if kind == RESET_STATS {
        let (race, class, stats): (u8, u16, Vec<u8>) = tx.query_row(
            "SELECT race,class,stats FROM lobby_characters WHERE account=?1 AND slot=?2",
            params![account, slot],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let total: u16 = stats.iter().map(|v| u16::from(*v)).sum();
        let base = rules.base_stats(race, class);
        if crate::starter::equipment(tx, account, slot)?
            .iter()
            .any(|item| item.id != 0)
        {
            return Ok((fee, Err(4)));
        }
        let Some(base) = base else {
            return Ok((fee, Err(0)));
        };
        if total == base.iter().map(|v| u16::from(*v)).sum::<u16>() {
            return Ok((fee, Err(2)));
        }
        if coins < fee {
            return Ok((fee, Err(0)));
        }
        let points = stat_budget(progress.level);
        tx.execute(
            "UPDATE lobby_characters SET stats=?3 WHERE account=?1 AND slot=?2",
            params![account, slot, base.as_slice()],
        )?;
        tx.execute(
            "INSERT INTO character_stat_points VALUES(?1,?2,?3) ON CONFLICT(account,slot) DO UPDATE SET remaining=excluded.remaining",
            params![account, slot, points],
        )?;
        Reset::Stats {
            stats: base,
            points,
            coins: coins - fee,
        }
    } else {
        if progress.level < 10 {
            return Ok((fee, Err(0)));
        }
        if progress.points[1..].iter().all(|v| *v == 0) {
            return Ok((fee, Err(2)));
        }
        if coins < fee {
            return Ok((fee, Err(0)));
        }
        progress.points = [0; 9];
        progress.points[0] = (progress.level - 9) * 2;
        crate::progress::save(tx, account, slot, &progress)?;
        Reset::Skills {
            points: progress.points,
            coins: coins - fee,
        }
    };
    anyhow::ensure!(
        tx.execute(
            "UPDATE character_wallets SET coins=coins-?3 WHERE account=?1 AND slot=?2 AND coins>=?3",
            params![account, slot, fee],
        )? == 1,
        "reset fee was not charged"
    );
    Ok((fee, Ok(reset)))
}

/// Commits a reset together with the recomputed HP/MP limits.
fn commit(
    lobby: &Lobby,
    account: &str,
    session: &Session,
    kind: u8,
) -> anyhow::Result<(u32, Result<Session, u8>)> {
    let catalog = lobby
        .combat
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("item catalog unavailable"))?;
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction()?;
    let slot = session.character.slot;
    let (fee, outcome) = apply(&tx, account, slot, &lobby.rules, kind)?;
    let reset = match outcome {
        Ok(reset) => reset,
        Err(code) => return Ok((fee, Err(code))),
    };
    let mut next = session.clone();
    match reset {
        Reset::Stats {
            stats,
            points,
            coins,
        } => {
            next.character.stats = stats;
            next.stat_points = points;
            next.coins = coins;
        }
        Reset::Skills { points, coins } => {
            next.progress.points = points;
            next.coins = coins;
        }
    }
    crate::durability::refresh(&mut next, catalog, lobby.skills.as_ref());
    next.skills.set_limits(next.combat.hp, next.combat.mp);
    skills::save_in(&tx, account, slot, &next.skills)?;
    tx.commit()?;
    Ok((fee, Ok(next)))
}

/// Native reset window requests (`34 05 type`, `34 03`, `34 04`). The window
/// must have been opened by an NPC script that is still within reach.
pub(crate) async fn reset(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) {
    let kind = match payload {
        [_, RESET_FEE, 1 | 2] => RESET_FEE,
        [_, kind @ (RESET_STATS | RESET_SKILLS)] => *kind,
        _ => return,
    };
    let offered = session.point_reset.is_some_and(|id| {
        lobby
            .merchants
            .iter()
            .any(|m| m.id == id && m.nearby(session))
    });
    if !session.entered || session.zone_loading || session.skills.hp == 0 || !offered {
        tracing::info!(%peer, kind, "point reset request outside an NPC reset window");
        return;
    }
    if kind == RESET_FEE {
        let mut packet = vec![0x34, RESET_FEE];
        packet.extend(reset_fee(session.progress.level).to_le_bytes());
        super::send_response(sock, peer, &None, &packet, "POINT_RESET_FEE").await;
        return;
    }
    let (fee, next) = match commit(lobby, account, session, kind) {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(%peer, %error, kind, "point reset failed");
            return;
        }
    };
    let next = match next {
        Ok(next) => next,
        Err(code) => {
            tracing::info!(%peer, kind, code, fee, "point reset refused");
            let mut packet = vec![0x34, kind, code];
            packet.extend(fee.to_le_bytes());
            super::send_response(sock, peer, &None, &packet, "POINT_RESET_REFUSED").await;
            return;
        }
    };
    session.character.stats = next.character.stats;
    session.stat_points = next.stat_points;
    session.coins = next.coins;
    session.progress = next.progress;
    session.base_combat = next.base_combat;
    session.combat = next.combat;
    session.skills = next.skills;
    let mut packet = vec![0x34, kind, 1];
    packet.extend(session.coins.to_le_bytes());
    if kind == RESET_STATS {
        for value in session.character.stats.map(u16::from).into_iter().chain([
            session.skills.max_hp,
            session.skills.max_mana,
            session.combat.attack,
            session.combat.max_weight,
            session.stat_points,
        ]) {
            packet.extend(value.to_le_bytes());
        }
    } else {
        packet.push(session.progress.points[0]);
    }
    tracing::info!(%peer, kind, fee, coins = session.coins, "point reset committed");
    super::send_response(sock, peer, &None, &packet, "POINT_RESET").await;
    for (packet, label) in [
        (
            crate::inventory::attributes(&session.combat, 2),
            "POINT_RESET_ATTRIBUTES",
        ),
        (session.skills.hp_packet(0), "POINT_RESET_HP"),
        (session.skills.mana_packet(), "POINT_RESET_MP"),
    ] {
        super::send_response(sock, peer, &None, &packet, label).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allocation_preserves_budget_and_rejects_negative_or_overflow() {
        let db = Connection::open_in_memory().unwrap();
        crate::characters::initialize(&db).unwrap();
        initialize(&db).unwrap();
        crate::characters::ensure_account(&db, "test").unwrap();
        crate::characters::set_nation(&db, "test", 1).unwrap();
        let c = Character {
            slot: 0,
            name: "Warrior".into(),
            race: 1,
            class: 106,
            face: 0,
            hair: 0,
            stats: [254, 65, 60, 50, 50],
        };
        db.execute(
            "INSERT INTO lobby_characters VALUES ('test',0,'Warrior',1,106,0,0,?1)",
            [c.stats.as_slice()],
        )
        .unwrap();
        db.execute("INSERT INTO character_stat_points VALUES ('test',0,2)", [])
            .unwrap();
        assert!(allocate(&db, "test", &c, 1, -1).unwrap().is_none());
        assert!(allocate(&db, "test", &c, 0, 1).unwrap().is_none());
        let (next, points) = allocate(&db, "TEST", &c, 1, 1).unwrap().unwrap();
        assert_eq!((next.stats[0], points), (255, 1));
        assert!(allocate(&db, "test", &c, 1, 1).unwrap().is_none());
        assert_eq!(load(&db, "test", 0).unwrap(), 1);
    }

    fn reset_db(path: Option<&std::path::Path>) -> Connection {
        let db = match path {
            Some(path) => Connection::open(path).unwrap(),
            None => Connection::open_in_memory().unwrap(),
        };
        crate::characters::initialize(&db).unwrap();
        crate::progress::initialize(&db).unwrap();
        crate::starter::initialize(&db).unwrap();
        initialize(&db).unwrap();
        db
    }

    /// One character with every point spent, the given level and Noah.
    fn reset_character(db: &Connection, race: u8, class: u16, level: u8, coins: u32) {
        let account = format!("reset{race}x{class}x{level}");
        crate::characters::ensure_account(db, &account).unwrap();
        crate::characters::set_nation(db, &account, (class / 100) as u8).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES (?1,0,?1,?2,?3,0,0,?4)",
            params![account, race, class, [255u8, 150, 70, 50, 50].as_slice()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_wallets VALUES (?1,0,?2)",
            params![account, coins],
        )
        .unwrap();
        let mut points = [0; 9];
        if level >= 10 {
            points[5] = level - 9;
            points[6] = level - 9;
        }
        crate::progress::save(
            db,
            &account,
            0,
            &crate::progress::Progress { level, points },
        )
        .unwrap();
    }

    fn reset_once(
        db: &Connection,
        account: &str,
        rules: &crate::characters::CreationRules,
        kind: u8,
    ) -> (u32, Result<Reset, u8>) {
        let tx = db.unchecked_transaction().unwrap();
        let result = apply(&tx, account, 0, rules, kind).unwrap();
        tx.commit().unwrap();
        result
    }

    fn rules() -> crate::characters::CreationRules {
        let game = reko_common::game_dir();
        if game.join("Data/NewChrValue.tbl").exists() {
            crate::characters::CreationRules::load(&game).unwrap()
        } else {
            crate::characters::CreationRules::fixture()
        }
    }

    #[test]
    fn reset_fee_follows_the_1453_formula() {
        for (level, fee) in [
            (1, 4),
            (10, 10_606),
            (29, 396_018),
            (30, 1_111_000),
            (59, 11_076_405),
            (60, 17_591_688),
            (80, 46_784_200),
        ] {
            assert_eq!(reset_fee(level), fee, "level {level}");
        }
        assert_eq!(
            [1, 10, 60, 61, 80].map(stat_budget),
            [10, 37, 187, 192, 287]
        );
    }

    #[test]
    fn stat_reset_restores_original_base_and_level_budget_once() {
        let rules = rules();
        let db = reset_db(None);
        // Race, class and level, including novice and master stages.
        let mut cases = vec![(1, 101, 10), (2, 107, 35), (1, 106, 80)];
        if rules.base_stats(13, 204).is_some() {
            cases.extend([
                (2, 104, 60),
                (4, 111, 61),
                (12, 209, 45),
                (13, 212, 80),
                (11, 205, 20),
            ]);
        }
        for (race, class, level) in cases {
            let account = format!("reset{race}x{class}x{level}");
            let base = rules.base_stats(race, class).unwrap();
            assert_eq!(base.iter().map(|v| u16::from(*v)).sum::<u16>(), 290);
            let fee = reset_fee(level);
            reset_character(&db, race, class, level, fee + 7);
            let (charged, result) = reset_once(&db, &account, &rules, RESET_STATS);
            assert_eq!(charged, fee);
            assert_eq!(
                result,
                Ok(Reset::Stats {
                    stats: base,
                    points: stat_budget(level),
                    coins: 7
                }),
                "{account}"
            );
            let saved: Vec<u8> = db
                .query_row(
                    "SELECT stats FROM lobby_characters WHERE account=?1",
                    [&account],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(saved, base);
            assert_eq!(load(&db, &account, 0).unwrap(), stat_budget(level));
            assert_eq!(crate::starter::coins(&db, &account, 0).unwrap(), 7);
            // A replayed request finds nothing to reset and charges nothing.
            assert_eq!(reset_once(&db, &account, &rules, RESET_STATS).1, Err(2));
            assert_eq!(crate::starter::coins(&db, &account, 0).unwrap(), 7);
        }
    }

    #[test]
    fn resets_refuse_short_noah_equipment_and_low_level_without_changes() {
        let rules = crate::characters::CreationRules::fixture();
        let db = reset_db(None);
        reset_character(&db, 1, 101, 40, reset_fee(40) - 1);
        let account = "reset1x101x40";
        assert_eq!(reset_once(&db, account, &rules, RESET_STATS).1, Err(0));
        assert_eq!(reset_once(&db, account, &rules, RESET_SKILLS).1, Err(0));
        assert_eq!(load(&db, account, 0).unwrap(), 0);
        assert_eq!(
            crate::progress::load(&db, account, 0).unwrap().points[5],
            31
        );
        assert_eq!(
            crate::starter::coins(&db, account, 0).unwrap(),
            reset_fee(40) - 1
        );
        db.execute(
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES (?1,0,6,120050001,100)",
            [account],
        )
        .unwrap();
        db.execute("UPDATE character_wallets SET coins=coins+1", [])
            .unwrap();
        assert_eq!(reset_once(&db, account, &rules, RESET_STATS).1, Err(4));
        reset_character(&db, 1, 101, 9, 1_000_000);
        assert_eq!(
            reset_once(&db, "reset1x101x9", &rules, RESET_SKILLS).1,
            Err(0)
        );
        assert_eq!(
            crate::starter::coins(&db, "reset1x101x9", 0).unwrap(),
            1_000_000
        );
    }

    #[test]
    fn skill_reset_returns_every_point_and_survives_reopen() {
        let rules = crate::characters::CreationRules::fixture();
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "reko-point-reset-{}-{unique}.db",
            std::process::id()
        ));
        let account = "reset1x106x72";
        {
            let db = reset_db(Some(&path));
            reset_character(&db, 1, 106, 72, 100_000_000);
            let mut progress = crate::progress::load(&db, account, 0).unwrap();
            progress.points = [3, 40, 0, 0, 0, 30, 30, 0, 12];
            crate::progress::save(&db, account, 0, &progress).unwrap();
            let (fee, result) = reset_once(&db, account, &rules, RESET_SKILLS);
            let mut expected = [0; 9];
            expected[0] = 126;
            assert_eq!(
                result,
                Ok(Reset::Skills {
                    points: expected,
                    coins: 100_000_000 - fee
                })
            );
            assert_eq!(reset_once(&db, account, &rules, RESET_SKILLS).1, Err(2));
            assert_eq!(reset_once(&db, account, &rules, RESET_STATS).0, fee);
        }
        let db = Connection::open(&path).unwrap();
        let progress = crate::progress::load(&db, account, 0).unwrap();
        assert_eq!(progress.level, 72);
        assert_eq!(progress.points, [126, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(load(&db, account, 0).unwrap(), stat_budget(72));
        let stats: Vec<u8> = db
            .query_row(
                "SELECT stats FROM lobby_characters WHERE account=?1",
                [account],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stats, [65, 65, 60, 50, 50]);
        assert_eq!(
            crate::starter::coins(&db, account, 0).unwrap(),
            100_000_000 - 2 * reset_fee(72)
        );
        drop(db);
        let _ = std::fs::remove_file(&path);
    }
}
