//! The long life of a hunter (part of `hunt_bot`): the roster table, parties,
//! heals, experience and levels, area changes, town visits, closed zones,
//! logins and logouts. Everything here is server-only: parties are never in
//! `Hub::parties`, nobody is healed or buffed but hunters.
use super::*;
use std::collections::BTreeMap;

/// Seconds a natural bot stands in town on a supply or quest stop.
const NATURAL_TOWN_SECONDS: [u64; 2] = [20, 50];
/// Minutes a natural bot whose day's play is spent spends in town (selling,
/// other stalls, anvil) before it logs out or stands at its stall.
const REST_VISIT_MINUTES: [u64; 2] = [2, 4];
/// Meanwhile it walks about: this far from its town's start at most (metres).
const STROLL_M: f32 = 45.0;

// ---- Roster table --------------------------------------------------------

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("hunt_bots.sql"))
}

pub(super) fn valid_spec(job: u8, spec: &str) -> bool {
    match job {
        1 => spec.is_empty(),
        2 => matches!(spec, "archer" | "assassin"),
        3 => matches!(spec, "fire" | "ice" | "lightning"),
        _ => matches!(spec, "smite" | "wrath"),
    }
}

/// Reads the saved hunters. Rows that cannot be used (bad values, a name a
/// character uses since, a repeated name) are skipped with a warning and
/// returned as names to delete. A missing table is an empty roster.
pub(super) fn load_roster(
    db: &Connection,
    config: &Config,
    creation: &CreationRules,
    taken: &HashSet<String>,
) -> (Vec<Identity>, Vec<String>) {
    let Ok(mut query) = db.prepare(
        "SELECT name,nation,race,job,spec,face,hair,level,xp,seed,zone,area,x,z,online,
                next_login,session_end,born FROM hunt_bots ORDER BY name",
    ) else {
        return (Vec::new(), Vec::new());
    };
    let rows = query.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Identity {
                name: r.get(0)?,
                nation: r.get(1)?,
                race: r.get(2)?,
                job: r.get(3)?,
                spec: r.get(4)?,
                face: r.get(5)?,
                hair: r.get(6)?,
                level: r.get(7)?,
                xp: u64::try_from(r.get::<_, i64>(8)?).unwrap_or(0),
                seed: r.get::<_, i64>(9)? as u64,
                zone: r.get(10)?,
                area: r.get(11)?,
                x: r.get(12)?,
                z: r.get(13)?,
                next_login: u64::try_from(r.get::<_, i64>(15)?).unwrap_or(0),
                session_end: u64::try_from(r.get::<_, i64>(16)?).unwrap_or(0),
                born: u64::try_from(r.get::<_, i64>(17)?).unwrap_or(0),
                resume: r.get::<_, i64>(14)? != 0,
                dirty: false,
                nat: None,
            },
        ))
    });
    let (mut good, mut drop) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let Ok(rows) = rows else {
        return (good, drop);
    };
    for row in rows {
        let Ok((name, ident)) = row else {
            tracing::warn!("a hunt_bots row could not be read and is skipped");
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let fault = if taken.contains(&lower) {
            Some("a character uses the name")
        } else if !seen.insert(lower) {
            Some("repeated name")
        } else if !(4..=20).contains(&name.len())
            || !crate::characters::valid_name_chars(name.as_bytes())
        {
            Some("invalid name")
        } else if !matches!(ident.nation, 1 | 2)
            || !(1..=4).contains(&ident.job)
            || !valid_spec(ident.job, &ident.spec)
            || ident.face > 2
            || ident.hair > 2
            || ident.level == 0
            || ident.level > config.settings.max_level
            || !ident.x.is_finite()
            || !ident.z.is_finite()
            || creation
                .base_stats(ident.race, class_for(ident.nation, ident.job, ident.level))
                .is_none()
            || !config
                .areas
                .iter()
                .any(|a| a.zone == ident.zone && a.hunters[usize::from(ident.nation) - 1] > 0)
        {
            Some("invalid values")
        } else {
            None
        };
        match fault {
            Some(why) => {
                tracing::warn!(name = %name, why, "hunt_bots row skipped");
                drop.push(name);
            }
            None => good.push(ident),
        }
    }
    (good, drop)
}

/// Writes the changed rows and removes the retired ones in one transaction.
pub(super) fn save_roster(
    db: &Connection,
    rows: &[(Identity, bool)],
    deletes: &[String],
) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    let stamp = i64::try_from(skills::now_ms() / 1000).unwrap_or(0);
    let natural: Vec<(&Identity, bool)> = rows
        .iter()
        .filter(|(i, _)| i.nat.is_some())
        .map(|(i, online)| (i, *online))
        .collect();
    super::natural::save(&tx, &natural, stamp)?;
    {
        let mut upsert = tx.prepare(
            "INSERT INTO hunt_bots(name,nation,race,class,job,spec,face,hair,level,xp,seed,zone,
                area,x,z,online,next_login,session_end,born,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
             ON CONFLICT(name) DO UPDATE SET nation=?2,race=?3,class=?4,job=?5,spec=?6,face=?7,
                hair=?8,level=?9,xp=?10,seed=?11,zone=?12,area=?13,x=?14,z=?15,online=?16,
                next_login=?17,session_end=?18,born=?19,updated_at=?20",
        )?;
        for (i, online) in rows.iter().filter(|(i, _)| i.nat.is_none()) {
            upsert.execute(rusqlite::params![
                i.name,
                i.nation,
                i.race,
                class_for(i.nation, i.job, i.level),
                i.job,
                i.spec,
                i.face,
                i.hair,
                i.level,
                i64::try_from(i.xp).unwrap_or(i64::MAX),
                i.seed as i64,
                i.zone,
                i.area,
                f64::from(i.x),
                f64::from(i.z),
                i64::from(*online),
                i64::try_from(i.next_login).unwrap_or(0),
                i64::try_from(i.session_end).unwrap_or(0),
                i64::try_from(i.born).unwrap_or(0),
                stamp,
            ])?;
        }
        let mut remove = tx.prepare("DELETE FROM hunt_bots WHERE name=?1")?;
        for name in deletes {
            remove.execute([name])?;
        }
    }
    tx.commit()
}

// ---- Party views ---------------------------------------------------------

/// The way back to town (see `Brain::legs_back`).
pub(super) enum Back {
    Legs(Vec<Leg>),
    Later,
    No,
}

/// What a hunter knows about a party member at the start of a tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ally {
    pub job: u8,
    pub covered: u8,
    pub heading: i16,
    pub id: u16,
    pub zone: u8,
    pub hp: u16,
    pub max_hp: u16,
    /// Position in decimetres.
    pub x: f32,
    pub z: f32,
    pub alive: bool,
    pub resting: bool,
    pub fighting: Option<u16>,
    /// Hunting (not travelling to town or out of the zone).
    pub hunting: bool,
    /// Alive and on its way back to the spot, or in its town for supplies.
    pub coming: bool,
}

/// A hunter's party at the start of a tick.
#[derive(Clone, Debug)]
pub(super) struct PartyInfo {
    pub leader: u16,
    pub members: Vec<Ally>,
    pub human_fighter: bool,
    pub human_target: Option<u16>,
    /// The monster the whole party attacks (`set_focus`).
    pub focus: Option<u16>,
    /// A mage party's plan of this tick.
    pub mages: Option<std::sync::Arc<mages::Order>>,
    /// The spot an ordinary party hunts at in disguise.
    pub disguised: Option<usize>,
}

impl PartyInfo {
    /// Picks the party's one focus target (owner rule: a party always
    /// attacks the same monster, so it dies fast and the damage taken is
    /// halved): a player's target, else the field lead's, else the monster
    /// most members fight (ties: the lowest health percent). None when
    /// nobody fights yet, then the lead chooses. Only live monsters count.
    pub(super) fn set_focus(&mut self, view: &[MobView], previous: Option<u16>) {
        let live = |id: u16| view.iter().find(|m| m.id == id && m.hp > 0);
        let focus = self.human_target.and_then(live).map(|m| m.id).or_else(|| {
            self.leader()
                .filter(|l| l.alive && l.hunting)
                .and_then(|l| l.fighting)
                .and_then(live)
                .map(|m| m.id)
        });
        self.focus = focus.or_else(|| {
            let mut votes: Vec<(u16, u32)> = Vec::new();
            for m in self.members.iter().filter(|m| m.alive && m.hunting) {
                let Some(id) = m.fighting.and_then(live).map(|m| m.id) else {
                    continue;
                };
                match votes.iter_mut().find(|v| v.0 == id) {
                    Some(v) => v.1 += 1,
                    None => votes.push((id, 1)),
                }
            }
            let percent = |id: u16| {
                live(id).map_or(100, |m| u64::from(m.hp) * 100 / u64::from(m.max_hp.max(1)))
            };
            // The last tick's focus stays while it is among the best-voted.
            let top = votes.iter().map(|v| v.1).max().unwrap_or(0);
            if let Some(p) = previous.filter(|p| votes.iter().any(|v| v.0 == *p && v.1 == top)) {
                return Some(p);
            }
            votes
                .into_iter()
                .min_by(|a, b| {
                    b.1.cmp(&a.1)
                        .then(percent(a.0).cmp(&percent(b.0)))
                        .then(a.0.cmp(&b.0))
                })
                .map(|v| v.0)
        });
    }

    pub(super) fn has_fighter(&self) -> bool {
        self.human_fighter || self.members.iter().any(|m| m.job != 4)
    }
    pub(super) fn leader(&self) -> Option<&Ally> {
        self.members.iter().find(|m| m.id == self.leader)
    }
}

/// A server-only party (never in `Hub::parties`).
pub(super) struct Party {
    pub leader: u16,
    pub members: Vec<u16>,
    pub until: u64,
    /// Who got the last item of its loot: the next one goes to the member after.
    pub looted: u16,
}

/// Most priests a natural party of `size` members takes (owner rule): one up
/// to six members, two at seven or eight; the rest are attackers.
pub(super) const fn priest_cap(size: usize) -> usize {
    if size >= 7 { 2 } else { 1 }
}

/// What the stepping code needs besides the hunters and the world.
pub(crate) struct Deps<'a> {
    pub catalog: &'a Catalog,
    pub creation: &'a CreationRules,
    /// The server's experience rate in percent (100 is 1x).
    pub exp_percent: u32,
    /// The server's Noah rate in percent (100 is 1x).
    pub coin_percent: u32,
    /// The starter kits (new natural bots start with one).
    pub starters: Option<&'a crate::starter::Catalog>,
}

/// Counters of what happened (reports and tests).
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Counters {
    /// Area spells of mage parties and the monsters they struck.
    pub area_casts: usize,
    pub area_hits: usize,
    /// Monsters of the pack when those spells landed.
    pub area_possible: usize,
    /// Of them on a monster no ice spell had slowed; monsters killed; blows its
    /// members took.
    pub area_unslowed: usize,
    pub area_kills: usize,
    pub mage_blows: usize,
    pub logins: usize,
    pub logouts: usize,
    pub transfers: usize,
    pub level_ups: usize,
    pub area_changes: usize,
    /// Travel-gate warps of natural bots and the fees they paid.
    pub gate_warps: usize,
    pub gate_coins: u64,
    pub town_visits: usize,
    pub parties_formed: usize,
    pub heals: usize,
    pub hp_buffs: usize,
    pub armour_buffs: usize,
    pub wolf_recipients: usize,
    pub swift_buffs: usize,
    /// Party members a natural mage summoned to the spot.
    pub party_summons: usize,
    pub hp_potions: usize,
    pub mp_potions: usize,
    pub loot_walks: usize,
    pub stall_recoveries: usize,
}

/// Zones closed to ordinary play right now.
#[derive(Default, Clone)]
pub(crate) struct Closed {
    pub gates: crate::events::Gates,
    pub invaded: Vec<u8>,
}

impl Closed {
    fn applies(&self, zone: u8, nation: u8) -> bool {
        self.gates.invasion == Some(zone)
            || self.invaded.contains(&zone)
            || self.gates.exit(zone, nation, false).is_some()
    }
}

// ---- Experience ----------------------------------------------------------

/// The server's low-level penalty (known 1453 behaviour, as for players).
fn penalty(mob_level: u8, level: u8) -> u64 {
    match i16::from(mob_level) - i16::from(level) {
        ..=-14 => 20,
        -13..=-8 => 50,
        -7..=-2 => 80,
        _ => 100,
    }
}

impl Config {
    /// The cached route point nearest to `at` (within 150 m) over every area of
    /// the zone and nation: (area, index of the leg, distance).
    pub(super) fn nearest_route_point(
        &self,
        zone: u8,
        nation: u8,
        at: (f32, f32),
    ) -> Option<(usize, usize, f32)> {
        let mut best: Option<(usize, usize, f32)> = None;
        for (i, area) in self.areas.iter().enumerate() {
            if area.zone != zone || !area.open(nation, true) {
                continue;
            }
            for (k, &(x, z, _)) in self.route_to_area(i, nation).iter().enumerate() {
                let d = (x - at.0).hypot(z - at.1);
                if d <= 150.0 && best.is_none_or(|b| d < b.2) {
                    best = Some((i, k, d));
                }
            }
        }
        best
    }

