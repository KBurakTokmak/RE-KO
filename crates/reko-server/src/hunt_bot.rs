//! Server-only hunting bots: fake characters that leave town, walk to a
//! hunting area, fight ordinary monsters, get hit back, die and respawn, so a
//! small server looks populated (owner request).
//!
//! A hunter has a `Session` mirror in `Hub::hunters` (name, look, gear,
//! position, HP), never in `Hub::players`, so counts, rankings, parties,
//! trades, whispers and player attacks cannot reach it. Players see it through
//! the normal region lists and user-in records (`Hub::place_hunter`). Its
//! behaviour state lives in a task-local `Squad`; one task steps it every
//! 500 ms.
//!
//! Monsters treat hunters as ordinary targets (`World::observe_bots`) and queue
//! strikes for them; hunters hit monsters through `World::bot_strikes`. Damage
//! done by hunters is credited to the key `#<id>`, which every reward reader
//! ignores: a hunter-only kill gives no loot, coins, experience or quest credit.
//!
//! Abstract mode: in a zone without a real player a hunter makes no `World`
//! call and no broadcast; it only moves timers and its position along.
//!
//! The data (areas, routes, looks, gear tiers, skills, settings and names)
//! lives in `world_reference_rules` rows of table `HUNT_BOT`, shipped by
//! migration 051 from `data/hunt-bots.json`. Level, party, area change and
//! persistence are not implemented yet: hunters keep the level they spawned
//! with (hooks: `Brain::next_area`).
use crate::{
    bots::{HUNTER_FIRST, HUNTER_MAX, NameStyles, Rng, nickname, reserve},
    characters::{Character, CreationRules},
    combat::{self, Catalog, Stats},
    lobby::Lobby,
    monsters::{BotStrike, BotView, MobView, World},
    movement::Position,
    skills,
    social::Hub,
    starter::Item,
    world_entry::Session,
};
use rusqlite::Connection;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

/// The mirror of a hunter in `Hub::hunters`.
pub(crate) struct Hunter {
    pub session: Session,
}

// ---- Data ----------------------------------------------------------------

#[derive(Deserialize)]
struct Settings {
    tick_ms: u64,
    /// Hits an average fight takes (the monster's maximum HP / this is one hit).
    hits_to_kill: [u32; 2],
    damage_jitter_percent: u32,
    miss_percent: u32,
    skill_chance_percent: u32,
    skill_cooldown_ms: u64,
    skill_multiplier: [f32; 2],
    swing_ms: [u64; 2],
    /// Native speed unit: 0.1 m/s.
    walk_speed: u16,
    melee_reach_m: f32,
    ranged_reach_m: f32,
    level_below: u8,
    level_above: u8,
    /// Longest respawn of a monster hunters fight (rarer ones are left alone).
    max_respawn_seconds: u64,
    /// Other hunters allowed on a monster a hunter joins.
    max_bots_per_mob: u8,
    rest_below_percent: u32,
    rest_until_percent: u32,
    rest_regen_percent_per_second: f32,
    /// Share of the monsters' damage a hunter takes (they wear no potions).
    damage_taken_percent: u32,
    corpse_seconds: [u64; 2],
    respawn_spread_m: f32,
    pause_ms: [u64; 2],
    /// Stat points per job (1 warrior, 2 rogue, 3 mage, 4 priest) as percent
    /// of the level's points over strength, stamina, dexterity, intelligence, charisma.
    stat_weights: HashMap<String, [u32; 5]>,
}

#[derive(Deserialize, Clone)]
pub(crate) struct Area {
    pub name: String,
    pub zone: u8,
    /// 0 for both nations.
    pub nation: u8,
    /// Centre in metres.
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub level: [u8; 2],
    /// Hunters per nation (Karus, El Morad).
    pub hunters: [usize; 2],
    /// Monster prototypes fought here.
    pub protos: Vec<u16>,
}

#[derive(Deserialize)]
struct Route {
    zone: u8,
    nation: u8,
    start: [f32; 2],
    spread_m: f32,
    via: Vec<[f32; 2]>,
}

#[derive(Deserialize)]
struct Look {
    nation: u8,
    race: u8,
    job: u8,
    weight: u64,
}

#[derive(Deserialize)]
struct Gear {
    job: u8,
    level: [u8; 2],
    items: BTreeMap<String, u32>,
}

