//! The daily boss hunt of the natural bots (owner rule). Once a day, within one
//! hour, parties are gathered for every living rare boss of the zones bots play
//! in: one party below Attila, two from Attila on, three for the greatest. They
//! meet at a hunting spot near the boss and go in together. Whoever dies comes
//! back while a member of its party still stands; a party that is all dead goes
//! hunting. No boss and no bot has a second try that day.

use super::{Area, Config, Plan, Squad, State};
use crate::monsters::{MobView, World};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

/// The hour of the day (local time) the hunts start in.
const RAID_HOUR: u32 = 22;
/// None starts this soon after the server (ms): the bots log in and settle.
const START_MS: u64 = 20 * 60_000;
/// Members of a full party, and the fewest one goes with.
const PARTY_FULL: usize = 8;
const PARTY_LEAST: usize = 7;
/// The fewest members left per needed party it still goes in with.
const LEFT_LEAST: usize = 6;
/// Priests a party takes when there are enough.
const PRIESTS: usize = 2;
/// The way to the meeting spot (ms): then those there go, or nobody.
const MEET_MS: u64 = 15 * 60_000;
/// The walk in and the fight (ms).
const FIGHT_MS: u64 = 20 * 60_000;
/// The parties stay together this long after the boss died (ms).
const AFTER_MS: u64 = 20_000;
/// A boss nobody could be gathered for is looked at again after this (ms).
const RETRY_MS: u64 = 3 * 60_000;
/// Metres between the boss's spot and the meeting spot.
const MEET_M: [f32; 2] = [70.0, 500.0];
/// How far a bot sent against a boss sees it (decimetres): a boss appears
/// anywhere in an area up to 130 m wide.
pub(super) const BOSS_REACH: f32 = 1500.0;
/// Radius of a boss's spot (metres).
const BOSS_RADIUS_M: f32 = 40.0;
/// No ordinary group is this big: only a raid is sent to a boss's spot.
const RAID_ONLY: usize = 99;

/// Where a rare boss may stand: its own spot among the areas.
pub(super) struct BossSpot {
    pub area: usize,
    pub pool: String,
    pub name: String,
    pub level: u8,
}

/// The parties a boss needs and the levels of their members (owner rule).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) struct Need {
    pub parties: usize,
    pub level: [u8; 2],
}

pub(super) fn need(zone: u8, name: &str, level: u8) -> Need {
    let greatest = ["troll king", "talos", "snake queen", "harpy queen"];
    if matches!(zone, 11 | 12) {
        let three = greatest.contains(&name.trim().to_ascii_lowercase().as_str());
        return Need {
            parties: if three { 3 } else { 2 },
            level: [65, u8::MAX],
        };
    }
    if level >= 85 {
        // Attila.
        return Need {
            parties: 2,
            level: [55, u8::MAX],
        };
    }
    if level < 40 {
        // Kekurikekukaka: no high levels (few above 30 hunt in Moradon).
        return Need {
            parties: 1,
            level: [20, 45],
        };
    }
    Need {
        parties: 1,
        level: [level - 5, 54],
    }
}

/// A bot on a boss hunt (`Brain::raid`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Raider {
    pub boss: u16,
    /// Past the meeting spot: the boss is its target.
    pub attacks: bool,
}

struct Raid {
    boss: u16,
    pool: String,
    name: String,
    nation: u8,
    /// Where its boss stands.
    area: usize,
    meet: usize,
    /// The parties the boss needs at least.
    needed: usize,
    /// Id and name of each member still in it.
    members: Vec<(u16, String)>,
    parties: HashSet<u32>,
    /// Members that died and are not back at the boss.
    fallen: HashSet<u16>,
    attacks: bool,
    until: u64,
    /// The boss is dead: when the hunt ends.
    done: Option<u64>,
}

#[derive(Default)]
pub(super) struct Raids {
    list: Vec<Raid>,
    /// The day `tried` and `bots` are of.
    day: Option<i64>,
    /// Bosses (pools) and bots (names) that had their try today.
    tried: HashSet<String>,
    bots: HashSet<String>,
    retry: HashMap<String, u64>,
    next: u64,
    /// The first look since the server started.
    started: Option<u64>,
}

