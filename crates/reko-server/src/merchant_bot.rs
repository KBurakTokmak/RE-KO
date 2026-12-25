//! Server-only merchant bots: fake characters that stand in towns with an open
//! native selling stall so real players can buy from them (owner request).
//!
//! A bot has a `Session` (name, look, position) but no socket, account or
//! database rows, and lives in `Hub::bots`, never in `Hub::players`. Everything
//! that works on online players (counts, rosters, rankings, parties, trades,
//! letters, whispers, combat and skills) therefore cannot see it. Players see
//! it through the normal region lists and user-in records, and buy through the
//! player merchant path (`merchant.rs`), which skips the seller's bag and
//! wallet for a bot. The Noah a bot receives leaves the economy.
//!
//! The data (stall spots, counts, product pools, prices, gear looks, names and
//! messages) lives in `world_reference_rules` rows of table `MERCHANT_BOT`,
//! shipped by migrations 045 to 050 from `data/merchant-bots.json`. Equipment is not
//! listed: it is drawn from the item catalog by the filters in the settings row.
//! Stock is runtime state, generated at server start and again every few hours
//! (a random interval per bot), or soon after a stall sells out.
use crate::{
    bots::{self, MERCHANT_FIRST, MERCHANT_MAX, Rng, name_reserved, reserve},
    characters::Character,
    combat::{self, Catalog},
    lobby::Lobby,
    merchant,
    movement::Position,
    social::Hub,
    starter::Item,
    trade,
    world_entry::Session,
};
use reko_assets::CellValue;
use rusqlite::Connection;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

/// Native stall size.
const SLOTS: usize = 12;
/// Items cheaper than this (NPC buy price) are not sold: a percentage of a tiny
/// price cannot be both tidy and above the NPC sell-back.
const MIN_UNIT_PRICE: u64 = 100;
/// How often the restock check runs.
const TICK: Duration = Duration::from_secs(30);

/// Picks a pool item by weight; uniform when every weight is 1.
fn pick_weighted<'a>(rng: &mut Rng, items: &'a [Product]) -> Option<&'a Product> {
    let total: u64 = items.iter().map(|p| p.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.range(0, total - 1);
    items.iter().find(|p| {
        let hit = roll < p.weight;
        roll = roll.saturating_sub(p.weight);
        hit
    })
}

// ---- Configuration -------------------------------------------------------

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct Settings {
    restock_minutes: [u64; 2],
    sold_out_restock_minutes: [u64; 2],
    listings: [usize; 2],
    price_percent: [u64; 2],
    weights: BTreeMap<String, u64>,
    max_per_stall: BTreeMap<String, usize>,
    equipment_kinds: Vec<i32>,
    equipment_grades: Vec<i32>,
    normal_plus: [u32; 2],
    high_plus: [u32; 2],
    respect_shop_rules: bool,
    fragment_first_price: [u64; 2],
    fragment_step: [u64; 2],
    fragment_round: u64,
    high_plus_round: u64,
    /// Price band of each high plus level (`"7"` .. `"10"`); an item's value
    /// places its price inside the band.
    high_plus_price: BTreeMap<String, [u64; 2]>,
    /// Relative chance of each normal plus level (+1, +2, ...).
    normal_plus_weights: Vec<u64>,
    /// Relative chance of each high plus level (+7, +8, ...).
    high_plus_weights: Vec<u64>,
    /// No gear is listed below this price.
    min_gear_price: u64,
    /// Price of a +0 item of value 0 and of value 1 (see `Gear::value`).
    gear_base_price: [u64; 2],
    /// Price factor of normal gear per plus level (+1, +2, ...).
    plus_multipliers: Vec<f64>,
    /// Normal gear prices are rounded to this.
    #[serde(default = "default_gear_round")]
    gear_round: u64,
    level: [u8; 2],
    /// Ordinary items (not quest materials) whose NPC price is lower are not stocked.
    #[serde(default)]
    min_price: u64,
    /// Gear below this required level (item table column 26) is not stocked.
    #[serde(default)]
    min_equipment_level: i32,
    /// Pool items with a `price` band are priced in that band, rounded to this.
    #[serde(default = "default_fixed_price_round")]
    fixed_price_round: u64,
    /// Minutes between a bot's merchant messages (random in this range).
    #[serde(default = "default_advert_minutes")]
    advert_minutes: [u64; 2],
}

fn default_gear_round() -> u64 {
    10_000
}

fn default_fixed_price_round() -> u64 {
    50_000
}

fn default_advert_minutes() -> [u64; 2] {
    [8, 15]
}

#[derive(Deserialize, Clone, Debug)]
struct Spot {
    zone: u8,
    nation: u8,
    x: u16,
    z: u16,
    #[serde(default)]
    y: i16,
}

#[derive(Deserialize, Clone, Debug)]
struct PoolItem {
    id: u32,
    min: u16,
    max: u16,
    /// Fixed price band; ignores the NPC price.
    #[serde(default)]
    price: Option<[u64; 2]>,
    /// Relative chance of being picked within the pool.
    #[serde(default = "default_weight")]
    weight: u64,
}

fn default_weight() -> u64 {
    1
}

#[derive(Deserialize, Clone, Debug)]
struct Pool {
    name: String,
    items: Vec<PoolItem>,
}

#[derive(Deserialize, Clone, Debug)]
struct Look {
    nation: u8,
    race: u8,
    class: u16,
    level: [u8; 2],
    equipment: BTreeMap<String, u32>,
}

#[derive(Deserialize, Clone, Debug)]
struct NameParts {
    first: Vec<String>,
    last: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
struct Names {
    karus: NameParts,
    elmorad: NameParts,
}

#[derive(Deserialize, Clone, Debug)]
struct Adverts {
    #[serde(flatten)]
    by_category: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Rule {
    Settings(Box<Settings>),
    Spot(Spot),
    Pool(Pool),
    Look(Look),
    Names(Names),
    Adverts(Adverts),
}

/// Parsed and checked `MERCHANT_BOT` rows.
pub(crate) struct Config {
    settings: Settings,
    spots: Vec<Spot>,
    pools: HashMap<String, Vec<PoolItem>>,
    looks: Vec<Look>,
    names: Names,
    adverts: Adverts,
}

impl Config {
    /// `None` when the save has no `MERCHANT_BOT` rows (bots are off).
    pub(crate) fn load(db: &Connection) -> anyhow::Result<Option<Self>> {
        let mut query = db.prepare(
            "SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' ORDER BY rule_id",
        )?;
        let rows = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if rows.is_empty() {
            return Ok(None);
        }
        let mut settings = None;
        let mut spots = Vec::new();
        let mut pools: HashMap<String, Vec<PoolItem>> = HashMap::new();
        let mut looks = Vec::new();
        let (mut names, mut adverts) = (None, None);
        for row in rows {
            match serde_json::from_str::<Rule>(&row)? {
                Rule::Settings(value) => {
                    anyhow::ensure!(settings.replace(*value).is_none(), "two settings rows");
                }
                Rule::Spot(spot) => spots.push(spot),
                Rule::Pool(pool) => {
                    pools.entry(pool.name).or_default().extend(pool.items);
                }
                Rule::Look(look) => looks.push(look),
                Rule::Names(value) => names = Some(value),
                Rule::Adverts(value) => adverts = Some(value),
            }
        }
        let config = Self {
            settings: settings.ok_or_else(|| anyhow::anyhow!("missing settings row"))?,
            spots,
            pools,
            looks,
            names: names.ok_or_else(|| anyhow::anyhow!("missing names row"))?,
            adverts: adverts.ok_or_else(|| anyhow::anyhow!("missing adverts row"))?,
        };
        config.check()?;
        Ok(Some(config))
    }