#[derive(Deserialize)]
struct SkillRule {
    job: u8,
    /// Last three digits of the skill id; the class number comes first.
    n: u32,
    level: u16,
    ranged: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Rule {
    Settings(Box<Settings>),
    Area(Area),
    Route(Route),
    Look(Look),
    Gear(Gear),
    Skill(SkillRule),
    Names(NameStyles),
}

/// Parsed and checked `HUNT_BOT` rows.
pub(crate) struct Config {
    settings: Settings,
    pub(crate) areas: Vec<Area>,
    routes: Vec<Route>,
    looks: Vec<Look>,
    gear: Vec<Gear>,
    skills: Vec<SkillRule>,
    names: NameStyles,
}

/// Class number of a job (1 warrior, 2 rogue, 3 mage, 4 priest) at a level.
fn class_for(nation: u8, job: u8, level: u8) -> u16 {
    let stage = if level >= 60 {
        [6, 8, 10, 12]
    } else if level >= 10 {
        [5, 7, 9, 11]
    } else {
        [1, 2, 3, 4]
    };
    u16::from(nation) * 100 + stage[usize::from(job) - 1]
}

fn metres(value: f32) -> f32 {
    value * 10.0
}

impl Config {
    /// `None` when the save has no `HUNT_BOT` rows (hunters are off).
    pub(crate) fn load(
        db: &Connection,
        catalog: &Catalog,
        creation: &CreationRules,
        spells: &skills::Catalog,
    ) -> anyhow::Result<Option<Self>> {
        let mut query = db.prepare(
            "SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id",
        )?;
        let rows = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if rows.is_empty() {
            return Ok(None);
        }
        let (mut settings, mut names) = (None, None);
        let (mut areas, mut routes, mut looks) = (Vec::new(), Vec::new(), Vec::new());
        let (mut gear, mut skill_rules) = (Vec::new(), Vec::new());
        for row in rows {
            match serde_json::from_str::<Rule>(&row)? {
                Rule::Settings(value) => {
                    anyhow::ensure!(settings.replace(*value).is_none(), "two settings rows");
                }
                Rule::Area(value) => areas.push(value),
                Rule::Route(value) => routes.push(value),
                Rule::Look(value) => looks.push(value),
                Rule::Gear(value) => gear.push(value),
                Rule::Skill(value) => skill_rules.push(value),
                Rule::Names(value) => names = Some(value),
            }
        }
        let config = Self {
            settings: settings.ok_or_else(|| anyhow::anyhow!("missing settings row"))?,
            areas,
            routes,
            looks,
            gear,
            skills: skill_rules,
            names: names.ok_or_else(|| anyhow::anyhow!("missing names row"))?,
        };
        config.check(catalog, creation, spells)?;
        Ok(Some(config))
    }

    fn check(
        &self,
        catalog: &Catalog,
        creation: &CreationRules,
        spells: &skills::Catalog,
    ) -> anyhow::Result<()> {
        let s = &self.settings;
        anyhow::ensure!(s.tick_ms >= 100, "tick_ms below 100");
        anyhow::ensure!(
            s.hits_to_kill[0] >= 1 && s.hits_to_kill[0] <= s.hits_to_kill[1],
            "hits_to_kill"
        );
        anyhow::ensure!(
            s.skill_multiplier[0] > 0.0 && s.skill_multiplier[0] <= s.skill_multiplier[1],
            "skill_multiplier"
        );
        anyhow::ensure!(
            s.swing_ms[0] >= 200 && s.swing_ms[0] <= s.swing_ms[1],
            "swing_ms"
        );
        anyhow::ensure!(s.corpse_seconds[0] <= s.corpse_seconds[1], "corpse_seconds");
        anyhow::ensure!(s.pause_ms[0] <= s.pause_ms[1], "pause_ms");
        anyhow::ensure!(
            s.walk_speed > 0 && s.walk_speed <= 90,
            "walk_speed outside the native range"
        );
        anyhow::ensure!(
            s.miss_percent <= 100
                && s.skill_chance_percent <= 100
                && s.damage_jitter_percent < 100
                && s.rest_below_percent < s.rest_until_percent
                && s.rest_until_percent <= 100
                && s.damage_taken_percent <= 1000,
            "percent out of range"
        );
        anyhow::ensure!(
            s.level_below <= 20 && s.level_above <= 20,
            "level_below and level_above are at most 20"
        );
        anyhow::ensure!(
            s.melee_reach_m > 0.0 && s.ranged_reach_m >= s.melee_reach_m,
            "reach"
        );
        for job in 1..=4 {
            let weights = s
                .stat_weights
                .get(&job.to_string())
                .ok_or_else(|| anyhow::anyhow!("no stat weights for job {job}"))?;
            anyhow::ensure!(weights.iter().sum::<u32>() > 0, "empty stat weights");
        }
        let mut total = 0;
        for area in &self.areas {
            anyhow::ensure!(matches!(area.zone, 1 | 2 | 21), "area {} zone", area.name);
            anyhow::ensure!(area.nation <= 2, "area {} nation", area.name);
            anyhow::ensure!(area.radius > 0.0, "area {} radius", area.name);
            anyhow::ensure!(
                area.level[0] >= 1 && area.level[0] <= area.level[1] && area.level[1] <= 75,
                "area {} level band",
                area.name
            );
            anyhow::ensure!(
                !area.protos.is_empty(),
                "area {} has no monsters",
                area.name
            );
            let [karus, elmorad] = area.hunters;
            anyhow::ensure!(
                area.nation != 1 || elmorad == 0,
                "area {} is Karus only",
                area.name
            );
            anyhow::ensure!(
                area.nation != 2 || karus == 0,
                "area {} is El Morad only",
                area.name
            );
            total += karus + elmorad;
            for nation in [1u8, 2] {
                if area.hunters[usize::from(nation) - 1] > 0 {
                    anyhow::ensure!(
                        self.route(area.zone, nation).is_some(),
                        "area {} has no route for nation {nation}",
                        area.name
                    );
                }
            }
        }
        anyhow::ensure!(total <= HUNTER_MAX, "more than {HUNTER_MAX} hunters");
        for look in &self.looks {
            anyhow::ensure!(
                matches!(look.nation, 1 | 2) && (1..=4).contains(&look.job) && look.weight > 0,
                "bad look"
            );
            for level in [1, 10, 60] {
                anyhow::ensure!(
                    creation
                        .base_stats(look.race, class_for(look.nation, look.job, level))
                        .is_some(),
                    "race {} cannot be job {}",
                    look.race,
                    look.job
                );
            }
        }
        for route in &self.routes {
            anyhow::ensure!(route.spread_m >= 0.0, "route spread");
        }
        for gear in &self.gear {
            anyhow::ensure!(
                (1..=4).contains(&gear.job) && gear.level[0] <= gear.level[1],
                "bad gear row"
            );
            for (slot, &item) in &gear.items {
                let slot: usize = slot.parse()?;
                anyhow::ensure!(slot < 14, "gear slot {slot}");
                anyhow::ensure!(
                    catalog.equip_slot(item, slot),
                    "item {item} does not fit slot {slot}"
                );
            }
        }
        for rule in &self.skills {
            anyhow::ensure!((1..=4).contains(&rule.job), "skill job");
            for nation in [1u8, 2] {
                for level in [1, 10, 60] {
                    let id = u32::from(class_for(nation, rule.job, level)) * 1000 + rule.n;
                    let spell = spells
                        .spells
                        .get(&id)
                        .ok_or_else(|| anyhow::anyhow!("unknown skill {id}"))?;
                    anyhow::ensure!(
                        spell.moral == 7
                            && (1..=3).contains(&spell.types[0])
                            && spell.use_item == 0
                            && spell.required_quest == 0
                            && spell.required_points <= rule.level.max(1),
                        "skill {id} is not a plain attack"
                    );
                }
            }
        }
        for job in 1..=4 {
            for level in 1..=75 {
                anyhow::ensure!(
                    self.gear
                        .iter()
                        .any(|g| g.job == job && g.level[0] <= level && level <= g.level[1]),
                    "no gear for job {job} level {level}"
                );
            }
        }
        Ok(())
    }