impl Raids {
    pub(super) fn holds(&self, party: u32) -> bool {
        self.list.iter().any(|r| r.parties.contains(&party))
    }
}

/// The spots of the rare bosses: `areas` goes on with them.
pub(super) fn boss_spots(db: &Connection, areas: &mut Vec<Area>) -> HashMap<u16, BossSpot> {
    type Row = (u16, String, String, u8, u16, u8, f64, f64);
    let rows: Vec<Row> = db
        .prepare(
            "SELECT m.entity_id,p.pool_id,p.name,p.zone,s.prototype,s.level,(s.x0+s.x1)/20.0,(s.z0+s.z1)/20.0
             FROM world_boss_pools p JOIN world_boss_members m ON m.pool_id=p.pool_id
             JOIN world_spawns s ON s.id=m.entity_id
             WHERE p.zone IN (1,2,11,12,21) ORDER BY m.entity_id",
        )
        .and_then(|mut q| {
            q.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?
            .collect()
        })
        .unwrap_or_default();
    let mut out = HashMap::new();
    for (entity, pool, name, zone, proto, level, x, z) in rows {
        out.insert(
            entity,
            BossSpot {
                area: areas.len(),
                pool,
                name: name.clone(),
                level,
            },
        );
        areas.push(Area {
            name: format!("Boss {} {entity}", name.trim()),
            zone,
            nation: match zone {
                21 => 0,
                z => (z - 1) % 10 + 1,
            },
            x: x as f32,
            z: z as f32,
            radius: BOSS_RADIUS_M,
            // (No level is sent here by the ordinary spot choice.)
            level: [0, 0],
            hunters: [0, 0],
            protos: vec![proto],
            natural: true,
            min_party: RAID_ONLY,
            removed: false,
            quest: false,
            mages: false,
        });
    }
    out
}

/// The hunts of a day that were made, so a restart does not start them again.
fn load_day(db: &Connection, day: i64) -> rusqlite::Result<(HashSet<String>, HashSet<String>)> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS natural_boss_hunts (
            day INTEGER NOT NULL, boss TEXT NOT NULL, bot TEXT NOT NULL,
            PRIMARY KEY (day, boss, bot))",
    )?;
    db.execute("DELETE FROM natural_boss_hunts WHERE day<?1", [day - 30])?;
    let mut q = db.prepare("SELECT boss,bot FROM natural_boss_hunts WHERE day=?1")?;
    let rows = q
        .query_map([day], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().unzip())
}

fn save_try(db: &Connection, day: i64, raid: &Raid) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    for (_, bot) in &raid.members {
        tx.execute(
            "INSERT OR IGNORE INTO natural_boss_hunts(day,boss,bot) VALUES (?1,?2,?3)",
            rusqlite::params![day, raid.pool, bot],
        )?;
    }
    tx.commit()
}

/// Whether a party is beaten: every one of its members fell and none is back.
fn beaten(party: impl Iterator<Item = u16>, fallen: &HashSet<u16>) -> bool {
    let mut party = party.peekable();
    party.peek().is_some() && party.all(|id| fallen.contains(&id))
}

impl super::Brain {
    /// The boss it was sent against, once its raid goes in.
    pub(super) fn raid_boss(&self) -> Option<u16> {
        self.raid
            .filter(|r| r.attacks)
            .map(|r| r.boss)
            .or_else(|| self.trip().and_then(|t| t.boss))
    }

    /// Whether its strikes may land on a rare boss.
    pub(super) fn strikes_bosses(&self) -> bool {
        self.raid.is_some() || self.trip().is_some_and(|t| t.boss.is_some())
    }
}

