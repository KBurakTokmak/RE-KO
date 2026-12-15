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
//! Hunters wear real upgrade variants (`+1`..`+8` ids) and walk on the zone's
//! walkability grid (`terrain.rs`); skills are shown to observers as the native
//! `0x31` stages of the skill's type, and a monster's health bar reaches only
//! the players who target it, with no damage delta. Monsters a player hits stay
//! open to hunters (owner decision); rewards still credit the player only.
//!
//! The data (areas, routes, looks, gear tiers, skills, settings and names)
//! lives in `world_reference_rules` rows of table `HUNT_BOT`, shipped by
//! migrations 051 and 052 from `data/hunt-bots.json`. Level, party, area
//! change and persistence are not implemented yet: hunters keep the level they
//! spawned with (hooks: `Brain::next_area`).
use crate::{
    bots::{self, HUNTER_FIRST, HUNTER_MAX, NameStyles, Rng, nickname, reserve},
    characters::{Character, CreationRules},
    combat::{self, Catalog, Stats},
    lobby::Lobby,
    monsters::{BotStrike, BotView, MobView, World},
    movement::Position,
    skills,
    social::Hub,
    terrain::Terrain,
    world_entry::Session,
};
use rusqlite::Connection;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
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
    /// Distance to a monster's model edge a melee hunter stands at.
    melee_reach_m: f32,
    /// Longest reach a hunter's hit is accepted at (a safety bound).
    ranged_reach_m: f32,
    /// Distance range a mage casts from.
    #[serde(default = "default_caster_reach")]
    caster_reach_m: [f32; 2],
    /// Distance range an archer shoots from.
    #[serde(default = "default_archer_reach")]
    archer_reach_m: [f32; 2],
    /// Length range of a wander leg in metres.
    #[serde(default = "default_wander")]
    wander_m: [f32; 2],
    /// A chasing hunter plans a new approach only after the monster moved this far.
    #[serde(default = "default_hysteresis")]
    chase_hysteresis_m: f32,
    /// Skill share of the swings per job (1 warrior, 2 rogue, 3 mage, 4 priest);
    /// jobs without an entry use `skill_chance_percent`.
    #[serde(default)]
    skill_chance_job: HashMap<String, u32>,
    /// Skills a hunter carries (the highest of its level).
    #[serde(default = "default_skills_per_hunter")]
    skills_per_hunter: [u32; 2],
    /// Share of the pauses after a kill that last the full `pause_ms` range
    /// (the others are short).
    #[serde(default = "default_long_pause")]
    long_pause_percent: u32,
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

fn default_caster_reach() -> [f32; 2] {
    [15.0, 20.0]
}
fn default_archer_reach() -> [f32; 2] {
    [12.0, 18.0]
}
fn default_wander() -> [f32; 2] {
    [5.0, 18.0]
}
fn default_hysteresis() -> f32 {
    2.5
}
fn default_skills_per_hunter() -> [u32; 2] {
    [3, 4]
}
fn default_long_pause() -> u32 {
    30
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
    /// Trusted waypoints `[x, z]` or `[x, z, y]` (metres) walked literally, in
    /// order, without path search (a gate and a bridge the grid cannot see).
    via: Vec<Vec<f32>>,
}

/// Path-search nodes all hunters together may expand in one tick; a search
/// that finds the budget empty waits for a later tick.
const SEARCH_BUDGET: usize = 20_000;

/// How long a monster no search could reach is left alone (ms).
const AVOID_MS: u64 = 20_000;

/// Result of a budgeted path search.
enum Found {
    Path(Vec<(f32, f32)>),
    Missing,
    Later,
}

/// A waypoint in metres with an optional fixed height.
type Leg = (f32, f32, Option<f32>);

impl Route {
    fn legs(&self) -> Vec<Leg> {
        self.via
            .iter()
            .map(|p| (p[0], p[1], p.get(2).copied()))
            .collect()
    }
}

#[derive(Deserialize)]
struct Look {
    nation: u8,
    race: u8,
    job: u8,
    weight: u64,
}

/// One gear tier of a job. A row with a `spec` replaces the weapon slots of
/// the job's plain row (archers carry a bow instead of a dagger).
#[derive(Deserialize)]
struct Gear {
    job: u8,
    #[serde(default)]
    spec: String,
    level: [u8; 2],
    items: BTreeMap<String, u32>,
}

/// One attack skill of a job and specialisation (`spec` empty for the whole job).
#[derive(Deserialize)]
struct SkillRule {
    job: u8,
    #[serde(default)]
    spec: String,
    /// Last three digits of the skill id; the class number comes first.
    n: u32,
    /// Lowest hunter level that uses it (at least the skill's required points).
    level: u16,
    /// Obsolete (the skill's own type decides); old rows still carry it.
    #[serde(default)]
    #[allow(dead_code)]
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
    /// What the skill table says about every skill a rule can resolve to.
    info: HashMap<u32, SkillInfo>,
    /// Walkability of the hunting zones (empty without client files).
    pub(crate) terrain: Terrain,
    /// Town to area paths, computed once per area and nation.
    routes_cache: Mutex<RouteCache>,
    /// Path-search nodes left in this tick (reset by `step`).
    search_budget: AtomicUsize,
    /// Tests: every 4,000-node search fails as if the target were too far.
    #[cfg(test)]
    pub(crate) too_far: std::sync::atomic::AtomicBool,
}

/// Facts of one attack skill from the skill table.
#[derive(Clone, Copy, Debug)]
struct SkillInfo {
    /// 1 melee, 2 arrow, 3 spell.
    kind: u8,
    cast_ms: u64,
    cooldown_ms: u64,
    /// A projectile (arrow, or a spell with a flying effect): its cast is
    /// followed by a flight stage and the hit needs a clean-up.
    flies: bool,
    /// Arrows shot at once (the effect stage repeats for each).
    arrows: u8,
}

/// What a hunter does in a fight.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Melee,
    Archer,
    Caster,
}