    fn route(&self, zone: u8, nation: u8) -> Option<&Route> {
        self.routes
            .iter()
            .find(|r| r.zone == zone && r.nation == nation)
    }

    /// Head count per zone and nation (Karus, El Morad).
    #[cfg(test)]
    pub(crate) fn head_counts(&self) -> BTreeMap<u8, [usize; 2]> {
        let mut counts: BTreeMap<u8, [usize; 2]> = BTreeMap::new();
        for area in &self.areas {
            let entry = counts.entry(area.zone).or_default();
            entry[0] += area.hunters[0];
            entry[1] += area.hunters[1];
        }
        counts
    }
}

// ---- Hunters -------------------------------------------------------------

enum State {
    /// Standing (town, between fights, after a search found nothing).
    Idle {
        until: u64,
    },
    /// Walking the path (decimetre points), first point next.
    Walk,
    Fight {
        mob: u16,
    },
    Rest,
    Dead {
        until: u64,
    },
}

struct Brain {
    id: u16,
    area: usize,
    job: u8,
    nation: u8,
    level: u8,
    stats: Stats,
    hp: u16,
    max_hp: u16,
    regen: f32,
    zone: u8,
    /// Position in decimetres.
    x: f32,
    z: f32,
    state: State,
    path: Vec<(f32, f32)>,
    /// A move packet is due (the hunter walked this tick).
    moving: bool,
    next_move_packet: u64,
    next_swing: u64,
    next_skill: u64,
    skills: Vec<(u32, bool)>,
    /// HP changed since the last target bar push.
    dirty: bool,
    /// Came back from death since the last tick: show it again at the new place.
    respawned: bool,
    /// Simulated in full on the last step (its zone had a real player).
    was_active: bool,
    rng: Rng,
}

/// A packet to show to players who see `actor`.
struct Out {
    actor: u16,
    target: Option<u16>,
    packet: Vec<u8>,
}

pub(crate) struct Squad {
    brains: Vec<Brain>,
    last: u64,
}

impl Squad {
    pub(crate) fn len(&self) -> usize {
        self.brains.len()
    }
    /// Ends every wait so the squad acts on the next step.
    #[cfg(test)]
    pub(crate) fn wake(&mut self) {
        for brain in &mut self.brains {
            if let State::Idle { until } = &mut brain.state {
                *until = 0;
            }
        }
    }
    /// Puts a hunter somewhere else (tests).
    #[cfg(test)]
    pub(crate) fn teleport(&mut self, index: usize, x: f32, z: f32) {
        let b = &mut self.brains[index];
        b.x = x;
        b.z = z;
    }
    #[cfg(test)]
    pub(crate) fn dead(&self, index: usize) -> bool {
        matches!(self.brains[index].state, State::Dead { .. })
    }
    #[cfg(test)]
    pub(crate) fn position(&self, index: usize) -> (u8, f32, f32) {
        let b = &self.brains[index];
        (b.zone, b.x, b.z)
    }
    #[cfg(test)]
    pub(crate) fn fighting_on(&self, mob: u16) -> usize {
        self.brains
            .iter()
            .filter(|b| matches!(b.state, State::Fight { mob: m } if m == mob))
            .count()
    }
    #[cfg(test)]
    pub(crate) fn fighting(&self) -> usize {
        self.brains
            .iter()
            .filter(|b| matches!(b.state, State::Fight { .. }))
            .count()
    }
}

fn move_packet(id: u16, x: f32, z: f32, speed: i16, flag: u8) -> Vec<u8> {
    let mut p = vec![6];
    p.extend(id.to_le_bytes());
    p.extend((x.max(0.0) as u16).to_le_bytes());
    p.extend((z.max(0.0) as u16).to_le_bytes());
    p.extend(0i16.to_le_bytes());
    p.extend(speed.to_le_bytes());
    p.push(flag);
    p
}

fn attack_packet(result: u8, attacker: u16, target: u16) -> Vec<u8> {
    let mut p = vec![0x08, 1, result];
    p.extend(attacker.to_le_bytes());
    p.extend(target.to_le_bytes());
    p
}

fn allocate(base: [u8; 5], weights: [u32; 5], points: u32) -> [u8; 5] {
    let sum: u32 = weights.iter().sum();
    let mut stats = base;
    for (stat, weight) in stats.iter_mut().zip(weights) {
        *stat = u8::try_from((u32::from(*stat) + points * weight / sum).min(255)).unwrap_or(255);
    }
    stats
}

fn seed_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

fn weighted_look<'a>(looks: &[&'a Look], rng: &mut Rng) -> Option<&'a Look> {
    let total: u64 = looks.iter().map(|l| l.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.range(0, total - 1);
    looks.iter().find_map(|&l| {
        let hit = roll < l.weight;
        roll = roll.saturating_sub(l.weight);
        hit.then_some(l)
    })
}