    fn check(&self) -> anyhow::Result<()> {
        let s = &self.settings;
        let ordered = |range: [u64; 2]| range[0] <= range[1];
        anyhow::ensure!(
            ordered(s.restock_minutes)
                && s.restock_minutes[0] > 0
                && ordered(s.sold_out_restock_minutes)
                && s.sold_out_restock_minutes[0] > 0
                && ordered(s.price_percent)
                && (1..=99).contains(&s.price_percent[0])
                && s.price_percent[1] <= 99
                && ordered(s.fragment_first_price)
                && ordered(s.fragment_step)
                && s.fragment_round > 0
                && s.high_plus_round > 0
                && s.fixed_price_round > 0
                && ordered(s.advert_minutes)
                && s.advert_minutes[0] > 0
                && s.normal_plus[0] <= s.normal_plus[1]
                && s.high_plus[0] <= s.high_plus[1]
                && s.high_plus[0] > s.normal_plus[1]
                && s.high_plus[1] <= 10
                && s.min_gear_price > 0
                && s.min_gear_price < u64::from(trade::COIN_MAX)
                && ordered(s.gear_base_price)
                && s.gear_base_price[1] < u64::from(trade::COIN_MAX)
                && s.gear_round > 0
                && s.plus_multipliers.len() >= s.normal_plus[1] as usize
                && s.plus_multipliers.iter().all(|m| m.is_finite() && *m > 0.0)
                && s.normal_plus_weights.iter().sum::<u64>() > 0
                && s.high_plus_weights.iter().sum::<u64>() > 0
                && s.listings[0] >= 1
                && s.listings[0] <= s.listings[1]
                && s.level[0] <= s.level[1],
            "invalid merchant bot settings"
        );
        for band in s.high_plus_price.values() {
            anyhow::ensure!(
                band[0] > 0 && band[0] <= band[1] && band[1] < u64::from(trade::COIN_MAX),
                "invalid high-plus price band"
            );
        }
        for plus in s.high_plus[0]..=s.high_plus[1] {
            anyhow::ensure!(
                s.high_plus_price.contains_key(&plus.to_string()),
                "no price band for +{plus}"
            );
        }
        for item in self.pools.values().flatten() {
            if let Some(band) = item.price {
                anyhow::ensure!(
                    band[0] > 0 && band[0] <= band[1] && band[1] < u64::from(trade::COIN_MAX),
                    "invalid fixed price band for {}",
                    item.id
                );
            }
            anyhow::ensure!(item.weight > 0, "zero weight for {}", item.id);
        }
        for look in &self.looks {
            anyhow::ensure!(
                look.level[0] <= look.level[1]
                    && usize::from(look.nation) == if look.race < 10 { 1 } else { 2 }
                    && !look.equipment.is_empty()
                    && look
                        .equipment
                        .keys()
                        .all(|slot| slot.parse::<usize>().is_ok_and(|slot| slot < 14)),
                "invalid merchant bot look"
            );
        }
        anyhow::ensure!(
            self.spots.len() <= MERCHANT_MAX
                && self.spots.iter().all(|spot| matches!(spot.nation, 1 | 2)),
            "invalid merchant bot spots"
        );
        for nation in [1, 2] {
            anyhow::ensure!(
                self.looks.iter().any(|look| look.nation == nation),
                "no merchant bot look for nation {nation}"
            );
        }
        for advert in self.adverts.by_category.values().flatten() {
            anyhow::ensure!(
                advert.len() <= 40 && advert.bytes().all(|b| (32..127).contains(&b)),
                "invalid merchant message {advert:?}"
            );
        }
        Ok(())
    }
}

// ---- NPC shop rules ------------------------------------------------------

/// The owner's NPC shop restrictions (`SHOP_EXCLUDED_*`, `SHOP_MAX_GRADE`),
/// which bots follow for normal equipment when `respect_shop_rules` is set.
#[derive(Default)]
pub(crate) struct ShopRules {
    families: HashSet<u32>,
    items: HashSet<u32>,
    max_grade: HashMap<i32, i32>,
}

impl ShopRules {
    pub(crate) fn load(db: &Connection) -> rusqlite::Result<Self> {
        let mut rules = Self::default();
        let mut query = db.prepare(
            "SELECT table_name,rule_id,COALESCE(CAST(json_extract(data,'$.max_grade') AS INTEGER),0)
             FROM world_reference_rules
             WHERE table_name IN ('SHOP_EXCLUDED_FAMILY','SHOP_EXCLUDED_ITEM','SHOP_MAX_GRADE')",
        )?;
        let rows = query.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i32>(2)?,
            ))
        })?;
        for row in rows {
            let (table, key, cap) = row?;
            match table.as_str() {
                "SHOP_EXCLUDED_FAMILY" => {
                    rules.families.insert(key as u32);
                }
                "SHOP_EXCLUDED_ITEM" => {
                    rules.items.insert(key as u32);
                }
                _ => {
                    rules.max_grade.insert(key as i32, cap);
                }
            }
        }
        Ok(rules)
    }

    pub(crate) fn allows(&self, id: u32, group: i32, grade: i32) -> bool {
        !self.families.contains(&(id / 1_000_000))
            && !self.items.contains(&id)
            && !self.max_grade.get(&group).is_some_and(|cap| grade > *cap)
    }
}

// ---- Products and pricing ------------------------------------------------

/// An item the bots may stock, with its NPC buy price.
#[derive(Clone, Debug)]
struct Product {
    id: u32,
    /// NPC buy price of one unit (item table price times the extension factor).
    unit: u64,
    min: u16,
    max: u16,
    durability: u16,
    /// Fixed price band from the pool row.
    fixed: Option<[u64; 2]>,
    /// Relative chance within its pool.
    weight: u64,
}

/// A gear candidate: one upgrade row of a base item.
#[derive(Clone, Debug)]
struct Gear {
    product: Product,
    plus: u32,
    /// Worth of the base item in `0..=1`: required level and NPC price.
    value: f64,
    /// Lowest price that is still above what an NPC pays back.
    floor: u64,
}

/// Share of an item's value that comes from its required level (the rest is
/// its NPC price relative to the other gear of the same kind).
const LEVEL_WEIGHT: f64 = 0.7;
/// Random spread of a high-plus price around its value position.
const HIGH_PLUS_JITTER: f64 = 0.05;
/// Required levels from which the level score starts and where it is full.
const VALUE_LEVELS: [f64; 2] = [40.0, 64.0];

/// Value of an item in `0..=1` from its required level and the position of
/// its NPC price among the eligible items of its kind.
fn gear_value(level: i32, price: u64, range: (u64, u64)) -> f64 {
    let level_score = ((f64::from(level) - VALUE_LEVELS[0]) / (VALUE_LEVELS[1] - VALUE_LEVELS[0]))
        .clamp(0.0, 1.0);
    let price_score = if range.1 > range.0 {
        ((price.saturating_sub(range.0)) as f64 / (range.1 - range.0) as f64).clamp(0.0, 1.0)
    } else {
        1.0
    };
    LEVEL_WEIGHT * level_score + (1.0 - LEVEL_WEIGHT) * price_score
}

/// NPC buy price of one unit, as `shops::trade` computes it before tariffs.
pub(crate) fn npc_unit_price(catalog: &Catalog, id: u32) -> Option<u64> {
    let (row, ext) = catalog.item(id)?;
    u64::try_from(combat::integer(row, 20))
        .ok()?
        .checked_mul(u64::try_from(combat::integer(ext?, 13)).ok()?)
}

fn product(
    catalog: &Catalog,
    id: u32,
    min: u16,
    max: u16,
    fixed: Option<[u64; 2]>,
    weight: u64,
) -> Option<Product> {
    let (row, ext) = catalog.item(id)?;
    let ext = ext?;
    // An NPC paying the full price back (sell flag 1) could never be undercut.
    if combat::integer(row, 21) == 1 {
        return None;
    }
    let stackable = trade::tradable(catalog, id).ok()?;
    // A fixed price band replaces the NPC price, so such items need none.
    let unit =
        npc_unit_price(catalog, id).filter(|&unit| unit >= MIN_UNIT_PRICE || fixed.is_some())?;
    let (min, max) = if stackable {
        let limit = trade::stack_limit(catalog, id);
        (min.clamp(1, limit), max.clamp(min.max(1), limit))
    } else {
        (1, 1)
    };
    Some(Product {
        id,
        unit,
        min,
        max,
        durability: u16::try_from(combat::integer(row, 19) + combat::integer(ext, 12)).ok()?,
        fixed,
        weight,
    })
}

/// Picks a plus level by its weight (levels without items are skipped), then
/// a random item of that level.
fn pick_gear<'a>(gear: &'a [Gear], first: u32, weights: &[u64], rng: &mut Rng) -> Option<&'a Gear> {
    let levels: Vec<(u32, u64)> = gear
        .iter()
        .map(|g| g.plus)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|plus| {
            let weight = weights.get((plus - first) as usize).copied().unwrap_or(1);
            (plus, weight)
        })
        .collect();
    let total: u64 = levels.iter().map(|&(_, w)| w).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.range(0, total - 1);
    let plus = levels
        .iter()
        .find(|&&(_, w)| {
            let hit = roll < w;
            roll = roll.saturating_sub(w);
            hit
        })?
        .0;
    let count = gear.iter().filter(|g| g.plus == plus).count();
    gear.iter()
        .filter(|g| g.plus == plus)
        .nth(rng.range(0, count as u64 - 1) as usize)
}

/// Rounds `raw` to the coarsest tidy value (two significant digits first)
/// that stays within `min..=max`.
fn tidy(raw: u64, min: u64, max: u64) -> u64 {
    let digits = raw.max(1).ilog10() + 1;
    for significant in 2..=digits {
        let step = 10u64.pow(digits - significant);
        let value = (raw + step / 2) / step * step;
        if (min..=max).contains(&value) {
            return value;
        }
    }
    raw.clamp(min, max)
}

