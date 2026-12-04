//! Clan battles: a chief challenges another chief of the same nation.
//!
//! The native client sends `3C 13 [target:u16]` (the `/Clan_War` command on a
//! clicked clan chief), `3C 14 [answer:u8][challenger:u16]` from the yes/no box
//! and `3C 15` (`/Surrender`). It consumes `3C 13 [kind]` (kind 1 carries
//! `challenger:u16 clan:u16 name`, kinds 2..9 and 16 are the notices of texts
//! 6901..6909), `3C 16 [enemy clan:i16]` (battle begun, stores the hostile clan),
//! `3C 17 [flag:u8]` (2 clears the enemy; otherwise `wins:i16 losses:i16
//! name` follows) and `3C 18` (result record, never sent here). No known 1453
//! or Open-KO server source handles these subcodes, so the rules below are
//! derived from the native client texts and the remaining commented known
//! server remarks: the battle is suspended in war zones and Moradon.
//!
//! RE-KO rules: both sides are chiefs of different, unallied clans of one
//! nation standing in a field zone (a zone with nation-versus-nation combat
//! outside war, arena and event zones); the challenge expires after 60 seconds;
//! a clan fights at most one battle; the battle ends by surrender or when
//! either clan disbands, and the server forgets it on restart. Members of the
//! two clans are hostile to each other wherever the rule zone allows it
//! (`pvp::is_hostile`). Records (wins/losses) are stored in `clan_war_records`.
use crate::{
    clans::{self, Info},
    social::{Hub, string},
    world_entry::Session,
    zone_rules::{self, Entry, Pvp},
};
use rusqlite::Connection;

const CAITHAROS_ARENA: u8 = 54;
const CHALLENGE_MS: u64 = 60_000;

/// Client notice kinds of `3C 13` (texts 6901..6909 and 6909 for 16).
const OFFLINE: u8 = 2;
const DEAD: u8 = 3;
const OTHER_NATION: u8 = 4;
const NOT_CHIEF: u8 = 5;
const DECLINED: u8 = 6;
const NO_CLAN: u8 = 7;
const BAD_ZONE: u8 = 8;
const IN_WAR: u8 = 9;
const NOT_IN_WAR: u8 = 16;

/// A pending challenge, keyed in `Hub` by the challenged chief.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Challenge {
    pub challenger: u16,
    pub challenger_clan: u16,
    pub until: u64,
}

/// Whether a clan battle is fought in the zone.
pub(crate) fn zone_allowed(zone: u8) -> bool {
    let rule = zone_rules::rule(zone);
    zone != CAITHAROS_ARENA
        && matches!(rule.pvp, Pvp::OtherNation | Pvp::OtherNationInvasion)
        && matches!(rule.entry, Entry::Open | Entry::Home { .. })
}

impl Hub {
    /// Clan `a` is in a battle against clan `b`.
    pub(crate) fn at_war(&self, a: u16, b: u16) -> bool {
        a != 0 && b != 0 && self.clan_wars.get(&a) == Some(&b)
    }
}

/// Ends a clan's battle without a result (disbanded clan).
pub(crate) fn forget(h: &mut Hub, clan: u16) {
    if let Some(enemy) = h.clan_wars.remove(&clan) {
        h.clan_wars.remove(&enemy);
    }
    h.war_challenges.retain(|_, c| c.challenger_clan != clan);
}

fn members(h: &Hub, clan: u16) -> Vec<u16> {
    h.players
        .iter()
        .filter(|(_, p)| p.s.clan.id == clan)
        .map(|(&id, _)| id)
        .collect()
}

fn clan_name(db: &Connection, clan: u16) -> String {
    db.query_row("SELECT name FROM clans WHERE id=?1", [clan], |r| r.get(0))
        .unwrap_or_default()
}

fn record(db: &Connection, clan: u16) -> (i16, i16) {
    db.query_row(
        "SELECT wins,losses FROM clan_war_records WHERE clan_id=?1",
        [clan],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )
    .map(|(w, l)| (w.min(32767) as i16, l.min(32767) as i16))
    .unwrap_or((0, 0))
}

fn eligible(
    h: &Hub,
    from: &Session,
    from_clan: &Info,
    to: &Session,
    to_clan: &Info,
) -> Result<(), u8> {
    if from_clan.id == 0 || to_clan.id == 0 {
        return Err(NO_CLAN);
    }
    if from_clan.fame != 1 || to_clan.fame != 1 || from_clan.allied_with(to_clan) {
        return Err(NOT_CHIEF);
    }
    if from.skills.hp == 0 || to.skills.hp == 0 {
        return Err(DEAD);
    }
    if from.character.nation() != to.character.nation() {
        return Err(OTHER_NATION);
    }
    if !zone_allowed(from.position.zone) || !zone_allowed(to.position.zone) {
        return Err(BAD_ZONE);
    }
    if h.clan_wars.contains_key(&from_clan.id) || h.clan_wars.contains_key(&to_clan.id) {
        return Err(IN_WAR);
    }
    Ok(())
}

fn notice(h: &mut Hub, id: u16, kind: u8) {
    h.send(id, vec![0x3c, 0x13, kind]);
}

fn result_packet(flag: u8, wins: i16, losses: i16, name: &str) -> Vec<u8> {
    let mut p = vec![0x3c, 0x17, flag];
    p.extend(wins.to_le_bytes());
    p.extend(losses.to_le_bytes());
    string(&mut p, name);
    p
}

