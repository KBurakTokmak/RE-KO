//! Natural bots' clans (part of `hunt_bot`; seeded hunters never join one).
//!
//! The bot clans are real clans: a row of `clans` (so the clan ranking, the
//! name over the heads and the real clan id range all apply), founded with
//! the real rules (level, Noah cost, nation, a homeland-town creation spot,
//! the name rules). A bot has no character row, so its membership cannot live
//! in `clan_members` (that table points at `lobby_characters`): it is kept in
//! `natural_bot_clans` (name, clan, rank) and the hub's session of the online
//! bot carries the clan data that players see. Bots only ever touch their own
//! rows: a player's membership, rank or clan is never changed from here.
//!
//! The book (`Book`) is the authority in memory and every change is one
//! transaction on the db followed by a reconcile of the online bots' sessions
//! (and the packets nearby players get). Every 30 s a cycle decides, with
//! small odds per bot so clans grow over hours, who founds a clan, who is
//! invited (the best co-grinding partners of the members first), who leaves,
//! who is made assistant, and what happens to clans of bots that are gone for
//! good (see `docs/re/social.md`, "Natural bots").
use super::*;
use crate::clans::{self as real, CREATE_COST, CREATE_LEVEL, Info, MAX_MEMBERS};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Seconds between two decisions about clans.
const CYCLE_MS: u64 = 30_000;
/// A bot clan stops inviting at this size (the real limit is `MAX_MEMBERS`),
/// so there are several clans of several members each.
pub(super) const SOFT_CAP: usize = 8;
/// A bot founds a clan only when the cost is at most this share of its Noah
/// (percent), so founding never bankrupts it.
pub(super) const CREATE_SHARE_PERCENT: u64 = 60;
/// Seconds in one party that make two bots partners.
pub(super) const PARTNER_SECONDS: u32 = 300;
/// One in this many cycles a non-leader member leaves (about 50 online hours).
const LEAVE_ODDS: u64 = 6000;
/// Flushing the co-grinding table (ms).
const PALS_SAVE_MS: u64 = 300_000;
/// Names of the co-grinding table beyond which the weakest pairs go.
const PALS_LIMIT: usize = 4000;
/// Real rank values (`clan_members.fame`): leader, assistant, member.
const LEADER: u8 = 1;
const ASSISTANT: u8 = 2;
/// The real clan allows three assistants.
const MAX_ASSISTANTS: u8 = 3;
/// Cycles an appointed assistant may stay away before another member takes over.
const ACTING_AWAY: u8 = 10;
const MEMBER: u8 = 4;

/// A clan of the natural bots.
#[derive(Clone, Debug)]
pub(super) struct Clan {
    pub nation: u8,
    /// The clan-level data players see (grade, ranking, cape, mark).
    pub info: Info,
}

/// The natural bots' clans in memory: who is in which clan and which bots
/// grind together.
#[derive(Default)]
pub(super) struct Book {
    loaded: bool,
    loaded_once: bool,
    /// Cycles a member's identity was found nowhere (it is removed after a few).
    missing: HashMap<String, u8>,
    next: u64,
    last: u64,
    pub clans: BTreeMap<u16, Clan>,
    /// Lowercase bot name to (clan, rank).
    pub members: HashMap<String, (u16, u8)>,
    /// Per clan, the member made an assistant while the leader is away and the
    /// cycles it has not been able to recruit (memory only).
    acting: HashMap<u16, (String, u8)>,
    /// Seconds two bots (lowercase names, sorted) hunted in one party.
    pub pals: HashMap<(String, String), u32>,
    dirty: HashSet<(String, String)>,
    next_pals_save: u64,
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

impl Book {
    /// Reads the memberships and the co-grinding table (once per start).
    fn load(&mut self, db: &Connection) -> rusqlite::Result<()> {
        real::initialize(db)?;
        let rows: Vec<(String, u16, u8)> = db
            .prepare("SELECT lower(name),clan_id,fame FROM natural_bot_clans")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        self.members = rows
            .into_iter()
            .map(|(name, clan, fame)| (name, (clan, fame)))
            .collect();
        let saved: Vec<((String, String), u32)> = db
            .prepare("SELECT lower(a),lower(b),seconds FROM natural_bot_pals")?
            .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (key, seconds) in saved {
            let entry = self.pals.entry(key).or_default();
            *entry = (*entry).max(seconds);
        }
        self.refresh(db)?;
        self.loaded = true;
        Ok(())
    }