/// Bounds of an ordinary price: `percent` of the NPC price, rounded inward.
fn price_bounds(unit: u64, percent: [u64; 2]) -> (u64, u64) {
    ((unit * percent[0]).div_ceil(100), unit * percent[1] / 100)
}

/// Rounds a price down to a multiple of `step` without leaving `min..=max`.
fn round_within(rng: &mut Rng, min: u64, max: u64, step: u64) -> u64 {
    let first = min.div_ceil(step) * step;
    let last = max / step * step;
    if first > last {
        return rng.range(min, max);
    }
    first + step * rng.range(0, (last - first) / step)
}

// ---- Stock ---------------------------------------------------------------

pub(crate) struct Line {
    pub item: Item,
    pub price: u32,
}

pub(crate) struct Stock {
    pub advert: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Category {
    Scrolls,
    Materials,
    Equipment,
    Chests,
    Fragments,
    HighPlus,
    Uniques,
}

impl Category {
    const ALL: [Self; 7] = [
        Self::Scrolls,
        Self::Materials,
        Self::Equipment,
        Self::Chests,
        Self::Fragments,
        Self::HighPlus,
        Self::Uniques,
    ];
    fn key(self) -> &'static str {
        match self {
            Self::Scrolls => "scrolls",
            Self::Materials => "materials",
            Self::Equipment => "equipment",
            Self::Chests => "chests",
            Self::Fragments => "fragments",
            Self::HighPlus => "high_plus",
            Self::Uniques => "uniques",
        }
    }
}

/// Owner rule: what a unique weapon or shield costs at +0, from the weakest to
/// the best (`unique_price`).
const UNIQUE_PRICE: [f64; 2] = [5_000_000.0, 45_000_000.0];
/// What one try with a Blessed Upgrade Scroll costs (the scroll and the anvil):
/// each step up to +4 adds this much.
const UNIQUE_STEP: f64 = 2_650_000.0;
/// From +5 to +7 a unique costs what making it does: the tries lost at these odds
/// are paid too. The odds beyond would end above all the Noah there is, so
/// +8 to +10 cost this many times the level before.
const UNIQUE_ODDS: [f64; 3] = [0.7, 0.5, 0.25];
/// Gear the market does not list (all low class, some middle class) has one NPC
/// price from +3 up. From +4 to +10 it costs this many times that (owner rule: dearer
/// with the upgrade risk, but gently, as low class prices are low).
const UNLISTED_PLUS: [f64; 7] = [1.25, 1.6, 2.25, 4.0, 8.0, 16.0, 32.0];
const UNIQUE_HIGH: [f64; 3] = [2.5, 1.8, 1.5];
/// No price above this (a character holds 2.1 billion).
const UNIQUE_MAX: f64 = 2_000_000_000.0;
/// Compounding takes three accessories of one level for one of the next, so each
/// level costs this many times the one before (owner rule).
const COMPOUND_FACTOR: u64 = 3;
/// The reverse level each plus level becomes at the anvil. Owner rule: a reverse
/// item costs about what its plus counterpart does.
const REVERSE_LEVELS: [(u32, u32); 4] = [(7, 1), (8, 5), (9, 11), (10, 21)];
/// What each reverse level beyond the last counterpart adds.
const REVERSE_GROWTH: f64 = 1.03;
/// Bonus points (`unique_bonus`) that count as the best.
const UNIQUE_BEST_BONUS: f64 = 80.0;

/// How good each unique weapon and shield of the game is (0 to 1) and its plus
/// level: 60 % its attack or defence next to the best unique of its kind, 40 %
/// its bonuses.
fn unique_quality(catalog: &Catalog) -> HashMap<u32, (f64, u32)> {
    let main = |id: u32| {
        catalog.item(id).map_or((0, 0), |(row, ext)| {
            let extra = |c| ext.map_or(0, |e| combat::integer(e, c).max(0));
            let attack = combat::integer(row, 15).max(0) + extra(8);
            let defence = combat::integer(row, 22).max(0) + extra(14);
            (combat::integer(row, 10), attack + defence)
        })
    };
    let ids: Vec<u32> = catalog
        .item_ids()
        .filter(|&id| id / 100_000_000 == 1 && crate::unique_notice::is_unique(catalog, id))
        .collect();
    let mut best: HashMap<i32, i32> = HashMap::new();
    for &id in &ids {
        if crate::upgrading::plus_level(catalog, id) == 0 {
            let (kind, value) = main(id);
            let top = best.entry(kind).or_insert(1);
            *top = (*top).max(value);
        }
    }
    ids.into_iter()
        .filter_map(|id| {
            let (_, ext) = catalog.item(id)?;
            let ext = ext?;
            let (kind, value) = main(id);
            let power = f64::from(value) / f64::from(*best.get(&kind)?);
            let bonus = f64::from(unique_bonus(ext)) / UNIQUE_BEST_BONUS;
            // (Reverse uniques are priced by their plus counterpart.)
            if combat::integer(ext, 7) == 12 {
                return None;
            }
            let plus = crate::upgrading::plus_level(catalog, id);
            Some((id, (0.6 * power.min(1.0) + 0.4 * bonus.min(1.0), plus)))
        })
        .collect()
}

/// Noah per point of `accessory_points`, and the least a unique accessory costs.
const ACCESSORY_POINT: f64 = 350_000.0;
const ACCESSORY_LEAST: f64 = 5_000_000.0;

/// How good an accessory is: defence one point, a stat point three, element
/// damage one and a half, resistances and health a tenth. At `ACCESSORY_POINT`
/// it gives about what the plain uniques of the market's list cost.
fn accessory_points(ext: &[CellValue]) -> f64 {
    let sum = |from: usize, to: usize| -> f64 {
        (from..=to)
            .map(|c| f64::from(combat::integer(ext, c).max(0)))
            .sum()
    };
    sum(14, 14)
        + 3.0 * sum(30, 34)
        + 1.5 * sum(21, 24)
        + sum(15, 20) / 3.0
        + (sum(35, 36) + sum(37, 42)) / 10.0
}

/// The price of a unique accessory the market does not list: one of the rings out
/// of the fragments, or the same earring as a listed one on another base.
fn accessory_price(catalog: &Catalog, id: u32) -> Option<u32> {
    let (row, ext) = catalog.item(id)?;
    ((91..=94).contains(&combat::integer(row, 10)) && crate::unique_notice::is_unique(catalog, id))
        .then_some(())?;
    let raw = ACCESSORY_POINT * accessory_points(ext?);
    Some(rounded(raw.max(ACCESSORY_LEAST)))
}

/// What the owner set for these unique accessories at +0, lowest and highest, in
/// millions of Noah. Their plus levels follow (`COMPOUND_FACTOR`).
const ACCESSORY_SET: [(&str, [u32; 2]); 17] = [
    ("Foverin", [80, 90]),
    ("Flame Ring", [68, 72]),
    ("Shio Tears", [48, 52]),
    ("Imir Ring", [43, 47]),
    ("Diamond Ring", [80, 90]),
    ("Platinum Ring", [80, 90]),
    ("Elf Ring", [80, 90]),
    ("Crystal Ring", [33, 37]),
    ("Agate Ring", [33, 37]),
    ("Lobo Pendant", [30, 40]),
    ("Lupus Pendant", [30, 40]),
    ("Lycaon Pendant", [30, 40]),
    ("Warrior Pendant", [57, 63]),
    ("Crystal Necklace", [35, 45]),
    ("Glass Belt", [95, 105]),
    ("Skeleton Belt", [38, 42]),
    ("Crystal Belt", [33, 37]),
];

/// The +0 unique accessories of `ACCESSORY_SET`, on whatever base they are.
fn set_accessories(catalog: &Catalog) -> HashMap<u32, [u32; 2]> {
    let mut found = HashMap::new();
    for base in catalog.base_ids() {
        let Some((row, _)) = catalog.item(base) else {
            continue;
        };
        if !(91..=94).contains(&combat::integer(row, 10)) {
            continue;
        }
        for ext in catalog.extension_rows(combat::integer(row, 1) as u8) {
            let number = combat::integer(ext, 0);
            if !(0..1000).contains(&number) || !row_of(ext, base) {
                continue;
            }
            let id = base + number as u32;
            let name = crate::accessory::family(crate::accessory::header(ext));
            if crate::unique_notice::is_unique(catalog, id)
                && crate::upgrading::plus_level(catalog, id) == 0
                && let Some((_, range)) = ACCESSORY_SET
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
            {
                found.insert(id, *range);
            }
        }
    }
    found
}

/// Whether an extension row belongs to a base item (0: to all of its group).
fn row_of(ext: &[CellValue], base: u32) -> bool {
    let owner = combat::integer(ext, 2);
    owner == 0 || owner as u32 == base
}