/// Handles `0x13..=0x15`. Errors of `0x13` become the client's `3C 13 kind`;
/// the other subcodes report through [`notice`] themselves.
pub(crate) fn handle(
    db: &Connection,
    h: &mut Hub,
    s: &Session,
    sub: u8,
    args: &[u8],
) -> Result<(), u8> {
    let now = crate::skills::now_ms();
    match sub {
        0x13 => {
            let target = u16::from_le_bytes(args.try_into().map_err(|_| OFFLINE)?);
            if target == s.player_id {
                return Err(NOT_CHIEF);
            }
            let other = h
                .players
                .get(&target)
                .filter(|p| p.s.entered)
                .ok_or(OFFLINE)?;
            if other.s.zone_loading {
                return Err(OFFLINE);
            }
            let other_clan =
                clans::load(db, &other.account, other.s.character.slot).map_err(|_| OFFLINE)?;
            eligible(h, s, &s.clan, &other.s, &other_clan)?;
            if h.war_challenges
                .iter()
                .any(|(to, c)| (*to == target || c.challenger == s.player_id) && now < c.until)
            {
                return Err(IN_WAR);
            }
            let mut p = vec![0x3c, 0x13, 1];
            p.extend(s.player_id.to_le_bytes());
            p.extend(s.clan.id.to_le_bytes());
            string(&mut p, &s.character.name);
            h.war_challenges.insert(
                target,
                Challenge {
                    challenger: s.player_id,
                    challenger_clan: s.clan.id,
                    until: now + CHALLENGE_MS,
                },
            );
            h.send(target, p);
        }
        0x14 => {
            let [answer, a, b] = args else {
                return Ok(());
            };
            let challenger = u16::from_le_bytes([*a, *b]);
            let Some(pending) = h.war_challenges.get(&s.player_id).copied() else {
                return Ok(());
            };
            if pending.challenger != challenger || now >= pending.until {
                return Ok(());
            }
            h.war_challenges.remove(&s.player_id);
            if *answer != 1 {
                notice(h, challenger, DECLINED);
                return Ok(());
            }
            let Some(them) = h.players.get(&challenger) else {
                return Ok(());
            };
            let their_clan =
                clans::load(db, &them.account, them.s.character.slot).map_err(|_| OFFLINE)?;
            if their_clan.id != pending.challenger_clan {
                return Ok(());
            }
            if let Err(kind) = eligible(h, &them.s, &their_clan, s, &s.clan) {
                notice(h, challenger, kind);
                notice(h, s.player_id, kind);
                return Ok(());
            }
            h.clan_wars.insert(their_clan.id, s.clan.id);
            h.clan_wars.insert(s.clan.id, their_clan.id);
        }
        0x15 => {
            if s.clan.id == 0 {
                notice(h, s.player_id, NO_CLAN);
            } else if s.clan.fame != 1 {
                notice(h, s.player_id, NOT_CHIEF);
            } else if let Some(&winner) = h.clan_wars.get(&s.clan.id) {
                surrender(db, h, s.clan.id, &s.clan.name, winner)?;
            } else {
                notice(h, s.player_id, NOT_IN_WAR);
            }
        }
        _ => return Err(NOT_CHIEF),
    }
    Ok(())
}

/// The loser's chief surrenders: records commit first, then both clans learn.
fn surrender(
    db: &Connection,
    h: &mut Hub,
    loser: u16,
    loser_name: &str,
    winner: u16,
) -> Result<(), u8> {
    let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
    for (clan, column) in [(winner, "wins"), (loser, "losses")] {
        tx.execute(
            &format!(
                "INSERT INTO clan_war_records(clan_id,{column}) VALUES(?1,1)
                 ON CONFLICT(clan_id) DO UPDATE SET {column}={column}+1"
            ),
            [clan],
        )
        .map_err(|_| 0u8)?;
    }
    let (winner_name, w, l) = (
        clan_name(&tx, winner),
        record(&tx, winner),
        record(&tx, loser),
    );
    tx.commit().map_err(|_| 0u8)?;
    h.clan_wars.remove(&winner);
    h.clan_wars.remove(&loser);
    let won = members(h, winner);
    let lost = members(h, loser);
    for id in won.iter().chain(&lost) {
        // The result packet itself clears the client's enemy.
        h.war_client.remove(id);
    }
    h.send_many(&won, &result_packet(1, w.0, w.1, loser_name));
    h.send_many(&lost, &result_packet(3, l.0, l.1, &winner_name));
    Ok(())
}

/// Once-a-second pass: expires challenges and keeps every client's enemy clan
/// in step with its zone (login, zone change, joining or leaving a clan).
pub(crate) fn tick(lobby: &crate::lobby::Lobby) {
    let mut h = lobby.social.lock().unwrap();
    let now = crate::skills::now_ms();
    h.war_challenges.retain(|_, c| now < c.until);
    let live: Vec<u16> = h.players.keys().copied().collect();
    h.war_client.retain(|id, _| live.contains(id));
    if h.clan_wars.is_empty() && h.war_client.is_empty() {
        return;
    }
    let mut actions = Vec::new();
    for (&id, p) in &h.players {
        if !p.s.entered || p.s.zone_loading {
            continue;
        }
        let wanted = h
            .clan_wars
            .get(&p.s.clan.id)
            .copied()
            .filter(|_| p.s.clan.id != 0 && zone_allowed(p.s.position.zone));
        if wanted != h.war_client.get(&id).copied() {
            actions.push((id, wanted));
        }
    }
    for (id, wanted) in actions {
        match wanted {
            Some(enemy) => {
                let mut p = vec![0x3c, 0x16];
                p.extend(enemy.to_le_bytes());
                h.send(id, p);
                h.war_client.insert(id, enemy);
            }
            None => {
                h.send(id, vec![0x3c, 0x17, 2]);
                h.war_client.remove(&id);
            }
        }
    }
}
