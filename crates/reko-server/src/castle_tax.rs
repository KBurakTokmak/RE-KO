//! Moradon and Delos shop tariffs, the castle treasury and the native
//! `WIZ_SIEGE` (0x6D) tax interface of the Delos castle keeper.
//!
//! The tariff is the native client's raw zone value: 10 is neutral, and the
//! client shows `price + trunc(price * (tariff - 10) * 0.01)`, so values below
//! 10 discount and values above 10 add a surcharge. The owner clan chief picks
//! 0-20 per zone. The surcharge a buyer pays is credited to the castle
//! treasury in the buyer's own transaction and the chief collects it later.

use crate::{events, lobby::Lobby, shops, starter, world_entry::Session};
use rusqlite::{Connection, OptionalExtension, params};
use std::net::SocketAddr;
use tokio::net::TcpStream;

/// Raw tariff that changes no price (also the 1453 default of every zone).
pub(crate) const NEUTRAL: u16 = 10;
/// Highest value the native rate dialog offers.
pub(crate) const MAX_RATE: u16 = 20;
/// Largest Noah balance a character may hold.
const NOAH_CAP: i64 = i32::MAX as i64;
/// Reply codes of the native tax dialogs (`i16`).
const OK: i16 = 1;
const DENIED: i16 = -3;
const REFUSED: i16 = -5;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS castle_treasury (
        castle INTEGER PRIMARY KEY CHECK(castle = 1),
        moradon_tariff INTEGER NOT NULL DEFAULT 10 CHECK(moradon_tariff BETWEEN 0 AND 20),
        delos_tariff INTEGER NOT NULL DEFAULT 10 CHECK(delos_tariff BETWEEN 0 AND 20),
        moradon_tax INTEGER NOT NULL DEFAULT 0 CHECK(moradon_tax >= 0),
        delos_tax INTEGER NOT NULL DEFAULT 0 CHECK(delos_tax >= 0));
        INSERT OR IGNORE INTO castle_treasury(castle) VALUES(1);",
    )
}

fn column(zone: u8) -> Option<(&'static str, &'static str)> {
    match zone {
        events::MORADON => Some(("moradon_tariff", "moradon_tax")),
        events::DELOS => Some(("delos_tariff", "delos_tax")),
        _ => None,
    }
}

/// Raw tariff of a zone: the stored rate in Moradon and Delos, neutral elsewhere.
pub(crate) fn zone_tariff(db: &Connection, zone: u8) -> u16 {
    if let Some(king) = crate::king::homeland_tariff(db, zone) {
        return king;
    }
    column(zone)
        .and_then(|(rate, _)| {
            db.query_row(
                &format!("SELECT {rate} FROM castle_treasury WHERE castle=1"),
                [],
                |r| r.get(0),
            )
            .ok()
        })
        .unwrap_or(NEUTRAL)
}

/// Total price and the surcharge owed to the treasury for a purchase of `base`.
pub(crate) fn adjust(base: u64, tariff: u16) -> (u64, u64) {
    let delta = ((f64::from(tariff) - f64::from(NEUTRAL)) * 0.01 * base as f64).trunc() as i64;
    (
        (base as i64 + delta).max(0) as u64,
        u64::try_from(delta).unwrap_or(0),
    )
}

/// Credits a purchase surcharge to the treasury. Runs inside the buyer's transaction.
pub(crate) fn credit(db: &Connection, zone: u8, tax: u64) -> anyhow::Result<()> {
    if (1..=2).contains(&zone) {
        return crate::king::credit_tax(db, zone, tax);
    }
    let Some((_, tax_column)) = column(zone).filter(|_| tax > 0) else {
        return Ok(());
    };
    let rows = db.execute(
        &format!("UPDATE castle_treasury SET {tax_column}={tax_column}+?1 WHERE castle=1"),
        [i64::try_from(tax)?],
    )?;
    anyhow::ensure!(rows == 1, "missing castle treasury");
    Ok(())
}