/// Each accessory that compounding makes: the +0 one it takes and its level.
fn compounds(catalog: &Catalog) -> HashMap<u32, (u32, u32)> {
    let mut found = HashMap::new();
    for base in catalog.base_ids() {
        let Some((row, _)) = catalog.item(base) else {
            continue;
        };
        if !(91..=94).contains(&combat::integer(row, 10)) {
            continue;
        }
        let mut plain: HashMap<&str, u32> = HashMap::new();
        let mut made: Vec<(&str, u32, u32)> = Vec::new();
        for ext in catalog.extension_rows(combat::integer(row, 1) as u8) {
            let number = combat::integer(ext, 0);
            if !(0..1000).contains(&number) || !row_of(ext, base) {
                continue;
            }
            let id = base + number as u32;
            let name = crate::accessory::family(crate::accessory::header(ext));
            match crate::upgrading::plus_level(catalog, id) {
                0 => {
                    let first = plain.entry(name).or_insert(id);
                    *first = id.min(*first);
                }
                level @ 1..=crate::accessory::TOP_LEVEL => made.push((name, id, level)),
                _ => {}
            }
        }
        for (name, id, level) in made {
            if let Some(&origin) = plain.get(name) {
                found.insert(id, (origin, level));
            }
        }
    }
    found
}

/// The base item number a reverse one was made from: the anvil's conversions
/// add 1 or 10 to a weapon's number and 10,000 to an armour's. Both carry the
/// same name, but for a few spelled differently.
fn reverse_origin(catalog: &Catalog, number: u32) -> Option<u32> {
    let name = |number: u32| match catalog.item(number * 1000)?.0.get(2) {
        Some(CellValue::String(name)) => Some(name.trim()),
        _ => None,
    };
    let own = name(number);
    let usual = if number / 100_000 == 1 { 1 } else { 10_000 };
    [1, 10, 10_000]
        .into_iter()
        .filter_map(|step| number.checked_sub(step))
        .find(|&origin| own.is_some() && name(origin) == own)
        .or_else(|| {
            number
                .checked_sub(usual)
                .filter(|&origin| name(origin).is_some())
        })
}

/// The bonuses of a unique in points: element damage counts once, defence
/// against a weapon kind twice, a drain three times, a stat four times,
/// resistances half and HP and MP a fifth.
fn unique_bonus(ext: &[CellValue]) -> i32 {
    let sum = |from: usize, to: usize| -> i32 {
        (from..=to).map(|c| combat::integer(ext, c).max(0)).sum()
    };
    sum(21, 24)
        + 2 * sum(15, 20)
        + 3 * sum(25, 29)
        + 4 * sum(30, 34)
        + sum(37, 42) / 2
        + sum(35, 36) / 5
}

/// Config plus everything derived from the item catalog.
pub(crate) struct Market {
    config: Config,
    scrolls: Vec<Product>,
    materials: Vec<Product>,
    chests: Vec<Product>,
    /// Ordered by item id (Arrogance first).
    fragments: Vec<Product>,
    equipment: Vec<Gear>,
    high_plus: Vec<Gear>,
    /// Unique items (monster drops) with fixed price bands.
    uniques: Vec<Product>,
    /// The +1 of each unique of the pool and the +0 it is made from: a unique
    /// with plus levels is worth at least the +0 one.
    unlocked: HashMap<u32, u32>,
    /// See `unique_quality`.
    unique_quality: HashMap<u32, (f64, u32)>,
    /// The real unique of a base item number at +7 to +10.
    unique_plus: HashMap<(u32, u32), u32>,
    /// See `set_accessories`.
    set_accessories: HashMap<u32, [u32; 2]>,
    /// See `compounds`.
    compounds: HashMap<u32, (u32, u32)>,
    /// What an outside owner asks for a fragment (`link_fragments`).
    fragment_values: HashMap<u32, u32>,
}

/// A price as sellers write it, never above `UNIQUE_MAX`.
fn rounded(raw: f64) -> u32 {
    let step = match raw {
        raw if raw < 1_000_000.0 => 1_000.0,
        raw if raw < 100_000_000.0 => 50_000.0,
        _ => 1_000_000.0,
    };
    ((raw.min(UNIQUE_MAX) / step).floor() * step) as u32
}

/// The `UNLISTED_PLUS` factor of upgraded low, middle or high class gear.
fn unlisted_plus(catalog: &Catalog, id: u32) -> Option<f64> {
    let (row, Some(ext)) = catalog.item(id)? else {
        return None;
    };
    let plus = crate::upgrading::plus_level(catalog, id) as usize;
    (matches!(id / 100_000_000, 1 | 2)
        && combat::integer(ext, 7) == 5
        && (1..=3).contains(&combat::integer(row, 36)))
    .then(|| UNLISTED_PLUS.get(plus.checked_sub(4)?).copied())
    .flatten()
}

impl Market {
    /// The market price of a unique weapon or shield (owner rule): by how good it
    /// is, from 5 million for a +0 one, more with each plus level; and that of an
    /// accessory the owner set. `None` for anything else.
    fn unique_price(&self, id: u32, rng: &mut Rng) -> Option<u32> {
        if let Some(&[low, high]) = self.set_accessories.get(&id) {
            // (In steps of half a million.)
            let steps = rng.range(u64::from(low) * 2, u64::from(high) * 2);
            return Some(steps as u32 * 500_000);
        }
        let &(quality, plus) = self.unique_quality.get(&id)?;
        let [low, high] = UNIQUE_PRICE;
        let mut raw = low + quality.powi(3) * (high - low);
        for level in 1..=plus as usize {
            raw = match level {
                0..=4 => raw + UNIQUE_STEP,
                5..=7 => (raw + UNIQUE_STEP) / UNIQUE_ODDS[level - 5],
                _ => raw * UNIQUE_HIGH.get(level - 8).copied().unwrap_or(1.0),
            };
        }
        let jitter = 1.0 + rng.range(0, 500) as f64 / 10_000.0;
        Some(rounded(raw * jitter))
    }

    /// The market price of a reverse item: that of its plus counterpart
    /// (`REVERSE_LEVELS`), the levels between rising evenly. `None` for any
    /// other item and when the market has no price for the counterpart.
    fn reverse_price(&self, catalog: &Catalog, id: u32, rng: &mut Rng) -> Option<u32> {
        let (base, Some(ext)) = catalog.item(id)? else {
            return None;
        };
        let grade = combat::integer(ext, 7);
        if !matches!(grade, 11 | 12) {
            return None;
        }
        let level = combat::extension_level(combat::integer(base, 1), ext)?.max(1);
        let number = reverse_origin(catalog, id / 1000)?;
        let mut counterpart = |plus: u32| -> Option<f64> {
            let unique = self.unique_plus.get(&(number, plus)).copied();
            let plain = Some(number * 1000 + plus).filter(|&id| {
                crate::upgrading::plus_level(catalog, id) == plus
                    && !crate::unique_notice::is_unique(catalog, id)
            });
            let id = if grade == 12 {
                unique.or(plain)
            } else {
                plain.or(unique)
            }?;
            self.price_item(catalog, id, rng).map(f64::from)
        };
        let at = REVERSE_LEVELS
            .iter()
            .rposition(|&(_, from)| from <= level)?;
        let (plus, from) = REVERSE_LEVELS[at];
        let low = counterpart(plus)?;
        let steps = level - from;
        let raw = match REVERSE_LEVELS.get(at + 1).filter(|_| steps > 0) {
            Some(&(next, to)) => {
                let high = counterpart(next)?.max(low);
                low * (high / low).powf(f64::from(steps) / f64::from(to - from))
            }
            None => low * REVERSE_GROWTH.powi(steps as i32),
        };
        Some(rounded(raw))
    }

    /// The market price of an accessory made by compounding.
    fn compound_price(&self, price: Option<u32>, level: u32) -> Option<u32> {
        let price = u64::from(price?) * COMPOUND_FACTOR.pow(level);
        Some(price.min(UNIQUE_MAX as u64) as u32)
    }

    /// The prices of the fragments bots sell, by what is in them.
    pub(crate) fn link_fragments(&mut self, prices: HashMap<u32, u32>) {
        self.fragment_values = prices;
    }

    /// Reads from the upgrade table which +1 each unique of the pool becomes.
    pub(crate) fn link_uniques(&mut self, first_plus: impl Fn(u32) -> Option<u32>) {
        self.unlocked = self
            .uniques
            .iter()
            .filter_map(|p| Some((first_plus(p.id)?, p.id)))
            .collect();
        // The plus levels are judged by the +0 piece they are made from.
        let plain: Vec<(u32, f64)> = self
            .unique_quality
            .iter()
            .filter(|(_, (_, plus))| *plus == 0)
            .map(|(&id, &(quality, _))| (id, quality))
            .collect();
        for (id, quality) in plain {
            let Some(first) = first_plus(id) else {
                continue;
            };
            for (plus, id) in (1..=10).zip(first..) {
                if let Some(own) = self
                    .unique_quality
                    .get_mut(&id)
                    .filter(|(_, own)| *own == plus)
                {
                    own.0 = quality;
                }
            }
        }
    }

