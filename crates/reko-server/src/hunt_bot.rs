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
//! Abstract mode (seeded hunters only): in a zone without a real player a
//! seeded hunter makes no `World` call and no broadcast; it only moves timers
//! and its position along and earns an estimated experience rate. Natural bots
//! have no such mode: they are always fully simulated like a player (they walk,
//! fight real monsters and are paid through the normal kill queue), whether or
//! not anybody is in their zone.
//!
//! Hunters wear real upgrade variants (`+1`..`+8` ids) and walk on the zone's
//! walkability grid (`terrain.rs`); skills are shown to observers as the native
//! `0x31` stages of the skill's type, and a monster's health bar reaches only
//! the players who target it, with no damage delta. Monsters a player hits stay
//! open to hunters (owner decision); rewards still credit the player only.
//!
//! The data (areas, routes, looks, gear tiers, skills, settings and names)
//! lives in `world_reference_rules` rows of table `HUNT_BOT`, shipped by
//! migrations 051 to 054 from `data/hunt-bots.json`. Levelling, parties, area
//! changes and persistence live in the child module `hunt_life.rs`.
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
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[path = "hunt_balance.rs"]
mod balance;
#[path = "hunt_builds.rs"]
mod builds;
#[path = "hunt_claims.rs"]
mod claims;
#[path = "hunt_clans.rs"]
mod clanning;
#[path = "hunt_economy.rs"]
mod economy;
pub(crate) use economy::PriceList;
/// Upgrade attempts of natural bots since the process started (simulations).
#[cfg(test)]
pub(crate) fn upgrade_attempts() -> u64 {
    economy::UPGRADE_ATTEMPTS.load(std::sync::atomic::Ordering::Relaxed)
}
#[path = "hunt_bifrost.rs"]
mod bifrost;
#[path = "hunt_compound.rs"]
mod compound;
#[path = "hunt_fields.rs"]
mod fields;
#[path = "hunt_gates.rs"]
mod gates;
#[path = "hunt_humans.rs"]
mod humans;
#[path = "hunt_instinct.rs"]
mod instinct;
#[path = "hunt_life.rs"]
mod life;
#[path = "hunt_load.rs"]
mod load;
#[path = "hunt_mages.rs"]
mod mages;
#[path = "hunt_natural.rs"]
mod natural;
#[path = "hunt_prizes.rs"]
mod prizes;
#[path = "hunt_quests.rs"]
mod quests;
#[path = "hunt_raids.rs"]
mod raids;
#[path = "hunt_search.rs"]
mod search;
#[path = "hunt_support.rs"]
mod support;
#[path = "hunt_talk.rs"]
mod talk;
#[path = "hunt_temple.rs"]
mod temple;
#[path = "hunt_veterans.rs"]
mod veterans;
#[path = "hunt_war.rs"]
mod war;
pub(crate) use life::{Closed, Counters, Deps};
#[cfg(test)]
pub(crate) use natural::StallRec;
#[cfg(test)]
pub(crate) use support::Escort;

impl Config {
    /// The first potion of the HP ladder (tests).
    #[cfg(test)]
    pub(crate) fn hp_potion_for_test(&self) -> Option<u32> {
        self.support.potions(false).first().map(|p| p.0)
    }

    /// The natural bots' economy tables (`None` until `load_economy` ran).
    fn economy(&self) -> Option<&economy::Economy> {
        self.economy.get()
    }

    /// The natural bots' quest book (`None` until `load_quests` ran).
    pub(crate) fn quests(&self) -> Option<&quests::Book> {
        self.quests.get()
    }

    /// Reads the quest tables once per start (an edit of them takes a restart).
    pub(crate) fn load_quests(&self, db: &rusqlite::Connection, catalog: &Catalog) {
        self.quests.get_or_init(|| quests::Book::build(db, catalog));
        self.link_quest_gear(catalog);
    }

    /// Reads the economy tables once (the save's shop rules, upgrade table
    /// and merchant price rules).
    pub(crate) fn load_economy(
        &self,
        db: &rusqlite::Connection,
        catalog: &Catalog,
        merchants: Option<&[crate::shops::Merchant]>,
    ) {
        self.economy
            .get_or_init(|| economy::Economy::build(db, catalog, merchants));
        self.link_quest_gear(catalog);
        let mut spots = self.shop_spots.lock().unwrap();
        spots.clear();
        for m in merchants.into_iter().flatten() {
            if matches!(m.kind, 21 | 22) {
                spots.entry(m.zone()).or_default().push(ShopSpot {
                    at: (
                        f32::from(m.position.x) / 10.0,
                        f32::from(m.position.z) / 10.0,
                    ),
                    group: m.group,
                    nation: m.nation(),
                });
            }
        }
    }

    /// Tells the economy what the gear quests pay, once both are loaded.
    fn link_quest_gear(&self, catalog: &Catalog) {
        if let (Some(economy), Some(quests)) = (self.economy.get(), self.quests.get()) {
            economy.note_quest_gear(catalog, quests.gear_rewards());
        }
    }

    /// Reads the town tariffs and pays the surcharges bots owed to the treasury.
    pub(crate) fn refresh_economy(&self, db: &rusqlite::Connection) {
        if let Some(economy) = self.economy() {
            economy.refresh(db);
        }
    }
}
#[cfg(test)]
pub(crate) use economy::ANVIL_BACKOFF_CHECKS;
pub(crate) use natural::NatData;
#[cfg(test)]
pub(crate) use quests::STATS as QUEST_STATS;
#[cfg(test)]
pub(crate) use support::POTION_LOG;
#[cfg(test)]
pub(crate) const MAX_NATURAL_LEVEL: u8 = natural::MAX_LEVEL;
#[cfg(test)]
pub(crate) use balance::rest_cap;
#[cfg(test)]
pub(crate) use balance::{BANDS, SHARES, band_of, targets};
#[cfg(test)]
pub(crate) use builds::GearPref;
#[cfg(test)]
pub(crate) use natural::hand_conflicts;
#[cfg(test)]
pub(crate) use natural::power as item_power;
#[cfg(test)]
pub(crate) use natural::{
    BUDGET_HOURS, DAY_MS, NEXT_DAY_JITTER_MINUTES, PoolMob, budget_for_day, day_offset,
    fighting_build, load_for_test, save_for_test, use_play_window,
};

/// Creates the runtime tables of both rosters.
pub(crate) fn initialize_roster(db: &Connection) -> rusqlite::Result<()> {
    life::initialize(db)?;
    natural::initialize(db)
}

pub(crate) use humans::Link;
#[cfg(test)]
pub(crate) use humans::{Kind, classify};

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
    /// Unused since pauses after a kill are always short (kept so saved
    /// settings still load).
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
    /// Share of the hunters that hunt in a server-only party (percent).
    #[serde(default = "default_party_percent")]
    party_percent: u32,
    /// Members of a party (at least two, most five).
    #[serde(default = "default_party_size")]
    party_size: [usize; 2],
    /// How long a party stays together (minutes).
    #[serde(default = "default_party_minutes")]
    party_minutes: [u64; 2],
    /// Largest level gap inside a party.
    #[serde(default = "default_party_spread")]
    party_level_spread: u8,
    /// Distance range of a follower to the leader (metres).
    #[serde(default = "default_follow")]
    party_follow_m: [f32; 2],
    /// A follower farther than this walks to the leader (metres).
    #[serde(default = "default_leash")]
    party_leash_m: f32,
    /// The leader waits for a follower farther than this (metres).
    #[serde(default = "default_wait")]
    party_wait_m: f32,
    /// Hunters of one party allowed on a monster.
    #[serde(default = "default_party_mob")]
    party_bots_per_mob: u8,
    /// A priest heals a party member (or itself) below this health.
    #[serde(default = "default_heal_below")]
    heal_below_percent: u32,
    /// Reach of a heal (metres).
    #[serde(default = "default_heal_range")]
    heal_range_m: f32,
    /// Experience share per hunter level: `[from level, percent of the server's
    /// reward]`, the last row at or below the level applies.
    #[serde(default = "default_exp_percent")]
    exp_percent: Vec<[f32; 2]>,
    /// Kills an hour a seeded hunter in a zone without players is credited with.
    #[serde(default = "default_drift_kills")]
    drift_kills_per_hour: f32,
    /// Level hunters stop at (they log out and are replaced).
    #[serde(default = "default_max_level")]
    max_level: u8,
    /// Most hunters in one area.
    #[serde(default = "default_max_per_area")]
    max_per_area: usize,
    /// Most natural bots in one area (they are counted apart from the seeded
    /// hunters; Moradon's low areas hold the starting characters).
    #[serde(default = "default_natural_per_area")]
    natural_per_area: usize,
    /// Minutes a hunter stays in an area before looking for another.
    #[serde(default = "default_area_minutes")]
    area_minutes: [u64; 2],
    /// Share of the area changes that go through the town first (percent).
    #[serde(default = "default_town_percent")]
    town_visit_percent: u32,
    /// Minutes of a town visit.
    #[serde(default = "default_town_minutes")]
    town_minutes: [u64; 2],
    /// A hunter above an area's band by more than this has outgrown it.
    #[serde(default = "default_outgrown")]
    outgrown_above: u8,
    /// Minutes of a login session.
    #[serde(default = "default_session_minutes")]
    session_minutes: [u64; 2],
    /// Minutes before a logged-out hunter may log in again.
    #[serde(default = "default_relogin_minutes")]
    relogin_minutes: [u64; 2],
    /// A hunter this high or higher logs out for good after `life_hours`.
    #[serde(default = "default_retire_level")]
    retire_level: u8,
    /// A Moradon hunter of this level or more leaves for its homeland.
    #[serde(default = "default_moradon_leave_level")]
    moradon_leave_level: u8,
    #[serde(default = "default_life_hours")]
    life_hours: u64,
    /// Seconds between two saves of the roster.
    #[serde(default = "default_save_seconds")]
    save_seconds: u64,
    /// Longest bench of logged-out hunters kept.
    #[serde(default = "default_bench")]
    bench_max: usize,
}

fn default_party_percent() -> u32 {
    40
}
fn default_party_size() -> [usize; 2] {
    [2, 5]
}
fn default_party_minutes() -> [u64; 2] {
    [30, 90]
}
fn default_party_spread() -> u8 {
    5
}
fn default_follow() -> [f32; 2] {
    [2.0, 4.0]
}
fn default_leash() -> f32 {
    8.0
}
fn default_wait() -> f32 {
    16.0
}
fn default_party_mob() -> u8 {
    4
}
fn default_heal_below() -> u32 {
    70
}
fn default_heal_range() -> f32 {
    20.0
}
fn default_exp_percent() -> Vec<[f32; 2]> {
    vec![
        [1.0, 3.0],
        [20.0, 1.2],
        [30.0, 0.5],
        [40.0, 0.25],
        [50.0, 0.1],
    ]
}
fn default_drift_kills() -> f32 {
    60.0
}
fn default_max_level() -> u8 {
    60
}
fn default_max_per_area() -> usize {
    10
}
fn default_natural_per_area() -> usize {
    40
}
fn default_area_minutes() -> [u64; 2] {
    [15, 60]
}
fn default_town_percent() -> u32 {
    12
}
fn default_town_minutes() -> [u64; 2] {
    [1, 5]
}
fn default_outgrown() -> u8 {
    2
}
fn default_session_minutes() -> [u64; 2] {
    [180, 480]
}
fn default_relogin_minutes() -> [u64; 2] {
    [20, 120]
}
fn default_moradon_leave_level() -> u8 {
    22
}
fn default_retire_level() -> u8 {
    45
}
fn default_life_hours() -> u64 {
    12
}
fn default_save_seconds() -> u64 {
    180
}
fn default_bench() -> usize {
    120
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
    /// Only natural bots hunt here (`hunters` is `[0, 0]`: no seeded hunter does).
    #[serde(default)]
    pub natural: bool,
    /// Smallest group (party size) that chooses this spot; 1 for everybody.
    #[serde(default = "default_min_party")]
    pub min_party: usize,
    /// Marked in the shipped data so area numbers stay; never loaded.
    #[serde(default)]
    pub removed: bool,
    /// A spot for a gear quest's monster, no grinding spot: chosen for that
    /// quest, or when all others are full. Set in the data, or made from the
    /// spawns (`quests::quest_areas`).
    #[serde(default)]
    pub quest: bool,
    /// A spot only mage parties are made for (`mages::mage_areas`, from the
    /// spawns).
    #[serde(default)]
    pub mages: bool,
}

fn default_min_party() -> usize {
    1
}

impl Area {
    /// Whether it is the spot of a quest of Eslant (made by `quests::quest_areas`),
    /// which only a big party goes to.
    pub(super) fn eslant_quest(&self) -> bool {
        self.quest && matches!(self.zone, 11 | 12) && self.min_party >= quests::ESLANT_PARTY
    }

    /// Whether it is the spot of a single quest monster of Eslant, which takes
    /// hours to come back.
    pub(super) fn lone_quest(&self) -> bool {
        self.eslant_quest() && self.min_party >= quests::ESLANT_RARE_PARTY
    }