    /// The area of the zone and nation that `at` lies in (or within 15 m of); the nearest centre wins.
    pub(super) fn nearest_area(&self, zone: u8, nation: u8, at: (f32, f32)) -> Option<usize> {
        self.areas
            .iter()
            .enumerate()
            .filter(|(_, a)| a.zone == zone && a.open(nation, true))
            .map(|(i, a)| (i, (a.x - at.0).hypot(a.z - at.1)))
            .filter(|&(i, d)| d <= self.areas[i].radius + 15.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Percent of the server's reward a hunter of `level` earns.
    fn exp_share(&self, level: u8) -> f64 {
        self.settings
            .exp_percent
            .iter()
            .rev()
            .find(|row| row[0] <= f32::from(level))
            .map_or(0.0, |row| f64::from(row[1]) / 100.0)
    }

    /// Whether the level table is loaded (hunters level up).
    fn levelling(&self) -> bool {
        !self.thresholds.is_empty()
    }

    /// Experience a kill pays one hunter alone.
    fn kill_xp(&self, deps: &Deps, level: u8, prototype: u16, mob_level: u8) -> f64 {
        let reward = f64::from(self.rewards.get(&prototype).copied().unwrap_or(0));
        reward * penalty(mob_level, level) as f64 / 100.0 * f64::from(deps.exp_percent) / 100.0
            * self.exp_share(level)
    }

    /// Expected experience an hour for a hunter hunting in an area (drift).
    fn drift_xp_per_hour(&self, deps: &Deps, area: &Area, level: u8) -> f64 {
        let rewards: Vec<f64> = area
            .protos
            .iter()
            .filter_map(|p| self.rewards.get(p))
            .map(|&r| f64::from(r))
            .collect();
        if rewards.is_empty() {
            return 0.0;
        }
        let average = rewards.iter().sum::<f64>() / rewards.len() as f64;
        let mid = (area.level[0] + area.level[1]) / 2;
        average * penalty(mid, level) as f64 / 100.0 * f64::from(deps.exp_percent) / 100.0
            * self.exp_share(level)
            * f64::from(self.settings.drift_kills_per_hour)
    }

    /// Head count of the areas' full roster.
    pub(crate) fn full_count(&self) -> usize {
        self.areas.iter().flat_map(|a| a.hunters).sum()
    }

    /// Sets the administrator head count (`op bots hunter`); the hunters log
    /// in or out over the next manage ticks.
    pub(crate) fn set_wanted(&self, count: usize) {
        self.wanted
            .store(count, std::sync::atomic::Ordering::Relaxed);
    }

    /// The head count hunters are brought to: the administrator's, at most
    /// the full roster.
    pub(crate) fn wanted(&self) -> usize {
        self.wanted
            .load(std::sync::atomic::Ordering::Relaxed)
            .min(self.full_count())
    }

    /// Head count wanted per zone and nation (Karus, El Morad): the areas'
    /// counts, scaled down to the administrator's head count (largest
    /// remainders first, ties to the earlier zone).
    pub(crate) fn targets(&self) -> BTreeMap<(u8, u8), usize> {
        self.targets_for(self.wanted())
    }

    /// `targets` for a head count read once by the caller.
    fn targets_for(&self, wanted: usize) -> BTreeMap<(u8, u8), usize> {
        let wanted = wanted.min(self.full_count());
        let mut out: BTreeMap<(u8, u8), usize> = BTreeMap::new();
        for area in &self.areas {
            for nation in [1u8, 2] {
                *out.entry((area.zone, nation)).or_default() +=
                    area.hunters[usize::from(nation) - 1];
            }
        }
        out.retain(|_, n| *n > 0);
        let total = self.full_count();
        if wanted >= total {
            return out;
        }
        let mut shares: Vec<((u8, u8), usize, usize)> = out
            .iter()
            .map(|(&key, &n)| (key, n * wanted / total, n * wanted % total))
            .collect();
        let mut left = wanted - shares.iter().map(|s| s.1).sum::<usize>();
        let mut by_remainder: Vec<usize> = (0..shares.len()).collect();
        by_remainder.sort_by_key(|&i| std::cmp::Reverse(shares[i].2));
        for i in by_remainder {
            if left == 0 {
                break;
            }
            shares[i].1 += 1;
            left -= 1;
        }
        shares
            .into_iter()
            .filter(|s| s.1 > 0)
            .map(|(key, n, _)| (key, n))
            .collect()
    }

    /// Whether the area suits a hunter of this level.
    pub(super) fn suits(&self, area: &Area, level: u8) -> bool {
        level.saturating_add(2) >= area.level[0]
            && level <= area.level[1].saturating_add(self.settings.outgrown_above)
    }

    /// The zone's areas have nothing left for a hunter of this level.
    fn outgrown(&self, zone: u8, nation: u8, level: u8) -> bool {
        (zone == 21 && level >= self.settings.moradon_leave_level)
            || !self.areas.iter().any(|a| {
                a.zone == zone && a.hunters[usize::from(nation) - 1] > 0 && self.suits(a, level)
            })
    }
}

/// What a supply trip does (`Brain::supply_npc`).
pub(super) enum NpcTrip {
    /// Walk this path to a shop NPC that sells what is missing.
    Walk(Vec<(f32, f32)>),
    /// The path is not found yet: ask again next tick.
    Later,
    /// Use the town command.
    Command,
}

/// A supply trip walks to a shop NPC when that is at most this share of the
/// walking after the town command.
const NPC_WALK_SHARE: f32 = 1.3;

/// A follower this far from its leader catches up over a long search or a gate (metres).
const CATCH_UP_M: f32 = 120.0;

impl Brain {
    /// Where it hunts, for the report of a simulation.
    #[cfg(test)]
    pub(super) fn spot_for_test(&self, config: &Config) -> String {
        match self.trip() {
            Some(trip) => format!("trip to {}", trip.zone),
            None => format!("{} {}", self.zone, config.areas[self.area].name),
        }
    }

    /// Adds experience; returns whether the level changed.
    pub(super) fn gain(&mut self, config: &Config, amount: f64) -> bool {
        if !config.levelling() || amount <= 0.0 {
            return false;
        }
        #[cfg(test)]
        if self.nat.is_some() && self.area < config.areas.len() {
            let mut log = super::SPOT_LOG.lock().unwrap();
            log.entry((self.spot_for_test(config), self.level))
                .or_default()[2] += amount;
        }
        self.xp_frac += amount;
        let whole = self.xp_frac.floor();
        self.xp_frac -= whole;
        self.xp = self.xp.saturating_add(whole as u64);
        self.row_dirty = true;
        let max = if self.nat.is_some() {
            super::natural::MAX_LEVEL
        } else {
            config.settings.max_level
        };
        let mut changed = false;
        loop {
            let need = config
                .thresholds
                .get(usize::from(self.level))
                .copied()
                .unwrap_or(0);
            if need == 0 {
                break;
            }
            if self.level >= max {
                self.xp = self.xp.min(need.saturating_sub(1));
                break;
            }
            if self.xp < need {
                break;
            }
            self.xp -= need;
            self.level += 1;
            changed = true;
        }
        if changed {
            self.leveled = true;
            if self.veteran()
                && let Some(nat) = self.nat.as_mut()
            {
                // Its day covers the events from now on.
                nat.offset = super::veterans::day_offset(&self.name, self.level);
                nat.day = nat.today(crate::skills::now_ms());
            }
        }
        changed
    }
}

/// Recomputes a hunter that gained levels: class, stats, HP, skills and, when
/// a new gear tier or plus bracket opened, its gear. Returns whether others
/// must see the hunter anew (new class or look).
pub(super) fn relevel(
    config: &Config,
    deps: &Deps,
    brain: &mut Brain,
    session: &mut Session,
) -> anyhow::Result<bool> {
    let level = brain.level;
    let class = class_for(brain.nation, brain.job, level);
    let changed_class = session.character.class != class;
    let base = deps
        .creation
        .base_stats(brain.race, class)
        .ok_or_else(|| anyhow::anyhow!("no creation stats for class {class}"))?;
    session.character.class = class;
    session.character.stats = if brain.nat.is_some() {
        builds::stats(base, brain.job, level)
    } else {
        allocate(
            base,
            config.settings.stat_weights[&brain.job.to_string()],
            points_for(level),
        )
    };
    session.progress.level = level;
    if brain.nat.is_some() {
        session.progress.points = builds::skill_points(brain.job, &brain.spec, level, brain.seed);
        brain.points = session.progress.points;
    }
    let before: Vec<u32> = session.equipment.iter().map(|i| i.id).collect();
    let key = gear_key(config, brain.job, &brain.spec, level);
    if brain.nat.is_some() {
        // A natural bot keeps what it owns; a new level may open an item it carries.
        if let Some(nat) = brain.nat.as_mut() {
            if let Some(econ) = config.economy() {
                nat.enchants = econ.enchants();
            }
            nat.gear = builds::GearPref::for_bot(brain.job, brain.seed)
                .with_spec(&brain.spec)
                .with_base(base)
                .at_level(level);
            nat.strip_ineligible(deps.catalog, &session.character, level);
            nat.equip_better(
                deps.catalog,
                &session.character,
                level,
                brain.job == 2 && brain.spec == "archer",
            );
            session.equipment = nat.equip;
            session.inventory = nat.bag;
        }
    } else if key != brain.gear {
        let mut dressed = session.clone();
        match dress_seeded(
            config,
            deps.catalog,
            &mut dressed,
            brain.job,
            &brain.spec,
            brain.seed,
        ) {
            Ok(spec) => {
                session.equipment = dressed.equipment;
                brain.spec = spec;
                brain.gear = gear_key(config, brain.job, &brain.spec, level);
            }
            Err(error) => tracing::warn!(%error, name = %brain.name, "hunter keeps its gear"),
        }
    }
    let after: Vec<u32> = session.equipment.iter().map(|i| i.id).collect();
    let stats =
        deps.catalog
            .calculate(&session.character, &session.progress, &session.equipment)?;
    session.skills.set_limits(stats.hp.max(50), stats.mp);
    session.skills.hp = session.skills.max_hp;
    session.max_exp = config
        .thresholds
        .get(usize::from(level))
        .map_or(0, |&t| t as u32);
    session.rewards.experience = brain.xp.min(u64::from(u32::MAX)) as u32;
    brain.stats = stats;
    brain.charisma = u16::from(session.character.stats[4]);
    let pursuit = brain.supplies.pursuit;
    let progress = brain.supplies.progress;
    let active_buffs = brain.supplies.buffs;
    let tier = brain.supplies.tier;
    let mut old = std::mem::take(&mut brain.supplies);
    brain.supplies = support::Supplies::new(session.skills.max_mana);
    brain.supplies.tier = tier;
    if brain.natural() && brain.hp > 0 {
        brain.supplies.buffs = active_buffs;
        brain.supplies.keep_gifts(&mut old);
    }
    brain.supplies.pursuit = pursuit;
    brain.supplies.progress = progress;
    brain.max_hp = session.skills.max_hp.saturating_add(brain.hp_buff());
    brain.hp = brain.max_hp;
    if brain.natural() {
        session.skills.max_hp = brain.max_hp;
        session.skills.hp = brain.hp;
    }
    if matches!(brain.state, State::Dead { .. }) {
        // A natural bot that lost a level to its death stays dead.
        brain.hp = 0;
        session.skills.hp = 0;
    }
    brain.dirty = true;
    brain.row_dirty = true;
    let fighting = match brain.nat.as_deref() {
        Some(nat) => natural::effective_spec(deps.catalog, nat, brain.job, &brain.spec),
        None => brain.spec.clone(),
    };
    brain.role = role_of(brain.job, &fighting);
    if brain.nat.is_some() {
        brain.refit_kit(config, class, &fighting);
    } else {
        let (skills, heals) = carry_skills(
            config,
            brain.job,
            &fighting,
            level,
            brain.nation,
            &mut brain.rng,
        );
        brain.skills = skills;
        brain.heals = heals;
    }
    brain.cast = None;
    brain.heal = None;
    Ok(changed_class || before != after)
}

// ---- The lives of the brains --------------------------------------------

impl Brain {
    pub(super) fn ally(&self) -> Ally {
        Ally {
            job: self.job,
            covered: self.covered(),
            heading: self.heading,
            id: self.id,
            zone: self.zone,
            hp: self.hp,
            max_hp: self.max_hp,
            x: self.x,
            z: self.z,
            alive: self.hp > 0 && !matches!(self.state, State::Dead { .. } | State::Away),
            resting: matches!(self.state, State::Rest),
            fighting: match self.state {
                State::Fight { mob } if !self.beside => Some(mob),
                _ => None,
            },
            // A member on a trip of its own (walking back included) is no
            // hunter of the party yet: nobody holds or waits for it.
            hunting: self.fielding() && !self.trip_member,
            coming: self.trip_member && matches!(self.plan, Plan::Hunt | Plan::Visit(_)),
        }
    }

    /// Stops what the hunter does so its plan can change now.
    pub(super) fn interrupt(&mut self, now: u64) {
        self.supplies.cancel();
        if std::mem::take(&mut self.anvil_walk) || self.anvil_due {
            self.anvil_due = false;
            self.anvil_backoff = economy::ANVIL_BACKOFF_CHECKS;
        }
        self.cast = None;
        self.area_cast = None;
        self.heal = None;
        self.path.clear();
        // A walk to a travel gate belongs to the old plan: the next arrival
        // (town, exit) must not warp the bot.
        self.gate_hop = None;
        self.field_visit = false;
        self.chase_at = None;
        self.follow_at = None;
        if !matches!(self.state, State::Dead { .. } | State::Away) {
            self.state = State::Idle { until: now };
        }
    }

    /// The identity to save.
    pub(super) fn identity(&self, config: &Config) -> Identity {
        // (Out of the war it is where it was called from.)
        let (zone, x, z) = match &self.war {
            Some(w) => w.home,
            None => (self.zone, self.x, self.z),
        };
        Identity {
            name: self.name.clone(),
            nation: self.nation,
            race: self.race,
            job: self.job,
            spec: self.spec.clone(),
            face: self.face,
            hair: self.hair,
            level: self.level,
            xp: self.xp,
            seed: self.seed,
            zone,
            area: config.areas[self.area].name.clone(),
            x: x / 10.0,
            z: z / 10.0,
            next_login: 0,
            session_end: self.session_end,
            born: self.born,
            resume: true,
            dirty: false,
            nat: self.nat.clone(),
        }
    }

    /// The way back to the town start along the cached route of `area`: a
    /// short search inside the area, then the route reversed.
    pub(super) fn legs_back(&mut self, config: &Config, area_index: usize) -> Back {
        let area = &config.areas[area_index];
        let Some(route) = config.route(area.zone, self.nation) else {
            return Back::No;
        };
        let start = config.start_of(route);
        let here = self.at();
        let cached = config.route_to_area(area_index, self.nation);
        if cached.is_empty() && config.terrain.has_zone(area.zone) {
            return Back::No;
        }
        let anchor = cached.last().map_or((area.x, area.z), |&(x, z, _)| (x, z));
        let mut legs: Vec<Leg> = Vec::new();
        // Inside the area first, then the cached way back to the start.
        let near_anchor = (here.0 - anchor.0).hypot(here.1 - anchor.1) <= 6.0;
        // Standing on the cached route: walk back from the nearest waypoint.
        let dist = |&(x, z, _): &Leg| (here.0 - x).hypot(here.1 - z);
        let on_route = cached
            .iter()
            .enumerate()
            .filter(|&(_, l)| dist(l) <= 6.0)
            .min_by(|a, b| dist(a.1).total_cmp(&dist(b.1)))
            .map(|(k, _)| k);
        if !near_anchor && on_route.is_none() {
            match config.find_path(self.zone, here, anchor, 6_000) {
                Found::Path(leg) => legs.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
                Found::Missing if config.terrain.has_zone(self.zone) => return Back::No,
                Found::Missing => legs.push((anchor.0, anchor.1, None)),
                Found::Later => return Back::Later,
            }
        }
        let keep = if near_anchor {
            cached.len()
        } else {
            on_route.map_or(cached.len(), |k| k + 1)
        };
        legs.extend(cached[..keep].iter().rev().copied());
        legs.push((start.0, start.1, None));
        Back::Legs(legs)
    }

    /// The way back to the town start for a hunter that is on no area: to the
    /// nearest point of a cached route, then that route reversed.
    pub(super) fn legs_back_near(&mut self, config: &Config) -> Back {
        let Some((area_index, k, _)) =
            config.nearest_route_point(self.zone, self.nation, self.at())
        else {
            return Back::No;
        };
        let area = &config.areas[area_index];
        let Some(route) = config.route(area.zone, self.nation) else {
            return Back::No;
        };
        let start = config.start_of(route);
        let cached = config.route_to_area(area_index, self.nation);
        let here = self.at();
        let mut legs: Vec<Leg> = Vec::new();
        let (px, pz, _) = cached[k];
        if (px - here.0).hypot(pz - here.1) > 6.0 {
            match config.find_path(self.zone, here, (px, pz), 6_000) {
                Found::Path(leg) => legs.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
                Found::Missing => return Back::No,
                Found::Later => return Back::Later,
            }
        }
        legs.extend(cached[..=k].iter().rev().copied());
        legs.push((start.0, start.1, None));
        Back::Legs(legs)
    }

    /// Walks to the town start of the route (through the area's route backwards).
    /// Returns false when the walk could not be planned yet.
    pub(super) fn go_town(&mut self, config: &Config, now: u64) -> bool {
        let area = &config.areas[self.area];
        // A natural bot goes to the town of the zone it stands in (its spot
        // may be in another one, e.g. right after a zone change).
        let town_zone = if self.natural() { self.zone } else { area.zone };
        let Some(route) = config.route(town_zone, self.nation) else {
            if self.natural() {
                // No way out of the area to route: the visit is done where it stands.
                self.arrive(config, now);
                return true;
            }
            return false;
        };
        let start = config.start_of(route);
        let here = self.at();
        if (here.0 - start.0).hypot(here.1 - start.1) <= 12.0 {
            self.arrive(config, now);
            return true;
        }
        // A natural bot goes to town the way a player does, with the town
        // command, wherever the zone allows it and its whole party can use
        // it; a supply trip may instead walk to a shop NPC nearby when that
        // is no more than 130 % of the walk back after the command
        // (`supply_npc`).
        self.field_visit = false;
        if self.party_command && self.rest_for_town(config, town_zone) {
            return true;
        }
        if self.natural()
            && self.party_command
            && self.party_rest
            && self.town_command_place(config, town_zone)
        {
            // A party member is under half its HP: the party heals and then
            // takes the town command together (owner rule).
            self.state = State::Rest;
            return true;
        }
        if self.natural() && self.party_command && self.town_command_allowed(config, town_zone) {
            // A party keeps together: it takes the command, never a walk to
            // a shop one member chose alone.
            if self.plan == Plan::Visit(None) && self.party.is_none() {
                match self.supply_npc(config, here, start) {
                    NpcTrip::Walk(leg) => {
                        search::town_event(1);
                        self.field_visit = true;
                        self.walk_tag = search::TOWN;
                        self.set_path(&leg);
                        self.state = State::Walk;
                        self.packet_due = true;
                        return true;
                    }
                    NpcTrip::Later => {
                        self.pause_for(now, config.settings.tick_ms);
                        return true;
                    }
                    NpcTrip::Command => {}
                }
            }
            search::town_event(0);
            self.town_return(config, start);
            self.arrive(config, now);
            return true;
        }
        if self.zone == 21 && !config.terrain.connected(self.zone, here, start) {
            match config.town_legs(self.zone, here, start, 12_000) {
                Back::Legs(legs) => {
                    self.set_legs(&legs);
                    self.state = State::Walk;
                    self.packet_due = true;
                    return true;
                }
                Back::Later => {
                    self.pause_for(now, config.settings.tick_ms);
                    return true;
                }
                Back::No => {}
            }
        }
        if self.natural() && config.terrain.has_zone(self.zone) {
            search::town_event(2);
            tracing::info!(
                bot = self.name,
                zone = self.zone,
                area_zone = area.zone,
                town_zone,
                plan = ?self.plan,
                party = ?self.party,
                party_command = self.party_command,
                hp = self.hp,
                max_hp = self.max_hp,
                "natural bot walks to town"
            );
        }
        // Back along the way of the area the hunter stands in (it may not have
        // reached the area it was sent to); far from every area, a search.
        let from = config
            .nearest_area(self.zone, self.nation, here)
            .unwrap_or(self.area);
        let mut back = self.legs_back(config, from);
        if matches!(back, Back::No) {
            back = self.legs_back_near(config);
        }
        if matches!(back, Back::No) {
            back = match config.find_path(self.zone, here, start, 80_000) {
                Found::Path(leg) => {
                    Back::Legs(leg.into_iter().map(|(x, z)| (x, z, None)).collect())
                }
                Found::Later => Back::Later,
                Found::Missing => Back::No,
            };
        }
        // A travel gate may shorten the walk (or be the only way).
        let direct = match &back {
            Back::Legs(legs) => Self::legs_length(here, legs),
            Back::No => f32::INFINITY,
            Back::Later => f32::NAN,
        };
        if !direct.is_nan() && self.try_gate_point(config, now, start, direct) {
            return true;
        }
        match back {
            Back::Legs(legs) => {
                self.set_legs(&legs);
                self.state = State::Walk;
                self.packet_due = true;
            }
            Back::Later => self.pause_for(now, config.settings.tick_ms),
            Back::No => {
                // No way found: a natural bot does what a stuck player does,
                // the town command, and has its visit at the town start; the
                // others look again later.
                if self.natural() {
                    self.town_return(config, start);
                    self.arrive(config, now);
                } else {
                    self.pause_for(now, 10_000);
                }
            }
        }
        true
    }

    /// A follower far from its leader walks the whole way (a long search in
    /// the pool, or a travel gate when that is shorter or the only way). The
    /// goal stays put for a while so the search can finish while the leader
    /// moves. Always true: the follower is busy (walking, waiting for a
    /// search or standing for lack of a way).
    fn catch_up(&mut self, config: &Config, leader_at: (f32, f32), now: u64) -> bool {
        let here = self.at();
        let goal = match self.catch_goal {
            Some((g, until))
                if now < until && (g.0 - leader_at.0).hypot(g.1 - leader_at.1) <= CATCH_UP_M =>
            {
                g
            }
            _ => {
                let g = config
                    .terrain
                    .nearest(self.zone, leader_at.0, leader_at.1, 12.0, 2000)
                    .unwrap_or(leader_at);
                self.catch_goal = Some((g, now + 20_000));
                g
            }
        };
        let plain = if config.terrain.connected(self.zone, here, goal) {
            match config.find_path(self.zone, here, goal, 80_000) {
                Found::Path(leg) => Some(leg),
                Found::Later => {
                    self.pause_for(now, config.settings.tick_ms);
                    return true;
                }
                Found::Missing => None,
            }
        } else {
            None
        };
        let direct = plain.as_ref().map_or(f32::INFINITY, |leg| {
            let legs: Vec<Leg> = leg.iter().map(|&(x, z)| (x, z, None)).collect();
            Self::legs_length(here, &legs)
        });
        if self.try_gate_point(config, now, goal, direct) {
            return true;
        }
        match plain {
            Some(leg) => {
                self.walk_tag = search::FOLLOW;
                self.set_path(&leg);
                self.state = State::Walk;
                self.packet_due = true;
            }
            // No way at all: stand and look again later.
            None => self.pause_for(now, 4_000),
        }
        true
    }

    /// Starts a gate walk to `target` when a gate beats `direct` metres of
    /// plain walking (or `direct` is infinite and any gate way will do).
    /// Returns true when the bot is busy with it (walking to the gate, or
    /// waiting for the search of the walk from the gate's exit).
    pub(super) fn try_gate_point(
        &mut self,
        config: &Config,
        now: u64,
        target: (f32, f32),
        direct: f32,
    ) -> bool {
        if !self.natural() {
            return false;
        }
        let here = self.at();
        match self.gate_choice(config, now, here, target, direct, None) {
            gates::Choice::Use(hop) => self.walk_to_gate(config, now, hop, self.zone == 21),
            gates::Choice::Later if direct.is_infinite() => {
                self.pause_for(now, config.settings.tick_ms);
                true
            }
            gates::Choice::Later | gates::Choice::No => false,
        }
    }

    /// Whether the town command works for this bot now, as it does for a
    /// player: the zone allows it, the bot is alive with at least half its HP
    /// and the zone has a town start for its nation.
    pub(super) fn town_command_allowed(&self, config: &Config, route_zone: u8) -> bool {
        self.town_command_place(config, route_zone)
            && self.hp > 0
            && u32::from(self.hp) * 2 >= u32::from(self.max_hp)
    }

    /// Whether the zone allows the town command here (its HP aside: a player
    /// below half HP rests or drinks first, then uses it).
    pub(super) fn town_command_place(&self, config: &Config, route_zone: u8) -> bool {
        route_zone == self.zone
            && crate::zone_rules::rule(self.zone).town_scroll
            && config.route(self.zone, self.nation).is_some()
    }

    /// A natural bot that could use the town command but has under half its
    /// HP rests until it may (true: it rests), as a player would rather than
    /// walking all the way.
    pub(super) fn rest_for_town(&mut self, config: &Config, route_zone: u8) -> bool {
        if self.natural()
            && self.hp > 0
            && u32::from(self.hp) * 2 < u32::from(self.max_hp)
            && self.town_command_place(config, route_zone)
        {
            self.state = State::Rest;
            return true;
        }
        false
    }

    /// The shop NPC a supply trip walks to instead of using the town command,
    /// when there is one. Only an NPC that sells what the bot is missing
    /// (the potions or arrows `shop_supplies` would buy, by the NPC's own sell
    /// list) counts. Option A is the real walk to it and back to the spot
    /// (here); option B the walk back from the town start after the command
    /// (by the best gate it can pay when that is shorter; the command and
    /// warps are no walk). A is taken when it is at most 130 % of B. Straight
    /// distances pick the candidate and rule out the clearly far ones; one
    /// path search (the pool caches it) gives the real length.
    pub(super) fn supply_npc(
        &self,
        config: &Config,
        here: (f32, f32),
        start: (f32, f32),
    ) -> NpcTrip {
        let (Some(econ), Some(nat)) = (config.economy(), self.nat.as_ref()) else {
            return NpcTrip::Command;
        };
        if !self.unsupplied(config) {
            return NpcTrip::Command;
        }
        let missing =
            nat.missing_supplies(econ, &config.support, &economy::Pool::of(self), self.zone);
        if missing.is_empty() {
            return NpcTrip::Command;
        }
        let b = config.walk_estimate(self.zone, self.nation, nat.coins, start, here);
        let dist = |p: (f32, f32), q: (f32, f32)| (p.0 - q.0).hypot(p.1 - q.1);
        let best = config
            .shop_spots(self.zone, self.nation)
            .into_iter()
            .filter(|&(_, group)| econ.npc_sells_all(group, &missing))
            .filter(|&(npc, _)| config.terrain.connected(self.zone, here, npc))
            // The walk there and back is at least twice the straight distance.
            .filter(|&(npc, _)| 2.0 * dist(here, npc) <= NPC_WALK_SHARE * b)
            .min_by(|x, y| dist(here, x.0).total_cmp(&dist(here, y.0)));
        let Some((npc, _)) = best else {
            return NpcTrip::Command;
        };
        match config.find_path(self.zone, here, npc, 80_000) {
            Found::Path(leg) => {
                let mut at = here;
                let mut length = 0.0;
                for &p in &leg {
                    length += dist(at, p);
                    at = p;
                }
                if 2.0 * length <= NPC_WALK_SHARE * b {
                    NpcTrip::Walk(leg)
                } else {
                    NpcTrip::Command
                }
            }
            Found::Later => NpcTrip::Later,
            Found::Missing => NpcTrip::Command,
        }
    }

    /// The town command a stuck player uses: back at the town start at once.
    /// Monsters that chased it, and its claims, stay behind.
    pub(super) fn town_return(&mut self, config: &Config, start: (f32, f32)) {
        self.gate_hop = None;
        // Anywhere within a few metres of the start, as players land spread
        // around it, never all on one point.
        let mut at = start;
        for _ in 0..8 {
            let mut offset = || (self.rng.range(0, 1600) as f32 / 100.0) - 8.0;
            let p = (start.0 + offset(), start.1 + offset());
            if !config.terrain.has_zone(self.zone)
                || (config.terrain.walkable(self.zone, p.0, p.1)
                    && config.terrain.connected(self.zone, start, p))
            {
                at = p;
                break;
            }
        }
        self.put(config, metres(at.0), metres(at.1));
        self.respawned = true;
        self.left_claims = true;
        self.dirty = true;
    }

    /// Walks to the end of Moradon's way out (the last trusted waypoint).
    /// The zone the transfer of a natural bot leads to.
    pub(super) fn transfer_zone(&self) -> u8 {
        match self.transfer_to {
            0 => self.nation,
            zone => zone,
        }
    }

    /// A zone change through the gate of the bot's nation where the zone has
    /// one to the target (owner: Moradon's nation gates to the castles, never
    /// a walk out of the town), when it can pay the fee. False when there is
    /// no such gate or no walk to it (the plain way out then).
    fn go_zone_gate(&mut self, config: &Config, now: u64) -> bool {
        // Every bot leaves through its nation's gate (owner rule): one that
        // cannot pay the whole fee pays what it has (`finish_transfer`),
        // rather than walking out of town and vanishing at the exit.
        let Some((spot, _fee)) = config.zone_gate(self.zone, self.nation, self.transfer_zone())
        else {
            return false;
        };
        let here = self.at();
        let far = (here.0 - spot.0).hypot(here.1 - spot.1);
        if far <= 6.0 {
            self.arrive(config, now);
            return true;
        }
        // Gates from here may already lead there (between two gates of the way,
        // say): no command then unless the town is nearer still.
        let coins = self.nat.as_ref().map_or(0, |n| n.coins);
        let estimate = |p: (f32, f32)| config.walk_estimate(self.zone, self.nation, coins, p, spot);
        let gated = estimate(here) + gates::MIN_SAVING_M < far
            && config
                .route(self.zone, self.nation)
                .is_some_and(|r| estimate(here) <= estimate(config.start_of(r)) + 20.0);
        if self.party_command && far > 100.0 && !gated {
            if self.rest_for_town(config, self.zone) {
                return true;
            }
            if self.town_command_allowed(config, self.zone)
                && let Some(route) = config.route(self.zone, self.nation)
            {
                search::town_event(0);
                self.town_return(config, config.start_of(route));
            }
        }
        match config.find_path(self.zone, self.at(), spot, 80_000) {
            Found::Path(leg) => {
                let legs: Vec<Leg> = leg.iter().map(|&(x, z)| (x, z, None)).collect();
                let direct = Self::legs_length(self.at(), &legs);
                // (The gate at Luferson leads to the entrance of Eslant.)
                if self.try_gate_point(config, now, spot, direct) {
                    return true;
                }
                self.set_path(&leg);
                self.state = State::Walk;
                self.packet_due = true;
                true
            }
            Found::Later => {
                self.pause_for(now, config.settings.tick_ms);
                true
            }
            Found::Missing => false,
        }
    }

    pub(super) fn go_exit(&mut self, config: &Config, now: u64) -> bool {
        let area = &config.areas[self.area];
        let Some(route) = config.route(area.zone, self.nation) else {
            if self.natural() {
                self.arrive(config, now);
                return true;
            }
            return false;
        };
        if self.natural() && self.go_zone_gate(config, now) {
            return true;
        }
        let exit = config.reference_of(route);
        let here = self.at();
        if (here.0 - exit.0).hypot(here.1 - exit.1) <= 6.0 {
            self.arrive(config, now);
            return true;
        }
        // Leaving the zone from the fields: the town command first, then the
        // way out from the town start, as a player does (never a long walk or
        // a travel gate back to town).
        let start = config.start_of(route);
        let from_here = (here.0 - exit.0).hypot(here.1 - exit.1);
        let from_start = (start.0 - exit.0).hypot(start.1 - exit.1);
        if self.natural() && self.party_command && from_here > 100.0 && from_start < from_here {
            if self.rest_for_town(config, area.zone) {
                return true;
            }
            if self.town_command_allowed(config, area.zone) {
                search::town_event(0);
                self.town_return(config, start);
                let legs = route.legs();
                if legs.is_empty() {
                    self.arrive(config, now);
                } else {
                    self.set_legs(&legs);
                    self.state = State::Walk;
                    self.packet_due = true;
                }
                return true;
            }
        }
        match config.find_path(self.zone, here, exit, 80_000) {
            Found::Path(leg) => {
                self.set_path(&leg);
                self.state = State::Walk;
                self.packet_due = true;
                true
            }
            Found::Missing if !config.terrain.has_zone(self.zone) => {
                self.set_path(&[exit]);
                self.state = State::Walk;
                self.packet_due = true;
                true
            }
            Found::Missing => {
                // Moradon's way out is only walkable along the route's trusted
                // waypoints from the town start (the walls and the moat cut
                // the rest off): go to the start, then follow them.
                let start = config.start_of(route);
                if (here.0 - start.0).hypot(here.1 - start.1) <= 12.0 {
                    let legs = route.legs();
                    if legs.is_empty() {
                        return false;
                    }
                    self.set_legs(&legs);
                    self.state = State::Walk;
                    self.packet_due = true;
                    return true;
                }
                match config.town_legs(self.zone, here, start, 80_000) {
                    Back::Legs(mut legs) => {
                        legs.extend(route.legs());
                        self.set_legs(&legs);
                        self.state = State::Walk;
                        self.packet_due = true;
                        true
                    }
                    Back::Later => {
                        self.pause_for(now, config.settings.tick_ms);
                        true
                    }
                    Back::No if self.natural() => {
                        // Cut off from the way out (a closed corner of the
                        // town): the town command, as a stuck player would,
                        // then the trusted way out from the town start.
                        self.town_return(config, start);
                        let legs = route.legs();
                        if legs.is_empty() {
                            self.arrive(config, now);
                        } else {
                            self.set_legs(&legs);
                            self.state = State::Walk;
                            self.packet_due = true;
                        }
                        true
                    }
                    Back::No => false,
                }
            }
            Found::Later => {
                self.pause_for(now, config.settings.tick_ms);
                true
            }
        }
    }

    /// A walk planned by a plan ended.
    pub(super) fn arrive(&mut self, config: &Config, now: u64) {
        // The walk to a travel gate ends: through it, and on to the spot.
        if self.gate_hop.is_some() {
            self.use_gate(config, now);
            return;
        }
        // The walk to an anvil ends: the upgrade is due (`Squad::upgrade_at_anvils`).
        // An unrelated plan clears the detour in interrupt(); a completed
        // anvil walk never counts as arrival at a different plan's destination.
        if std::mem::take(&mut self.anvil_walk) {
            match config.economy().and_then(|e| e.at_anvil(self.pos())) {
                Some(false) => self.anvil_backoff = economy::ANVIL_BACKOFF_CHECKS,
                _ => self.anvil_due = true,
            }
            self.pause(config, now, false);
            return;
        }
        match self.plan {
            Plan::Hunt => {}
            Plan::Visit(None) => {
                // (Eslant's entry has no shop: a bot only waiting out a claim
                // there trades nothing.)
                if self.yield_retry == 0 || !matches!(self.zone, 11 | 12) {
                    self.sell_requested |= self.nat.is_some();
                    self.refit |= self.nat.is_some();
                }
                // Natural bots shop and hand in at once: a short stop. The
                // seeded hunters keep the configured `town_minutes`.
                let until = if self.nat.is_some() && self.rest_visit {
                    let [lo, hi] = REST_VISIT_MINUTES;
                    now + self.rng.range(lo, hi) * 60_000
                } else if self.nat.is_some() {
                    now + self
                        .rng
                        .range(NATURAL_TOWN_SECONDS[0], NATURAL_TOWN_SECONDS[1])
                        * 1000
                } else {
                    let [lo, hi] = config.settings.town_minutes;
                    now + self.rng.range(lo, hi) * 60_000
                };
                self.plan = Plan::Visit(Some(until));
            }
            Plan::Visit(Some(_)) | Plan::Shelter | Plan::Stall(_) => {}
            Plan::Logout => {
                if let Some(until) = self
                    .nat
                    .as_ref()
                    .filter(|_| self.sold_at_exit)
                    .and_then(|n| n.stall.as_ref())
                    .map(|s| s.until)
                {
                    // A natural bot with goods stands at a stall instead of vanishing.
                    self.plan = Plan::Stall(until);
                    self.stall_open = true;
                    self.stall_pick = true;
                    self.row_dirty = true;
                } else if self.nat.is_some() && !self.sold_at_exit {
                    // A natural bot sells in town first (this tick's refit),
                    // then logs out the next time it checks.
                    self.sold_at_exit = true;
                    self.sell_requested = true;
                    self.refit = true;
                } else {
                    self.done = Some(Done::Logout);
                }
            }
            Plan::Transfer => self.done = Some(Done::Transfer),
            Plan::War => {
                self.pause_for(now, 0);
                return;
            }
        }
        // Arriving at the hunting spot: pick the first monster without a long wait.
        let ready = self.plan == Plan::Hunt;
        self.pause(config, now, ready);
    }

    /// A decision after a pause for a hunter whose plan is not plain hunting,
    /// or that follows its leader. Returns true when it decided.
    pub(super) fn plan_step(&mut self, config: &Config, now: u64) -> bool {
        match self.plan {
            Plan::Hunt => false,
            Plan::War => true,
            Plan::Visit(Some(until)) => {
                if now >= until.max(self.yield_retry) {
                    self.row_dirty = true;
                    self.field_visit = false;
                    self.yield_retry = 0;
                    if std::mem::take(&mut self.rest_visit) {
                        // The town business is done: out (or to its stall).
                        self.after = None;
                        self.plan = Plan::Logout;
                        self.pause(config, now, false);
                        return true;
                    }
                    if let Some(next) = self.after.take() {
                        // A natural bot's trip to Moradon is over: back through the gate.
                        self.plan = Plan::Transfer;
                        self.transfer_to = next;
                        self.pause(config, now, false);
                        return true;
                    }
                    self.plan = Plan::Hunt;
                    return false;
                }
                if !(self.rest_visit && self.stroll(config, now)) {
                    self.pause(config, now, false);
                }
                true
            }
            Plan::Shelter | Plan::Visit(None) | Plan::Logout => {
                if self.done.is_some() || !self.go_town(config, now) {
                    self.pause(config, now, false);
                }
                true
            }
            Plan::Stall(_) => {
                self.pause(config, now, false);
                true
            }
            Plan::Transfer => {
                if self.done.is_some() || !self.go_exit(config, now) {
                    self.pause(config, now, false);
                }
                true
            }
        }
    }

    /// Now and then a few steps through the town, as people do before they
    /// leave. `false`: it stands on.
    fn stroll(&mut self, config: &Config, now: u64) -> bool {
        if self.anvil_due || self.rng.range(1, 100) > 30 {
            return false;
        }
        let Some(route) = config.route(self.zone, self.nation) else {
            return false;
        };
        let (start, here) = (config.start_of(route), self.at());
        let near = |p: (f32, f32)| (p.0 - start.0).hypot(p.1 - start.1) <= STROLL_M;
        if !near(here) {
            return false;
        }
        let Some(to) = config
            .terrain
            .spot_near(self.zone, here, 18.0, here, &mut self.rng)
            .filter(|&p| near(p))
        else {
            return false;
        };
        let Found::Path(leg) = config.find_path(self.zone, here, to, 2_500) else {
            return false;
        };
        self.set_path(&leg);
        self.state = State::Walk;
        self.packet_due = true;
        self.chase_at = None;
        self.walk_tag = search::EDGE;
        let _ = now;
        true
    }

    /// Walks to a loose spot around the leader.
    pub(super) fn follow(
        &mut self,
        config: &Config,
        leader: &Ally,
        slot: usize,
        count: usize,
        now: u64,
    ) {
        let s = &config.settings;
        let [lo, hi] = s.party_follow_m;
        let here = self.at();
        let leader_at = (leader.x / 10.0, leader.z / 10.0);
        if (leader_at.0 - here.0).hypot(leader_at.1 - here.1) > CATCH_UP_M
            && self.catch_up(config, leader_at, now)
        {
            return;
        }
        // Use the leader's facing, so ranged classes trail behind while melee
        // members keep to the flanks. Slight jitter avoids a rigid parade.
        let rear = self.role != Role::Melee || self.job == 4;
        let radius = lo
            + (hi - lo) * (if rear { 0.6 } else { 0.0 } + self.rng.range(0, 400) as f32 / 1000.0);
        let side = if slot.is_multiple_of(2) { -1.0 } else { 1.0 };
        let opening = if rear { 0.25 } else { 1.1 };
        let offset = slot as f32 / count.max(1) as f32 * 0.7;
        let base = -std::f32::consts::FRAC_PI_2 - f32::from(leader.heading) / 100.0
            + side * (opening + offset);
        let mut goal = leader_at;
        for turn in [0.0f32, 0.5, -0.5, 1.0, -1.0] {
            let angle = base + turn;
            let point = (
                leader_at.0 + angle.cos() * radius,
                leader_at.1 + angle.sin() * radius,
            );
            if config.terrain.walkable(self.zone, point.0, point.1)
                && config.terrain.connected(self.zone, here, point)
            {
                goal = point;
                break;
            }
        }
        if goal == leader_at && !config.terrain.connected(self.zone, here, goal) {
            // The leader stands where this hunter cannot walk to (another
            // region): no search can help, look again later.
            self.pause_for(now, 4_000);
            return;
        }
        match config.find_path(self.zone, here, goal, 3_000) {
            Found::Path(leg) => {
                self.walk_tag = search::FOLLOW;
                self.set_path(&leg);
                self.state = State::Walk;
                self.follow_at = Some((leader.x, leader.z));
                self.packet_due = true;
            }
            Found::Later => self.pause_for(now, config.settings.tick_ms),
            Found::Missing => {
                // No way: stay and look again later.
                self.pause_for(now, 4_000);
            }
        }
    }

    /// Starts a heal when a member below the threshold is within reach.
    pub(super) fn start_heal(
        &mut self,
        config: &Config,
        info: Option<&PartyInfo>,
        now: u64,
        reserved: &mut support::Reservations,
    ) -> bool {
        let s = &config.settings;
        if self.heals.is_empty()
            || self.cast.is_some()
            || self.heal.is_some()
            || now < self.next_heal
            || self.hp == 0
        {
            return false;
        }
        let me = self.ally();
        // A natural priest heals below a threshold of its own (70-80 %,
        // varying a little each time); the seeded ones by the configured one.
        let below = if self.natural() {
            builds::heal_threshold(self.seed, &mut self.rng)
        } else {
            s.heal_below_percent
        };
        let mut best: Option<(Ally, u32)> = None;
        // Members in need, and the most any of them misses.
        let mut hurt = (0usize, 0u32);
        let own = [me];
        let members: &[Ally] = info.map_or(&own[..], |i| &i.members[..]);
        for m in members {
            if !m.alive || m.zone != self.zone || m.max_hp == 0 {
                continue;
            }
            let percent = reserved.projected(m) * 100 / u32::from(m.max_hp);
            let reach = (m.x - self.x).hypot(m.z - self.z) / 10.0;
            if percent >= below || reach > s.heal_range_m {
                continue;
            }
            hurt.0 += 1;
            hurt.1 = hurt
                .1
                .max(u32::from(m.max_hp).saturating_sub(reserved.projected(m)));
            if best.is_none_or(|(_, p)| percent < p) {
                best = Some((*m, percent));
            }
        }
        let Some((target, _)) = best else {
            return false;
        };
        // The heal that restores what is missing without wasting the best one.
        let missing = u32::from(target.max_hp).saturating_sub(reserved.projected(&target));
        // Several in need: the whole party at once.
        if self.natural() && self.party.is_some() && hurt.0 >= builds::GROUP_HEAL_MEMBERS {
            let ready = |h: &Skill| h.ready_at <= now && h.info.mana <= self.supplies.mana;
            let group = (0..self.group_heals.len())
                .filter(|&i| ready(&self.group_heals[i]))
                .min_by_key(|&i| {
                    let heal = self.group_heals[i].info.heal;
                    (heal < hurt.1, heal)
                });
            if let Some(index) = group {
                self.serial = self.serial.wrapping_add(1).max(1);
                let skill = self.group_heals[index].info;
                self.supplies.mana -= skill.mana;
                for id in self.in_heal_reach(info, s.heal_range_m) {
                    reserved.reserve_heal(id, skill.heal);
                }
                self.heal = Some(HealCast {
                    party: self.party,
                    group: true,
                    skill: index,
                    target: self.id,
                    done_at: now + skill.cast_ms,
                    serial: self.serial,
                });
                return true;
            }
        }
        if self.natural() {
            let Some(index) = builds::choose_heal(
                &self.heals,
                now,
                self.supplies.mana,
                reserved.projected(&target),
                target.max_hp,
            ) else {
                return false;
            };
            return self.begin_heal(index, target.id, now, reserved);
        }
        let index = self
            .heals
            .iter()
            .enumerate()
            .filter(|(_, h)| h.ready_at <= now && h.info.mana <= self.supplies.mana)
            .min_by_key(|(_, h)| {
                (
                    h.info.heal < missing,
                    h.info.heal.abs_diff(missing),
                    h.info.mana,
                )
            })
            .map(|(index, _)| index);
        let Some(index) = index else {
            return false;
        };
        self.begin_heal(index, target.id, now, reserved)
    }

    pub(super) fn heal_skill(&self, cast: &HealCast) -> Skill {
        if cast.group {
            self.group_heals[cast.skill]
        } else {
            self.heals[cast.skill]
        }
    }

    /// The living party members (and itself) a heal reaches.
    pub(super) fn in_heal_reach(&self, info: Option<&PartyInfo>, reach: f32) -> Vec<u16> {
        let mut ids = vec![self.id];
        ids.extend(
            info.into_iter()
                .flat_map(|i| &i.members)
                .filter(|m| {
                    m.id != self.id
                        && m.alive
                        && m.zone == self.zone
                        && (m.x - self.x).hypot(m.z - self.z) <= metres(reach)
                })
                .map(|m| m.id),
        );
        ids
    }

    fn begin_heal(
        &mut self,
        index: usize,
        target: u16,
        now: u64,
        reserved: &mut support::Reservations,
    ) -> bool {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.supplies.mana -= self.heals[index].info.mana;
        reserved.reserve_heal(target, self.heals[index].info.heal);
        self.heal = Some(HealCast {
            party: self.party,
            group: false,
            skill: index,
            target,
            done_at: now + self.heals[index].info.cast_ms,
            serial: self.serial,
        });
        true
    }
}

// ---- Squad: parties, plans, population -----------------------------------

impl Squad {
    /// Sends a bot to town now; returns its position (metres) and the
    /// town start of its area's route (tests).
    #[cfg(test)]
    pub(crate) fn go_town_for_test(
        &mut self,
        config: &Config,
        id: u16,
        now: u64,
    ) -> ((f32, f32), (f32, f32)) {
        let b = &mut self.brains[Self::slot(id)];
        let area = &config.areas[b.area];
        let start = config.start_of(config.route(area.zone, b.nation).expect("a route"));
        b.go_town(config, now);
        (b.at(), start)
    }

    /// Puts a bot at `from` (metres) with full HP on its way to town for
    /// supplies and decides the trip; returns where it stands, whether it
    /// walks and where its walk ends (metres) (tests).
    #[cfg(test)]
    pub(crate) fn supply_trip_for_test(
        &mut self,
        config: &Config,
        id: u16,
        from: (f32, f32),
        now: u64,
        low_hp: bool,
    ) -> ((f32, f32), bool, Option<(f32, f32)>) {
        let b = &mut self.brains[Self::slot(id)];
        b.zone = config.areas[b.area].zone;
        b.put(config, metres(from.0), metres(from.1));
        b.max_hp = b.max_hp.max(10);
        b.hp = if low_hp { 1 } else { b.max_hp };
        b.gate_off_until = 0;
        // Out of potions: the trip is a supply trip.
        if let Some(nat) = b.nat.as_mut() {
            for item in nat.bag.iter_mut() {
                item.id = 0;
                item.count = 0;
            }
        }
        b.plan = Plan::Visit(None);
        b.state = State::Idle { until: now };
        b.go_town(config, now);
        let end = b.path.first().map(|&(x, z, _)| (x / 10.0, z / 10.0));
        (b.at(), matches!(b.state, State::Walk), end)
    }

    /// Whether the hunter rests (tests).
    #[cfg(test)]
    pub(crate) fn resting_for_test(&self, id: u16) -> bool {
        matches!(self.brains[Self::slot(id)].state, State::Rest)
    }

    /// A natural bot leaving the zone from `from` (tests): where it stands
    /// and whether it walks.
    #[cfg(test)]
    pub(crate) fn zone_exit_for_test(
        &mut self,
        config: &Config,
        id: u16,
        from: (f32, f32),
        now: u64,
    ) -> ((f32, f32), bool) {
        let b = &mut self.brains[Self::slot(id)];
        b.zone = config.areas[b.area].zone;
        b.put(config, metres(from.0), metres(from.1));
        b.max_hp = b.max_hp.max(10);
        b.hp = b.max_hp;
        b.plan = Plan::Transfer;
        b.state = State::Idle { until: now };
        b.go_exit(config, now);
        (b.at(), matches!(b.state, State::Walk))
    }

    /// Where the walk of a bot ends and its coins (tests).
    #[cfg(test)]
    pub(crate) fn walk_goal_for_test(&self, id: u16) -> (Option<(f32, f32)>, u32) {
        let b = &self.brains[Self::slot(id)];
        let goal = b.path.first().map(|&(x, z, _)| (x / 10.0, z / 10.0));
        (goal, b.nat.as_ref().map_or(0, |n| n.coins))
    }

    /// Ends the transfer of a bot as its arrival does (tests).
    #[cfg(test)]
    pub(crate) fn finish_transfer_for_test(&mut self, config: &Config, id: u16, now: u64) {
        self.finish_transfer(config, Self::slot(id), now);
    }

    /// After a visit: the bot hunts again and walks (or takes a gate) until
    /// it stops; returns where it ended and its gate warps (tests).
    #[cfg(test)]
    pub(crate) fn back_to_spot_for_test(
        &mut self,
        config: &Config,
        id: u16,
        now: u64,
    ) -> ((f32, f32), u32) {
        let b = &mut self.brains[Self::slot(id)];
        b.plan = Plan::Hunt;
        b.gate_off_until = 0;
        b.route_path(config, now);
        let step = f32::from(b.speed(&config.settings)) * config.settings.tick_ms as f32 / 1000.0;
        for _ in 0..50_000 {
            if !matches!(b.state, State::Walk) {
                break;
            }
            if b.walk(config, step) {
                b.arrive(config, now);
            }
        }
        (b.at(), b.gate_warps)
    }

    /// Whether a bot is on a supply visit at a field NPC (tests).
    #[cfg(test)]
    pub(crate) fn field_visit_for_test(&self, id: u16) -> bool {
        self.brains[Self::slot(id)].field_visit
    }

    /// Puts the bots of a party at `from` on their way to town, with `low`
    /// naming those below half HP, decides the party's command once and
    /// sends each to town; returns whether each walks (tests).
    #[cfg(test)]
    pub(crate) fn party_trip_for_test(
        &mut self,
        config: &Config,
        ids: &[u16],
        low: &[bool],
        from: (f32, f32),
        now: u64,
    ) -> Vec<bool> {
        for (&id, &low) in ids.iter().zip(low) {
            let b = &mut self.brains[Self::slot(id)];
            b.zone = config.areas[b.area].zone;
            b.put(config, metres(from.0), metres(from.1));
            b.max_hp = b.max_hp.max(10);
            b.hp = if low { 1 } else { b.max_hp };
            b.gate_off_until = 0;
            b.plan = Plan::Visit(None);
            b.state = State::Idle { until: now };
        }
        self.sync_party_command(config);
        ids.iter()
            .map(|&id| {
                let b = &mut self.brains[Self::slot(id)];
                b.go_town(config, now);
                matches!(b.state, State::Walk)
            })
            .collect()
    }

    /// The end point two calls of `area_point` give one walk, and one after a
    /// walk began (tests).
    #[cfg(test)]
    pub(crate) fn area_end_for_test(
        &mut self,
        config: &Config,
        id: u16,
        anchor: (f32, f32),
    ) -> [(f32, f32); 3] {
        let b = &mut self.brains[Self::slot(id)];
        let first = b.area_point(config, anchor);
        let second = b.area_point(config, anchor);
        b.set_path(&[anchor]);
        let third = b.area_point(config, anchor);
        [first, second, third]
    }

    /// Decides once per party whether it uses the town command: only when
    /// every member present may (a zone that allows it, at least half HP, a
    /// town start); otherwise the whole party walks or gates together. A
    /// member on a trip of its own (`trip_member`) is judged alone: it never
    /// makes the others walk, and the others' verdict never binds it. Also
    /// ends a trip member's trip once it stands at the spot again.
    pub(super) fn sync_party_command(&mut self, config: &Config) {
        // (Per party and zone: a member elsewhere, e.g. on a trip to another
        // zone, never makes the others walk.)
        let mut verdict: HashMap<(u32, u8), bool> = HashMap::new();
        let mut hurt: HashSet<(u32, u8)> = HashSet::new();
        for b in &mut self.brains {
            if b.trip_member && b.plan == Plan::Hunt {
                let area = &config.areas[b.area];
                let reach = metres(area.radius + EDGE_M + SPOT_MARGIN_M);
                if (b.x - metres(area.x)).hypot(b.z - metres(area.z)) <= reach {
                    b.trip_member = false;
                }
            }
        }
        for b in &self.brains {
            let Some(party) = b.party else {
                continue;
            };
            if !b.natural() || matches!(b.state, State::Away | State::Dead { .. }) {
                // A dead member respawns on its own; it never makes the
                // living ones walk.
                continue;
            }
            if b.trip_member {
                continue;
            }
            // (A member under half HP rests first, then takes it too.)
            let ok = b.town_command_place(config, b.zone);
            *verdict.entry((party, b.zone)).or_insert(true) &= ok;
            // Under half its HP, or still resting on its town trip until its
            // rest threshold: the party goes to town together after it.
            let resting = matches!(b.state, State::Rest)
                && matches!(b.plan, Plan::Visit(_) | Plan::Logout | Plan::Shelter)
                && u32::from(b.hp) * 100 < u32::from(b.max_hp) * config.settings.rest_until_percent;
            if u32::from(b.hp) * 2 < u32::from(b.max_hp) || resting {
                hurt.insert((party, b.zone));
            }
        }
        for b in &mut self.brains {
            b.party_rest = !b.trip_member && b.party.is_some_and(|p| hurt.contains(&(p, b.zone)));
            b.party_command = b.trip_member
                || b.party
                    .is_none_or(|p| verdict.get(&(p, b.zone)).copied().unwrap_or(true));
        }
    }

    /// Hunters present (logged in).
    pub(crate) fn present(&self) -> usize {
        self.brains
            .iter()
            .filter(|b| !matches!(b.state, State::Away))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> Counters {
        self.counters
    }

    /// Hunters in a party.
    #[cfg(test)]
    pub(crate) fn partied(&self) -> usize {
        self.brains.iter().filter(|b| b.party.is_some()).count()
    }

    #[cfg(test)]
    pub(crate) fn party_count(&self) -> usize {
        self.parties.len()
    }

    /// Hunters standing in each area: the seeded ones (the natural bots are
    /// counted apart, by `occupancy_of`, against their own limit).
    pub(super) fn occupancy(&self, config: &Config) -> Vec<usize> {
        self.occupancy_of(config, false)
    }

    pub(super) fn occupancy_of(&self, config: &Config, natural: bool) -> Vec<usize> {
        let mut occ = vec![0; config.areas.len()];
        for b in &self.brains {
            if b.natural() == natural
                && !matches!(b.state, State::Away)
                && matches!(b.plan, Plan::Hunt | Plan::Visit(_) | Plan::Shelter)
            {
                occ[b.area] += 1;
            }
        }
        occ
    }

    /// A different area of the zone that suits every level, has room and a way.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pick_area(
        &mut self,
        config: &Config,
        zone: u8,
        nation: u8,
        levels: (u8, u8),
        size: usize,
        exclude: Option<usize>,
        occ: &[usize],
        natural: bool,
    ) -> Option<usize> {
        let mut options: Vec<(usize, u64)> = Vec::new();
        for (i, area) in config.areas.iter().enumerate() {
            if area.zone != zone
                || Some(i) == exclude
                || self.claims.claimed(i)
                || !area.open(nation, natural)
                // (A party-only spot binds the natural bots; the seeded hunters, whose
                // rotation, transfers and logins must always find a spot, may take any.)
                || (natural && (area.min_party > size || area.quest || area.mages))
                || !config.suits(area, levels.0)
                || !config.suits(area, levels.1)
                || occ[i] + size > config.area_cap(natural)
            {
                continue;
            }
            if config.terrain.has_zone(zone) && config.route_to_area(i, nation).is_empty() {
                continue;
            }
            let mid = i16::from(area.level[0] / 2 + area.level[1] / 2);
            let gap = (mid - i16::from(levels.0 / 2 + levels.1 / 2)).unsigned_abs();
            options.push((i, 1 + u64::from(8u16.saturating_sub(gap))));
        }
        let total: u64 = options.iter().map(|o| o.1).sum();
        if total == 0 {
            return None;
        }
        let mut roll = self.rng.range(0, total - 1);
        options.iter().find_map(|&(i, w)| {
            let hit = roll < w;
            roll = roll.saturating_sub(w);
            hit.then_some(i)
        })
    }

    /// `pick_area` for a lone hunter of a level (tests).
    #[cfg(test)]
    pub(crate) fn pick_area_for_test(
        &mut self,
        config: &Config,
        zone: u8,
        nation: u8,
        level: u8,
        natural: bool,
    ) -> Option<usize> {
        let occ = vec![0; config.areas.len()];
        self.pick_area(config, zone, nation, (level, level), 1, None, &occ, natural)
    }

    /// Applies an admin `summon` of a hunting bot (`gm_teleport::bot_warp`):
    /// alive and not at a stall, it leaves its party (unless a player holds
    /// it) and appears at `to`.
    pub(super) fn admin_summon(&mut self, config: &Config, id: u16, to: Position, now: u64) {
        let Some(slot) = id
            .checked_sub(HUNTER_FIRST)
            .map(usize::from)
            .filter(|&slot| slot < self.brains.len())
        else {
            return;
        };
        let b = &self.brains[slot];
        if b.hp == 0
            || matches!(b.state, State::Away | State::Dead { .. })
            || matches!(b.plan, Plan::Stall(_) | Plan::War)
        {
            return;
        }
        // It hunts from an area of the zone it is brought to (none: it stays
        // where it is).
        let (nation, level, natural) = (b.nation, b.level, b.natural());
        let area = if config.areas[b.area].zone == to.zone {
            Some(b.area)
        } else {
            let occ = self.occupancy_of(config, natural);
            config.closest_area(to.zone, nation, level, &occ, &|_| false)
        };
        let Some(area) = area else {
            return;
        };
        // Out of its party (a player's too: the party would pull it back),
        // and the world forgets its claims and strikes at the old spot.
        self.leave_party(slot, now, false);
        self.forget.push(id);
        self.brains[slot].area = area;
        self.brains[slot].admin_summon_brain(config, to, now);
    }

    /// A natural bot out of its party: the monster list judged for the
    /// party's strength does not hold for it alone (it would fight up to ten
    /// levels above itself), so the plain level window applies, and with
    /// `choose` it picks a solo spot soon.
    fn forget_party_list(&mut self, slot: usize, now: u64, choose: bool) {
        let b = &mut self.brains[slot];
        if b.natural() {
            b.safe_area = usize::MAX;
            b.party_focus.clear();
            if choose {
                b.area_until = now;
                b.zone_check = 0;
                b.huntable_at = 0;
                b.quest_eval = 0;
                b.hunt_empty_since = None;
                if b.plan == Plan::Hunt {
                    b.interrupt(now);
                }
            }
        }
    }

    pub(super) fn leave_party(&mut self, slot: usize, now: u64, cooldown: bool) {
        let Some(id) = self.brains[slot].party.take() else {
            return;
        };
        let hunter = self.brains[slot].id;
        self.brains[slot].trip_member = false;
        self.brains[slot].forget_party_wait();
        // (A bot out on a trip, `!cooldown`, keeps its area time: it goes back
        // to its party with a player, `back`, and must not wander off first.)
        self.forget_party_list(slot, now, cooldown);
        if !cooldown {
            // Out for supplies (or a trip): back to a party with a player.
            self.brains[slot].back = Some((id, now + humans::BACK_MS));
        }
        if cooldown {
            self.brains[slot].party_cd = now + 5 * 60_000;
        }
        if let Some(party) = self.parties.get_mut(&id) {
            party.members.retain(|&m| m != hunter);
            if party.leader == hunter {
                // A member in the field leads, a fighter first.
                let brains = &self.brains;
                let fielding = |m: u16| {
                    let b = &brains[Self::slot(m)];
                    b.plan == Plan::Hunt
                        && !b.trip_member
                        && b.hp > 0
                        && !matches!(b.state, State::Dead { .. } | State::Away)
                };
                let job = |m: u16| brains[Self::slot(m)].job;
                party.leader = party
                    .members
                    .iter()
                    .copied()
                    .find(|&m| fielding(m) && job(m) != 4)
                    .or_else(|| party.members.iter().copied().find(|&m| fielding(m)))
                    .or_else(|| party.members.first().copied())
                    .unwrap_or(0);
            }
        }
    }

    pub(super) fn set_plan(&mut self, slot: usize, plan: Plan, now: u64) {
        let brain = &mut self.brains[slot];
        if matches!(plan, Plan::Hunt | Plan::Shelter) {
            // Back to play (or sheltering): no longer the day's rest.
            brain.rest_visit = false;
            brain.stall_trip = false;
        }
        brain.plan = plan;
        brain.yield_retry = 0;
        brain.done = None;
        brain.forget_party_wait();
        brain.interrupt(now);
        brain.row_dirty = true;
    }

    pub(super) fn slot(id: u16) -> usize {
        usize::from(id - HUNTER_FIRST)
    }

    /// Starts a logout: walk to town, vanish there.
    pub(super) fn start_logout(&mut self, slot: usize, retire: bool, now: u64) {
        if self.holds_logout(slot, now) {
            return;
        }
        self.leave_party(slot, now, false);
        self.brains[slot].retire = retire;
        self.set_plan(slot, Plan::Logout, now);
    }

    /// The tick's decisions about plans, parties and the head counts. Returns
    /// the sessions of hunters that logged in (to put in the hub) and the ids
    /// that vanished from the hub.
    pub(crate) fn decide(
        &mut self,
        config: &Config,
        deps: &Deps,
        closed: &Closed,
        now: u64,
    ) -> (Vec<(u16, Session)>, Vec<u16>) {
        let s = &config.settings;
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for slot in 0..self.brains.len() {
            if matches!(self.brains[slot].state, State::Away) {
                continue;
            }
            // Results of walks that ended.
            match self.brains[slot].done.take() {
                Some(Done::Logout) => {
                    self.finish_logout(config, slot, now);
                    removed.push(self.brains[slot].id);
                    continue;
                }
                Some(Done::Transfer) => {
                    self.finish_transfer(config, slot, now);
                    continue;
                }
                None => {}
            }
            let (nation, zone, plan) = {
                let b = &self.brains[slot];
                (b.nation, b.zone, b.plan)
            };
            let shut = closed.applies(zone, nation);
            match plan {
                Plan::Hunt | Plan::Visit(_) if shut => {
                    self.leave_party(slot, now, false);
                    self.set_plan(slot, Plan::Shelter, now);
                    continue;
                }
                Plan::Shelter if !shut => {
                    self.set_plan(slot, Plan::Hunt, now);
                    let wait = self.rng.range(1_000, 15_000);
                    self.brains[slot].state = State::Idle { until: now + wait };
                    let [lo, hi] = s.area_minutes;
                    self.brains[slot].area_until = now + self.rng.range(lo, hi) * 60_000;
                    continue;
                }
                _ => {}
            }
            if plan != Plan::Hunt {
                continue;
            }
            if self.brains[slot].natural() {
                self.decide_natural(config, slot, now);
                continue;
            }
            let b = &self.brains[slot];
            let (level, born, session_end) = (b.level, b.born, b.session_end);
            if level >= s.max_level
                || (level >= s.retire_level && now.saturating_sub(born) >= s.life_hours * 3_600_000)
            {
                self.start_logout(slot, true, now);
            } else if config.outgrown(zone, nation, level) {
                if zone == 21 {
                    if self.holds_logout(slot, now) {
                        continue;
                    }
                    self.leave_party(slot, now, false);
                    self.set_plan(slot, Plan::Transfer, now);
                } else {
                    self.start_logout(slot, true, now);
                }
            } else if now >= session_end {
                self.start_logout(slot, false, now);
            }
        }
        self.natural_clock(now, self.dt_ms);
        self.keep_parties(now);
        self.yield_claimed(config, now);
        self.change_areas(config, now);
        if now >= self.next_manage {
            self.next_manage = now + 5_000;
            self.balance(config, deps, now, &mut added);
            self.balance_natural(config, deps, now, &mut added);
            self.gather_regroups(config, now);
            self.form_parties(config, now);
            self.top_up_parties(config, now, false);
        }
        (added, removed)
    }

    fn finish_logout(&mut self, config: &Config, slot: usize, now: u64) {
        if self.brains[slot].natural() {
            self.finish_natural_logout(config, slot, now);
            return;
        }
        let s = &config.settings;
        let brain = &self.brains[slot];
        let mut ident = brain.identity(config);
        let retire = brain.retire;
        let parked = brain.parked;
        self.leave_party(slot, now, false);
        self.forget.push(self.brains[slot].id);
        self.brains[slot].state = State::Away;
        self.brains[slot].plan = Plan::Hunt;
        self.brains[slot].retire = false;
        self.brains[slot].parked = false;
        self.counters.logouts += 1;
        if retire {
            crate::bots::release(&ident.name);
            self.deleted.push(ident.name.clone());
            self.names.remove(&ident.name.to_ascii_lowercase());
            return;
        }
        let [lo, hi] = s.relogin_minutes;
        ident.next_login = if parked {
            now
        } else {
            now + self.rng.range(lo, hi) * 60_000
        };
        ident.resume = false;
        ident.dirty = true;
        self.bench.push(ident);
        // Hunters parked by a lower administrator head count keep their place
        // on the bench on top of its usual size.
        let parked_room = config.full_count() - config.wanted();
        if self.bench.len() > s.bench_max + parked_room {
            self.bench.sort_by_key(|b| b.next_login);
            // While the count is lowered, hunters still waiting out a
            // relogin delay go first so parked ones are kept when possible.
            let index = if parked_room > 0 {
                self.bench
                    .iter()
                    .position(|b| b.next_login > now)
                    .unwrap_or(0)
            } else {
                0
            };
            let old = self.bench.remove(index);
            crate::bots::release(&old.name);
            self.deleted.push(old.name.clone());
            self.names.remove(&old.name.to_ascii_lowercase());
        }
    }

    /// A Moradon hunter reached the end of the way out: it appears at the
    /// start of its homeland.
    fn finish_transfer(&mut self, config: &Config, slot: usize, now: u64) {
        let (nation, level) = (self.brains[slot].nation, self.brains[slot].level);
        if self.brains[slot].natural() {
            let b = &mut self.brains[slot];
            let zone = b.transfer_zone();
            b.transfer_to = 0;
            // Through its nation's gate: the fee, as a player pays it.
            if let Some((spot, fee)) = config.zone_gate(b.zone, nation, zone) {
                let here = b.at();
                if (here.0 - spot.0).hypot(here.1 - spot.1) <= 15.0
                    && let Some(n) = b.nat.as_mut()
                {
                    n.coins = n.coins.saturating_sub(fee);
                }
            }
            self.natural_arrival(config, slot, zone, now);
            return;
        }
        let zone = nation;
        let occ = self.occupancy(config);
        let mut area = self.pick_area(config, zone, nation, (level, level), 1, None, &occ, false);
        if area.is_none() {
            // Claimed spots never retire a hunter: it goes there and moves on.
            let claims = std::mem::take(&mut self.claims);
            area = self.pick_area(config, zone, nation, (level, level), 1, None, &occ, false);
            self.claims = claims;
        }
        let Some(area) = area else {
            self.start_logout(slot, true, now);
            return;
        };
        let route = config.route(zone, nation).expect("route of a checked area");
        let mut rng = Rng::new(self.rng.next());
        let (mx, mz) = free_spot(config, route, &mut Vec::new(), &mut rng);
        let [lo, hi] = config.settings.area_minutes;
        let until = now + rng.range(lo, hi) * 60_000;
        let id = self.brains[slot].id;
        let brain = &mut self.brains[slot];
        brain.reset_supplies(brain.stats.mp);
        brain.zone = zone;
        brain.area = area;
        brain.plan = Plan::Hunt;
        brain.interrupt(now);
        brain.put(config, metres(mx), metres(mz));
        brain.seg_from = (brain.x, brain.z, f32::from(brain.y));
        brain.hp = brain.max_hp;
        brain.respawned = true;
        brain.was_active = false;
        brain.area_until = until;
        brain.state = State::Idle {
            until: now + rng.range(1_000, 6_000),
        };
        brain.row_dirty = true;
        self.forget.push(id);
        self.counters.transfers += 1;
    }

    /// The native P is part of user-in. Viewers already in range need a
    /// state change when a party forms, dissolves or changes leader.
    pub(super) fn sync_leaders(&self, hub: &mut Hub) {
        let leaders = self
            .parties
            .iter()
            .filter(|(id, p)| p.members.len() >= 2 || self.held.contains(id))
            .map(|(_, p)| p.leader)
            .collect::<HashSet<_>>();
        let previous = std::mem::replace(&mut hub.hunter_leaders, leaders);
        for id in previous
            .symmetric_difference(&hub.hunter_leaders)
            .copied()
            .collect::<Vec<_>>()
        {
            let packet = crate::party::leader_packet(id, hub.hunter_leaders.contains(&id));
            hub.broadcast_visual(id, None, None, &packet);
        }
    }

    /// Drops parties that ended, shrank or lost their members.
    pub(super) fn keep_parties(&mut self, now: u64) {
        let ids: Vec<u32> = self.parties.keys().copied().collect();
        for id in ids {
            let (until, members) = {
                let p = &self.parties[&id];
                (p.until, p.members.clone())
            };
            let alive: Vec<u16> = members
                .into_iter()
                .filter(|&m| {
                    let b = &self.brains[Self::slot(m)];
                    !matches!(b.state, State::Away) && b.party == Some(id)
                })
                .collect();
            let held = self.held.contains(&id);
            // A party of both nations ends where the zone does not allow it.
            let split = alive.first().is_some_and(|&f| {
                let first = &self.brains[Self::slot(f)];
                alive.iter().any(|&m| {
                    let b = &self.brains[Self::slot(m)];
                    !humans::nations_ok(first.zone, first.nation, b.nation)
                })
            });
            let ends = now >= until && !held && self.humans_in(id) == 0;
            if split || ends || alive.len() < if held { 1 } else { 2 } {
                for m in alive {
                    let slot = Self::slot(m);
                    self.brains[slot].party = None;
                    self.brains[slot].party_cd = now + 5 * 60_000;
                    self.brains[slot].trip_member = false;
                    self.forget_party_list(slot, now, true);
                }
                self.parties.remove(&id);
                continue;
            }
            let party = self.parties.get_mut(&id).expect("party exists");
            party.members = alive;
            if !party.members.contains(&party.leader) {
                party.leader = party.members[0];
            }
        }
    }

    /// Whether a hunter (a natural bot: with its party) may stay where it is:
    /// no member is banned from the spot, and it still suits the level where
    /// the world shows no monsters yet.
    pub(super) fn stay_ok(&self, config: &Config, slot: usize) -> bool {
        let b = &self.brains[slot];
        let area = &config.areas[b.area];
        if !b.natural() {
            return config.suits(area, b.level);
        }
        let group = self.party_slots(slot);
        group.len() >= area.min_party
            // The quest is done: back to an ordinary spot.
            && !(area.quest && b.quest_stay && !self.quest_wanted_at(config, &group, b.area))
            && !group
                .iter()
                .any(|&m| self.brains[m].banned_from(config, &area.name))
            && if self.profiles.is_empty() {
                config.suits(area, b.level)
            } else {
                b.fallback_area || self.profiles.contains_key(&b.area)
            }
    }

    /// Every 15 to 60 minutes a hunter (or a whole party, by its leader) looks
    /// for another area; some go through the town first.
    pub(super) fn change_areas(&mut self, config: &Config, now: u64) {
        let s = &config.settings;
        let mut occ = self.occupancy(config);
        let mut occ_natural = self.occupancy_of(config, true);
        for slot in 0..self.brains.len() {
            let b = &self.brains[slot];
            if matches!(b.state, State::Away)
                || b.plan != Plan::Hunt
                || (now < b.area_until && self.stay_ok(config, slot))
                || b.room_until != 0
                || b.party.is_some_and(|p| self.parties[&p].leader != b.id)
                || self.held_party(b.party)
                || self.mage_party(b.party)
                || b.raid.is_some()
                // (`yield_claimed` moves the groups of a claimed spot.)
                || self.claims.claimed(b.area)
                || self.regrouping(slot)
            {
                continue;
            }
            let members: Vec<usize> = match b.party {
                Some(p) => self.parties[&p]
                    .members
                    .iter()
                    .map(|&m| Self::slot(m))
                    .collect(),
                None => vec![slot],
            };
            let levels = members.iter().map(|&m| self.brains[m].level);
            let (lo, hi) = (levels.clone().min().unwrap_or(1), levels.max().unwrap_or(1));
            let (zone, nation, current) = (b.zone, b.nation, b.area);
            let [a, z] = s.area_minutes;
            let next_time = now + self.rng.range(a, z) * 60_000;
            let natural = b.natural();
            let occ = if natural { &mut occ_natural } else { &mut occ };
            for &m in &members {
                occ[self.brains[m].area] = occ[self.brains[m].area].saturating_sub(1);
            }
            let mut safe = None;
            let mut quest_stay = false;
            let mut pick;
            let mut fallback = false;
            if natural {
                for &m in &members {
                    self.brains[m].clear_recovered_spots(config);
                }
                // A big party may choose a spot of another zone too (it then
                // walks there and gathers again, see `Squad::regroup_to`), but
                // only a zone every member may enter, and not before the
                // zone-stay time of its last move is over.
                let zones = self.party_zones(&members, zone, now);
                let mut spot = self.best_spot(config, nation, &zones, &members, occ);
                if spot.is_none() && members.len() > 1 {
                    // Members banned from the leader's own best spot leave the
                    // party; when no one is banned the party keeps together and
                    // takes the fallback spot, and only with no spot at all does
                    // it dissolve (each then chooses alone on the next tick).
                    let banned: Vec<usize> = self
                        .best_spot(config, nation, &[zone], &[slot], occ)
                        .map(|c| {
                            members
                                .iter()
                                .copied()
                                .filter(|&m| {
                                    m != slot
                                        && self.brains[m]
                                            .banned_from(config, &config.areas[c.area].name)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let fallback_spot = if banned.is_empty() {
                        self.fallback_spot(config, nation, &[zone], &members, occ)
                    } else {
                        None
                    };
                    let avoiding = members
                        .iter()
                        .any(|&m| self.brains[m].hunt_avoid_area.is_some());
                    if let Some(c) = fallback_spot {
                        spot = Some(c);
                        fallback = true;
                    } else if banned.is_empty() && avoiding {
                        // Only a spot found empty a moment ago is in the way:
                        // the party keeps together and looks again shortly.
                        for &m in &members {
                            occ[self.brains[m].area] += 1;
                            self.brains[m].area_until = now + 15_000;
                        }
                        continue;
                    } else {
                        let leaving: Vec<usize> = if banned.is_empty() {
                            members.iter().copied().filter(|&m| m != slot).collect()
                        } else {
                            banned
                        };
                        for m in leaving {
                            self.leave_party(m, now, true);
                            self.brains[m].area_until = now;
                        }
                        for &m in &members {
                            occ[self.brains[m].area] += 1;
                        }
                        continue;
                    }
                }
                if spot.is_none() {
                    // Nothing suits: the closest band below with room.
                    spot = self.fallback_spot(config, nation, &[zone], &members, occ);
                    fallback = spot.is_some();
                }
                if let Some(c) = &spot
                    && config.areas[c.area].zone != zone
                {
                    // A spot in another zone: the party walks there.
                    let (area, safe) = (c.area, c.safe.clone());
                    self.regroup_to(config, &members, area, safe, now);
                    continue;
                }
                safe = spot.as_ref().map(|c| c.safe.clone());
                quest_stay = spot
                    .as_ref()
                    // (Without a quest there it stays like at any other spot.)
                    .is_some_and(|c| {
                        config.areas[c.area].quest && self.quest_wanted_at(config, &members, c.area)
                    });
                pick = spot.map(|c| c.area);
                if pick.is_none()
                    && !members
                        .iter()
                        .any(|&m| self.brains[m].hunt_avoid_area.is_some())
                {
                    let claims = &self.claims;
                    pick = config.closest_area(zone, nation, lo, occ, &|i| claims.claimed(i));
                    fallback = pick.is_some();
                }
            } else {
                pick = self.pick_area(
                    config,
                    zone,
                    nation,
                    (lo, hi),
                    members.len(),
                    Some(current),
                    occ,
                    natural,
                );
            }
            let Some(area) = pick else {
                for &m in &members {
                    occ[self.brains[m].area] += 1;
                    let b = &mut self.brains[m];
                    b.area_until = now
                        + if b.hunt_avoid_area.is_some() {
                            15_000
                        } else {
                            5 * 60_000
                        };
                }
                continue;
            };
            occ[area] += members.len();
            if let Some(safe) = &safe {
                self.settle(&members, safe, area);
            }
            let visit =
                area != current && self.rng.range(1, 100) <= u64::from(s.town_visit_percent);
            for &m in &members {
                let brain = &mut self.brains[m];
                if brain.area != area {
                    brain.hunt_empty_since = None;
                }
                brain.area = area;
                brain.area_until = next_time;
                brain.fallback_area = fallback;
                brain.quest_stay = quest_stay;
                brain.row_dirty = true;
                if visit {
                    brain.plan = Plan::Visit(None);
                    brain.done = None;
                }
                brain.interrupt(now);
            }
            if visit {
                // The whole party stands in town together: the leader's time rules.
                self.counters.town_visits += 1;
            }
            self.counters.area_changes += 1;
        }
        // Followers of a leader that is back to hunting stop their visit.
        for slot in 0..self.brains.len() {
            let b = &self.brains[slot];
            if let (Some(p), Plan::Visit(_)) = (b.party, b.plan)
                && !b.trip_member
                && b.yield_retry <= now
                && let Some(party) = self.parties.get(&p)
                && party.leader != b.id
                && party.members.contains(&party.leader)
                && self.brains[Self::slot(party.leader)].plan == Plan::Hunt
            {
                self.set_plan(slot, Plan::Hunt, now);
            }
        }
    }

    /// Keeps the head counts: logins where a zone is short, a retirement where
    /// it has too many.
    fn balance(&mut self, config: &Config, deps: &Deps, now: u64, added: &mut Vec<(u16, Session)>) {
        // One read of the administrator's count: `op bots` may change it
        // while this runs, and a mixed read could retire a hunter for good.
        let wanted = config.wanted();
        let capped = wanted < config.full_count();
        let targets = config.targets_for(wanted);
        let mut counts: BTreeMap<(u8, u8), usize> = BTreeMap::new();
        for b in &self.brains {
            if matches!(b.state, State::Away) || b.plan == Plan::Logout || b.natural() {
                continue;
            }
            // A hunter on its way out of Moradon belongs to its homeland.
            let zone = if b.plan == Plan::Transfer {
                b.nation
            } else {
                b.zone
            };
            *counts.entry((zone, b.nation)).or_default() += 1;
        }
        if capped {
            // The administrator lowered the head count: every hunter over it
            // walks to town and logs out, keeping its level for a later login.
            // Zones without a target any more count as wanting none.
            for (&(zone, nation), &have) in &counts {
                let want = targets.get(&(zone, nation)).copied().unwrap_or(0);
                if have <= want {
                    continue;
                }
                let mut picks: Vec<usize> = (0..self.brains.len())
                    .filter(|&i| {
                        let b = &self.brains[i];
                        !matches!(b.state, State::Away | State::Dead { .. })
                            && !b.natural()
                            && b.plan != Plan::Logout
                            && b.plan != Plan::Transfer
                            && b.zone == zone
                            && b.nation == nation
                    })
                    .collect();
                picks.sort_by_key(|&i| (self.brains[i].level, self.brains[i].born));
                for slot in picks.into_iter().rev().take(have - want) {
                    self.start_logout(slot, false, now);
                    self.brains[slot].parked = self.brains[slot].plan == Plan::Logout;
                }
            }
        }
        let mut retire: Option<usize> = None;
        for (&(zone, nation), &want) in &targets {
            let have = counts.get(&(zone, nation)).copied().unwrap_or(0);
            if have > want && !capped {
                // Too many: the highest level of the zone leaves for good.
                let pick = (0..self.brains.len())
                    .filter(|&i| {
                        let b = &self.brains[i];
                        !matches!(b.state, State::Away | State::Dead { .. })
                            && !b.natural()
                            && b.plan == Plan::Hunt
                            && b.zone == zone
                            && b.nation == nation
                    })
                    .max_by_key(|&i| {
                        (self.brains[i].level, std::cmp::Reverse(self.brains[i].born))
                    });
                if retire.is_none() {
                    retire = pick;
                }
            }
        }
        if let Some(slot) = retire {
            self.start_logout(slot, true, now);
        }
        let mut budget = 3;
        for (&(zone, nation), &want) in &targets {
            let mut have = counts.get(&(zone, nation)).copied().unwrap_or(0);
            while have < want && budget > 0 {
                let Some(session) = self.login(config, deps, zone, nation, now, false) else {
                    break;
                };
                added.push(session);
                have += 1;
                budget -= 1;
            }
        }
    }

    /// Fills every zone to its head count at once (the start of the server).
    pub(super) fn fill(&mut self, config: &Config, deps: &Deps, now: u64) -> Vec<(u16, Session)> {
        let mut added = Vec::new();
        let mut spots: HashMap<(u8, u8), Vec<(f32, f32)>> = HashMap::new();
        for (&(zone, nation), &want) in &config.targets() {
            for _ in 0..want {
                let taken = spots.entry((zone, nation)).or_default();
                match self.login_at(config, deps, zone, nation, now, true, Some(taken)) {
                    Some(session) => added.push(session),
                    None => break,
                }
            }
        }
        added
    }

    fn login(
        &mut self,
        config: &Config,
        deps: &Deps,
        zone: u8,
        nation: u8,
        now: u64,
        ignore_delay: bool,
    ) -> Option<(u16, Session)> {
        self.login_at(config, deps, zone, nation, now, ignore_delay, None)
    }

    /// Logs a hunter into a free slot: a returning one from the bench when its
    /// time has come, else a new one. `taken` spaces a crowd of arrivals.
    #[allow(clippy::too_many_arguments)]
    fn login_at(
        &mut self,
        config: &Config,
        deps: &Deps,
        zone: u8,
        nation: u8,
        now: u64,
        ignore_delay: bool,
        taken: Option<&mut Vec<(f32, f32)>>,
    ) -> Option<(u16, Session)> {
        let slot = self
            .brains
            .iter()
            .take(HUNTER_MAX)
            .position(|b| matches!(b.state, State::Away))?;
        let id = HUNTER_FIRST + slot as u16;
        let occ = self.occupancy(config);
        let mut own = Vec::new();
        let taken = taken.unwrap_or(&mut own);
        // A returning hunter: saved-online ones first, then the earliest due.
        let mut order: Vec<usize> = (0..self.bench.len())
            .filter(|&i| {
                let b = &self.bench[i];
                b.nation == nation
                    && b.zone == zone
                    && (ignore_delay || b.next_login <= now)
                    && !config.outgrown(zone, nation, b.level)
            })
            .collect();
        order.sort_by_key(|&i| (!self.bench[i].resume, self.bench[i].next_login));
        for index in order {
            let ident = self.bench[index].clone();
            let area = config
                .areas
                .iter()
                .position(|a| a.name == ident.area)
                .filter(|&a| {
                    config.areas[a].zone == zone
                        && !self.claims.claimed(a)
                        && config.suits(&config.areas[a], ident.level)
                        && occ[a] < config.settings.max_per_area
                        && config.areas[a].hunters[usize::from(nation) - 1] > 0
                })
                .or_else(|| {
                    self.pick_area(
                        config,
                        zone,
                        nation,
                        (ident.level, ident.level),
                        1,
                        None,
                        &occ,
                        false,
                    )
                });
            let Some(area) = area else {
                continue;
            };
            let place = if ident.resume && ident.zone == config.areas[area].zone {
                Place::Saved
            } else {
                Place::Town(taken)
            };
            let mut rng = Rng::new(self.rng.next());
            let mut ident = ident;
            let [lo, hi] = config.settings.session_minutes;
            ident.session_end = now + rng.range(lo, hi) * 60_000;
            if ident.born == 0 {
                ident.born = now;
            }
            match realize(
                config,
                deps.catalog,
                deps.creation,
                &ident,
                area,
                id,
                place,
                now,
                &mut rng,
            ) {
                Ok((session, brain)) => {
                    self.bench.remove(index);
                    self.brains[slot] = brain;
                    self.counters.logins += 1;
                    return Some((id, session));
                }
                Err(error) => {
                    tracing::warn!(%error, name = %ident.name, "a returning hunter cannot log in");
                    self.bench.remove(index);
                    crate::bots::release(&ident.name);
                    self.deleted.push(ident.name.clone());
                }
            }
        }
        // A new hunter in the area with the most room left (low levels first).
        let mut options: Vec<(usize, u64)> = Vec::new();
        for (i, area) in config.areas.iter().enumerate() {
            let quota = area.hunters[usize::from(nation) - 1];
            if area.zone != zone
                || quota == 0
                || occ[i] >= config.settings.max_per_area
                || self.claims.claimed(i)
            {
                continue;
            }
            let room = quota.saturating_sub(occ[i]);
            let low = 70u64.saturating_sub(u64::from(area.level[0]));
            let weight = if room > 0 {
                room as u64 * low.max(1)
            } else {
                1
            };
            options.push((i, weight));
        }
        let total: u64 = options.iter().map(|o| o.1).sum();
        if total == 0 {
            return None;
        }
        let mut roll = self.rng.range(0, total - 1);
        let area = options.iter().find_map(|&(i, w)| {
            let hit = roll < w;
            roll = roll.saturating_sub(w);
            hit.then_some(i)
        })?;
        let mut rng = Rng::new(self.rng.next());
        for _ in 0..8 {
            let name = nickname(&mut rng, &config.names, &self.names)?;
            let Ok(ident) = create_identity(
                config,
                deps.creation,
                area,
                nation,
                name,
                None,
                now,
                &mut rng,
            ) else {
                continue;
            };
            let place = Place::Town(&mut *taken);
            match realize(
                config,
                deps.catalog,
                deps.creation,
                &ident,
                area,
                id,
                place,
                now,
                &mut rng,
            ) {
                Ok((session, brain)) => {
                    reserve(&ident.name);
                    self.names.insert(ident.name.to_ascii_lowercase());
                    self.brains[slot] = brain;
                    self.counters.logins += 1;
                    return Some((id, session));
                }
                Err(error) => tracing::warn!(%error, "a new hunter could not be built"),
            }
        }
        None
    }

    /// Forms parties from hunters hunting alone in the same area until about
    /// `party_percent` of them are in one.
    pub(super) fn form_parties(&mut self, config: &Config, now: u64) {
        let s = &config.settings;
        self.seat_lone_priests(config, now);
        self.form_natural_parties(config, now);
        // (Natural bots always look for a party: `form_natural_parties`; the
        // share below only limits the seeded hunters.)
        let hunting: Vec<usize> = (0..self.brains.len())
            .filter(|&i| {
                let b = &self.brains[i];
                !b.natural()
                    && !matches!(b.state, State::Away | State::Dead { .. })
                    && b.plan == Plan::Hunt
                    && !self.claims.claimed(b.area)
            })
            .collect();
        let want = (hunting.len() * s.party_percent as usize + 50) / 100;
        let mut partied = hunting
            .iter()
            .filter(|&&i| self.brains[i].party.is_some())
            .count();
        if partied + 2 > want {
            return;
        }
        let mut groups: BTreeMap<(u8, u8, usize, bool), Vec<usize>> = BTreeMap::new();
        for &i in &hunting {
            let b = &self.brains[i];
            if b.party.is_none() && b.party_cd <= now {
                groups
                    .entry((
                        b.zone,
                        if crate::zone_rules::rule(b.zone).party_other_nation {
                            0
                        } else {
                            b.nation
                        },
                        b.area,
                        b.natural(),
                    ))
                    .or_default()
                    .push(i);
            }
        }
        for (_, mut group) in groups {
            group.sort_by_key(|&i| (self.brains[i].level, self.brains[i].id));
            while group.len() >= 2 && partied + 2 <= want {
                // Pick an anchor, then fellows within the level spread, a
                // priest and other jobs first.
                let at = self.rng.range(0, group.len() as u64 - 1) as usize;
                let anchor = group[at];
                let level = self.brains[anchor].level;
                let spread = s.party_level_spread;
                let mut near: Vec<usize> = group
                    .iter()
                    .copied()
                    .filter(|&i| i != anchor && self.brains[i].level.abs_diff(level) <= spread)
                    .collect();
                if near.is_empty() {
                    group.retain(|&i| i != anchor);
                    continue;
                }
                let [lo, hi] = s.party_size;
                let size = self.rng.range(lo as u64, hi as u64) as usize;
                let mut members = vec![anchor];
                // Clanmates of the anchor first (natural bots), then the rest.
                let clan = self.brains[anchor].clan;
                near.sort_by_cached_key(|&i| {
                    let job = self.brains[i].job;
                    let priest_missing =
                        job == 4 && !members.iter().any(|&m| self.brains[m].job == 4);
                    let mate = clan != 0 && self.brains[i].clan == clan;
                    (!priest_missing, !mate, self.rng.range(0, 1000))
                });
                // Different jobs before repeats.
                let mut rest = Vec::new();
                for i in near {
                    if members.len() >= size {
                        break;
                    }
                    if members
                        .iter()
                        .any(|&m| self.brains[m].job == self.brains[i].job)
                    {
                        rest.push(i);
                    } else {
                        members.push(i);
                    }
                }
                for i in rest {
                    if members.len() >= size {
                        break;
                    }
                    members.push(i);
                }
                if members.len() < 2 {
                    group.retain(|&i| i != anchor);
                    continue;
                }
                group.retain(|i| !members.contains(i));
                partied += members.len();
                self.make_party(config, &members, now);
            }
        }
    }

    /// Priests (job 4) among the members of the party `id`.
    pub(super) fn priests_in_party(&self, id: u32) -> usize {
        self.parties.get(&id).map_or(0, |p| {
            p.members
                .iter()
                .filter(|&&m| self.brains[Self::slot(m)].job == 4)
                .count()
        })
    }

    /// Natural parties of bots only that hold more priests than `priest_cap`
    /// allows (a group that grew before the rule): the priests that joined
    /// last leave (party cooldown, they may join a party with room for a
    /// priest later) until the party is within its cap for the size it then
    /// has. Parties with a player are never touched.
    fn shed_extra_priests(&mut self, now: u64) {
        let ids: Vec<u32> = self.parties.keys().copied().collect();
        for id in ids {
            if self.held_party(Some(id)) || self.humans_in(id) != 0 {
                continue;
            }
            while let Some(party) = self.parties.get(&id) {
                if !party
                    .members
                    .iter()
                    .all(|&m| self.brains[Self::slot(m)].natural())
                    || self.priests_in_party(id) <= priest_cap(party.members.len())
                {
                    break;
                }
                let last = party
                    .members
                    .iter()
                    .rev()
                    .copied()
                    .find(|&m| self.brains[Self::slot(m)].job == 4)
                    .expect("a priest");
                self.leave_party(Self::slot(last), now, true);
            }
        }
    }

    /// Natural bots always try to hunt in a party (owner rule; the seeded
    /// hunters keep `party_percent`). One pass: every solo natural bot that
    /// is hunting (not in town, at a stall, logging out, away or dead), off
    /// its party cooldown and in no regroup first joins a natural party of
    /// its zone and nation with room (leader within the level spread), then
    /// the rest of each zone and nation gather by level into new parties
    /// (clanmates and a priest first, distinct jobs before repeats). Parties
    /// of bots whose level has party-only spots aim at `BIG_PARTY`; one that
    /// cannot get that big yet forms smaller and grows by joiners. A bot
    /// stays solo only when nobody fits. Bots on a gear-upgrade quest form
    /// quest parties among themselves (owner rule: those who share a quest
    /// monster party up and hunt it until the quest is done), the others party
    /// with each other (`natural::quest_kin`); a bot takes the other kind only
    /// when nobody of its own fits, and a party whose members all have the
    /// quest takes only bots who share it. Parties with a player (`held`) are
    /// never touched. A party takes at most `priest_cap` priests (one up to
    /// six members, two at seven and eight; attackers fill first) and sheds
    /// extra ones; priests alone never form a party.
    pub(super) fn form_natural_parties(&mut self, config: &Config, now: u64) {
        let s = &config.settings;
        let spread = s.party_level_spread;
        self.shed_extra_priests(now);
        if now >= self.next_gather {
            self.next_gather = now + quests::GATHER_EVERY_MS;
            self.gather_quest_parties(config, now);
        }
        let mut solos: Vec<usize> = Vec::new();
        for i in 0..self.brains.len() {
            let b = &self.brains[i];
            if b.natural()
                && b.party.is_none()
                && b.party_cd <= now
                && b.plan == Plan::Hunt
                && !matches!(b.state, State::Away | State::Dead { .. })
                && b.area < config.areas.len()
                && !self.claims.claimed(b.area)
                && b.back.is_none_or(|(_, until)| until <= now)
                && !self.regrouping(i)
            {
                solos.push(i);
            }
        }
        // 0. Small parties of bots whose level has party-only spots merge
        // (same zone and nation, leaders within the level spread, at most
        // eight together) so that parties of six or more come about.
        let mut small: Vec<u32> = self
            .parties
            .iter()
            .filter(|(id, p)| {
                if !p.members.contains(&p.leader) {
                    return false;
                }
                let l = &self.brains[Self::slot(p.leader)];
                !self.held_party(Some(**id))
                    && !self.mage_party(Some(**id))
                    && !self.claims.claimed(l.area)
                    && p.members.len() < natural::BIG_PARTY[0]
                    && self.humans_in(**id) == 0
                    && l.natural()
                    && l.plan == Plan::Hunt
                    && config.party_only_band(l.nation, l.level)
                    && p.members.iter().all(|&m| {
                        let b = &self.brains[Self::slot(m)];
                        b.natural() && b.plan == Plan::Hunt && b.party == Some(**id)
                    })
            })
            .map(|(&id, _)| id)
            .collect();
        small.sort_by_key(|id| std::cmp::Reverse(self.parties[id].members.len()));
        // Each bot's gear-quest monsters, worked out once for the whole pass.
        let gear: Vec<Vec<u16>> = (0..self.brains.len())
            .map(|i| self.gear_of(config, i))
            .collect();
        let mut gone: HashSet<u32> = HashSet::new();
        let mut merged: HashSet<u32> = HashSet::new();
        // Parties of the same quest kind merge first (owner rule); the others
        // only after the solos have joined their kin (below).
        self.merge_small(config, now, true, &small, &gear, &mut gone, &mut merged);
        if solos.is_empty() {
            self.merge_small(config, now, false, &small, &gear, &mut gone, &mut merged);
            return;
        }
        // 1. Join a natural party with room.
        let full = s.party_size[1].min(humans::FULL);
        let mut open: Vec<(u32, usize, usize)> = Vec::new();
        let mut gears: HashMap<u32, (Vec<u16>, bool)> = HashMap::new();
        for (&id, party) in &self.parties {
            if self.held_party(Some(id))
                || self.mage_party(Some(id))
                || !party.members.contains(&party.leader)
            {
                continue;
            }
            let leader = Self::slot(party.leader);
            let l = &self.brains[leader];
            if !l.natural()
                || self.claims.claimed(l.area)
                || l.plan != Plan::Hunt
                || matches!(l.state, State::Away | State::Dead { .. })
            {
                continue;
            }
            let big = config.party_only_band(l.nation, l.level);
            let room = if big { natural::BIG_PARTY[1] } else { full };
            if party.members.len() + self.humans_in(id) < room {
                open.push((id, leader, room - party.members.len() - self.humans_in(id)));
                gears.insert(id, self.party_gear(&gear, id));
            }
        }
        let mut left: Vec<usize> = Vec::new();
        for &i in &solos {
            let (zone, nation, level) = {
                let b = &self.brains[i];
                (b.zone, b.nation, b.level)
            };
            let mine = &gear[i];
            // (Now and then one at the level cap helps out in its clan.)
            let helps = self.brains[i].helps_clan(now);
            let best = open
                .iter()
                .enumerate()
                .filter(|(_, (id, leader, room))| {
                    let l = &self.brains[*leader];
                    // A party of bots who all have the quest keeps to them.
                    let (theirs, pure) = &gears[id];
                    *room > 0
                        && (self.brains[i].job != 4
                            || self.priests_in_party(*id)
                                < priest_cap(self.parties[id].members.len() + 1))
                        && l.zone == zone
                        && humans::nations_ok(zone, l.nation, nation)
                        && (l.level.abs_diff(level) <= spread || helps && self.clan_party(i, *id))
                        && (!*pure || natural::quest_kin(mine, theirs))
                })
                .min_by_key(|(_, (id, leader, _))| {
                    let l = &self.brains[*leader];
                    (
                        !(helps && self.clan_party(i, *id)),
                        !natural::quest_kin(mine, &gears[id].0),
                        l.level.abs_diff(level),
                        l.area != self.brains[i].area,
                    )
                })
                .map(|(k, _)| k);
            let Some(k) = best else {
                left.push(i);
                continue;
            };
            let (id, leader, _) = open[k];
            open[k].2 -= 1;
            let (to_area, until) = {
                let l = &self.brains[leader];
                (l.area, l.area_until)
            };
            let member = self.brains[i].id;
            self.parties
                .get_mut(&id)
                .expect("party")
                .members
                .push(member);
            let size = self.parties[&id].members.len();
            gears.insert(id, self.party_gear(&gear, id));
            self.adopt_spot(i, leader);
            let b = &mut self.brains[i];
            b.party = Some(id);
            b.row_dirty = true;
            b.area = to_area;
            b.area_until = until;
            let need = {
                let l = &self.brains[leader];
                config.party_need(l.nation, l.level)
            };
            if size == need {
                // Big enough for the party-only spots: the leader chooses again.
                self.brains[leader].area_until = now;
                for &m in &self.party_slots(leader) {
                    self.brains[m].area_until = now;
                }
            }
            self.counters.parties_formed += 1;
        }
        // Short parties of different quest kinds merge only now, when no solo
        // of their own kind was left to fill them.
        self.merge_small(config, now, false, &small, &gear, &mut gone, &mut merged);
        // 2. The rest gather by zone and nation, level by level.
        let mut groups: BTreeMap<(u8, u8), Vec<usize>> = BTreeMap::new();
        for i in left {
            let b = &self.brains[i];
            let nation = if crate::zone_rules::rule(b.zone).party_other_nation {
                0
            } else {
                b.nation
            };
            groups.entry((b.zone, nation)).or_default().push(i);
        }
        for (_, mut group) in groups {
            group.sort_by_key(|&i| (self.brains[i].level, self.brains[i].id));
            while group.len() >= 2 {
                let at = self.rng.range(0, group.len() as u64 - 1) as usize;
                let anchor = group[at];
                let level = self.brains[anchor].level;
                let near_all: Vec<usize> = group
                    .iter()
                    .copied()
                    .filter(|&i| i != anchor && self.brains[i].level.abs_diff(level) <= spread)
                    .collect();
                if near_all.is_empty() {
                    group.retain(|&i| i != anchor);
                    continue;
                }
                let big = config.party_only_band(self.brains[anchor].nation, level);
                let [lo, hi] = if big {
                    [
                        config.party_need(self.brains[anchor].nation, level),
                        natural::BIG_PARTY[1],
                    ]
                } else {
                    s.party_size
                };
                let size = self.rng.range(lo as u64, hi as u64) as usize;
                let mut members = vec![anchor];
                let clan = self.brains[anchor].clan;
                // Same quest kind as the anchor first (owner rule); the other
                // kind only when that cannot make a party of `lo` members.
                let mut near = near_all;
                near.sort_by_cached_key(|&i| {
                    let job = self.brains[i].job;
                    let priest_missing =
                        job == 4 && !members.iter().any(|&m| self.brains[m].job == 4);
                    let mate = clan != 0 && self.brains[i].clan == clan;
                    // Big-band bots first for a big party.
                    let fit =
                        big && !config.party_only_band(self.brains[i].nation, self.brains[i].level);
                    (fit, !priest_missing, !mate, self.rng.range(0, 1000))
                });
                // Priests only within `priest_cap` for the size so far, and
                // attackers fill first (a second priest is a 7th or 8th
                // member when nobody else is left).
                let fits = |this: &Self, members: &[usize], i: usize| {
                    this.brains[i].job != 4
                        || members.iter().filter(|&&m| this.brains[m].job == 4).count()
                            < priest_cap(members.len() + 1)
                };
                let mine = &gear[anchor];
                let (near, other): (Vec<usize>, Vec<usize>) = near
                    .into_iter()
                    .partition(|&i| natural::quest_kin(mine, &gear[i]));
                let least = lo.max(2);
                for (pool, want) in [(near, size), (other, least)] {
                    if members.len() >= want
                        || (want == least
                            && members.len() >= least
                            && members.iter().any(|&m| self.brains[m].job != 4))
                    {
                        continue;
                    }
                    let mut rest = Vec::new();
                    for i in pool {
                        if members.len() >= want {
                            break;
                        }
                        if members
                            .iter()
                            .any(|&m| self.brains[m].job == self.brains[i].job)
                        {
                            rest.push(i);
                        } else if fits(self, &members, i) {
                            members.push(i);
                        }
                    }
                    rest.sort_by_key(|&i| self.brains[i].job == 4);
                    for i in rest {
                        if members.len() >= want {
                            break;
                        }
                        if fits(self, &members, i) {
                            members.push(i);
                        }
                    }
                }
                // (Priests alone never form a party.)
                if members.iter().all(|&m| self.brains[m].job == 4) {
                    members.truncate(1);
                }
                if members.len() < 2 {
                    group.retain(|&i| i != anchor);
                    continue;
                }
                group.retain(|i| !members.contains(i));
                self.make_party(config, &members, now);
            }
        }
    }

    /// The monsters the gear-upgrade quests of a party's members want, and
    /// whether every member has such a quest (a quest party).
    pub(super) fn party_gear(&self, gear: &[Vec<u16>], party: u32) -> (Vec<u16>, bool) {
        let mut all = Vec::new();
        let mut pure = true;
        for &m in &self.parties[&party].members {
            let g = &gear[Self::slot(m)];
            pure &= !g.is_empty();
            all.extend(g.iter().copied());
        }
        all.sort_unstable();
        all.dedup();
        (all, pure)
    }

    /// Merges short parties of bots whose level has party-only spots (same
    /// zone and nation, leaders within the level spread, at most eight
    /// together). `strict`: only parties of the same quest kind (`quest_kin`);
    /// otherwise the other kinds too, but never into a party that already has
    /// the size its spot needs or that the strict pass grew (a quest party
    /// keeps its members).
    #[allow(clippy::too_many_arguments)]
    fn merge_small(
        &mut self,
        config: &Config,
        now: u64,
        strict: bool,
        small: &[u32],
        gear: &[Vec<u16>],
        gone: &mut HashSet<u32>,
        merged: &mut HashSet<u32>,
    ) {
        let spread = config.settings.party_level_spread;
        for k in 0..small.len() {
            let a = small[k];
            if gone.contains(&a) || !self.parties.contains_key(&a) {
                continue;
            }
            for &b in &small[k + 1..] {
                if gone.contains(&b) || !self.parties.contains_key(&b) {
                    continue;
                }
                let (la, lb) = (
                    &self.brains[Self::slot(self.parties[&a].leader)],
                    &self.brains[Self::slot(self.parties[&b].leader)],
                );
                let total = self.parties[&a].members.len() + self.parties[&b].members.len();
                let need = config.party_need(la.nation, la.level);
                if !strict
                    && (self.parties[&a].members.len() >= need
                        || self.parties[&b].members.len() >= need
                        || merged.contains(&a)
                        || merged.contains(&b)
                        || self.parties[&a].members.len() >= natural::BIG_PARTY[0])
                {
                    continue;
                }
                if la.zone != lb.zone
                    || !humans::nations_ok(la.zone, la.nation, lb.nation)
                    || la.level.abs_diff(lb.level) > spread
                    || total > natural::BIG_PARTY[1]
                {
                    // (Two priests may merge: the next pass sheds the extra
                    // one, so small parties still grow to their spot's size.)
                    continue;
                }
                if strict
                    && !natural::quest_kin(&self.party_gear(gear, a).0, &self.party_gear(gear, b).0)
                {
                    continue;
                }
                let moving = self.parties.remove(&b).expect("party").members;
                let leader = Self::slot(self.parties[&a].leader);
                let (to_area, until) = (self.brains[leader].area, self.brains[leader].area_until);
                for m in moving {
                    self.parties.get_mut(&a).expect("party").members.push(m);
                    self.adopt_spot(Self::slot(m), leader);
                    let br = &mut self.brains[Self::slot(m)];
                    br.party = Some(a);
                    br.row_dirty = true;
                    br.area = to_area;
                    br.area_until = until;
                }
                gone.insert(b);
                if strict {
                    merged.insert(a);
                }
                if total >= need {
                    for m in self.party_slots(leader) {
                        self.brains[m].area_until = now;
                    }
                    break;
                }
            }
        }
    }

    /// Forms a party of the hunters at `members` (indices).
    pub(super) fn make_party(&mut self, config: &Config, members: &[usize], now: u64) {
        let id = self.next_party;
        self.next_party += 1;
        let [pa, pz] = config.settings.party_minutes;
        // The leader is a fighter by preference: warrior, rogue, mage, priest.
        let leader = *members
            .iter()
            .min_by_key(|&&i| (self.brains[i].job, self.brains[i].id))
            .expect("a member");
        for &m in members {
            self.brains[m].party = Some(id);
            self.brains[m].row_dirty = true;
        }
        self.parties.insert(
            id,
            Party {
                looted: 0,
                leader: self.brains[leader].id,
                members: members.iter().map(|&m| self.brains[m].id).collect(),
                until: now + self.rng.range(pa, pz) * 60_000,
            },
        );
        // The party hunts together in the leader's area.
        let area = self.brains[leader].area;
        // A big party (natural bots) chooses among the spots only it may
        // hunt at once; its members come from all over the zone.
        let until = if members.len() >= natural::BIG_PARTY[0] && self.brains[leader].natural() {
            now
        } else {
            self.brains[leader].area_until
        };
        for &m in members {
            if m != leader && self.brains[leader].natural() {
                self.adopt_spot(m, leader);
            }
            self.brains[m].area = area;
            self.brains[m].area_until = until;
        }
        self.counters.parties_formed += 1;
    }

    /// A natural priest prefers to join an available party
    /// and is never held back by the party cooldown. It joins any natural
    /// party of its zone and nation that has room, within twice the party
    /// level spread (it walks to the leader's area like any member), else
    /// forms one with the lone natural bots of its area, whatever the
    /// configured party share. With no partner at all it waits where it is
    /// until its session ends (its day's budget keeps draining).
    fn seat_lone_priests(&mut self, config: &Config, now: u64) {
        let s = &config.settings;
        let claimed: HashSet<usize> = (0..config.areas.len())
            .filter(|&i| self.claims.claimed(i))
            .collect();
        let free = |b: &Brain, priest: bool| {
            b.natural()
                && b.party.is_none()
                && b.room_until <= now
                && (priest || b.party_cd <= now)
                && b.plan == Plan::Hunt
                && !matches!(b.state, State::Away | State::Dead { .. })
                && !claimed.contains(&b.area)
        };
        let priests: Vec<usize> = (0..self.brains.len())
            .filter(|&i| self.brains[i].job == 4 && free(&self.brains[i], true))
            .collect();
        for p in priests {
            if !free(&self.brains[p], true) {
                continue;
            }
            let (zone, nation, area, level) = {
                let b = &self.brains[p];
                (b.zone, b.nation, b.area, b.level)
            };
            // A natural party with room: the nearest in level.
            let spread = s.party_level_spread.saturating_mul(2);
            let open = self
                .parties
                .iter()
                // (A held party whose bots all left keeps no leader.)
                .filter(|(id, party)| {
                    if !party.members.contains(&party.leader) {
                        return false;
                    }
                    // A party of a band with party-only spots grows to eight.
                    let lead = &self.brains[Self::slot(party.leader)];
                    let room = if config.party_only_band(lead.nation, lead.level) {
                        natural::BIG_PARTY[1]
                    } else {
                        s.party_size[1].min(humans::FULL)
                    };
                    party.members.contains(&party.leader)
                        && party.members.len() + self.humans_in(**id) < room
                })
                .filter_map(|(&id, party)| {
                    let leader = &self.brains[Self::slot(party.leader)];
                    let alive = !matches!(leader.state, State::Away | State::Dead { .. });
                    (alive
                        && !self.claims.claimed(leader.area)
                        && leader.natural()
                        && leader.zone == zone
                        && humans::nations_ok(zone, leader.nation, nation)
                        && leader.level.abs_diff(level) <= spread
                        && !party
                            .members
                            .iter()
                            .any(|&m| self.brains[Self::slot(m)].job == 4))
                    .then_some((leader.level.abs_diff(level), id))
                })
                .min();
            if let Some((_, id)) = open {
                let leader = self.parties[&id].leader;
                let (to_area, until) = {
                    let l = &self.brains[Self::slot(leader)];
                    (l.area, l.area_until)
                };
                let member = self.brains[p].id;
                self.parties
                    .get_mut(&id)
                    .expect("party")
                    .members
                    .push(member);
                self.adopt_spot(p, Self::slot(leader));
                let b = &mut self.brains[p];
                b.party = Some(id);
                b.row_dirty = true;
                b.area = to_area;
                b.area_until = until;
                self.counters.parties_formed += 1;
                continue;
            }
            let mut mates: Vec<usize> = (0..self.brains.len())
                .filter(|&i| {
                    let b = &self.brains[i];
                    i != p
                        && free(b, false)
                        && b.job != 4
                        && b.zone == zone
                        && humans::nations_ok(zone, b.nation, nation)
                        && b.area == area
                        && b.level.abs_diff(level) <= s.party_level_spread
                })
                .collect();
            if mates.is_empty() {
                continue;
            }
            mates.sort_by_key(|&i| (self.brains[i].level.abs_diff(level), self.brains[i].id));
            let [lo, hi] = s.party_size;
            let size = self.rng.range(lo as u64, hi as u64).max(2) as usize;
            let mut members = vec![p];
            for i in mates {
                if members.len() >= size {
                    break;
                }
                if !members
                    .iter()
                    .any(|&m| self.brains[m].job == self.brains[i].job)
                {
                    members.push(i);
                }
            }
            if members.len() < 2 {
                continue;
            }
            self.make_party(config, &members, now);
        }
    }

    /// Whether a member takes part in the hunt at the spot now: alive,
    /// hunting and not out on a trip of its own.
    fn fielding(&self, id: u16) -> bool {
        let b = &self.brains[Self::slot(id)];
        b.plan == Plan::Hunt
            && !b.trip_member
            && b.hp > 0
            && !matches!(b.state, State::Dead { .. } | State::Away)
    }

    /// The member the others follow and fight beside. A leader that is away
    /// (in town, on a trip, dead) hands the lead to the first fighting
    /// member; a party with nobody hunting keeps its leader. A natural
    /// priest supports whoever fights and never leads the way into the
    /// spot, so a party it leads follows its first fighter instead;
    /// otherwise the priest stands by its fighters and they by it, and
    /// nobody hunts.
    fn field_lead(&self, party: &Party) -> u16 {
        let priest = |id: u16| {
            let b = &self.brains[Self::slot(id)];
            b.natural() && b.job == 4
        };
        let mut lead = party.leader;
        if !party.members.contains(&lead) || !self.fielding(lead) {
            let out = |m: &u16| !self.fielding(*m);
            let pool: Vec<u16> = party.members.iter().copied().filter(|m| !out(m)).collect();
            if let Some(&first) = pool.iter().find(|&&m| !priest(m)).or_else(|| pool.first()) {
                lead = first;
            }
        }
        if party.members.contains(&lead) && priest(lead) {
            // A fighter on a trip (walking back too) never leads.
            party
                .members
                .iter()
                .copied()
                .filter(|&m| !priest(m))
                .find(|&m| self.fielding(m))
                .unwrap_or(lead)
        } else {
            lead
        }
    }

    /// The party picture each member sees at the start of a tick.
    pub(super) fn party_views(&self) -> HashMap<u32, PartyInfo> {
        self.parties
            .iter()
            .map(|(&id, party)| {
                (
                    id,
                    PartyInfo {
                        leader: self.field_lead(party),
                        human_fighter: self.humans.fighters.contains(&id),
                        human_target: self.humans.targets.get(&id).copied(),
                        focus: None,
                        mages: None,
                        disguised: None,
                        members: party
                            .members
                            .iter()
                            .map(|&m| self.brains[Self::slot(m)].ally())
                            .collect(),
                    },
                )
            })
            .collect()
    }

    /// Credits a kill to the killer and its party members near it.
    pub(super) fn award(&mut self, config: &Config, deps: &Deps, killer: u16, mob: &MobView) {
        let slot = Self::slot(killer);
        let (party, level, at) = {
            let b = &self.brains[slot];
            (b.party, b.level, (b.x, b.z))
        };
        let near: Vec<usize> = match party.and_then(|p| self.parties.get(&p)) {
            Some(p) => p
                .members
                .iter()
                .map(|&m| Self::slot(m))
                .filter(|&m| {
                    let b = &self.brains[m];
                    b.hp > 0
                        && !matches!(b.state, State::Dead { .. } | State::Away)
                        && b.zone == self.brains[slot].zone
                        && (b.x - at.0).hypot(b.z - at.1) <= 500.0
                })
                .collect(),
            None => vec![slot],
        };
        if near.len() <= 1 {
            let gain = config.kill_xp(deps, level, mob.prototype, mob.level);
            self.add_xp(config, slot, gain);
            return;
        }
        // The server's party rule: 30 percent more per extra member, split by level.
        let total: u64 = near.iter().map(|&m| u64::from(self.brains[m].level)).sum();
        let average = (total / near.len() as u64) as i16;
        let modifier = match i16::from(mob.level) - average {
            8.. => 2.0,
            5.. => 1.5,
            2.. => 1.2,
            _ => 1.0,
        };
        let reward = f64::from(config.rewards.get(&mob.prototype).copied().unwrap_or(0));
        let bonus = 1.0 + 0.3 * (near.len() - 1) as f64;
        for &m in &near {
            let l = self.brains[m].level;
            let gain = reward * modifier * bonus * f64::from(l) / total as f64
                * f64::from(deps.exp_percent)
                / 100.0
                * config.exp_share(l);
            self.add_xp(config, m, gain);
        }
    }

    pub(super) fn add_xp(&mut self, config: &Config, slot: usize, amount: f64) {
        if self.brains[slot].gain(config, amount) {
            self.counters.level_ups += 1;
        }
    }

    /// Gives hunters that nobody watches the experience of an estimated rate.
    pub(super) fn drift_xp(&mut self, config: &Config, deps: &Deps, slot: usize, seconds: f64) {
        let b = &self.brains[slot];
        if b.natural()
            || b.plan != Plan::Hunt
            || !matches!(
                b.state,
                State::Idle { .. } | State::Rest | State::Fight { .. }
            )
        {
            return;
        }
        let area = &config.areas[b.area];
        let gain = config.drift_xp_per_hour(deps, area, b.level) * seconds / 3600.0;
        self.add_xp(config, slot, gain);
    }

    /// Saves what changed: returns the rows and the names to delete.
    pub(crate) fn take_dirty(
        &mut self,
        config: &Config,
        natural_only: bool,
    ) -> (Vec<(Identity, bool)>, Vec<String>) {
        let mut rows = Vec::new();
        for b in &mut self.brains {
            if natural_only && !b.natural() {
                continue;
            }
            if b.row_dirty && !matches!(b.state, State::Away) {
                b.row_dirty = false;
                rows.push((b.identity(config), true));
                if let Some(nat) = b.nat.as_mut() {
                    nat.items_dirty = false;
                    nat.inn_dirty = false;
                    nat.quests_dirty = false;
                }
            }
        }
        let seeded: &mut [Identity] = if natural_only {
            &mut []
        } else {
            &mut self.bench
        };
        for ident in seeded.iter_mut().chain(self.nat_bench.iter_mut()) {
            if ident.dirty {
                ident.dirty = false;
                rows.push((ident.clone(), false));
                if let Some(nat) = ident.nat.as_mut() {
                    nat.items_dirty = false;
                    nat.inn_dirty = false;
                    nat.quests_dirty = false;
                }
            }
        }
        let deletes = if natural_only {
            Vec::new()
        } else {
            std::mem::take(&mut self.deleted)
        };
        // A name saved and deleted in one batch stays deleted only if it is gone.
        rows.retain(|(i, _)| !deletes.contains(&i.name));
        (rows, deletes)
    }

    /// A save failed: mark everything dirty again.
    pub(crate) fn requeue(&mut self, rows: &[(Identity, bool)], deletes: Vec<String>) {
        for (ident, online) in rows {
            if *online {
                if let Some(b) = self
                    .brains
                    .iter_mut()
                    .find(|b| b.name == ident.name && !matches!(b.state, State::Away))
                {
                    b.row_dirty = true;
                    if let Some(nat) = b.nat.as_mut() {
                        nat.items_dirty = true;
                    }
                }
            } else if let Some(b) = self
                .bench
                .iter_mut()
                .chain(self.nat_bench.iter_mut())
                .find(|b| b.name == ident.name)
            {
                b.dirty = true;
                if let Some(nat) = b.nat.as_mut() {
                    nat.items_dirty = true;
                }
            }
        }
        self.deleted.extend(deletes);
    }
}

// ---- Test access ---------------------------------------------------------

/// A hunter as tests and reports see it.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct Probe {
    pub progress: u64,
    pub id: u16,
    pub name: String,
    pub zone: u8,
    pub nation: u8,
    pub job: u8,
    pub level: u8,
    pub xp: u64,
    pub x: f32,
    pub z: f32,
    pub max_hp: u16,
    pub state: &'static str,
    pub plan: &'static str,
    pub party: Option<u32>,
}

#[cfg(test)]
impl Squad {
    pub(crate) fn probe(&self) -> Vec<Probe> {
        self.brains
            .iter()
            .filter(|b| !matches!(b.state, State::Away))
            .map(|b| Probe {
                progress: b.supplies.progress,
                id: b.id,
                name: b.name.clone(),
                zone: b.zone,
                nation: b.nation,
                job: b.job,
                level: b.level,
                xp: b.xp,
                x: b.x / 10.0,
                z: b.z / 10.0,
                max_hp: b.max_hp,
                state: match b.state {
                    State::Idle { .. } => "idle",
                    State::Walk => "walk",
                    State::Fight { .. } => "fight",
                    State::Rest => "rest",
                    State::Dead { .. } => "dead",
                    State::Away => "away",
                },
                plan: match b.plan {
                    Plan::Hunt => "hunt",
                    Plan::Visit(_) => "visit",
                    Plan::Shelter => "shelter",
                    Plan::Logout => "logout",
                    Plan::Transfer => "transfer",
                    Plan::Stall(_) => "stall",
                    Plan::War => "war",
                },
                party: b.party,
            })
            .collect()
    }

    pub(crate) fn bench_len(&self) -> usize {
        self.bench.len()
    }

    /// Party members of a party id, with the leader first.
    pub(crate) fn party_of(&self, party: u32) -> Option<(u16, Vec<u16>)> {
        self.parties
            .get(&party)
            .map(|p| (p.leader, p.members.clone()))
    }

    #[cfg(test)]
    pub(crate) fn make_party_for_test(&mut self, config: &Config, ids: &[u16], now: u64) {
        let slots: Vec<usize> = ids.iter().map(|&id| Self::slot(id)).collect();
        self.make_party(config, &slots, now);
    }

    pub(crate) fn party_ids(&self) -> Vec<u32> {
        self.parties.keys().copied().collect()
    }

    /// Sets a hunter's HP (tests).
    pub(crate) fn set_hp(&mut self, id: u16, hp: u16) {
        let b = &mut self.brains[Self::slot(id)];
        b.hp = hp.min(b.max_hp);
        b.dirty = true;
    }

    pub(crate) fn hp_of(&self, id: u16) -> u16 {
        self.brains[Self::slot(id)].hp
    }

    /// Gives experience as a kill would (tests).
    pub(crate) fn give_xp(&mut self, config: &Config, id: u16, amount: f64) {
        let slot = Self::slot(id);
        self.add_xp(config, slot, amount);
    }

    pub(crate) fn level_of(&self, id: u16) -> u8 {
        self.brains[Self::slot(id)].level
    }

    pub(crate) fn xp_of(&self, id: u16) -> u64 {
        self.brains[Self::slot(id)].xp
    }

    /// Ends a hunter's login session now (tests).
    pub(crate) fn expire_session(&mut self, id: u16) {
        self.brains[Self::slot(id)].session_end = 0;
    }

    /// Forces the party's time to end (tests).
    pub(crate) fn expire_party(&mut self, party: u32) {
        if let Some(p) = self.parties.get_mut(&party) {
            p.until = 0;
        }
    }

    /// Makes the hunter's area timer run out (tests).
    pub(crate) fn expire_area(&mut self, id: u16) {
        self.brains[Self::slot(id)].area_until = 0;
    }

    /// Sets the level directly (tests).
    pub(crate) fn set_level(&mut self, id: u16, level: u8) {
        let b = &mut self.brains[Self::slot(id)];
        b.level = level;
        b.leveled = true;
    }

    pub(crate) fn area_of(&self, id: u16) -> usize {
        self.brains[Self::slot(id)].area
    }

    /// Writes the changed rows like the periodic save does (tests).
    pub(crate) fn persist(&mut self, db: &Connection, config: &Config) -> bool {
        let (rows, deletes) = self.take_dirty(config, false);
        save_roster(db, &rows, &deletes).is_ok()
    }

    /// Takes the dirty rows, fails the write and queues them again (tests);
    /// returns how many rows were queued.
    pub(crate) fn fail_a_save(&mut self, config: &Config) -> usize {
        let (rows, deletes) = self.take_dirty(config, false);
        let broken = Connection::open_in_memory().unwrap();
        assert!(save_roster(&broken, &rows, &deletes).is_err());
        self.requeue(&rows, deletes);
        rows.len()
    }

    /// Puts the given hunters into one party led by the first (tests).
    pub(crate) fn natural_clear_avoid_for_test(&mut self, id: u16) {
        let b = &mut self.brains[Self::slot(id)];
        b.hunt_avoid_area = None;
        b.hunt_empty_since = None;
    }

    /// The field lead the party of `id` follows (`field_lead`).
    pub(crate) fn field_lead_for_test(&self, id: u16) -> Option<u16> {
        let party = self.brains[Self::slot(id)].party?;
        self.parties.get(&party).map(|p| self.field_lead(p))
    }

    /// A natural bot's own-zone town trip decision (tests).
    pub(crate) fn own_trip_for_test(&mut self, config: &Config, id: u16, now: u64) {
        self.party_trip(config, Self::slot(id), now);
    }

    /// (visiting, trip member, party) of a hunter (tests).
    pub(crate) fn trip_state_for_test(&self, id: u16) -> (bool, bool, Option<u32>) {
        let b = &self.brains[Self::slot(id)];
        (matches!(b.plan, Plan::Visit(_)), b.trip_member, b.party)
    }

    /// The party's nominal leader (tests).
    pub(crate) fn party_leader_for_test(&self, id: u16) -> Option<u16> {
        let party = self.brains[Self::slot(id)].party?;
        self.parties.get(&party).map(|p| p.leader)
    }

    /// Ends a hunter's visit as the plan does (tests).
    pub(crate) fn end_visit_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].plan = Plan::Hunt;
    }

    pub(crate) fn sync_party_command_for_test(&mut self, config: &Config) {
        self.sync_party_command(config);
    }

    pub(crate) fn party_command_for_test(&self, id: u16) -> bool {
        self.brains[Self::slot(id)].party_command
    }

    pub(crate) fn force_party(&mut self, ids: &[u16]) {
        for &id in ids {
            self.leave_party(Self::slot(id), 0, false);
        }
        let party = self.next_party;
        self.next_party += 1;
        for &id in ids {
            self.brains[Self::slot(id)].party = Some(party);
        }
        self.parties.insert(
            party,
            Party {
                looted: 0,
                leader: ids[0],
                members: ids.to_vec(),
                until: u64::MAX,
            },
        );
    }

    pub(crate) fn priest_cap_for_test(size: usize) -> usize {
        priest_cap(size)
    }

    /// Priests per natural party, and how many natural priests are solo or
    /// partied (simulation report).
    pub(crate) fn priest_party_report_for_test(&self) -> String {
        let mut per = std::collections::BTreeMap::new();
        for id in self.parties.keys() {
            let p = &self.parties[id];
            if p.members
                .iter()
                .all(|&m| self.brains[Self::slot(m)].natural())
            {
                *per.entry((p.members.len().min(8), self.priests_in_party(*id)))
                    .or_insert(0usize) += 1;
            }
        }
        let live = |b: &&Brain| b.natural() && b.job == 4 && !matches!(b.state, State::Away);
        let all = self.brains.iter().filter(live).count();
        let solo = self
            .brains
            .iter()
            .filter(live)
            .filter(|b| b.party.is_none())
            .count();
        format!("PRIESTS (size, priests): parties {per:?}; natural priests {all}, solo {solo}")
    }

    /// One party formation pass (tests).
    pub(crate) fn form_parties_for_test(&mut self, config: &Config, now: u64) {
        self.form_natural_parties(config, now);
    }

    /// The members of a hunter's party, in joining order (tests).
    pub(crate) fn party_members_for_test(&self, id: u16) -> Vec<u16> {
        self.brains[Self::slot(id)]
            .party
            .and_then(|p| self.parties.get(&p))
            .map(|p| p.members.clone())
            .unwrap_or_default()
    }

    pub(crate) fn bench_names(&self) -> Vec<String> {
        self.bench.iter().map(|b| b.name.clone()).collect()
    }
}