    /// Re-reads the clan rows of the bots' clans. Members of a clan that no
    /// longer exists (a clan an administrator removed) are dropped.
    fn refresh(&mut self, db: &Connection) -> rusqlite::Result<()> {
        let rows: Vec<(u16, Clan)> = db
            .prepare(
                "SELECT c.id,c.name,c.nation,COALESCE(p.rank,1),COALESCE(p.cape,65535),
                        COALESCE(k.grade,5),COALESCE(k.position,0),COALESCE(cm.version,0)
                 FROM clans c LEFT JOIN clan_progress p ON p.clan_id=c.id
                 LEFT JOIN clan_ranks k ON k.clan_id=c.id
                 LEFT JOIN clan_marks cm ON cm.clan_id=c.id
                 WHERE c.id IN (SELECT clan_id FROM natural_bot_clans)",
            )?
            .query_map([], |r| {
                let id: u16 = r.get(0)?;
                let name: String = r.get(1)?;
                Ok((
                    id,
                    Clan {
                        nation: r.get(2)?,
                        info: Info {
                            id,
                            name,
                            fame: 0,
                            grade: r.get(5)?,
                            rank: r.get(3)?,
                            cape: r.get(4)?,
                            alliance: 0,
                            ranking: r.get(6)?,
                            mark_version: r.get(7)?,
                        },
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        self.clans = rows.into_iter().collect();
        let orphans: Vec<String> = self
            .members
            .iter()
            .filter(|(_, (clan, _))| !self.clans.contains_key(clan))
            .map(|(name, _)| name.clone())
            .collect();
        for name in orphans {
            db.execute("DELETE FROM natural_bot_clans WHERE name=?1", [&name])?;
            self.members.remove(&name);
        }
        Ok(())
    }

    /// What a bot's session shows (`None` when it is in no clan).
    pub(super) fn info_for(&self, name: &str) -> Option<Info> {
        let &(clan, fame) = self.members.get(&name.to_ascii_lowercase())?;
        let c = self.clans.get(&clan)?;
        Some(Info {
            fame,
            ..c.info.clone()
        })
    }

    pub(super) fn size(&self, clan: u16) -> usize {
        self.members.values().filter(|m| m.0 == clan).count()
    }

    fn members_of(&self, clan: u16) -> Vec<(String, u8)> {
        let mut out: Vec<(String, u8)> = self
            .members
            .iter()
            .filter(|(_, m)| m.0 == clan)
            .map(|(n, m)| (n.clone(), m.1))
            .collect();
        out.sort();
        out
    }

    /// Seconds a bot hunted in one party with the members of a clan.
    pub(super) fn partner_seconds(&self, name: &str, clan: u16) -> u32 {
        self.members
            .iter()
            .filter(|(n, m)| m.0 == clan && n.as_str() != name)
            .map(|(n, _)| self.pals.get(&pair(name, n)).copied().unwrap_or(0))
            .fold(0u32, u32::saturating_add)
    }

    /// Sets a member's clan rank (assistant 2 or member 4) and saves it.
    fn set_rank(
        &mut self,
        db: &Connection,
        clan: u16,
        name: &str,
        rank: u8,
    ) -> rusqlite::Result<()> {
        db.execute(
            "UPDATE natural_bot_clans SET fame=?2 WHERE name=?1",
            params![name, rank],
        )?;
        self.members.insert(name.to_string(), (clan, rank));
        Ok(())
    }

    /// Takes a bot out of its clan. A leader's place goes to an assistant, else
    /// the member of the highest level; an empty clan ends (unless a player
    /// belongs to it: it is then left alone).
    fn remove_member(
        &mut self,
        db: &Connection,
        name: &str,
        levels: &HashMap<String, u8>,
    ) -> rusqlite::Result<()> {
        let Some(&(clan, fame)) = self.members.get(name) else {
            return Ok(());
        };
        let rest: Vec<(String, u8)> = self
            .members_of(clan)
            .into_iter()
            .filter(|(n, _)| n != name)
            .collect();
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM natural_bot_clans WHERE name=?1", [name])?;
        let mut leader = None;
        let mut ended = false;
        if rest.is_empty() {
            let players: i64 = tx.query_row(
                "SELECT count(*) FROM clan_members WHERE clan_id=?1",
                [clan],
                |r| r.get(0),
            )?;
            if players == 0 {
                tx.execute("DELETE FROM clans WHERE id=?1", [clan])?;
                ended = true;
            }
        } else if fame == LEADER {
            let next = rest
                .iter()
                .min_by_key(|(n, f)| {
                    (
                        *f != ASSISTANT,
                        std::cmp::Reverse(levels.get(n).copied().unwrap_or(0)),
                        n.clone(),
                    )
                })
                .map(|(n, _)| n.clone());
            if let Some(next) = next {
                tx.execute(
                    "UPDATE natural_bot_clans SET fame=?2 WHERE name=?1",
                    params![next, LEADER],
                )?;
                leader = Some(next);
            }
        }
        tx.commit()?;
        self.members.remove(name);
        if let Some(next) = leader {
            self.members.insert(next, (clan, LEADER));
        }
        if ended || rest.is_empty() {
            self.clans.remove(&clan);
        }
        Ok(())
    }
}

// ---- Names -----------------------------------------------------------------

const FIRST: [&str; 40] = [
    "Iron", "Black", "Red", "Silver", "Golden", "Dark", "Storm", "Night", "Wild", "Ancient",
    "Royal", "Frozen", "Shadow", "Blood", "Steel", "Thunder", "Crimson", "Grey", "Holy", "Brave",
    "Demir", "Kara", "Bozkurt", "Gece", "Ates", "Altin", "Kizil", "Gok", "Yildiz", "Tufan",
    "Silent", "Burning", "Lost", "Rising", "Fallen", "Swift", "Mighty", "Hidden", "Eternal",
    "Savage",
];
const SECOND: [&str; 40] = [
    "Wolves",
    "Legion",
    "Knights",
    "Guard",
    "Hunters",
    "Warriors",
    "Blades",
    "Order",
    "Riders",
    "Eagles",
    "Dragons",
    "Lions",
    "Ravens",
    "Hawks",
    "Shields",
    "Wardens",
    "Raiders",
    "Pact",
    "Brotherhood",
    "Clan",
    "Kurtlar",
    "Savascilar",
    "Alpler",
    "Akincilar",
    "Kartallar",
    "Yenicriler",
    "Muhafiz",
    "Bayrak",
    "Ocak",
    "Sahin",
    "Phoenix",
    "Vanguard",
    "Titans",
    "Vikings",
    "Spartans",
    "Sentinels",
    "Outlaws",
    "Rangers",
    "Reapers",
    "Nomads",
];

/// A plausible, valid clan name that is not in `taken` (lowercase names).
pub(super) fn clan_name(rng: &mut Rng, taken: &HashSet<String>) -> Option<String> {
    for attempt in 0..200 {
        let a = rng.pick(&FIRST)?;
        let b = rng.pick(&SECOND)?;
        let mut name = match rng.range(0, 4) {
            0 | 2 => format!("{a}{b}"),
            1 => format!("The{b}"),
            3 => format!("{b}Of{a}"),
            _ => format!("{a}{b}{}", rng.range(2, 99)),
        };
        if attempt > 100 {
            name.push_str(&rng.range(1, 999).to_string());
        }
        if real::valid_name(&name) && !taken.contains(&name.to_ascii_lowercase()) {
            return Some(name);
        }
    }
    None
}

fn chance(rng: &mut Rng, one_in: u64) -> bool {
    rng.range(1, one_in) == 1
}

// ---- The squad -------------------------------------------------------------

/// What the cycle needs to know of an online natural bot.
struct Snap {
    slot: usize,
    name: String,
    nation: u8,
    level: u8,
    coins: u32,
    zone: u8,
    /// Alive and not logging out: it can act in a clan.
    ok: bool,
}

impl Squad {
    /// Decides the clan business of the natural bots (every 30 s), applies it
    /// to the real clan tables and brings the online bots' sessions along.
    pub(crate) fn clan_tick(&mut self, config: &Config, lobby: &crate::lobby::Lobby, now: u64) {
        if now < self.clans.next
            || config.natural_wanted() == 0 && self.nat_bench.is_empty() && !self.has_natural()
        {
            return;
        }
        self.clans.next = now + CYCLE_MS;
        let db = lobby.db.lock().unwrap();
        if !self.clans.loaded
            && let Err(error) = self.clans.load(&db)
        {
            tracing::warn!(%error, "the natural bot clans could not be read");
            self.clans.next = now + 10 * CYCLE_MS;
            return;
        }
        if !self.clans.loaded_once {
            self.clans.loaded_once = true;
            self.clans.last = now;
        }
        self.accumulate_pals(now);
        if let Err(error) = self.clan_cycle(config, &db, now) {
            tracing::warn!(%error, "the natural bot clans could not be updated");
        }
        // Lock order: the db, then the hub.
        let mut hub = lobby.social.lock().unwrap();
        self.reconcile(&mut hub);
    }

    fn has_natural(&self) -> bool {
        self.brains
            .iter()
            .any(|b| b.natural() && !matches!(b.state, State::Away))
    }

    /// Adds the time the parties of natural bots hunted together.
    fn accumulate_pals(&mut self, now: u64) {
        let secs = (now.saturating_sub(self.clans.last).min(2 * CYCLE_MS) / 1000) as u32;
        self.clans.last = now;
        if secs == 0 {
            return;
        }
        for party in self.parties.values() {
            let names: Vec<String> = party
                .members
                .iter()
                .filter_map(|&id| {
                    let b = self.brains.get(Self::slot(id))?;
                    (b.natural() && !matches!(b.state, State::Away))
                        .then(|| b.name.to_ascii_lowercase())
                })
                .collect();
            for (i, a) in names.iter().enumerate() {
                for b in &names[i + 1..] {
                    let key = pair(a, b);
                    let seconds = self.clans.pals.entry(key.clone()).or_default();
                    *seconds = seconds.saturating_add(secs);
                    self.clans.dirty.insert(key);
                }
            }
        }
    }

    fn snapshot(&self) -> Vec<Snap> {
        self.brains
            .iter()
            .enumerate()
            .filter(|(_, b)| b.natural() && !matches!(b.state, State::Away))
            .map(|(slot, b)| Snap {
                slot,
                name: b.name.to_ascii_lowercase(),
                nation: b.nation,
                level: b.level,
                coins: b.nat.as_ref().map_or(0, |n| n.coins),
                zone: b.zone,
                ok: b.hp > 0
                    && !matches!(b.state, State::Dead { .. })
                    && !matches!(b.plan, Plan::Logout)
                    && !matches!(b.plan, Plan::Stall(_))
                    && !b.stall_trip,
            })
            .collect()
    }

    fn clan_cycle(&mut self, _config: &Config, db: &Connection, now: u64) -> rusqlite::Result<()> {
        self.clans.refresh(db)?;
        let snaps = self.snapshot();
        let mut levels: HashMap<String, u8> = self
            .nat_bench
            .iter()
            .map(|i| (i.name.to_ascii_lowercase(), i.level))
            .collect();
        levels.extend(snaps.iter().map(|s| (s.name.clone(), s.level)));
        // A bot over the administrator's count only stays away: its clan
        // membership is kept. A membership ends only when the identity no
        // longer exists anywhere (seen missing for three cycles in a row).
        let mut known: HashSet<String> = self
            .nat_bench
            .iter()
            .map(|i| i.name.to_ascii_lowercase())
            .collect();
        known.extend(snaps.iter().map(|s| s.name.clone()));
        let names: Vec<String> = self.clans.members.keys().cloned().collect();
        for name in names {
            if known.contains(&name) {
                self.clans.missing.remove(&name);
                continue;
            }
            let count = self.clans.missing.entry(name.clone()).or_default();
            *count += 1;
            if *count >= 3 {
                self.clans.missing.remove(&name);
                // A saved bot the loader skipped this run (bad row, name
                // taken, zone without areas) still exists: keep its clan.
                let saved: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM natural_bots WHERE name=?1)",
                    [&name],
                    |r| r.get(0),
                )?;
                if !saved {
                    self.clans.remove_member(db, &name, &levels)?;
                }
            }
        }
        // A leader who is not logged in keeps the rank (it is back as leader
        // at its next login). Meanwhile one bot-appointed assistant runs the
        // clan: when neither the leader nor an assistant of the clan can
        // recruit (online, alive, not leaving), the highest-level member that
        // can is made an assistant (rank 2; the real clan allows three, one is
        // appointed here, an assistant that is online is used first and an
        // appointed one that comes back is reused). An appointed assistant that
        // stays away for `ACTING_AWAY` cycles gives way to another member, and
        // when the leader is back it is made a member again. The leadership
        // itself passes on only when the leader's membership ends
        // (`remove_member`). Rank changes reach players through `reconcile`
        // (the clan fame packet). The appointments are kept in memory only: after
        // a restart an appointed assistant simply stays an assistant.
        let able: HashSet<&str> = snaps
            .iter()
            .filter(|s| s.ok)
            .map(|s| s.name.as_str())
            .collect();
        let ids: Vec<u16> = self.clans.clans.keys().copied().collect();
        for id in ids {
            let members = self.clans.members_of(id);
            let Some((leader, _)) = members.iter().find(|(_, f)| *f == LEADER) else {
                self.clans.acting.remove(&id);
                continue;
            };
            let rank_of = |name: &str| members.iter().find(|(n, _)| n == name).map(|m| m.1);
            // An appointment that no longer holds (rank changed or left).
            if let Some((name, _)) = self.clans.acting.get(&id)
                && rank_of(name) != Some(ASSISTANT)
            {
                self.clans.acting.remove(&id);
            }
            if able.contains(leader.as_str()) {
                if let Some((name, _)) = self.clans.acting.remove(&id) {
                    self.clans.set_rank(db, id, &name, MEMBER)?;
                }
                continue;
            }
            if members
                .iter()
                .any(|(n, f)| *f <= ASSISTANT && able.contains(n.as_str()))
            {
                if let Some(entry) = self.clans.acting.get_mut(&id) {
                    entry.1 = 0;
                }
                continue;
            }
            if let Some(entry) = self.clans.acting.get_mut(&id) {
                entry.1 += 1;
                if entry.1 < ACTING_AWAY {
                    continue;
                }
                let name = entry.0.clone();
                self.clans.acting.remove(&id);
                self.clans.set_rank(db, id, &name, MEMBER)?;
            }
            let assistants = members.iter().filter(|(_, f)| *f == ASSISTANT).count();
            if assistants >= usize::from(MAX_ASSISTANTS) {
                continue;
            }
            let next = members
                .iter()
                .filter(|(n, f)| *f == MEMBER && able.contains(n.as_str()))
                .max_by_key(|(n, _)| (levels.get(n).copied().unwrap_or(0), n.clone()))
                .map(|(n, _)| n.clone());
            if let Some(name) = next {
                self.clans.set_rank(db, id, &name, ASSISTANT)?;
                self.clans.acting.insert(id, (name, 0));
            }
        }
        // Founding: a rich enough bot standing in its homeland town. The cap
        // counts the clans with a member that may play and the bots that may.
        let nation_of: HashMap<String, u8> = self
            .nat_bench
            .iter()
            .map(|i| (i.name.to_ascii_lowercase(), i.nation))
            .chain(snaps.iter().map(|s| (s.name.clone(), s.nation)))
            .collect();
        for nation in [1u8, 2] {
            let known = nation_of
                .iter()
                .filter(|(n, k)| **k == nation && self.nat_allowed.contains(*n))
                .count();
            let ids: Vec<u16> = self
                .clans
                .clans
                .iter()
                .filter(|(id, c)| {
                    c.nation == nation
                        && self
                            .clans
                            .members_of(**id)
                            .iter()
                            .any(|(n, _)| self.nat_allowed.contains(n))
                })
                .map(|(&id, _)| id)
                .collect();
            if ids.len() >= (known / 3).max(2) {
                continue;
            }
            let room = ids.iter().any(|&id| self.clans.size(id) < SOFT_CAP);
            let one_in = if room { 40 } else { 10 };
            let able: Vec<usize> = snaps
                .iter()
                .filter(|s| {
                    s.nation == nation
                        && s.ok
                        && s.zone == nation
                        && s.level >= CREATE_LEVEL
                        && !self.clans.members.contains_key(&s.name)
                        && u64::from(CREATE_COST) * 100 <= u64::from(s.coins) * CREATE_SHARE_PERCENT
                })
                .map(|s| s.slot)
                .collect();
            if let Some(&slot) = self.rng.pick(&able)
                && chance(&mut self.rng, one_in)
            {
                self.found(db, slot)?;
            }
        }
        // Inviting: the member in the clan who is online and an assistant or
        // leader invites the clanless bot that hunted most with the members.
        let ids: Vec<u16> = self.clans.clans.keys().copied().collect();
        for id in ids {
            let Some(clan) = self.clans.clans.get(&id).cloned() else {
                continue;
            };
            let members = self.clans.members_of(id);
            if members.len() >= SOFT_CAP || members.len() >= usize::from(MAX_MEMBERS) {
                continue;
            }
            let inviter = members
                .iter()
                .any(|(n, f)| *f <= ASSISTANT && snaps.iter().any(|s| s.ok && &s.name == n));
            if !inviter {
                continue;
            }
            let mut best: Option<(u32, u64, &Snap)> = None;
            for s in snaps
                .iter()
                .filter(|s| s.ok && s.nation == clan.nation)
                .filter(|s| !self.clans.members.contains_key(&s.name))
            {
                let key = (self.clans.partner_seconds(&s.name, id), self.rng.next());
                if best.is_none_or(|(a, b, _)| (key.0, key.1) > (a, b)) {
                    best = Some((key.0, key.1, s));
                }
            }
            let Some((seconds, _, pick)) = best else {
                continue;
            };
            let one_in = if seconds >= PARTNER_SECONDS { 3 } else { 12 };
            if chance(&mut self.rng, one_in) {
                self.join(db, &pick.name, id)?;
            }
        }
        // Leaving (rare) and the assistant.
        for s in &snaps {
            if let Some(&(_, fame)) = self.clans.members.get(&s.name)
                && fame != LEADER
                && s.ok
                && chance(&mut self.rng, LEAVE_ODDS)
            {
                self.clans.remove_member(db, &s.name, &levels)?;
            }
        }
        let ids: Vec<u16> = self.clans.clans.keys().copied().collect();
        for id in ids {
            let members = self.clans.members_of(id);
            if members.len() < 3 || members.iter().any(|(_, f)| *f == ASSISTANT) {
                continue;
            }
            let pick = members
                .iter()
                .filter(|(_, f)| *f == MEMBER)
                .max_by_key(|(n, _)| (levels.get(n).copied().unwrap_or(0), n.clone()))
                .map(|(n, _)| n.clone());
            if let Some(name) = pick
                && chance(&mut self.rng, 5)
            {
                db.execute(
                    "UPDATE natural_bot_clans SET fame=?2 WHERE name=?1",
                    params![name, ASSISTANT],
                )?;
                self.clans.members.insert(name, (id, ASSISTANT));
            }
        }
        // The co-grinding table, now and then.
        if now >= self.clans.next_pals_save {
            self.clans.next_pals_save = now + PALS_SAVE_MS;
            self.save_pals(db)?;
        }
        self.clans.refresh(db)
    }

    fn save_pals(&mut self, db: &Connection) -> rusqlite::Result<()> {
        // The weakest pairs go when the table grows too large (decided first,
        // deleted in the same transaction as the writes).
        let mut prune: Vec<(String, String)> = Vec::new();
        if self.clans.pals.len() > PALS_LIMIT {
            let mut all: Vec<(&(String, String), u32)> =
                self.clans.pals.iter().map(|(k, v)| (k, *v)).collect();
            all.sort_by_key(|(_, v)| *v);
            let drop = all.len() - PALS_LIMIT / 2;
            prune = all.into_iter().take(drop).map(|(k, _)| k.clone()).collect();
        }
        if self.clans.dirty.is_empty() && prune.is_empty() {
            return Ok(());
        }
        let tx = db.unchecked_transaction()?;
        for key in &prune {
            tx.execute(
                "DELETE FROM natural_bot_pals WHERE a=?1 AND b=?2",
                [&key.0, &key.1],
            )?;
        }
        for key in self.clans.dirty.iter().filter(|k| !prune.contains(k)) {
            if let Some(seconds) = self.clans.pals.get(key) {
                tx.execute(
                    "INSERT INTO natural_bot_pals VALUES(?1,?2,?3)
                     ON CONFLICT(a,b) DO UPDATE SET seconds=excluded.seconds",
                    params![key.0, key.1, seconds],
                )?;
            }
        }
        tx.commit()?;
        for key in &prune {
            self.clans.pals.remove(key);
        }
        self.clans.dirty.clear();
        Ok(())
    }

    /// Founds a clan with the real cost and rules: one transaction writes the
    /// clan, the leader and the bot's Noah.
    fn found(&mut self, db: &Connection, slot: usize) -> rusqlite::Result<bool> {
        let (name, nation, coins) = {
            let b = &self.brains[slot];
            let Some(nat) = b.nat.as_ref() else {
                return Ok(false);
            };
            (b.name.to_ascii_lowercase(), b.nation, nat.coins)
        };
        let Some(left) = coins.checked_sub(CREATE_COST) else {
            return Ok(false);
        };
        let taken: HashSet<String> = db
            .prepare("SELECT lower(name) FROM clans")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(title) = clan_name(&mut self.rng, &taken) else {
            return Ok(false);
        };
        let (minimum, maximum) = real::id_range(nation);
        let tx = db.unchecked_transaction()?;
        let id: u32 = tx.query_row(
            "SELECT COALESCE(MAX(id),?2)+1 FROM clans WHERE nation=?1",
            params![nation, minimum],
            |r| r.get(0),
        )?;
        if id > u32::from(maximum) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO clans VALUES(?1,?2,?3)",
            params![id, title, nation],
        )?;
        tx.execute(
            "INSERT INTO natural_bot_clans VALUES(?1,?2,?3)",
            params![name, id, LEADER],
        )?;
        tx.execute(
            "UPDATE natural_bots SET coins=?2 WHERE name=?1",
            params![name, left],
        )?;
        tx.commit()?;
        let id = id as u16;
        let b = &mut self.brains[slot];
        if let Some(nat) = b.nat.as_mut() {
            nat.coins = left;
        }
        b.row_dirty = true;
        b.refit = true;
        self.clans.clans.insert(
            id,
            Clan {
                nation,
                info: Info {
                    id,
                    name: title,
                    fame: LEADER,
                    grade: 5,
                    rank: 1,
                    cape: u16::MAX,
                    ..Info::default()
                },
            },
        );
        self.clans.members.insert(name, (id, LEADER));
        Ok(true)
    }

    fn join(&mut self, db: &Connection, name: &str, clan: u16) -> rusqlite::Result<()> {
        if self.clans.size(clan) >= usize::from(MAX_MEMBERS)
            || self.clans.members.contains_key(name)
        {
            return Ok(());
        }
        db.execute(
            "INSERT INTO natural_bot_clans VALUES(?1,?2,?3)",
            params![name, clan, MEMBER],
        )?;
        self.clans.members.insert(name.to_string(), (clan, MEMBER));
        Ok(())
    }

    /// Brings the online bots' sessions to the book, telling nearby players
    /// what changed in the original clan packets.
    fn reconcile(&mut self, hub: &mut crate::social::Hub) {
        for i in 0..self.brains.len() {
            let b = &self.brains[i];
            if !b.natural() || matches!(b.state, State::Away) {
                continue;
            }
            let want = self.clans.info_for(&b.name).unwrap_or_default();
            let (id, coins) = (b.id, b.nat.as_ref().map_or(0, |n| n.coins));
            self.brains[i].clan = want.id;
            let Some(h) = hub.hunters.get_mut(&id) else {
                continue;
            };
            let old = std::mem::replace(&mut h.session.clan, want.clone());
            if old == want {
                continue;
            }
            let position = h.session.position;
            let packet = if want.id == 0 {
                Some(real::leave_packet(id))
            } else if old.id == want.id {
                (old.fame != want.fame).then(|| real::fame_packet(id, want.id, want.fame))
            } else if want.fame == LEADER && self.clans.size(want.id) == 1 {
                Some(real::create_packet(id, want.id, &want.name, coins))
            } else {
                Some(real::join_packet(id, &want))
            };
            let Some(packet) = packet else {
                continue;
            };
            let near: Vec<u16> = hub
                .players
                .iter()
                .filter(|(_, p)| crate::population::same_region_view(p.s.position, position))
                .map(|(&pid, _)| pid)
                .collect();
            hub.send_many(&near, &packet);
        }
    }

    /// The clan data a natural bot logs in with.
    pub(super) fn clan_info_of(&self, name: &str) -> Info {
        self.clans.info_for(name).unwrap_or_default()
    }
}

#[cfg(test)]
impl Squad {
    /// (clan, rank) of a bot (tests).
    pub(crate) fn clan_of_for_test(&self, name: &str) -> Option<(u16, u8)> {
        self.clans.members.get(&name.to_ascii_lowercase()).copied()
    }

    /// Every clan: id, name, nation, member names (tests).
    pub(crate) fn clans_for_test(&self) -> Vec<(u16, String, u8, Vec<String>)> {
        self.clans
            .clans
            .iter()
            .map(|(&id, c)| {
                (
                    id,
                    c.info.name.clone(),
                    c.nation,
                    self.clans
                        .members_of(id)
                        .into_iter()
                        .map(|(n, _)| n)
                        .collect(),
                )
            })
            .collect()
    }

    /// Limits the bots that may play (tests): the others are "gone for good".
    pub(crate) fn allow_only_for_test(&mut self, names: &[&str]) {
        self.nat_allowed = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    }

    pub(crate) fn add_pals_for_test(&mut self, a: &str, b: &str, seconds: u32) {
        let key = pair(&a.to_ascii_lowercase(), &b.to_ascii_lowercase());
        *self.clans.pals.entry(key.clone()).or_default() += seconds;
        self.clans.dirty.insert(key);
    }

    pub(crate) fn pals_for_test(&self, a: &str, b: &str) -> u32 {
        self.clans
            .pals
            .get(&pair(&a.to_ascii_lowercase(), &b.to_ascii_lowercase()))
            .copied()
            .unwrap_or(0)
    }

    /// Forces the next cycle and the co-grinding flush (tests).
    pub(crate) fn clan_due_for_test(&mut self) {
        self.clans.next = 0;
        self.clans.next_pals_save = 0;
    }

    /// A bot logs out (tests).
    pub(crate) fn away_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].state = State::Away;
    }

    /// `count` generated names, each avoiding the earlier ones (tests).
    pub(crate) fn clan_names_for_test(&mut self, count: usize) -> Vec<String> {
        let mut taken = HashSet::new();
        let mut out = Vec::new();
        for _ in 0..count {
            let Some(name) = clan_name(&mut self.rng, &taken) else {
                break;
            };
            taken.insert(name.to_ascii_lowercase());
            out.push(name);
        }
        out
    }

    pub(crate) fn nation_of_for_test(&self, id: u16) -> u8 {
        self.brains[Self::slot(id)].nation
    }

    pub(crate) fn name_of_for_test(&self, id: u16) -> String {
        self.brains[Self::slot(id)].name.clone()
    }

    pub(crate) fn brain_clan_for_test(&self, id: u16) -> u16 {
        self.brains[Self::slot(id)].clan
    }
}