impl Squad {
    /// One look at the boss hunts (every tick; new ones every ten seconds of
    /// the raid hour). `day` counts local days, `hour` is the local hour.
    pub(super) fn raid_tick(
        &mut self,
        world: &World,
        config: &Config,
        db: &std::sync::Mutex<Connection>,
        now: u64,
        (day, hour): (i64, u32),
    ) {
        if !self.raids.list.is_empty() {
            self.lead_raids(world, config, db, now, day);
        }
        let started = *self.raids.started.get_or_insert(now);
        if hour != RAID_HOUR
            || now < started + START_MS
            || now < self.raids.next
            || config.boss_spots.is_empty()
        {
            return;
        }
        self.raids.next = now + 10_000;
        if self.raids.day != Some(day) {
            match load_day(&db.lock().unwrap(), day) {
                Ok((tried, bots)) => {
                    self.raids.tried = tried;
                    self.raids.bots = bots;
                    self.raids.retry.clear();
                    self.raids.day = Some(day);
                }
                Err(error) => {
                    tracing::warn!(%error, "boss hunts of the day unreadable; none is started");
                    self.raids.next = now + 60_000;
                    return;
                }
            }
        }
        let mut bosses = world.boss_view(&[1, 2, 11, 12, 21]);
        bosses.sort_by_key(|b| (std::cmp::Reverse(b.level), b.id));
        for boss in bosses {
            let Some(spot) = config.boss_spots.get(&boss.id) else {
                continue;
            };
            if self.raids.tried.contains(&spot.pool)
                || self.raids.list.iter().any(|r| r.pool == spot.pool)
                || self.raids.retry.get(&spot.pool).is_some_and(|&t| now < t)
            {
                continue;
            }
            let nations: &[u8] = match (boss.zone, day.rem_euclid(2)) {
                (21, 0) => &[1, 2],
                (21, _) => &[2, 1],
                (1 | 11, _) => &[1],
                _ => &[2],
            };
            if !nations
                .iter()
                .any(|&n| self.gather_raid(config, &boss, n, now))
            {
                self.raids.retry.insert(spot.pool.clone(), now + RETRY_MS);
            }
        }
    }

    /// Whether the bot may be called to a boss: hunting on its own or with
    /// bots only, on no trip, with potions, and not on a hunt today.
    fn may_raid(&self, config: &Config, slot: usize, zone: u8, nation: u8, level: [u8; 2]) -> bool {
        let b = &self.brains[slot];
        b.natural()
            && b.nat.is_some()
            && b.zone == zone
            && b.nation == nation
            && (level[0]..=level[1]).contains(&b.level)
            && b.plan == Plan::Hunt
            && b.hp > 0
            && b.raid.is_none()
            && b.war.is_none()
            && b.anchor.is_none()
            && b.room_until == 0
            && !b.trip_member
            && matches!(
                b.state,
                State::Idle { .. } | State::Walk | State::Rest | State::Fight { .. }
            )
            && !b.unsupplied(config)
            && !self.raids.bots.contains(&b.name)
            && !self.regrouping(slot)
            && b.party
                .is_none_or(|p| !self.held_party(Some(p)) && self.humans_in(p) == 0)
    }

    /// The hunting spot near the boss where its parties meet.
    fn meeting_spot(&self, config: &Config, boss_area: usize, nation: u8) -> Option<usize> {
        let at = &config.areas[boss_area];
        config
            .areas
            .iter()
            .enumerate()
            .filter(|(i, a)| {
                a.zone == at.zone
                    && a.natural
                    && !a.quest
                    && !a.mages
                    && a.min_party <= PARTY_FULL
                    && a.open(nation, true)
                    && !self.claims.claimed(*i)
            })
            .map(|(i, a)| ((a.x - at.x).hypot(a.z - at.z) - a.radius, i))
            .filter(|(far, _)| (MEET_M[0]..=MEET_M[1]).contains(far))
            .filter(|&(_, i)| {
                !config.terrain.has_zone(at.zone) || !config.route_to_area(i, nation).is_empty()
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, i)| i)
    }