/// Builds one hunter: the mirror session and its behaviour state.
#[allow(clippy::too_many_arguments)]
fn build(
    config: &Config,
    catalog: &Catalog,
    creation: &CreationRules,
    area_index: usize,
    nation: u8,
    id: u16,
    name: String,
    now: u64,
    rng: &mut Rng,
) -> anyhow::Result<(Session, Brain)> {
    let s = &config.settings;
    let area = &config.areas[area_index];
    let looks: Vec<&Look> = config.looks.iter().filter(|l| l.nation == nation).collect();
    let look =
        weighted_look(&looks, rng).ok_or_else(|| anyhow::anyhow!("no look for nation {nation}"))?;
    let level = rng.range(u64::from(area.level[0]), u64::from(area.level[1])) as u8;
    let class = class_for(nation, look.job, level);
    let base = creation
        .base_stats(look.race, class)
        .ok_or_else(|| anyhow::anyhow!("no creation stats for race {} class {class}", look.race))?;
    let points = 10 + 3 * (u32::from(level) - 1) + 2 * u32::from(level.saturating_sub(59));
    let weights = s.stat_weights[&look.job.to_string()];
    let character = Character {
        slot: 0,
        name,
        race: look.race,
        class,
        face: rng.range(0, 2) as u8,
        hair: rng.range(0, 2) as u8,
        stats: allocate(base, weights, points),
    };
    let mut session = Session::with_id(character, id);
    session.entered = true;
    session.progress.level = level;
    if let Some(gear) = config
        .gear
        .iter()
        .find(|g| g.job == look.job && g.level[0] <= level && level <= g.level[1])
    {
        for (slot, &item) in &gear.items {
            // An item the stats or class cannot wear is left off, never worn illegally.
            if let Err(error) = catalog.eligible(item, &session.character, level) {
                tracing::debug!(item, slot, level, %error, "hunter gear left off");
                continue;
            }
            let (row, ext) = catalog
                .item(item)
                .ok_or_else(|| anyhow::anyhow!("unknown gear item {item}"))?;
            session.equipment[slot.parse::<usize>()?] = Item {
                id: item,
                durability: u16::try_from(
                    combat::integer(row, 19) + ext.map_or(0, |e| combat::integer(e, 12)),
                )
                .unwrap_or(100),
                count: 1,
                flag: 0,
            };
        }
    }
    let stats = catalog.calculate(&session.character, &session.progress, &session.equipment)?;
    session.skills.set_limits(stats.hp.max(50), stats.mp);
    session.skills.hp = session.skills.max_hp;
    let route = config
        .route(area.zone, nation)
        .ok_or_else(|| anyhow::anyhow!("no route for zone {} nation {nation}", area.zone))?;
    let (x, z) = spawn_point(route, rng);
    session.position = Position {
        zone: area.zone,
        x: x as u16,
        z: z as u16,
        y: 0,
    };
    let skills = config
        .skills
        .iter()
        .filter(|r| r.job == look.job && u16::from(level) >= r.level)
        .map(|r| (u32::from(class) * 1000 + r.n, r.ranged))
        .collect();
    let brain = Brain {
        id,
        area: area_index,
        job: look.job,
        nation,
        level,
        stats,
        hp: session.skills.max_hp,
        max_hp: session.skills.max_hp,
        regen: 0.0,
        zone: area.zone,
        x,
        z,
        state: State::Idle {
            // Spread the first departures so the squad does not leave as one block.
            until: now + rng.range(1_000, 120_000),
        },
        path: Vec::new(),
        moving: false,
        next_move_packet: 0,
        next_swing: 0,
        next_skill: 0,
        skills,
        dirty: false,
        respawned: false,
        was_active: false,
        rng: Rng::new(rng.next()),
    };
    Ok((session, brain))
}

/// A point near the town start of a route, in decimetres.
fn spawn_point(route: &Route, rng: &mut Rng) -> (f32, f32) {
    let spread = metres(route.spread_m) as u64;
    let offset = |rng: &mut Rng| rng.range(0, spread * 2) as f32 - spread as f32;
    (
        metres(route.start[0]) + offset(rng),
        metres(route.start[1]) + offset(rng),
    )
}