/// Only the chief of the clan that owns the castle may use the keeper.
pub(crate) fn authorized(db: &Connection, account: &str, slot: u8) -> bool {
    db.query_row(
        "SELECT 1 FROM castle_siege_owner o JOIN clan_members m ON m.clan_id=o.clan_id
         WHERE o.castle=1 AND m.account=?1 AND m.slot=?2 AND m.fame=1",
        params![account, slot],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn treasury(db: &Connection) -> rusqlite::Result<(u16, u16, i64, i64)> {
    db.query_row(
        "SELECT moradon_tariff,delos_tariff,moradon_tax,delos_tax FROM castle_treasury WHERE castle=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

fn answer(kind: u8, result: i16, rest: &[u8]) -> Vec<u8> {
    let mut p = vec![0x6d, 4, kind];
    p.extend(result.to_le_bytes());
    p.extend(rest);
    p
}

/// Opens the keeper's collection dialog (`[0x6D, 4, 1, collectable, moradon, delos]`).
/// Returns `None` unless the player is the owner clan chief.
pub(crate) fn open(lobby: &Lobby, account: &str, s: &mut Session, npc: u16) -> Option<Vec<u8>> {
    s.merchant = None;
    let db = lobby.db.lock().unwrap();
    if !authorized(&db, account, s.character.slot) {
        return None;
    }
    let (_, _, moradon, delos) = treasury(&db).ok()?;
    s.merchant = Some(npc);
    let mut p = vec![0x6d, 4, 1];
    p.extend(
        u32::try_from(moradon + delos)
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    p.extend(u32::try_from(moradon).unwrap_or(u32::MAX).to_le_bytes());
    p.extend(u32::try_from(delos).unwrap_or(u32::MAX).to_le_bytes());
    Some(p)
}

/// Handles the keeper requests of the native tax dialogs. Replies for the
/// requester are returned; a changed rate is queued to every player instead.
pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    payload: &[u8],
) -> Vec<Vec<u8>> {
    let keeper = lobby
        .merchants
        .iter()
        .find(|m| Some(m.id) == s.merchant)
        .is_some_and(|m| m.kind == 27 && m.zone() == events::DELOS && m.nearby(s));
    if !(keeper && s.entered && s.skills.hp > 0) || payload.get(1) != Some(&4) {
        return Vec::new();
    }
    let Some(&kind) = payload.get(2) else {
        return Vec::new();
    };
    let expected = match kind {
        2 | 3 => 3,
        4 | 5 => 5,
        6 => 7,
        _ => return Vec::new(),
    };
    if payload.len() != expected {
        return Vec::new();
    }
    let slot = s.character.slot;
    let outcome = match kind {
        2 => collect(lobby, account, s),
        3 => rates(lobby, account, slot),
        4 | 5 => set_tariff(
            lobby,
            account,
            slot,
            kind,
            u16::from_le_bytes([payload[3], payload[4]]),
        ),
        // The dungeon entrance fee has nothing to charge in RE-KO.
        _ => {
            let db = lobby.db.lock().unwrap();
            Err(if authorized(&db, account, slot) {
                REFUSED
            } else {
                DENIED
            })
        }
    };
    match outcome {
        Ok(packet) => packet.into_iter().collect(),
        Err(code) => {
            tracing::info!(account, kind, code, "castle keeper request refused");
            vec![answer(kind, code, &[])]
        }
    }
}

fn rates(lobby: &Lobby, account: &str, slot: u8) -> Result<Option<Vec<u8>>, i16> {
    let db = lobby.db.lock().unwrap();
    if !authorized(&db, account, slot) {
        return Err(DENIED);
    }
    let (moradon, delos, ..) = treasury(&db).map_err(|_| REFUSED)?;
    let mut rest = moradon.to_le_bytes().to_vec();
    rest.extend(delos.to_le_bytes());
    // Native dungeon entrance fee field; RE-KO has no dungeon to charge.
    rest.extend(0u32.to_le_bytes());
    Ok(Some(answer(3, OK, &rest)))
}

/// Moves the whole treasury into the chief's wallet in one transaction.
fn collect(lobby: &Lobby, account: &str, s: &mut Session) -> Result<Option<Vec<u8>>, i16> {
    let slot = s.character.slot;
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction().map_err(|_| REFUSED)?;
    if !authorized(&tx, account, slot) {
        return Err(DENIED);
    }
    let (_, _, moradon, delos) = treasury(&tx).map_err(|_| REFUSED)?;
    let total = moradon + delos;
    let coins = i64::from(starter::coins(&tx, account, slot).map_err(|_| REFUSED)?);
    // Same rule as the native dialog text: the balance may not pass 2.1 billion.
    if coins + total > NOAH_CAP {
        return Err(REFUSED);
    }
    let updated = tx
        .execute(
            "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
            params![account, slot, coins + total],
        )
        .map_err(|_| REFUSED)?;
    let drained = tx
        .execute(
            "UPDATE castle_treasury SET moradon_tax=0,delos_tax=0 WHERE castle=1 AND moradon_tax=?1 AND delos_tax=?2",
            params![moradon, delos],
        )
        .map_err(|_| REFUSED)?;
    if updated != 1 || drained != 1 {
        return Err(REFUSED);
    }
    tx.commit().map_err(|_| REFUSED)?;
    s.coins = (coins + total) as u32;
    let mut rest = s.coins.to_le_bytes().to_vec();
    rest.extend((total as u32).to_le_bytes());
    tracing::info!(
        account,
        collected = total,
        balance = s.coins,
        "castle treasury collected"
    );
    Ok(Some(answer(2, OK, &rest)))
}

fn set_tariff(
    lobby: &Lobby,
    account: &str,
    slot: u8,
    kind: u8,
    rate: u16,
) -> Result<Option<Vec<u8>>, i16> {
    let zone = if kind == 4 {
        events::MORADON
    } else {
        events::DELOS
    };
    let (rate_column, _) = column(zone).ok_or(REFUSED)?;
    let db = lobby.db.lock().unwrap();
    if !authorized(&db, account, slot) {
        return Err(DENIED);
    }
    if rate > MAX_RATE {
        return Err(REFUSED);
    }
    db.execute(
        &format!("UPDATE castle_treasury SET {rate_column}=?1 WHERE castle=1"),
        [rate],
    )
    .map_err(|_| REFUSED)?;
    // Native result: success, the new rate and the zone it applies to. The
    // client keeps it only while standing in that zone. Lock order: db, social.
    let mut packet = answer(kind, OK, &rate.to_le_bytes());
    packet.push(zone);
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered)
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, &packet);
    tracing::info!(account, zone, rate, "castle tariff changed");
    Ok(None)
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) {
    let packets = if payload.get(1) == Some(&3) {
        use chrono::Datelike;
        crate::siege_registration::process(
            lobby,
            account,
            session,
            payload,
            chrono::Local::now().weekday(),
        )
    } else {
        process(lobby, account, session, payload)
    };
    for packet in packets {
        super::send_response(sock, peer, &None, &packet, "CASTLE_TAX").await;
    }
}

/// A merchant is the Delos castle keeper.
pub(crate) fn is_keeper(m: &shops::Merchant) -> bool {
    m.kind == 27 && m.zone() == events::DELOS
}
