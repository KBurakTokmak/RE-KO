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
//! shipped by migrations 045, 046 and 047 from `data/merchant-bots.json`. Equipment is not
//! listed: it is drawn from the item catalog by the filters in the settings row.
//! Stock is runtime state, generated at server start and again every few hours
//! (a random interval per bot), or soon after a stall sells out.
use crate::{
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
    sync::{Arc, Mutex},
    time::Duration,
};

/// First player id reserved for bots; real players get lower ids.
pub(crate) const FIRST_ID: u16 = 9900;
/// Most bots the reserved id range can hold.
pub(crate) const MAX_BOTS: usize = 10_000 - FIRST_ID as usize;
/// Native stall size.
const SLOTS: usize = 12;
/// Items cheaper than this (NPC buy price) are not sold: a percentage of a tiny
/// price cannot be both tidy and above the NPC sell-back.
const MIN_UNIT_PRICE: u64 = 100;
/// How often the restock check runs.
const TICK: Duration = Duration::from_secs(30);

// ---- Names ---------------------------------------------------------------

static RESERVED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Whether a bot uses this character name (any case). Character creation and
/// renaming refuse these names for as long as the server runs.
pub(crate) fn name_reserved(name: &str) -> bool {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|names| names.contains(&name.to_ascii_lowercase()))
}

fn reserve(name: &str) {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(name.to_ascii_lowercase());
}

// ---- Random numbers ------------------------------------------------------

/// Small xorshift generator; stock and looks need variety, not security.
#[derive(Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        // splitmix64 finaliser: neighbouring seeds give unrelated streams.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in `lo..=hi`.
    pub(crate) fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            lo
        } else {
            lo + self.next() % (hi - lo + 1)
        }
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        (!items.is_empty()).then(|| &items[self.range(0, items.len() as u64 - 1) as usize])
    }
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
    high_plus_bands: BTreeMap<String, [u64; 2]>,
    high_plus_round: u64,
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
                && s.listings[0] >= 1
                && s.listings[0] <= s.listings[1]
                && s.level[0] <= s.level[1],
            "invalid merchant bot settings"
        );
        for band in s.high_plus_bands.values() {
            anyhow::ensure!(
                band[0] <= band[1] && band[1] < u64::from(trade::COIN_MAX),
                "invalid high-plus price band"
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
            self.spots.len() <= MAX_BOTS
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

    fn allows(&self, id: u32, group: i32, grade: i32) -> bool {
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
}

/// A high-plus gear candidate and its price band key.
#[derive(Clone, Debug)]
struct HighPlus {
    product: Product,
    grade: i32,
    plus: u32,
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
) -> Option<Product> {
    let (row, ext) = catalog.item(id)?;
    let ext = ext?;
    // An NPC paying the full price back (sell flag 1) could never be undercut.
    if combat::integer(row, 21) == 1 {
        return None;
    }
    let stackable = trade::tradable(catalog, id).ok()?;
    let unit = npc_unit_price(catalog, id).filter(|&unit| unit >= MIN_UNIT_PRICE)?;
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
    })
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
}

impl Category {
    const ALL: [Self; 6] = [
        Self::Scrolls,
        Self::Materials,
        Self::Equipment,
        Self::Chests,
        Self::Fragments,
        Self::HighPlus,
    ];
    fn key(self) -> &'static str {
        match self {
            Self::Scrolls => "scrolls",
            Self::Materials => "materials",
            Self::Equipment => "equipment",
            Self::Chests => "chests",
            Self::Fragments => "fragments",
            Self::HighPlus => "high_plus",
        }
    }
}

/// Config plus everything derived from the item catalog.
pub(crate) struct Market {
    config: Config,
    scrolls: Vec<Product>,
    materials: Vec<Product>,
    chests: Vec<Product>,
    /// Ordered by item id (Arrogance first).
    fragments: Vec<Product>,
    equipment: Vec<Product>,
    high_plus: Vec<HighPlus>,
}