/// Creates the hunters and their mirrors. Existing characters' names are
/// avoided and reserved.
pub(crate) fn spawn(
    hub: &mut Hub,
    db: &Connection,
    config: &Config,
    catalog: &Catalog,
    creation: &CreationRules,
    now: u64,
    seed: u64,
) -> anyhow::Result<Squad> {
    anyhow::ensure!(hub.hunters.is_empty(), "hunters already spawned");
    let mut taken: HashSet<String> = db
        .prepare("SELECT name FROM lobby_characters")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut rng = Rng::new(seed);
    let mut brains = Vec::new();
    for (index, area) in config.areas.iter().enumerate() {
        for nation in [1u8, 2] {
            for _ in 0..area.hunters[usize::from(nation) - 1] {
                let id = HUNTER_FIRST + brains.len() as u16;
                let mut own = Rng::new(rng.next());
                let name = nickname(&mut own, &config.names, &taken)
                    .ok_or_else(|| anyhow::anyhow!("no free hunter name"))?;
                taken.insert(name.to_ascii_lowercase());
                reserve(&name);
                let (session, brain) = build(
                    config, catalog, creation, index, nation, id, name, now, &mut own,
                )?;
                hub.hunters.insert(id, Hunter { session });
                brains.push(brain);
            }
        }
    }
    hub.refresh_views();
    Ok(Squad { brains, last: now })
}

impl Brain {
    fn pos(&self) -> Position {
        Position {
            zone: self.zone,
            x: self.x.clamp(0.0, 65_000.0) as u16,
            z: self.z.clamp(0.0, 65_000.0) as u16,
            y: 0,
        }
    }

    fn hurt(&mut self, amount: u32) {
        self.hp = u16::try_from(u32::from(self.hp).saturating_sub(amount)).unwrap_or(0);
        self.dirty = true;
    }

    /// Hook for the next tier: moving to another hunting area as the level grows.
    #[allow(dead_code)]
    fn next_area(&mut self) {}

    fn random_point(&mut self, config: &Config) -> (f32, f32) {
        let area = &config.areas[self.area];
        let r = metres(area.radius) * 0.6;
        let angle = self.rng.range(0, 6283) as f32 / 1000.0;
        let dist = (self.rng.range(0, 1000) as f32 / 1000.0).sqrt() * r;
        (
            metres(area.x) + angle.cos() * dist,
            metres(area.z) + angle.sin() * dist,
        )
    }

    /// Route from town to the area: the route's waypoints, then a point inside.
    fn route_path(&mut self, config: &Config) {
        let area = &config.areas[self.area];
        self.path = config
            .route(area.zone, self.nation)
            .map(|r| r.via.iter().map(|p| (metres(p[0]), metres(p[1]))).collect())
            .unwrap_or_default();
        let end = self.random_point(config);
        self.path.push(end);
        self.path.reverse();
        self.state = State::Walk;
    }

    fn pause(&mut self, config: &Config, now: u64) {
        let [lo, hi] = config.settings.pause_ms;
        self.state = State::Idle {
            until: now + self.rng.range(lo, hi),
        };
    }

    /// Moves `distance` decimetres along the path. Returns whether it arrived.
    fn walk(&mut self, mut distance: f32) -> bool {
        while let Some(&(tx, tz)) = self.path.last() {
            let (dx, dz) = (tx - self.x, tz - self.z);
            let remaining = dx.hypot(dz);
            if remaining <= distance {
                self.x = tx;
                self.z = tz;
                distance -= remaining;
                self.path.pop();
            } else {
                self.x += dx / remaining * distance;
                self.z += dz / remaining * distance;
                self.moving = true;
                return false;
            }
        }
        true
    }

    /// Movement packet for the point 1.5 s ahead on the current leg.
    fn ahead(&self, speed: u16) -> (f32, f32) {
        let reach = f32::from(speed) * 1.5;
        match self.path.last() {
            Some(&(tx, tz)) => {
                let (dx, dz) = (tx - self.x, tz - self.z);
                let remaining = dx.hypot(dz);
                if remaining <= reach || remaining == 0.0 {
                    (tx, tz)
                } else {
                    (
                        self.x + dx / remaining * reach,
                        self.z + dz / remaining * reach,
                    )
                }
            }
            None => (self.x, self.z),
        }
    }

    fn die(&mut self, config: &Config, now: u64, out: &mut Vec<Out>, forgotten: &mut Vec<u16>) {
        let [lo, hi] = config.settings.corpse_seconds;
        self.hp = 0;
        self.dirty = true;
        self.moving = false;
        self.state = State::Dead {
            until: now + self.rng.range(lo, hi) * 1000,
        };
        out.push(Out {
            actor: self.id,
            target: None,
            packet: crate::social::death_packet(self.id).to_vec(),
        });
        forgotten.push(self.id);
    }

    /// Back at the town start with full health, walking to the area.
    fn respawn(&mut self, config: &Config, now: u64) -> bool {
        let area = &config.areas[self.area];
        let Some(route) = config.route(area.zone, self.nation) else {
            return false;
        };
        let spread = metres(config.settings.respawn_spread_m) as u64;
        let offset = |rng: &mut Rng| rng.range(0, spread * 2) as f32 - spread as f32;
        self.zone = area.zone;
        self.x = metres(route.start[0]) + offset(&mut self.rng);
        self.z = metres(route.start[1]) + offset(&mut self.rng);
        self.hp = self.max_hp;
        self.dirty = true;
        self.respawned = true;
        self.next_swing = now;
        self.pause(config, now);
        true
    }