    /// `None` when the save carries no merchant bot rows.
    pub(crate) fn load(db: &Connection, catalog: &Catalog) -> anyhow::Result<Option<Self>> {
        let Some(config) = Config::load(db)? else {
            return Ok(None);
        };
        Ok(Some(Self::build(config, catalog, &ShopRules::load(db)?)))
    }

    pub(crate) fn build(config: Config, catalog: &Catalog, shop: &ShopRules) -> Self {
        let pool = |name: &str, min_price: u64| -> Vec<Product> {
            let mut items: Vec<_> = config
                .pools
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    product(
                        catalog,
                        item.id,
                        item.min,
                        item.max,
                        item.price,
                        item.weight,
                    )
                })
                .filter(|p| p.fixed.is_some() || p.unit >= min_price)
                .collect();
            items.sort_by_key(|p| p.id);
            items.dedup_by_key(|p| p.id);
            items
        };
        let s = &config.settings;
        let mut equipment = Vec::new();
        let mut high_plus = Vec::new();
        let mut bases: Vec<u32> = catalog.base_ids().collect();
        bases.sort_unstable();
        // The selling group (column 35) is not a filter: a client copy
        // may zero it, and every eligible original item has one.
        let eligible: Vec<(u32, i32, i32, i32)> = bases
            .into_iter()
            .filter_map(|base| {
                let (row, _) = catalog.item(base)?;
                let (grade, group) = (combat::integer(row, 36), combat::integer(row, 35));
                (s.equipment_kinds.contains(&combat::integer(row, 10))
                    && s.equipment_grades.contains(&grade)
                    && combat::integer(row, 13) == 0
                    && combat::integer(row, 26) >= s.min_equipment_level)
                    .then_some((base, grade, group, combat::integer(row, 10)))
            })
            .collect();
        // NPC price range of the eligible items of each kind.
        let mut ranges: HashMap<i32, (u64, u64)> = HashMap::new();
        for &(base, _, _, kind) in &eligible {
            let price = catalog
                .item(base)
                .map_or(0, |(row, _)| combat::integer(row, 20).max(0) as u64);
            let range = ranges.entry(kind).or_insert((price, price));
            range.0 = range.0.min(price);
            range.1 = range.1.max(price);
        }
        for (base, grade, group, kind) in eligible {
            let Some((row, _)) = catalog.item(base) else {
                continue;
            };
            let value = gear_value(
                combat::integer(row, 26),
                combat::integer(row, 20).max(0) as u64,
                ranges[&kind],
            );
            for plus in s.normal_plus[0].max(1)..=s.high_plus[1] {
                let id = base + plus;
                let Some((_, Some(ext))) = catalog.item(id) else {
                    continue;
                };
                // Plus levels are the extension rows named "Upgrade". Only they print
                // an item class in the native tooltip, so +0 gear is never stocked.
                if !matches!(ext.get(1), Some(CellValue::String(n)) if n == "Upgrade") {
                    continue;
                }
                let Some(product) = product(catalog, id, 1, 1, None, 1) else {
                    continue;
                };
                if product.unit < s.min_price {
                    continue;
                }
                let gear = Gear {
                    floor: crate::shops::sell_value(product.unit, 1, combat::integer(row, 21)) + 1,
                    product,
                    plus,
                    value,
                };
                if plus >= s.high_plus[0] {
                    high_plus.push(gear.clone());
                }
                if plus <= s.normal_plus[1]
                    && (!s.respect_shop_rules || shop.allows(id, group, grade))
                {
                    equipment.push(gear);
                }
            }
        }
        let unique_quality = unique_quality(catalog);
        let mut unique_plus: HashMap<(u32, u32), u32> = HashMap::new();
        // (A row of the item itself goes before one of its whole group.)
        let rank = |id: u32| match catalog.item(id) {
            Some((_, Some(ext))) if row_of(ext, id / 1000 * 1000) => {
                Some((combat::integer(ext, 2) == 0, id))
            }
            _ => None,
        };
        for (&id, &(_, plus)) in &unique_quality {
            if plus < REVERSE_LEVELS[0].0 || rank(id).is_none() {
                continue;
            }
            let best = unique_plus.entry((id / 1000, plus)).or_insert(id);
            if rank(id) < rank(*best) {
                *best = id;
            }
        }
        Self {
            // Quest materials are exempt from the minimum price.
            scrolls: pool("scrolls", s.min_price),
            materials: pool("materials", 0),
            chests: pool("chests", s.min_price),
            fragments: pool("fragments", s.min_price),
            uniques: pool("uniques", 0),
            equipment,
            high_plus,
            unlocked: HashMap::new(),
            unique_plus,
            set_accessories: set_accessories(catalog),
            compounds: compounds(catalog),
            fragment_values: HashMap::new(),
            unique_quality,
            config,
        }
    }

    /// Number of items in each product category.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [(Category, usize); 7] {
        Category::ALL.map(|category| {
            (
                category,
                match category {
                    Category::Scrolls => self.scrolls.len(),
                    Category::Materials => self.materials.len(),
                    Category::Equipment => self.equipment.len(),
                    Category::Chests => self.chests.len(),
                    Category::Fragments => self.fragments.len(),
                    Category::HighPlus => self.high_plus.len(),
                    Category::Uniques => self.uniques.len(),
                },
            )
        })
    }

    /// Ids of the normal and high-plus gear the market lists (tests).
    #[cfg(test)]
    pub(crate) fn gear_ids(&self) -> (Vec<u32>, Vec<u32>) {
        let ids = |list: &[Gear]| list.iter().map(|g| g.product.id).collect();
        (ids(&self.equipment), ids(&self.high_plus))
    }

    fn ordinary(&self, product: &Product, rng: &mut Rng) -> Line {
        let settings = &self.config.settings;
        let count = rng.range(u64::from(product.min), u64::from(product.max)) as u16;
        let (min, max) = price_bounds(product.unit, settings.price_percent);
        let raw =
            product.unit * rng.range(settings.price_percent[0], settings.price_percent[1]) / 100;
        if let Some(band) = product.fixed {
            let price = round_within(rng, band[0], band[1], settings.fixed_price_round);
            return Line {
                item: Item {
                    id: product.id,
                    durability: product.durability,
                    count,
                    flag: 0,
                },
                price: u32::try_from(price).unwrap_or(u32::MAX),
            };
        }
        Line {
            item: Item {
                id: product.id,
                durability: product.durability,
                count,
                flag: 0,
            },
            price: u32::try_from(tidy(raw, min, max)).unwrap_or(u32::MAX),
        }
    }

    /// Prices of the seven fragments for one stall: the first near the
    /// configured base, each next one a random step above the previous.
    fn fragment_prices(&self, rng: &mut Rng) -> Vec<u64> {
        let s = &self.config.settings;
        let round = s.fragment_round;
        let mut price = round_within(
            rng,
            s.fragment_first_price[0],
            s.fragment_first_price[1],
            round,
        );
        let mut prices = vec![price];
        for _ in 1..self.fragments.len() {
            price += round_within(rng, s.fragment_step[0], s.fragment_step[1], round);
            prices.push(price);
        }
        prices
    }

    /// Price of normal gear: a base price from the item's value, times the
    /// plus level's factor, never under the minimum gear price nor what an NPC
    /// pays back.
    fn gear_price(&self, gear: &Gear) -> u64 {
        let s = &self.config.settings;
        let [low, high] = s.gear_base_price;
        let base = low as f64 + gear.value * (high - low) as f64;
        let factor = s
            .plus_multipliers
            .get(gear.plus as usize - 1)
            .or(s.plus_multipliers.last())
            .copied()
            .unwrap_or(1.0);
        let raw = (base * factor).max(self.risk_price(gear)).round() as u64;
        let step = s.gear_round;
        let price = (raw.max(s.min_gear_price).max(gear.floor) + step / 2) / step * step;
        price
            .max(s.min_gear_price)
            .max(gear.floor.div_ceil(step) * step)
    }

    /// What gear of +4 to +6 is worth to somebody who takes it on to +7 (owner
    /// rule: the price follows the upgrade risk, as with uniques): back from
    /// the +7 price, each level is the next one times its odds less the price
    /// of the try. 0 for anything else.
    fn risk_price(&self, gear: &Gear) -> f64 {
        if !(4..=6).contains(&gear.plus) {
            return 0.0;
        }
        let Some(&[low, high]) = self.config.settings.high_plus_price.get("7") else {
            return 0.0;
        };
        let top = low as f64 + gear.value * (high - low) as f64;
        (gear.plus as usize - 4..UNIQUE_ODDS.len())
            .rev()
            .fold(top, |next, odds| next * UNIQUE_ODDS[odds] - UNIQUE_STEP)
            .max(0.0)
    }

    /// Price of a high-plus item: its value places it inside its plus
    /// level's band, with a small random jitter, rounded to `high_plus_round`.
    fn high_plus_price(&self, gear: &Gear, rng: &mut Rng) -> u64 {
        let s = &self.config.settings;
        let [low, high] = s
            .high_plus_price
            .get(&gear.plus.to_string())
            .copied()
            .unwrap_or([100_000_000, 999_000_000]);
        let step = s.high_plus_round;
        let center = low as f64 + gear.value * (high - low) as f64;
        let jitter = 1.0 + (rng.range(0, 1000) as f64 / 500.0 - 1.0) * HIGH_PLUS_JITTER;
        let raw = ((center * jitter).round() as u64).clamp(low, high);
        let (first, last) = (low.div_ceil(step) * step, high / step * step);
        let price = if first > last {
            raw
        } else {
            ((raw + step / 2) / step * step).clamp(first, last)
        };
        // Never at or under what an NPC pays back, whatever the band says.
        price.max(gear.floor.div_ceil(step) * step)
    }

    fn available(&self, category: Category) -> bool {
        match category {
            Category::Scrolls => !self.scrolls.is_empty(),
            Category::Materials => !self.materials.is_empty(),
            Category::Equipment => !self.equipment.is_empty(),
            Category::Chests => !self.chests.is_empty(),
            Category::Fragments => !self.fragments.is_empty(),
            Category::HighPlus => !self.high_plus.is_empty(),
            Category::Uniques => !self.uniques.is_empty(),
        }
    }

    /// The stall price of one unit an outside owner (a natural bot) lists, by
    /// the same rules as the merchant bots' own stock: normal and high-plus
    /// gear by its value band, pool items by their pool price rule, anything
    /// else by the NPC price with the ordinary markup. `None` for items a
    /// stall cannot sell (an NPC pays full price for them, or no price).
    pub(crate) fn price_item(&self, catalog: &Catalog, id: u32, rng: &mut Rng) -> Option<u32> {
        if let Some(&price) = self.fragment_values.get(&id) {
            return Some(price);
        }
        if let Some(price) = self.unique_price(id, rng) {
            return Some(price);
        }
        if let Some(price) = self.reverse_price(catalog, id, rng) {
            return Some(price);
        }
        if let Some(&(origin, level)) = self.compounds.get(&id) {
            return self.compound_price(self.price_item(catalog, origin, rng), level);
        }
        if let Some(g) = self.equipment.iter().find(|g| g.product.id == id) {
            return u32::try_from(self.gear_price(g)).ok();
        }
        if let Some(h) = self.high_plus.iter().find(|g| g.product.id == id) {
            return u32::try_from(self.high_plus_price(h, rng)).ok();
        }
        if let Some(price) = self.variant_value(catalog, id, rng) {
            return Some(price);
        }
        let pools = [
            &self.scrolls,
            &self.materials,
            &self.chests,
            &self.uniques,
            &self.fragments,
        ];
        let found = pools.iter().find_map(|p| p.iter().find(|p| p.id == id));
        let own;
        let product = match found {
            Some(p) => p,
            None => {
                if let Some(price) = accessory_price(catalog, id) {
                    return Some(price);
                }
                own = product(catalog, id, 1, 1, None, 1)?;
                &own
            }
        };
        let price = self.ordinary(product, rng).price;
        Some(match unlisted_plus(catalog, id) {
            Some(factor) => {
                let price = f64::from(price) * factor;
                let step = if price < 20_000.0 { 100 } else { 1_000 };
                (price / f64::from(step)).ceil() as u32 * step
            }
            None => price,
        })
    }

    /// The market price of a weapon or armour variant with a stat bonus or an
    /// element (extension kinds 1, 2 and 5): that of the plain item of the same
    /// plus, listed or not (owner rule). `None` for anything else, uniques too.
    fn variant_value(&self, catalog: &Catalog, id: u32, rng: &mut Rng) -> Option<u32> {
        if let Some(price) = self.high_plus_value(catalog, id, rng) {
            return Some(price);
        }
        let (_, ext) = catalog.item(id)?;
        let plus = crate::upgrading::plus_level(catalog, id);
        if plus > 0
            && let Some(&origin) = self.unlocked.get(&(id + 1 - plus))
        {
            let own = product(catalog, id, 1, 1, None, 1).map(|p| self.ordinary(&p, rng).price);
            return self.price_item(catalog, origin, rng).max(own);
        }
        if !matches!(id / 100_000_000, 1 | 2) || !matches!(combat::integer(ext?, 7), 1 | 2 | 5) {
            return None;
        }
        let plain = id / 1000 * 1000 + plus;
        if plain == id || !matches!(catalog.item(plain), Some((_, Some(_)))) {
            return None;
        }
        self.price_item(catalog, plain, rng)
    }

    /// The ids of the plain gear the market lists.
    pub(crate) fn listed_gear(&self) -> impl Iterator<Item = u32> + '_ {
        self.equipment
            .iter()
            .chain(self.high_plus.iter())
            .map(|g| g.product.id)
    }

    /// The market price of a high-plus item (+7 to +10): the listed one, and for
    /// its elemental or stat variant that of the plain item of the same plus.
    /// `None` for lower plus levels and gear the market does not list.
    pub(crate) fn high_plus_value(&self, catalog: &Catalog, id: u32, rng: &mut Rng) -> Option<u32> {
        let plus = crate::upgrading::plus_level(catalog, id);
        if plus >= self.config.settings.high_plus[0]
            && let Some(price) = self.unique_price(id, rng)
        {
            return Some(price);
        }
        let gear = self
            .high_plus
            .iter()
            .find(|g| g.product.id / 1000 == id / 1000 && g.plus == plus)?;
        u32::try_from(self.high_plus_price(gear, rng)).ok()
    }

    /// The stall price of one unit of an item the market really lists: a
    /// product pool (scrolls, materials, chests, uniques, fragments) or the
    /// gear lists (normal and high-plus gear); `None` for anything else
    /// (generic NPC goods are priced from the NPC buy price, which says
    /// nothing about demand).
    pub(crate) fn pool_price(&self, id: u32, rng: &mut Rng) -> Option<u32> {
        if let Some(price) = self.unique_price(id, rng) {
            return Some(price);
        }
        if let Some(&(origin, level)) = self.compounds.get(&id) {
            return self.compound_price(self.pool_price(origin, rng), level);
        }
        if let Some(g) = self.equipment.iter().find(|g| g.product.id == id) {
            return u32::try_from(self.gear_price(g)).ok();
        }
        if let Some(h) = self.high_plus.iter().find(|g| g.product.id == id) {
            return u32::try_from(self.high_plus_price(h, rng)).ok();
        }
        let pools = [
            &self.scrolls,
            &self.materials,
            &self.chests,
            &self.uniques,
            &self.fragments,
        ];
        let product = pools.iter().find_map(|p| p.iter().find(|p| p.id == id))?;
        Some(self.ordinary(product, rng).price)
    }

    /// A fresh random stock and merchant message.
    pub(crate) fn generate(&self, rng: &mut Rng) -> Stock {
        let s = &self.config.settings;
        let wanted = rng.range(s.listings[0] as u64, s.listings[1].min(SLOTS) as u64) as usize;
        let mut lines: Vec<Line> = Vec::new();
        let mut used = HashSet::new();
        let mut taken: HashMap<Category, usize> = HashMap::new();
        let mut fragment_prices: Option<Vec<u64>> = None;
        for _ in 0..wanted * 20 {
            if lines.len() >= wanted {
                break;
            }
            let choices: Vec<(Category, u64)> = Category::ALL
                .into_iter()
                .filter(|&c| {
                    self.available(c)
                        && s.max_per_stall
                            .get(c.key())
                            .is_none_or(|cap| taken.get(&c).copied().unwrap_or(0) < *cap)
                })
                .filter_map(|c| s.weights.get(c.key()).map(|&w| (c, w)))
                .filter(|&(_, w)| w > 0)
                .collect();
            let total: u64 = choices.iter().map(|&(_, w)| w).sum();
            if total == 0 {
                break;
            }
            let mut roll = rng.range(0, total - 1);
            let category = choices
                .iter()
                .find(|&&(_, w)| {
                    let hit = roll < w;
                    roll = roll.saturating_sub(w);
                    hit
                })
                .map_or(choices[0].0, |&(c, _)| c);
            let line = match category {
                Category::Scrolls => {
                    pick_weighted(rng, &self.scrolls).map(|p| self.ordinary(p, rng))
                }
                Category::Materials => {
                    pick_weighted(rng, &self.materials).map(|p| self.ordinary(p, rng))
                }
                Category::Equipment => pick_gear(
                    &self.equipment,
                    s.normal_plus[0],
                    &s.normal_plus_weights,
                    rng,
                )
                .map(|g| {
                    let mut line = self.ordinary(&g.product, rng);
                    line.price = u32::try_from(self.gear_price(g)).unwrap_or(u32::MAX);
                    line
                }),
                Category::Chests => pick_weighted(rng, &self.chests).map(|p| self.ordinary(p, rng)),
                Category::Uniques => pick_weighted(rng, &self.uniques).map(|p| {
                    let mut line = self.ordinary(p, rng);
                    line.price = self.unique_price(p.id, rng).unwrap_or(line.price);
                    line
                }),
                Category::Fragments => pick_weighted(rng, &self.fragments).map(|p| {
                    let index = self
                        .fragments
                        .iter()
                        .position(|f| f.id == p.id)
                        .unwrap_or(0);
                    let prices = fragment_prices.get_or_insert_with(|| self.fragment_prices(rng));
                    let mut line = self.ordinary(p, rng);
                    line.price = u32::try_from(prices[index]).unwrap_or(u32::MAX);
                    line
                }),
                Category::HighPlus => {
                    { pick_gear(&self.high_plus, s.high_plus[0], &s.high_plus_weights, rng) }.map(
                        |h| {
                            let mut line = self.ordinary(&h.product, rng);
                            line.price =
                                u32::try_from(self.high_plus_price(h, rng)).unwrap_or(u32::MAX);
                            line
                        },
                    )
                }
            };
            if let Some(line) = line
                && u64::from(line.price) * u64::from(line.item.count) <= u64::from(trade::COIN_MAX)
                && used.insert(line.item.id)
            {
                *taken.entry(category).or_default() += 1;
                lines.push(line);
            }
        }
        // The client shows the first four listings over the head: mix them.
        for i in (1..lines.len()).rev() {
            lines.swap(i, rng.range(0, i as u64) as usize);
        }
        let advert = self.advert(&taken, rng);
        Stock { advert, lines }
    }

    /// A general merchant message (for a stall that has no category leader).
    pub(crate) fn advert_line(&self, rng: &mut Rng) -> String {
        self.advert(&HashMap::new(), rng)
    }

    fn advert(&self, taken: &HashMap<Category, usize>, rng: &mut Rng) -> String {
        let top = taken.values().copied().max().unwrap_or(0);
        let leaders: Vec<_> = taken.iter().filter(|(_, n)| **n == top).collect();
        let by = &self.config.adverts.by_category;
        let key = match leaders.as_slice() {
            [(category, _)] if rng.range(0, 3) > 0 => category.key(),
            _ => "any",
        };
        by.get(key)
            .filter(|list| !list.is_empty())
            .or_else(|| by.get("any"))
            .and_then(|list| rng.pick(list))
            .cloned()
            .unwrap_or_default()
    }
}