impl Market {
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
                .filter_map(|item| product(catalog, item.id, item.min, item.max, item.price))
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
        for base in bases {
            let Some((row, _)) = catalog.item(base) else {
                continue;
            };
            // The selling group (column 35) is not a filter: a client copy
            // may zero it, and every eligible original item has one.
            let (grade, group) = (combat::integer(row, 36), combat::integer(row, 35));
            if !s.equipment_kinds.contains(&combat::integer(row, 10))
                || !s.equipment_grades.contains(&grade)
                || combat::integer(row, 13) != 0
                || combat::integer(row, 26) < s.min_equipment_level
            {
                continue;
            }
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
                let Some(product) = product(catalog, id, 1, 1, None) else {
                    continue;
                };
                if product.unit < s.min_price {
                    continue;
                }
                if plus <= s.normal_plus[1]
                    && (!s.respect_shop_rules || shop.allows(id, group, grade))
                {
                    equipment.push(product.clone());
                }
                if plus >= s.high_plus[0] {
                    high_plus.push(HighPlus {
                        product,
                        grade,
                        plus,
                    });
                }
            }
        }
        Self {
            // Quest materials are exempt from the minimum price.
            scrolls: pool("scrolls", s.min_price),
            materials: pool("materials", 0),
            chests: pool("chests", s.min_price),
            fragments: pool("fragments", s.min_price),
            equipment,
            high_plus,
            config,
        }
    }

    /// Number of items in each product category.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [(Category, usize); 6] {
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
                },
            )
        })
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

    /// Price of a high-plus item: its grade's band is cut into one slice per
    /// plus level, so a higher plus is always dearer within the grade.
    fn high_plus_price(&self, item: &HighPlus, rng: &mut Rng) -> u64 {
        let s = &self.config.settings;
        let band = s
            .high_plus_bands
            .get(&item.grade.to_string())
            .or_else(|| s.high_plus_bands.values().next_back())
            .copied()
            .unwrap_or([100_000_000, 999_000_000]);
        let levels = u64::from(s.high_plus[1] - s.high_plus[0] + 1);
        let index = u64::from(item.plus - s.high_plus[0]);
        let span = band[1] - band[0];
        let low = band[0] + span * index / levels;
        let high = (band[0] + span * (index + 1) / levels)
            .saturating_sub(1)
            .max(low);
        round_within(rng, low, high, s.high_plus_round)
    }

    fn available(&self, category: Category) -> bool {
        match category {
            Category::Scrolls => !self.scrolls.is_empty(),
            Category::Materials => !self.materials.is_empty(),
            Category::Equipment => !self.equipment.is_empty(),
            Category::Chests => !self.chests.is_empty(),
            Category::Fragments => !self.fragments.is_empty(),
            Category::HighPlus => !self.high_plus.is_empty(),
        }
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
                Category::Scrolls => rng.pick(&self.scrolls).map(|p| self.ordinary(p, rng)),
                Category::Materials => rng.pick(&self.materials).map(|p| self.ordinary(p, rng)),
                Category::Equipment => rng.pick(&self.equipment).map(|p| self.ordinary(p, rng)),
                Category::Chests => rng.pick(&self.chests).map(|p| self.ordinary(p, rng)),
                Category::Fragments => rng.pick(&self.fragments).map(|p| {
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
                Category::HighPlus => rng.pick(&self.high_plus).map(|h| {
                    let mut line = self.ordinary(&h.product, rng);
                    line.price = u32::try_from(self.high_plus_price(h, rng)).unwrap_or(u32::MAX);
                    line
                }),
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
    let character = Character {
        slot: 0,
        name,
        race: look.race,
        class: look.class,
        face: rng.range(0, 2) as u8,
        hair: rng.range(0, 2) as u8,
        stats: [60; 5],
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
    for (slot, &item) in &look.equipment {
        let (row, ext) = catalog
            .item(item)
            .ok_or_else(|| anyhow::anyhow!("unknown look item {item}"))?;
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
    Ok(session)
}

fn seed_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

/// Creates the bots with their first stock. Existing characters' names are
/// avoided and reserved. Returns the number of bots.
pub(crate) fn spawn(
    hub: &mut Hub,
    db: &Connection,
    market: &Market,
    catalog: &Catalog,
    now: u64,
    seed: u64,
) -> anyhow::Result<usize> {
    anyhow::ensure!(hub.bots.is_empty(), "merchant bots already spawned");
    let mut taken: HashSet<String> = db
        .prepare("SELECT name FROM lobby_characters")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut rng = Rng::new(seed);
    let s = &market.config.settings;
    for (index, spot) in market.config.spots.iter().enumerate() {
        let id = FIRST_ID + index as u16;
        let mut own = Rng::new(rng.next());
        let parts = if spot.nation == 1 {
            &market.config.names.karus
        } else {
            &market.config.names.elmorad
        };
        let name = make_name(&mut own, parts, &taken)
            .ok_or_else(|| anyhow::anyhow!("no free merchant bot name"))?;
        taken.insert(name.to_ascii_lowercase());
        reserve(&name);
        let session = bot_session(market, catalog, spot, id, name, &mut own)?;
        let first = own.range(s.restock_minutes[0], s.restock_minutes[1]) * 60_000;
        let first_advert = own.range(60_000, s.advert_minutes[1].max(1) * 60_000);
        hub.bots.insert(
            id,
            Bot {
                session,
                next_restock: now + first,
                next_advert: now + first_advert,
                restock_minutes: s.restock_minutes,
                sold_out_minutes: s.sold_out_restock_minutes,
                advert_minutes: s.advert_minutes,
                rng: own,
            },
        );
        stock(hub, market, id);
    }
    hub.refresh_views();
    Ok(hub.bots.len())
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

/// Most merchant messages sent in one tick, so they never arrive in a burst.
const MAX_ADVERTS_PER_TICK: usize = 2;

/// Broadcasts the stall message of bots whose time has come (at most
/// `MAX_ADVERTS_PER_TICK`, earliest due first; the rest wait for the next tick)
/// and schedules their next one. Returns how many were sent.
pub(crate) fn advertise_due(hub: &mut Hub, now: u64) -> usize {
    let mut due: Vec<(u64, u16)> = hub
        .bots
        .iter()
        .filter(|(_, bot)| bot.next_advert <= now)
        .map(|(&id, bot)| (bot.next_advert, id))
        .collect();
    due.sort_unstable();
    let mut sent = 0;
    for (_, id) in due {
        if sent >= MAX_ADVERTS_PER_TICK {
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
    let mut hub = lobby.social.lock().unwrap();
    match spawn(
        &mut hub,
        &db,
        market,
        catalog,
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
        npc_unit_price(catalog, id)? * count,
        combat::integer(row, 21),
    ))
}

#[cfg(test)]
#[path = "merchant_bot_tests.rs"]
mod tests;