    /// Forms the parties for a boss and sends them to the meeting spot. `false`
    /// when there are too few bots (or priests) of the right level.
    fn gather_raid(&mut self, config: &Config, boss: &MobView, nation: u8, now: u64) -> bool {
        let spot = &config.boss_spots[&boss.id];
        let need = need(boss.zone, &spot.name, spot.level);
        if config.terrain.has_zone(boss.zone) && config.route_to_area(spot.area, nation).is_empty()
        {
            return false;
        }
        let Some(meet) = self.meeting_spot(config, spot.area, nation) else {
            return false;
        };
        let mut free: Vec<usize> = (0..self.brains.len())
            .filter(|&i| self.may_raid(config, i, boss.zone, nation, need.level))
            .collect();
        // The higher levels first, by lot among those of about the same level
        // (owner rule: not always the same ones get rich).
        let lot = self.rng.next();
        free.sort_by_key(|&i| {
            let b = &self.brains[i];
            let turn = super::temple::turn_key(&HashMap::new(), &b.name, lot);
            (std::cmp::Reverse(b.level / 5), turn)
        });
        let (mut priests, mut fighters): (Vec<usize>, Vec<usize>) =
            free.into_iter().partition(|&i| self.brains[i].job == 4);
        self.share_places(&mut priests);
        self.share_places(&mut fighters);
        // One party more than the least when it can be filled.
        let full = priests.len().min(fighters.len() / (PARTY_FULL - PRIESTS));
        let count = if need.parties > 1 && full > need.parties {
            need.parties + 1
        } else {
            need.parties
        };
        let healers = PRIESTS.min(priests.len() / count);
        let strikers = (PARTY_FULL - healers).min(fighters.len() / count);
        if healers == 0 || healers + strikers < PARTY_LEAST {
            return false;
        }
        priests.truncate(healers * count);
        fighters.truncate(strikers * count);
        let mut raid = Raid {
            boss: boss.id,
            pool: spot.pool.clone(),
            name: spot.name.clone(),
            nation,
            area: spot.area,
            meet,
            needed: need.parties,
            members: Vec::new(),
            parties: HashSet::new(),
            fallen: HashSet::new(),
            attacks: false,
            until: now + MEET_MS,
            done: None,
        };
        for n in 0..count {
            // (Dealt out in turn: the parties are equally strong.)
            let party: Vec<usize> = fighters
                .iter()
                .copied()
                .skip(n)
                .step_by(count)
                .chain(priests.iter().copied().skip(n).step_by(count))
                .collect();
            for &m in &party {
                self.leave_party(m, now, true);
                let b = &mut self.brains[m];
                b.party_cd = 0;
                b.back = None;
                b.interrupt(now);
                b.raid = Some(Raider {
                    boss: boss.id,
                    attacks: false,
                });
                raid.members.push((b.id, b.name.clone()));
            }
            self.make_party(config, &party, now);
            let id = self.brains[party[0]].party.expect("a party");
            raid.parties.insert(id);
            let until = now + MEET_MS + FIGHT_MS + 10 * 60_000;
            if let Some(p) = self.parties.get_mut(&id) {
                p.until = p.until.max(until);
            }
            self.send_raiders(config, &party, meet, until);
        }
        tracing::info!(
            boss = raid.name,
            zone = boss.zone,
            nation,
            parties = count,
            members = raid.members.len(),
            meet = config.areas[meet].name,
            "natural bots gather for a boss"
        );
        self.raids.list.push(raid);
        true
    }

    fn send_raiders(&mut self, config: &Config, members: &[usize], area: usize, until: u64) {
        self.settle(members, &config.areas[area].protos, area);
        for &m in members {
            let b = &mut self.brains[m];
            b.area = area;
            b.area_until = until;
            b.fallback_area = false;
            b.quest_stay = false;
            b.hunt_empty_since = None;
            b.row_dirty = true;
        }
    }

    /// Takes a bot out of its hunt: it goes on hunting as usual.
    fn release_raider(&mut self, slot: usize, now: u64) {
        let b = &mut self.brains[slot];
        b.raid = None;
        b.area_until = now;
        b.zone_check = 0;
        b.avoid = None;
    }