// ---- Bots ----------------------------------------------------------------

/// One merchant bot. Its stall is `Hub::stalls[id]`.
pub(crate) struct Bot {
    pub session: Session,
    /// Wall clock (ms) of the next stock change.
    pub next_restock: u64,
    /// Wall clock (ms) of the next merchant message.
    pub next_advert: u64,
    restock_minutes: [u64; 2],
    sold_out_minutes: [u64; 2],
    advert_minutes: [u64; 2],
    rng: Rng,
}

fn make_name(rng: &mut Rng, parts: &NameParts, taken: &HashSet<String>) -> Option<String> {
    for attempt in 0..400 {
        let (first, last) = (rng.pick(&parts.first)?, rng.pick(&parts.last)?);
        let mut name = format!("{first}{last}");
        // Rare fallback so a small name list cannot run out.
        if attempt >= 200 {
            name.push_str(&rng.range(1, 99).to_string());
        }
        let mut chars = name.chars();
        let name: String = chars
            .next()
            .map(|c| c.to_ascii_uppercase())
            .into_iter()
            .chain(chars.map(|c| c.to_ascii_lowercase()))
            .collect();
        if (4..=20).contains(&name.len())
            && crate::characters::valid_name_chars(name.as_bytes())
            && !taken.contains(&name.to_ascii_lowercase())
            && !name_reserved(&name)
        {
            return Some(name);
        }
    }
    None
}

