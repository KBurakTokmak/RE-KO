//! Map bind points and the saved respawn choice (WORLD-05).
//!
//! Known 1453 behavior: touching a bind object (K_OBJECTPOS type 0, or 7
//! which behaves identically) of your nation or a neutral one saves it as the
//! character's respawn point. A normal respawn in that zone returns to a living
//! (`byLife` 1) bind object, except in Delos; leaving for another zone clears it.
use crate::{movement::Position, world_entry::Session};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_binds (
    account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
    zone INTEGER NOT NULL, object INTEGER NOT NULL,
    PRIMARY KEY(account,slot),
    FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);",
    )
}

pub(crate) const BIND: u8 = 0;
pub(crate) const REMOVE_BIND: u8 = 7;

struct Point {
    kind: u8,
    belong: u8,
    alive: bool,
    position: Position,
}

fn point(db: &Connection, zone: u8, index: u16) -> rusqlite::Result<Option<Point>> {
    db.query_row(
        "SELECT CAST(json_extract(data,'$.Type') AS INTEGER),CAST(json_extract(data,'$.Belong') AS INTEGER),
        CAST(json_extract(data,'$.byLife') AS INTEGER),CAST(round(json_extract(data,'$.PosX')*10) AS INTEGER),
        CAST(round(json_extract(data,'$.PosZ')*10) AS INTEGER)
        FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id=?1",
        [u32::from(zone) * 100000 + u32::from(index)],
        |r| {
            Ok(Point {
                kind: r.get(0)?,
                belong: r.get::<_, Option<u8>>(1)?.unwrap_or(0),
                alive: r.get::<_, Option<u8>>(2)?.unwrap_or(0) == 1,
                position: Position {
                    zone,
                    x: r.get(3)?,
                    z: r.get(4)?,
                    y: 0,
                },
            })
        },
    )
    .optional()
}

fn usable(p: &Point, nation: u8) -> bool {
    matches!(p.kind, BIND | REMOVE_BIND) && (p.belong == 0 || p.belong == nation)
}

/// Saves the touched bind object; the caller already checked range and life.
/// Returns the native `WIZ_OBJECT_EVENT` reply `[0x33, type, result]`.
pub(crate) fn touch(db: &Connection, account: &str, s: &Session, index: u16) -> Vec<u8> {
    let result = (|| -> rusqlite::Result<(u8, bool)> {
        let Some(p) = point(db, s.position.zone, index)? else {
            return Ok((0, false));
        };
        if !usable(&p, s.character.nation()) {
            return Ok((p.kind, false));
        }
        db.execute(
            "INSERT INTO character_binds VALUES(?1,?2,?3,?4) ON CONFLICT(account,slot)
            DO UPDATE SET zone=excluded.zone,object=excluded.object",
            params![account, s.character.slot, s.position.zone, index],
        )?;
        Ok((p.kind, true))
    })();
    match result {
        Ok((kind, ok)) => {
            if ok {
                tracing::info!(character=%s.character.name,zone=s.position.zone,index,"bind point saved");
            }
            vec![0x33, kind, u8::from(ok)]
        }
        Err(error) => {
            tracing::error!(%error, "bind point save failed");
            vec![0x33, 0, 0]
        }
    }
}

/// The saved bind point if it is in the current zone and still valid.
pub(crate) fn respawn_point(
    db: &Connection,
    account: &str,
    s: &Session,
) -> rusqlite::Result<Option<Position>> {
    if s.position.zone == 30 {
        return Ok(None);
    }
    let saved: Option<(u8, u16)> = db
        .query_row(
            "SELECT zone,object FROM character_binds WHERE account=?1 AND slot=?2",
            params![account, s.character.slot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((zone, index)) = saved.filter(|(zone, _)| *zone == s.position.zone) else {
        return Ok(None);
    };
    Ok(point(db, zone, index)?
        .filter(|p| p.alive && usable(p, s.character.nation()))
        .map(|p| p.position))
}

pub(crate) fn clear(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM character_binds WHERE account=?1 AND slot=?2",
        params![account, slot],
    )?;
    Ok(())
}