    fn lead_raids(
        &mut self,
        world: &World,
        config: &Config,
        db: &std::sync::Mutex<Connection>,
        now: u64,
        day: i64,
    ) {
        let mut raids = std::mem::take(&mut self.raids.list);
        raids.retain_mut(|raid| {
            let at = &config.areas[raid.area];
            // Whoever left the party, its hunting or the zone is out of it.
            let mut out = Vec::new();
            raid.members.retain(|(id, name)| {
                let slot = Self::slot(*id);
                let b = &self.brains[slot];
                if b.name != *name {
                    raid.fallen.remove(id);
                    return false;
                }
                // The fallen stay in the party and come back: on foot, or
                // called by its mage (`party_summons`).
                let (x, z) = b.at();
                if b.hp == 0 || matches!(b.state, State::Dead { .. }) {
                    raid.fallen.insert(*id);
                } else if (x - at.x).hypot(z - at.z) <= BOSS_REACH / 10.0 {
                    raid.fallen.remove(id);
                }
                let stays = !matches!(b.state, State::Away)
                    && b.plan == Plan::Hunt
                    && b.zone == at.zone
                    && b.party.is_none_or(|p| raid.parties.contains(&p));
                if !stays {
                    out.push(slot);
                }
                stays
            });
            // A party whose last member fell before anyone was back is beaten.
            if raid.attacks {
                for &party in &raid.parties {
                    let of: Vec<usize> = raid
                        .members
                        .iter()
                        .map(|m| Self::slot(m.0))
                        .filter(|&s| self.brains[s].party == Some(party))
                        .collect();
                    if beaten(of.iter().map(|&s| self.brains[s].id), &raid.fallen) {
                        tracing::info!(
                            boss = raid.name,
                            nation = raid.nation,
                            members = of.len(),
                            "a boss beat a party of natural bots"
                        );
                        raid.members.retain(|m| !of.contains(&Self::slot(m.0)));
                        out.extend(of);
                    }
                }
            }
            for slot in out {
                self.release_raider(slot, now);
            }
            raid.parties.retain(|p| {
                raid.members
                    .iter()
                    .any(|m| self.brains[Self::slot(m.0)].party == Some(*p))
            });
            let slots: Vec<usize> = raid.members.iter().map(|(id, _)| Self::slot(*id)).collect();
            let alive = world
                .boss_view(&[config.areas[raid.area].zone])
                .iter()
                .any(|b| b.id == raid.boss);
            if !alive && raid.done.is_none() {
                raid.done = Some(now + if raid.attacks { AFTER_MS } else { 0 });
                if raid.attacks {
                    tracing::info!(
                        boss = raid.name,
                        nation = raid.nation,
                        left = slots.len(),
                        "natural bots killed a boss"
                    );
                }
            }
            let ends = slots.is_empty()
                || raid.done.is_some_and(|t| now >= t)
                || (raid.attacks && now >= raid.until);
            if !ends && !raid.attacks {
                let at = &config.areas[raid.meet];
                let there = slots
                    .iter()
                    .filter(|&&s| {
                        let (x, z) = self.brains[s].at();
                        (x - at.x).hypot(z - at.z) <= at.radius + 40.0
                    })
                    .count();
                let least = raid.needed * LEFT_LEAST;
                let healed = slots.iter().any(|&s| self.brains[s].job == 4);
                if there == slots.len() && there >= least
                    || now >= raid.until && there >= least && healed
                {
                    self.raids.tried.insert(raid.pool.clone());
                    self.raids
                        .bots
                        .extend(raid.members.iter().map(|m| m.1.clone()));
                    if let Err(error) = save_try(&db.lock().unwrap(), day, raid) {
                        tracing::warn!(%error, "boss hunt not saved");
                    }
                    raid.attacks = true;
                    raid.fallen.clear();
                    raid.until = now + FIGHT_MS;
                    self.send_raiders(config, &slots, raid.area, now + FIGHT_MS + 60_000);
                    for &s in &slots {
                        let b = &mut self.brains[s];
                        b.interrupt(now);
                        b.avoid = None;
                        b.forget_party_wait();
                        b.raid = Some(Raider {
                            boss: raid.boss,
                            attacks: true,
                        });
                    }
                    tracing::info!(
                        boss = raid.name,
                        nation = raid.nation,
                        members = slots.len(),
                        there,
                        "natural bots attack a boss"
                    );
                    return true;
                }
                if now < raid.until && slots.len() >= least {
                    return true;
                }
                // Too few are left or came: another try later in the hour.
                self.raids.retry.insert(raid.pool.clone(), now + RETRY_MS);
            } else if !ends {
                return true;
            }
            if raid.done.is_none() {
                tracing::info!(
                    boss = raid.name,
                    nation = raid.nation,
                    left = slots.len(),
                    attacked = raid.attacks,
                    "natural bots gave a boss up"
                );
            }
            for s in slots {
                self.release_raider(s, now);
            }
            false
        });
        self.raids.list = raids;
    }