    /// Whether a hunter of `nation` may be sent here: a seeded hunter where
    /// the area has a quota for its nation, a natural bot there too and in the
    /// natural-only areas.
    pub(crate) fn open(&self, nation: u8, natural: bool) -> bool {
        let quota = self.hunters[usize::from(nation) - 1] > 0;
        quota || (natural && self.natural && (self.nation == 0 || self.nation == nation))
    }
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
/// Nodes added to a tick's budget for each simulated hunter, so a crowd that
/// always walks (natural bots never drift) is not starved of searches.
const SEARCH_PER_ACTIVE: usize = 100;
/// Zone and 20 m cells of both ends of a search.
type FailedKey = (u8, i32, i32, i32, i32);
#[cfg(test)]
pub(crate) type SearchKey = (u8, i32, i32, i32, i32, usize, bool);
#[cfg(test)]
pub(crate) static SEARCH_LOG: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<SearchKey, (u64, u64)>>,
> = std::sync::LazyLock::new(Default::default);
/// By spot and bot level: deaths of natural bots, experience lost by them, experience gained
/// and bot minutes spent hunting there (tests).
#[cfg(test)]
type SpotLog = std::collections::BTreeMap<(String, u8), [f64; 4]>;
#[cfg(test)]
pub(crate) static SPOT_LOG: std::sync::LazyLock<std::sync::Mutex<SpotLog>> =
    std::sync::LazyLock::new(Default::default);
/// A search allowed this many nodes is a long one (area changes, walks to town).
const LONG_SEARCH: usize = 80_000;
const LONG_QUIET_TICKS: usize = 4;
/// How long a long search that found nothing is not repeated between the same
/// two 20 m cells.
const FAILED_LONG_SECONDS: u64 = 600;

/// How long a monster no search could reach is left alone (ms).
const AVOID_MS: u64 = 20_000;
/// A party member at its spot waits for more than half of its party to be there
/// before it picks a monster; after this long it goes on (a member may be stuck).
const PARTY_WAIT_MS: u64 = 4 * 60_000;
/// Metres around a spot's centre that count as being at the spot.
const SPOT_MARGIN_M: f32 = 8.0;
/// A party gathers this far outside its spot (metres), and no nearer to a living
/// monster than the second.
const EDGE_M: f32 = 22.0;
const EDGE_CLEAR_M: f32 = 18.0;
/// After this long at the edge it hunts what is near, up to so far (metres).
const BESIDE_AFTER_MS: u64 = 10_000;
const BESIDE_REACH_M: f32 = 32.0;
/// How far (decimetres) a party member still turns to its party's focus
/// target, leaving its own fight or ignoring an attacker.
const FOCUS_REACH: f32 = 300.0;

/// Result of a budgeted path search.
enum Found {
    Path(Vec<(f32, f32)>),
    Missing,
    Later,
}

/// A hunter this near the anchor of its target walks straight to it (metres).
const CLOSE_ANCHOR_M: f32 = 300.0;

/// The plain walk to an area (`Brain::plain_route`).
enum Plain {
    Legs(Vec<Leg>),
    /// A search is not finished: ask again next tick.
    Later,
    Blocked(Stop),
}

/// What a hunter without a plain walk does.
enum Stop {
    /// Stand a natural while.
    Pause,
    /// No way found: note the empty hunt and wait 10 s.
    Empty,
}

/// Area index, anchor and the chosen end point of a walk into the area.
type WalkEnd = (usize, (f32, f32), (f32, f32));

/// A shop NPC: where it stands (metres), its selling group and nation (0 both).
#[derive(Clone, Copy, Debug)]
struct ShopSpot {
    at: (f32, f32),
    group: u32,
    nation: u8,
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
    /// A friendly heal (priests): used on party members and the priest itself.
    #[serde(default)]
    heal: bool,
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
    /// Experience to pass each level (index = level; empty without the table).
    pub(crate) thresholds: Vec<u64>,
    /// Experience reward of each monster prototype (`iExp`).
    pub(crate) rewards: HashMap<u16, u32>,
    /// What the skill table says about every skill a rule can resolve to.
    info: HashMap<u32, SkillInfo>,
    /// Where each rare boss of the bots' zones may stand, by its entity.
    boss_spots: HashMap<u16, raids::BossSpot>,
    /// The skill table's attacks, heals and Malice by class (natural bots).
    real: HashMap<u16, Vec<builds::Real>>,
    support: support::Book,
    /// Walkability of the hunting zones (empty without client files).
    pub(crate) terrain: Arc<Terrain>,
    /// The travel gates natural bots may use inside a zone.
    gates: gates::Links,
    /// Town to area paths, computed once per area and nation.
    routes_cache: Mutex<RouteCache>,
    /// Long searches that used their whole allowance and found nothing, by
    /// zone and 20 m cell of both ends, and when they may be tried again: a
    /// crowd of bots repeating the same impossible walk must not eat the
    /// tick's budget.
    failed_long: Mutex<HashMap<FailedKey, std::time::Instant>>,
    /// The shop NPCs of the hunting zones (kinds 21 and 22), for the choice
    /// between a nearby NPC and the town command (`hunt_life.rs`).
    shop_spots: Mutex<HashMap<u8, Vec<ShopSpot>>>,
    /// Worker pool of the long searches, started with the first one.
    search_pool: std::sync::OnceLock<search::Pool>,
    /// Whether long searches run in the pool (off in unit tests, which want
    /// the answer at once and the same every run).
    async_search: AtomicBool,
    /// Path-search nodes left in this tick (reset by `step`).
    search_budget: AtomicUsize,
    /// Ticks to wait before another long (area-to-area) search may start, so
    /// a crowd changing areas does not starve the hunters that fight.
    long_quiet: AtomicUsize,
    /// Path-search counters of the minute (`hunt_load.rs`).
    searches: load::SearchStats,
    /// Administrator head count (`op bots hunter`); the area head counts are
    /// scaled down to it. `usize::MAX` keeps them whole.
    wanted: AtomicUsize,
    /// Administrator count of natural bots (`op bots natural`).
    natural_wanted: AtomicUsize,
    /// A reset of every natural bot (`op bots natural reset`) waits here until
    /// the hunting loop takes it on its next tick.
    natural_reset: AtomicBool,
    /// The Moradon stall spots of the seeded merchants (x, z, height in
    /// decimetres): natural bots open their stalls at them too.
    pub(crate) stall_spots: Vec<(f32, f32, i16)>,
    /// The shops, upgrade table and price rules natural bots use (read once).
    economy: std::sync::OnceLock<economy::Economy>,
    quests: std::sync::OnceLock<quests::Book>,
    /// Tests: every 4,000-node search fails as if the target were too far.
    #[cfg(test)]
    pub(crate) too_far: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    miss_first: std::sync::atomic::AtomicBool,
    /// Every search finds no way (tests).
    #[cfg(test)]
    pub(crate) no_way: std::sync::atomic::AtomicBool,
    /// A spot trip never takes the town command first (tests of the gates).
    #[cfg(test)]
    pub(crate) no_town_first: std::sync::atomic::AtomicBool,
}

/// Facts of one attack skill from the skill table.
#[derive(Clone, Copy, Debug)]
struct SkillInfo {
    mana: u16,
    /// 1 melee, 2 arrow, 3 spell.
    kind: u8,
    cast_ms: u64,
    cooldown_ms: u64,
    /// A projectile (arrow, or a spell with a flying effect): its cast is
    /// followed by a flight stage and the hit needs a clean-up.
    flies: bool,
    /// Arrows shot at once (the effect stage repeats for each).
    arrows: u8,
    /// Health a friendly heal restores (0 for an attack).
    heal: u32,
    /// The table damage of a spell (type 3 attack): a natural bot's cast is
    /// rolled with the player magic formula from this and its charisma.
    magic: Option<crate::monsters::MagicDamage>,
    /// The table's damage share of a melee or arrow skill (0: not set, the
    /// seeded hunters use the configured multiplier).
    percent: u16,
    /// Flat damage a melee skill adds past the armour.
    extra: u16,
    /// The table's hit roll of a melee or arrow skill (natural bots).
    hit: Option<crate::monsters::SkillHit>,
}

/// Highest level the gear tiers are defined for.
const GEAR_TOP: u8 = 75;

/// Levels above itself a natural bot attacks (below it, the configured five).
const NATURAL_LEVEL_ABOVE: u8 = 2;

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
/// The stats a natural bot has put its points into, from the race's `base`, and
/// its skill points by branch (0: free), as the server builds it.
pub(crate) fn natural_build(
    base: [u8; 5],
    job: u8,
    spec: &str,
    level: u8,
    seed: u64,
) -> ([u8; 5], [u8; 9]) {
    (
        builds::stats(base, job, level),
        builds::skill_points(job, spec, level, seed),
    )
}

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
                Rule::Area(value) => {
                    if !value.removed {
                        areas.push(value);
                    }
                }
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
            thresholds: Vec::new(),
            rewards: HashMap::new(),
            info: HashMap::new(),
            boss_spots: HashMap::new(),
            real: builds::real_skills(spells),
            support: support::Book::load(spells),
            terrain: Arc::new(Terrain::empty()),
            failed_long: Mutex::new(HashMap::new()),
            gates: gates::Links::default(),
            routes_cache: Mutex::new(HashMap::new()),
            shop_spots: Mutex::new(HashMap::new()),
            search_pool: std::sync::OnceLock::new(),
            async_search: AtomicBool::new(!cfg!(test)),
            search_budget: AtomicUsize::new(SEARCH_BUDGET),
            long_quiet: AtomicUsize::new(0),
            searches: load::SearchStats::default(),
            wanted: AtomicUsize::new(usize::MAX),
            natural_wanted: AtomicUsize::new(0),
            natural_reset: AtomicBool::new(false),
            stall_spots: crate::merchant_bot::stall_spots(db, 21),
            economy: std::sync::OnceLock::new(),
            quests: std::sync::OnceLock::new(),
            #[cfg(test)]
            too_far: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            miss_first: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            no_way: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            no_town_first: std::sync::atomic::AtomicBool::new(false),
        };
        // Quest spots come last (area numbers of the data stay) and only where
        // the nation has a route.
        let book = quests::Book::build(db, catalog);
        let spots = quests::quest_areas(&book, db, &config.areas);
        for spot in spots {
            if config.route(spot.zone, spot.nation).is_some() {
                config.areas.push(spot);
            }
        }
        for spot in mages::mage_areas(db, &config.areas) {
            if config.route(spot.zone, spot.nation).is_some() {
                config.areas.push(spot);
            }
        }
        config.info = config.check(catalog, creation, spells)?;
        config.boss_spots = raids::boss_spots(db, &mut config.areas);
        config.load_experience(db);
        let zones: Vec<u8> = {
            let mut zones: Vec<u8> = config.areas.iter().map(|a| a.zone).collect();
            zones.sort_unstable();
            zones.dedup();
            zones
        };
        let mut walked = zones.clone();
        walked.extend([
            crate::events::BDW_ZONE,
            crate::events::TEMPLE_ZONE,
            bifrost::ZONE,
            71,
            72,
        ]);
        let mut terrain = Terrain::load(&reko_common::game_dir(), &walked);
        war::open_gaps(&mut terrain);
        bifrost::open_roads(&mut terrain);
        config.terrain = Arc::new(terrain);
        config.gates = gates::Links::load(db, &zones);
        Ok(Some(config))
    }

    /// Reads the level table and the monsters' experience rewards. A missing
    /// table only freezes the levels (with a warning).
    fn load_experience(&mut self, db: &Connection) {
        let read = |table: &str| -> Vec<(i64, serde_json::Value)> {
            let Ok(mut query) =
                db.prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name=?1")
            else {
                return Vec::new();
            };
            query
                .query_map([table], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .map(|rows| {
                    rows.filter_map(Result::ok)
                        .filter_map(|(id, data)| Some((id, serde_json::from_str(&data).ok()?)))
                        .collect()
                })
                .unwrap_or_default()
        };
        let number = |value: &serde_json::Value, key: &str| -> Option<u64> {
            value.get(key)?.as_str()?.trim().parse().ok()
        };
        for (level, data) in read("LEVEL_UP") {
            if let (Ok(level), Some(exp)) = (usize::try_from(level), number(&data, "Exp"))
                && level < 256
            {
                if self.thresholds.len() <= level {
                    self.thresholds.resize(level + 1, 0);
                }
                self.thresholds[level] = exp;
            }
        }
        for (prototype, data) in read("MONSTER_REWARD") {
            if let (Ok(prototype), Some(exp)) = (u16::try_from(prototype), number(&data, "iExp")) {
                self.rewards
                    .insert(prototype, u32::try_from(exp).unwrap_or(u32::MAX));
            }
        }
        let max = usize::from(self.settings.max_level);
        if (1..max).any(|level| self.thresholds.get(level).copied().unwrap_or(0) == 0) {
            tracing::warn!("hunters keep their level: the level table is incomplete");
            self.thresholds.clear();
        }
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
        anyhow::ensure!(
            s.party_percent <= 100
                && s.party_size[0] >= 2
                && s.party_size[0] <= s.party_size[1]
                && s.party_size[1] <= 8
                && s.party_minutes[0] >= 1
                && s.party_minutes[0] <= s.party_minutes[1]
                && s.party_level_spread <= 20
                && s.party_follow_m[0] > 0.0
                && s.party_follow_m[0] <= s.party_follow_m[1]
                && s.party_leash_m > s.party_follow_m[1]
                && s.party_wait_m > s.party_leash_m
                && s.party_bots_per_mob >= 1,
            "party settings out of range"
        );
        anyhow::ensure!(
            s.heal_below_percent <= 100
                && s.heal_range_m > 0.0
                && s.heal_range_m <= 40.0
                && s.drift_kills_per_hour >= 0.0
                && (1..=75).contains(&s.max_level)
                && s.max_per_area >= 1
                && s.natural_per_area >= 1
                && s.area_minutes[0] >= 1
                && s.area_minutes[0] <= s.area_minutes[1]
                && s.town_visit_percent <= 100
                && s.town_minutes[0] >= 1
                && s.town_minutes[0] <= s.town_minutes[1]
                && s.outgrown_above <= 20
                && s.session_minutes[0] >= 1
                && s.session_minutes[0] <= s.session_minutes[1]
                && s.relogin_minutes[0] <= s.relogin_minutes[1]
                && s.retire_level <= s.max_level
                && (2..=s.max_level).contains(&s.moradon_leave_level)
                && s.life_hours >= 1
                && s.save_seconds >= 5
                && s.bench_max <= 1000,
            "level, area and session settings out of range"
        );
        anyhow::ensure!(
            !s.exp_percent.is_empty()
                && s.exp_percent[0][0] <= 1.0
                && s.exp_percent.windows(2).all(|w| w[0][0] < w[1][0])
                && s.exp_percent.iter().all(|p| p[1] >= 0.0 && p[1] <= 1000.0),
            "exp_percent must start at level 1, rise in level and stay within 0 to 1000"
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
            anyhow::ensure!(
                matches!(area.zone, 1 | 2 | 11 | 12 | 21),
                "area {} zone",
                area.name
            );
            anyhow::ensure!(
                !area.natural || area.hunters == [0, 0],
                "natural-only area {} has hunter quotas",
                area.name
            );
            anyhow::ensure!(area.nation <= 2, "area {} nation", area.name);
            anyhow::ensure!(area.radius > 0.0, "area {} radius", area.name);
            anyhow::ensure!(
                area.level[0] >= 1 && area.level[0] <= area.level[1] && area.level[1] <= 80,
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
                if area.open(nation, true) {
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
            anyhow::ensure!(rule.level <= 80, "skill level");
            let from = u8::try_from(rule.level.max(1))?;
            for nation in [1u8, 2] {
                for level in from..=80 {
                    let class = class_for(nation, rule.job, level);
                    let id = u32::from(class) * 1000 + rule.n;
                    let spell = spells
                        .spells
                        .get(&id)
                        .ok_or_else(|| anyhow::anyhow!("unknown skill {id}"))?;
                    if rule.heal {
                        // A friendly, instant, single-target HP heal of a priest class.
                        let row = spells
                            .effects
                            .get(&(3, id))
                            .ok_or_else(|| anyhow::anyhow!("no effect row for heal {id}"))?;
                        let amount = crate::combat::integer(row, 3);
                        anyhow::ensure!(
                            rule.job == 4
                                && spell.moral == 2
                                && spell.types == [3, 0]
                                && id / 1000 == u32::from(class)
                                && crate::combat::integer(row, 2) == 1
                                && amount > 0
                                && crate::combat::integer(row, 4) == 0
                                && crate::combat::integer(row, 5) < 2
                                && spell.use_item == 0
                                && spell.required_quest == 0
                                && spell.cooldown_ms <= 6000
                                && spell.required_points <= rule.level.max(1),
                            "skill {id} is not a plain single-target priest heal"
                        );
                        info.insert(
                            id,
                            SkillInfo {
                                extra: 0,
                                hit: None,
                                kind: 3,
                                mana: spell.mana,
                                cast_ms: spell.cast_ms,
                                cooldown_ms: spell.cooldown_ms,
                                flies: false,
                                arrows: 1,
                                heal: amount as u32,
                                magic: None,
                                percent: 0,
                            },
                        );
                        continue;
                    }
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
                            extra: 0,
                            hit: None,
                            kind: spell.types[0],
                            mana: spell.mana,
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
                            heal: 0,
                            percent: 0,
                            magic: (spell.types[0] == 3)
                                .then(|| spells.effects.get(&(3, id)))
                                .flatten()
                                .map(|row| {
                                    let element = crate::combat::integer(row, 6).clamp(0, 6) as u8;
                                    crate::monsters::MagicDamage {
                                        element,
                                        first: crate::combat::integer(row, 3)
                                            .min(0)
                                            .unsigned_abs()
                                            .min(32767)
                                            as u16,
                                        over_time: 0,
                                        duration: 0,
                                        charisma: 0,
                                        bonus: 0,
                                        raw_over_time: false,
                                        raw_first: crate::combat::integer(row, 2) == 2,
                                    }
                                }),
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

    /// The town start of a zone's route (tests).
    #[cfg(test)]
    pub(crate) fn town_start_for_test(&self, zone: u8, nation: u8) -> Option<(f32, f32)> {
        self.route(zone, nation).map(|r| self.start_of(r))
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
        let cell = |p: (f32, f32)| ((p.0 / 20.0) as i32, (p.1 / 20.0) as i32);
        let failed_key = (zone, cell(a).0, cell(a).1, cell(b).0, cell(b).1);
        if max_nodes >= LONG_SEARCH {
            let mut failed = self.failed_long.lock().unwrap();
            match failed.get(&failed_key) {
                Some(until) if std::time::Instant::now() < *until => {
                    return Found::Missing;
                }
                Some(_) => {
                    failed.remove(&failed_key);
                }
                None => {}
            }
        }
        if max_nodes > search::SYNC_MAX
            && self.async_search.load(Ordering::Relaxed)
            && self.terrain.has_zone(zone)
        {
            return self.find_path_async(zone, a, b, max_nodes, failed_key);
        }
        let left = self.search_budget.load(Ordering::Relaxed);
        if left == 0 {
            self.searches.refused_budget();
            return Found::Later;
        }
        if max_nodes >= LONG_SEARCH && self.long_quiet.load(Ordering::Relaxed) > 0 {
            self.searches.refused_quiet();
            return Found::Later;
        }
        // The first search of a tick may use its whole allowance, and so may a
        // long one (`long_quiet` spaces those out): cut short after an earlier
        // search of the same decision, it would start over every tick forever.
        let limit = if left >= SEARCH_BUDGET || max_nodes >= LONG_SEARCH {
            max_nodes
        } else {
            max_nodes.min(left)
        };
        #[cfg(test)]
        if self.no_way.load(Ordering::Relaxed) {
            return Found::Missing;
        }
        #[cfg(test)]
        if max_nodes == 4_000
            && (self.too_far.load(Ordering::Relaxed)
                || self.miss_first.swap(false, Ordering::Relaxed))
        {
            self.search_budget
                .store(left.saturating_sub(limit), Ordering::Relaxed);
            return Found::Missing;
        }
        // Two places no walkable way joins need no search (an exhaustive one
        // would spend the whole allowance to find nothing).
        if self.terrain.has_zone(zone) && !self.terrain.connected(zone, a, b) {
            self.searches.missed(load::Miss::Disconnected);
            return Found::Missing;
        }
        let mut spent = 0;
        let result = self.terrain.path_counted(zone, a, b, limit, &mut spent);
        self.searches.searched(spent);
        if result.is_none() {
            self.searches.missed(if spent < limit {
                load::Miss::Other
            } else if max_nodes > search::SYNC_MAX {
                load::Miss::CappedLong
            } else {
                load::Miss::CappedShort
            });
        }
        #[cfg(test)]
        {
            let key = (
                zone,
                (a.0 / 20.0) as i32,
                (a.1 / 20.0) as i32,
                (b.0 / 20.0) as i32,
                (b.1 / 20.0) as i32,
                max_nodes,
                result.is_some(),
            );
            let mut m = SEARCH_LOG.lock().unwrap();
            let e = m.entry(key).or_insert((0u64, 0u64));
            e.0 += 1;
            e.1 += spent as u64;
        }
        if max_nodes >= LONG_SEARCH && result.is_none() && spent >= limit {
            let now = std::time::Instant::now();
            let mut failed = self.failed_long.lock().unwrap();
            // Expired entries go on every insert, so the map stays small.
            failed.retain(|_, until| now < *until);
            failed.insert(
                failed_key,
                now + std::time::Duration::from_secs(FAILED_LONG_SECONDS),
            );
        }
        if max_nodes >= LONG_SEARCH && spent > SEARCH_BUDGET / 4 {
            self.long_quiet.store(LONG_QUIET_TICKS, Ordering::Relaxed);
        }
        self.search_budget
            .store(left.saturating_sub(spent), Ordering::Relaxed);
        match result {
            Some(path) => Found::Path(path),
            // The budget ran out in the middle of the search: try again later.
            None if limit < max_nodes && spent >= limit => {
                self.searches.refused_budget();
                Found::Later
            }
            None => Found::Missing,
        }
    }

    /// A long search in the worker pool: the first ask queues it and answers
    /// `Later`, a later ask takes the finished path. The allowance is the
    /// whole zone grid, so a connected route is always found; only a capped
    /// search is remembered as failed.
    fn find_path_async(
        &self,
        zone: u8,
        a: (f32, f32),
        b: (f32, f32),
        max_nodes: usize,
        failed_key: FailedKey,
    ) -> Found {
        let long = max_nodes >= LONG_SEARCH;
        let cap = search::cap_for(max_nodes, long);
        if !self.terrain.connected(zone, a, b) {
            self.searches.missed(load::Miss::Disconnected);
            return Found::Missing;
        }
        if self.terrain.clear(zone, a, b) {
            return Found::Path(vec![b]);
        }
        let pool = self.search_pool.get_or_init(|| {
            search::Pool::start(self.terrain.clone(), search::Pool::default_threads())
        });
        if !pool.alive() {
            // No worker could start: search on the tick, within the cap.
            let mut spent = 0;
            let found = self
                .terrain
                .path_counted(zone, a, b, cap.min(LONG_SEARCH), &mut spent);
            self.searches.searched(spent);
            return found.map_or(Found::Missing, Found::Path);
        }
        match pool.poll(zone, a, b, cap) {
            search::Poll::Done(path, first) => {
                if let Some(spent) = first {
                    self.searches.searched(spent);
                }
                match path {
                    // A bounded search whose way is far longer than the
                    // distance is not worth walking.
                    Some(path) if !long && Self::detour(a, b, &path) => Found::Missing,
                    Some(path) => Found::Path((*path).clone()),
                    None => {
                        self.searches.missed(if long {
                            load::Miss::CappedLong
                        } else {
                            load::Miss::CappedShort
                        });
                        if long {
                            let now = std::time::Instant::now();
                            let mut failed = self.failed_long.lock().unwrap();
                            failed.retain(|_, until| now < *until);
                            failed.insert(
                                failed_key,
                                now + std::time::Duration::from_secs(FAILED_LONG_SECONDS),
                            );
                        }
                        Found::Missing
                    }
                }
            }
            search::Poll::Pending => {
                self.searches.refused_async();
                Found::Later
            }
            search::Poll::Full => {
                self.searches.refused_budget();
                Found::Later
            }
        }
    }

    /// Whether a path is a huge detour for its ends: over six times the
    /// straight distance plus 300 m.
    fn detour(a: (f32, f32), b: (f32, f32), path: &[(f32, f32)]) -> bool {
        let mut at = a;
        let mut length = 0.0;
        for &p in path {
            length += (p.0 - at.0).hypot(p.1 - at.1);
            at = p;
        }
        length > 6.0 * (b.0 - a.0).hypot(b.1 - a.1) + 300.0
    }

    /// Routes the pool finished that no bot asked for lately are dropped
    /// (once a minute from the load report).
    pub(super) fn expire_searches(&self) {
        if let Some(pool) = self.search_pool.get() {
            pool.expire(std::time::Duration::from_secs(120));
        }
    }

    /// Turns the worker pool on or off (tests).
    #[cfg(test)]
    pub(crate) fn set_async_search(&self, on: bool) {
        self.async_search.store(on, Ordering::Relaxed);
    }

    /// A search in the current mode: the path, or `None` for later or missing (tests).
    #[cfg(test)]
    pub(crate) fn find_path_for_test(
        &self,
        zone: u8,
        a: (f32, f32),
        b: (f32, f32),
        max_nodes: usize,
    ) -> Option<Vec<(f32, f32)>> {
        self.search_budget.store(SEARCH_BUDGET, Ordering::Relaxed);
        match self.find_path(zone, a, b, max_nodes) {
            Found::Path(p) => Some(p),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn open_bifrost_for_test(terrain: &mut Terrain) {
        bifrost::open_roads(terrain);
    }

    /// Whether a search answers `Later` (tests).
    #[cfg(test)]
    pub(crate) fn find_path_later_for_test(&self, zone: u8, a: (f32, f32), b: (f32, f32)) -> bool {
        matches!(self.find_path(zone, a, b, LONG_SEARCH), Found::Later)
    }

    /// Drops pool results unused for `age` (tests).
    #[cfg(test)]
    pub(crate) fn expire_searches_for_test(&self, age: std::time::Duration) {
        if let Some(pool) = self.search_pool.get() {
            pool.expire(age);
        }
    }

    /// Finished or pending searches the pool holds (tests).
    #[cfg(test)]
    pub(crate) fn pool_held(&self) -> usize {
        self.search_pool.get().map_or(0, search::Pool::held)
    }

    /// Moradon's raised market is joined to the lower town by a diagonal
    /// stair. Its walkable surface is above the height grid; these waypoints
    /// follow the original collision mesh from the lower to the upper landing.
    const MORADON_MARKET_STAIRS: [Leg; 5] = [
        (314.0, 352.0, Some(8.7)),
        (316.0, 354.0, Some(8.8)),
        (320.0, 358.0, Some(11.1)),
        (324.0, 362.0, Some(13.5)),
        (330.0, 368.0, Some(13.5)),
    ];

    fn town_legs(&self, zone: u8, from: (f32, f32), to: (f32, f32), limit: usize) -> life::Back {
        if self.terrain.connected(zone, from, to) || zone != 21 {
            return match self.find_path(zone, from, to, limit) {
                Found::Path(path) => {
                    life::Back::Legs(path.into_iter().map(|(x, z)| (x, z, None)).collect())
                }
                Found::Later => life::Back::Later,
                Found::Missing => life::Back::No,
            };
        }
        // Both searches are local to the stair landings. Avoid triggering the
        // long-search cooldown between the two halves of the same route.
        let limit = limit.min(6_000);
        let mut stairs = Self::MORADON_MARKET_STAIRS;
        let point = |leg: Leg| (leg.0, leg.1);
        if self.terrain.connected(zone, from, point(stairs[4])) {
            stairs.reverse();
        }
        let entry = point(stairs[0]);
        let exit = point(stairs[4]);
        if !self.terrain.connected(zone, from, entry) || !self.terrain.connected(zone, exit, to) {
            return life::Back::No;
        }
        let mut legs: Vec<Leg> = match self.find_path(zone, from, entry, limit) {
            Found::Path(path) => path.into_iter().map(|(x, z)| (x, z, None)).collect(),
            Found::Later => return life::Back::Later,
            Found::Missing => return life::Back::No,
        };
        legs.extend(stairs);
        match self.find_path(zone, exit, to, limit) {
            Found::Path(path) => legs.extend(path.into_iter().map(|(x, z)| (x, z, None))),
            Found::Later => return life::Back::Later,
            Found::Missing => return life::Back::No,
        }
        life::Back::Legs(legs)
    }

    /// Number of trusted waypoints of a route (tests).
    #[cfg(test)]
    pub(crate) fn trusted_legs(&self, zone: u8, nation: u8) -> usize {
        self.route(zone, nation).map_or(0, |r| r.via.len())
    }

    /// Whether a long search is put off when earlier ones left one node (tests).
    #[cfg(test)]
    pub(crate) fn long_search_waits(&self, zone: u8, a: (f32, f32), b: (f32, f32)) -> bool {
        self.search_budget.store(1, Ordering::Relaxed);
        self.long_quiet.store(0, Ordering::Relaxed);
        matches!(self.find_path(zone, a, b, LONG_SEARCH), Found::Later)
    }

    /// One search with a chosen budget and `long_quiet`; returns whether a
    /// path came back (tests of the search counters).
    #[cfg(test)]
    pub(crate) fn probe_search(
        &self,
        zone: u8,
        a: (f32, f32),
        b: (f32, f32),
        max_nodes: usize,
        budget: usize,
        quiet: usize,
    ) -> bool {
        self.search_budget.store(budget, Ordering::Relaxed);
        self.long_quiet.store(quiet, Ordering::Relaxed);
        matches!(self.find_path(zone, a, b, max_nodes), Found::Path(_))
    }

    /// Searches, nodes, budget refusals and quiet refusals so far (tests).
    #[cfg(test)]
    pub(crate) fn search_counts(&self) -> [u64; 4] {
        self.searches.snapshot()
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

    /// The shop NPCs of a zone a bot of `nation` may use, with the selling
    /// group of each, snapped to walkable ground (metres).
    fn shop_spots(&self, zone: u8, nation: u8) -> Vec<((f32, f32), u32)> {
        let spots = self.shop_spots.lock().unwrap();
        spots
            .get(&zone)
            .into_iter()
            .flatten()
            .filter(|s| s.nation == 0 || s.nation == nation)
            .map(|s| {
                (
                    self.terrain
                        .nearest(zone, s.at.0, s.at.1, 8.0, 2000)
                        .unwrap_or(s.at),
                    s.group,
                )
            })
            .collect()
    }

    /// Replaces the shop NPCs `(zone, x, z, group, nation)` (tests).
    #[cfg(test)]
    pub(crate) fn set_shop_spots_for_test(&self, spots: &[(u8, f32, f32, u32, u8)]) {
        let mut map = self.shop_spots.lock().unwrap();
        map.clear();
        for &(zone, x, z, group, nation) in spots {
            map.entry(zone).or_default().push(ShopSpot {
                at: (x, z),
                group,
                nation,
            });
        }
    }

    /// Computes every route path now (startup warm-up off the tick).
    pub(crate) fn warm_routes(&self) {
        // Four searches at a time: the bots wait for all of them at start.
        const THREADS: usize = 4;
        std::thread::scope(|scope| {
            for first in 0..THREADS {
                scope.spawn(move || {
                    for index in (first..self.areas.len()).step_by(THREADS) {
                        for nation in [1u8, 2] {
                            if self.areas[index].open(nation, true) {
                                self.route_to_area(index, nation);
                            }
                        }
                    }
                });
            }
        });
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
    /// Logged out: no session in the hub, waiting for a new hunter to log in.
    Away,
}

/// What a hunter does on the large scale.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Plan {
    /// Hunting in its area.
    Hunt,
    /// In town: on the way (`None`) or standing there until the time.
    Visit(Option<u64>),
    /// The zone is closed (invasion, war): in town until it opens again.
    Shelter,
    /// Walking to town to log out.
    Logout,
    /// Walking out of Moradon to its homeland.
    Transfer,
    /// A natural bot standing at its stall in town until the time.
    Stall(u64),
    /// In the Border Defence War: nothing else is decided (`hunt_war.rs`).
    War,
}

/// A hunter that reached the end of its way out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Done {
    Logout,
    Transfer,
}

/// A heal being cast on a party member (or the priest itself).
struct HealCast {
    party: Option<u32>,
    /// `skill` counts in `Brain::group_heals`: the whole party is healed.
    group: bool,
    skill: usize,
    target: u16,
    done_at: u64,
    serial: u16,
}

/// A skill a hunter carries and when it can be used again.
#[derive(Clone, Copy, Debug)]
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
    power: Option<crate::monsters::Power>,
    reach: f32,
    serial: u16,
}

struct Brain {
    /// A real player is in its party: it hunts around this point (decimetres).
    anchor: Option<(f32, f32)>,
    /// Left its party for supplies: the party (of a player) it rejoins, until.
    back: Option<(u32, u64)>,
    /// Since when a logout of it waits for the player of its party.
    hold_since: Option<u64>,
    supplies: support::Supplies,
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
    name: String,
    race: u8,
    spec: String,
    face: u8,
    hair: u8,
    seed: u64,
    /// First login (ms).
    born: u64,
    /// Experience in the current level.
    xp: u64,
    /// Fraction of experience earned while nobody watched.
    xp_frac: f64,
    plan: Plan,
    /// Logs out for good (retired) instead of waiting on the bench.
    retire: bool,
    /// Logs out because the administrator lowered the head count: it may log
    /// in again as soon as the count allows.
    parked: bool,
    /// A natural bot sent to an unprofiled area because nothing profiled was
    /// open: it stays there until its area time ends instead of re-picking.
    pub(super) fallback_area: bool,
    /// It took its quest spot (`Area::quest`) for the quest: it leaves when the
    /// monsters are done.
    pub(super) quest_stay: bool,
    done: Option<Done>,
    /// Time to look for another area (ms).
    area_until: u64,
    /// End of the login session (ms).
    session_end: u64,
    party: Option<u32>,
    /// Earliest time a new party may take this hunter (ms).
    party_cd: u64,
    /// Until then it is not gathered into another quest party.
    gather_cd: u64,
    /// While a player's party slot is made for it (it stepped out of its
    /// party for 30 s): when that ends (ms), else 0. No party may take it.
    room_until: u64,
    /// Where the leader was when a follower planned its walk (decimetres).
    follow_at: Option<(f32, f32)>,
    /// Time a leader has waited for stragglers (ms).
    waited: u64,
    heals: Vec<Skill>,
    /// A priest's opened heals of its whole party.
    group_heals: Vec<Skill>,
    /// A mage's area spells and the one it is casting (`hunt_mages.rs`).
    area_spells: Vec<mages::AreaSpell>,
    area_cast: Option<mages::AreaCast>,
    /// It is stepping back from monsters; when it plans a step again.
    steps_back: bool,
    /// The monster it looks like under a Transformation Scroll, and until when.
    disguise: Option<(u32, u64)>,
    /// A mate gave it a Transformation Scroll to use now.
    form_given: bool,
    step_plan_at: u64,
    /// A mage's opened Instantly Magic, when it is off recast, and until when
    /// its next spell is free of cast and recast time.
    instant: Option<Skill>,
    instant_at: u64,
    instant_until: u64,
    heal: Option<HealCast>,
    next_heal: u64,
    /// The gate the bot walks to before it warps (`gates.rs`).
    gate_hop: Option<gates::Hop>,
    /// No gate before this time (the last try failed).
    gate_off_until: u64,
    /// Warped through a gate this tick: its claims are forgotten.
    left_claims: bool,
    /// Gate warps and fees paid since the last count (drained into `Counters`).
    gate_warps: u32,
    gate_coins: u64,
    /// A party Wolf the bot just paid for and finished: the players of its party still
    /// owed it (the spell id), handed out by the favour path without a second payment.
    wolf_paid: Option<(u32, u64)>,
    /// Repeated targetless hunting causes an early spot reassessment.
    hunt_empty_since: Option<u64>,
    /// Idle bookkeeping the load sample reads (`hunt_load.rs`): when the last
    /// ready beat ends, since when the party majority rule holds the bot at its
    /// spot, and the monster that hurt it last.
    beat_until: u64,
    /// (since, area, party) of a wait, and the (area, party) a wait timed out in:
    /// the party then hunts there until the area or its members change.
    party_wait: Option<(u64, usize, u32)>,
    /// It fights beside its spot while it waits for its party: no sign that the
    /// party has begun.
    beside: bool,
    party_release: Option<(usize, u32)>,
    /// The spot and party it went in with: it does not wait for the priest there
    /// again until it was away itself.
    party_entered: Option<(usize, u32)>,
    /// When the current hold for the party ends (the load sample).
    hold_until: u64,
    /// The spot (and until when) the bot left because of a rare boss.
    boss_left: Option<(usize, u64)>,
    hurt_by: Option<u16>,
    /// A natural bot died this tick (to this monster, if known): the load line
    /// counts the killers.
    died_to: Option<(Option<u16>, usize)>,
    hunt_avoid_area: Option<(usize, u64)>,
    /// The spots real players claimed (`claims`), `None` without any.
    barred: Option<Arc<Vec<claims::Barred>>>,
    /// Gave up a claimed spot with nowhere to go: stays in town until then.
    yield_retry: u64,
    /// Most recent offensive skill and curse sent to a particular monster.
    last_attack_skill: Option<u32>,
    malice_target: Option<(u16, u64)>,
    /// Gear tier and plus bracket worn (`gear_key`).
    gear: u64,
    /// The roster row differs from the saved one.
    row_dirty: bool,
    /// Gained a level since the mirror was refreshed.
    leveled: bool,
    /// Natural bots: Noah, bag, worn items and the day's play budget.
    nat: Option<Box<NatData>>,
    /// A natural priest's Malice (when opened): the skill and its curse
    /// (category, share of armour left, seconds).
    malice: Option<(Skill, (u8, u16, u64))>,
    /// A natural mage's Absolute power (when opened): the skill and its buff
    /// (category, damage percent, seconds); see `cast_power`.
    power: Option<(Skill, (u8, u16, u64))>,
    /// When Absolute power may be cast again, until when it lasts and the
    /// zone it was cast in (a zone change ends it, as for a player).
    power_at: u64,
    power_until: u64,
    power_zone: u8,
    /// Skill points spent per tree (natural bots; see `builds`).
    points: [u8; 9],
    /// When Malice may be cast again.
    malice_at: u64,
    /// Natural bots: the zone a `Plan::Transfer` leads to (0: the homeland).
    transfer_to: u8,
    /// Natural bots: the zone to go on to after a stay in Moradon.
    after: Option<u8>,
    /// Natural bots: no new transfer before this time (ms).
    transfer_cd: u64,
    /// Natural bots: items changed, wear and rebuild the mirror this tick.
    refit: bool,
    /// Natural bots: sell what is not needed at the next refit (in town).
    sell_requested: bool,
    /// A natural bot on its way out has sold what it carried in town.
    sold_at_exit: bool,
    /// It is at its castle town, where a Knight Clerk pays a ranked bot.
    clerk_due: bool,
    /// Natural bots: open the stall in the hub (just began standing).
    stall_open: bool,
    /// ... and its row has been written first (the stall opens the tick after).
    stall_flushed: bool,
    /// ... and it first picks its place among the Moradon stall spots.
    stall_pick: bool,
    /// ... a stall restored at login: it stays when its saved place complies.
    stall_restore: bool,
    /// Natural bots: logging out through Moradon to stand at a stall there.
    stall_trip: bool,
    /// Natural bots: when a town visit for quests is next worth it.
    quest_check: u64,
    /// Natural bots: when a walk to Eslant's quest NPC is next looked at.
    eslant_check: u64,
    /// Natural bots: when quests were last looked at for a town trip (ms).
    quest_eval: u64,
    /// Natural bots: the monsters (prototypes) some spot of the zones it may
    /// hunt in holds safe for it, refreshed every few minutes (`None` before
    /// the world has been read): what a quest may ask of it.
    huntable: Option<Vec<u16>>,
    huntable_at: u64,
    /// What the party of a natural bot hunts for its members' quests.
    party_focus: Vec<u16>,
    /// Natural bots: the town (1, 2 or 21) whose shops sell something it would
    /// wear and can pay for (set when its gear is refitted), and when that
    /// was last looked at.
    gear_due: Option<u8>,
    /// A town visit left the worn gear for the squad's anvil step.
    anvil_due: bool,
    /// A natural bot whose day's play is spent does its town business (selling,
    /// other stalls, anvil) before it logs out or stands at its stall.
    rest_visit: bool,
    /// Gear checks left in which an anvil trip is not taken (a trip or a
    /// visit at an anvil found nothing to upgrade).
    anvil_backoff: u8,
    /// Walking to the anvil (the upgrade follows on arrival).
    anvil_walk: bool,
    /// Walking to the place its stall opens at (the stall opens on arrival).
    stall_walk: bool,
    /// The stall place a path search is still looking for (kept across ticks).
    stall_goal: Option<(f32, f32)>,
    /// Natural bots: the earliest next summon by a party mage.
    summon_cd: u64,
    /// On the daily boss hunt (`hunt_raids.rs`).
    raid: Option<raids::Raider>,
    /// In a room of the Border Defence War (`hunt_war.rs`).
    war: Option<war::Warrior>,
    gear_check: u64,
    /// Natural bots: the clan it is in (0 none), kept by `hunt_clans`.
    clan: u16,
    /// Natural bots: next look at the stalls (ms) and the earliest next supply trip.
    trade_at: u64,
    supply_check: u64,
    /// Natural bots in a party: the earliest next trip to empty a full bag
    /// (a visit may not empty it: kept items, a full inn).
    bag_check: u64,
    /// Base charisma of a natural bot (spell damage scales with it).
    charisma: u16,
    /// Monsters (prototypes) of its area a natural bot judged safe for its
    /// strength when it chose the spot; empty means the plain level window.
    safe: Vec<u16>,
    /// The area `safe` was judged for: in any other area (a move without a
    /// new spot choice) the plain level window applies instead.
    safe_area: usize,
    /// Earliest time a natural bot weighs the zones again.
    zone_check: u64,
    /// Last time a path search came back `Later` during its turn (load
    /// measurements only).
    path_wait_at: u64,
    /// What the next walk is for (`search::` kinds; 0: by plan), consumed by
    /// `set_legs`, and what the current walk is for (load measurements).
    walk_tag: u8,
    walking_for: u8,
    /// On a visit to a shop NPC in the field (supplies only, no town visit).
    field_visit: bool,
    /// Whether the party may use the town command (every member can);
    /// true without a party (`Squad::sync_party_command`).
    party_command: bool,
    /// A member of its party in the zone is under half its HP: the party
    /// heals before going to town together (`Squad::sync_party_command`).
    party_rest: bool,
    /// Since when the natural bot stands idle on a town visit (the
    /// once-a-minute sample; 0 while it does not), and whether that was
    /// logged (a visit takes well under a minute).
    town_idle_since: u64,
    town_idle_logged: bool,
    /// A natural party member out on a trip of its own (supplies, a full
    /// bag, a quest) that keeps its party: set at the start of the trip,
    /// cleared once it is back at the spot or leaves the party. It does not
    /// count as staying, and the party never waits for it.
    trip_member: bool,
    /// The point inside the area a walk to it ends at, kept (with its area
    /// and anchor) while the walk's searches finish; cleared by `set_legs`.
    walk_end: Option<WalkEnd>,
    /// A far follower's fixed goal near its leader, and until when.
    catch_goal: Option<((f32, f32), u64)>,
}

impl Brain {
    /// An empty slot (no hunter logged in).
    fn vacant(id: u16) -> Self {
        Self {
            id,
            area: 0,
            job: 1,
            role: Role::Melee,
            nation: 1,
            level: 1,
            stats: Stats::default(),
            supplies: Default::default(),
            hp: 0,
            max_hp: 0,
            regen: 0.0,
            zone: 0,
            x: 0.0,
            z: 0.0,
            y: 0,
            heading: 0,
            state: State::Away,
            path: Vec::new(),
            seg_from: (0.0, 0.0, 0.0),
            moving: false,
            packet_due: false,
            next_move_packet: 0,
            next_swing: 0,
            next_skill: 0,
            skills: Vec::new(),
            cast: None,
            serial: 1,
            angle: 0.0,
            stand: 0.0,
            chase_at: None,
            dirty: false,
            respawned: false,
            was_active: false,
            avoid: None,
            rng: Rng::new(u64::from(id)),
            name: String::new(),
            race: 0,
            spec: String::new(),
            face: 0,
            hair: 0,
            seed: 0,
            born: 0,
            xp: 0,
            xp_frac: 0.0,
            plan: Plan::Hunt,
            retire: false,
            parked: false,
            fallback_area: false,
            quest_stay: false,
            done: None,
            area_until: 0,
            session_end: 0,
            party: None,
            party_cd: 0,
            gather_cd: 0,
            room_until: 0,
            anchor: None,
            back: None,
            hold_since: None,
            follow_at: None,
            waited: 0,
            heals: Vec::new(),
            group_heals: Vec::new(),
            area_spells: Vec::new(),
            area_cast: None,
            steps_back: false,
            disguise: None,
            form_given: false,
            step_plan_at: 0,
            instant: None,
            instant_at: 0,
            instant_until: 0,
            heal: None,
            next_heal: 0,
            gate_hop: None,
            left_claims: false,
            gate_off_until: 0,
            gate_warps: 0,
            gate_coins: 0,
            wolf_paid: None,
            hunt_empty_since: None,
            beat_until: 0,
            party_wait: None,
            beside: false,
            party_release: None,
            party_entered: None,
            hold_until: 0,
            boss_left: None,
            hurt_by: None,
            died_to: None,
            hunt_avoid_area: None,
            barred: None,
            yield_retry: 0,
            last_attack_skill: None,
            malice_target: None,
            gear: 0,
            row_dirty: false,
            leveled: false,
            nat: None,
            malice: None,
            power: None,
            power_at: 0,
            power_until: 0,
            power_zone: 0,
            points: [0; 9],
            malice_at: 0,
            transfer_to: 0,
            after: None,
            transfer_cd: 0,
            refit: false,
            sell_requested: false,
            sold_at_exit: false,
            clerk_due: false,
            stall_open: false,
            stall_flushed: false,
            stall_pick: false,
            stall_restore: false,
            stall_trip: false,
            quest_check: 0,
            eslant_check: 0,
            quest_eval: 0,
            huntable: None,
            huntable_at: 0,
            party_focus: Vec::new(),
            gear_due: None,
            anvil_due: false,
            rest_visit: false,
            anvil_backoff: 0,
            anvil_walk: false,
            stall_walk: false,
            stall_goal: None,
            summon_cd: 0,
            raid: None,
            war: None,
            gear_check: 0,
            clan: 0,
            trade_at: 0,
            supply_check: 0,
            bag_check: 0,
            charisma: 0,
            safe: Vec::new(),
            safe_area: 0,
            zone_check: 0,
            path_wait_at: 0,
            walk_tag: 0,
            walking_for: 0,
            field_visit: false,
            party_command: true,
            party_rest: false,
            town_idle_since: 0,
            town_idle_logged: false,
            trip_member: false,
            catch_goal: None,
            walk_end: None,
        }
    }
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
    /// Logged-out hunters waiting to come back.
    bench: Vec<Identity>,
    parties: BTreeMap<u32, life::Party>,
    /// Each party's focus of the last tick (keeps ties from flipping).
    focus_prev: HashMap<u32, u16>,
    next_party: u32,
    next_manage: u64,
    /// Next save of the roster (ms).
    next_save: u64,
    /// Next periodic write of the natural bots' rows.
    next_nat_save: u64,
    /// When the quest parties are next gathered (`gather_quest_parties`).
    next_gather: u64,
    /// Names to remove from the roster table.
    deleted: Vec<String>,
    /// Hunters monsters must forget (left a zone or the world).
    forget: Vec<u16>,
    /// Natural bots that logged out: their damage and pending credit go.
    purge: Vec<u16>,
    /// A natural bot's row should be written at once (logout, level).
    urgent: bool,
    /// Chat notices (upgrades, uniques) waiting for the bot's items and Noah to
    /// be saved.
    upgrade_notices: Vec<(String, Vec<u8>)>,
    /// Anvil attempts and unique finds for the admin tool's log page, written
    /// with the bots' rows.
    item_log: Vec<crate::item_log::Entry>,
    /// Lowercase names in use (present, benched or taken by characters).
    names: HashSet<String>,
    rng: Rng,
    counters: life::Counters,
    /// Logged-out natural bots (their characters wait here between sessions).
    nat_bench: Vec<Identity>,
    /// Lowercase names of the natural bots that may play (every account while the count is above 0).
    nat_allowed: HashSet<String>,
    /// The monsters of each natural area as the world shows them (refreshed
    /// every five minutes) and when to read them again.
    profiles: HashMap<usize, Vec<natural::PoolMob>>,
    next_profiles: u64,
    riches: veterans::Riches,
    /// Next look at the rare bosses near the spots (`avoid_bosses`).
    next_boss_scan: u64,
    /// Spots a living rare boss stands near, or hit a bot at, with the time the
    /// mark ends (`avoid_bosses`); the spot choice skips them.
    boss_areas: Vec<(usize, u64)>,
    /// The daily boss hunts.
    raids: raids::Raids,
    war: war::War,
    fields: fields::Fields,
    temple: temple::Temple,
    talk: talk::Talk,
    mages: mages::MageParties,
    /// Seed of the random spot choice (`Squad::best_spot` works on `&self`).
    pick: std::sync::atomic::AtomicU64,
    /// Parties that moved to another zone and gather again on arrival.
    regroups: Vec<natural::Regroup>,
    /// Server experience percent natural bots weigh a spot by.
    nat_exp: u32,
    /// Time the last tick covered (ms).
    dt_ms: u64,
    /// Next look of natural bots at the stalls.
    next_trade: u64,
    /// Next refresh of the town tariffs the bots pay.
    next_economy: u64,
    /// The natural bots' clans (`hunt_clans.rs`).
    clans: clanning::Book,
    /// Bot parties with a real player in them (`hunt_humans.rs`).
    held: HashSet<u32>,
    humans: humans::Favours,
    /// Spots real players claimed by grinding them.
    claims: claims::Claims,
    /// Some brain still carries a list of claimed spots.
    barred_marked: bool,
    /// Tick timing and the minute report (`hunt_load.rs`).
    load: load::Load,
}

impl Squad {
    /// Ends a tick's load timing as `tick_once` does (tests).
    #[cfg(test)]
    pub(crate) fn time_tick(&mut self, config: &Config, world: &World, now: u64) {
        self.tick_done(config, world, now, std::time::Instant::now());
    }
    /// Ticks timed in the current minute (tests).
    #[cfg(test)]
    pub(crate) fn timed_ticks(&self) -> u64 {
        self.load.ticks()
    }
    /// Natural bots killed so far by monster, rare boss and other (tests).
    #[cfg(test)]
    pub(crate) fn killed_by(&self) -> [u64; 3] {
        self.load.deaths_total()
    }
    /// The minute lines written so far (tests print them).
    #[cfg(test)]
    pub(crate) fn load_lines(&self) -> &[String] {
        &self.load.lines
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.present()
    }
    #[cfg(test)]
    pub(crate) fn do_not_drink(&mut self) {
        for b in &mut self.brains {
            b.supplies.drink_at = u64::MAX;
        }
    }
    #[cfg(test)]
    pub(crate) fn check_pursuit(&mut self, config: &Config, mob: &MobView) {
        let b = &mut self.brains[0];
        b.engage(&config.settings, mob.id, 1);
        config.miss_first.store(true, Ordering::Relaxed);
        assert!(b.approach(config, mob, 1.8, 1));
        assert!(!b.path.is_empty());
        assert!(!config.miss_first.load(Ordering::Relaxed));
        b.engage(&config.settings, mob.id, 29_999);
        let mut claims = HashMap::from([(mob.id, 1)]);
        let mut acts = Acts {
            out: &mut Vec::new(),
            strikes: &mut Vec::new(),
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut Default::default(),
            counters: &mut Default::default(),
        };
        b.fight(config, &[mob], &mut claims, mob.id, 30_001, 10.0, &mut acts);
        assert_eq!(claims[&mob.id], 0);
        assert_eq!(b.avoid, Some((mob.id, 30_001 + AVOID_MS)));
        b.engage(&config.settings, mob.id, 60_000);
        b.fight(config, &[], &mut claims, mob.id, 90_500, 10.0, &mut acts);
        assert_eq!(acts.counters.stall_recoveries, 1);
        assert!(b.supplies.pursuit.is_none());
    }
    #[cfg(test)]
    pub(crate) fn sample_elemental_eight(&self, config: &Config, hub: &mut Hub, catalog: &Catalog) {
        // Name collisions in parallel tests change how far the roster RNG
        // advances. Exercise real gear rolls over a fixed span of gear seeds.
        for b in self.brains.iter().filter(|b| b.level > 40) {
            let session = &mut hub.hunters.get_mut(&b.id).unwrap().session;
            let original = session.clone();
            for seed in 1..=128 {
                dress_seeded(config, catalog, session, b.job, &b.spec, seed).unwrap();
                if [6, 8]
                    .iter()
                    .any(|&slot| session.equipment[slot].id % 1000 == 48)
                {
                    return;
                }
            }
            *session = original;
        }
        panic!("no hunter could equip an elemental +8");
    }
    #[cfg(test)]
    pub(crate) fn wake(&mut self) {
        for brain in &mut self.brains {
            if let State::Idle { until } = &mut brain.state {
                *until = 0;
            }
        }
    }
    /// Marks spots as standing near a rare boss (tests).
    #[cfg(test)]
    pub(crate) fn boss_marks_for_test(&mut self, areas: &[usize]) {
        self.boss_areas = areas.iter().map(|&a| (a, u64::MAX)).collect();
    }
    /// Sends a hunter to town (tests): it no longer counts as hunting.
    #[cfg(test)]
    pub(crate) fn visit_town_for_test(&mut self, index: usize) {
        self.brains[index].plan = Plan::Visit(None);
    }
    /// Makes a hunter stand still, alive (tests).
    #[cfg(test)]
    pub(crate) fn stand_for_test(&mut self, index: usize) {
        let b = &mut self.brains[index];
        b.hp = b.max_hp;
        b.state = State::Idle { until: u64::MAX };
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
    pub(crate) fn choose_target_for_test(
        &mut self,
        config: &Config,
        id: u16,
        mob: &MobView,
        now: u64,
    ) -> bool {
        let views = self.party_views();
        let b = &mut self.brains[Self::slot(id)];
        b.level = mob.level;
        b.zone = mob.zone;
        b.area = config
            .areas
            .iter()
            .position(|a| a.zone == mob.zone && a.protos.contains(&mob.prototype))
            .unwrap();
        b.hp = b.max_hp;
        b.x = f32::from(mob.x);
        b.z = f32::from(mob.z);
        b.plan = Plan::Hunt;
        b.state = State::Idle { until: now };
        b.safe_area = usize::MAX;
        b.anchor = None;
        b.choose(
            config,
            &[mob],
            &mut HashMap::new(),
            now,
            b.party.and_then(|p| views.get(&p)),
        );
        matches!(b.state, State::Fight { .. })
    }

    /// A hit from `mob` on a bot in the given standing state (tests):
    /// whether it fights back.
    #[cfg(test)]
    pub(crate) fn fight_back_for_test(
        &mut self,
        config: &Config,
        id: u16,
        mob: &MobView,
        walking: bool,
        now: u64,
    ) -> bool {
        let b = &mut self.brains[Self::slot(id)];
        b.zone = mob.zone;
        b.hp = b.max_hp;
        b.x = f32::from(mob.x);
        b.z = f32::from(mob.z);
        b.plan = Plan::Hunt;
        b.anchor = None;
        b.state = if walking {
            State::Walk
        } else {
            State::Idle {
                until: now + 60_000,
            }
        };
        b.fight_back(config, std::slice::from_ref(mob), mob.id, now, false, None);
        matches!(b.state, State::Fight { mob: m } if m == mob.id)
    }

    /// The longest and shortest wait of 400 "ready" pauses (after a kill, a
    /// rest or arriving at the spot), in ms (tests).
    #[cfg(test)]
    pub(crate) fn ready_pause_range(&mut self, config: &Config) -> (u64, u64) {
        let (mut lo, mut hi) = (u64::MAX, 0);
        for _ in 0..400 {
            self.brains[0].pause(config, 0, true);
            if let State::Idle { until } = self.brains[0].state {
                lo = lo.min(until);
                hi = hi.max(until);
            }
        }
        (lo, hi)
    }
    /// The monsters the hunters fight, one entry per fighter (tests).
    #[cfg(test)]
    pub(crate) fn fight_targets(&self) -> Vec<u16> {
        self.brains
            .iter()
            .filter_map(|b| b.fighting_mob())
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn fight_targets_of(&self, id: u16) -> Option<u16> {
        self.brains[Self::slot(id)].fighting_mob()
    }
    /// Makes a hunter fight `mob` at once, whatever it did (tests).
    #[cfg(test)]
    pub(crate) fn set_fight_for_test(&mut self, config: &Config, id: u16, mob: u16, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.engage(&config.settings, mob, now);
    }
    /// A hit from `attacker` on a bot standing in a party whose focus is
    /// `focus`: the monster it fights afterwards (tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fight_back_focus_for_test(
        &mut self,
        config: &Config,
        id: u16,
        view: &[MobView],
        attacker: u16,
        focus: Option<u16>,
        now: u64,
        hp_percent: u16,
        avoid: Option<u16>,
        resting: bool,
    ) -> Option<u16> {
        let b = &mut self.brains[Self::slot(id)];
        let m = view.iter().find(|m| m.id == attacker).unwrap();
        b.zone = m.zone;
        b.level = m.level;
        b.area = config
            .areas
            .iter()
            .position(|a| a.zone == m.zone && a.protos.contains(&m.prototype))
            .unwrap();
        b.safe_area = usize::MAX;
        b.hp = (u32::from(b.max_hp) * u32::from(hp_percent) / 100) as u16;
        b.x = f32::from(m.x);
        b.z = f32::from(m.z);
        b.plan = Plan::Hunt;
        b.anchor = None;
        b.avoid = avoid.map(|id| (id, now + 60_000));
        b.state = if resting {
            State::Rest
        } else {
            State::Idle {
                until: now + 60_000,
            }
        };
        b.fight_back(config, view, attacker, now, false, focus);
        b.fighting_mob()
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

#[cfg(test)]
pub(crate) fn is_bow_for_test(catalog: &Catalog, id: u32) -> bool {
    is_bow(catalog, id)
}

fn is_bow(catalog: &Catalog, id: u32) -> bool {
    catalog
        .item(id)
        .is_some_and(|(row, _)| matches!(combat::integer(row, 10), 70 | 71))
}

/// Whether the item is a mage's staff. (They name no class, so the equipment
/// rules alone let anybody hold one whose INT they meet; the king's one-handed
/// sceptre is no mage's staff.)
fn is_staff(catalog: &Catalog, id: u32) -> bool {
    catalog
        .item(id)
        .is_some_and(|(row, _)| combat::integer(row, 10) == 110)
        && catalog.two_handed(id)
}

impl Config {
    /// Gear tier of a job (and specialisation) at a level.
    fn gear_row(&self, job: u8, spec: &str, level: u8) -> Option<&Gear> {
        // The gear tiers end at 75; the last holds for the levels above.
        let level = level.min(GEAR_TOP);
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
    // Roll after dressing so the armour and the simulation RNG stay unchanged.
    // Older hunters sometimes carry a glowing +8. Keep the plain weapon if
    // its elemental counterpart is missing or beyond the character's stats.
    let elemental = level >= 20 && rng.range(1, 3) <= if level > 40 { 2 } else { 1 };
    let glowing = elemental && level > 40 && rng.range(1, 6) == 1;
    for (slot, mut item) in items {
        if elemental && matches!(slot, 6 | 8) {
            let grade = (item.id % 1000).min(8) as u8;
            if let Some(weapon) = [if glowing { 8 } else { grade }, grade]
                .into_iter()
                .filter_map(|p| bots::elemental_weapon(catalog, item.id, p))
                .find(|w| catalog.eligible(w.id, &session.character, level).is_ok())
            {
                item = weapon;
            }
        }
        session.equipment[slot] = item;
    }
    Ok(())
}

/// Who a hunter is: everything that survives a restart (the roster row).
#[derive(Clone, Debug)]
pub(crate) struct Identity {
    pub name: String,
    pub nation: u8,
    pub race: u8,
    pub job: u8,
    pub spec: String,
    pub face: u8,
    pub hair: u8,
    pub level: u8,
    pub xp: u64,
    /// Seed of the gear: the same seed and gear tier always give the same look.
    pub seed: u64,
    pub zone: u8,
    /// Name of the hunting area (empty when none).
    pub area: String,
    /// Last position in metres.
    pub x: f32,
    pub z: f32,
    /// Earliest time this hunter logs in again (ms), when logged out.
    pub next_login: u64,
    /// End of the login session (ms), when logged in.
    pub session_end: u64,
    /// First login (ms) for the length of the hunter's life.
    pub born: u64,
    /// Saved as logged in (it resumes where it stood).
    pub resume: bool,
    /// Differs from the saved row.
    pub dirty: bool,
    /// Natural bots: Noah, bag, worn items and play budget.
    pub nat: Option<Box<NatData>>,
}

/// A pick of the gear tier and plus bracket of a hunter: when it changes the
/// hunter is dressed again.
fn gear_key(config: &Config, job: u8, spec: &str, level: u8) -> u64 {
    let level = level.min(GEAR_TOP);
    let find = |spec: &str| {
        config
            .gear
            .iter()
            .position(|g| {
                g.job == job && g.spec == spec && g.level[0] <= level && level <= g.level[1]
            })
            .map_or(0xFFFFF, |i| i as u64)
    };
    let plain = find("");
    let special = if spec.is_empty() { 0xFFFFF } else { find(spec) };
    let bracket = match level {
        0..=19 => 0,
        20..=40 => 1,
        _ => 2,
    };
    let stage = u64::from(class_for(1, job, level) % 100);
    plain << 40 | special << 20 | bracket << 8 | stage
}

/// Dresses `session` for its level by the gear seed and tier. Returns the
/// specialisation worn (an archer without a fitting bow becomes an assassin).
fn dress_seeded(
    config: &Config,
    catalog: &Catalog,
    session: &mut Session,
    job: u8,
    spec: &str,
    seed: u64,
) -> anyhow::Result<String> {
    let level = session.progress.level;
    let mut spec = spec.to_owned();
    let mut rng =
        Rng::new(seed ^ gear_key(config, job, &spec, level).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    if spec == "archer" {
        let worn = dress(config, catalog, session, 2, "archer", level, &mut rng).is_ok()
            && (is_bow(catalog, session.equipment[8].id)
                || is_bow(catalog, session.equipment[6].id));
        if worn {
            return Ok(spec);
        }
        spec = "assassin".into();
    }
    dress(config, catalog, session, job, "", level, &mut rng)?;
    Ok(spec)
}

/// Stat points a hunter of `level` has spent.
fn points_for(level: u8) -> u32 {
    10 + 3 * (u32::from(level) - 1) + 2 * u32::from(level.saturating_sub(59))
}

/// Skills a hunter of this job, specialisation and level carries: the
/// highest attacks, then (priests) the best heals. The ids follow the class.
fn carry_skills(
    config: &Config,
    job: u8,
    spec: &str,
    level: u8,
    nation: u8,
    rng: &mut Rng,
) -> (Vec<Skill>, Vec<Skill>) {
    let s = &config.settings;
    let class = class_for(nation, job, level);
    let pick = |heal: bool| -> Vec<&SkillRule> {
        let mut rules: Vec<&SkillRule> = config
            .skills
            .iter()
            .filter(|r| {
                r.job == job
                    && r.heal == heal
                    && (r.spec.is_empty() || r.spec == spec)
                    && u16::from(level) >= r.level
            })
            .collect();
        rules.sort_by_key(|r| std::cmp::Reverse(r.level));
        rules
    };
    let make = |rules: &[&SkillRule]| -> Vec<Skill> {
        rules
            .iter()
            .filter_map(|r| {
                let id = u32::from(class) * 1000 + r.n;
                config.info.get(&id).map(|&info| Skill {
                    id,
                    info,
                    ready_at: 0,
                })
            })
            .collect()
    };
    let mut attacks = pick(false);
    let [lo, hi] = s.skills_per_hunter;
    attacks.truncate(rng.range(u64::from(lo), u64::from(hi)) as usize);
    let mut heals = pick(true);
    heals.truncate(2);
    (make(&attacks), make(&heals))
}

/// Where a hunter stands when it appears.
enum Place<'a> {
    /// Near the town start of its route, away from the spots in `taken`.
    Town(&'a mut Vec<(f32, f32)>),
    /// At the saved position when it is walkable, else near the town start.
    Saved,
}

/// Rolls a new hunter for an area: look, race, job, level and gear seed.
#[allow(clippy::too_many_arguments)]
fn create_identity(
    config: &Config,
    creation: &CreationRules,
    area_index: usize,
    nation: u8,
    name: String,
    level: Option<u8>,
    now: u64,
    rng: &mut Rng,
) -> anyhow::Result<Identity> {
    let s = &config.settings;
    let area = &config.areas[area_index];
    let looks: Vec<&Look> = config.looks.iter().filter(|l| l.nation == nation).collect();
    let look =
        weighted_look(&looks, rng).ok_or_else(|| anyhow::anyhow!("no look for nation {nation}"))?;
    // A new hunter never starts at the cap (it would retire at once), and a
    // Moradon one starts below the level at which Moradon is left.
    let top = if area.zone == 21 {
        s.moradon_leave_level
    } else {
        s.max_level
    }
    .saturating_sub(1)
    .max(1);
    let level = level.unwrap_or_else(|| {
        let hi = area.level[1].min(top);
        let lo = area.level[0].min(hi);
        rng.range(u64::from(lo), u64::from(hi)) as u8
    });
    anyhow::ensure!(
        creation
            .base_stats(look.race, class_for(nation, look.job, level))
            .is_some(),
        "no creation stats for race {}",
        look.race
    );
    let specs: &[&str] = match look.job {
        1 => &[""],
        2 => &["archer", "assassin"],
        3 => &["fire", "ice", "lightning"],
        _ => &["smite", "wrath"],
    };
    let spec = (*rng.pick(specs).unwrap_or(&"")).to_owned();
    let threshold = config
        .thresholds
        .get(usize::from(level))
        .copied()
        .unwrap_or(0);
    let [lo, hi] = s.session_minutes;
    Ok(Identity {
        name,
        nation,
        race: look.race,
        job: look.job,
        spec,
        face: rng.range(0, 2) as u8,
        hair: rng.range(0, 2) as u8,
        level,
        xp: if threshold > 0 {
            rng.range(0, threshold * 6 / 10)
        } else {
            0
        },
        seed: rng.next(),
        zone: area.zone,
        area: area.name.clone(),
        x: area.x,
        z: area.z,
        next_login: 0,
        session_end: now + rng.range(lo, hi) * 60_000,
        born: now,
        resume: false,
        dirty: true,
        nat: None,
    })
}

/// Builds the mirror session and behaviour state of a hunter from its identity.
#[allow(clippy::too_many_arguments)]
fn realize(
    config: &Config,
    catalog: &Catalog,
    creation: &CreationRules,
    ident: &Identity,
    area_index: usize,
    id: u16,
    place: Place,
    now: u64,
    rng: &mut Rng,
) -> anyhow::Result<(Session, Brain)> {
    let s = &config.settings;
    let area = &config.areas[area_index];
    let (nation, level, job) = (ident.nation, ident.level, ident.job);
    let class = class_for(nation, job, level);
    let base = creation.base_stats(ident.race, class).ok_or_else(|| {
        anyhow::anyhow!("no creation stats for race {} class {class}", ident.race)
    })?;
    let weights = s.stat_weights[&job.to_string()];
    let character = Character {
        slot: 0,
        name: ident.name.clone(),
        race: ident.race,
        class,
        face: ident.face,
        hair: ident.hair,
        stats: if ident.nat.is_some() {
            builds::stats(base, job, level)
        } else {
            allocate(base, weights, points_for(level))
        },
    };
    // A natural bot spends real points and wears only what its stats allow.
    let mut natural_data = ident.nat.clone();
    if let Some(nat) = natural_data.as_mut() {
        nat.gear = builds::GearPref::for_bot(job, ident.seed)
            .with_spec(&ident.spec)
            .with_base(base)
            .at_level(level);
        nat.strip_ineligible(catalog, &character, level);
    }
    let mut session = Session::with_id(character, id);
    session.entered = true;
    session.progress.level = level;
    if ident.nat.is_some() {
        session.progress.points = builds::skill_points(job, &ident.spec, level, ident.seed);
    }
    let spec = match natural_data.as_deref() {
        // A natural bot wears and carries what it owns, nothing invented.
        Some(nat) => {
            session.equipment = nat.equip;
            session.inventory = nat.bag;
            session.coins = nat.coins;
            ident.spec.clone()
        }
        None => dress_seeded(config, catalog, &mut session, job, &ident.spec, ident.seed)?,
    };
    let stats = catalog.calculate(&session.character, &session.progress, &session.equipment)?;
    session.skills.set_limits(stats.hp.max(50), stats.mp);
    session.skills.hp = session.skills.max_hp;
    session.max_exp = config
        .thresholds
        .get(usize::from(level))
        .map_or(0, |&t| t as u32);
    session.rewards.experience = ident.xp.min(u64::from(u32::MAX)) as u32;
    let route = config
        .route(area.zone, nation)
        .ok_or_else(|| anyhow::anyhow!("no route for zone {} nation {nation}", area.zone))?;
    let (mx, mz) = match place {
        Place::Town(taken) => free_spot(config, route, taken, rng),
        Place::Saved => {
            let saved = (ident.x, ident.z);
            if ident.zone == area.zone && config.terrain.walkable(area.zone, saved.0, saved.1) {
                saved
            } else {
                free_spot(config, route, &mut Vec::new(), rng)
            }
        }
    };
    let (x, z) = (metres(mx), metres(mz));
    let y = config.height_dm(area.zone, x, z);
    session.position = Position {
        zone: area.zone,
        x: x as u16,
        z: z as u16,
        y,
    };
    // A natural rogue of the archer build shoots only with a bow worn.
    let fighting = match ident.nat.as_deref() {
        Some(nat) => natural::effective_spec(catalog, nat, job, &spec),
        None => spec.clone(),
    };
    let role = role_of(job, &fighting);
    let gear = gear_key(config, job, &spec, level);
    let (mut skills, mut heals) = carry_skills(config, job, &fighting, level, nation, rng);
    let mut malice = None;
    let mut power = None;
    let mut instant = None;
    let mut group_heals = Vec::new();
    let mut area_spells = Vec::new();
    if ident.nat.is_some() {
        let kit = builds::kit(
            config,
            class,
            level,
            &session.progress.points,
            role == Role::Archer,
            job,
        );
        skills = kit.attacks;
        heals = kit.heals;
        malice = kit.malice;
        power = kit.power;
        instant = kit.instant;
        group_heals = kit.group_heals;
        area_spells = kit.area;
    }
    let [lo, hi] = s.area_minutes;
    let brain = Brain {
        supplies: support::Supplies::new(session.skills.max_mana),
        id,
        area: area_index,
        job,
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
        name: ident.name.clone(),
        race: ident.race,
        spec,
        face: ident.face,
        hair: ident.hair,
        seed: ident.seed,
        born: ident.born,
        xp: ident.xp,
        xp_frac: 0.0,
        plan: Plan::Hunt,
        retire: false,
        parked: false,
        fallback_area: false,
        quest_stay: false,
        done: None,
        area_until: now + rng.range(lo, hi) * 60_000,
        session_end: ident.session_end.max(now + 60_000),
        party: None,
        party_cd: 0,
        gather_cd: 0,
        room_until: 0,
        anchor: None,
        back: None,
        hold_since: None,
        follow_at: None,
        waited: 0,
        heals,
        group_heals,
        area_spells,
        area_cast: None,
        steps_back: false,
        disguise: None,
        form_given: false,
        step_plan_at: 0,
        instant,
        instant_at: 0,
        instant_until: 0,
        heal: None,
        next_heal: 0,
        gate_hop: None,
        left_claims: false,
        gate_off_until: 0,
        gate_warps: 0,
        gate_coins: 0,
        wolf_paid: None,
        hunt_empty_since: None,
        beat_until: 0,
        party_wait: None,
        beside: false,
        party_release: None,
        party_entered: None,
        hold_until: 0,
        boss_left: None,
        hurt_by: None,
        died_to: None,
        hunt_avoid_area: None,
        barred: None,
        yield_retry: 0,
        last_attack_skill: None,
        malice_target: None,
        gear,
        row_dirty: true,
        leveled: false,
        nat: natural_data,
        malice,
        power,
        power_at: 0,
        power_until: 0,
        power_zone: 0,
        points: session.progress.points,
        malice_at: 0,
        transfer_to: 0,
        after: None,
        transfer_cd: 0,
        refit: false,
        sell_requested: false,
        sold_at_exit: false,
        clerk_due: false,
        stall_open: false,
        stall_flushed: false,
        stall_pick: false,
        stall_restore: false,
        stall_trip: false,
        quest_check: 0,
        eslant_check: 0,
        quest_eval: 0,
        huntable: None,
        huntable_at: 0,
        party_focus: Vec::new(),
        gear_due: None,
        anvil_due: false,
        rest_visit: false,
        anvil_backoff: 0,
        anvil_walk: false,
        stall_walk: false,
        stall_goal: None,
        summon_cd: 0,
        raid: None,
        war: None,
        gear_check: 0,
        clan: 0,
        trade_at: 0,
        supply_check: 0,
        bag_check: 0,
        charisma: u16::from(session.character.stats[4]),
        safe: Vec::new(),
        safe_area: 0,
        zone_check: 0,
        path_wait_at: 0,
        walk_tag: 0,
        walking_for: 0,
        field_visit: false,
        party_command: true,
        party_rest: false,
        town_idle_since: 0,
        town_idle_logged: false,
        trip_member: false,
        catch_goal: None,
        walk_end: None,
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

/// Creates the hunters and their mirrors: saved hunters first (they keep
/// their names, levels and gear), new ones for what is missing. Names of
/// characters are avoided; every hunter name is reserved.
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
    initialize_roster(db)?;
    let mut names: HashSet<String> = db
        .prepare("SELECT name FROM lobby_characters")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let (rows, dropped) = life::load_roster(db, config, creation, &names);
    for row in &rows {
        names.insert(row.name.to_ascii_lowercase());
        reserve(&row.name);
    }
    let nat_bench = natural::load(db, config, creation, &names)?;
    // Which bots were online is read (`Identity::resume`); from now on the
    // flag says who is in the world, set again as each one logs in, so the
    // admin tool never lists a bot that has not come back (yet).
    for table in ["natural_bots", "hunt_bots"] {
        if let Err(error) = db.execute(&format!("UPDATE {table} SET online=0 WHERE online<>0"), [])
        {
            tracing::warn!(%error, table, "saved online flags not cleared");
        }
    }
    db.execute("DELETE FROM natural_bot_away", [])?;
    for row in &nat_bench {
        names.insert(row.name.to_ascii_lowercase());
        reserve(&row.name);
    }
    hub.bot_points.load(db)?;
    let mut squad = Squad {
        brains: (0..HUNTER_MAX + bots::NATURAL_MAX)
            .map(|i| Brain::vacant(HUNTER_FIRST + i as u16))
            .collect(),
        last: now,
        turn: 0,
        bench: rows,
        parties: BTreeMap::new(),
        focus_prev: HashMap::new(),
        next_party: 1,
        next_manage: now + 5_000,
        next_save: now + config.settings.save_seconds * 1000,
        next_nat_save: now + 15_000,
        next_gather: 0,
        deleted: dropped,
        forget: Vec::new(),
        purge: Vec::new(),
        urgent: false,
        upgrade_notices: Vec::new(),
        item_log: Vec::new(),
        names,
        rng: Rng::new(seed),
        counters: Counters::default(),
        nat_bench,
        nat_allowed: HashSet::new(),
        profiles: HashMap::new(),
        next_profiles: 0,
        riches: veterans::Riches::default(),
        next_boss_scan: 0,
        boss_areas: Vec::new(),
        raids: raids::Raids::default(),
        war: war::War::default(),
        fields: fields::Fields::default(),
        temple: temple::Temple::default(),
        talk: talk::Talk::default(),
        mages: mages::MageParties::default(),
        pick: std::sync::atomic::AtomicU64::new(seed ^ 0x9E37_79B9_7F4A_7C15),
        regroups: Vec::new(),
        nat_exp: 100,
        dt_ms: 0,
        next_trade: 0,
        next_economy: 0,
        clans: clanning::Book::default(),
        held: HashSet::new(),
        humans: humans::Favours::default(),
        claims: claims::Claims::default(),
        barred_marked: false,
        load: load::Load::default(),
    };
    let deps = Deps {
        catalog,
        creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: None,
    };
    for (id, mut session) in squad.fill(config, &deps, now) {
        hub.bot_points.mark(&mut session);
        hub.hunters.insert(id, Hunter { session });
    }
    squad.counters.logins = 0;
    squad.form_parties(config, now);
    squad.sync_leaders(hub);
    hub.refresh_views();
    Ok(squad)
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
    reserved: &'a mut support::Reservations,
    counters: &'a mut Counters,
    out: &'a mut Vec<Out>,
    strikes: &'a mut Vec<BotStrike>,
    /// Malice casts of natural priests: (priest, monster, curse, where it stands).
    curses: &'a mut Vec<(u16, u16, crate::monsters::Curse, Position)>,
    /// Hunters whose strike this tick belongs to a skill.
    skill_hits: &'a mut HashSet<u16>,
    /// Heals that landed: (hunter healed, health restored).
    heals: &'a mut Vec<(u16, u32)>,
    buffs: &'a mut Vec<support::Grant>,
}

impl Brain {
    /// Admin `summon`: the bot appears at `to` (its party left, unless a
    /// player holds the party) and picks a spot of that zone at once.
    fn admin_summon_brain(&mut self, config: &Config, to: Position, now: u64) {
        self.interrupt(now);
        self.zone = to.zone;
        self.put(config, f32::from(to.x), f32::from(to.z));
        self.respawned = true;
        self.dirty = true;
        self.row_dirty = true;
        self.plan = Plan::Hunt;
        // Earlier travel plans end here, and it stays in this zone a while.
        self.after = None;
        self.stall_trip = false;
        self.rest_visit = false;
        self.back = None;
        self.trip_member = false;
        self.transfer_cd = now + natural::ZONE_STAY_MINUTES * 60_000;
        // A minute where it was brought before it thinks of its spot.
        self.state = State::Idle {
            until: now + 60_000,
        };
        self.area_until = now + 60_000;
    }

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

    /// The monster this hunter fights, if any.
    #[cfg(test)]
    pub(super) fn fighting_mob(&self) -> Option<u16> {
        match self.state {
            State::Fight { mob } => Some(mob),
            _ => None,
        }
    }

    /// Whether this party member can take the party's focus `m` now: in
    /// reach, not avoided, a way leads there and it is an eligible target
    /// (the checks of `choose`, without the claim limit).
    fn can_take_focus(&self, config: &Config, m: &MobView, now: u64) -> bool {
        m.hp > 0
            && m.zone == self.zone
            && (f32::from(m.x) - self.x).hypot(f32::from(m.z) - self.z)
                <= if self.raid_boss() == Some(m.id) {
                    raids::BOSS_REACH
                } else {
                    FOCUS_REACH
                }
            && self
                .avoid
                .is_none_or(|(id, until)| id != m.id || now >= until)
            && config.terrain.connected(
                self.zone,
                self.at(),
                (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0),
            )
            && self.eligible(config, m, &HashMap::new(), u8::MAX)
    }

    /// Turns to a monster: a side and distance of its own, then the swings.
    /// Whether it is a natural archer with a skill of three or five arrows.
    fn volley_archer(&self) -> bool {
        self.natural() && self.role == Role::Archer && builds::has_volley(&self.skills)
    }

    fn engage(&mut self, s: &Settings, mob: u16, now: u64) {
        self.angle = self.rng.range(0, 6283) as f32 / 1000.0;
        self.stand = match self.role {
            Role::Melee => 0.0,
            Role::Archer if self.volley_archer() => self.pick_range(builds::OPENING_RANGE_M),
            Role::Archer => self.pick_range(s.archer_reach_m),
            Role::Caster => self.pick_range(s.caster_reach_m),
        };
        if self.supplies.pursuit.is_none_or(|(id, _)| id != mob) {
            self.supplies.pursuit = Some((mob, now));
        }
        self.state = State::Fight { mob };
        self.next_swing = now + 300;
        self.chase_at = None;
        self.waited = 0;
        self.party_wait = None;
        self.beside = false;
    }

    /// Forgets the party wait and its release (death, a new plan, leaving the
    /// party).
    pub(super) fn forget_party_wait(&mut self) {
        self.party_wait = None;
        self.party_release = None;
        self.party_entered = None;
    }

    /// Whether more than half of a party stands at the bot's spot: the natural
    /// parties start a fight together instead of arriving one by one. Only
    /// members that are alive and hunting count (one in town or dead is no
    /// reason to wait). A party that already fights counts as gathered. Solo
    /// bots and player parties are never held, and a party that has waited
    /// `PARTY_WAIT_MS` at this spot hunts on until its spot or its members
    /// change (it does not wait again after every fight).
    fn party_gathered(
        &mut self,
        config: &Config,
        info: Option<&life::PartyInfo>,
        now: u64,
    ) -> bool {
        let party = self.party.unwrap_or(0);
        let Some(info) = info.filter(|i| {
            self.party.is_some()
                && self.natural()
                && self.anchor.is_none()
                && i.members.len() > 1
                && !i.human_fighter
        }) else {
            self.forget_party_wait();
            return true;
        };
        let key = (self.area, party);
        if self.party_release.is_some_and(|r| r != key) {
            self.party_release = None;
        }
        if self.party_wait.is_some_and(|(_, a, p)| (a, p) != key) {
            self.party_wait = None;
        }
        if self.party_entered.is_some_and(|e| e != key) {
            self.party_entered = None;
        }
        if self.party_release == Some(key) {
            return true;
        }
        let area = &config.areas[self.area];
        let reach = metres(area.radius + EDGE_M + SPOT_MARGIN_M);
        let there = |m: &life::Ally| (m.x - metres(area.x)).hypot(m.z - metres(area.z)) <= reach;
        let entered = self.party_entered == Some(key);
        let active: Vec<&life::Ally> = info
            .members
            .iter()
            .filter(|m| m.alive && m.zone == self.zone && (m.hunting || (m.coming && !entered)))
            .collect();
        let present = active.iter().filter(|m| there(m)).count();
        // Nobody goes in before the priest is there (owner rule).
        let healer = entered
            || self.job == 4
            || !active.iter().any(|m| m.job == 4)
            || active.iter().any(|m| m.job == 4 && there(m));
        if (present * 2 > active.len() && healer)
            || active.iter().any(|m| m.fighting.is_some() && there(m))
        {
            self.party_wait = None;
            self.party_entered = Some(key);
            return true;
        }
        let (since, _, _) = *self.party_wait.get_or_insert((now, key.0, key.1));
        if now.saturating_sub(since) >= PARTY_WAIT_MS {
            self.party_wait = None;
            self.party_release = Some(key);
            return true;
        }
        false
    }

    /// Waits with its party at the edge of the spot, not in it (owner rule):
    /// true while it may not go in. It stops on its way in at the edge or
    /// before a monster there; one that stands among them walks out.
    fn edge_wait(
        &mut self,
        config: &Config,
        info: Option<&life::PartyInfo>,
        view: &[&MobView],
        now: u64,
    ) -> bool {
        if !self.natural()
            || self.plan != Plan::Hunt
            || self.anchor.is_some()
            || self.anvil_walk
            || self.raid.is_some()
            || info.is_none_or(|i| i.mages.is_some())
        {
            return false;
        }
        if self.support_priest(info) {
            // On its way to the spot it stops at the first fighter it meets
            // and stays with it (`choose`), not walking past into the spot.
            let met = matches!(self.state, State::Walk)
                && self.walk_tag == search::TO_SPOT
                && info.is_some_and(|i| {
                    i.members.iter().any(|m| {
                        m.job != 4
                            && m.alive
                            && m.hunting
                            && m.zone == self.zone
                            && (m.x - self.x).hypot(m.z - self.z) <= metres(30.0)
                    })
                });
            if met {
                self.path.clear();
                self.pause_for(now, 500);
            }
            return met;
        }
        if self.party_entered.is_some() && self.party_entered == self.party.map(|p| (self.area, p))
        {
            return false;
        }
        let area = &config.areas[self.area];
        if self.zone != area.zone {
            return false;
        }
        let middle = (area.x, area.z);
        let off = |p: (f32, f32)| (p.0 - middle.0).hypot(p.1 - middle.1);
        let here = self.at();
        let away = off(here);
        if away > area.radius + EDGE_M {
            return false;
        }
        let clear = |p: (f32, f32)| {
            view.iter().filter(|m| m.hp > 0).all(|m| {
                (f32::from(m.x) / 10.0 - p.0).hypot(f32::from(m.z) / 10.0 - p.1) >= EDGE_CLEAR_M
            })
        };
        if matches!(self.state, State::Walk) && clear(here) && away > area.radius + SPOT_MARGIN_M {
            // (On its way out to the edge, or still far enough on its way in.)
            if self.party_wait.is_none() || self.walk_tag == search::EDGE {
                return false;
            }
        }
        if self.party_gathered(config, info, now) {
            return false;
        }
        if matches!(self.state, State::Walk) && self.walk_tag == search::EDGE {
            return false;
        }
        self.path.clear();
        self.pause_for(now, 1_000);
        self.hold_until = now + 1_000;
        if clear(here) {
            return true;
        }
        // The nearest free place round the spot.
        let mut places: Vec<(f32, f32)> = (0..16)
            .map(|n| n as f32 * std::f32::consts::TAU / 16.0)
            .map(|a| {
                let ring = area.radius + EDGE_M - 6.0;
                (middle.0 + a.cos() * ring, middle.1 + a.sin() * ring)
            })
            .filter(|&p| {
                clear(p)
                    && config.terrain.walkable(self.zone, p.0, p.1)
                    && config.terrain.connected(self.zone, here, p)
            })
            .collect();
        let from = |p: &(f32, f32)| (p.0 - here.0).hypot(p.1 - here.1);
        places.sort_by(|a, b| from(a).total_cmp(&from(b)));
        if let Some(&place) = places.first()
            && from(&place) > 2.0
            && let Found::Path(leg) = config.find_path(self.zone, here, place, 2_500)
        {
            self.walk_tag = search::EDGE;
            self.set_path(&leg);
            self.state = State::Walk;
            self.packet_due = true;
        }
        true
    }

    /// What it fights after waiting so long at the edge, and whether it still
    /// waits for its party.
    #[cfg(test)]
    fn beside_for_test(
        &mut self,
        config: &Config,
        view: &[&MobView],
        waited: u64,
        now: u64,
    ) -> (Option<u16>, bool) {
        self.pause_for(now, 0);
        self.beside = false;
        self.party_wait = Some((now - waited, 1, 0));
        self.hunt_beside(config, view, &mut HashMap::new(), None, now);
        let mob = match self.state {
            State::Fight { mob } => Some(mob),
            _ => None,
        };
        (
            mob,
            self.party_wait.is_some() && self.beside == mob.is_some(),
        )
    }

    /// While it waits for its party it takes on ordinary monsters near it that
    /// are outside the spot, no stronger than itself, one nobody else has.
    fn hunt_beside(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        info: Option<&life::PartyInfo>,
        now: u64,
    ) {
        let Some((since, _, _)) = self.party_wait else {
            return;
        };
        let area = &config.areas[self.area];
        let s = &config.settings;
        if now < since + BESIDE_AFTER_MS
            || self.support_priest(info)
            || !matches!(self.state, State::Idle { .. })
            || u32::from(self.hp) * 100 < u32::from(self.max_hp) * 70
            || self.unsupplied(config)
        {
            return;
        }
        let here = self.at();
        let at = |m: &MobView| (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0);
        let far = |m: &MobView| (at(m).0 - here.0).hypot(at(m).1 - here.1);
        let ours = |id: u16| info.is_some_and(|i| i.members.iter().any(|m| m.id == id));
        let target = view
            .iter()
            .filter(|m| m.hp > 0 && m.zone == self.zone && far(m) <= BESIDE_REACH_M)
            .filter(|m| m.respawn_seconds <= s.max_respawn_seconds)
            .filter(|m| m.level <= self.level && m.level.saturating_add(25) >= self.level)
            .filter(|m| (at(m).0 - area.x).hypot(at(m).1 - area.z) > area.radius + SPOT_MARGIN_M)
            .filter(|m| match m.chasing {
                Some(id) => id == self.id || ours(id),
                None => m.hp == m.max_hp && !claims.contains_key(&m.id),
            })
            .filter(|m| self.avoid.is_none_or(|a| now >= a.1 || a.0 != m.id))
            .filter(|m| !self.barred_mob(m))
            .filter(|m| {
                config.terrain.walkable(self.zone, at(m).0, at(m).1)
                    && config.terrain.connected(self.zone, here, at(m))
            })
            .min_by(|a, b| far(a).total_cmp(&far(b)))
            .map(|m| m.id);
        if let Some(mob) = target {
            *claims.entry(mob).or_default() += 1;
            // (The wait goes on: its party is not there yet.)
            let wait = self.party_wait;
            self.engage(s, mob, now);
            self.party_wait = wait;
            self.beside = true;
        }
    }

    /// A hunter that stands still and is hit fights back. A resting hunter
    /// stands up (else its recovery is cancelled by every hit and it rests
    /// without end). A natural bot also fights back while idle (waiting at its
    /// spot, between fights, waiting for a path, waiting in town) against any
    /// ordinary monster, whatever its level or spot: it hunts it like a
    /// player would, then resumes. A walking or travelling bot keeps walking,
    /// a merchant (stall pending or open) keeps its stall, a supporting priest keeps healing, and
    /// rare bosses (not in the hunt view) are only fought by those sent against
    /// them (`hunt_raids.rs`).
    ///
    /// A party member with a focus target within reach (`FOCUS_REACH`) does
    /// not turn on its attacker: it stays on (or returns to) the party's
    /// focus, and the attacker is fought after the focus dies. Without a
    /// focus the attacker becomes it.
    fn fight_back(
        &mut self,
        config: &Config,
        view: &[MobView],
        mob: u16,
        now: u64,
        support: bool,
        focus: Option<u16>,
    ) {
        if self.hp == 0 {
            return;
        }
        if support {
            // A supporting priest that is hit while resting stands up (to heal
            // on), as every resting hunter did before it fought back.
            if matches!(self.state, State::Rest) {
                self.pause_for(now, 0);
            }
            return;
        }
        let standing = match self.state {
            State::Rest => true,
            // (A merchant on its way to stand, or standing, keeps its stall.)
            State::Idle { .. } => {
                self.natural()
                    && !matches!(self.plan, Plan::Stall(_))
                    && self.nat.as_ref().is_some_and(|n| n.stall.is_none())
            }
            _ => false,
        };
        // A healthy hunting member that can take the focus goes for it (a
        // standing one at once, not through `choose`, which may still hold
        // it); one that cannot (hurt, avoided, ineligible, out of reach, on
        // its way elsewhere) defends itself.
        if self.party.is_some()
            && self.anchor.is_none()
            && self.plan == Plan::Hunt
            && u32::from(self.hp) * 100
                >= u32::from(self.max_hp) * config.settings.rest_below_percent
            && let Some(f) = focus.filter(|&f| {
                f != mob
                    && view
                        .iter()
                        .any(|m| m.id == f && self.can_take_focus(config, m, now))
            })
        {
            if standing {
                self.engage(&config.settings, f, now);
            }
            return;
        }
        if standing
            && view
                .iter()
                .find(|m| m.id == mob && m.hp > 0 && m.zone == self.zone)
                .is_some_and(|m| self.near_anchor(m))
        {
            self.engage(&config.settings, mob, now);
        }
    }

    /// A walkable point inside the area, connected to its anchor (metres).
    fn area_point(&mut self, config: &Config, anchor: (f32, f32)) -> (f32, f32) {
        // The same end for every retry of one walk: a pool search is found
        // again only by its exact ends.
        if let Some((area, at, end)) = self.walk_end
            && area == self.area
            && at == anchor
        {
            return end;
        }
        let end = self.pick_area_point(config, anchor);
        self.walk_end = Some((self.area, anchor, end));
        end
    }

    fn pick_area_point(&mut self, config: &Config, anchor: (f32, f32)) -> (f32, f32) {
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
    /// A hunter on a blocked cell (or cut off from the good ground around it)
    /// walks straight to the nearest good point; the plan resumes after.
    fn rescue(&mut self, config: &Config) -> bool {
        if !config.terrain.has_zone(self.zone) {
            return false;
        }
        let here = self.at();
        let Some(p) = config
            .terrain
            .nearest(self.zone, here.0, here.1, 20.0, 2000)
        else {
            return false;
        };
        if config.terrain.connected(self.zone, here, p) {
            return false;
        }
        self.set_path(&[p]);
        self.state = State::Walk;
        self.packet_due = true;
        true
    }

    fn set_legs(&mut self, waypoints: &[Leg]) {
        // What the walk is for and how far it goes (load measurements).
        let tag = std::mem::take(&mut self.walk_tag);
        self.walking_for = if tag != 0 {
            tag
        } else {
            match self.plan {
                Plan::Hunt | Plan::War => search::TO_SPOT,
                Plan::Visit(_) | Plan::Shelter => search::TOWN,
                Plan::Transfer => search::TRANSFER,
                Plan::Logout => search::LOGOUT,
                Plan::Stall(_) => search::STALL,
            }
        };
        if self.natural() {
            let mut at = self.at();
            let mut metres = 0.0;
            for &(x, z, _) in waypoints {
                metres += (x - at.0).hypot(z - at.1);
                at = (x, z);
            }
            search::walk_started(self.walking_for, metres);
        }
        self.follow_at = None;
        self.walk_end = None;
        self.gate_hop = None;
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
        // The town's facilities (including Moradon's anvil) are farther
        // from the route start than the ordinary 40 m hunting threshold.
        // Return through the town and its trusted exit instead of searching
        // directly across the walls and moat to a distant hunting area.
        let town_radius = if self.natural()
            && self.zone == 21
            && config.terrain.connected(self.zone, here, (330.0, 368.0))
        {
            natural::TOWN_SHOP_RADIUS_M
        } else {
            40.0
        };
        let near_start = route
            .map(|r| config.start_of(r))
            .filter(|s| (s.0 - here.0).hypot(s.1 - here.1) <= town_radius);
        let anchor = cached.last().map_or((area.x, area.z), |&(x, z, _)| (x, z));
        let later = |brain: &mut Self| brain.pause_for(now, config.settings.tick_ms);
        let plain = self.plain_route(config, here, near_start, &cached, anchor);
        // A natural bot takes a travel gate of the zone when the walk to the
        // gate plus the walk from its exit is clearly shorter than the plain
        // walk, or when there is no plain walk at all.
        if self.natural() {
            let direct = match &plain {
                Plain::Legs(w) => Self::legs_length(here, w),
                Plain::Blocked(_) => f32::INFINITY,
                Plain::Later => f32::NAN,
            };
            if !direct.is_nan() {
                let choice = self.gate_choice(config, now, here, anchor, direct, Some(self.area));
                if self.town_first(config, now, near_start, &cached, direct, &choice) {
                    return;
                }
                match choice {
                    gates::Choice::Use(hop) => {
                        if self.walk_to_gate(config, now, hop, near_start.is_some()) {
                            return;
                        }
                    }
                    // The gate looks clearly shorter but the way from its exit
                    // is still being searched: wait for the pool, not walk.
                    gates::Choice::Later => return later(self),
                    gates::Choice::No => {}
                }
            }
        }
        match plain {
            Plain::Later => later(self),
            Plain::Blocked(Stop::Pause) => self.pause(config, now, false),
            Plain::Blocked(Stop::Empty) => {
                // No way found: do not search again at once.
                if self.party.is_none() {
                    self.note_empty_hunt(now);
                }
                self.pause_for(now, 10_000);
            }
            Plain::Legs(waypoints) => {
                self.set_legs(&waypoints);
                self.state = State::Walk;
                self.packet_due = true;
            }
        }
    }

    /// A natural bot on its way to a spot of its own zone takes the town
    /// command first, as a player does, when that beats walking from here:
    /// the walk out from the town start (along the cached route, or by a gate
    /// of the town: `Config::gate_walk_from`) is shorter than the plain walk (by 20 m, and the plain walk is over 100 m), or
    /// the best gate here only warps it to town (owner report: a bot walked
    /// to the Bellua gate to reach Luferson town). Under half HP it rests
    /// first. Then the route is planned again from the town start (which may
    /// take a gate of the town). True when it took the command or rests.
    fn town_first(
        &mut self,
        config: &Config,
        now: u64,
        near_start: Option<(f32, f32)>,
        cached: &[Leg],
        direct: f32,
        choice: &gates::Choice,
    ) -> bool {
        #[cfg(test)]
        if config
            .no_town_first
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return false;
        }
        let area = &config.areas[self.area];
        if near_start.is_some()
            || cached.is_empty()
            || (self.party.is_some() && !self.party_command)
            || !self.town_command_place(config, area.zone)
        {
            return false;
        }
        let Some(route) = config.route(area.zone, self.nation) else {
            return false;
        };
        let start = config.start_of(route);
        let mut from_start = Self::legs_length(start, cached);
        let gate_to_town = match choice {
            // The way from the gate's exit is still being searched.
            gates::Choice::Later => return false,
            gates::Choice::Use(hop) => {
                let w = &config.gates.warps[hop.warp];
                (w.x - start.0).hypot(w.z - start.1) <= 60.0
            }
            _ => false,
        };
        // A gate that does not land in town wins when even its straight
        // walk (here to the gate, its exit to the spot) is not longer.
        let gate_walk = match choice {
            gates::Choice::Use(hop) if !gate_to_town => hop.walk,
            _ => f32::INFINITY,
        };
        // The town's own gate may lead nearer to the spot than any walk.
        let coins = self.nat.as_ref().map_or(0, |n| n.coins);
        let anchor = cached.last().map_or((area.x, area.z), |&(x, z, _)| (x, z));
        let bound = from_start.min(direct - 20.0).min(gate_walk - 20.0);
        if !gate_to_town && direct > 100.0 && now >= self.gate_off_until {
            match config.gate_walk_from(self.nation, coins, start, self.area, anchor, bound) {
                Ok(walk) => from_start = from_start.min(walk),
                // Its way is still being searched: worth the short wait.
                Err(()) => {
                    self.pause_for(now, config.settings.tick_ms);
                    return true;
                }
            }
        }
        if !gate_to_town
            && !(direct > 100.0 && from_start + 20.0 < direct && from_start + 20.0 < gate_walk)
        {
            return false;
        }
        if self.rest_for_town(config, area.zone) {
            return true;
        }
        // A member of the party is under half HP: all heal, then all take
        // the command together (as `go_town`).
        if self.party.is_some() && self.party_rest {
            self.state = State::Rest;
            return true;
        }
        if !self.town_command_allowed(config, area.zone) {
            return false;
        }
        search::town_event(0);
        self.town_return(config, start);
        self.route_path(config, now);
        true
    }

    /// The plain walk to an area's anchor and a point inside it, without a
    /// gate: from the town start along the cached route, or from wherever the
    /// hunter stands back along a cached route and out along the new one.
    fn plain_route(
        &mut self,
        config: &Config,
        here: (f32, f32),
        near_start: Option<(f32, f32)>,
        cached: &[Leg],
        anchor: (f32, f32),
    ) -> Plain {
        let mut waypoints: Vec<Leg> = Vec::new();
        if let Some(start) = near_start {
            let limit = if (start.0 - here.0).hypot(start.1 - here.1) > 40.0 {
                12_000
            } else {
                4_000
            };
            match config.town_legs(self.zone, here, start, limit) {
                life::Back::Legs(legs) => waypoints.extend(legs),
                life::Back::No if config.terrain.has_zone(self.zone) => {
                    return Plain::Blocked(Stop::Pause);
                }
                life::Back::No => {}
                life::Back::Later => return Plain::Later,
            }
            waypoints.extend(cached.iter().copied());
        } else {
            // Away from the town: back along the way of the area the hunter
            // stands in (cached), then out along the way of the new one. A
            // long search over the whole zone stays the last resort.
            let near = config.nearest_area(self.zone, self.nation, here);
            // Close to the target: walk straight there, not back to town and
            // out again along the cached routes.
            let close = (here.0 - anchor.0).hypot(here.1 - anchor.1) <= CLOSE_ANCHOR_M;
            if close && config.terrain.connected(self.zone, here, anchor) {
                match config.find_path(self.zone, here, anchor, 12_000) {
                    Found::Path(leg) => {
                        waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None)));
                        return self.finish_plain(config, anchor, waypoints);
                    }
                    Found::Later => return Plain::Later,
                    Found::Missing => {}
                }
            }
            let back = match near {
                Some(i) if i != self.area => self.legs_back(config, i),
                None => self.legs_back_near(config),
                _ => life::Back::No,
            };
            match back {
                life::Back::Legs(legs) => {
                    waypoints.extend(legs);
                    waypoints.extend(cached.iter().copied());
                }
                life::Back::Later => return Plain::Later,
                life::Back::No => {
                    // Already around the target area, or no area is near.
                    let limit = if near == Some(self.area) {
                        12_000
                    } else {
                        80_000
                    };
                    match config.find_path(self.zone, here, anchor, limit) {
                        Found::Path(leg) => {
                            waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None)))
                        }
                        Found::Missing if config.terrain.has_zone(self.zone) => {
                            return Plain::Blocked(Stop::Empty);
                        }
                        Found::Missing => waypoints.push((anchor.0, anchor.1, None)),
                        Found::Later => return Plain::Later,
                    }
                }
            }
        }
        self.finish_plain(config, anchor, waypoints)
    }

    /// Adds the walk from the anchor to a point inside the area.
    fn finish_plain(
        &mut self,
        config: &Config,
        anchor: (f32, f32),
        mut waypoints: Vec<Leg>,
    ) -> Plain {
        let end = self.area_point(config, anchor);
        match config.find_path(self.zone, anchor, end, 20_000) {
            Found::Path(leg) => waypoints.extend(leg.into_iter().map(|(x, z)| (x, z, None))),
            // The pool is on it: the same walk is asked again next tick and
            // the searches above come back at once.
            Found::Later if config.async_search.load(Ordering::Relaxed) => return Plain::Later,
            // Walking to the anchor is enough. Waiting for a fresh allowance
            // would repeat the searches above, which may spend it again.
            Found::Later | Found::Missing => {}
        }
        Plain::Legs(waypoints)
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
                    self.walk_tag = search::WANDER;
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

    /// Waits a natural while. `ready` (after a kill, a rest, or arriving at the
    /// spot to hunt) is a short, jittered beat of `pause_ms[0]` plus up to
    /// half a second: the next monster is picked at once when one is free.
    /// Otherwise (nothing to do) the pause takes the whole `pause_ms` range.
    fn pause(&mut self, config: &Config, now: u64, ready: bool) {
        let s = &config.settings;
        let [lo, hi] = s.pause_ms;
        let wait = if ready {
            self.rng.range(lo, (lo + 500).min(hi))
        } else {
            self.rng.range(lo, hi)
        };
        self.state = State::Idle { until: now + wait };
        if ready {
            self.beat_until = now + wait;
        }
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
        let by_monster = self.hurt_by.is_some_and(|id| id >= war::WORLD_IDS);
        if self.natural() {
            self.supplies.tier.died(now);
            self.forget_party_wait();
            self.died_to = Some((self.hurt_by.take(), self.area));
        }
        self.reset_supplies(self.stats.mp);
        let [lo, hi] = config.settings.corpse_seconds;
        self.hp = 0;
        self.dirty = true;
        self.moving = false;
        self.cast = None;
        self.area_cast = None;
        self.heal = None;
        self.chase_at = None;
        self.follow_at = None;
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
        if let Some(trip) = self.war.as_mut().and_then(|w| w.trip.as_mut()) {
            trip.deaths = trip.deaths.saturating_add(1);
            trip.fallen = trip.fallen.saturating_add(u8::from(by_monster));
        }
        if self.nat.is_some() && self.war.is_none() {
            // The player's death experience loss (nothing is lost to a seeded hunter).
            self.lose_on_death(config);
        }
    }

    /// Back at the town start with full health, walking to the area.
    fn respawn(&mut self, config: &Config, now: u64) -> bool {
        if self.war.is_some() {
            return self.war_respawn(config, now);
        }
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
        // Death ends the bot's own buffs.
        self.power_until = 0;
        self.instant_until = 0;
        self.dirty = true;
        self.respawned = true;
        self.next_swing = now;
        self.cast = None;
        self.pause(config, now, false);
        true
    }

    fn eligible(
        &self,
        config: &Config,
        mob: &MobView,
        claims: &HashMap<u16, u8>,
        limit: u8,
    ) -> bool {
        let s = &config.settings;
        let area = &config.areas[self.area];
        if self.raid_boss() == Some(mob.id) {
            return mob.zone == self.zone
                && mob.hp > 0
                && config.terrain.walkable(
                    self.zone,
                    f32::from(mob.x) / 10.0,
                    f32::from(mob.z) / 10.0,
                );
        }
        mob.zone == self.zone
            && mob.hp > 0
            && (mob.respawn_seconds <= s.max_respawn_seconds || area.lone_quest())
            && (self.anchor.is_some() || area.protos.contains(&mob.prototype))
            && if self.anchor.is_some() {
                // Stay with the player and help on nearby ordinary monsters,
                // including ones below the bot's solo levelling bracket. The
                // monsters its party's spot was chosen for stay fair targets
                // whatever their level, as without the player.
                mob.level <= self.level.saturating_add(NATURAL_LEVEL_ABOVE)
                    || self
                        .safe_here()
                        .is_some_and(|safe| safe.contains(&mob.prototype))
            } else if self.natural() {
                // The monsters of the spot its group was placed at (owner
                // bands, any level: `Squad::best_spot`), or before that
                // up to two levels above it and five below. Quest monsters
                // come first (`Brain::choose`) but never keep it off the others.
                match self.safe_here() {
                    None => {
                        mob.level <= self.level.saturating_add(NATURAL_LEVEL_ABOVE)
                            && mob.level.saturating_add(s.level_below) >= self.level
                    }
                    // The owner's band chose the spot: its monsters are fair
                    // targets whatever their level.
                    Some(safe) => safe.contains(&mob.prototype),
                }
            } else {
                mob.level.saturating_add(s.level_below) >= self.level
                    && mob.level <= self.level.saturating_add(s.level_above)
            }
            && claims.get(&mob.id).copied().unwrap_or(0) <= limit
            && self.near_anchor(mob)
            && (self.anchor.is_some() || !self.barred_mob(mob))
            // (With a player in the party the bot hunts around the player,
            // not only inside its area.)
            && (self.anchor.is_some()
                || (f32::from(mob.x) - metres(area.x)).hypot(f32::from(mob.z) - metres(area.z))
                    <= metres(area.radius))
            && config
                .terrain
                .walkable(self.zone, f32::from(mob.x) / 10.0, f32::from(mob.z) / 10.0)
    }

    /// The safe monsters of its spot, if they were judged for the area it is
    /// in (else the plain level window applies).
    pub(super) fn safe_here(&self) -> Option<&[u16]> {
        (!self.safe.is_empty() && self.safe_area == self.area).then_some(self.safe.as_slice())
    }

    /// Without a real player in the zone: timers and position only.
    fn drift(&mut self, config: &Config, now: u64) {
        if matches!(self.plan, Plan::Stall(_)) && !self.stall_walk && self.hp > 0 {
            self.moving = false;
            self.packet_due = false;
            return;
        }
        match self.state {
            State::Dead { until } if now >= until => {
                self.respawn(config, now);
            }
            State::Dead { .. } | State::Away => {}
            State::Idle { until } if now >= until => {
                self.hp = self.max_hp;
                let area = &config.areas[self.area];
                if self.rescue(config) || self.plan_step(config, now) {
                } else if (self.x - metres(area.x)).hypot(self.z - metres(area.z))
                    > metres(area.radius)
                {
                    self.route_path(config, now);
                } else {
                    self.pause(config, now, false);
                }
            }
            State::Walk => {
                // Walk speed in decimetres per second is the native speed unit.
                let step = f32::from(self.speed(&config.settings)) * config.settings.tick_ms as f32
                    / 1000.0;
                if self.walk(config, step) {
                    self.hp = self.max_hp;
                    self.arrive(config, now);
                }
            }
            State::Fight { .. } | State::Rest => {
                self.hp = self.max_hp;
                self.cast = None;
                self.pause(config, now, false);
            }
            State::Idle { .. } => {}
        }
        self.heal = None;
        self.moving = false;
        self.packet_due = false;
    }

    /// Shows a heal cast as it starts and lands. Returns whether the hunter
    /// stands still for it this tick.
    fn heal_step(
        &mut self,
        config: &Config,
        info: Option<&life::PartyInfo>,
        now: u64,
        acts: &mut Acts,
    ) -> bool {
        if self.heal.is_none() {
            if !self.start_heal(config, info, now, acts.reserved) {
                return false;
            }
            if let Some(cast) = &self.heal {
                let skill = self.heal_skill(cast);
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(cast.target),
                    packet: skill_packet(1, skill.id, self.id, cast.target, 3, cast.serial),
                });
                if let Some(ally) = info
                    .and_then(|i| i.members.iter().find(|m| m.id == cast.target))
                    .copied()
                {
                    self.face(ally.x, ally.z, acts.out);
                }
            }
            return true;
        }
        let Some(cast) = self.heal.as_ref() else {
            return false;
        };
        let alive = self.heal_valid(cast, info, config.settings.heal_range_m);
        if alive && now < cast.done_at {
            return true;
        }
        let Some(cast) = self.heal.take() else {
            return false;
        };
        let skill = self.heal_skill(&cast);
        self.packet_due = true;
        if !alive || (cast.target == self.id && self.hp == 0) {
            self.supplies.refund(skill.info.mana);
            acts.out.push(Out {
                actor: self.id,
                target: Some(cast.target),
                packet: skill_end_packet(skill.id, self.id, cast.target, -100, cast.serial),
            });
            self.next_heal = now + 1_000;
            return false;
        }
        let healed = if cast.group {
            self.in_heal_reach(info, config.settings.heal_range_m)
        } else {
            vec![cast.target]
        };
        for target in healed {
            acts.out.push(Out {
                actor: self.id,
                target: Some(target),
                packet: skill_packet(3, skill.id, self.id, target, 3, cast.serial),
            });
            acts.heals.push((target, skill.info.heal));
        }
        self.supplies.progress = now;
        let ready_at = now + skill.info.cooldown_ms.max(skill.info.cast_ms);
        if cast.group {
            self.group_heals[cast.skill].ready_at = ready_at;
        } else {
            self.heals[cast.skill].ready_at = ready_at;
        }
        self.next_heal = now + 1_500;
        true
    }

    /// One tick of a hunter in a zone with a real player.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        acts: &mut Acts,
        forgotten: &mut Vec<u16>,
        info: Option<&life::PartyInfo>,
    ) {
        let s = &config.settings;
        let tick = s.tick_ms as f32 / 1000.0;
        let was_moving = self.moving;
        self.moving = false;
        if matches!(self.state, State::Away) {
            return;
        }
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
        // A merchant stays at its stall, even on a plaza component that the
        // hunting rescue logic would otherwise try to leave.
        if matches!(self.plan, Plan::Stall(_)) && !self.stall_walk {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if self.war_stunned(now) {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        self.war_blink_step(now, acts.out);
        let step = f32::from(self.speed(s)) * tick * self.war_pace(now);
        let support_priest = self.support_priest(info) && self.fielding();
        if support_priest && let State::Fight { mob } = self.state {
            if let Some(cast) = self.cast.take() {
                let packet = skill_end_packet(
                    self.skills[cast.skill].id,
                    self.id,
                    mob,
                    if cast.flown { -101 } else { -100 },
                    cast.serial,
                );
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(mob),
                    packet,
                });
            }
            release(claims, mob);
            self.supplies.pursuit = None;
            self.pause_for(now, 0);
        }
        if let State::Fight { mob } = self.state
            && !support_priest
            && self.switch_to_focus(config, view, claims, mob, now, info, acts)
        {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if self.support_step(config, now, info, acts) {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if self.heal_step(config, info, now, acts) {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if support_priest
            && matches!(self.state, State::Idle { .. })
            && now >= self.next_swing
            && let Some(target) = info.and_then(|p| {
                let reach = |m: &&&MobView| {
                    (f32::from(m.x) - self.x).hypot(f32::from(m.z) - self.z) <= 120.0
                };
                // The party's focus first, else the nearest mate's target.
                p.focus
                    .and_then(|id| view.iter().find(|m| m.id == id && m.hp > 0))
                    .filter(reach)
                    .or_else(|| {
                        p.members
                            .iter()
                            .filter(|m| m.job != 4 && m.alive && m.zone == self.zone)
                            .filter_map(|m| m.fighting)
                            .chain(p.human_target)
                            .filter_map(|id| view.iter().find(|m| m.id == id && m.hp > 0))
                            .filter(reach)
                            .min_by(|a, b| {
                                (f32::from(a.x) - self.x)
                                    .hypot(f32::from(a.z) - self.z)
                                    .total_cmp(
                                        &(f32::from(b.x) - self.x).hypot(f32::from(b.z) - self.z),
                                    )
                            })
                    })
            })
        {
            let distance =
                (f32::from(target.x) - self.x).hypot(f32::from(target.z) - self.z) / 10.0;
            if self.cast_malice(target.id, now, distance, acts) {
                self.face(f32::from(target.x), f32::from(target.z), acts.out);
                self.flush_motion(s, was_moving, now, acts.out);
                return;
            }
        }
        if let Some(order) = info.and_then(|i| i.mages.as_deref())
            && self.mage_step(config, order, view, now, step, acts)
        {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if self.party_form(config, info, now, acts.out) {
            self.flush_motion(s, was_moving, now, acts.out);
            return;
        }
        if self.war.is_some() {
            if self.war_cast(config, view, now, acts) {
                self.flush_motion(s, was_moving, now, acts.out);
                return;
            }
            if self.trip().is_some() {
                self.roam_pick(config, view, claims, now, info);
            } else {
                self.war_pick(config, view, claims, now, info);
            }
        }
        match self.state {
            State::Idle { until } => {
                self.regen_for(s, tick, 0.2);
                if now >= until && self.war.is_none() {
                    if self.walk_to_pickup(config, now) {
                        acts.counters.loot_walks += 1;
                    } else {
                        self.choose(config, view, claims, now, info);
                    }
                }
            }
            State::Rest => {
                self.regen_for(s, tick, 1.0);
                if u32::from(self.hp) * 100 >= u32::from(self.max_hp) * s.rest_until_percent {
                    self.pause(config, now, true);
                }
            }
            State::Walk => {
                self.regen_for(s, tick, 0.2);
                if (self.war.is_some()
                    || !self.edge_wait(config, info, view, now)
                        && !self.hold_for_party(config, info, now))
                    && self.walk(config, step)
                {
                    self.arrive(config, now);
                }
            }
            State::Fight { mob } => self.fight(config, view, claims, mob, now, step, acts),
            State::Dead { .. } | State::Away => {}
        }
        self.flush_motion(s, was_moving, now, acts.out);
    }

    /// A walking party leader waits for members that fall behind; a walking
    /// follower plans again when its leader moved on. True when it stands.
    fn hold_for_party(
        &mut self,
        config: &Config,
        info: Option<&life::PartyInfo>,
        now: u64,
    ) -> bool {
        let s = &config.settings;
        let Some(info) = info else {
            return false;
        };
        if self.anvil_walk || self.anchor.is_some() || self.support_priest(Some(info)) {
            // Dedicated routes and priests following a fighter manage their own walk.
            return false;
        }
        if info.leader == self.id {
            let behind = info.members.iter().any(|m| {
                m.id != self.id
                    && m.alive
                    && m.hunting
                    && m.zone == self.zone
                    && !m.resting
                    && m.fighting.is_none()
                    && (m.x - self.x).hypot(m.z - self.z) / 10.0 > s.party_wait_m
            });
            if !behind {
                self.waited = 0;
                return false;
            }
            if self.waited < 30_000 {
                self.waited += s.tick_ms;
                return true;
            }
            return false;
        }
        if let (Some(at), Some(leader)) = (self.follow_at, info.leader())
            && leader.alive
            && leader.hunting
            && leader.zone == self.zone
            && (leader.x - at.0).hypot(leader.z - at.1) / 10.0 > s.party_leash_m
        {
            let slot = info
                .members
                .iter()
                .position(|m| m.id == self.id)
                .unwrap_or(0);
            let leader = *leader;
            self.follow(config, &leader, slot, info.members.len(), now);
        }
        false
    }

    /// Move packets: the first of a walk with flag 3, the rest every 1.5 s or at
    /// a corner with flag 1, and a stop at the real position.
    fn flush_motion(&mut self, s: &Settings, was_moving: bool, now: u64, out: &mut Vec<Out>) {
        if self.moving {
            if !was_moving || self.packet_due || now >= self.next_move_packet {
                let (ax, az, ay) = self.ahead(self.speed(s));
                let flag = if was_moving { 1 } else { 3 };
                out.push(Out {
                    actor: self.id,
                    target: None,
                    packet: move_packet(self.id, ax, az, ay, self.speed(s) as i16, flag),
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
        // A target that stays alive but never takes a successful hit must
        // eventually lose the claim, even after repeated selections.
        let live = view.iter().find(|m| m.id == mob && m.hp > 0);
        let stalled = live.is_some()
            && self
                .supplies
                .pursuit
                .is_some_and(|(id, since)| id == mob && now.saturating_sub(since) >= 30_000);
        if stalled {
            if self.party.is_none() {
                self.note_empty_hunt(now);
            }
            acts.counters.stall_recoveries += 1;
            self.avoid = Some((mob, now + AVOID_MS));
            self.supplies.pursuit = None;
        }
        let Some(target) = live.filter(|target| !stalled && self.near_anchor(target)) else {
            self.supplies.pursuit = None;
            if self.natural() && self.cast.as_ref().is_some_and(|c| !c.flown) {
                self.drop_drawn(acts.out);
            }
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
        // An archer runs on while its arrow is in the air.
        let loosed = self.volley_archer() && self.cast.as_ref().is_some_and(|c| c.flown);
        if loosed && distance > want + 0.6 {
            self.advance_cast(target, now, acts);
            if self.approach(config, target, want, now) {
                self.walk(config, step);
            }
            return;
        }
        if self.cast.is_none() && distance > want + 0.6 {
            if !self.approach(config, target, want, now) {
                if self.party.is_none() {
                    self.note_empty_hunt(now);
                }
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
            // An archer draws, and a mage casts, again as soon as the last one
            // is gone, but for a drink.
            if self.cast.is_none()
                && self.natural()
                && self.role != Role::Melee
                && now >= self.next_swing
                && !self.thirsty()
                && !self.cast_power(now, acts)
                && !self.cast_instant(target, now, acts)
            {
                self.attack(config, target, now, distance, acts);
            }
        } else if now >= self.next_swing
            && !self.cast_malice(target.id, now, distance, acts)
            && !self.cast_power(now, acts)
            && !self.cast_instant(target, now, acts)
        {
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
        if self.war_descends() {
            return true;
        }
        let here = self.at();
        let centre = (mob.0 / 10.0, mob.1 / 10.0);
        if self.war_descend(config, centre) {
            self.chase_at = Some(mob);
            return true;
        }
        // Spread around the monster: each hunter keeps its own side.
        let mut tried = 0;
        for turn in [0.0f32, 3.1, 0.7, -0.7, 1.4, -1.4, 2.1, -2.1] {
            let angle = self.angle + turn;
            let goal = (centre.0 + angle.cos() * want, centre.1 + angle.sin() * want);
            if !config.terrain.walkable(self.zone, goal.0, goal.1)
                || !config.terrain.connected(self.zone, here, goal)
            {
                continue;
            }
            match config.find_path(self.zone, here, goal, 4_000) {
                Found::Path(leg) => {
                    self.walk_tag = search::CHASE;
                    self.set_path(&leg);
                    self.chase_at = Some(mob);
                    self.packet_due = true;
                    return true;
                }
                // Out of search budget this tick: stand and look again next tick.
                Found::Later => return true,
                // Try the opposite flank once, without starving later hunters.
                Found::Missing => {
                    tried += 1;
                    if tried >= 2 || config.search_budget.load(Ordering::Relaxed) < 4_000 {
                        break;
                    }
                }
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
        // A natural bot swings at its weapon's delay; the seeded ones at the
        // configured pace.
        let [lo, hi] = if self.natural() {
            let delay = self.stats.delay_ms.clamp(500, 3_000);
            [delay, delay + 50]
        } else {
            s.swing_ms
        };
        // An archer's basic shot is the Archery skill itself.
        // A natural warrior uses its skills whenever it can (`warrior_skill`).
        let warrior = self.natural() && self.job == 1;
        let chance = if self.role == Role::Archer || self.natural() {
            100
        } else {
            s.skill_chance_job
                .get(&self.job.to_string())
                .copied()
                .unwrap_or(s.skill_chance_percent)
        };
        // Under Instantly Magic: its hardest spell, at once and off no recast.
        let instant = (now < self.instant_until)
            .then(|| builds::instant_spell(&self.skills, self.supplies.mana, &self.might(target)))
            .flatten();
        let pick = if instant.is_some() {
            instant
        } else if now >= self.next_skill && self.rng.range(1, 100) <= u64::from(chance) {
            let ready: Vec<usize> = (0..self.skills.len())
                .filter(|&i| {
                    self.skills[i].ready_at <= now && self.skills[i].info.mana <= self.supplies.mana
                })
                .collect();
            let archer = self.natural() && self.role == Role::Archer;
            // Half its attacks are its good skill, half a cheap one.
            let strong = self.rng.range(1, 100) <= 50;
            let might = self.might(target);
            if warrior
                && let Some(choice) = builds::warrior_skill(&self.skills, &ready, strong, &might)
            {
                choice
            } else if archer {
                builds::archer_skill(&self.skills, &ready, distance, strong)
            } else if self.natural() {
                builds::best_skill(
                    &self.skills,
                    &ready,
                    &might,
                    self.role == Role::Melee,
                    self.job == 4 && !strong,
                )
            } else {
                self.rng.pick(&ready).copied()
            }
        } else {
            None
        };
        // After its first shot from afar an archer steps up for its volleys.
        if self.volley_archer() {
            self.stand = builds::VOLLEY_STAND_M + target.radius.min(3.0);
        }
        // An archer shoots real arrows: none left, no shot.
        if self.role == Role::Archer && self.nat.is_some() && config.economy().is_some() {
            let need = match pick {
                Some(i) if self.skills[i].info.kind == 2 => self.skills[i].info.arrows.max(1),
                _ => 1,
            };
            if !self
                .nat
                .as_mut()
                .is_some_and(|n| n.take_arrows(need.into()))
            {
                // Out of arrows: a refit turns it into a melee fighter until it
                // has restocked.
                self.next_swing = now + 1000;
                self.refit = true;
                return;
            }
            self.row_dirty = true;
        }
        let hits = self
            .rng
            .range(u64::from(s.hits_to_kill[0]), u64::from(s.hits_to_kill[1]))
            as u32;
        let jitter = u64::from(s.damage_jitter_percent);
        let percent = 100 - jitter + self.rng.range(0, jitter * 2);
        let base = u64::from((target.max_hp / hits.max(1)).max(1)) * percent / 100;
        let base = base * self.power_percent() / 100;
        let reach = distance.max(s.melee_reach_m) + target.radius.min(3.0) + 3.0;
        let Some(index) = pick else {
            if self.role == Role::Caster && !self.skills.is_empty() {
                // A mage waits for its spells instead of swinging a staff.
                self.next_swing = now + 500;
                return;
            }
            self.next_swing = self.attack_due(now) + self.rng.range(lo, hi);
            // (A natural bot's miss is the world's hit roll, not a second one.)
            if !self.natural() && self.rng.range(1, 100) <= u64::from(s.miss_percent) {
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(target.id),
                    packet: attack_packet(0, self.id, target.id),
                });
                return;
            }
            acts.strikes.push(BotStrike {
                raid: self.strikes_bosses(),
                area: false,
                slow: None,
                bot: self.id,
                target: target.id,
                amount: base.clamp(1, u64::from(u32::MAX)) as u32,
                power: self.strike_power(100),
                reach,
                from: self.pos(),
            });
            return;
        };
        let mut skill = self.skills[index];
        if instant.is_some() {
            self.instant_until = 0;
            skill.info.cast_ms = 0;
        }
        self.last_attack_skill = Some(skill.id);
        self.supplies.mana -= skill.info.mana;
        let [m0, m1] = s.skill_multiplier;
        let mut factor = m0 + (m1 - m0) * self.rng.range(0, 1000) as f32 / 1000.0;
        if self.natural() && skill.info.percent > 0 {
            // A natural bot's skill hits for the table's damage share.
            factor = f32::from(skill.info.percent) / 100.0;
        }
        let amount = ((base as f32 * factor) as u64).clamp(1, u64::from(u32::MAX)) as u32;
        self.skills[index].ready_at = now + skill.info.cooldown_ms.max(skill.info.cast_ms);
        self.next_skill = now + s.skill_cooldown_ms;
        let due = self.attack_due(now);
        self.next_swing = if self.natural() && skill.info.kind == 3 {
            due + skill.info.cast_ms + builds::CAST_GAP_MS
        } else if self.natural() && skill.info.kind == 2 {
            // Arrow skills follow each other at their cast time, as a player's
            // do; the bow's own delay is for the basic shot.
            now + skill.info.cast_ms.saturating_sub(builds::ARCHER_GRACE_MS)
        } else {
            due + self.rng.range(lo, hi)
        };
        if skill.info.kind == 1 {
            // A melee skill is its effect alone.
            acts.out.push(Out {
                actor: self.id,
                target: Some(target.id),
                packet: skill_packet(3, skill.id, self.id, target.id, 1, 0),
            });
            acts.skill_hits.insert(self.id);
            acts.strikes.push(BotStrike {
                raid: self.strikes_bosses(),
                area: false,
                slow: None,
                bot: self.id,
                target: target.id,
                amount,
                power: self.skill_power((factor * 100.0) as u64, &skill.info, now),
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
        let serial = self.serial;
        if skill.info.arrows > 1 {
            // The side arrows take the numbers after the first one's.
            self.serial = self.serial.wrapping_add(u16::from(skill.info.arrows) - 2);
        }
        let power = self.skill_power((factor * 100.0) as u64, &skill.info, now);
        self.cast = Some(Cast {
            skill: index,
            mob: target.id,
            fly_at: skill.info.flies.then_some(now + skill.info.cast_ms),
            flown: false,
            impact_at: now + skill.info.cast_ms + flight,
            amount,
            power,
            reach,
            serial,
        });
    }

    /// Shows the flight and impact stages of a cast as they fall due.
    fn advance_cast(&mut self, target: &MobView, now: u64, acts: &mut Acts) {
        let raid = self.strikes_bosses();
        let Some(cast) = self.cast.as_mut() else {
            return;
        };
        let skill = self.skills[cast.skill];
        // (A point-blank shot lands as it is loosed.)
        let grace = if self.nat.is_some() && skill.info.kind == 2 {
            builds::ARCHER_GRACE_MS
        } else if self.nat.is_some() {
            // (The tick may come a little early.)
            100
        } else {
            0
        };
        let near = cast
            .fly_at
            .is_some_and(|at| cast.impact_at.saturating_sub(at) <= 150);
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
            && now + grace >= at
        {
            cast.flown = true;
            acts.out.push(stage(2));
            if skill.info.kind == 2 && grace > 0 && !near {
                return;
            }
        }
        if now + grace >= cast.impact_at {
            if cast.fly_at.is_some() && !cast.flown {
                acts.out.push(stage(2));
            }
            // A volley shows one effect per arrow; the world rolls each and
            // applies them together.
            for _ in 0..skill.info.arrows.max(1) {
                acts.out.push(stage(3));
            }
            if cast.fly_at.is_some() {
                // Every arrow ends on its own number (the first two share one).
                for n in 0..u16::from(skill.info.arrows.max(2)) - 1 {
                    acts.out.push(Out {
                        actor: self.id,
                        target: Some(cast.mob),
                        packet: skill_end_packet(
                            skill.id,
                            self.id,
                            cast.mob,
                            -101,
                            cast.serial.wrapping_add(n),
                        ),
                    });
                }
            }
            acts.skill_hits.insert(self.id);
            acts.strikes.push(BotStrike {
                raid,
                area: false,
                slow: None,
                bot: self.id,
                target: target.id,
                amount: cast.amount,
                power: cast.power,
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

    /// When the present attack was due. Attacks fall on ticks; counting the
    /// next one from here keeps the weapon's pace on average instead of losing
    /// the rest of a tick each time. (Seeded hunters count from now.)
    fn attack_due(&self, now: u64) -> u64 {
        if self.natural() {
            self.next_swing.clamp(now.saturating_sub(500), now)
        } else {
            now
        }
    }

    /// Drops the shot (or spell) a natural bot drew at a monster that is gone; what it had
    /// paid comes back, nothing was loosed.
    fn drop_drawn(&mut self, out: &mut Vec<Out>) {
        let Some(cast) = self.cast.take() else {
            return;
        };
        let skill = &mut self.skills[cast.skill];
        skill.ready_at = 0;
        let info = skill.info;
        out.push(Out {
            actor: self.id,
            target: Some(cast.mob),
            packet: skill_end_packet(skill.id, self.id, cast.mob, -100, cast.serial),
        });
        self.supplies.mana = (self.supplies.mana + info.mana).min(self.supplies.max_mana);
        if info.kind == 2
            && let Some(nat) = self.nat.as_mut()
        {
            nat.return_arrows(info.arrows.into());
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

    fn support_priest(&self, info: Option<&life::PartyInfo>) -> bool {
        self.natural() && self.job == 4 && info.is_some_and(|p| p.has_fighter())
    }

    /// A group or solo bot with no usable targets for half a minute tries a
    /// different spot. The old spot is eligible again after two minutes.
    pub(super) fn note_empty_hunt(&mut self, now: u64) {
        if !self.natural()
            || self.plan != Plan::Hunt
            || self.anchor.is_some()
            || self.raid.is_some()
        {
            return;
        }
        let since = *self.hunt_empty_since.get_or_insert(now);
        if now.saturating_sub(since) < 30_000 {
            return;
        }
        self.hunt_avoid_area = Some((self.area, now + 120_000));
        self.hunt_empty_since = None;
        self.area_until = now;
        self.zone_check = 0;
    }

    /// Picks the next thing to do after a pause: follow the plan, rest, fight
    /// (a party fights what its leader fights), walk to the area or wander.
    fn choose(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        info: Option<&life::PartyInfo>,
    ) {
        let s = &config.settings;
        if self.rescue(config) {
            return;
        }
        if self.plan_step(config, now) {
            return;
        }
        let area = &config.areas[self.area];
        if u32::from(self.hp) * 100 < u32::from(self.max_hp) * s.rest_below_percent {
            self.state = State::Rest;
            return;
        }
        let few = info.is_none_or(|i| i.members.len() < mages::FEW);
        if few && self.natural() && self.anchor.is_none() && self.lone_in_eslant(area) {
            // Its party ended (or next to nobody is left of it): it never
            // hunts there alone, but goes back to the entrance and waits for
            // another party or zone.
            let start = config
                .route(self.zone, self.nation)
                .map(|r| config.start_of(r));
            let (x, z) = self.at();
            let there = start.is_none_or(|s| (s.0 - x).hypot(s.1 - z) <= 15.0);
            if there || !self.go_town(config, now) {
                self.pause_for(now, 2_000);
            }
            return;
        }
        // The party's own: the leader, and the members' slot among them.
        let slot = info
            .and_then(|i| i.members.iter().position(|m| m.id == self.id))
            .unwrap_or(0);
        let leader = info
            .filter(|i| i.leader != self.id)
            .and_then(|i| i.leader().copied())
            .filter(|l| l.alive && l.zone == self.zone && l.hunting);
        let mates = info.map_or(1, |i| i.members.len());
        if let Some(info) = info
            && self.anchor.is_none()
            && info.leader == self.id
            && self.waited < 25_000
            && info.members.iter().any(|m| m.alive && m.resting)
        {
            // Rest together: the leader holds while a member recovers.
            self.waited += 1_000;
            self.pause_for(now, 1_000);
            return;
        }
        let limit = if info.is_some() {
            // eligible counts other claims, but the party setting includes us.
            s.party_bots_per_mob - 1
        } else {
            s.max_bots_per_mob
        };
        if self.follow_player(config, now) {
            return;
        }
        let here = self.at();
        if self.support_priest(info) {
            if let Some(ally) = info.and_then(|p| {
                p.members
                    .iter()
                    .filter(|m| {
                        m.id != self.id && m.job != 4 && m.alive && m.hunting && m.zone == self.zone
                    })
                    .min_by(|a, b| {
                        (a.x - self.x)
                            .hypot(a.z - self.z)
                            .total_cmp(&(b.x - self.x).hypot(b.z - self.z))
                    })
            }) {
                let apart = (ally.x - self.x).hypot(ally.z - self.z) / 10.0;
                if apart > 60.0 && self.anchor.is_none() {
                    self.route_path(config, now);
                } else if apart > s.party_leash_m {
                    self.follow(config, ally, slot, mates, now);
                } else {
                    self.pause_for(now, 750);
                }
            } else {
                self.pause_for(now, 750);
            }
            return;
        }
        if self.edge_wait(config, info, view, now) {
            self.hunt_beside(config, view, claims, info, now);
            return;
        }
        if let Some(l) = leader.filter(|_| self.anchor.is_none()) {
            let apart = (l.x - self.x).hypot(l.z - self.z) / 10.0;
            if l.resting {
                self.pause_for(now, 1_000);
                return;
            }
            if apart > 60.0 {
                // Far away (back from the town): the way to the area first.
                self.route_path(config, now);
                return;
            }
        } else if self.anchor.is_none()
            && (self.x - metres(area.x)).hypot(self.z - metres(area.z)) > metres(area.radius)
        {
            self.route_path(config, now);
            return;
        }
        if !self.party_gathered(config, info, now) {
            // Waiting for the party (owner rule): idle, but never alone at a
            // spot. A member outside the spot walks back into it to wait.
            if (self.x - metres(area.x)).hypot(self.z - metres(area.z))
                > metres(area.radius + SPOT_MARGIN_M)
            {
                self.route_path(config, now);
                return;
            }
            self.pause_for(now, 1_000);
            self.hold_until = now + 1_000;
            return;
        }
        if info.is_some_and(|i| i.mages.is_some()) {
            // A mage party fights from afar or not at all (`mage_step`).
            self.route_path(config, now);
            return;
        }
        let avoided = self
            .avoid
            .filter(|(_, until)| now < *until)
            .map(|(id, _)| id);
        // A follower looks for monsters around its leader, the leader's own first.
        let anchor = if self.anchor.is_some() {
            (self.x, self.z)
        } else {
            leader.map_or((self.x, self.z), |l| (l.x, l.z))
        };
        let focus = info
            .and_then(|i| i.focus)
            .or_else(|| leader.and_then(|l| l.fighting));
        // Assist another nearby party member when the leader's target is
        // unavailable. Still respect the ordinary area and claim checks.
        let priority = |id| {
            if Some(id) == focus {
                0
            } else if info.is_some_and(|g| {
                g.members
                    .iter()
                    .any(|m| m.alive && m.hunting && m.fighting == Some(id))
            }) {
                1
            } else {
                2
            }
        };
        let quest = self.focus();
        let mut candidates: Vec<&&MobView> = view
            .iter()
            .filter(|m| {
                // The party's own focus and its mates' targets never count
                // against the per-monster limit (that cap is for strangers).
                let limit = if info.is_some() && priority(m.id) <= 1 {
                    u8::MAX
                } else {
                    limit
                };
                Some(m.id) != avoided && self.eligible(config, m, claims, limit)
            })
            .filter(|m| {
                self.anchor.is_some()
                    || leader.is_none()
                    || self.raid_boss() == Some(m.id)
                    || (f32::from(m.x) - anchor.0).hypot(f32::from(m.z) - anchor.1) <= 250.0
            })
            .collect();
        candidates.sort_by(|a, b| {
            let first = |m: &MobView| priority(m.id);
            let da = (f32::from(a.x) - anchor.0).hypot(f32::from(a.z) - anchor.1);
            let db = (f32::from(b.x) - anchor.0).hypot(f32::from(b.z) - anchor.1);
            if self.anchor.is_some() {
                // Nearby fights take precedence over assisting across the slot.
                let quest = |m: &MobView| quest.is_some_and(|q| !q.contains(&m.prototype));
                (da > 180.0)
                    .cmp(&(db > 180.0))
                    .then(first(a).cmp(&first(b)))
                    .then(quest(a).cmp(&quest(b)))
                    .then(da.total_cmp(&db))
                    .then(a.id.cmp(&b.id))
            } else {
                // A solo bot's quest monsters first (`Brain::focus`).
                let quest = |m: &MobView| quest.is_some_and(|q| !q.contains(&m.prototype));
                first(a)
                    .cmp(&first(b))
                    .then(quest(a).cmp(&quest(b)))
                    .then(da.total_cmp(&db))
            }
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
            self.engage(s, mob.id, now);
        } else if self.anchor.is_some() {
            self.pause_for(now, 750);
        } else if let Some(l) = leader {
            let apart = (l.x - self.x).hypot(l.z - self.z) / 10.0;
            if apart > s.party_leash_m {
                self.follow(config, &l, slot, mates, now);
            } else {
                // Close enough: stand loose and look again in a moment.
                let wait = self.rng.range(600, 1_000);
                self.pause_for(now, wait);
            }
        } else if self.yielding() {
            // Its spot was claimed: it waits out its grace.
            self.pause_for(now, 750);
        } else {
            self.note_empty_hunt(now);
            self.wander(config, now);
        }
    }

    /// A party member fighting another monster turns to the party's focus
    /// target when it is within `FOCUS_REACH` (owner rule: focus always).
    /// Its old claim is released and any spell or arrow in the air is
    /// cancelled. A bot that follows a player (anchored) is not moved: the
    /// player's target already leads its choice.
    #[allow(clippy::too_many_arguments)]
    fn switch_to_focus(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        mob: u16,
        now: u64,
        info: Option<&life::PartyInfo>,
        acts: &mut Acts,
    ) -> bool {
        let Some(focus) = info.and_then(|i| i.focus).filter(|&f| f != mob) else {
            return false;
        };
        if self.anchor.is_some() || self.party.is_none() || self.plan != Plan::Hunt {
            return false;
        }
        let Some(target) = view
            .iter()
            .find(|m| m.id == focus && self.can_take_focus(config, m, now))
        else {
            return false;
        };
        if self.natural() && self.cast.as_ref().is_some_and(|c| !c.flown) {
            self.drop_drawn(acts.out);
        }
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
        *claims.entry(target.id).or_default() += 1;
        self.path.clear();
        self.supplies.pursuit = None;
        self.engage(&config.settings, target.id, now);
        true
    }

    fn walk_to_pickup(&mut self, config: &Config, now: u64) -> bool {
        let Some((spot, until)) = self.supplies.pickup.take() else {
            return false;
        };
        if self.plan != Plan::Hunt
            || spot.zone != self.zone
            || now >= until
            || self.hp < self.max_hp / 2
        {
            return false;
        }
        let goal = (f32::from(spot.x) / 10.0, f32::from(spot.z) / 10.0);
        let here = self.at();
        let distance = (goal.0 - here.0).hypot(goal.1 - here.1);
        if distance > 25.0 || distance < 1.5 {
            return false;
        }
        if let Found::Path(leg) = config.find_path(self.zone, here, goal, 1500) {
            let mut at = here;
            let mut length = 0.0;
            for &p in &leg {
                length += (p.0 - at.0).hypot(p.1 - at.1);
                at = p;
            }
            if length > 30.0 {
                return false;
            }
            self.walk_tag = search::PICKUP;
            self.set_path(&leg);
            self.state = State::Walk;
            self.follow_at = None;
            self.packet_due = true;
            return true;
        }
        false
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
/// other lock held, then `social` again to apply and broadcast; the roster
/// save (in `run`) takes `db` alone.
pub(crate) fn step(
    world: &World,
    social: &Mutex<Hub>,
    config: &Config,
    deps: &Deps,
    squad: &mut Squad,
    now: u64,
) -> Stepped {
    let mut stepped = Stepped::default();
    let mut mark = std::time::Instant::now();
    let hits = world.take_player_hits();
    config.search_budget.store(SEARCH_BUDGET, Ordering::Relaxed);
    let quiet = config.long_quiet.load(Ordering::Relaxed);
    config
        .long_quiet
        .store(quiet.saturating_sub(1), Ordering::Relaxed);
    let (zones, gates) = {
        let hub = social.lock().unwrap();
        let mut zones: Vec<u8> = hub
            .players
            .values()
            .filter(|p| p.s.entered && !p.s.zone_loading)
            .map(|p| p.s.position.zone)
            .collect();
        zones.sort_unstable();
        zones.dedup();
        squad.note_thieves(&hub, &hits, now);
        squad.update_claims(config, &hub, hits, now);
        (zones, hub.events.gates.clone())
    };
    let closed = Closed {
        gates,
        invaded: [1u8, 2, 21]
            .into_iter()
            .filter(|&zone| world.guards_invaded(zone))
            .collect(),
    };
    let seconds = now.saturating_sub(squad.last) as f64 / 1000.0;
    squad.dt_ms = now.saturating_sub(squad.last).min(5_000);
    squad.last = now;
    // Pay what kills since the last tick earned before anybody logs out, so
    // the credit and loot of a kill always reach the bot that earned them.
    let (credits, loots) = world.take_natural();
    squad.credit_natural(config, deps, credits);
    squad.deliver_loot(config, deps, loots);
    // Sales of stalls first: a bot that logs out this tick leaves with them.
    squad.apply_sales(&mut social.lock().unwrap());
    // Plans, parties, logins and logouts.
    squad.load.lap(load::INTAKE, &mut mark);
    let (added, removed) = squad.decide(config, deps, &closed, now);
    squad.sync_party_command(config);
    squad.mark_barred(config);
    world.set_bot_parties(squad.natural_parties());
    squad.load.lap(load::DECIDE, &mut mark);
    {
        let mut hub = social.lock().unwrap();
        for id in removed {
            hub.remove_hunter(id);
        }
        squad.apply_sales(&mut hub);
        squad.sync_leaders(&mut hub);
        for (id, to) in std::mem::take(&mut hub.admin_bot_summons) {
            squad.admin_summon(config, id, to, now);
        }
        for (id, hint) in hub.hunter_pickups.drain() {
            if let Some(b) = id
                .checked_sub(HUNTER_FIRST)
                .and_then(|n| squad.brains.get_mut(usize::from(n)))
                && b.zone == hint.0.zone
                && b.hp > 0
                && b.plan == Plan::Hunt
                && hint.1 > now
            {
                b.supplies.pickup = Some(hint);
            }
        }
        for (id, mut session) in added {
            hub.bot_points.mark(&mut session);
            let position = session.position;
            hub.hunters.insert(id, Hunter { session });
            hub.place_hunter(id, position, true);
        }
        // (After the logins: a bot restored at its stall opens it at once.)
        squad.run_stalls(config, &mut hub, now);
    }
    let forget = std::mem::take(&mut squad.forget);
    if !forget.is_empty() {
        world.forget_bots(&forget);
    }
    // A natural bot that logged out leaves no damage or credit behind for the
    // next character that gets its id.
    let purge = std::mem::take(&mut squad.purge);
    world.purge_natural(&purge);
    let mut active = Vec::new();
    let mut idle = Vec::new();
    let mut left = Vec::new();
    for (index, brain) in squad.brains.iter_mut().enumerate() {
        if matches!(brain.state, State::Away) {
            continue;
        }
        brain.expire_support(now);
        // A natural bot is always fully simulated, like a player, whether
        // anybody watches or not; only a seeded hunter drifts unwatched.
        if brain.natural() || zones.contains(&brain.zone) {
            // The hub mirror follows drifting hunters, so a zone that gains a
            // player already shows them in place: no re-announce needed.
            brain.was_active = true;
            active.push(index);
        } else {
            if brain.was_active {
                brain.was_active = false;
                brain.supplies.cancel();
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
    for &index in &idle {
        squad.drift_xp(config, deps, index, seconds.min(5.0));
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
            hunter.session.skills.max_hp = brain.max_hp;
            hunter.session.skills.mana = brain.supplies.mana;
            if hunter.session.position != position {
                hub.place_hunter(brain.id, position, false);
            }
        }
    }
    squad.load.lap(load::DRIFT, &mut mark);
    stepped.active = active.len();
    config
        .search_budget
        .fetch_add(SEARCH_PER_ACTIVE * active.len(), Ordering::Relaxed);
    let mut out = Vec::new();
    let mut forgotten = Vec::new();
    let mut kills: Vec<(u16, MobView)> = Vec::new();
    let mut heals: Vec<(u16, u32)> = Vec::new();
    let mut buffs = Vec::new();
    let mut bars = Vec::new();
    if !active.is_empty() {
        // The zones of the simulated hunters: players' zones for the seeded
        // ones, wherever they are for the natural ones.
        let mut hunt_zones: Vec<u8> = active.iter().map(|&i| squad.brains[i].zone).collect();
        hunt_zones.sort_unstable();
        hunt_zones.dedup();
        let view = world.hunt_view(&hunt_zones);
        // Rare bosses: only the bots of the daily hunt fight one, the one they
        // were sent against (`hunt_raids.rs`).
        // (Without a hunt nothing below reads the boss view: it is not
        // fetched then, which saves a monster scan and world locks on every
        // tick.)
        let boss_view = if squad.brains.iter().any(|b| b.raid_boss().is_some()) {
            world.boss_view(&hunt_zones)
        } else {
            Vec::new()
        };
        let boss_of = |sent: Option<u16>, npc: u16| -> Option<&MobView> {
            boss_view
                .iter()
                .find(|m| Some(m.id) == sent && m.id == npc && m.hp > 0)
        };
        let observed: Vec<(u16, BotView)> = active
            .iter()
            .map(|&i| &squad.brains[i])
            .filter(|b| b.hp > 0)
            .map(|b| {
                (
                    b.id,
                    BotView {
                        nation: b.nation,
                        disguised: b.disguise.is_some(),
                        position: b.pos(),
                        hp: b.hp,
                        stats: b.defended(),
                    },
                )
            })
            .collect();
        let struck = world.observe_bots(&observed, now);
        squad.load.lap(load::VIEW, &mut mark);
        let mut views = squad.party_views();
        for (id, info) in &mut views {
            info.set_focus(&view, squad.focus_prev.get(id).copied());
            // A party on the boss hunt fights its boss and nothing else.
            if !boss_view.is_empty()
                && let Some(party) = squad.parties.get(id)
                && let Some(boss) = party.members.iter().find_map(|&m| {
                    let sent = squad.brains[Squad::slot(m)].raid_boss();
                    boss_of(sent, sent?).map(|b| b.id)
                })
            {
                info.focus = Some(boss);
            }
        }
        squad.learn_homes(world);
        for (id, order) in squad.mage_orders(config, &view, now) {
            if let Some(info) = views.get_mut(&id) {
                info.focus = None;
                info.mages = Some(order);
            }
        }
        squad.party_disguises(config, &mut views, now);
        squad.end_disguises(config, &views, now, &mut out);
        squad.focus_prev = views
            .iter()
            .filter_map(|(&id, i)| i.focus.map(|f| (id, f)))
            .collect();
        for (id, hits) in struck {
            let Some(brain) = squad.brains.get_mut(usize::from(id - HUNTER_FIRST)) else {
                continue;
            };
            if brain.hp == 0 {
                continue;
            }
            // A natural bot takes what a player would (less with the master
            // passives Absoluteness and Matchless).
            let percent = if brain.natural() {
                u64::from(brain.received_percent())
            } else {
                u64::from(config.settings.damage_taken_percent)
            };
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
                if brain
                    .party
                    .is_some_and(|p| views.get(&p).is_some_and(|i| i.mages.is_some()))
                {
                    squad.counters.mage_blows += 1;
                }
                brain.hurt((total * percent / 100).max(1) as u32);
                brain.hurt_by = hits.iter().rev().find(|hit| hit.amount > 0).map(|h| h.npc);
                let at_spot = config.areas.get(brain.area).is_some_and(|a| {
                    (brain.x - metres(a.x)).hypot(brain.z - metres(a.z))
                        <= metres(a.radius + SPOT_MARGIN_M)
                });
                if brain.natural()
                    && brain.anchor.is_none()
                    && brain.plan == Plan::Hunt
                    && at_spot
                    && brain
                        .boss_left
                        .is_none_or(|(area, until)| area != brain.area || now >= until)
                    && brain.hurt_by.is_some_and(|npc| world.is_boss(npc))
                    && brain
                        .hurt_by
                        .is_none_or(|npc| boss_of(brain.raid_boss(), npc).is_none())
                {
                    // Only once per spot, and only at the spot itself: a boss
                    // chasing the bot on its way elsewhere marks nothing.
                    // A rare boss hits it: this spot is no place to stay (its party
                    // follows through `avoid_bosses`).
                    let area = brain.area;
                    brain.boss_left = Some((area, now + load::BOSS_HIT_MARK_MS));
                    brain.area_until = now;
                    brain.zone_check = 0;
                    squad.boss_areas.push((area, now + load::BOSS_HIT_MARK_MS));
                }
                if let Some(hit) = hits.iter().find(|hit| hit.amount > 0) {
                    let support = brain.plan == Plan::Hunt
                        && brain.support_priest(brain.party.and_then(|p| views.get(&p)));
                    let focus = brain
                        .party
                        .and_then(|p| views.get(&p))
                        .and_then(|i| i.focus);
                    match boss_of(brain.raid_boss(), hit.npc) {
                        // Hit by the boss it was sent against: it takes it on.
                        Some(boss) => brain.fight_back(
                            config,
                            std::slice::from_ref(boss),
                            hit.npc,
                            now,
                            support,
                            None,
                        ),
                        None => brain.fight_back(config, &view, hit.npc, now, support, focus),
                    }
                }
            }
        }
        let mut by_zone: HashMap<u8, Vec<&MobView>> = HashMap::new();
        for m in &view {
            by_zone.entry(m.zone).or_default().push(m);
        }
        let mut boss_zone: HashMap<u8, Vec<&MobView>> = HashMap::new();
        for m in &boss_view {
            boss_zone
                .entry(m.zone)
                .or_insert_with(|| by_zone.get(&m.zone).cloned().unwrap_or_default())
                .push(m);
        }
        let mut claims: HashMap<u16, u8> = HashMap::new();
        for brain in &squad.brains {
            if let State::Fight { mob } = brain.state {
                *claims.entry(mob).or_default() += 1;
            }
        }
        let mut strikes = Vec::new();
        let mut curses = Vec::new();
        let mut skill_hits = HashSet::new();
        // The first searcher changes every tick, so one hunter cannot always use
        // the whole path budget before the others.
        squad.turn = squad.turn.wrapping_add(1);
        let shift = squad.turn % active.len();
        active.rotate_left(shift);
        let mut reserved = support::Reservations::default();
        for &index in &active {
            let b = &squad.brains[index];
            reserved.observe(
                b,
                b.party.and_then(|p| views.get(&p)),
                config.settings.heal_range_m,
            );
        }
        // In the war a bot sees the enemies and the monument of its room; in
        // Ardream, Ronark Land and Bifrost the enemies and the monsters there.
        let war_views = std::mem::take(&mut squad.war.views);
        let mut war_views: HashMap<(u16, u8), Vec<&MobView>> = war_views
            .iter()
            .map(|(&side, view)| (side, view.iter().collect()))
            .collect();
        for &index in &active {
            let b = &squad.brains[index];
            if let Some(zone) = b.trip().map(|t| t.zone) {
                let seen = war_views.entry((fields::key(zone), b.nation)).or_default();
                if !seen.iter().any(|m| m.id >= war::WORLD_IDS) {
                    // (`boss_zone` holds the ordinary ones too.)
                    let mobs = boss_zone.get(&zone).or_else(|| by_zone.get(&zone));
                    seen.extend(mobs.into_iter().flatten());
                }
            }
        }
        for &index in &active {
            let info = squad.brains[index]
                .party
                .and_then(|p| views.get(&p))
                .cloned();
            let brain = &mut squad.brains[index];
            let on_boss = info
                .as_ref()
                .and_then(|i| i.focus)
                .or(match brain.state {
                    State::Fight { mob } => Some(mob),
                    _ => None,
                })
                .is_some_and(|f| boss_of(brain.raid_boss(), f).is_some());
            let zones = if on_boss { &boss_zone } else { &by_zone };
            let zone_view = match &brain.war {
                Some(w) => war_views.get(&(w.room, brain.nation)),
                None => zones.get(&brain.zone),
            };
            let zone_view = zone_view.map_or(&[][..], Vec::as_slice);
            let mut acts = Acts {
                out: &mut out,
                strikes: &mut strikes,
                curses: &mut curses,
                skill_hits: &mut skill_hits,
                heals: &mut heals,
                buffs: &mut buffs,
                reserved: &mut reserved,
                counters: &mut squad.counters,
            };
            let later = config.searches.later_total();
            brain.act(
                config,
                zone_view,
                &mut claims,
                now,
                &mut acts,
                &mut forgotten,
                info.as_ref(),
            );
            if config.searches.later_total() != later {
                brain.path_wait_at = now;
            }
        }
        squad.load.lap(load::BRAINS, &mut mark);
        stepped.strikes = strikes.len();
        // Those of the war land by the rules between players (`war_strikes`).
        let fighters: HashSet<u16> = active
            .iter()
            .map(|&i| &squad.brains[i])
            .filter(|b| b.war.is_some())
            .map(|b| b.id)
            .collect();
        if !fighters.is_empty() {
            let (war, rest) = strikes.into_iter().partition(|s: &BotStrike| {
                // (In the open a bot also hunts monsters, as elsewhere.)
                fighters.contains(&s.bot)
                    && (s.target < war::WORLD_IDS
                        || squad.brains[Squad::slot(s.bot)].trip().is_none())
            });
            strikes = rest;
            let war: Vec<BotStrike> = war;
            squad.war.strikes = war
                .into_iter()
                .map(|s| {
                    let skill = skill_hits.contains(&s.bot);
                    (s, skill)
                })
                .collect();
        }
        for (bot, mob, curse, at) in curses {
            // Malice is paid (mana, recast) when cast; the world applies the curse.
            let _ = world.curse(mob, at, 15.0, curse, &format!("#{bot}"), || Ok(()));
        }
        // (The slow of an ice area spell comes before what lands with it.)
        strikes.sort_by_key(|s| s.slow.is_none());
        let area: HashSet<u16> = strikes.iter().filter(|s| s.area).map(|s| s.bot).collect();
        if !area.is_empty() {
            let iced: HashSet<u16> = strikes
                .iter()
                .filter(|s| s.slow.is_some())
                .map(|s| s.target)
                .chain(view.iter().filter(|m| m.slowed_until > now).map(|m| m.id))
                .collect();
            squad.counters.area_unslowed += strikes
                .iter()
                .filter(|s| s.area && !iced.contains(&s.target))
                .count();
        }
        if !strikes.is_empty() {
            for outcome in world.bot_strikes(&strikes, now) {
                let Some(brain) = squad
                    .brains
                    .get_mut(usize::from(outcome.bot - HUNTER_FIRST))
                else {
                    continue;
                };
                if area.contains(&outcome.bot) {
                    // An area spell: its caster goes on whatever it hit.
                    if outcome.refused {
                        continue;
                    }
                    brain.hunt_empty_since = None;
                    brain.supplies.progress = now;
                    bars.push((outcome.target, outcome.health.0, outcome.health.1));
                    squad.counters.area_kills += usize::from(outcome.dead);
                    if outcome.dead
                        && let Some(mob) = view.iter().find(|m| m.id == outcome.target)
                    {
                        kills.push((outcome.bot, mob.clone()));
                    }
                    continue;
                }
                // (An archer may have drawn its next shot already.)
                if outcome.refused || outcome.dead {
                    brain.drop_drawn(&mut out);
                }
                if outcome.refused {
                    if let State::Fight { mob } = brain.state {
                        release(&mut claims, mob);
                    }
                    brain.pause(config, now, true);
                    continue;
                }
                if let Some(hit) = outcome.struck
                    && let Some(party) = brain.party.filter(|p| squad.held.contains(p))
                {
                    squad.claims.bot_hit(party, hit);
                }
                if outcome.damage > 0 {
                    brain.hunt_empty_since = None;
                    brain.supplies.progress = now;
                    brain.supplies.pursuit = Some((outcome.target, now));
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
                    brain.supplies.pursuit = None;
                    if let Some(mob) = view.iter().find(|m| m.id == outcome.target) {
                        kills.push((outcome.bot, mob.clone()));
                    }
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
        for &index in &active {
            let Some((by, area)) = squad.brains[index].died_to.take() else {
                continue;
            };
            // `SIM_DEATHS`: where and to what everybody died.
            #[cfg(test)]
            if std::env::var("SIM_DEATHS").is_ok() {
                let b = &squad.brains[index];
                let near: Vec<_> = by_zone
                    .get(&b.zone)
                    .into_iter()
                    .flatten()
                    .filter(|m| (f32::from(m.x) - b.x).hypot(f32::from(m.z) - b.z) < 200.0)
                    .collect();
                let mob = by.and_then(|id| near.iter().find(|m| m.id == id));
                let spot = &config.areas[area];
                let party = b.party.and_then(|p| squad.parties.get(&p));
                println!(
                    "DIED zone {} n{} job {} lv {} hp {} spot '{}' {:.0} m away, party {}, near {} mobs, by {:?} form {} scrolls {} mates {}",
                    b.zone,
                    b.nation,
                    b.job,
                    b.level,
                    b.max_hp,
                    spot.name,
                    (b.at().0 - spot.x).hypot(b.at().1 - spot.z),
                    party.map_or(1, |p| p.members.len()),
                    near.len(),
                    mob.map(|m| m.prototype),
                    b.disguise.is_some(),
                    b.nat.as_ref().map_or(0, |n| n.count_of(economy::DISGUISE)),
                    party.map_or(0, |p| {
                        let formed = |m: &&u16| squad.brains[Squad::slot(**m)].disguise.is_some();
                        p.members.iter().filter(formed).count()
                    }),
                );
            }
            #[cfg(test)]
            {
                let b = &squad.brains[index];
                if let Some(zone) = b.trip().map(|t| t.zone) {
                    let mob = by.and_then(|id| {
                        let all = boss_zone.get(&zone).or_else(|| by_zone.get(&zone))?;
                        all.iter().find(|m| m.id == id)
                    });
                    squad.fields.seen[1] += usize::from(mob.is_some());
                    println!(
                        "FIELD DIED zone {zone} n{} job {} lv {} at {:.0?} by {:?}",
                        b.nation,
                        b.job,
                        b.level,
                        b.at(),
                        mob.map(|m| (m.prototype, m.level, m.max_hp, m.respawn_seconds))
                    );
                }
            }
            let kind = match by {
                Some(npc) if world.is_boss(npc) => load::KILLED_BY_BOSS,
                Some(npc) if view.iter().any(|m| m.id == npc) => load::KILLED_BY_MONSTER,
                _ => load::KILLED_BY_OTHER,
            };
            squad.load.died(kind);
            if kind == load::KILLED_BY_BOSS
                && let Some(name) = by.and_then(|npc| world.mob_name(npc))
            {
                let place = config.areas.get(area).map_or("", |a| a.name.as_str());
                squad.load.boss_kill(format!("{name} at {place}"));
            }
        }
        stepped.deaths = forgotten.len();
        if !forgotten.is_empty() {
            world.forget_bots(&forgotten);
        }
    }
    squad.load.lap(load::STRIKES, &mut mark);
    // Heals restore hunters only (never a player); experience for the kills.
    for grant in buffs {
        let recipient = &mut squad.brains[usize::from(grant.target - HUNTER_FIRST)];
        recipient.apply_buff(grant, now, &mut out, &mut squad.counters);
    }
    for (target, amount) in heals {
        let brain = &mut squad.brains[usize::from(target - HUNTER_FIRST)];
        if brain.hp > 0 && !matches!(brain.state, State::Dead { .. } | State::Away) {
            brain.hp = u16::try_from(u32::from(brain.hp) + amount)
                .unwrap_or(u16::MAX)
                .min(brain.max_hp);
            brain.dirty = true;
            squad.counters.heals += 1;
        }
    }
    for (killer, mob) in &kills {
        // Natural bots are paid by the player rules from the world's queue below.
        if *killer < bots::NATURAL_FIRST {
            squad.award(config, deps, *killer, mob);
        }
    }
    let (credits, loots) = world.take_natural();
    squad.credit_natural(config, deps, credits);
    squad.deliver_loot(config, deps, loots);
    // Levels gained or items changed: stats, skills and gear (no lock held).
    let leveled: Vec<usize> = (0..squad.brains.len())
        .filter(|&i| squad.brains[i].leveled || squad.brains[i].refit)
        .collect();
    let mut fresh: Vec<(usize, Session, bool, bool)> = Vec::new();
    let mut natural_level = false;
    if !leveled.is_empty() {
        let sessions: Vec<(usize, Session)> = {
            let hub = social.lock().unwrap();
            leveled
                .iter()
                .filter_map(|&i| {
                    hub.hunters
                        .get(&squad.brains[i].id)
                        .map(|h| (i, h.session.clone()))
                })
                .collect()
        };
        for (i, mut session) in sessions {
            let brain = &mut squad.brains[i];
            let level_up = std::mem::take(&mut brain.leveled);
            natural_level |= level_up && brain.nat.is_some();
            brain.refit = false;
            let result = if level_up {
                life::relevel(config, deps, brain, &mut session).and_then(|look| {
                    Ok(natural::fit(config, deps.catalog, brain, &mut session, now)? || look)
                })
            } else {
                natural::fit(config, deps.catalog, brain, &mut session, now)
            };
            match result {
                Ok(look) => {
                    session.position = brain.pos();
                    fresh.push((i, session, look, level_up));
                }
                Err(error) => tracing::warn!(%error, name = %brain.name, "level up failed"),
            }
        }
        for &i in &leveled {
            squad.brains[i].leveled = false;
            squad.brains[i].refit = false;
        }
    }
    squad.urgent |= natural_level;
    for b in &mut squad.brains {
        if b.gate_warps > 0 {
            squad.counters.gate_warps += std::mem::take(&mut b.gate_warps) as usize;
            squad.counters.gate_coins += std::mem::take(&mut b.gate_coins);
        }
    }
    squad.load.lap(load::PAY, &mut mark);
    let mut hub = social.lock().unwrap();
    for (i, session, look, level_up) in fresh {
        let id = squad.brains[i].id;
        let packet = crate::quest_rewards::level_packet(&session);
        if let Some(hunter) = hub.hunters.get_mut(&id) {
            hunter.session = session;
        }
        if look {
            hub.reintroduce(id);
        }
        if level_up {
            hub.broadcast_visual(id, None, None, &packet);
        }
    }
    // Bots that warped through a gate leave their claims (and chasing
    // monsters) behind; forgotten with the next tick's list.
    for brain in squad.brains.iter_mut() {
        if std::mem::take(&mut brain.left_claims) {
            squad.forget.push(brain.id);
        }
    }
    for &index in &active {
        let brain = &mut squad.brains[index];
        let position = brain.pos();
        let respawned = std::mem::take(&mut brain.respawned);
        let Some(hunter) = hub.hunters.get_mut(&brain.id) else {
            continue;
        };
        hunter.session.skills.hp = brain.hp;
        hunter.session.skills.max_hp = brain.max_hp;
        hunter.session.skills.mana = brain.supplies.mana;
        brain.show_disguise(&mut hunter.session);
        if brain.war.is_some() {
            war::mirror_hp(&mut hub, brain.id, brain.hp);
        }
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
    drop(hub);
    squad.load.lap(load::PUBLISH, &mut mark);
    stepped
}

/// Writes the changed roster rows in one transaction (the `db` lock alone).
pub(crate) fn save(lobby: &Lobby, config: &Config, squad: &mut Squad, natural_only: bool) {
    let db = lobby.db.lock().unwrap();
    // Sales of a stall committed since the last tick are applied before the
    // rows are written, or a stale bag would put the sold item back.
    squad.apply_sales(&mut lobby.social.lock().unwrap());
    let (rows, deletes) = squad.take_dirty(config, natural_only);
    if rows.is_empty() && deletes.is_empty() {
        return;
    }
    if let Err(error) = life::save_roster(&db, &rows, &deletes) {
        tracing::warn!(%error, "hunter roster not saved; trying again later");
        squad.requeue(&rows, deletes);
        return;
    }
    // (The attempts of this tick dirtied their bots' rows, saved just now.)
    if let Err(error) = crate::item_log::write(&db, &std::mem::take(&mut squad.item_log)) {
        tracing::warn!(%error, "item log not written");
    }
    drop(db);
    squad.upgrade_notices.retain(|(name, packet)| {
        if rows.iter().any(|(row, _)| row.name == *name) {
            crate::event_runtime::send_where(lobby, packet, |_| true);
            false
        } else {
            !deletes.contains(name)
        }
    });
}

/// Copy both multipliers under one guard. Separate lock calls inside a
/// struct literal would keep the first guard alive through the second call.
pub(crate) fn tick_deps<'a>(lobby: &'a Lobby, catalog: &'a Catalog) -> Deps<'a> {
    let rates = *lobby.rates.lock().unwrap();
    Deps {
        catalog,
        creation: &lobby.rules,
        exp_percent: rates.exp,
        coin_percent: rates.coin,
        starters: lobby.starters.as_ref(),
    }
}

/// One step of the hunting bots as the server's loop runs it (economy and
/// quest tables, profiles, the squad, clans, favours, boxes, stalls, saves).
pub(crate) fn tick_once(lobby: &Lobby, squad: &mut Squad, now: u64) {
    if let (Some(config), Some(world), Some(catalog)) = (
        lobby.hunt_bots.as_ref(),
        lobby.monsters.as_ref(),
        lobby.combat.as_ref(),
    ) {
        let started = std::time::Instant::now();
        let mut mark = started;
        let deps = tick_deps(lobby, catalog);
        if config.economy().is_none() {
            config.load_economy(&lobby.db.lock().unwrap(), catalog, Some(&lobby.merchants));
        }
        if config.quests().is_none() {
            config.load_quests(&lobby.db.lock().unwrap(), catalog);
        }
        if now >= squad.next_economy {
            squad.next_economy = now + 30_000;
            config.refresh_economy(&lobby.db.lock().unwrap());
        }
        squad.nat_exp = deps.exp_percent;
        squad.run_reset(config, lobby, now);
        squad.refresh_profiles(world, config, now);
        if let Some(econ) = config.economy() {
            squad.refresh_riches(world, config, econ, catalog, now);
        }
        squad.avoid_bosses(world, config, now);
        squad.gather_mages(config, now);
        let clock = chrono::Local::now().naive_local();
        squad.raid_tick(
            world,
            config,
            &lobby.db,
            now,
            (
                i64::from(chrono::Datelike::num_days_from_ce(&clock)),
                chrono::Timelike::hour(&clock),
            ),
        );
        squad.load.lap(load::PRE, &mut mark);
        squad.field_tick(world, config, lobby, now);
        squad.temple_tick(world, config, lobby, now);
        squad.war_tick(config, lobby, now);
        step(world, &lobby.social, config, &deps, squad, now);
        squad.war_strikes(config, lobby, now);
        squad.share_points(lobby);
        mark = std::time::Instant::now();
        squad.clan_tick(config, lobby, now);
        squad.human_tick(config, lobby, now);
        squad.tell_calls(now);
        squad.talk_tick(config, lobby, now);
        squad.load.lap(load::SOCIAL, &mut mark);
        // Bots always autoloot: the boxes of their parties are
        // distributed within a tick of the drop.
        if let Some(book) = &world.loot {
            book.collect_bot_party_boxes(lobby, now);
        }
        if now >= squad.next_trade {
            squad.next_trade = now + 5_000;
            squad.browse_stalls(config, lobby, now);
        }
        squad.upgrade_at_anvils(config, lobby, now);
        squad.load.lap(load::TRADE, &mut mark);
        // Natural bots' rows are written soon after a logout or level
        // and every 15 s otherwise (the stopper ends the process
        // without a chance to flush); the seeded rows are written on
        // the slow `save_seconds` cadence, which writes every dirty row.
        let natural_due = std::mem::take(&mut squad.urgent) || now >= squad.next_nat_save;
        if natural_due {
            squad.next_nat_save = now + 15_000;
        }
        squad.save_away(lobby, now);
        if natural_due
            && let Err(error) = crate::bot_points::flush(lobby, &lobby.db.lock().unwrap())
        {
            tracing::warn!(%error, "national points of the bots not written");
        }
        if now >= squad.next_save {
            squad.next_save = now + config.settings.save_seconds * 1000;
            save(lobby, config, squad, false);
        } else if natural_due {
            save(lobby, config, squad, true);
        }
        squad.load.lap(load::SAVE, &mut mark);
        squad.tick_done(config, world, now, started);
    }
}

/// Spawns the hunters after startup and steps them until the server stops.
/// Failure only logs: the server runs without hunters.
pub(crate) async fn run(lobby: Arc<Lobby>) {
    let (Some(config), Some(_), Some(_)) = (
        lobby.hunt_bots.as_ref(),
        lobby.combat.as_ref(),
        lobby.monsters.as_ref(),
    ) else {
        return;
    };
    // Town to area paths are computed once, off the async workers, before the
    // roster starts (spawn plans routes with the db and social locks held).
    let warm = lobby.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(config) = warm.hunt_bots.as_ref() {
            config.warm_routes();
        }
    })
    .await;
    let starting = lobby.clone();
    let started = tokio::task::spawn_blocking(move || {
        let (Some(config), Some(catalog)) = (starting.hunt_bots.as_ref(), starting.combat.as_ref())
        else {
            return None;
        };
        let db = starting.db.lock().unwrap();
        let mut hub = starting.social.lock().unwrap();
        match spawn(
            &mut hub,
            &db,
            config,
            catalog,
            &starting.rules,
            skills::now_ms(),
            seed_now(),
        ) {
            Ok(squad) => Some(squad),
            Err(error) => {
                tracing::error!(%error, "hunting bots could not start");
                None
            }
        }
    })
    .await;
    let Ok(Some(mut squad)) = started else {
        return;
    };
    tracing::info!(count = squad.present(), "hunting bots standing");
    let mut interval = tokio::time::interval(Duration::from_millis(config.settings.tick_ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut slow_logged = 0u64;
    // Ticks in a row that panicked.
    let mut panics = 0u32;
    loop {
        interval.tick().await;
        // A tick takes tens of milliseconds of locking and path work: keep it
        // off the async workers. The roster save runs there too.
        let tick = lobby.clone();
        let started = std::time::Instant::now();
        let stepping = tokio::task::spawn_blocking(move || {
            // A bug in one tick must not stop every bot for good: the panic
            // is logged and the next tick goes on with the same squad.
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tick_once(&tick, &mut squad, skills::now_ms());
            }));
            let failed = caught.err().map(|panic| {
                panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default()
            });
            (squad, failed)
        })
        .await;
        match stepping {
            Ok((back, failed)) => {
                squad = back;
                if let Some(message) = failed {
                    panics += 1;
                    // A lock poisoned by the panic (or a squad that fails
                    // every tick) cannot recover: stop as before.
                    if lobby.social.is_poisoned() || lobby.db.is_poisoned() || panics >= 20 {
                        tracing::error!(%message, panics, "hunting bots stopped");
                        return;
                    }
                    tracing::error!(%message, panics, "hunting bot tick panicked; going on");
                } else {
                    panics = 0;
                }
            }
            Err(error) => {
                tracing::error!(%error, "hunting bots stopped");
                return;
            }
        }
        // A tick longer than its interval slows every bot down: say so (at
        // most once a minute) so it shows in the log.
        let took = started.elapsed();
        let now = skills::now_ms();
        if took.as_millis() > u128::from(config.settings.tick_ms) && now >= slow_logged {
            slow_logged = now + 60_000;
            tracing::warn!(
                ms = took.as_millis() as u64,
                "hunting bot tick ran over its interval"
            );
        }
    }
}