    fn eligible(&self, config: &Config, mob: &MobView, claims: &HashMap<u16, u8>) -> bool {
        let s = &config.settings;
        let area = &config.areas[self.area];
        mob.zone == self.zone
            && mob.hp > 0
            && mob.respawn_seconds <= s.max_respawn_seconds
            && !mob.player_engaged
            && area.protos.contains(&mob.prototype)
            && mob.level.saturating_add(s.level_below) >= self.level
            && mob.level <= self.level.saturating_add(s.level_above)
            && claims.get(&mob.id).copied().unwrap_or(0) <= s.max_bots_per_mob
            && f32::from(mob.x).hypot(f32::from(mob.z)).is_finite()
            && (f32::from(mob.x) - metres(area.x)).hypot(f32::from(mob.z) - metres(area.z))
                <= metres(area.radius)
    }

    /// Without a real player in the zone: timers and position only.
    fn drift(&mut self, config: &Config, now: u64) {
        match self.state {
            State::Dead { until } if now >= until => {
                self.respawn(config, now);
            }
            State::Dead { .. } => {}
            State::Idle { until } if now >= until => {
                self.hp = self.max_hp;
                let area = &config.areas[self.area];
                if (self.x - metres(area.x)).hypot(self.z - metres(area.z)) > metres(area.radius) {
                    self.route_path(config);
                } else {
                    self.pause(config, now);
                }
            }
            State::Walk => {
                // Walk speed in decimetres per second is the native speed unit.
                let step =
                    f32::from(config.settings.walk_speed) * config.settings.tick_ms as f32 / 1000.0;
                if self.walk(step) {
                    self.hp = self.max_hp;
                    self.pause(config, now);
                }
            }
            State::Fight { .. } | State::Rest => {
                self.hp = self.max_hp;
                self.pause(config, now);
            }
            State::Idle { .. } => {}
        }
        self.moving = false;
    }