fn bot_session(
    market: &Market,
    catalog: &Catalog,
    spot: &Spot,
    id: u16,
    name: String,
    rng: &mut Rng,
) -> anyhow::Result<Session> {
    let s = &market.config.settings;
    let looks: Vec<_> = market
        .config
        .looks
        .iter()
        .filter(|look| look.nation == spot.nation)
        .collect();
    let look = rng
        .pick(&looks)
        .ok_or_else(|| anyhow::anyhow!("no look for nation {}", spot.nation))?;
    let lo = look.level[0].max(s.level[0]);
    let hi = look.level[1].min(s.level[1]);
    let level = if lo <= hi {
        rng.range(u64::from(lo), u64::from(hi))
    } else {
        rng.range(u64::from(look.level[0]), u64::from(look.level[1]))
    } as u8;
    // A dressed character: stats high enough for any gear a look lists, so the
    // worn variants pass the same equip check a player's gear does.
    let character = Character {
        slot: 0,
        name,
        race: look.race,
        class: look.class,
        face: rng.range(0, 2) as u8,
        hair: rng.range(0, 2) as u8,
        stats: [150; 5],
    };
    let mut session = Session::with_id(character, id);
    session.entered = true;
    session.progress.level = level;
    session.skills.set_limits(500, 300);
    session.sitting = true;
    session.position = Position {
        zone: spot.zone,
        x: spot.x,
        z: spot.z,
        y: spot.y,
    };
    let wanted: BTreeMap<usize, u32> = look
        .equipment
        .iter()
        .map(|(slot, &item)| Ok((slot.parse::<usize>()?, item)))
        .collect::<anyhow::Result<_>>()?;
    let mut spare: HashMap<usize, Vec<u32>> = HashMap::new();
    for other in market
        .config
        .looks
        .iter()
        .filter(|l| l.class == look.class && l.nation == look.nation)
    {
        for (slot, &item) in &other.equipment {
            spare.entry(slot.parse()?).or_default().push(item);
        }
    }
    // Merchants wear +1 to +8 sets, a piece now and then one apart.
    // (its own stream, so dressing never shifts the schedule drawn from `rng`)
    let mut dressing = Rng::new(u64::from(id) ^ 0x0D2E_55ED);
    let plus = dressing.range(1, 8) as u8;
    let mut required = vec![4, 10, 1, 12, 13];
    if wanted.contains_key(&6) {
        required.push(6);
    }
    for (slot, item) in bots::dress(
        catalog,
        &session.character,
        level,
        &wanted,
        &spare,
        &required,
        plus,
        &mut dressing,
    )? {
        session.equipment[slot] = item;
    }
    Ok(session)
}

pub(crate) fn seed_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

/// Creates a bot on every stall spot with its first stock (tests and full
/// rosters). Existing characters' names are avoided and reserved. Returns the
/// number of bots.
#[cfg(test)]
pub(crate) fn spawn(
    hub: &mut Hub,
    db: &Connection,
    market: &Market,
    catalog: &Catalog,
    now: u64,
    seed: u64,
) -> anyhow::Result<usize> {
    anyhow::ensure!(hub.bots.is_empty(), "merchant bots already spawned");
    resize(
        hub,
        db,
        market,
        catalog,
        market.config.spots.len(),
        now,
        seed,
    )
}

/// Stall spots in the order bots take them: one spot of each zone and nation
/// in turn, so a small head count still spreads over Moradon (both nations)
/// and both homelands.
fn spot_order(spots: &[Spot]) -> Vec<usize> {
    let mut zones: Vec<((u8, u8), Vec<usize>)> = Vec::new();
    for (index, spot) in spots.iter().enumerate() {
        let key = (spot.zone, spot.nation);
        match zones.iter_mut().find(|(zone, _)| *zone == key) {
            Some((_, list)) => list.push(index),
            None => zones.push((key, vec![index])),
        }
    }
    let mut order = Vec::with_capacity(spots.len());
    for round in 0.. {
        let before = order.len();
        order.extend(
            zones
                .iter()
                .filter_map(|(_, list)| list.get(round).copied()),
        );
        if order.len() == before {
            break;
        }
    }
    order
}

