//! Native clan emblem registration and bounded texture-cache exchange.
use crate::{clans, social::Hub, world_entry::Session};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const COST: u32 = 5_000_000;
const MAX_IMAGE: usize = 2400;

/// The client uploads its serialized 32x32 A1R5G5B5 texture, not the source BMP.
fn valid_image(image: &[u8]) -> bool {
    if image.len() > MAX_IMAGE || image.len() < 24 {
        return false;
    }
    let name = u32::from_le_bytes(image[..4].try_into().unwrap()) as usize;
    let Some(header) = name.checked_add(4).and_then(|n| image.get(n..)) else {
        return false;
    };
    if header.len() < 20 || &header[..3] != b"NTF" {
        return false;
    }
    let expected = match header[3] {
        3 => 20 + 2048,
        4 => 28 + 2048,
        _ => return false,
    };
    header.len() == expected
        && header[4..20]
            == [32u32, 32, 25, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
}

fn reply(sub: u8, code: u16, version: Option<u16>) -> Vec<u8> {
    let mut p = vec![0x3c, sub];
    p.extend(code.to_le_bytes());
    if let Some(version) = version {
        p.extend(version.to_le_bytes());
    }
    p
}

fn authorize(db: &Connection, account: &str, s: &Session) -> Result<clans::Info, u16> {
    let info = clans::load(db, account, s.character.slot).map_err(|_| 20u16)?;
    if !s.entered
        || s.zone_loading
        || s.skills.hp == 0
        || info.id == 0
        || info.fame != 1
        || info.rank < 2
    {
        return Err(11);
    }
    if s.position.zone != s.character.nation() {
        return Err(12);
    }
    Ok(info)
}

/// Survives disband: native disk caches must not reuse a clan/version key.
fn last_version(db: &Connection, info: &clans::Info) -> rusqlite::Result<u16> {
    let saved: Option<u16> = db
        .query_row(
            "SELECT version FROM clan_mark_versions WHERE clan_id=?1",
            [info.id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(saved.unwrap_or(0).max(info.mark_version))
}

fn register(db: &Connection, account: &str, s: &mut Session, args: &[u8]) -> Result<(), u16> {
    let tx = db.unchecked_transaction().map_err(|_| 0u16)?;
    let info = authorize(&tx, account, s)?;
    let length = args
        .get(..2)
        .map(|v| u16::from_le_bytes(v.try_into().unwrap()) as usize)
        .ok_or(13u16)?;
    let image = args
        .get(2..)
        .filter(|image| image.len() == length && valid_image(image))
        .ok_or(13u16)?;
    let previous: Option<(u16, Vec<u8>)> = tx
        .query_row(
            "SELECT version,image FROM clan_marks WHERE clan_id=?1",
            [info.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| 0u16)?;
    // A repeated upload cannot debit the wallet twice.
    let unchanged = previous.as_ref().is_some_and(|(_, bytes)| bytes == image);
    let version = if unchanged {
        info.mark_version
    } else {
        last_version(&tx, &info)
            .map_err(|_| 0u16)?
            .checked_add(1)
            .filter(|v| *v <= 32767)
            .ok_or(13u16)?
    };
    let old = crate::starter::coins(&tx, account, s.character.slot).map_err(|_| 0u16)?;
    let coins = if unchanged {
        old
    } else {
        if old < COST {
            return Err(14);
        }
        if tx.execute("UPDATE character_wallets SET coins=coins-?3 WHERE account=?1 AND slot=?2 AND coins>=?3",params![account,s.character.slot,COST]).map_err(|_|0u16)? != 1 { return Err(14); }
        tx.execute("INSERT INTO clan_mark_versions(clan_id,version) VALUES(?1,?2) ON CONFLICT(clan_id) DO UPDATE SET version=excluded.version",params![info.id,version]).map_err(|_|0u16)?;
        tx.execute("INSERT INTO clan_marks(clan_id,version,image) VALUES(?1,?2,?3) ON CONFLICT(clan_id) DO UPDATE SET version=excluded.version,image=excluded.image",params![info.id,version,image]).map_err(|_|0u16)?;
        old - COST
    };
    tx.commit().map_err(|_| 0u16)?;
    s.coins = coins;
    s.clan = clans::Info {
        mark_version: version,
        ..info
    };
    Ok(())
}

fn texture(db: &Connection, clan: u16) -> rusqlite::Result<Option<Vec<u8>>> {
    let data: Option<(u16,u16,Vec<u8>)> = db.query_row("SELECT c.nation,m.version,m.image FROM clan_marks m JOIN clans c ON c.id=m.clan_id JOIN clan_progress p ON p.clan_id=c.id WHERE c.id=?1 AND p.rank>=2",[clan],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    Ok(data
        .filter(|(_, version, image)| (1..=32767).contains(version) && valid_image(image))
        .map(|(nation, version, image)| {
            let mut p = reply(0x23, 1, None);
            for n in [nation, clan, version, image.len() as u16] {
                p.extend(n.to_le_bytes());
            }
            p.extend(image);
            p
        }))
}

fn visible(h: &Hub, viewer: u16, s: &Session) -> bool {
    h.players.get(&viewer).is_some_and(|p| {
        p.s.entered
            && !p.s.zone_loading
            && h.can_see(viewer, s.player_id)
            && crate::population::same_region_view(p.s.position, s.position)
    })
}

pub(crate) fn handle(
    db: &Connection,
    h: &mut Hub,
    account: &str,
    s: &mut Session,
    sub: u8,
    args: &[u8],
) {
    match sub {
        0x19 => {
            let p = if args.is_empty() {
                match authorize(db, account, s) {
                    Ok(info) => match last_version(db, &info) {
                        Ok(version) => reply(sub, 1, Some(version)),
                        Err(_) => reply(sub, 0, None),
                    },
                    Err(code) => reply(sub, code, None),
                }
            } else {
                reply(sub, 13, None)
            };
            h.send(s.player_id, p);
        }
        0x1a => {
            let old = s.coins;
            match register(db, account, s, args) {
                Err(code) => h.send(s.player_id, reply(sub, code, Some(0))),
                Ok(()) => {
                    h.send(s.player_id, reply(sub, 1, Some(s.clan.mark_version)));
                    if old != s.coins {
                        h.send(s.player_id, crate::wallet::change(old, s.coins));
                    }
                    if let Ok(Some(packet)) = texture(db, s.clan.id) {
                        let members: Vec<_> = h
                            .players
                            .values()
                            .filter(|p| p.s.clan.id == s.clan.id)
                            .map(|p| p.s.clone())
                            .collect();
                        let recipients: Vec<_> = h
                            .players
                            .iter()
                            .filter(|(id, p)| {
                                p.s.entered
                                    && !p.s.zone_loading
                                    && (p.s.clan.id == s.clan.id
                                        || members.iter().any(|member| visible(h, **id, member)))
                            })
                            .map(|(&id, _)| id)
                            .collect();
                        for player in h.players.values_mut().filter(|p| p.s.clan.id == s.clan.id) {
                            player.s.clan.mark_version = s.clan.mark_version;
                        }
                        h.send_many(&recipients, &packet);
                    }
                }
            }
        }
        0x23 if args.len() == 2 => {
            let clan = u16::from_le_bytes(args.try_into().unwrap());
            if let Ok(Some(packet)) = texture(db, clan) {
                h.send(s.player_id, packet);
            }
        }
        0x25 if args.len() >= 2 && s.entered && !s.zone_loading => {
            // The native field is list BYTE length, unlike the known server's count.
            let bytes = u16::from_le_bytes(args[..2].try_into().unwrap()) as usize;
            if !bytes.is_multiple_of(2) || args.len() != bytes + 2 {
                return;
            }
            let now = Instant::now();
            if s.last_clan_mark_relay
                .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(1))
            {
                return;
            }
            s.last_clan_mark_relay = Some(now);
            let Ok(info) = clans::load(db, account, s.character.slot) else {
                return;
            };
            let Ok(Some(packet)) = texture(db, info.id) else {
                return;
            };
            let recipients: HashSet<_> = args[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .take(100)
                .map(|v| u16::from_le_bytes(*v))
                .filter(|id| visible(h, *id, s))
                .collect();
            for id in recipients {
                h.send(id, packet.clone());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "clan_marks_tests.rs"]
mod tests;