    /// A boss hunt without the clock and the save (tests).
    #[cfg(test)]
    pub(crate) fn raid_tick_for_test(
        &mut self,
        world: &World,
        config: &Config,
        db: &std::sync::Mutex<Connection>,
        now: u64,
        day: i64,
    ) {
        self.raids.next = 0;
        self.raids.started = Some(0);
        self.raid_tick(world, config, db, now, (day, RAID_HOUR));
    }

    /// One line per hunt: the boss's health and what its members do (tests).
    #[cfg(test)]
    pub(crate) fn raid_report_for_test(&self, world: &World, config: &Config) -> Vec<String> {
        let view = world.boss_view(&[1, 2, 11, 12, 21]);
        self.raids
            .list
            .iter()
            .map(|r| {
                let boss = view.iter().find(|b| b.id == r.boss);
                let at = &config.areas[if r.attacks { r.area } else { r.meet }];
                let members: Vec<&super::Brain> = r
                    .members
                    .iter()
                    .map(|m| &self.brains[Self::slot(m.0)])
                    .collect();
                let far: Vec<u32> = members
                    .iter()
                    .map(|b| (b.at().0 - at.x).hypot(b.at().1 - at.z) as u32)
                    .collect();
                let on = members
                    .iter()
                    .filter(|b| matches!(b.state, State::Fight { mob } if mob == r.boss))
                    .count();
                format!(
                    "{} nation {} zone {} attacks {} parties {} members {} fallen {} on the boss {on} boss hp {:?} away {far:?}",
                    r.name,
                    r.nation,
                    at.zone,
                    r.attacks,
                    r.parties.len(),
                    members.len(),
                    r.fallen.len(),
                    boss.map(|b| (b.hp, b.max_hp)),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_boss_asks_for_the_owners_parties_and_levels() {
        let of = |zone, name, level| {
            let n = need(zone, name, level);
            (n.parties, n.level)
        };
        assert_eq!(of(21, "Kekurikekukaka", 30), (1, [20, 45]));
        assert_eq!(of(1, "Hyde", 45), (1, [40, 54]));
        assert_eq!(of(2, "Antares", 50), (1, [45, 54]));
        assert_eq!(of(2, "attila", 85), (2, [55, 255]));
        assert_eq!(of(11, "Shaula", 75), (2, [65, 255]));
        assert_eq!(of(12, "Deruvish founder", 100), (2, [65, 255]));
        for name in ["Troll King", "Talos", "Snake Queen", "Harpy Queen"] {
            assert_eq!(of(11, name, 110), (3, [65, 255]), "{name}");
        }
    }

    #[test]
    fn a_party_is_beaten_only_when_all_of_it_fell() {
        let fallen = HashSet::from([1, 2, 3]);
        assert!(beaten([1, 2, 3].into_iter(), &fallen));
        assert!(!beaten([1, 2, 3, 4].into_iter(), &fallen), "one stands");
        assert!(!beaten([].into_iter(), &fallen));
    }

    #[test]
    fn a_days_hunts_are_kept_over_a_restart() {
        let db = Connection::open_in_memory().unwrap();
        assert!(load_day(&db, 5).unwrap().0.is_empty());
        let raid = Raid {
            boss: 1,
            pool: "1:hyde".into(),
            name: "Hyde".into(),
            nation: 1,
            area: 0,
            meet: 0,
            needed: 1,
            members: vec![(1, "A".into()), (2, "B".into())],
            parties: HashSet::new(),
            fallen: HashSet::new(),
            attacks: false,
            until: 0,
            done: None,
        };
        save_try(&db, 5, &raid).unwrap();
        let (tried, bots) = load_day(&db, 5).unwrap();
        assert!(tried.contains("1:hyde") && bots.contains("A") && bots.contains("B"));
        assert!(load_day(&db, 6).unwrap().0.is_empty(), "a new day");
    }
}