    /// One tick of a hunter in a zone with a real player.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        out: &mut Vec<Out>,
        strikes: &mut Vec<BotStrike>,
        forgotten: &mut Vec<u16>,
    ) {
        let s = &config.settings;
        let tick = s.tick_ms as f32 / 1000.0;
        let was_moving = self.moving;
        self.moving = false;
        if let State::Dead { until } = self.state {
            if now >= until {
                self.respawn(config, now);
            }
            return;
        }
        if self.hp == 0 {
            self.die(config, now, out, forgotten);
            return;
        }
        let step = f32::from(s.walk_speed) * tick;
        match self.state {
            State::Idle { until } => {
                self.regen_for(s, tick, 0.2);
                if now >= until {
                    self.choose(config, view, claims, now);
                }
            }
            State::Rest => {
                self.regen_for(s, tick, 1.0);
                if u32::from(self.hp) * 100 >= u32::from(self.max_hp) * s.rest_until_percent {
                    self.pause(config, now);
                }
            }
            State::Walk => {
                self.regen_for(s, tick, 0.2);
                if self.walk(step) {
                    self.pause(config, now);
                }
            }
            State::Fight { mob } => {
                // A mob a real player started on is left to the player.
                let Some(target) = view
                    .iter()
                    .find(|m| m.id == mob && m.hp > 0 && !m.player_engaged)
                else {
                    release(claims, mob);
                    self.pause(config, now);
                    return self.finish_move(was_moving, out);
                };
                let (tx, tz) = (f32::from(target.x), f32::from(target.z));
                let reach = if self.job == 3 {
                    s.ranged_reach_m
                } else {
                    s.melee_reach_m
                };
                let distance = (tx - self.x).hypot(tz - self.z);
                if distance > metres(reach) * 0.8 {
                    self.path = vec![(tx, tz)];
                    let to_go = (distance - metres(reach) * 0.6).min(step);
                    self.walk(to_go);
                } else if now >= self.next_swing {
                    self.path.clear();
                    self.swing(config, target, now, out, strikes);
                }
            }
            State::Dead { .. } => {}
        }
        if self.moving {
            if now >= self.next_move_packet || !was_moving {
                let (ax, az) = self.ahead(s.walk_speed);
                out.push(Out {
                    actor: self.id,
                    target: None,
                    packet: move_packet(self.id, ax, az, s.walk_speed as i16, 1),
                });
                self.next_move_packet = now + 1500;
            }
        } else {
            self.finish_move(was_moving, out);
        }
    }

    fn finish_move(&mut self, was_moving: bool, out: &mut Vec<Out>) {
        if was_moving {
            out.push(Out {
                actor: self.id,
                target: None,
                packet: move_packet(self.id, self.x, self.z, 0, 0),
            });
            self.next_move_packet = 0;
        }
    }

    fn regen_for(&mut self, s: &Settings, tick: f32, scale: f32) {
        if self.hp >= self.max_hp {
            return;
        }
        self.regen +=
            f32::from(self.max_hp) * s.rest_regen_percent_per_second / 100.0 * tick * scale;
        if self.regen >= 1.0 {
            let whole = self.regen.floor();
            self.regen -= whole;
            self.hp = (self.hp + whole as u16).min(self.max_hp);
            self.dirty = true;
        }
    }

    /// Picks the next thing to do after a pause: rest, fight, walk to the area or wander.
    fn choose(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
    ) {
        let s = &config.settings;
        let area = &config.areas[self.area];
        if u32::from(self.hp) * 100 < u32::from(self.max_hp) * s.rest_below_percent {
            self.state = State::Rest;
            return;
        }
        let far = (self.x - metres(area.x)).hypot(self.z - metres(area.z)) > metres(area.radius);
        if far {
            self.route_path(config);
            return;
        }
        let best = view
            .iter()
            .filter(|m| self.eligible(config, m, claims))
            .min_by(|a, b| {
                let da = (f32::from(a.x) - self.x).hypot(f32::from(a.z) - self.z);
                let db = (f32::from(b.x) - self.x).hypot(f32::from(b.z) - self.z);
                da.total_cmp(&db)
            });
        if let Some(mob) = best {
            *claims.entry(mob.id).or_default() += 1;
            self.state = State::Fight { mob: mob.id };
            self.next_swing = now + 300;
        } else {
            let end = self.random_point(config);
            self.path = vec![end];
            self.state = State::Walk;
        }
    }

    /// One swing at the monster (or a miss).
    fn swing(
        &mut self,
        config: &Config,
        target: &MobView,
        now: u64,
        out: &mut Vec<Out>,
        strikes: &mut Vec<BotStrike>,
    ) {
        let s = &config.settings;
        let [lo, hi] = s.swing_ms;
        self.next_swing = now + self.rng.range(lo, hi);
        if self.rng.range(1, 100) <= u64::from(s.miss_percent) {
            out.push(Out {
                actor: self.id,
                target: Some(target.id),
                packet: attack_packet(0, self.id, target.id),
            });
            return;
        }
        let hits = self
            .rng
            .range(u64::from(s.hits_to_kill[0]), u64::from(s.hits_to_kill[1]))
            as u32;
        let jitter = u64::from(s.damage_jitter_percent);
        let percent = 100 - jitter + self.rng.range(0, jitter * 2);
        let mut amount = u64::from((target.max_hp / hits.max(1)).max(1)) * percent / 100;
        let mut reach = if self.job == 3 {
            s.ranged_reach_m
        } else {
            s.melee_reach_m
        };
        let skill = if now >= self.next_skill
            && !self.skills.is_empty()
            && self.rng.range(1, 100) <= u64::from(s.skill_chance_percent)
        {
            let count = self.skills.len() as u64;
            Some(self.skills[self.rng.range(0, count - 1) as usize])
        } else {
            None
        };
        if let Some((id, ranged)) = skill {
            let [m0, m1] = s.skill_multiplier;
            let factor = m0 + (m1 - m0) * self.rng.range(0, 1000) as f32 / 1000.0;
            amount = (amount as f32 * factor) as u64;
            self.next_skill = now + s.skill_cooldown_ms;
            if ranged {
                reach = reach.max(s.ranged_reach_m);
            }
            out.push(Out {
                actor: self.id,
                target: Some(target.id),
                packet: skills::effect(id, self.id),
            });
        }
        strikes.push(BotStrike {
            bot: self.id,
            target: target.id,
            amount: amount.clamp(1, u64::from(u32::MAX)) as u32,
            reach,
            from: self.pos(),
        });
    }
}

fn release(claims: &mut HashMap<u16, u8>, mob: u16) {
    if let Some(count) = claims.get_mut(&mob) {
        *count = count.saturating_sub(1);
    }
}

// ---- The task ------------------------------------------------------------

/// What one step did (for logs and tests).
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Stepped {
    pub active: usize,
    pub strikes: usize,
    pub deaths: usize,
}