/// Brings the merchant bots to `count` (at most one per stall spot): bots
/// past the count close their stalls and leave at once, missing ones appear
/// with fresh stock. A bot's id belongs to its spot. Existing characters'
/// names are avoided; every bot name is reserved while the bot stands.
/// Returns the number of bots standing.
pub(crate) fn resize(
    hub: &mut Hub,
    db: &Connection,
    market: &Market,
    catalog: &Catalog,
    count: usize,
    now: u64,
    seed: u64,
) -> anyhow::Result<usize> {
    let order = spot_order(&market.config.spots);
    let count = count.min(order.len());
    let keep: HashSet<u16> = order[..count]
        .iter()
        .map(|&index| MERCHANT_FIRST + index as u16)
        .collect();
    let gone: Vec<u16> = hub
        .bots
        .keys()
        .copied()
        .filter(|id| !keep.contains(id))
        .collect();
    for id in gone {
        merchant::close(hub, id);
        if let Some(bot) = hub.bots.remove(&id) {
            bots::release(&bot.session.character.name);
        }
    }
    let mut taken: HashSet<String> = db
        .prepare("SELECT name FROM lobby_characters")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    taken.extend(
        hub.bots
            .values()
            .map(|bot| bot.session.character.name.to_ascii_lowercase()),
    );
    let added = add_missing(hub, market, catalog, &keep, taken, now, seed);
    // Viewers see removed and added bots even when an addition failed.
    hub.refresh_views();
    added.map(|()| hub.bots.len())
}

/// The part of `resize` that creates the bots of `keep` that are missing.
fn add_missing(
    hub: &mut Hub,
    market: &Market,
    catalog: &Catalog,
    keep: &HashSet<u16>,
    mut taken: HashSet<String>,
    now: u64,
    seed: u64,
) -> anyhow::Result<()> {
    let mut rng = Rng::new(seed);
    let s = &market.config.settings;
    for (index, spot) in market.config.spots.iter().enumerate() {
        let id = MERCHANT_FIRST + index as u16;
        // One draw per spot whether or not it is filled, so a spot's bot does
        // not depend on which other spots are open.
        let seed = rng.next();
        if !keep.contains(&id) || hub.bots.contains_key(&id) {
            continue;
        }
        let mut own = Rng::new(seed);
        // Timers come from their own stream: how many draws a name or a
        // dress needed (it depends on names reserved elsewhere) must not shift
        // the restock and advert schedule.
        let mut timers = Rng::new(seed ^ 0x7131_4E55);
        let parts = if spot.nation == 1 {
            &market.config.names.karus
        } else {
            &market.config.names.elmorad
        };
        let name = make_name(&mut own, parts, &taken)
            .ok_or_else(|| anyhow::anyhow!("no free merchant bot name"))?;
        taken.insert(name.to_ascii_lowercase());
        reserve(&name);
        let session = match bot_session(market, catalog, spot, id, name.clone(), &mut own) {
            Ok(session) => session,
            Err(error) => {
                bots::release(&name);
                return Err(error);
            }
        };
        let first = timers.range(s.restock_minutes[0], s.restock_minutes[1]) * 60_000;
        let first_advert = timers.range(60_000, s.advert_minutes[1].max(1) * 60_000);
        hub.bots.insert(
            id,
            Bot {
                session,
                next_restock: now + first,
                next_advert: now + first_advert,
                restock_minutes: s.restock_minutes,
                sold_out_minutes: s.sold_out_restock_minutes,
                advert_minutes: s.advert_minutes,
                rng: timers,
            },
        );
        stock(hub, market, id);
    }
    Ok(())
}

/// The stall spots of a zone as (x, z, height) in decimetres, whatever the
/// nation (empty without merchant bot rows). Natural bots stand at them too.
pub(crate) fn stall_spots(db: &Connection, zone: u8) -> Vec<(f32, f32, i16)> {
    match Config::load(db) {
        Ok(Some(config)) => config
            .spots
            .iter()
            .filter(|spot| spot.zone == zone)
            .map(|spot| (f32::from(spot.x), f32::from(spot.z), spot.y))
            .collect(),
        _ => Vec::new(),
    }
}

/// Most merchant bots the stall spots allow.
pub(crate) fn capacity(market: &Market) -> usize {
    market.config.spots.len()
}

/// Replaces a bot's stall with a freshly generated one.
fn stock(hub: &mut Hub, market: &Market, id: u16) {
    let Some(bot) = hub.bots.get_mut(&id) else {
        return;
    };
    let generated = market.generate(&mut bot.rng);
    let lines: Vec<(Item, u32)> = generated.lines.iter().map(|l| (l.item, l.price)).collect();
    merchant::restock_bot(hub, id, &lines, generated.advert.as_bytes());
}

/// Called when a bot's last listing sold: restock soon instead of waiting hours.
pub(crate) fn sold_out(hub: &mut Hub, id: u16, now: u64) {
    if let Some(bot) = hub.bots.get_mut(&id) {
        let minutes = bot
            .rng
            .range(bot.sold_out_minutes[0], bot.sold_out_minutes[1]);
        bot.next_restock = bot.next_restock.min(now + minutes * 60_000);
    }
}

/// Restocks every bot whose time has come; returns how many.
pub(crate) fn restock_due(hub: &mut Hub, market: &Market, now: u64) -> usize {
    let due: Vec<u16> = hub
        .bots
        .iter()
        .filter(|(_, bot)| bot.next_restock <= now)
        .map(|(&id, _)| id)
        .collect();
    for &id in &due {
        let Some(bot) = hub.bots.get_mut(&id) else {
            continue;
        };
        let minutes = bot
            .rng
            .range(bot.restock_minutes[0], bot.restock_minutes[1]);
        bot.next_restock = now + minutes * 60_000;
        // The restock broadcast the message already.
        bot.next_advert =
            now + bot.rng.range(bot.advert_minutes[0], bot.advert_minutes[1]) * 60_000;
        stock(hub, market, id);
    }
    due.len()
}

/// Most merchant messages sent in one tick: enough that the earliest allowed
/// interval of every bot is served (`bots * tick / shortest interval`, rounded
/// up), so the queue never grows, yet they never arrive in a big burst.
fn adverts_per_tick(hub: &Hub) -> usize {
    let shortest = hub
        .bots
        .values()
        .map(|bot| bot.advert_minutes[0].max(1) * 60)
        .min()
        .unwrap_or(1);
    (hub.bots.len() as u64 * TICK.as_secs())
        .div_ceil(shortest)
        .max(1) as usize
}

/// Broadcasts the stall message of bots whose time has come (at most
/// `adverts_per_tick`, earliest due first; the rest wait for the next tick)
/// and schedules their next one. Returns how many were sent.
pub(crate) fn advertise_due(hub: &mut Hub, now: u64) -> usize {
    let cap = adverts_per_tick(hub);
    let mut due: Vec<(u64, u16)> = hub
        .bots
        .iter()
        .filter(|(_, bot)| bot.next_advert <= now)
        .map(|(&id, bot)| (bot.next_advert, id))
        .collect();
    due.sort_unstable();
    let mut sent = 0;
    for (_, id) in due {
        if sent >= cap {
            break;
        }
        if !merchant::advertise_bot(hub, id) {
            continue;
        }
        if let Some(bot) = hub.bots.get_mut(&id) {
            bot.next_advert =
                now + bot.rng.range(bot.advert_minutes[0], bot.advert_minutes[1]) * 60_000;
        }
        sent += 1;
    }
    sent
}

/// Spawns the bots after startup. Failure only logs: the server runs without them.
pub(crate) fn start(lobby: &Lobby) {
    let (Some(market), Some(catalog)) = (lobby.merchant_bots.as_ref(), lobby.combat.as_ref())
    else {
        return;
    };
    let db = lobby.db.lock().unwrap();
    let wanted = match bots::load_count(&db, bots::Kind::Merchant) {
        Ok(wanted) => wanted,
        Err(error) => {
            tracing::error!(%error, "merchant bot count could not be read");
            return;
        }
    };
    let mut hub = lobby.social.lock().unwrap();
    match resize(
        &mut hub,
        &db,
        market,
        catalog,
        wanted,
        crate::skills::now_ms(),
        seed_now(),
    ) {
        Ok(count) => tracing::info!(count, "merchant bots standing"),
        Err(error) => tracing::error!(%error, "merchant bots could not start"),
    }
}

/// Periodic restock loop.
pub(crate) async fn run(lobby: Arc<Lobby>) {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let Some(market) = lobby.merchant_bots.as_ref() else {
            return;
        };
        let now = crate::skills::now_ms();
        let mut hub = lobby.social.lock().unwrap();
        let restocked = restock_due(&mut hub, market, now);
        advertise_due(&mut hub, now);
        drop(hub);
        if restocked > 0 {
            tracing::info!(restocked, "merchant bots restocked");
        }
    }
}

/// What an NPC pays back for `count` of the item.
#[cfg(test)]
pub(crate) fn npc_sell_back(catalog: &Catalog, id: u32, count: u64) -> Option<u64> {
    let (row, _) = catalog.item(id)?;
    Some(crate::shops::sell_value(
        npc_unit_price(catalog, id)?,
        count,
        combat::integer(row, 21),
    ))
}

#[cfg(test)]
#[path = "merchant_bot_tests.rs"]
mod tests;