fn role_of(job: u8, spec: &str) -> Role {
    match (job, spec) {
        (2, "archer") => Role::Archer,
        (3, _) => Role::Caster,
        _ => Role::Melee,
    }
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
        let mut config = Self {
            settings: settings.ok_or_else(|| anyhow::anyhow!("missing settings row"))?,
            areas,
            routes,
            looks,
            gear,
            skills: skill_rules,
            names: names.ok_or_else(|| anyhow::anyhow!("missing names row"))?,
            info: HashMap::new(),
            terrain: Terrain::empty(),
            routes_cache: Mutex::new(HashMap::new()),
            search_budget: AtomicUsize::new(SEARCH_BUDGET),
            #[cfg(test)]
            too_far: std::sync::atomic::AtomicBool::new(false),
        };
        config.info = config.check(catalog, creation, spells)?;
        let zones: Vec<u8> = {
            let mut zones: Vec<u8> = config.areas.iter().map(|a| a.zone).collect();
            zones.sort_unstable();
            zones.dedup();
            zones
        };
        config.terrain = Terrain::load(&reko_common::game_dir(), &zones);
        Ok(Some(config))
    }

    fn check(
        &self,
        catalog: &Catalog,
        creation: &CreationRules,
        spells: &skills::Catalog,
    ) -> anyhow::Result<HashMap<u32, SkillInfo>> {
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
        for [low, high] in [s.caster_reach_m, s.archer_reach_m, s.wander_m] {
            anyhow::ensure!(low > 0.0 && low <= high, "reach range");
        }
        anyhow::ensure!(
            s.chase_hysteresis_m > 0.0
                && s.skills_per_hunter[0] <= s.skills_per_hunter[1]
                && s.long_pause_percent <= 100
                && s.skill_chance_job.values().all(|&v| v <= 100),
            "hunter settings out of range"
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
            anyhow::ensure!(
                route.via.iter().all(|p| (2..=3).contains(&p.len())),
                "route waypoints are [x, z] or [x, z, y]"
            );
        }
        for gear in &self.gear {
            anyhow::ensure!(
                (1..=4).contains(&gear.job)
                    && gear.level[0] <= gear.level[1]
                    && (gear.spec.is_empty() || gear.job == 2),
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
        let mut info = HashMap::new();
        for rule in &self.skills {
            anyhow::ensure!((1..=4).contains(&rule.job), "skill job");
            anyhow::ensure!(rule.level <= 75, "skill level");
            let from = u8::try_from(rule.level.max(1))?;
            for nation in [1u8, 2] {
                for level in from..=75 {
                    let class = class_for(nation, rule.job, level);
                    let id = u32::from(class) * 1000 + rule.n;
                    let spell = spells
                        .spells
                        .get(&id)
                        .ok_or_else(|| anyhow::anyhow!("unknown skill {id}"))?;
                    // Hostile to a single monster, of the class, a plain attack
                    // (arrows are the only item a hunter pretends to use).
                    anyhow::ensure!(
                        spell.moral == 7
                            && id / 1000 == u32::from(class)
                            && (1..=3).contains(&spell.types[0])
                            && (spell.use_item == 0 || spell.types[0] == 2)
                            && spell.required_quest == 0
                            && spell.required_points <= rule.level.max(1),
                        "skill {id} is not a plain attack of its class"
                    );
                    info.insert(
                        id,
                        SkillInfo {
                            kind: spell.types[0],
                            cast_ms: spell.cast_ms,
                            cooldown_ms: spell.cooldown_ms,
                            flies: spell.types[0] == 2
                                || (spell.types[0] == 3 && spell.flying_effect != 0),
                            arrows: if spell.types[0] == 2 {
                                spells.effects.get(&(2, id)).map_or(1, |row| {
                                    crate::combat::integer(row, 5).clamp(1, 5) as u8
                                })
                            } else {
                                1
                            },
                        },
                    );
                }
            }
        }
        for job in 1..=4 {
            for level in 1..=75 {
                anyhow::ensure!(
                    self.gear.iter().any(|g| g.job == job
                        && g.spec.is_empty()
                        && g.level[0] <= level
                        && level <= g.level[1]),
                    "no gear for job {job} level {level}"
                );
            }
        }
        Ok(info)
    }

    fn route(&self, zone: u8, nation: u8) -> Option<&Route> {
        self.routes
            .iter()
            .find(|r| r.zone == zone && r.nation == nation)
    }

    /// Whether hunters of `nation` can walk from the town start to the area
    /// over the terrain; the path length in waypoints (tests).
    #[cfg(test)]
    pub(crate) fn reachable(&self, area_index: usize, nation: u8) -> Result<usize, String> {
        let area = &self.areas[area_index];
        let route = self
            .route(area.zone, nation)
            .ok_or_else(|| "no route".to_string())?;
        let reference = self.reference_of(route);
        let anchor = self.anchor(area, reference);
        if !self.terrain.connected(area.zone, reference, anchor) {
            return Err(format!("{anchor:?} is cut off from {reference:?}"));
        }
        let path = self.route_to_area(area_index, nation);
        if path.is_empty() {
            return Err("no path".into());
        }
        Ok(path.len())
    }

    /// The route start, moved to the nearest big walkable region.
    fn start_of(&self, route: &Route) -> (f32, f32) {
        let start = (route.start[0], route.start[1]);
        self.terrain
            .nearest(route.zone, start.0, start.1, 30.0, 2000)
            .unwrap_or(start)
    }

    /// Whether a carried skill flies and its cast time in ms (tests).
    #[cfg(test)]
    pub(crate) fn skill_info(&self, id: u32) -> Option<(bool, u64)> {
        self.info.get(&id).map(|i| (i.flies, i.cast_ms))
    }

    /// A path search that counts against the tick's budget. A zone without
    /// terrain data is answered with the straight leg.
    fn find_path(&self, zone: u8, a: (f32, f32), b: (f32, f32), max_nodes: usize) -> Found {
        let left = self.search_budget.load(Ordering::Relaxed);
        if left == 0 {
            return Found::Later;
        }
        // The first search of a tick may use its whole allowance.
        let limit = if left >= SEARCH_BUDGET {
            max_nodes
        } else {
            max_nodes.min(left)
        };
        #[cfg(test)]
        if max_nodes == 4_000 && self.too_far.load(Ordering::Relaxed) {
            self.search_budget
                .store(left.saturating_sub(limit), Ordering::Relaxed);
            return Found::Missing;
        }
        let mut spent = 0;
        let result = self.terrain.path_counted(zone, a, b, limit, &mut spent);
        self.search_budget
            .store(left.saturating_sub(spent), Ordering::Relaxed);
        match result {
            Some(path) => Found::Path(path),
            // The budget ran out in the middle of the search: try again later.
            None if limit < max_nodes && spent >= limit => Found::Later,
            None => Found::Missing,
        }
    }

    /// Number of trusted waypoints of a route (tests).
    #[cfg(test)]
    pub(crate) fn trusted_legs(&self, zone: u8, nation: u8) -> usize {
        self.route(zone, nation).map_or(0, |r| r.via.len())
    }

    /// Search nodes left in the current tick (tests).
    #[cfg(test)]
    pub(crate) fn budget_left(&self) -> usize {
        self.search_budget.load(Ordering::Relaxed)
    }

    /// Where the searched part of a route begins (tests).
    #[cfg(test)]
    pub(crate) fn search_origin(&self, zone: u8, nation: u8) -> Option<(f32, f32)> {
        self.route(zone, nation).map(|r| self.reference_of(r))
    }

    /// The point the trusted legs end at (or the start without legs): the
    /// region the hunting areas must be connected to.
    fn reference_of(&self, route: &Route) -> (f32, f32) {
        route
            .via
            .last()
            .map_or_else(|| self.start_of(route), |p| (p[0], p[1]))
    }

    /// Where a hunter of the area stands to hunt: the walkable point nearest
    /// to the area's centre that is part of the same region as the route start.
    pub(crate) fn anchor(&self, area: &Area, start: (f32, f32)) -> (f32, f32) {
        let centre = (area.x, area.z);
        let Some(point) = self
            .terrain
            .nearest(area.zone, centre.0, centre.1, area.radius, 2000)
        else {
            return centre;
        };
        if self.terrain.connected(area.zone, start, point) {
            point
        } else {
            centre
        }
    }

    /// Waypoints from the town start of the nation to the area's anchor,
    /// cached per area and nation: the trusted legs literally, then a path
    /// search. Empty when the terrain is loaded and no way leads there.
    pub(crate) fn route_to_area(&self, area_index: usize, nation: u8) -> Arc<Vec<Leg>> {
        if let Some(path) = self.routes_cache.lock().unwrap().get(&(area_index, nation)) {
            return path.clone();
        }
        let area = &self.areas[area_index];
        let mut path: Vec<Leg> = Vec::new();
        if let Some(route) = self.route(area.zone, nation) {
            let reference = self.reference_of(route);
            let goal = self.anchor(area, reference);
            path.extend(route.legs());
            match self.terrain.path(area.zone, reference, goal, 900_000) {
                Some(leg) => path.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
                None if self.terrain.has_zone(area.zone) => {
                    tracing::warn!(area = %area.name, nation, "hunters cannot reach the area over the terrain");
                    path.clear();
                }
                None => path.push((goal.0, goal.1, None)),
            }
        }
        let path = Arc::new(path);
        self.routes_cache
            .lock()
            .unwrap()
            .insert((area_index, nation), path.clone());
        path
    }

    /// Computes every route path now (startup warm-up off the tick).
    pub(crate) fn warm_routes(&self) {
        for index in 0..self.areas.len() {
            for nation in [1u8, 2] {
                if self.areas[index].hunters[usize::from(nation) - 1] > 0 {
                    self.route_to_area(index, nation);
                }
            }
        }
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

/// A skill a hunter carries and when it can be used again.
#[derive(Clone, Copy)]
struct Skill {
    id: u32,
    info: SkillInfo,
    ready_at: u64,
}

/// A spell or arrow shot in progress: the hunter stands and faces the monster.
struct Cast {
    skill: usize,
    mob: u16,
    /// Time of the `31 02` flight stage (arrows, projectile spells).
    fly_at: Option<u64>,
    flown: bool,
    /// Time the strike lands (`31 03`).
    impact_at: u64,
    amount: u32,
    reach: f32,
    serial: u16,
}

struct Brain {
    id: u16,
    area: usize,
    job: u8,
    role: Role,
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
    /// Height in decimetres (native y).
    y: i16,
    /// Facing in radians x 100 as last shown to players.
    heading: i16,
    state: State,
    path: Vec<(f32, f32, Option<f32>)>,
    /// Where the current leg began (decimetres, with height).
    seg_from: (f32, f32, f32),
    /// Walked this tick.
    moving: bool,
    /// A move packet is due now (started, turned a corner or re-planned).
    packet_due: bool,
    next_move_packet: u64,
    next_swing: u64,
    /// Earliest time of the next skill (a short global gap).
    next_skill: u64,
    skills: Vec<Skill>,
    cast: Option<Cast>,
    /// Arrow flight index shown with `31 01` and `31 02`.
    serial: u16,
    /// Preferred approach angle around the monster (radians).
    angle: f32,
    /// Distance (metres) a ranged hunter shoots or casts from this fight.
    stand: f32,
    /// Where the monster was when the approach was planned (decimetres).
    chase_at: Option<(f32, f32)>,
    /// HP changed since the last target bar push.
    dirty: bool,
    /// Came back from death since the last tick: show it again at the new place.
    respawned: bool,
    /// Simulated in full on the last step (its zone had a real player).
    was_active: bool,
    /// A monster no way leads to, skipped until the time (ms).
    avoid: Option<(u16, u64)>,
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
    /// Ticks stepped: rotates which hunter searches first.
    turn: usize,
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
    /// Sets a walk from the hunter's place along `legs` (decimetres) and
    /// returns the point its next move packet announces (tests).
    #[cfg(test)]
    pub(crate) fn forecast(&mut self, index: usize, legs: &[(f32, f32)], speed: u16) -> (f32, f32) {
        let b = &mut self.brains[index];
        b.path = legs.iter().rev().map(|&(x, z)| (x, z, None)).collect();
        let (x, z, _) = b.ahead(speed);
        (x, z)
    }
}

fn move_packet(id: u16, x: f32, z: f32, y: i16, speed: i16, flag: u8) -> Vec<u8> {
    let mut p = vec![6];
    p.extend(id.to_le_bytes());
    p.extend((x.max(0.0) as u16).to_le_bytes());
    p.extend((z.max(0.0) as u16).to_le_bytes());
    p.extend(y.to_le_bytes());
    p.extend(speed.to_le_bytes());
    p.push(flag);
    p
}

/// Native rotate relay `[0x09, id, yaw]`, yaw in radians x 100.
fn rotate_packet(id: u16, yaw: i16) -> Vec<u8> {
    let mut p = vec![9];
    p.extend(id.to_le_bytes());
    p.extend(yaw.to_le_bytes());
    p
}

fn attack_packet(result: u8, attacker: u16, target: u16) -> Vec<u8> {
    let mut p = vec![0x08, 1, result];
    p.extend(attacker.to_le_bytes());
    p.extend(target.to_le_bytes());
    p
}

/// One `0x31` stage towards a monster as a real client sends it: 1 cast, 2
/// flight, 3 effect (a melee skill is the effect alone). Arrows (`skill_type`
/// 2) carry the arrow index in their first two stages and nothing in the
/// effect; the other effects carry the native `1` marker.
fn skill_packet(
    stage: u8,
    skill: u32,
    caster: u16,
    target: u16,
    skill_type: u8,
    serial: u16,
) -> Vec<u8> {
    let mut p = vec![0x31, stage];
    p.extend(skill.to_le_bytes());
    p.extend(caster.to_le_bytes());
    p.extend(target.to_le_bytes());
    p.extend(0i16.to_le_bytes());
    let marker = i16::from(stage == 3 && skill_type != 2);
    p.extend(marker.to_le_bytes());
    let mut tail = [0u8; 8];
    if skill_type == 2 && stage != 3 {
        tail[2..4].copy_from_slice(&serial.to_le_bytes());
    }
    p.extend(tail);
    p
}

/// The `31 04` end of a projectile: observers play the hit from it. `code` is
/// the native marker (-101 after launch, -100 when the cast failed first).
fn skill_end_packet(skill: u32, caster: u16, target: u16, code: i16, serial: u16) -> Vec<u8> {
    let mut p = vec![0x31, 4];
    p.extend(skill.to_le_bytes());
    p.extend(caster.to_le_bytes());
    p.extend(target.to_le_bytes());
    for value in [0i16, 0, 0, code, serial as i16, 0] {
        p.extend(value.to_le_bytes());
    }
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

fn is_bow(catalog: &Catalog, id: u32) -> bool {
    catalog
        .item(id)
        .is_some_and(|(row, _)| matches!(combat::integer(row, 10), 70 | 71))
}

impl Config {
    /// Gear tier of a job (and specialisation) at a level.
    fn gear_row(&self, job: u8, spec: &str, level: u8) -> Option<&Gear> {
        self.gear
            .iter()
            .find(|g| g.job == job && g.spec == spec && g.level[0] <= level && level <= g.level[1])
    }

    /// Items by slot a job may fall back to when its tier cannot be worn. A
    /// specialised weapon never falls back to the plain one.
    fn spare_gear(&self, job: u8, spec: &str) -> HashMap<usize, Vec<u32>> {
        let special = !spec.is_empty() && self.gear.iter().any(|g| g.job == job && g.spec == spec);
        let mut spare: HashMap<usize, Vec<u32>> = HashMap::new();
        for gear in self.gear.iter().filter(|g| {
            g.job == job
                && if g.spec.is_empty() {
                    true
                } else {
                    g.spec == spec
                }
        }) {
            for (slot, &item) in &gear.items {
                let Ok(slot) = slot.parse::<usize>() else {
                    continue;
                };
                if special && gear.spec.is_empty() && matches!(slot, 6 | 8) {
                    continue;
                }
                let list = spare.entry(slot).or_default();
                if !list.contains(&item) {
                    list.push(item);
                }
            }
        }
        spare
    }

    /// Ground height in decimetres (0 without terrain data).
    fn height_dm(&self, zone: u8, x: f32, z: f32) -> i16 {
        self.terrain
            .height(zone, x / 10.0, z / 10.0)
            .map_or(0, |h| (h * 10.0).round().clamp(-32000.0, 32000.0) as i16)
    }
}

/// Dresses a hunter: its tier with a plus level fitting its level; a
/// specialisation row swaps the weapon slots (an archer carries a bow).
fn dress(
    config: &Config,
    catalog: &Catalog,
    session: &mut Session,
    job: u8,
    spec: &str,
    level: u8,
    rng: &mut Rng,
) -> anyhow::Result<()> {
    let plain = config
        .gear_row(job, "", level)
        .ok_or_else(|| anyhow::anyhow!("no gear for job {job} level {level}"))?;
    let mut wanted: BTreeMap<usize, u32> = plain
        .items
        .iter()
        .map(|(slot, &item)| Ok((slot.parse::<usize>()?, item)))
        .collect::<anyhow::Result<_>>()?;
    let mut weapon = 6;
    if !spec.is_empty()
        && let Some(special) = config.gear_row(job, spec, level)
    {
        wanted.remove(&6);
        wanted.remove(&8);
        for (slot, &item) in &special.items {
            wanted.insert(slot.parse()?, item);
        }
        weapon = if wanted.contains_key(&8) { 8 } else { 6 };
    }
    let spare = config.spare_gear(job, spec);
    let plus = bots::plus_for_level(level, rng);
    let required = [4, 10, 1, 12, 13, weapon];
    let items = bots::dress(
        catalog,
        &session.character,
        level,
        &wanted,
        &spare,
        &required,
        plus,
        rng,
    )?;
    session.equipment = Default::default();
    for (slot, item) in items {
        session.equipment[slot] = item;
    }
    Ok(())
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
    taken: &mut Vec<(f32, f32)>,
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
    // Specialisation: a rogue shoots when a bow fits its level and stats.
    let specs: &[&str] = match look.job {
        1 => &[""],
        2 => &["archer", "assassin"],
        3 => &["fire", "ice", "lightning"],
        _ => &["smite", "wrath"],
    };
    let mut spec = (*rng.pick(specs).unwrap_or(&"")).to_owned();
    let mut dressed = false;
    if spec == "archer" {
        dressed = dress(config, catalog, &mut session, 2, "archer", level, rng).is_ok()
            && (is_bow(catalog, session.equipment[8].id)
                || is_bow(catalog, session.equipment[6].id));
        if !dressed {
            spec = "assassin".into();
        }
    }
    if !dressed {
        dress(config, catalog, &mut session, look.job, "", level, rng)?;
    }
    let stats = catalog.calculate(&session.character, &session.progress, &session.equipment)?;
    session.skills.set_limits(stats.hp.max(50), stats.mp);
    session.skills.hp = session.skills.max_hp;
    let route = config
        .route(area.zone, nation)
        .ok_or_else(|| anyhow::anyhow!("no route for zone {} nation {nation}", area.zone))?;
    let (mx, mz) = free_spot(config, route, taken, rng);
    let (x, z) = (metres(mx), metres(mz));
    let y = config.height_dm(area.zone, x, z);
    session.position = Position {
        zone: area.zone,
        x: x as u16,
        z: z as u16,
        y,
    };
    let role = role_of(look.job, &spec);
    let mut carried: Vec<&SkillRule> = config
        .skills
        .iter()
        .filter(|r| {
            r.job == look.job
                && (r.spec.is_empty() || r.spec == spec)
                && u16::from(level) >= r.level
        })
        .collect();
    carried.sort_by_key(|r| std::cmp::Reverse(r.level));
    let [lo, hi] = s.skills_per_hunter;
    carried.truncate(rng.range(u64::from(lo), u64::from(hi)) as usize);
    let skills = carried
        .iter()
        .filter_map(|r| {
            let id = u32::from(class) * 1000 + r.n;
            config.info.get(&id).map(|&info| Skill {
                id,
                info,
                ready_at: 0,
            })
        })
        .collect();
    let brain = Brain {
        id,
        area: area_index,
        job: look.job,
        role,
        nation,
        level,
        stats,
        hp: session.skills.max_hp,
        max_hp: session.skills.max_hp,
        regen: 0.0,
        zone: area.zone,
        x,
        z,
        y,
        heading: 0,
        state: State::Idle {
            // Spread the first departures so the squad does not leave as one block.
            until: now + rng.range(1_000, 120_000),
        },
        path: Vec::new(),
        seg_from: (x, z, f32::from(y)),
        moving: false,
        packet_due: false,
        next_move_packet: 0,
        next_swing: 0,
        next_skill: 0,
        skills,
        cast: None,
        serial: rng.range(1, 30_000) as u16,
        angle: 0.0,
        stand: 0.0,
        chase_at: None,
        dirty: false,
        respawned: false,
        was_active: false,
        avoid: None,
        rng: Rng::new(rng.next()),
    };
    Ok((session, brain))
}

/// A walkable point near the town start of a route (metres), at least 2 m from
/// every earlier one in `taken` when the town leaves room.
fn free_spot(
    config: &Config,
    route: &Route,
    taken: &mut Vec<(f32, f32)>,
    rng: &mut Rng,
) -> (f32, f32) {
    let start = config.start_of(route);
    let spread = route.spread_m.max(0.0);
    let mut pick = start;
    for attempt in 0..60 {
        let offset = |rng: &mut Rng| (rng.range(0, 2000) as f32 / 1000.0 - 1.0) * spread;
        let point = (start.0 + offset(rng), start.1 + offset(rng));
        let spaced = attempt >= 40
            || taken
                .iter()
                .all(|p| (p.0 - point.0).hypot(p.1 - point.1) >= 2.0);
        if spaced
            && config.terrain.walkable(route.zone, point.0, point.1)
            && config.terrain.connected(route.zone, start, point)
        {
            pick = point;
            break;
        }
    }
    taken.push(pick);
    pick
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
    let mut spots: HashMap<(u8, u8), Vec<(f32, f32)>> = HashMap::new();
    for (index, area) in config.areas.iter().enumerate() {
        for nation in [1u8, 2] {
            for _ in 0..area.hunters[usize::from(nation) - 1] {
                let id = HUNTER_FIRST + brains.len() as u16;
                let mut own = Rng::new(rng.next());
                let name = nickname(&mut own, &config.names, &taken)
                    .ok_or_else(|| anyhow::anyhow!("no free hunter name"))?;
                taken.insert(name.to_ascii_lowercase());
                reserve(&name);
                let used = spots.entry((area.zone, nation)).or_default();
                let (session, brain) = build(
                    config, catalog, creation, index, nation, id, name, now, used, &mut own,
                )?;
                hub.hunters.insert(id, Hunter { session });
                brains.push(brain);
            }
        }
    }
    hub.refresh_views();
    Ok(Squad {
        brains,
        last: now,
        turn: 0,
    })
}

/// Angle between two headings (radians x 100) in radians.
fn degrees_apart(a: i16, b: i16) -> f32 {
    let mut d = (f32::from(a) - f32::from(b)) / 100.0;
    while d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    }
    while d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d.abs()
}

/// Cached town-to-area paths by (area index, nation).
type RouteCache = HashMap<(usize, u8), Arc<Vec<Leg>>>;

/// Output of one hunter's tick.
struct Acts<'a> {
    out: &'a mut Vec<Out>,
    strikes: &'a mut Vec<BotStrike>,
    /// Hunters whose strike this tick belongs to a skill.
    skill_hits: &'a mut HashSet<u16>,
}

impl Brain {
    fn pos(&self) -> Position {
        Position {
            zone: self.zone,
            x: self.x.clamp(0.0, 65_000.0) as u16,
            z: self.z.clamp(0.0, 65_000.0) as u16,
            y: self.y,
        }
    }

    /// Position in metres.
    fn at(&self) -> (f32, f32) {
        (self.x / 10.0, self.z / 10.0)
    }

    fn put(&mut self, config: &Config, x: f32, z: f32) {
        self.put_on(config, x, z, None);
    }

    /// Moves to a point; on a leg ending at a fixed height `(x, z, y)` the
    /// height is interpolated from the leg's start, else it follows the terrain.
    fn put_on(&mut self, config: &Config, x: f32, z: f32, leg: Option<(f32, f32, f32)>) {
        self.x = x;
        self.z = z;
        self.y = match leg {
            Some(end) => self.leg_height(x, z, end),
            None => config.height_dm(self.zone, x, z),
        };
    }

    /// Height (decimetres) at a point of a leg that ends at `(ex, ez, ey)`.
    fn leg_height(&self, x: f32, z: f32, (ex, ez, ey): (f32, f32, f32)) -> i16 {
        let (sx, sz, sy) = self.seg_from;
        let total = (ex - sx).hypot(ez - sz);
        let frac = if total > 0.0 {
            ((x - sx).hypot(z - sz) / total).clamp(0.0, 1.0)
        } else {
            1.0
        };
        (sy + (ey - sy) * frac).round() as i16
    }

    fn hurt(&mut self, amount: u32) {
        self.hp = u16::try_from(u32::from(self.hp).saturating_sub(amount)).unwrap_or(0);
        self.dirty = true;
    }

    /// Hook for the next tier: moving to another hunting area as the level grows.
    #[allow(dead_code)]
    fn next_area(&mut self) {}

    /// A walkable point inside the area, connected to its anchor (metres).
    fn area_point(&mut self, config: &Config, anchor: (f32, f32)) -> (f32, f32) {
        let area = &config.areas[self.area];
        for _ in 0..12 {
            let angle = self.rng.range(0, 6283) as f32 / 1000.0;
            let dist = (self.rng.range(0, 1000) as f32 / 1000.0).sqrt() * area.radius * 0.6;
            let point = (area.x + angle.cos() * dist, area.z + angle.sin() * dist);
            if config.terrain.walkable(self.zone, point.0, point.1)
                && config.terrain.connected(self.zone, anchor, point)
            {
                return point;
            }
        }
        anchor
    }

    /// Decimetre waypoints from metre waypoints, reversed into a stack.
    fn set_legs(&mut self, waypoints: &[Leg]) {
        self.seg_from = (self.x, self.z, f32::from(self.y));
        self.path = waypoints
            .iter()
            .rev()
            .map(|&(x, z, y)| (metres(x), metres(z), y.map(metres)))
            .collect();
    }

    fn set_path(&mut self, waypoints: &[(f32, f32)]) {
        let legs: Vec<Leg> = waypoints.iter().map(|&(x, z)| (x, z, None)).collect();
        self.set_legs(&legs);
    }

    /// Route from town to the area: the cached town-to-anchor path, then a
    /// point inside.
    fn route_path(&mut self, config: &Config, now: u64) {
        let area = &config.areas[self.area];
        let here = self.at();
        let cached = config.route_to_area(self.area, self.nation);
        let route = config.route(area.zone, self.nation);
        if cached.is_empty() && config.terrain.has_zone(area.zone) {
            // No way over the terrain: stay where we are (logged once when
            // the route was computed).
            self.pause(config, now, false);
            return;
        }
        let mut waypoints: Vec<Leg> = Vec::new();
        let near_start = route
            .map(|r| config.start_of(r))
            .filter(|s| (s.0 - here.0).hypot(s.1 - here.1) <= 40.0);
        let anchor = cached.last().map_or((area.x, area.z), |&(x, z, _)| (x, z));
        let later = |brain: &mut Self| brain.pause_for(now, config.settings.tick_ms);
        if let Some(start) = near_start {
            match config.find_path(self.zone, here, start, 4_000) {
                Found::Path(leg) => waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
                Found::Missing if config.terrain.has_zone(self.zone) => {
                    self.pause(config, now, false);
                    return;
                }
                Found::Missing => {}
                Found::Later => return later(self),
            }
            waypoints.extend(cached.iter().copied());
        } else {
            match config.find_path(self.zone, here, anchor, 80_000) {
                Found::Path(leg) => waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
                Found::Missing if config.terrain.has_zone(self.zone) => {
                    self.pause(config, now, false);
                    return;
                }
                Found::Missing => waypoints.push((anchor.0, anchor.1, None)),
                Found::Later => return later(self),
            }
        }
        let end = self.area_point(config, anchor);
        match config.find_path(self.zone, anchor, end, 20_000) {
            Found::Path(leg) => waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
            Found::Later => return later(self),
            Found::Missing => {}
        }
        self.set_legs(&waypoints);
        self.state = State::Walk;
        self.packet_due = true;
    }

    /// A short leg inside the area from where the hunter stands.
    fn wander(&mut self, config: &Config, now: u64) {
        let s = &config.settings;
        let area = &config.areas[self.area];
        let here = self.at();
        let mut missing = 0;
        for _ in 0..8 {
            let angle = self.rng.range(0, 6283) as f32 / 1000.0;
            let [lo, hi] = s.wander_m;
            let length = lo + (hi - lo) * self.rng.range(0, 1000) as f32 / 1000.0;
            let mut point = (here.0 + angle.cos() * length, here.1 + angle.sin() * length);
            if (point.0 - area.x).hypot(point.1 - area.z) > area.radius * 0.8 {
                // Turn back towards the middle instead of leaving the area.
                let back = (area.x - here.0, area.z - here.1);
                let norm = back.0.hypot(back.1).max(1.0);
                point = (
                    here.0 + back.0 / norm * length,
                    here.1 + back.1 / norm * length,
                );
            }
            if !config.terrain.walkable(self.zone, point.0, point.1) {
                continue;
            }
            match config.find_path(self.zone, here, point, 3_000) {
                Found::Path(leg) => {
                    self.set_path(&leg);
                    self.state = State::Walk;
                    self.packet_due = true;
                    return;
                }
                Found::Later => {
                    self.pause_for(now, config.settings.tick_ms);
                    return;
                }
                Found::Missing => {
                    missing += 1;
                    if missing >= 2 {
                        break;
                    }
                }
            }
        }
        self.pause(config, now, false);
    }

    /// Waits exactly `ms` (a search that must come back next tick).
    fn pause_for(&mut self, now: u64, ms: u64) {
        self.state = State::Idle { until: now + ms };
        self.chase_at = None;
        self.path.clear();
    }

    /// Waits a natural while: after a kill mostly a short one.
    fn pause(&mut self, config: &Config, now: u64, after_kill: bool) {
        let s = &config.settings;
        let [lo, hi] = s.pause_ms;
        let wait = if after_kill && self.rng.range(1, 100) > u64::from(s.long_pause_percent) {
            self.rng.range(lo, (lo + 700).min(hi))
        } else {
            self.rng.range(lo, hi)
        };
        self.state = State::Idle { until: now + wait };
        self.chase_at = None;
        self.path.clear();
    }

    /// Moves `distance` decimetres along the path. Returns whether it arrived.
    fn walk(&mut self, config: &Config, mut distance: f32) -> bool {
        while let Some(&(tx, tz, ty)) = self.path.last() {
            let (dx, dz) = (tx - self.x, tz - self.z);
            let remaining = dx.hypot(dz);
            let leg = ty.map(|y| (tx, tz, y));
            if remaining > 0.5 {
                // The client turns along the way by itself.
                self.heading = (dx.atan2(dz) * 100.0).round().clamp(-628.0, 628.0) as i16;
            }
            if remaining <= distance {
                self.put_on(config, tx, tz, leg);
                if let Some(y) = ty {
                    self.y = y.round() as i16;
                }
                self.seg_from = (tx, tz, f32::from(self.y));
                distance -= remaining;
                self.path.pop();
                self.moving = true;
                if !self.path.is_empty() {
                    // A corner: the client needs the next leg now.
                    self.packet_due = true;
                }
            } else {
                self.put_on(
                    config,
                    self.x + dx / remaining * distance,
                    self.z + dz / remaining * distance,
                    leg,
                );
                self.moving = true;
                return false;
            }
        }
        true
    }

    /// Movement packet target and its height: the point 1.5 s ahead on the
    /// current leg, never past the end of the leg.
    fn ahead(&self, speed: u16) -> (f32, f32, i16) {
        let reach = f32::from(speed) * 1.5;
        match self.path.last() {
            Some(&(tx, tz, ty)) => {
                let (dx, dz) = (tx - self.x, tz - self.z);
                let remaining = dx.hypot(dz);
                let (x, z) = if remaining <= reach || remaining == 0.0 {
                    (tx, tz)
                } else {
                    (
                        self.x + dx / remaining * reach,
                        self.z + dz / remaining * reach,
                    )
                };
                let y = ty.map_or(self.y, |ey| self.leg_height(x, z, (tx, tz, ey)));
                (x, z, y)
            }
            None => (self.x, self.z, self.y),
        }
    }

    /// Turns to face a point, showing the rotation when it changed noticeably.
    fn face(&mut self, tx: f32, tz: f32, out: &mut Vec<Out>) {
        let yaw = (tx - self.x).atan2(tz - self.z);
        let value = (yaw * 100.0).round().clamp(-628.0, 628.0) as i16;
        if degrees_apart(value, self.heading) > 0.2 {
            self.heading = value;
            out.push(Out {
                actor: self.id,
                target: None,
                packet: rotate_packet(self.id, value),
            });
        }
    }

    fn die(&mut self, config: &Config, now: u64, out: &mut Vec<Out>, forgotten: &mut Vec<u16>) {
        let [lo, hi] = config.settings.corpse_seconds;
        self.hp = 0;
        self.dirty = true;
        self.moving = false;
        self.cast = None;
        self.chase_at = None;
        self.path.clear();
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
        let start = config.start_of(route);
        let spread = config.settings.respawn_spread_m;
        let mut point = start;
        for _ in 0..30 {
            let offset = |rng: &mut Rng| (rng.range(0, 2000) as f32 / 1000.0 - 1.0) * spread;
            let candidate = (
                start.0 + offset(&mut self.rng),
                start.1 + offset(&mut self.rng),
            );
            if config.terrain.walkable(area.zone, candidate.0, candidate.1)
                && config.terrain.connected(area.zone, start, candidate)
            {
                point = candidate;
                break;
            }
        }
        self.zone = area.zone;
        self.put(config, metres(point.0), metres(point.1));
        self.hp = self.max_hp;
        self.dirty = true;
        self.respawned = true;
        self.next_swing = now;
        self.cast = None;
        self.pause(config, now, false);
        true
    }

    fn eligible(&self, config: &Config, mob: &MobView, claims: &HashMap<u16, u8>) -> bool {
        let s = &config.settings;
        let area = &config.areas[self.area];
        mob.zone == self.zone
            && mob.hp > 0
            && mob.respawn_seconds <= s.max_respawn_seconds
            && area.protos.contains(&mob.prototype)
            && mob.level.saturating_add(s.level_below) >= self.level
            && mob.level <= self.level.saturating_add(s.level_above)
            && claims.get(&mob.id).copied().unwrap_or(0) <= s.max_bots_per_mob
            && (f32::from(mob.x) - metres(area.x)).hypot(f32::from(mob.z) - metres(area.z))
                <= metres(area.radius)
            && config
                .terrain
                .walkable(self.zone, f32::from(mob.x) / 10.0, f32::from(mob.z) / 10.0)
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
                    self.route_path(config, now);
                } else {
                    self.pause(config, now, false);
                }
            }
            State::Walk => {
                // Walk speed in decimetres per second is the native speed unit.
                let step =
                    f32::from(config.settings.walk_speed) * config.settings.tick_ms as f32 / 1000.0;
                if self.walk(config, step) {
                    self.hp = self.max_hp;
                    self.pause(config, now, false);
                }
            }
            State::Fight { .. } | State::Rest => {
                self.hp = self.max_hp;
                self.cast = None;
                self.pause(config, now, false);
            }
            State::Idle { .. } => {}
        }
        self.moving = false;
        self.packet_due = false;
    }

    /// One tick of a hunter in a zone with a real player.
    fn act(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        acts: &mut Acts,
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
            self.die(config, now, acts.out, forgotten);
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
                    self.pause(config, now, false);
                }
            }
            State::Walk => {
                self.regen_for(s, tick, 0.2);
                if self.walk(config, step) {
                    self.pause(config, now, false);
                }
            }
            State::Fight { mob } => self.fight(config, view, claims, mob, now, step, acts),
            State::Dead { .. } => {}
        }
        self.flush_motion(s, was_moving, now, acts.out);
    }

    /// Move packets: the first of a walk with flag 3, the rest every 1.5 s or at
    /// a corner with flag 1, and a stop at the real position.
    fn flush_motion(&mut self, s: &Settings, was_moving: bool, now: u64, out: &mut Vec<Out>) {
        if self.moving {
            if !was_moving || self.packet_due || now >= self.next_move_packet {
                let (ax, az, ay) = self.ahead(s.walk_speed);
                let flag = if was_moving { 1 } else { 3 };
                out.push(Out {
                    actor: self.id,
                    target: None,
                    packet: move_packet(self.id, ax, az, ay, s.walk_speed as i16, flag),
                });
                self.next_move_packet = now + 1500;
            }
        } else if was_moving {
            out.push(Out {
                actor: self.id,
                target: None,
                packet: move_packet(self.id, self.x, self.z, self.y, 0, 0),
            });
            self.next_move_packet = 0;
        }
        self.packet_due = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn fight(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        mob: u16,
        now: u64,
        step: f32,
        acts: &mut Acts,
    ) {
        let s = &config.settings;
        let Some(target) = view.iter().find(|m| m.id == mob && m.hp > 0) else {
            // The monster is gone (dead, despawned): a spell or arrow in the
            // air is cancelled.
            if let Some(cast) = self.cast.take() {
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(mob),
                    packet: skill_end_packet(
                        self.skills[cast.skill].id,
                        self.id,
                        mob,
                        if cast.flown { -101 } else { -100 },
                        cast.serial,
                    ),
                });
            }
            release(claims, mob);
            self.pause(config, now, true);
            return;
        };
        let (tx, tz) = (f32::from(target.x), f32::from(target.z));
        let distance = (tx - self.x).hypot(tz - self.z) / 10.0;
        let want = match self.role {
            Role::Melee => s.melee_reach_m + target.radius.min(3.0),
            _ => self.stand,
        };
        if self.cast.is_none() && distance > want + 0.6 {
            if !self.approach(config, target, want, now) {
                release(claims, mob);
                self.pause(config, now, true);
                return;
            }
            self.walk(config, step);
            return;
        }
        self.path.clear();
        self.chase_at = None;
        self.face(tx, tz, acts.out);
        if self.cast.is_some() {
            self.advance_cast(target, now, acts);
        } else if now >= self.next_swing {
            self.attack(config, target, now, distance, acts);
        }
    }

    /// Plans (or keeps) the walk to a spot `want` metres from the monster;
    /// false when no way leads there.
    fn approach(&mut self, config: &Config, target: &MobView, want: f32, now: u64) -> bool {
        let s = &config.settings;
        let mob = (f32::from(target.x), f32::from(target.z));
        let moved = self
            .chase_at
            .map_or(f32::MAX, |c| (c.0 - mob.0).hypot(c.1 - mob.1) / 10.0);
        if !self.path.is_empty() && moved <= s.chase_hysteresis_m {
            return true;
        }
        let here = self.at();
        let centre = (mob.0 / 10.0, mob.1 / 10.0);
        // Spread around the monster: each hunter keeps its own side.
        for turn in [0.0f32, 0.7, -0.7, 1.4, -1.4, 2.1, -2.1, 3.1] {
            let angle = self.angle + turn;
            let goal = (centre.0 + angle.cos() * want, centre.1 + angle.sin() * want);
            if !config.terrain.walkable(self.zone, goal.0, goal.1)
                || !config.terrain.connected(self.zone, here, goal)
            {
                continue;
            }
            match config.find_path(self.zone, here, goal, 4_000) {
                Found::Path(leg) => {
                    self.set_path(&leg);
                    self.chase_at = Some(mob);
                    self.packet_due = true;
                    return true;
                }
                // Out of search budget this tick: stand and look again next tick.
                Found::Later => return true,
                // Too far (or cut off) for one search: give the monster up for
                // a while and let the claim go, instead of retrying every tick.
                Found::Missing => break,
            }
        }
        self.avoid = Some((target.id, now + AVOID_MS));
        false
    }

    fn attack(
        &mut self,
        config: &Config,
        target: &MobView,
        now: u64,
        distance: f32,
        acts: &mut Acts,
    ) {
        let s = &config.settings;
        let [lo, hi] = s.swing_ms;
        // An archer's basic shot is the Archery skill itself.
        let chance = if self.role == Role::Archer {
            100
        } else {
            s.skill_chance_job
                .get(&self.job.to_string())
                .copied()
                .unwrap_or(s.skill_chance_percent)
        };
        let pick = if now >= self.next_skill && self.rng.range(1, 100) <= u64::from(chance) {
            let ready: Vec<usize> = (0..self.skills.len())
                .filter(|&i| self.skills[i].ready_at <= now)
                .collect();
            self.rng.pick(&ready).copied()
        } else {
            None
        };
        let hits = self
            .rng
            .range(u64::from(s.hits_to_kill[0]), u64::from(s.hits_to_kill[1]))
            as u32;
        let jitter = u64::from(s.damage_jitter_percent);
        let percent = 100 - jitter + self.rng.range(0, jitter * 2);
        let base = u64::from((target.max_hp / hits.max(1)).max(1)) * percent / 100;
        let reach = distance.max(s.melee_reach_m) + target.radius.min(3.0) + 3.0;
        let Some(index) = pick else {
            if self.role == Role::Caster && !self.skills.is_empty() {
                // A mage waits for its spells instead of swinging a staff.
                self.next_swing = now + 500;
                return;
            }
            self.next_swing = now + self.rng.range(lo, hi);
            if self.rng.range(1, 100) <= u64::from(s.miss_percent) {
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(target.id),
                    packet: attack_packet(0, self.id, target.id),
                });
                return;
            }
            acts.strikes.push(BotStrike {
                bot: self.id,
                target: target.id,
                amount: base.clamp(1, u64::from(u32::MAX)) as u32,
                reach,
                from: self.pos(),
            });
            return;
        };
        let skill = self.skills[index];
        let [m0, m1] = s.skill_multiplier;
        let factor = m0 + (m1 - m0) * self.rng.range(0, 1000) as f32 / 1000.0;
        let amount = ((base as f32 * factor) as u64).clamp(1, u64::from(u32::MAX)) as u32;
        self.skills[index].ready_at = now + skill.info.cooldown_ms.max(skill.info.cast_ms);
        self.next_skill = now + s.skill_cooldown_ms;
        self.next_swing = now + self.rng.range(lo, hi);
        if skill.info.kind == 1 {
            // A melee skill is its effect alone.
            acts.out.push(Out {
                actor: self.id,
                target: Some(target.id),
                packet: skill_packet(3, skill.id, self.id, target.id, 1, 0),
            });
            acts.skill_hits.insert(self.id);
            acts.strikes.push(BotStrike {
                bot: self.id,
                target: target.id,
                amount,
                reach,
                from: self.pos(),
            });
            return;
        }
        self.serial = self.serial.wrapping_add(1).max(1);
        acts.out.push(Out {
            actor: self.id,
            target: Some(target.id),
            packet: skill_packet(
                1,
                skill.id,
                self.id,
                target.id,
                skill.info.kind,
                self.serial,
            ),
        });
        // A projectile needs a moment to arrive; a spell without a flight lands
        // when its cast ends.
        let flight = if skill.info.flies {
            (u64::from(distance as u32) * 25).clamp(150, 800)
        } else {
            0
        };
        self.cast = Some(Cast {
            skill: index,
            mob: target.id,
            fly_at: skill.info.flies.then_some(now + skill.info.cast_ms),
            flown: false,
            impact_at: now + skill.info.cast_ms + flight,
            amount,
            reach,
            serial: self.serial,
        });
    }

    /// Shows the flight and impact stages of a cast as they fall due.
    fn advance_cast(&mut self, target: &MobView, now: u64, acts: &mut Acts) {
        let Some(cast) = self.cast.as_mut() else {
            return;
        };
        let skill = self.skills[cast.skill];
        let stage = |stage: u8| Out {
            actor: self.id,
            target: Some(cast.mob),
            packet: skill_packet(
                stage,
                skill.id,
                self.id,
                cast.mob,
                skill.info.kind,
                cast.serial,
            ),
        };
        if !cast.flown
            && let Some(at) = cast.fly_at
            && now >= at
        {
            cast.flown = true;
            acts.out.push(stage(2));
        }
        if now >= cast.impact_at {
            if cast.fly_at.is_some() && !cast.flown {
                acts.out.push(stage(2));
            }
            // A volley shows one effect per arrow; the damage lands once.
            for _ in 0..skill.info.arrows.max(1) {
                acts.out.push(stage(3));
            }
            if cast.fly_at.is_some() {
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(cast.mob),
                    packet: skill_end_packet(skill.id, self.id, cast.mob, -101, cast.serial),
                });
            }
            acts.skill_hits.insert(self.id);
            acts.strikes.push(BotStrike {
                bot: self.id,
                target: target.id,
                amount: cast.amount,
                reach: cast.reach,
                from: Position {
                    zone: self.zone,
                    x: self.x.clamp(0.0, 65_000.0) as u16,
                    z: self.z.clamp(0.0, 65_000.0) as u16,
                    y: self.y,
                },
            });
            self.cast = None;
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
            self.route_path(config, now);
            return;
        }
        let here = self.at();
        let avoided = self
            .avoid
            .filter(|(_, until)| now < *until)
            .map(|(id, _)| id);
        let mut candidates: Vec<&&MobView> = view
            .iter()
            .filter(|m| Some(m.id) != avoided && self.eligible(config, m, claims))
            .collect();
        candidates.sort_by(|a, b| {
            let da = (f32::from(a.x) - self.x).hypot(f32::from(a.z) - self.z);
            let db = (f32::from(b.x) - self.x).hypot(f32::from(b.z) - self.z);
            da.total_cmp(&db)
        });
        let best = candidates.into_iter().take(6).find(|m| {
            config.terrain.connected(
                self.zone,
                here,
                (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0),
            )
        });
        if let Some(mob) = best {
            *claims.entry(mob.id).or_default() += 1;
            self.angle = self.rng.range(0, 6283) as f32 / 1000.0;
            self.stand = match self.role {
                Role::Melee => 0.0,
                Role::Archer => self.pick_range(s.archer_reach_m),
                Role::Caster => self.pick_range(s.caster_reach_m),
            };
            self.state = State::Fight { mob: mob.id };
            self.next_swing = now + 300;
            self.chase_at = None;
        } else {
            self.wander(config, now);
        }
    }

    fn pick_range(&mut self, [lo, hi]: [f32; 2]) -> f32 {
        lo + (hi - lo) * self.rng.range(0, 1000) as f32 / 1000.0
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
    config.search_budget.store(SEARCH_BUDGET, Ordering::Relaxed);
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
                brain.cast = None;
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
    let mut skill_hits = HashSet::new();
    // The first searcher changes every tick, so one hunter cannot always use
    // the whole path budget before the others.
    squad.turn = squad.turn.wrapping_add(1);
    if !active.is_empty() {
        let shift = squad.turn % active.len();
        active.rotate_left(shift);
    }
    for &index in &active {
        let brain = &mut squad.brains[index];
        let zone_view: Vec<&MobView> = view.iter().filter(|m| m.zone == brain.zone).collect();
        let mut acts = Acts {
            out: &mut out,
            strikes: &mut strikes,
            skill_hits: &mut skill_hits,
        };
        brain.act(
            config,
            &zone_view,
            &mut claims,
            now,
            &mut acts,
            &mut forgotten,
        );
    }
    stepped.strikes = strikes.len();
    let mut bars = Vec::new();
    if !strikes.is_empty() {
        for outcome in world.bot_strikes(&strikes, now) {
            let Some(brain) = squad
                .brains
                .get_mut(usize::from(outcome.bot - HUNTER_FIRST))
            else {
                continue;
            };
            brain.cast = None;
            if outcome.refused {
                if let State::Fight { mob } = brain.state {
                    release(&mut claims, mob);
                }
                brain.pause(config, now, true);
                continue;
            }
            // A skill shows through its own effect (a killing skill sends no
            // attack packet either); only a basic swing adds one.
            if !skill_hits.contains(&outcome.bot) {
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
            }
            bars.push((outcome.target, outcome.health.0, outcome.health.1));
            if outcome.dead {
                if let State::Fight { mob } = brain.state {
                    release(&mut claims, mob);
                }
                brain.pause(config, now, true);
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
    for (mob, max_hp, hp) in bars {
        hub.notify_mob_hp(mob, max_hp, hp);
    }
    stepped
}

/// Spawns the hunters after startup and steps them until the server stops.
/// Failure only logs: the server runs without hunters.
pub(crate) async fn run(lobby: Arc<Lobby>) {
    let (Some(config), Some(catalog), Some(_)) = (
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
    // Town to area paths are computed once, off the async workers, before the
    // first tick.
    let warm = lobby.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(config) = warm.hunt_bots.as_ref() {
            config.warm_routes();
        }
    })
    .await;
    let mut interval = tokio::time::interval(Duration::from_millis(config.settings.tick_ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        // A tick takes tens of milliseconds of locking and path work: keep it
        // off the async workers.
        let tick = lobby.clone();
        let stepping = tokio::task::spawn_blocking(move || {
            if let (Some(config), Some(world)) = (tick.hunt_bots.as_ref(), tick.monsters.as_ref()) {
                step(world, &tick.social, config, &mut squad, skills::now_ms());
            }
            squad
        })
        .await;
        match stepping {
            Ok(back) => squad = back,
            Err(error) => {
                tracing::error!(%error, "hunting bots stopped");
                return;
            }
        }
    }
}