/// One tick. Lock order: `social` (read zones), then `World` calls with no
/// other lock held, then `social` again to apply and broadcast.
pub(crate) fn step(
    world: &World,
    social: &Mutex<Hub>,
    config: &Config,
    squad: &mut Squad,
    now: u64,
) -> Stepped {
    let mut stepped = Stepped::default();
    let zones: Vec<u8> = {
        let hub = social.lock().unwrap();
        let mut zones: Vec<u8> = hub
            .players
            .values()
            .filter(|p| p.s.entered && !p.s.zone_loading)
            .map(|p| p.s.position.zone)
            .collect();
        zones.sort_unstable();
        zones.dedup();
        zones
    };
    squad.last = now;
    let mut active = Vec::new();
    let mut idle = Vec::new();
    let mut left = Vec::new();
    for (index, brain) in squad.brains.iter_mut().enumerate() {
        if zones.contains(&brain.zone) {
            // The hub mirror follows drifting hunters, so a zone that gains a
            // player already shows them in place: no re-announce needed.
            brain.was_active = true;
            active.push(index);
        } else {
            if brain.was_active {
                brain.was_active = false;
                left.push(brain.id);
            }
            brain.drift(config, now);
            brain.dirty = false;
            idle.push(index);
        }
    }
    if !left.is_empty() {
        // Monster strikes queued for hunters that left the active set must not
        // land later as a burst.
        world.forget_bots(&left);
    }
    if !idle.is_empty() {
        // Keep the mirror in step with the brain so players entering the zone
        // see each hunter where it really is.
        let mut hub = social.lock().unwrap();
        for &index in &idle {
            let brain = &squad.brains[index];
            let position = brain.pos();
            let Some(hunter) = hub.hunters.get_mut(&brain.id) else {
                continue;
            };
            hunter.session.skills.hp = brain.hp;
            if hunter.session.position != position {
                hub.place_hunter(brain.id, position, false);
            }
        }
    }
    stepped.active = active.len();
    if active.is_empty() {
        return stepped;
    }
    let view = world.hunt_view(&zones);
    let observed: Vec<(u16, BotView)> = active
        .iter()
        .map(|&i| &squad.brains[i])
        .filter(|b| b.hp > 0)
        .map(|b| {
            (
                b.id,
                BotView {
                    nation: b.nation,
                    position: b.pos(),
                    hp: b.hp,
                    stats: b.stats,
                },
            )
        })
        .collect();
    let struck = world.observe_bots(&observed, now);
    let mut out = Vec::new();
    let mut forgotten = Vec::new();
    let percent = u64::from(config.settings.damage_taken_percent);
    for (id, hits) in struck {
        let Some(brain) = squad.brains.get_mut(usize::from(id - HUNTER_FIRST)) else {
            continue;
        };
        if brain.hp == 0 {
            continue;
        }
        // Spells already show through their own effect packet.
        for hit in hits.iter().filter(|hit| hit.spell.is_none()) {
            out.push(Out {
                actor: id,
                target: Some(hit.npc),
                packet: attack_packet(u8::from(hit.amount > 0), hit.npc, id),
            });
        }
        let total: u64 = hits.iter().map(|h| u64::from(h.amount)).sum();
        if total > 0 {
            brain.hurt((total * percent / 100).max(1) as u32);
        }
    }
    let mut claims: HashMap<u16, u8> = HashMap::new();
    for brain in &squad.brains {
        if let State::Fight { mob } = brain.state {
            *claims.entry(mob).or_default() += 1;
        }
    }
    let mut strikes = Vec::new();
    for &index in &active {
        let brain = &mut squad.brains[index];
        let zone_view: Vec<&MobView> = view.iter().filter(|m| m.zone == brain.zone).collect();
        brain.act(
            config,
            &zone_view,
            &mut claims,
            now,
            &mut out,
            &mut strikes,
            &mut forgotten,
        );
    }
    stepped.strikes = strikes.len();
    if !strikes.is_empty() {
        for outcome in world.bot_strikes(&strikes, now) {
            let Some(brain) = squad
                .brains
                .get_mut(usize::from(outcome.bot - HUNTER_FIRST))
            else {
                continue;
            };
            if outcome.refused {
                if let State::Fight { mob } = brain.state {
                    release(&mut claims, mob);
                }
                brain.pause(config, now);
                continue;
            }
            let result = if outcome.dead {
                2
            } else {
                u8::from(outcome.damage > 0)
            };
            out.push(Out {
                actor: outcome.bot,
                target: Some(outcome.target),
                packet: attack_packet(result, outcome.bot, outcome.target),
            });
            if !outcome.health.is_empty() {
                out.push(Out {
                    actor: outcome.bot,
                    target: Some(outcome.target),
                    packet: outcome.health,
                });
            }
            if outcome.dead {
                brain.pause(config, now);
            }
        }
    }
    for &index in &active {
        let brain = &mut squad.brains[index];
        if brain.hp == 0 && !matches!(brain.state, State::Dead { .. }) {
            brain.die(config, now, &mut out, &mut forgotten);
        }
    }
    stepped.deaths = forgotten.len();
    if !forgotten.is_empty() {
        world.forget_bots(&forgotten);
    }
    let mut hub = social.lock().unwrap();
    for &index in &active {
        let brain = &mut squad.brains[index];
        let position = brain.pos();
        let respawned = std::mem::take(&mut brain.respawned);
        let Some(hunter) = hub.hunters.get_mut(&brain.id) else {
            continue;
        };
        hunter.session.skills.hp = brain.hp;
        hub.place_hunter(brain.id, position, respawned);
        if brain.dirty {
            brain.dirty = false;
            hub.notify_target_hp(
                brain.id,
                u16::MAX,
                u32::from(brain.max_hp),
                u32::from(brain.hp),
            );
        }
    }
    for packet in out {
        hub.broadcast_visual(packet.actor, packet.target, None, &packet.packet);
    }
    stepped
}

/// Spawns the hunters after startup and steps them until the server stops.
/// Failure only logs: the server runs without hunters.
pub(crate) async fn run(lobby: Arc<Lobby>) {
    let (Some(config), Some(catalog), Some(world)) = (
        lobby.hunt_bots.as_ref(),
        lobby.combat.as_ref(),
        lobby.monsters.as_ref(),
    ) else {
        return;
    };
    let mut squad = {
        let db = lobby.db.lock().unwrap();
        let mut hub = lobby.social.lock().unwrap();
        match spawn(
            &mut hub,
            &db,
            config,
            catalog,
            &lobby.rules,
            skills::now_ms(),
            seed_now(),
        ) {
            Ok(squad) => squad,
            Err(error) => {
                tracing::error!(%error, "hunting bots could not start");
                return;
            }
        }
    };
    tracing::info!(count = squad.len(), "hunting bots standing");
    let mut interval = tokio::time::interval(Duration::from_millis(config.settings.tick_ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        step(world, &lobby.social, config, &mut squad, skills::now_ms());
    }
}
