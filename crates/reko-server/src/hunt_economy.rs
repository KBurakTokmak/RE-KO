//! Natural bots' economy (part of `hunt_bot`; seeded hunters never use it).
//!
//! A natural bot lives on what it earns. In a town visit (arrival, or on the
//! way out) it, in this order: takes wearable items out of its inn, sells to
//! an NPC what it does not need (or keeps what is worth trading, by its net
//! worth), buys potions and arrows as real items, buys a better piece of gear
//! an NPC shop sells, and at a town anvil upgrades its worn gear by the
//! player's rules. When its play time ends it may stand in town as a merchant
//! instead of vanishing. While it is in town it also browses the stalls of
//! players and other bots.
//!
//! Prices are the real NPC prices (unit price of the item row times the
//! extension factor; the zone tariff and the shop's durability on a bought
//! piece are not simulated, see `docs/re/social.md`). Stall prices come from
//! the merchant bots' own price rules (`Market::price_item`).
use super::natural::{Held, INN_SLOTS, MAX_COINS, NatData, StallRec, Stores};
use super::*;
use crate::combat::integer;
use crate::merchant;
use crate::merchant_bot::{self, Market, ShopRules};
use crate::starter::Item;
use crate::upgrading;
use reko_assets::CellValue;
use rusqlite::Connection;
use std::collections::HashSet;
use std::sync::Mutex;

/// An item is worth trading (listing it, keeping it in the inn) instead of
/// selling it to an NPC when its market value is at least this share of the
/// bot's net worth (percent) ...
pub(super) const TRADE_NET_WORTH_PERCENT: u64 = 1;
/// ... and at least this many Noah (below that an NPC is fine whatever the bot owns).
pub(super) const TRADE_MIN_VALUE: u64 = 20_000;
/// Largest share of its Noah a visit may spend on potions and arrows.
const SUPPLY_PERCENT: u64 = 35;
/// Largest share of its Noah a visit may spend on gear (all slots together).
const GEAR_PERCENT: u64 = 60;
/// Market value from which a replaced piece of gear goes to the inn, and the
/// inn slots always left free.
const INN_KEEP_VALUE: u64 = 5_000;
const INN_SPARE: usize = 16;
/// Units of a stackable item (bag and inn together) a bot keeps beyond its
/// quest needs, for stalls or its own use; the rest goes to an NPC.
pub(super) const STACK_KEEP: u32 = 10;
/// Most attempts up one worn item an upgrade visit counts when it reserves scrolls.
const UPGRADE_CHAIN: u64 = 9;
/// Owner rule: a worn weapon or piece of armour is brought up to this plus at
/// first (before elements and stats) while the attempts cannot fail.
const SAFE_PLUS: u32 = 3;
/// A worn piece is risked with at least this chance, and only while it and the
/// attempt are worth at most this share (percent) of the bot's Noah.
const WORN_CHANCE: f64 = 0.6;
const WORN_STAKE_PERCENT: u64 = 12;
/// Largest share (percent) of the Noah it had when a visit's upgrading began
/// that a bot spends on upgrades there (scrolls and the anvil's Noah).
pub(super) const UPGRADE_PERCENT: u64 = 45;
/// An attempt that can burn the item is made only when it pays on average
/// (chance times the upgraded item's market value at least what the item is
/// worth now plus the attempt's cost), or when a bot this rich can shrug off
/// the loss: the item's value and the cost together at most this share
/// (percent) of its Noah.
pub(super) const UPGRADE_GAMBLE_PERCENT: u64 = 10;
/// The share of its Noah an item may be worth for a try at +8, +9 or +10.
const HIGH_PLUS_PERCENT: u64 = 50;
/// Owner rule: now and then a bot tries +8 with a dearer spare it has a use
/// for: one bot in this many for each item, at odds of at least `DARE_CHANCE`.
const DARE_ONE_IN: u64 = 5;
const DARE_CHANCE: f64 = 0.3;
/// Bagfuls of chests and fragments a bot opens on one visit, at most.
const PRIZE_ROUNDS: usize = 10;
/// Potions and arrows a bot tries to carry.
const HP_TARGET: u32 = 15;
const MP_TARGET: u32 = 10;
/// Potions of each kind for an hour without a shop.
const LONG_STOCK: u32 = 150;

/// The large potion stock of a job (owner rules): the most it carries and the
/// share (percent) of its Noah it may cost a visit; never fewer than the usual
/// target are wanted. A warrior lives on its skills, and a priest that runs dry
/// takes its party to town; a rogue and a mage attack with skills alone. `None`: the
/// usual target alone.
fn large_stock(job: u8, mp: bool) -> Option<(u32, u64)> {
    match (job, mp) {
        (1 | 2, true) => Some((100, 15)),
        (3, true) => Some((100, 20)),
        (4, true) => Some((100, 20)),
        (4, false) => Some((50, 12)),
        _ => None,
    }
}

/// (A volley takes three or five.)
const ARROW_TARGET: u32 = 3_000;

/// The arrows of an archer that can well afford them (owner rule): its Noah is
/// at least `ARROW_WEALTH` times what they cost.
const ARROW_STOCK: u32 = 9_000;
const ARROW_WEALTH: u64 = 10;

/// How many arrows an archer with `coins` carries at `unit` Noah apiece.
fn arrow_target(coins: u32, unit: u64) -> u32 {
    if u64::from(coins) >= unit * u64::from(ARROW_STOCK) * ARROW_WEALTH {
        ARROW_STOCK
    } else {
        ARROW_TARGET
    }
}
/// Minutes between two supply trips of one bot.
pub(super) const RESTOCK_MINUTES: u64 = 20;
/// Share of the bots that stop playing and have something to sell that stand
/// as merchants (percent) and the minutes they stand.
const STALL_MINUTES: [u64; 2] = [45, 150];
/// Centre of the open round plaza of the Moradon market, in decimetres: the
/// middle of the largest wall-free disc of the client collision map.
const PLAZA: (f32, f32) = (3240.0, 4140.0);
/// Natural stalls stand between these distances (metres) from the plaza centre,
/// most of them around the mode, thinning out toward the outer market.
const STALL_RING_M: (f32, f32, f32) = (6.0, 14.0, 40.0);
/// Free ground (metres) a natural stall keeps from any wall, column or edge.
const STALL_WALL_CLEARANCE_M: f32 = 3.0;
/// Distance (decimetres) a natural stall keeps from other stalls and merchants.
const STALL_GAP_DM: f32 = 30.0;
/// A known walkable market point that stall places must be reachable from.
const MARKET_ANCHOR: (f32, f32) = (3300.0, 4050.0);
/// Random tries per relaxation step when placing a natural stall.
const STALL_TRIES: usize = 200;
/// A bot buys an upgrade from a stall for at most this share of its Noah,
/// resale goods for at most the second share, and only when the item's
/// market value is at least this many percent of the price.
const BUY_UPGRADE_PERCENT: u64 = 50;
const BUY_RESALE_PERCENT: u64 = 20;
const RESALE_MARGIN_PERCENT: u64 = 150;
/// Seconds between two stall rounds of one bot.
pub(super) const BROWSE_SECONDS: [u64; 2] = [60, 180];
/// Items of this family (item id / 1,000,000) are potions and arrows.
const POTION_FAMILY: u32 = 389;
const ARROW_FAMILY: u32 = 391;
const ARROW: u32 = 391_010_000;

/// A mage's Master 2 scroll (Absolute Power, an ownership requirement that a
/// cast never consumes) and its class stone (one is used up per cast).
pub(super) const MASTER_SCROLL: u32 = 379_065_000;
pub(super) const MAGE_STONE: u32 = 379_061_000;
/// Stones kept in the bag: topped up to the target once below the floor.
const STONE_TARGET: u32 = 40;
const STONE_FLOOR: u32 = 20;
/// Transformation Scrolls, and how many a mage or priest of the mage parties
/// that need them carries (one lasts an hour, a death ends it).
pub(super) const DISGUISE: u32 = crate::transformation::SCROLL;
const DISGUISE_TARGET: u32 = 2;
/// They cost at most this much of its Noah (owner rule: not all of it).
const DISGUISE_PERCENT: u64 = 10;
/// First level of the mage's Master 2 skill (see `builds::skill_points`).
const MASTER_2_LEVEL: u8 = 62;

/// Potions and arrows are supplies: they are carried, never sold or listed.
/// So are the class stones and Master 2 scrolls (379059000..=379066000): a
/// bot that holds them never sells, stores, stalls or trades them.
pub(super) fn is_supply(id: u32) -> bool {
    matches!(id / 1_000_000, POTION_FAMILY | ARROW_FAMILY)
        || (379_059_000..=379_066_000).contains(&id)
}

/// Whether the item is a Transformation Scroll the bot will use itself.
fn keeps_disguise(level: u8, id: u32) -> bool {
    id == DISGUISE && super::mages::disguises(level)
}

/// A piece of gear an NPC shop sells.
struct Offer {
    id: u32,
    low: u8,
    durability: u16,
}

/// What the town shops, the upgrade table and the merchant price rules say
/// (read once from the save, the item tables and the loaded town merchants).
pub(crate) struct Economy {
    market: Option<Market>,
    upgrades: upgrading::Book,
    accessories: crate::accessory::Book,
    /// Per plain piece of armour the market lists: the alterations that cannot
    /// fail at Moradon's anvil, as (scroll, result).
    alterations: std::sync::Arc<HashMap<u32, Vec<(u32, u32)>>>,
    /// Weapons and armour the gear quests pay that no anvil can upgrade.
    quest_gear: std::sync::OnceLock<HashSet<u32>>,
    /// What the treasure chests and fragments give.
    pub(super) prizes: prizes::Prizes,
    /// Per town zone: the anvil objects a player could use there.
    anvils: HashMap<u8, Vec<u16>>,
    /// Where those anvil objects stand (decimetres), as the player's range
    /// rule measures; empty in the test path (no object table).
    anvil_spots: HashMap<u8, Vec<(u16, u16)>>,
    /// The anvil NPC of each town with one (the id its effect names).
    pub(super) anvil_npcs: HashMap<u8, u16>,
    /// Per town zone: what its shops sell (the selling groups of the loaded
    /// merchants, by the rules of `shops::trade`) with the unit price.
    shops: HashMap<u8, HashMap<u32, u64>>,
    /// What each shop NPC (by selling group) sells: the item ids of the shop
    /// rules whose group number and ending match it (`shops::trade`). Empty
    /// in the test path without merchants, where every NPC sells everything.
    by_group: HashMap<u32, HashSet<u32>>,
    gear: Vec<Offer>,
    /// The tariff of each town zone (refreshed by the tick) and the surcharge
    /// bots owe the treasury (paid by the tick).
    tariff: Mutex<HashMap<u8, u16>>,
    tax: Mutex<HashMap<u8, u64>>,
}

/// Where an upgrade scroll comes from.
enum Source {
    Carried,
    Shop,
    Stall(merchant::Offer),
}

/// The next upgrade a bot would try: the recipe, what it costs in all (the
/// scroll if bought, plus the anvil's Noah), the tariff share of it.
/// What an upgrade works on: a worn slot (only attempts that cannot fail:
/// the alterations that add an element or a stat bonus) or a spare piece of
/// the bag (any attempt; owner: a bot never risks what it wears).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Worn(usize),
    Bag(usize),
    /// A spare piece kept at the inn (the anvil town's inn hands it over).
    Inn(usize),
}

struct Step {
    plan: upgrading::Plan,
    cost: u64,
    tax: u64,
    source: Source,
}

/// What a bot's potions and arrows depend on: its job, whether it shoots, and
/// its HP and MP pools.
pub(super) struct Pool {
    pub job: u8,
    pub archer: bool,
    pub hp: f64,
    pub mp: f64,
    pub level: u8,
    /// Grades the bot has stepped up under pressure (HP, MP).
    pub up: [u8; 2],
    /// A mage that has opened Absolute power (Master 2): it uses stones.
    pub stones: bool,
}

impl Pool {
    pub(super) fn of(brain: &Brain) -> Self {
        Self {
            job: brain.job,
            archer: brain.job == 2 && brain.spec == "archer",
            hp: f64::from(brain.max_hp),
            mp: f64::from(brain.supplies.max_mana),
            level: brain.level,
            up: brain.supplies.tier.up,
            stones: brain.job == 3 && brain.power.is_some(),
        }
    }
}

/// Where and as whom a bot uses an anvil: its name (for the log), level, the
/// town zone, and the Noah it leaves untouched (`NatData::upgrade_reserve`).
pub(super) struct Anvil<'a> {
    pub name: &'a str,
    pub level: u8,
    pub zone: u8,
    pub reserve: u64,
    /// Also upgrade pieces it does not wear, to sell them dearer. (No trip is
    /// made for that alone.)
    pub stock: bool,
}

/// The stalls of the zone a bot may buy scrolls from: the listings, and the
/// purchase (the bot's whole state and both sides' Noah and items committed
/// together, the seller's name when it went through).
pub(super) struct StallMarket<'a> {
    pub offers: Vec<merchant::Offer>,
    pub buy: &'a mut dyn FnMut(&mut NatData, &merchant::Offer) -> Option<String>,
}

/// Upgrade attempts of natural bots (simulation reports).
#[cfg(test)]
pub(crate) static UPGRADE_ATTEMPTS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Gear checks (15 minutes apart) without an anvil trip after a visit at an
/// anvil that upgraded nothing: a bot near the cap cannot make trips in a loop.
pub(crate) const ANVIL_BACKOFF_CHECKS: u8 = 3;

/// Zones of the towns bots shop in.
const TOWNS: [u8; 3] = [1, 2, 21];

/// A shop piece the bot would wear: the slot it takes and what it costs.
struct GearOffer<'a> {
    offer: &'a Offer,
    slot: usize,
    price: u64,
    tax: u64,
    score: i32,
}

impl Economy {
    /// Whether a scroll of its own class gives the item a higher plus at some anvil
    /// (a few shields have no such recipe).
    fn has_plus_recipe(&self, catalog: &Catalog, id: u32) -> bool {
        let plus = upgrading::plus_level(catalog, id);
        self.anvils.values().any(|anvils| {
            self.upgrades.options(catalog, id, anvils).iter().any(|p| {
                upgrading::plus_level(catalog, p.upgraded) > plus
                    && self.upgrades.own_class_scroll(catalog, id, p.scroll)
            })
        })
    }

    /// See `NatData::enchants`.
    pub(super) fn enchants(&self) -> std::sync::Arc<HashMap<u32, Vec<(u32, u32)>>> {
        self.alterations.clone()
    }

    /// Gear only an NPC gets (owner rule, so that inns and stalls keep room for
    /// better pieces): what the market pays less than `CHEAP_GEAR` for, and
    /// magic, rare and craft items without a `wanted_bonus` (one with it stays
    /// even if cheap). Uniques and `high_plus` gear never.
    fn npc_gear(&self, catalog: &Catalog, id: u32) -> bool {
        if self.market.is_none()
            || !(100_000_000..400_000_000).contains(&id)
            || stack_limit(catalog, id) > 1
            || stall_unique(catalog, id)
            || high_plus(catalog, id)
        {
            return false;
        }
        let Some((row, Some(ext))) = catalog.item(id) else {
            return false;
        };
        if id >= 300_000_000 && !(91..=94).contains(&integer(row, 10)) {
            return false;
        }
        if id < 300_000_000 && matches!(integer(ext, 7), 1..=3) {
            let element = id < 200_000_000 && (21..=24).any(|c| integer(ext, c) > 0);
            return !wanted_bonus(ext) && !(element && self.unit_value(catalog, id) >= DEAR_MAGIC);
        }
        self.unit_value(catalog, id) < CHEAP_GEAR
    }

    /// A plain piece of gear an NPC sells as it is (owner: the white shop
    /// items without bonuses have no place in a stall, and nobody buys them
    /// there to sell again).
    pub(super) fn plain_shop_gear(&self, catalog: &Catalog, id: u32) -> bool {
        stack_limit(catalog, id) <= 1 && self.shops.values().any(|shop| shop.contains_key(&id))
    }

    /// Whether a position is within the player's range of an anvil of its
    /// zone (`upgrading::anvil_in_range`); `None` when the zone has none listed.
    pub(super) fn at_anvil(&self, here: Position) -> Option<bool> {
        let spots = self.anvil_spots.get(&here.zone)?;
        let at = |x: u16, z: u16| Position {
            zone: here.zone,
            x,
            z,
            y: 0,
        };
        Some(
            spots
                .iter()
                .any(|&(x, z)| crate::upgrading::anvil_in_range(here, at(x, z))),
        )
    }

    /// `merchants`: the loaded NPCs (those that sell, kinds 21 and 22). `None`
    /// makes every town sell every item that has a selling group (tests).
    pub(crate) fn build(
        db: &Connection,
        catalog: &Catalog,
        merchants: Option<&[crate::shops::Merchant]>,
    ) -> Self {
        let shop = ShopRules::load(db).unwrap_or_default();
        let mut groups: HashMap<u8, HashSet<u32>> = HashMap::new();
        for m in merchants.into_iter().flatten() {
            if matches!(m.kind, 21 | 22) && TOWNS.contains(&m.zone()) {
                groups.entry(m.zone()).or_default().insert(m.group);
            }
        }
        // The player's anvil: a kind 24 NPC whose object is a type 8 object
        // of the zone (`upgrading::handle`). The test path has one anvil per
        // town, of the object the test recipes name.
        let mut anvils: HashMap<u8, Vec<u16>> = HashMap::new();
        let mut anvil_spots: HashMap<u8, Vec<(u16, u16)>> = HashMap::new();
        let mut anvil_npcs: HashMap<u8, u16> = HashMap::new();
        match merchants {
            Some(merchants) => {
                for m in merchants
                    .iter()
                    .filter(|m| m.kind == 24 && TOWNS.contains(&m.zone()))
                {
                    let at: Option<(i64, f64, f64)> = db
                        .query_row(
                            "SELECT CAST(json_extract(data,'$.Type') AS INTEGER),CAST(json_extract(data,'$.PosX') AS REAL),CAST(json_extract(data,'$.PosZ') AS REAL) FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id=?1",
                            [u32::from(m.zone()) * 100_000 + u32::from(m.prototype)],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .ok();
                    let kind = at.map(|a| a.0);
                    let list = anvils.entry(m.zone()).or_default();
                    if let (Some(8), Some((_, x, z))) = (kind, at)
                        && !list.contains(&m.prototype)
                    {
                        list.push(m.prototype);
                        anvil_npcs.entry(m.zone()).or_insert(m.id);
                        anvil_spots
                            .entry(m.zone())
                            .or_default()
                            .push(((x * 10.0).round() as u16, (z * 10.0).round() as u16));
                    }
                }
            }
            None => {
                for zone in TOWNS {
                    anvils.insert(zone, vec![5001]);
                }
            }
        }
        anvils.retain(|_, list| !list.is_empty());
        let mut shops: HashMap<u8, HashMap<u32, u64>> = HashMap::new();
        let mut by_group: HashMap<u32, HashSet<u32>> = HashMap::new();
        let mut gear = Vec::new();
        // Real merchants sell by the item's own id (their group ends like it,
        // e.g. 201001), so every extension row is a candidate; the test path
        // without merchants keeps the base ids.
        let ids: Vec<u32> = if merchants.is_some() {
            catalog.item_ids().collect()
        } else {
            catalog.base_ids().collect()
        };
        for id in ids {
            let Some((row, Some(ext))) = catalog.item(id) else {
                continue;
            };
            let (group, grade) = (integer(row, 35), integer(row, 36));
            let unit = merchant_bot::npc_unit_price(catalog, id).unwrap_or(0);
            if group == 0 || unit == 0 || !shop.allows(id, group, grade) {
                continue;
            }
            // `shops::trade`: the item's selling group is the NPC's group / 1000
            // and the item id ends like the NPC's group.
            let key = group as u32 * 1000 + id % 1000;
            if merchants.is_some() {
                by_group.entry(key).or_default().insert(id);
            }
            let mut sold = false;
            for zone in TOWNS {
                if merchants.is_none() || groups.get(&zone).is_some_and(|g| g.contains(&key)) {
                    shops.entry(zone).or_default().insert(id, unit);
                    sold = true;
                }
            }
            // Owner rule: the castle towns' weapon and armour shops (groups
            // ending 000) sell the +0 pieces that cannot be upgraded; a bot
            // buys gear only in Moradon's shops (+1, upgradeable). The town
            // trip finds Moradon when the homeland has nothing for it.
            let plus_zero = merchants.is_some() && id % 1000 == 0;
            if sold && !plus_zero && (0..14).any(|slot| catalog.equip_slot(id, slot)) {
                let low = catalog.level_bound(id).map_or(0, |(low, _)| low);
                gear.push(Offer {
                    id,
                    low,
                    durability: u16::try_from(integer(row, 19) + integer(ext, 12)).unwrap_or(0),
                });
            }
        }
        let mut market = Market::load(db, catalog).unwrap_or_else(|error| {
            tracing::warn!(%error, "merchant market not loaded");
            None
        });
        let upgrades = upgrading::Book::load(db).unwrap_or_default();
        if let (Some(market), Some(anvils)) = (market.as_mut(), anvils.get(&21)) {
            market.link_uniques(|id| Some(upgrades.unlocks(catalog, id, anvils).first()?.upgraded));
        }
        let prizes = prizes::Prizes::load(db, catalog);
        if let Some(market) = market.as_mut() {
            link_fragments(market, &prizes, catalog);
        }
        let alterations = alterations(catalog, market.as_ref(), &upgrades, anvils.get(&21));
        let accessories = crate::accessory::Book::load(db).unwrap_or_default();
        Self {
            market,
            upgrades,
            accessories,
            alterations: std::sync::Arc::new(alterations),
            quest_gear: std::sync::OnceLock::new(),
            prizes,
            anvils,
            anvil_spots,
            anvil_npcs,
            shops,
            by_group,
            gear,
            tariff: Mutex::new(HashMap::new()),
            tax: Mutex::new(HashMap::new()),
        }
    }

    /// Notes the gear quest rewards that cannot be upgraded (see `quest_gear`).
    pub(super) fn note_quest_gear(&self, catalog: &Catalog, rewards: impl Iterator<Item = u32>) {
        let anvils: Vec<u16> = self.anvils.values().flatten().copied().collect();
        self.quest_gear.get_or_init(|| {
            rewards
                .filter(|&id| {
                    matches!(id / 100_000_000, 1 | 2)
                        && self.upgrades.options(catalog, id, &anvils).is_empty()
                })
                .collect()
        });
    }

    fn is_quest_gear(&self, id: u32) -> bool {
        self.quest_gear.get().is_some_and(|set| set.contains(&id))
    }

    /// Town zones that have an anvil a player could use.
    pub(super) fn anvil_zones(&self) -> Vec<u8> {
        let mut zones: Vec<u8> = self.anvils.keys().copied().collect();
        zones.sort_unstable();
        zones
    }

    /// Whether the shop NPC with this selling group sells every one of the
    /// items (a walk to it buys only what it sells, so a bot missing potions
    /// and arrows goes where both are, or uses the town command).
    pub(super) fn npc_sells_all(&self, group: u32, items: &[u32]) -> bool {
        if self.by_group.is_empty() {
            return true;
        }
        self.by_group
            .get(&group)
            .is_some_and(|sold| items.iter().all(|i| sold.contains(i)))
    }

    /// Whether a shop of the town sells the item.
    pub(super) fn sells(&self, zone: u8, id: u32) -> bool {
        self.shops.get(&zone).is_some_and(|s| s.contains_key(&id))
    }

    /// What buying one of an item costs in a town, and the share of it that is
    /// the zone tariff's surcharge (as `shops::trade`: items an NPC pays in
    /// full are not taxed).
    pub(super) fn quote(&self, catalog: &Catalog, zone: u8, id: u32) -> Option<(u64, u64)> {
        let unit = *self.shops.get(&zone)?.get(&id)?;
        let taxed = catalog
            .item(id)
            .is_some_and(|(row, _)| integer(row, 21) != 1);
        if !taxed {
            return Some((unit, 0));
        }
        let tariff = self
            .tariff
            .lock()
            .unwrap()
            .get(&zone)
            .copied()
            .unwrap_or(crate::castle_tax::NEUTRAL);
        Some(crate::castle_tax::adjust(unit, tariff))
    }

    /// What three of an accessory make at Moradon's anvil.
    pub(super) fn compound_step(
        &self,
        catalog: &Catalog,
        id: u32,
    ) -> Option<crate::accessory::Step> {
        if id == 0 {
            return None;
        }
        self.anvils
            .get(&21)?
            .iter()
            .find_map(|&object| self.accessories.step(catalog, id, object))
    }

    /// The compound scroll's price in Moradon, and the tariff in it. No shop
    /// and no monster of the world has the scroll, so bots pay the price its item
    /// row names (owner rule: they compound accessories).
    pub(super) fn compound_scroll(&self, catalog: &Catalog) -> Option<(u64, u64)> {
        let id = crate::accessory::COMPOUND_SCROLL;
        self.quote(catalog, 21, id).or_else(|| {
            let (row, _) = catalog.item(id)?;
            Some((u64::try_from(integer(row, 20)).ok()?, 0)).filter(|p| p.0 > 0)
        })
    }

    /// The shop price of an item in a town (without the tariff).
    pub(super) fn shop_price(&self, zone: u8, id: u32) -> Option<u64> {
        self.shops.get(&zone)?.get(&id).copied()
    }

    /// Notes a surcharge a purchase paid (credited to the treasury by `refresh`).
    fn owe(&self, zone: u8, tax: u64) {
        if tax > 0 {
            *self.tax.lock().unwrap().entry(zone).or_default() += tax;
        }
    }

    /// Reads the town tariffs and credits the surcharges bots paid to the
    /// treasury. Called by the tick, which holds no other lock.
    pub(crate) fn refresh(&self, db: &Connection) {
        let mut tariff = self.tariff.lock().unwrap();
        for zone in TOWNS {
            tariff.insert(zone, crate::castle_tax::zone_tariff(db, zone));
        }
        drop(tariff);
        let owed: Vec<(u8, u64)> = self.tax.lock().unwrap().drain().collect();
        for (zone, tax) in owed {
            if let Err(error) = crate::castle_tax::credit(db, zone, tax) {
                tracing::warn!(%error, zone, "surcharge of natural bots not credited");
                self.owe(zone, tax);
            }
        }
    }

    /// Market value of an item (one unit): the price a merchant bot would ask,
    /// else what the NPC price table says.
    pub(super) fn unit_value(&self, catalog: &Catalog, id: u32) -> u64 {
        let npc = merchant_bot::npc_unit_price(catalog, id).unwrap_or(0);
        self.market
            .as_ref()
            .and_then(|m| m.price_item(catalog, id, &mut Rng::new(u64::from(id))))
            .map_or(npc, u64::from)
    }

    /// The value of a piece at stake in a high-plus attempt (owner rule: the
    /// market's list price, not the NPC's): `Market::high_plus_value`, else
    /// `unit_value`.
    fn high_plus_value(&self, catalog: &Catalog, id: u32) -> u64 {
        self.market
            .as_ref()
            .and_then(|m| m.high_plus_value(catalog, id, &mut Rng::new(u64::from(id))))
            .map_or_else(|| self.unit_value(catalog, id), u64::from)
    }

    /// What the market pays above the NPC for one unit of an item in a
    /// merchant product pool or the market's equipment / high-plus gear lists
    /// (0 for anything else or without a market): the
    /// only market signal; a price derived from the NPC buy price is not.
    pub(super) fn pool_value(&self, id: u32) -> u64 {
        self.market
            .as_ref()
            .and_then(|m| m.pool_price(id, &mut Rng::new(u64::from(id))))
            .map_or(0, u64::from)
    }

    #[cfg(test)]
    pub(crate) fn gear_ids_for_test(&self) -> (Vec<u32>, Vec<u32>) {
        self.market
            .as_ref()
            .map(Market::gear_ids)
            .unwrap_or_default()
    }

    pub(super) fn market(&self) -> Option<&Market> {
        self.market.as_ref()
    }
}

/// Value of a stack of an item (market, or the NPC price without economy).
fn stack_value(econ: Option<&Economy>, catalog: &Catalog, item: &Item) -> u64 {
    let unit = match econ {
        Some(e) => e.unit_value(catalog, item.id),
        None => merchant_bot::npc_unit_price(catalog, item.id).unwrap_or(0),
    };
    unit.saturating_mul(u64::from(item.count.max(1)))
}

/// Whether what is left of a stack is worth keeping for a stall: a stall
/// pays more for a unit than an NPC does, and the kept `STACK_KEEP` units
/// are worth at least `TRADE_MIN_VALUE` (upgrade scrolls are, cheap materials
/// are not). Without an economy nothing decides it: the stack is kept.
/// Monster drops an NPC pays well for (owner list: Gavolt scales, Blood and
/// Bezoar of Glyptodont, Gavolt wing, Zombie Eye, Cursed Bone): sold to the
/// NPC at once when it pays more than `NPC_DIRECT_MIN` a unit, never stalled.
/// Cheaper ones follow the usual rules (ten kept, the rest to the NPC).
const NPC_DIRECT: [u32; 6] = [
    379010000, 379014000, 379015000, 379043000, 379044000, 379045000,
];
const NPC_DIRECT_MIN: u64 = 4_000;

/// Owner rule: weapons, armour and accessories with a market price under this (a
/// Middle Class Elemental Scroll) go to an NPC, never on a stall or in the inn.
const CHEAP_GEAR: u64 = 150_000;
/// Owner rule: a magic weapon with an element goes on a stall from this market price up.
const DEAR_MAGIC: u64 = 500_000;
/// Copies of each kind of gear it could upgrade past the worn piece that a bot
/// keeps although they are that cheap.
const CHEAP_SPARES: usize = 2;
/// See `NatData::works_on`.
const SPARE_PERCENT: i32 = 80;
/// The same for armour: a +1 piece of a better kind beside a worn +5.
const SPARE_ARMOUR_PERCENT: i32 = 60;
/// Owner rule: a piece it does not wear is upgraded only when the road leads to one it
/// would wear, or to this plus: +2 alone wastes the scroll.
const ROAD_PLUS: u32 = 4;
/// A cheap scroll with less than this chance is left alone while a better one exists.
const FAIR_CHANCE: f64 = 0.5;
/// Owner rule: a bot with less Noah than this still sells low class gear to
/// players, its `POOR_PIECES` dearest pieces; a richer one does not bother.
const POOR_NOAH: u32 = 500_000;
const POOR_PIECES: usize = 3;

/// Whether a weapon or piece of armour is of the kind an anvil takes on (extension kind
/// 5); magic, rare and craft items (1 to 3) have a level in their name only.
fn takes_plus(catalog: &Catalog, id: u32) -> bool {
    matches!(id / 100_000_000, 1 | 2)
        && matches!(catalog.item(id), Some((_, Some(ext))) if integer(ext, 7) == 5)
}

/// Gear a player upgraded to +7 or higher, of any class: never for an NPC
/// (owner rule), but for the armour nobody can use (`npc_direct`).
fn high_plus(catalog: &Catalog, id: u32) -> bool {
    takes_plus(catalog, id) && upgrading::plus_level(catalog, id) >= 7 && !npc_direct(catalog, id)
}

/// Whether a magic, rare or craft item (extension kinds 1 to 3: no anvil gives
/// them a plus) has a bonus somebody wants (owner rule): defence against a
/// weapon kind, or HP or MP recovery.
fn wanted_bonus(ext: &[CellValue]) -> bool {
    (15..=20).chain([25, 27]).any(|c| integer(ext, c) > 0)
}

/// A white +0 weapon or piece of armour: no bonus and no upgrade. Owner rule:
/// it goes to an NPC, never on a stall.
fn white_gear(catalog: &Catalog, id: u32) -> bool {
    matches!(id / 100_000_000, 1 | 2)
        && id.is_multiple_of(1000)
        && stack_limit(catalog, id) <= 1
        && matches!(catalog.item(id), Some((_, Some(ext))) if integer(ext, 7) == 0)
}

/// Owner rule: a unique never goes to an NPC; what the bot does not wear waits
/// in the inn and is offered on its stall, however little it is worth to it.
fn stall_unique(catalog: &Catalog, id: u32) -> bool {
    crate::unique_notice::is_unique(catalog, id) && crate::trade::tradable(catalog, id).is_ok()
}

/// What a bot asks on its stall for one unit of an item; `None` when the market
/// has no price for it.
fn asking_price(market: &Market, catalog: &Catalog, item: &Item, rng: &mut Rng) -> Option<u32> {
    let price = market.price_item(catalog, item.id, rng);
    if !stall_unique(catalog, item.id) {
        return price;
    }
    // (Always listed, never under the smallest price worth a stall.)
    let least = TRADE_MIN_VALUE.max(npc_payout(catalog, item).saturating_mul(2));
    let least = u32::try_from(least).unwrap_or(u32::MAX).min(MAX_COINS);
    Some(price.unwrap_or(0).max(least))
}

/// Prices the fragments by what the market or an NPC pays for their prizes.
fn link_fragments(market: &mut Market, prizes: &prizes::Prizes, catalog: &Catalog) {
    let prices = prizes.fragment_prices(|id| {
        let npc = npc_payout(catalog, &one(id));
        let item = one(id);
        let stall = asking_price(market, catalog, &item, &mut Rng::new(u64::from(id)));
        npc.max(stall.map_or(0, u64::from))
    });
    market.link_fragments(prices);
}

/// The bots' prices for the admin tool.
pub(crate) struct PriceList(Market);

impl PriceList {
    /// `None` when the save has no merchant bot rules.
    pub(crate) fn load(db: &Connection, catalog: &Catalog) -> anyhow::Result<Option<Self>> {
        let Some(mut market) = Market::load(db, catalog)? else {
            return Ok(None);
        };
        let upgrades = upgrading::Book::load(db).unwrap_or_default();
        market.link_uniques(|id| Some(upgrades.unlocks(catalog, id, &[5001]).first()?.upgraded));
        link_fragments(&mut market, &prizes::Prizes::load(db, catalog), catalog);
        Ok(Some(Self(market)))
    }

    /// The lowest and highest price a bot asks for one unit; `None` for what
    /// bots never list on a stall.
    pub(crate) fn range(&self, catalog: &Catalog, id: u32) -> Option<[u32; 2]> {
        if crate::trade::tradable(catalog, id).is_err()
            || npc_direct(catalog, id)
            || prizes::is_prize(id) && !prizes::is_traded(id)
            || is_supply(id) && !prizes::is_traded(id)
            // Nobody can make an accessory above +5.
            || matches!(catalog.item(id), Some((row, _)) if (91..=94).contains(&integer(row, 10)))
                && upgrading::plus_level(catalog, id) > crate::accessory::TOP_LEVEL
        {
            return None;
        }
        let item = one(id);
        let mut range: Option<[u32; 2]> = None;
        // (The spread of a price is random; the same rolls for every item.)
        for seed in 0..PRICE_ROLLS {
            let price = asking_price(&self.0, catalog, &item, &mut Rng::new(seed))?;
            let [low, high] = range.unwrap_or([price; 2]);
            range = Some([low.min(price), high.max(price)]);
            // (Most gear has one fixed price.)
            if seed == 7 && range == Some([price; 2]) {
                break;
            }
        }
        range.filter(|r| u64::from(r[1]) > npc_payout(catalog, &item))
    }

    /// What an NPC pays for one unit.
    pub(crate) fn npc(catalog: &Catalog, id: u32) -> u64 {
        npc_payout(catalog, &one(id))
    }
}

/// How many times `PriceList` rolls a price to find its range.
const PRICE_ROLLS: u64 = 64;

fn one(id: u32) -> Item {
    Item {
        id,
        durability: 1,
        count: 1,
        flag: 0,
    }
}

fn npc_direct(catalog: &Catalog, id: u32) -> bool {
    if stall_unique(catalog, id) {
        return false;
    }
    super::builds::dead_end_armour(catalog, id)
        || white_gear(catalog, id)
        || NPC_DIRECT.contains(&id) && npc_payout(catalog, &one(id)) > NPC_DIRECT_MIN
}

/// See `Economy::alterations`.
fn alterations(
    catalog: &Catalog,
    market: Option<&Market>,
    upgrades: &upgrading::Book,
    anvils: Option<&Vec<u16>>,
) -> HashMap<u32, Vec<(u32, u32)>> {
    let (Some(market), Some(anvils)) = (market, anvils) else {
        return HashMap::new();
    };
    let ids: HashSet<u32> = market
        .listed_gear()
        .filter(|&id| id / 100_000_000 == 2)
        .collect();
    ids.into_iter()
        .filter_map(|id| {
            let safe: Vec<(u32, u32)> = upgrades
                .options(catalog, id, anvils)
                .into_iter()
                .filter(|p| upgrading::success_chance(p.rate, false) >= 1.0)
                .filter(|p| upgrades.own_class_scroll(catalog, id, p.scroll))
                .map(|p| (p.scroll, p.upgraded))
                .collect();
            (!safe.is_empty()).then_some((id, safe))
        })
        .collect()
}

fn stall_worthy(econ: Option<&Economy>, catalog: &Catalog, id: u32) -> bool {
    if npc_direct(catalog, id) {
        return false;
    }
    let one = Item {
        id,
        durability: 1,
        count: 1,
        flag: 0,
    };
    econ.is_none_or(|e| {
        let unit = e.unit_value(catalog, id);
        unit > npc_payout(catalog, &one)
            && unit.saturating_mul(u64::from(STACK_KEEP)) >= TRADE_MIN_VALUE
    })
}

/// Whether an alteration puts a stat, HP or MP bonus on a weapon. Owner rule:
/// bots give weapons elements only (a shield counts as armour).
fn stat_bonus_on_weapon(catalog: &Catalog, item: u32, result: u32) -> bool {
    let bonus = |id: u32| {
        catalog.item(id).map_or(0, |(_, ext)| {
            ext.map_or(0, |row| {
                (30..=36).map(|c| integer(row, c).max(0)).sum::<i32>()
            })
        })
    };
    item / 100_000_000 == 1
        && super::natural::power(catalog, item).0 > 0
        && upgrading::plus_level(catalog, item) == upgrading::plus_level(catalog, result)
        && bonus(result) > bonus(item)
}

/// Whether this bot is one of the few that try +8 with this item although it
/// is worth more than `HIGH_PLUS_PERCENT` of its Noah (see `DARE_ONE_IN`). Fixed
/// per bot and item, so the town trip check and the anvil visit agree.
fn dares(catalog: &Catalog, name: &str, item: u32, plan: &upgrading::Plan) -> bool {
    let seed = name.bytes().fold(u64::from(item), |h, b| {
        h.wrapping_mul(1_099_511_628_211) ^ u64::from(b)
    });
    upgrading::plus_level(catalog, plan.upgraded) == upgrading::HIGH_PLUS
        && upgrading::success_chance(plan.rate, false) >= DARE_CHANCE
        && Rng::new(seed).range(0, DARE_ONE_IN - 1) == 0
}

/// What `NatData::leads_on` follows a piece with.
struct Road<'a> {
    econ: &'a Economy,
    catalog: &'a Catalog,
    zone: u8,
    /// A piece it has no use for itself.
    stock: bool,
    /// The spare it works on (`NatData::works_on`).
    climbs: bool,
}

/// Whether the scroll rarely works while another one does the same step better.
fn poor_odds(options: &[upgrading::Plan], plan: &upgrading::Plan) -> bool {
    upgrading::success_chance(plan.rate, false) < FAIR_CHANCE
        && options
            .iter()
            .any(|o| o.upgraded == plan.upgraded && o.rate > plan.rate)
}

/// Whether a try at the next plus pays on average at market prices: a bot also
/// upgrades to sell dearer (owner rule), not only to wear. Only for weapons and
/// armour the market lists, itself or the plain piece of the same plus.
fn pays_to_sell(
    econ: &Economy,
    catalog: &Catalog,
    item: u32,
    plan: &upgrading::Plan,
    cost: u64,
) -> bool {
    let plus = upgrading::plus_level(catalog, plan.upgraded);
    let plain = plan.upgraded / 1000 * 1000 + plus;
    plus > upgrading::plus_level(catalog, item)
        && matches!(item / 100_000_000, 1 | 2)
        && (econ.pool_value(plan.upgraded) > 0 || econ.pool_value(plain) > 0)
        && upgrading::success_chance(plan.rate, false)
            * econ.high_plus_value(catalog, plan.upgraded) as f64
            >= econ.high_plus_value(catalog, item).saturating_add(cost) as f64
}

/// Owner rule: a natural bot throws away loot it cannot stack that is worth
/// less than this (Noah) to an NPC and on the market, like a player binning
/// junk, so its bag fills slower and it makes fewer town trips. The limit
/// grows with the level: 1,000 below level 25, 5,000 from level 25, 10,000
/// from level 60.
pub(super) fn trash_below(level: u8) -> u64 {
    match level {
        0..=24 => 1_000,
        25..=59 => 5_000,
        _ => 10_000,
    }
}

/// What an NPC pays for an item.
fn npc_payout(catalog: &Catalog, item: &Item) -> u64 {
    let Some((row, Some(ext))) = catalog.item(item.id) else {
        return 0;
    };
    let unit = u64::try_from(integer(row, 20))
        .unwrap_or(0)
        .saturating_mul(u64::try_from(integer(ext, 13)).unwrap_or(0));
    crate::shops::sell_value(unit, u64::from(item.count), integer(row, 21))
}

fn stack_limit(catalog: &Catalog, id: u32) -> u16 {
    if crate::trade::tradable(catalog, id).unwrap_or(false) {
        crate::trade::stack_limit(catalog, id)
    } else {
        1
    }
}

impl NatData {
    pub(super) fn count_of(&self, id: u32) -> u32 {
        self.bag
            .iter()
            .filter(|i| i.id == id)
            .map(|i| u32::from(i.count))
            .sum()
    }

    /// Arrows carried.
    pub(super) fn arrows(&self) -> u32 {
        self.bag
            .iter()
            .filter(|i| i.id / 1_000_000 == ARROW_FAMILY)
            .map(|i| u32::from(i.count))
            .sum()
    }

    /// Puts the mage's Master 2 scroll in the bag once it is level 62 and has
    /// none (the bag or inn), a bot that has it keeps it. A full bag waits
    /// for the next fit (after a town visit has sold things). Returns whether
    /// it was given.
    pub(super) fn grant_master_scroll(&mut self, catalog: &Catalog, job: u8, level: u8) -> bool {
        if job != 3 || level < MASTER_2_LEVEL || self.held_units(MASTER_SCROLL) > 0 {
            return false;
        }
        let Some((row, Some(ext))) = catalog.item(MASTER_SCROLL) else {
            return false;
        };
        let durability = u16::try_from(integer(row, 19) + integer(ext, 12)).unwrap_or(0);
        self.give(
            catalog,
            Item {
                id: MASTER_SCROLL,
                durability,
                count: 1,
                flag: 0,
            },
        )
    }

    /// Takes `n` of an item from the bag (all of it or nothing).
    pub(crate) fn take_item(&mut self, id: u32, n: u16) -> bool {
        self.take_where(n, |i| i.id == id)
    }

    /// Takes `n` arrows (any arrow item), all or nothing.
    pub(super) fn take_arrows(&mut self, n: u16) -> bool {
        self.take_where(n, |i| i.id / 1_000_000 == ARROW_FAMILY)
    }

    /// Puts back `n` arrows of a shot that was never loosed.
    pub(super) fn return_arrows(&mut self, n: u16) {
        if let Some(item) = self
            .bag
            .iter_mut()
            .find(|i| i.id / 1_000_000 == ARROW_FAMILY)
        {
            item.count = item.count.saturating_add(n).min(9_999);
            self.items_dirty = true;
        }
    }

    fn take_where(&mut self, n: u16, wanted: impl Fn(&Item) -> bool) -> bool {
        let have: u32 = self
            .bag
            .iter()
            .filter(|i| wanted(i))
            .map(|i| u32::from(i.count))
            .sum();
        if n == 0 || have < u32::from(n) {
            return false;
        }
        let mut left = n;
        for item in self.bag.iter_mut().filter(|i| wanted(i)) {
            let part = item.count.min(left);
            item.count -= part;
            left -= part;
            if item.count == 0 {
                *item = Item::default();
            }
            if left == 0 {
                break;
            }
        }
        self.items_dirty = true;
        true
    }

    /// Whether a bag slot is free for an item (an empty one, or a stack with room).
    fn room_for(&self, catalog: &Catalog, item: &Item) -> Option<usize> {
        let limit = stack_limit(catalog, item.id);
        self.bag
            .iter()
            .position(|i| {
                limit > 1
                    && i.id == item.id
                    && i.durability == item.durability
                    && !i.sealed()
                    && u32::from(i.count) + u32::from(item.count) <= u32::from(limit)
            })
            .or_else(|| self.bag.iter().position(|i| i.id == 0))
    }

    /// Puts an item in the bag; false when there is no room.
    pub(super) fn give(&mut self, catalog: &Catalog, item: Item) -> bool {
        let Some(slot) = self.room_for(catalog, &item) else {
            return false;
        };
        if self.bag[slot].id == 0 {
            self.bag[slot] = item;
        } else {
            self.bag[slot].count += item.count;
        }
        self.items_dirty = true;
        true
    }

    /// Noah plus the market value of everything it owns (bag, worn, inn).
    pub(super) fn net_worth(&self, econ: Option<&Economy>, catalog: &Catalog) -> u64 {
        let items: u64 = self
            .bag
            .iter()
            .chain(self.equip.iter())
            .chain(self.inn.iter())
            .filter(|i| i.id != 0)
            .map(|i| stack_value(econ, catalog, i))
            .sum();
        u64::from(self.coins) + items
    }

    /// Whether an item is worth trading for a bot of this net worth.
    pub(super) fn worth_trading(
        &self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        item: &Item,
        net_worth: u64,
    ) -> bool {
        self.worth_storing(econ, catalog, item, net_worth)
            && !econ.is_some_and(|e| e.npc_gear(catalog, item.id))
    }

    /// `worth_trading`, but for the gear that only an NPC gets (`npc_gear`).
    fn worth_storing(
        &self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        item: &Item,
        net_worth: u64,
    ) -> bool {
        if stall_unique(catalog, item.id)
            || econ.is_some_and(|e| e.market.is_some())
                && high_plus(catalog, item.id)
                && crate::trade::tradable(catalog, item.id).is_ok()
        {
            return true;
        }
        let value = stack_value(econ, catalog, item);
        econ.is_some_and(|e| e.market.is_some() && !e.plain_shop_gear(catalog, item.id))
            && !npc_direct(catalog, item.id)
            && (!prizes::is_prize(item.id) || self.sells_prize(item.id))
            && value >= TRADE_MIN_VALUE
            && value.saturating_mul(100) >= net_worth.saturating_mul(TRADE_NET_WORTH_PERCENT)
            && crate::trade::tradable(catalog, item.id).is_ok()
            && value > npc_payout(catalog, item)
    }

    /// Whether a looted item is junk a player would bin at once instead of
    /// carrying to a town (owner rule, `trash_below`): not stackable, worth
    /// less than `trash_below(level)` both to an NPC and (with a market) as a
    /// merchant pool product, and not something the bot wears, could wear soon, keeps for a
    /// quest, or uses as a supply. Items without a catalog row stay as before.
    pub(super) fn is_litter(
        &self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        if id == 0
            || is_supply(id)
            || prizes::is_prize(id)
            || stall_unique(catalog, id)
            || !matches!(catalog.item(id), Some((_, Some(_))))
        {
            return false;
        }
        // Countable as the bag stacks it (`receive`), or non-tradable with a stack limit.
        let countable = matches!(catalog.item(id), Some((row, _)) if integer(row, 23) != 0);
        if countable || stack_limit(catalog, id) > 1 || self.keep.iter().any(|&(k, _)| k == id) {
            return false;
        }
        let limit = trash_below(level);
        let one = Item {
            id,
            durability: 1,
            count: 1,
            flag: 0,
        };
        if npc_payout(catalog, &one) >= limit || econ.is_some_and(|e| e.pool_value(id) >= limit) {
            return false;
        }
        self.better_slot(catalog, id, character, level).is_none()
            && !self.needed_soon(catalog, character, level, &one)
    }

    /// Items it may wear within five levels are kept.
    fn needed_soon(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        item: &Item,
    ) -> bool {
        self.keep.iter().any(|&(id, need)| {
            id == item.id && self.count_of(id).saturating_sub(u32::from(item.count)) < need
        }) || self.gear.grows_into(catalog, character, level, item.id)
            || self.keeps_partner(catalog, character, level, item.id)
            || item.id == self.compound
            || catalog.level_bound(item.id).is_some_and(|(low, _)| {
                low > level
                    && low <= level.saturating_add(5)
                    && catalog.eligible(item.id, character, low).is_ok()
                    && (0..14).any(|slot| catalog.equip_slot(item.id, slot))
            })
    }

    /// Sells to an NPC what the bot does not need, keeps (in the bag, or
    /// moves to the inn) what is worth trading for its net worth. Supplies
    /// stay. Returns whether anything was sold.
    #[cfg(test)]
    pub(crate) fn dispose(
        &mut self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) -> bool {
        self.dispose_with(econ, catalog, character, level, &HashMap::new())
    }

    /// Unsealed units of an item in the bag and the inn together.
    fn held_units(&self, id: u32) -> u32 {
        self.bag
            .iter()
            .chain(self.inn.iter())
            .filter(|i| i.id == id && !i.sealed())
            .map(|i| u32::from(i.count))
            .sum()
    }

    /// Units of a stackable item that are beyond what the bot keeps (quest
    /// needs, plus `STACK_KEEP` or the scrolls its upgrades need, if more),
    /// bag and inn counted together. Supplies, sealed and non-stackable
    /// items have no excess.
    fn stack_excess(&self, catalog: &Catalog, id: u32, scrolls: &HashMap<u32, u32>) -> u32 {
        if id == 0 || is_supply(id) || prizes::is_prize(id) || stack_limit(catalog, id) <= 1 {
            return 0;
        }
        let held = self.held_units(id);
        let quest = self
            .keep
            .iter()
            .filter(|&&(k, _)| k == id)
            .map(|&(_, n)| n)
            .max()
            .unwrap_or(0);
        let own = scrolls.get(&id).copied().unwrap_or(0).max(STACK_KEEP);
        held.saturating_sub(quest.saturating_add(own))
    }

    /// Sells the excess of every stackable item to an NPC (inn first, then
    /// the bag). Returns whether anything was sold.
    fn sell_stack_excess(&mut self, catalog: &Catalog, scrolls: &HashMap<u32, u32>) -> bool {
        let mut ids: Vec<u32> = self
            .bag
            .iter()
            .chain(self.inn.iter())
            .map(|i| i.id)
            .filter(|&id| id != 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut sold = false;
        for id in ids {
            // A full purse would get nothing for it: keep the goods.
            if self.coins >= MAX_COINS {
                break;
            }
            let mut left = self.stack_excess(catalog, id, scrolls);
            if left == 0 || catalog.item(id).is_none_or(|(_, ext)| ext.is_none()) {
                continue;
            }
            let mut earned = 0u64;
            for inn in [true, false] {
                let list: &mut [Item] = if inn { &mut self.inn } else { &mut self.bag };
                for slot in list.iter_mut().filter(|i| i.id == id && !i.sealed()) {
                    if left == 0 {
                        break;
                    }
                    let part = u16::try_from(left).unwrap_or(u16::MAX).min(slot.count);
                    earned += npc_payout(
                        catalog,
                        &Item {
                            count: part,
                            ..*slot
                        },
                    );
                    slot.count -= part;
                    left -= u32::from(part);
                    if slot.count == 0 {
                        *slot = Item::default();
                    }
                    if inn {
                        self.inn_dirty = true;
                    }
                    self.items_dirty = true;
                    sold = true;
                }
            }
            self.coins = u32::try_from(u64::from(self.coins) + earned)
                .unwrap_or(MAX_COINS)
                .min(MAX_COINS);
        }
        sold
    }

    /// Items of the potion family (389) it does not drink, from the bag and
    /// the inn, go to the NPC: dropped potions of other kinds, resistance
    /// potions, and the gems and holy water that share the family (Crystal,
    /// Opal, Crude Sapphire). `is_supply` keeps the family out of every other
    /// sale, so without this they would stay for good (owner report: a poor
    /// level 48 bot kept a fortune in gems). Its HP and MP ladder potions
    /// and quest items (`keep`) stay.
    pub(super) fn tidy_supplies(&mut self, catalog: &Catalog, book: &support::Book) {
        let used: HashSet<u32> = book
            .potions(false)
            .into_iter()
            .chain(book.potions(true))
            .map(|(id, _)| id)
            .collect();
        let sells = |item: &Item, keep: &[(u32, u32)]| {
            item.id != 0
                && !item.sealed()
                && item.id / 1_000_000 == POTION_FAMILY
                && !prizes::is_prize(item.id)
                && !used.contains(&item.id)
                && !keep.iter().any(|&(id, _)| id == item.id)
        };
        let mut earned = 0u64;
        for index in 0..self.bag.len() {
            let item = self.bag[index];
            if sells(&item, &self.keep) {
                earned += npc_payout(catalog, &item);
                self.bag[index] = Item::default();
                self.items_dirty = true;
            }
        }
        for index in 0..self.inn.len() {
            let item = self.inn[index];
            if sells(&item, &self.keep) {
                earned += npc_payout(catalog, &item);
                self.inn[index] = Item::default();
                self.inn_dirty = true;
            }
        }
        self.coins = u32::try_from(u64::from(self.coins) + earned)
            .unwrap_or(MAX_COINS)
            .min(MAX_COINS);
    }

    /// `dispose`, with the upgrade scrolls (item, count) the bot's planned
    /// anvil attempts need: they are kept even above `STACK_KEEP`.
    pub(crate) fn dispose_with(
        &mut self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        scrolls: &HashMap<u32, u32>,
    ) -> bool {
        let mut sold = self.sell_stack_excess(catalog, scrolls);
        let worth = self.net_worth(econ, catalog);
        for index in 0..self.bag.len() {
            let item = self.bag[index];
            if prizes::is_prize(item.id) && !item.sealed() {
                // Opened in Moradon; until then it waits in the inn.
                self.store(catalog, index);
                continue;
            }
            if item.id == 0 || item.sealed() || is_supply(item.id) || keeps_disguise(level, item.id)
            {
                continue;
            }
            if catalog.item(item.id).is_none_or(|(_, ext)| ext.is_none())
                || (self.needed_soon(catalog, character, level, &item)
                    && !super::builds::dead_end_armour(catalog, item.id))
            {
                continue;
            }
            if econ.is_some_and(|e| self.keeps_backup(e, catalog, character, level, &item))
                || self.worth_trading(econ, catalog, &item, worth)
                || (self.worth_storing(econ, catalog, &item, worth)
                    && self.keeps_spare(catalog, character, level, &item))
                || econ.is_some_and(|e| self.sells_cheap(e, catalog, &item))
                || self.worth_keeping(econ, catalog, &item)
            {
                if self.store(catalog, index) {
                    continue;
                }
                // The inn is full: it stays in the bag for a stall.
                continue;
            }
            if stack_limit(catalog, item.id) > 1
                && (scrolls.contains_key(&item.id) || stall_worthy(econ, catalog, item.id))
            {
                // What is left of a stall-worthy stack, or of the scrolls the
                // planned upgrade uses, is kept (`sell_stack_excess` already
                // sold what is beyond the cap); cheap stacks a stall would not
                // pay more for go to the NPC as before. A stall-worthy stack
                // waits in the inn for the day's stall (`plan_stall` takes it
                // out), so the bag keeps room for loot.
                // (Quest items stay in the bag: a quest counts the bag.)
                if !scrolls.contains_key(&item.id)
                    && !self.keep.iter().any(|&(id, _)| id == item.id)
                {
                    self.store(catalog, index);
                }
                continue;
            }
            let value = npc_payout(catalog, &item);
            self.coins = u32::try_from(u64::from(self.coins) + value)
                .unwrap_or(MAX_COINS)
                .min(MAX_COINS);
            self.bag[index] = Item::default();
            self.items_dirty = true;
            sold = true;
        }
        self.replaced.clear();
        self.sell_npc_goods_of_inn(econ, catalog, character, level) || sold
    }

    /// What only an NPC takes (`npc_direct`: Destruction and Talia pieces, white
    /// gear; `Economy::npc_gear`: cheap gear and bonuses nobody wants) is sold out of the inn too, at every town visit: before, it left
    /// only with a stall. A piece better than the worn one stays for
    /// `retrieve_wearable`, a backup of quest gear stays too.
    fn sell_npc_goods_of_inn(
        &mut self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) -> bool {
        let mut sold = false;
        for index in 0..self.inn.len() {
            let item = self.inn[index];
            if item.id == 0
                || item.sealed()
                || !(npc_direct(catalog, item.id)
                    || econ.is_some_and(|e| {
                        e.npc_gear(catalog, item.id) && !self.sells_cheap(e, catalog, &item)
                    }) && !self.keeps_spare(catalog, character, level, &item))
                || (self.needed_soon(catalog, character, level, &item)
                    && !super::builds::dead_end_armour(catalog, item.id))
                || econ.is_some_and(|e| self.keeps_backup(e, catalog, character, level, &item))
                || self
                    .better_slot(catalog, item.id, character, level)
                    .is_some()
            {
                continue;
            }
            self.coins = u32::try_from(u64::from(self.coins) + npc_payout(catalog, &item))
                .unwrap_or(MAX_COINS)
                .min(MAX_COINS);
            self.inn[index] = Item::default();
            self.inn_dirty = true;
            sold = true;
        }
        sold
    }

    /// Owner rule: quest gear that cannot be upgraded (a quest dagger, say) is
    /// never sold when something better replaces it. The best piece of each
    /// kind waits in the inn and is worn again if the better one is lost.
    fn keeps_backup(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        item: &Item,
    ) -> bool {
        let kind = |id: u32| {
            (
                catalog.item(id).map_or(0, |(row, _)| integer(row, 10)),
                (0..14).find(|&s| catalog.equip_slot(id, s)),
            )
        };
        let rank = |id: u32| (self.upgrade_score(catalog, id), id);
        econ.is_quest_gear(item.id)
            && catalog.eligible(item.id, character, level).is_ok()
            && !self.bag.iter().chain(self.inn.iter()).any(|other| {
                econ.is_quest_gear(other.id)
                    && rank(other.id) > rank(item.id)
                    && kind(other.id) == kind(item.id)
                    && catalog.eligible(other.id, character, level).is_ok()
            })
    }

    /// Whether a poor bot keeps a cheap low class weapon or armour with a plus
    /// for its stall: one of its `POOR_PIECES` dearest.
    fn sells_cheap(&self, econ: &Economy, catalog: &Catalog, item: &Item) -> bool {
        let worth = |id: u32| {
            let low = matches!(id / 100_000_000, 1 | 2)
                && matches!(catalog.item(id), Some((row, Some(ext)))
                    if integer(row, 36) == 1 && integer(ext, 7) == 5)
                && econ.npc_gear(catalog, id)
                && !npc_direct(catalog, id);
            low.then(|| econ.unit_value(catalog, id))
                .filter(|&v| v >= TRADE_MIN_VALUE && v > npc_payout(catalog, &one(id)))
                .map(|v| (v, id))
        };
        self.coins < POOR_NOAH
            && worth(item.id).is_some_and(|own| {
                self.bag
                    .iter()
                    .chain(self.inn.iter())
                    .filter(|i| i.id != 0 && !i.sealed())
                    .filter_map(|i| worth(i.id))
                    .filter(|&other| other >= own)
                    .count()
                    <= POOR_PIECES
            })
    }

    /// Whether it works on a spare piece instead of selling it (owner rule): the
    /// best of its kind for a slot, close to the worn piece (`SPARE_PERCENT`) and
    /// better than that at +7. (True for every copy of it; a stall leaves one.)
    fn works_on(&self, catalog: &Catalog, id: u32) -> bool {
        // (The slot it is for, the kind of weapon, its score at +7 and now.)
        let rank = |id: u32| {
            let plus = upgrading::plus_level(catalog, id);
            // (A unique takes the plus levels once it is +1, see `opens_unique`.)
            if !(takes_plus(catalog, id) || stall_unique(catalog, id)) || !(1..7).contains(&plus) {
                return None;
            }
            let best = id - plus + 7;
            let slot = (0..14).find(|&s| catalog.equip_slot(id, s))?;
            let weapon = super::natural::power(catalog, id).0 > 0;
            (upgrading::plus_level(catalog, best) == 7).then(|| {
                (
                    (slot, weapon.then(|| super::natural::family(catalog, id))),
                    (
                        self.spare_score(catalog, best),
                        self.spare_score(catalog, id),
                        id,
                    ),
                )
            })
        };
        let Some(((slot, family), own)) = rank(id) else {
            return false;
        };
        let worn = self.held_at(catalog, slot);
        if worn == 0
            || family.is_some_and(|f| super::natural::family(catalog, worn) != f)
            || self.gear.job == 0
        {
            return false;
        }
        let worn = self.spare_score(catalog, worn);
        let close = if family.is_some() {
            SPARE_PERCENT
        } else {
            SPARE_ARMOUR_PERCENT
        };
        own.0 > worn
            && (own.1 * 100 >= worn * close || stall_unique(catalog, id))
            && self
                .bag
                .iter()
                .chain(self.inn.iter())
                .filter(|i| i.id != 0 && !i.sealed() && self.spares.contains(&i.id))
                .filter_map(|i| rank(i.id))
                .all(|(k, other)| k != (slot, family) || other <= own)
    }

    /// Whether the scroll of this plan is worth reading on a spare +0 unique: its +1
    /// is no stronger, but the steps up to `SAFE_PLUS` cannot fail either (a Blessed
    /// Upgrade Scroll), and there it beats the worn piece of its kind.
    fn opens_unique(&self, catalog: &Catalog, id: u32, plan: &upgrading::Plan) -> bool {
        let safe = plan.upgraded + SAFE_PLUS - 1;
        let Some(slot) = (0..14).find(|&s| catalog.equip_slot(id, s)) else {
            return false;
        };
        let worn = self.held_at(catalog, slot);
        worn != 0
            && upgrading::is_unlock(catalog, id, plan)
            && upgrading::plus_level(catalog, safe) == SAFE_PLUS
            && super::natural::family(catalog, worn) == super::natural::family(catalog, id)
            && self.upgrade_score(catalog, safe) > self.upgrade_score(catalog, worn)
    }

    /// Whether a stall leaves one copy of this spare: the bot makes it its next piece.
    fn keeps_to_raise(&self, econ: &Economy, catalog: &Catalog, id: u32) -> bool {
        self.spares.contains(&id)
            && (self.works_on(catalog, id) && econ.has_plus_recipe(catalog, id)
                || econ.anvils.values().any(|anvils| {
                    econ.upgrades
                        .unlocks(catalog, id, anvils)
                        .iter()
                        .any(|p| self.opens_unique(catalog, id, p))
                }))
    }

    /// Whether it keeps a piece to upgrade for itself: one it can wear that at +7
    /// would beat the worn one, the best `CHEAP_SPARES` of each kind.
    fn keeps_spare(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        item: &Item,
    ) -> bool {
        // (Its kind, and its score at +7 and now.)
        let rank = |id: u32| {
            let plus = upgrading::plus_level(catalog, id);
            if !takes_plus(catalog, id) || !(1..7).contains(&plus) {
                return None;
            }
            let best = id - plus + 7;
            (upgrading::plus_level(catalog, best) == 7
                && catalog.eligible(id, character, level).is_ok())
            .then(|| {
                (
                    catalog.item(id).map_or(0, |(row, _)| integer(row, 10)),
                    (
                        self.spare_score(catalog, best),
                        self.spare_score(catalog, id),
                    ),
                )
            })
        };
        let Some((kind, own)) = rank(item.id) else {
            return false;
        };
        let worn = (0..14)
            .filter(|&s| catalog.equip_slot(item.id, s))
            .map(|s| match self.held_at(catalog, s) {
                0 => i32::MIN,
                id => self.spare_score(catalog, id),
            })
            .min();
        worn.is_some_and(|worn| own.0 > worn)
            && self
                .bag
                .iter()
                .chain(self.inn.iter())
                .filter(|i| i.id != 0 && !i.sealed())
                .filter_map(|i| rank(i.id))
                .filter(|&(k, other)| k == kind && other >= own)
                .count()
                <= CHEAP_SPARES
    }

    /// A piece an upgrade replaced goes to the inn rather than to an NPC when
    /// it is worth that much and the inn has room to spare.
    fn worth_keeping(&self, econ: Option<&Economy>, catalog: &Catalog, item: &Item) -> bool {
        self.replaced.contains(&item.id)
            && !npc_direct(catalog, item.id)
            && !econ.is_some_and(|e| e.npc_gear(catalog, item.id))
            && stack_value(econ, catalog, item) >= INN_KEEP_VALUE
            && crate::trade::tradable(catalog, item.id).is_ok()
            && self.inn.iter().filter(|i| i.id == 0).count()
                + INN_SLOTS.saturating_sub(self.inn.len())
                > INN_SPARE
    }

    /// Moves a bag slot into the inn (merging stacks). False when the inn is full.
    pub(super) fn store(&mut self, catalog: &Catalog, slot: usize) -> bool {
        let item = self.bag[slot];
        if item.id == 0 {
            return false;
        }
        if self.inn.len() < INN_SLOTS {
            self.inn.resize(INN_SLOTS, Item::default());
        }
        let limit = stack_limit(catalog, item.id);
        let target = self
            .inn
            .iter()
            .position(|i| {
                limit > 1
                    && i.id == item.id
                    && i.durability == item.durability
                    && u32::from(i.count) + u32::from(item.count) <= u32::from(limit)
            })
            .or_else(|| self.inn.iter().position(|i| i.id == 0));
        let Some(target) = target else {
            return false;
        };
        if self.inn[target].id == 0 {
            self.inn[target] = item;
        } else {
            self.inn[target].count += item.count;
        }
        self.bag[slot] = Item::default();
        self.items_dirty = true;
        self.inn_dirty = true;
        true
    }

    /// Moves an inn slot into the bag. False when the bag has no room.
    pub(super) fn retrieve(&mut self, catalog: &Catalog, slot: usize) -> bool {
        let Some(&item) = self.inn.get(slot).filter(|i| i.id != 0) else {
            return false;
        };
        if !self.give(catalog, item) {
            return false;
        }
        self.inn[slot] = Item::default();
        self.inn_dirty = true;
        true
    }

    /// Takes out of the inn what the character may wear now and that beats what
    /// it wears, one-handed weapons that only together beat a two-hander too.
    pub(super) fn retrieve_wearable(
        &mut self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) {
        let pair = self
            .best_hands(catalog, character, level, Stores::Inn, None)
            .unwrap_or_default();
        // (A weapon for either hand is judged only as part of the pair.)
        let paired = |id: u32| {
            self.dual_wields()
                && !catalog.two_handed(id)
                && super::natural::power(catalog, id).0 > 0
        };
        let wanted: Vec<usize> = self
            .inn
            .iter()
            .enumerate()
            .filter(|&(slot, i)| {
                i.id != 0
                    && !i.sealed()
                    && i.count == 1
                    && (pair.contains(&Held::Inn(slot))
                        || (!paired(i.id)
                            && self.better_slot(catalog, i.id, character, level).is_some()))
            })
            .map(|(slot, _)| slot)
            .collect();
        for slot in wanted {
            self.retrieve(catalog, slot);
        }
    }

    /// Pays `price` (and notes the surcharge in it) for a purchase.
    pub(super) fn pay(&mut self, econ: &Economy, zone: u8, price: u64, tax: u64) {
        self.coins = self
            .coins
            .saturating_sub(u32::try_from(price).unwrap_or(u32::MAX));
        econ.owe(zone, tax);
    }

    /// The potions (and arrows) a bot wants at the shops of `zone`, and how
    /// many of each it lacks: the cost-effective grade for its pool and level
    /// (`support::wanted_rung`: the cheapest per point that still matters, a
    /// grade higher only after real pressure), else the best sold grade below
    /// it. A grade whose smallest kit (a third of the target) does not fit the
    /// supply share of its Noah is skipped for a cheaper one.
    fn supply_wants(
        &self,
        econ: &Economy,
        book: &support::Book,
        pool: &Pool,
        zone: u8,
    ) -> Vec<(u32, u32, u32)> {
        let archer = pool.archer;
        let mut wants: Vec<(u32, u32, u32)> = Vec::new();
        for (mp, target) in [(false, HP_TARGET), (true, MP_TARGET)] {
            let options = book.potions(mp);
            let size = if mp { pool.mp } else { pool.hp };
            let price = |item: u32| econ.shop_price(zone, item).unwrap_or(0);
            let Some(want) = support::wanted_rung(
                &options,
                &price,
                size,
                pool.job,
                pool.level,
                mp,
                pool.up[usize::from(mp)],
            ) else {
                continue;
            };
            let sold = |i: usize| econ.sells(zone, options[i].0);
            let budget = u64::from(self.coins) * SUPPLY_PERCENT / 100;
            let affordable = |i: usize| price(options[i].0) * u64::from(target / 3) <= budget;
            let pick = (0..=want)
                .rev()
                .filter(|&i| sold(i))
                .find(|&i| affordable(i))
                .or_else(|| (0..=want).find(|&i| sold(i)))
                .or_else(|| (want + 1..options.len()).find(|&i| sold(i)));
            let Some(pick) = pick else {
                continue;
            };
            let item = options[pick].0;
            let have: u32 = options.iter().map(|(i, _)| self.count_of(*i)).sum();
            let target = if let Some((most, percent)) = large_stock(pool.job, mp) {
                let share = u64::from(self.coins) * percent / 100;
                let paid = u32::try_from(share / price(item).max(1)).unwrap_or(u32::MAX);
                // (What it carries is paid already.)
                have.saturating_add(paid).clamp(target, most)
            } else {
                target
            };
            wants.push((item, target, have));
        }
        if archer && econ.sells(zone, ARROW) {
            let unit = econ.shop_price(zone, ARROW).unwrap_or(0);
            wants.push((ARROW, arrow_target(self.coins, unit), self.arrows()));
        }
        // Stones only for a skill that uses them, once the scroll is carried.
        let stones = self.count_of(MAGE_STONE);
        if pool.stones
            && stones < STONE_FLOOR
            && self.count_of(MASTER_SCROLL) > 0
            && econ.sells(zone, MAGE_STONE)
        {
            wants.push((MAGE_STONE, STONE_TARGET, stones));
        }
        if super::mages::disguises(pool.level)
            && let Some(unit) = econ.shop_price(zone, DISGUISE)
        {
            let have = self.count_of(DISGUISE);
            let paid = u64::from(self.coins) * DISGUISE_PERCENT / 100 / unit.max(1);
            let paid = u32::try_from(paid).unwrap_or(u32::MAX);
            let target = have.saturating_add(paid).min(DISGUISE_TARGET);
            if target > have {
                wants.push((DISGUISE, target, have));
            }
        }
        wants
    }

    /// The potions and arrows `shop_supplies` would buy now: the items of
    /// `supply_wants` the bot holds fewer of than its target.
    pub(super) fn missing_supplies(
        &self,
        econ: &Economy,
        book: &support::Book,
        pool: &Pool,
        zone: u8,
    ) -> Vec<u32> {
        self.supply_wants(econ, book, pool, zone)
            .into_iter()
            .filter(|&(_, target, have)| have < target)
            .map(|(item, _, _)| item)
            .collect()
    }

    /// What `shop_supplies` would spend of its Noah at the shops of `zone`
    /// (the potions and arrows it lacks, within the supply share).
    pub(super) fn restock_spend(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        book: &support::Book,
        pool: &Pool,
        zone: u8,
    ) -> u64 {
        let lacking: u64 = self
            .supply_wants(econ, book, pool, zone)
            .into_iter()
            .map(|(item, target, have)| {
                econ.quote(catalog, zone, item)
                    .map_or(0, |(unit, _)| unit * u64::from(target.saturating_sub(have)))
            })
            .sum();
        lacking.min(u64::from(self.coins) * SUPPLY_PERCENT / 100)
    }

    /// The first of `towns` (towns with an anvil it may enter) to which a trip
    /// is worth it, none while `backing_off`. The check is the arrival's: what
    /// the town's shops take of its Noah first (the potions and arrows it
    /// lacks), then the cap and the reserve, so a bot cannot travel, restock
    /// and find the upgrade out of reach.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn anvil_trip(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        book: &support::Book,
        pool: &Pool,
        level: u8,
        towns: &[u8],
        backing_off: bool,
    ) -> Option<u8> {
        if backing_off {
            return None;
        }
        towns.iter().copied().find(|&town| {
            let spend = self.restock_spend(econ, catalog, book, pool, town);
            let mut after = self.clone();
            after.coins = after
                .coins
                .saturating_sub(u32::try_from(spend).unwrap_or(u32::MAX));
            let at = Anvil {
                name: "",
                level,
                zone: town,
                reserve: self.upgrade_reserve(econ, catalog, book, pool, town),
                stock: false,
            };
            after.upgrade_wanted(econ, catalog, &at)
        })
    }

    /// Noah an upgrading bot leaves untouched: what a full kit of potions
    /// (and arrows) costs at the shops of `zone`, so that it can restock for
    /// its next hunting session.
    pub(super) fn upgrade_reserve(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        book: &support::Book,
        pool: &Pool,
        zone: u8,
    ) -> u64 {
        let (health, mana) = (book.potions(false), book.potions(true));
        let among = |options: &[(u32, u16)], item| options.iter().any(|&(id, _)| id == item);
        self.supply_wants(econ, book, pool, zone)
            .into_iter()
            .map(|(item, target, _)| {
                // (A large stock is a wish, not a need.)
                let target = if among(&mana, item) {
                    target.min(MP_TARGET)
                } else if among(&health, item) {
                    target.min(HP_TARGET)
                } else if item == ARROW {
                    target.min(ARROW_TARGET)
                } else {
                    target
                };
                econ.quote(catalog, zone, item)
                    .map_or(0, |(unit, _)| unit * u64::from(target))
            })
            .sum()
    }

    /// Buys potions and arrows at the town's shops (`zone`), at the shop
    /// price with the zone tariff, spending at most a share of its Noah.
    pub(super) fn shop_supplies(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        book: &support::Book,
        brain: &Brain,
        long: bool,
    ) {
        let zone = brain.zone;
        let mut budget = u64::from(self.coins) * SUPPLY_PERCENT / 100;
        let mut wants = self.supply_wants(econ, book, &Pool::of(brain), zone);
        if brain.job == 4 {
            // A poor priest's Noah goes to mana first: it heals itself with it.
            let mana = book.potions(true);
            wants.sort_by_key(|&(item, _, _)| !mana.iter().any(|&(id, _)| id == item));
        }
        for (item, target, have) in wants {
            let target = if long && item / 1_000_000 == POTION_FAMILY {
                target.max(LONG_STOCK)
            } else {
                target
            };
            let need = target.saturating_sub(have);
            let Some((unit, tax)) = econ.quote(catalog, zone, item) else {
                continue;
            };
            let affordable = budget / unit.max(1);
            let limit = u64::from(stack_limit(catalog, item));
            let buy = u64::from(need).min(affordable).min(limit);
            if buy == 0 {
                continue;
            }
            let Some((row, Some(ext))) = catalog.item(item) else {
                continue;
            };
            let durability = u16::try_from(integer(row, 19) + integer(ext, 12)).unwrap_or(0);
            let bought = Item {
                id: item,
                durability,
                count: buy as u16,
                flag: 0,
            };
            if self.give(catalog, bought) {
                #[cfg(test)]
                support::log_potion("bought", brain.level, item, buy);
                budget -= unit * buy;
                self.pay(econ, zone, unit * buy, tax * buy);
            }
        }
    }

    /// The pieces the shops of the town sell that the bot would wear (each
    /// with the slot it would take) and can pay for within `limit`.
    fn gear_offers<'a>(
        &self,
        econ: &'a Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        zone: u8,
        limit: u64,
    ) -> Vec<GearOffer<'a>> {
        // A piece is ranked by its score (`GearPref::item_score`) first, then
        // by price.
        econ.gear
            .iter()
            .filter(|o| o.low <= level)
            .filter_map(|offer| {
                let (price, tax) = econ.quote(catalog, zone, offer.id)?;
                if price > limit {
                    return None;
                }
                let slot = self.better_slot(catalog, offer.id, character, level)?;
                let score = if self.gear.job != 0 {
                    self.gear.item_score(catalog, offer.id)
                } else {
                    0
                };
                Some(GearOffer {
                    offer,
                    slot,
                    price,
                    tax,
                    score,
                })
            })
            .collect()
    }

    /// Whether a shop of the town sells a piece the bot would wear and can
    /// pay for (the town trip of a bot with Noah and bare slots).
    pub(super) fn gear_wanted(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        zone: u8,
    ) -> bool {
        let limit = u64::from(self.coins) * GEAR_PERCENT / 100;
        let offers = self.gear_offers(econ, catalog, character, level, zone, limit);
        self.pick_gear(&offers, limit).is_some()
    }

    /// The piece `shop_gear` buys next (and so the proof a trip is worth
    /// it): the best piece of each slot within the slot's share of `left`
    /// (the weapon counts twice), the empty slot (the weapon first) before a
    /// worn one. When no piece fits its share, any piece within `left` is
    /// taken, the dearest of an empty slot first.
    fn pick_gear<'a, 'b>(
        &self,
        offers: &'b [GearOffer<'a>],
        left: u64,
    ) -> Option<&'b GearOffer<'a>> {
        let weight = |slot: usize| if slot == 6 { 2 } else { 1 };
        let mut slots: Vec<usize> = offers.iter().map(|o| o.slot).collect();
        slots.sort_unstable();
        slots.dedup();
        let total: u64 = slots.iter().map(|&s| weight(s)).sum();
        let rank = |o: &GearOffer| {
            (
                self.equip[o.slot].id == 0,
                o.slot == 6,
                std::cmp::Reverse(o.slot),
            )
        };
        slots
            .iter()
            .filter_map(|&slot| {
                let share = left * weight(slot) / total.max(1);
                offers
                    .iter()
                    .filter(|o| o.slot == slot && o.price <= share)
                    .max_by_key(|o| (o.score, o.price))
            })
            .max_by_key(|o| rank(o))
            .or_else(|| {
                offers
                    .iter()
                    .filter(|o| o.price <= left)
                    .max_by_key(|o| (rank(o), o.price))
            })
    }

    /// Buys the wearable upgrades the shops of the town sell for every slot
    /// that has one, and wears them. At most a share of its Noah is spent
    /// (`GEAR_PERCENT`), split between the slots by weight (the weapon counts
    /// twice) so one dear piece does not leave the other slots bare; an empty
    /// slot is filled before a worn piece is replaced, and within a slot the
    /// dearest affordable piece is the best one. Returns whether it bought.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn shop_gear(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        zone: u8,
        archer: bool,
    ) -> bool {
        let mut left = u64::from(self.coins) * GEAR_PERCENT / 100;
        let mut bought = false;
        for _ in 0..16 {
            let offers = self.gear_offers(econ, catalog, character, level, zone, left);
            if offers.is_empty() {
                break;
            }
            let pick = self.pick_gear(&offers, left);
            let Some(pick) = pick else {
                break;
            };
            let (price, tax, id, durability) =
                (pick.price, pick.tax, pick.offer.id, pick.offer.durability);
            let item = Item {
                id,
                durability,
                count: 1,
                flag: 0,
            };
            if !self.give(catalog, item) {
                break;
            }
            self.pay(econ, zone, price, tax);
            left = left.saturating_sub(price);
            bought = true;
            // Worn at once, so the next round sees what is still missing.
            self.equip_better(catalog, character, level, archer);
        }
        bought
    }

    /// The upgrade a bot would try next on the worn item of `slot` at the
    /// anvil of `zone`, with `budget` Noah to spend: the player's recipe of
    /// the item, its scroll one it carries (cost: the anvil's Noah), or else
    /// bought where it is cheaper, a stall of the zone (`stalls`, if it has
    /// room for it) or a shop of the town (the shop price with the tariff).
    /// Policy only: worn items it keeps using, a stronger result, the
    /// likeliest recipe it can pay.
    #[allow(clippy::too_many_arguments)]
    fn next_upgrade(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        at: &Anvil,
        target: Target,
        budget: u64,
        stalls: &[merchant::Offer],
    ) -> Option<Step> {
        let (level, zone) = (at.level, at.zone);
        let item = match target {
            Target::Worn(slot) => self.equip[slot],
            Target::Bag(index) => *self.bag.get(index)?,
            Target::Inn(index) => *self.inn.get(index)?,
        };
        let anvils = econ.anvils.get(&zone)?;
        let plus = upgrading::plus_level(catalog, item.id);
        // A step up to `SAFE_PLUS` of a worn piece that cannot fail.
        let basic = |plan: &upgrading::Plan| {
            matches!(target, Target::Worn(_))
                && matches!(item.id / 100_000_000, 1 | 2)
                && upgrading::success_chance(plan.rate, false) >= 1.0
                && (plus + 1..=SAFE_PLUS).contains(&upgrading::plus_level(catalog, plan.upgraded))
        };
        // A piece it has no use for itself: worked on only to sell it dearer.
        let stock = !matches!(target, Target::Worn(_)) && !self.spares.contains(&item.id);
        if item.id == 0
            || item.sealed()
            || (stock && !at.stock)
            || !(stock || self.keeps_using(catalog, level, &item))
        {
            return None;
        }
        // A spare piece is worth upgrading only into one that beats the
        // weakest worn piece of a slot it fits (an empty slot counts nothing).
        let floor = match target {
            Target::Worn(_) => None,
            Target::Bag(_) | Target::Inn(_) => {
                if item.count != 1 {
                    return None;
                }
                Some(
                    (0..14)
                        .filter(|&s| catalog.equip_slot(item.id, s))
                        .map(|s| match self.held_at(catalog, s) {
                            0 => i32::MIN,
                            id => self.upgrade_score(catalog, id),
                        })
                        .min()?,
                )
            }
        };
        // Once it beats what is worn the spare is the next piece to wear: it is
        // not risked any more (owner rule). An empty slot beside a filled one it
        // fits (the free hand) does not count: what may go there is worn already.
        let prize = floor.is_some()
            && !stock
            && (0..14)
                .filter(|&s| catalog.equip_slot(item.id, s))
                .map(|s| self.held_at(catalog, s))
                .filter(|&id| id != 0)
                .min_by_key(|&id| self.upgrade_score(catalog, id))
                .is_none_or(|worn| self.takes_over(catalog, item.id, worn));
        // The spare it works on goes up step by step, also while it is still weaker
        // than the worn piece (owner: a bot with the Noah upgrades a similar item
        // it holds). Its loss costs no strength, so it may be worth as much of the
        // Noah as a +8 try may risk.
        let climbs = floor.is_some() && !stock && self.works_on(catalog, item.id);
        let stakes = climbs
            && econ.unit_value(catalog, item.id).saturating_mul(100)
                <= u64::from(self.coins) * HIGH_PLUS_PERCENT;
        let options = econ.upgrades.options(catalog, item.id, anvils);
        // The cheap scroll is no substitute for the one it cannot pay yet.
        let poor_odds = |plan: &upgrading::Plan| poor_odds(&options, plan);
        let mut steps: Vec<Step> = options
            .iter()
            .copied()
            .filter(|plan| !stat_bonus_on_weapon(catalog, item.id, plan.upgraded))
            .filter(|plan| {
                econ.upgrades
                    .own_class_scroll(catalog, item.id, plan.scroll)
            })
            .filter_map(|plan| {
                let coins = u64::from(plan.coins);
                let (scroll, tax, source) = if self.owns_scroll(plan.scroll) {
                    (0, 0, Source::Carried)
                } else {
                    let shop = econ.quote(catalog, zone, plan.scroll);
                    let stall = stalls
                        .iter()
                        .filter(|o| o.item.id == plan.scroll && o.count > 0 && !o.item.sealed())
                        .min_by_key(|o| o.price)
                        .filter(|o| {
                            shop.is_none_or(|(price, _)| u64::from(o.price) < price)
                                && self
                                    .room_for(catalog, &Item { count: 1, ..o.item })
                                    .is_some()
                        });
                    match (stall, shop) {
                        (Some(o), _) => (
                            u64::from(o.price),
                            0,
                            Source::Stall(merchant::Offer {
                                seller: o.seller,
                                index: o.index,
                                item: o.item,
                                count: o.count,
                                price: o.price,
                            }),
                        ),
                        // (Bought into the bag first, as a player's: it needs a free slot.)
                        (None, Some((price, tax))) if self.bag.iter().any(|i| i.id == 0) => {
                            (price, tax, Source::Shop)
                        }
                        (None, _) => return None,
                    }
                };
                let cost = scroll + coins;
                let safe = upgrading::success_chance(plan.rate, false) >= 1.0;
                let score = self.upgrade_score(catalog, plan.upgraded);
                // What it wears is risked only when the loss is small next to
                // its Noah, so that it can buy such a piece again (owner rule: no
                // bot may end up with neither gear nor Noah), and never a unique.
                let careful = floor.is_none()
                    && !crate::unique_notice::is_unique(catalog, item.id)
                    && upgrading::success_chance(plan.rate, false) >= WORN_CHANCE
                    && upgrading::plus_level(catalog, plan.upgraded) < upgrading::HIGH_PLUS
                    && econ
                        .high_plus_value(catalog, item.id)
                        .saturating_add(cost)
                        .saturating_mul(100)
                        <= u64::from(self.coins) * WORN_STAKE_PERCENT;
                ((safe || careful || (floor.is_some() && !prize))
                    // (The +1 of a unique is no stronger, but opens the plus levels.)
                    && (score > self.upgrade_score(catalog, item.id)
                        || upgrading::is_unlock(catalog, item.id, &plan))
                    && (floor.is_none_or(|f| !stock && score > f)
                        || climbs
                        || (!stock && self.opens_unique(catalog, item.id, &plan))
                        || pays_to_sell(econ, catalog, item.id, &plan, cost))
                    && cost <= budget
                    && (safe
                        || careful
                        || (stakes
                            && !poor_odds(&plan)
                            && upgrading::plus_level(catalog, plan.upgraded)
                                < upgrading::HIGH_PLUS)
                        || self.worth_the_risk(econ, catalog, item.id, &plan, cost)
                        || (floor.is_some_and(|f| !stock && score > f)
                            && dares(catalog, at.name, item.id, &plan))))
                .then_some(Step {
                    plan,
                    cost,
                    tax,
                    source,
                })
            })
            .collect();
        steps.sort_by_key(|s| {
            std::cmp::Reverse((
                s.plan.rate,
                // The plus levels first, elements and stats afterwards.
                basic(&s.plan),
                self.upgrade_score(catalog, s.plan.upgraded),
                // Its own scroll before one it would have to buy.
                matches!(s.source, Source::Carried),
                std::cmp::Reverse(s.plan.scroll),
            ))
        });
        let road = Road {
            econ,
            catalog,
            zone,
            stock,
            climbs,
        };
        steps.into_iter().find(|s| {
            matches!(target, Target::Worn(_))
                || !takes_plus(catalog, item.id)
                || upgrading::is_unlock(catalog, item.id, &s.plan)
                // (An element on the spare weapon is a gain of its own.)
                || item.id / 100_000_000 == 1
                    && upgrading::plus_level(catalog, s.plan.upgraded) <= plus
                || self.leads_on(&road, s.plan.upgraded, budget - s.cost, &[s.plan.scroll])
        })
    }

    /// Whether an upgrade of a piece it does not wear goes on to one it would wear or to
    /// `ROAD_PLUS`, by steps it would take and pay with `left` Noah if each succeeds (`used`: the scrolls the steps before took).
    fn leads_on(&self, road: &Road, id: u32, left: u64, used: &[u32]) -> bool {
        let Road {
            econ,
            catalog,
            zone,
            stock,
            climbs,
        } = *road;
        let plus = upgrading::plus_level(catalog, id);
        if plus >= ROAD_PLUS
            || !stock
                && (0..14)
                    .filter(|&s| catalog.equip_slot(id, s))
                    .map(|s| self.held_at(catalog, s))
                    .min_by_key(|&worn| match worn {
                        0 => i32::MIN,
                        worn => self.upgrade_score(catalog, worn),
                    })
                    .is_some_and(|worn| worn == 0 || self.takes_over(catalog, id, worn))
        {
            return true;
        }
        let Some(anvils) = econ.anvils.get(&zone) else {
            return false;
        };
        let stakes = climbs
            && econ.unit_value(catalog, id).saturating_mul(100)
                <= u64::from(self.coins) * HIGH_PLUS_PERCENT;
        let options = econ.upgrades.options(catalog, id, anvils);
        options.iter().any(|plan| {
            if upgrading::plus_level(catalog, plan.upgraded) != plus + 1
                || !econ.upgrades.own_class_scroll(catalog, id, plan.scroll)
            {
                return false;
            }
            let scroll = if self.held_units(plan.scroll) as usize
                > used.iter().filter(|&&u| u == plan.scroll).count()
            {
                Some(0)
            } else {
                econ.quote(catalog, zone, plan.scroll).map(|q| q.0)
            };
            let Some(cost) = scroll.map(|s| s + u64::from(plan.coins)) else {
                return false;
            };
            let safe = upgrading::success_chance(plan.rate, false) >= 1.0;
            cost <= left
                && (climbs || pays_to_sell(econ, catalog, id, plan, cost))
                && (safe
                    || stakes && !poor_odds(&options, plan)
                    || self.worth_the_risk(econ, catalog, id, plan, cost))
                && self.leads_on(
                    road,
                    plan.upgraded,
                    left - cost,
                    &[used, &[plan.scroll]].concat(),
                )
        })
    }

    /// The item that fills a worn slot: a two-handed weapon fills both hands.
    fn held_at(&self, catalog: &Catalog, slot: usize) -> u32 {
        let id = self.equip[slot].id;
        let other = match slot {
            6 => self.equip[8].id,
            8 => self.equip[6].id,
            _ => 0,
        };
        if id == 0 && other != 0 && catalog.two_handed(other) {
            other
        } else {
            id
        }
    }

    /// What an upgrade result is worth to the bot: its job's score (attack,
    /// element damage, defence and stat bonuses, so an accessory enchanted with
    /// the job's stat counts and one with another stat does not), or plain
    /// attack plus defence for a build without a job.
    pub(super) fn upgrade_score(&self, catalog: &Catalog, id: u32) -> i32 {
        if self.gear.job == 0 {
            power_of(catalog, id)
        } else {
            self.gear.item_score(catalog, id)
        }
    }

    /// Risk and reward of one attempt, as a player would weigh them: the
    /// chance (`upgrading::success_chance`), the upgraded item's market value
    /// and what is lost on a failure (the item and the cost). An attempt that
    /// cannot fail is always worth its strength; one that can is made when it
    /// pays on average, or when the loss is small next to its Noah
    /// (`UPGRADE_GAMBLE_PERCENT`).
    fn worth_the_risk(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        item: u32,
        plan: &upgrading::Plan,
        cost: u64,
    ) -> bool {
        let chance = upgrading::success_chance(plan.rate, false);
        if chance >= 1.0 {
            return true;
        }
        let now = econ.unit_value(catalog, item);
        // Owner rule: +8, +9 and +10 are tried whenever the item is worth at most
        // `HIGH_PLUS_PERCENT` of its Noah on the market; a dearer one is kept or
        // sold.
        if upgrading::plus_level(catalog, plan.upgraded) >= upgrading::HIGH_PLUS {
            return econ.high_plus_value(catalog, item).saturating_mul(100)
                <= u64::from(self.coins) * HIGH_PLUS_PERCENT;
        }
        let after = econ.unit_value(catalog, plan.upgraded);
        let at_stake = now.saturating_add(cost);
        chance * after as f64 >= at_stake as f64
            || at_stake.saturating_mul(100) <= u64::from(self.coins) * UPGRADE_GAMBLE_PERCENT
    }

    /// The carried scrolls the next anvil visit would use: per worn item the
    /// attempts its share of the budget pays (at most `UPGRADE_CHAIN`), for
    /// the scrolls it already carries.
    pub(super) fn upgrade_scrolls(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        at: &Anvil,
    ) -> HashMap<u32, u32> {
        let mut need: HashMap<u32, u32> = HashMap::new();
        let mut left = self.upgrade_budget(at.reserve);
        for target in self.targets() {
            let Some(step) = self.next_upgrade(econ, catalog, at, target, left, &[]) else {
                continue;
            };
            if !matches!(step.source, Source::Carried) {
                continue;
            }
            let each = u64::from(step.plan.coins).max(1);
            let tries = (left / each).clamp(1, UPGRADE_CHAIN);
            left = left.saturating_sub(tries * each);
            *need.entry(step.plan.scroll).or_default() += u32::try_from(tries).unwrap_or(0);
        }
        need
    }

    /// The scrolls that make a +0 unique +1 for the pieces it wears, and for
    /// spare ones that then beat the weakest piece worn in their slots.
    fn unlock_plans(&self, econ: &Economy, catalog: &Catalog, zone: u8) -> Vec<upgrading::Plan> {
        let Some(anvils) = econ.anvils.get(&zone) else {
            return Vec::new();
        };
        let worn = self
            .equip
            .iter()
            .filter(|i| !i.sealed())
            .map(|i| (i.id, true));
        let spare = self
            .bag
            .iter()
            .chain(self.inn.iter())
            .filter(|i| i.count == 1 && !i.sealed() && self.spares.contains(&i.id))
            .map(|i| (i.id, false));
        worn.chain(spare)
            .flat_map(|(id, worn)| {
                let floor = if worn {
                    None
                } else {
                    (0..14)
                        .filter(|&s| catalog.equip_slot(id, s))
                        .map(|s| match self.held_at(catalog, s) {
                            0 => i32::MIN,
                            held => self.upgrade_score(catalog, held),
                        })
                        .min()
                };
                econ.upgrades
                    .unlocks(catalog, id, anvils)
                    .into_iter()
                    .filter(move |p| {
                        floor.is_none_or(|f| self.upgrade_score(catalog, p.upgraded) > f)
                            || self.opens_unique(catalog, id, p)
                    })
            })
            .collect()
    }

    /// Takes a scroll its unique needs out of the inn when it can pay the anvil.
    fn fetch_unlock_scroll(&mut self, econ: &Economy, catalog: &Catalog, zone: u8, reserve: u64) {
        let budget = self.upgrade_budget(reserve);
        for plan in self.unlock_plans(econ, catalog, zone) {
            if u64::from(plan.coins) > budget {
                continue;
            }
            if self.carries_scroll(plan.scroll) {
                return;
            }
            let at = self
                .inn
                .iter()
                .position(|i| i.id == plan.scroll && i.count > 0 && !i.sealed());
            if at.is_some_and(|slot| self.retrieve(catalog, slot)) {
                return;
            }
        }
    }

    /// Whether it wears a unique that waits for its scroll and can pay the
    /// anvil: worth a look at the stalls, as no shop sells that scroll.
    fn unlock_wanted(&self, econ: &Economy, catalog: &Catalog, zone: u8, reserve: u64) -> bool {
        let budget = self.upgrade_budget(reserve);
        self.unlock_plans(econ, catalog, zone)
            .iter()
            .any(|p| u64::from(p.coins) < budget)
    }

    /// Every place an upgrade may work on: the worn slots (the weapons first),
    /// then the bag.
    fn targets(&self) -> Vec<Target> {
        [6, 8]
            .into_iter()
            .chain((0..14).filter(|s| !matches!(s, 6 | 8)))
            .map(Target::Worn)
            .chain((0..self.bag.len()).map(Target::Bag))
            .chain((0..self.inn.len()).map(Target::Inn))
            .collect()
    }

    /// Whether it has a scroll it may use, in the bag or at the inn (the anvil
    /// town's inn hands it over).
    pub(super) fn owns_scroll(&self, id: u32) -> bool {
        self.carries_scroll(id)
            || self
                .inn
                .iter()
                .any(|i| i.id == id && i.count > 0 && !i.sealed())
    }

    /// Uses up one scroll of its own, one it carries first.
    pub(super) fn use_scroll(&mut self, id: u32) {
        if self.take_where(1, |i| i.id == id && !i.sealed()) {
            return;
        }
        if let Some(item) = self
            .inn
            .iter_mut()
            .find(|i| i.id == id && i.count > 0 && !i.sealed())
        {
            item.count -= 1;
            if item.count == 0 {
                *item = Item::default();
            }
            self.inn_dirty = true;
        }
    }

    /// Whether it carries a scroll it may use (a sealed one is not).
    fn carries_scroll(&self, id: u32) -> bool {
        self.bag
            .iter()
            .any(|i| i.id == id && i.count > 0 && !i.sealed())
    }

    /// Noah one visit may put into upgrades: `UPGRADE_PERCENT` of its Noah,
    /// or what is above the reserve if that is less. The town trip check and
    /// the attempts use this same figure.
    pub(super) fn upgrade_budget(&self, reserve: u64) -> u64 {
        let coins = u64::from(self.coins);
        (coins * UPGRADE_PERCENT / 100).min(coins.saturating_sub(reserve))
    }

    /// Whether a worn item has an upgrade it could pay at the anvil of `zone`
    /// with a carried scroll or the town's shop (the town trip of a bot with
    /// Noah to spend on its gear).
    pub(super) fn upgrade_wanted(&self, econ: &Economy, catalog: &Catalog, at: &Anvil) -> bool {
        let budget = self.upgrade_budget(at.reserve);
        at.zone == 21 && self.compounds(econ, catalog, budget)
            || self.targets().into_iter().any(|target| {
                self.next_upgrade(
                    econ,
                    catalog,
                    at,
                    target,
                    self.upgrade_budget(at.reserve),
                    &[],
                )
                .is_some()
            })
    }

    /// Upgrades the worn items it keeps using at the anvil of `zone`, by the
    /// player's rules: the real recipes, success rolls and Noah costs, the
    /// scroll one it carries, the cheaper of a stall (`market`) and the shop
    /// price, and a failed attempt destroys the item. It keeps going up the
    /// plus levels while it can pay. Each attempt
    /// is logged.
    pub(super) fn upgrade_gear(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        at: &Anvil,
        rng: &mut Rng,
        mut market: Option<&mut StallMarket>,
    ) -> bool {
        let Anvil {
            name,
            zone,
            reserve,
            ..
        } = *at;
        let mut changed = at.zone == 21 && self.compound_copies(econ, catalog, at, rng);
        let cap = self.upgrade_budget(reserve);
        let mut spent = 0u64;
        for target in self.targets() {
            for _ in 0..64 {
                let item = match target {
                    Target::Worn(slot) => self.equip[slot],
                    Target::Bag(index) => self.bag[index],
                    Target::Inn(index) => self.inn[index],
                };
                let offers: &[merchant::Offer] = market.as_ref().map_or(&[], |m| &m.offers);
                let Some(Step {
                    plan,
                    cost,
                    tax,
                    source,
                }) =
                    self.next_upgrade(econ, catalog, at, target, cap.saturating_sub(spent), offers)
                else {
                    break;
                };
                let from = match &source {
                    Source::Carried => {
                        self.use_scroll(plan.scroll);
                        self.pay(econ, zone, cost, 0);
                        "carried".to_string()
                    }
                    Source::Shop => {
                        self.pay(econ, zone, cost, tax);
                        "shop".to_string()
                    }
                    Source::Stall(offer) => {
                        let Some(m) = market.as_deref_mut() else {
                            break;
                        };
                        let bought = (m.buy)(self, offer);
                        // The listing is not asked twice for what it lost.
                        if let Some(at) = m
                            .offers
                            .iter()
                            .position(|o| (o.seller, o.index) == (offer.seller, offer.index))
                        {
                            if bought.is_some() && m.offers[at].count > 1 {
                                // (The listing's own item count follows, as
                                // `bot_buy` matches the listing by it.)
                                m.offers[at].count -= 1;
                                m.offers[at].item.count -= 1;
                            } else {
                                m.offers.remove(at);
                            }
                        }
                        let Some(seller) = bought else {
                            continue;
                        };
                        // Bought and used at once; the anvil's Noah is left.
                        self.take_where(1, |i| i.id == plan.scroll && !i.sealed());
                        self.pay(econ, zone, u64::from(plan.coins), 0);
                        format!("stall:{seller}")
                    }
                };
                changed = true;
                self.items_dirty = true;
                spent += cost;
                let mut seed = rng.next();
                let won = upgrading::succeeds(plan.rate, false, &mut seed);
                let after = won.then(|| catalog.item(plan.upgraded)).flatten();
                let (result, now_item) = match after {
                    Some((row, Some(ext))) => (
                        plan.upgraded.to_string(),
                        // As the player's result: one item, no flag.
                        Item {
                            id: plan.upgraded,
                            durability: upgrading::upgraded_durability(row, ext),
                            count: 1,
                            flag: 0,
                        },
                    ),
                    // The anvil destroys the item.
                    _ => ("burned".to_string(), Item::default()),
                };
                match target {
                    Target::Worn(slot) => self.equip[slot] = now_item,
                    Target::Bag(_) | Target::Inn(_) => {
                        if let Target::Bag(index) = target {
                            self.bag[index] = now_item;
                        } else if let Target::Inn(index) = target {
                            self.inn[index] = now_item;
                            self.inn_dirty = true;
                        }
                        if let Some(at) = self.spares.iter().position(|&s| s == item.id) {
                            if now_item.id == 0 {
                                self.spares.remove(at);
                            } else {
                                self.spares[at] = now_item.id;
                            }
                        }
                    }
                }
                self.anvil_results.push(super::natural::AnvilResult {
                    origin: item.id,
                    target: plan.upgraded,
                    ok: result != "burned",
                    scroll: plan.scroll,
                    cost: u32::try_from(cost).unwrap_or(u32::MAX),
                    source: from.to_string(),
                });
                #[cfg(test)]
                UPGRADE_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::info!(
                    target: "reko_server::hunt_bot",
                    bot = name,
                    before = item.id,
                    after = %result,
                    scroll = plan.scroll,
                    cost,
                    source = %from,
                    zone,
                    "natural bot upgrade attempt"
                );
                if now_item.id == 0 {
                    break;
                }
            }
        }
        self.items_dirty |= changed;
        changed
    }

    /// A worn item it will go on using: not outgrown within five levels.
    fn keeps_using(&self, catalog: &Catalog, level: u8, item: &Item) -> bool {
        catalog
            .level_bound(item.id)
            .is_some_and(|(_, high)| high >= level.saturating_add(5))
            || catalog.level_bound(item.id).is_none()
    }

    /// Whether a bot has run out of potions (or, for an archer, arrows).
    pub(super) fn unsupplied(&self, book: &support::Book, job: u8, archer: bool) -> bool {
        let any = |mp: bool| {
            book.potions(mp)
                .iter()
                .any(|(item, _)| self.count_of(*item) > 0)
        };
        !any(false) || (job != 1 && !any(true)) || (archer && self.arrows() < 20)
    }

    /// Whether a plain piece of armour becomes better than what the bot wears by
    /// an alteration that cannot fail and that `noah` pays the scroll for: then
    /// it is kept (or bought) for the anvil, not sold.
    pub(super) fn better_altered(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
        noah: u64,
    ) -> bool {
        econ.alterations.get(&id).is_some_and(|list| {
            list.iter().any(|&(scroll, result)| {
                (self.carries_scroll(scroll)
                    || econ
                        .quote(catalog, 21, scroll)
                        .is_some_and(|(price, _)| price <= noah))
                    && self
                        .better_slot(catalog, result, character, level)
                        .is_some()
            })
        })
    }

    /// Lists what the bot does not need in a stall: items of the bag it
    /// does not need and that are worth trading, and items out of the inn
    /// (taken into the bag), at most 12, the dearest first, priced by the
    /// merchant bots' rules (never under what an NPC pays).
    pub(super) fn plan_stall(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        now: u64,
        rng: &mut Rng,
    ) -> Option<StallRec> {
        let market = econ.market()?;
        let worth = self.net_worth(Some(econ), catalog);
        // The scroll its own unique waits for is not for sale.
        let own: Vec<u32> = self
            .unlock_plans(econ, catalog, 21)
            .iter()
            .map(|p| p.scroll)
            .collect();
        // One copy of each spare it works on stays.
        let mut spares: HashSet<u32> = HashSet::new();
        let mut inn: Vec<usize> = (0..self.inn.len())
            .filter(|&s| {
                let item = &self.inn[s];
                item.id != 0
                    && item.id != self.compound
                    && !own.contains(&item.id)
                    && (!prizes::is_prize(item.id) || self.sells_prize(item.id))
                    && !self.keeps_backup(econ, catalog, character, level, item)
                    && !(self.keeps_to_raise(econ, catalog, item.id) && spares.insert(item.id))
            })
            .collect();
        // Uniques first, then the dearest.
        inn.sort_by_key(|&s| {
            let item = &self.inn[s];
            std::cmp::Reverse((
                stall_unique(catalog, item.id),
                stack_value(Some(econ), catalog, item),
            ))
        });
        for slot in inn.into_iter().take(12) {
            if !self.retrieve(catalog, slot) {
                break;
            }
        }
        let mut lines: Vec<(u64, usize, u32)> = Vec::new();
        // The first `need` units of each quest item stay off the stall; only
        // copies beyond that may be listed.
        let mut reserved: HashMap<u32, u32> = self.keep.iter().copied().collect();
        for (slot, item) in self.bag.iter().enumerate() {
            if let Some(left) = reserved.get_mut(&item.id).filter(|left| **left > 0) {
                *left = left.saturating_sub(u32::from(item.count));
                continue;
            }
            if item.id == 0
                || item.sealed()
                || own.contains(&item.id)
                || prizes::is_prize(item.id) && !self.sells_prize(item.id)
                || is_supply(item.id) && !prizes::is_fragment(item.id)
                || keeps_disguise(level, item.id)
                || npc_direct(catalog, item.id)
                || econ.npc_gear(catalog, item.id) && !self.sells_cheap(econ, catalog, item)
                || econ.plain_shop_gear(catalog, item.id)
                || crate::trade::tradable(catalog, item.id).is_err()
                || self.needed_soon(catalog, character, level, item)
                || self.keeps_backup(econ, catalog, character, level, item)
                || self.keeps_to_raise(econ, catalog, item.id) && spares.insert(item.id)
                || self
                    .better_slot(catalog, item.id, character, level)
                    .is_some()
                || self.better_altered(
                    econ,
                    catalog,
                    character,
                    level,
                    item.id,
                    u64::from(self.coins) * UPGRADE_PERCENT / 100,
                )
            {
                continue;
            }
            let unique = stall_unique(catalog, item.id);
            let payout = npc_payout(catalog, item);
            let Some(price) = asking_price(market, catalog, item, rng) else {
                continue;
            };
            let total = u64::from(price) * u64::from(item.count);
            if !unique
                && (total <= payout
                    || total < TRADE_MIN_VALUE.min(worth) && !high_plus(catalog, item.id))
            {
                continue;
            }
            lines.push((total, slot, price));
        }
        lines.sort_by_key(|l| std::cmp::Reverse((stall_unique(catalog, self.bag[l.1].id), l.0)));
        lines.truncate(12);
        if lines.is_empty() {
            return None;
        }
        let [lo, hi] = STALL_MINUTES;
        self.items_dirty = true;
        // A bot whose play time is spent stands until its next day starts
        // (plus its login jitter); any other stands the usual while.
        let until = if self.spent(now) {
            self.next_day_start(now)
                + rng.range(0, super::natural::NEXT_DAY_JITTER_MINUTES * 60_000)
        } else {
            now + rng.range(lo, hi) * 60_000
        };
        Some(StallRec {
            until,
            prices: lines
                .into_iter()
                .map(|(_, slot, price)| (slot, self.bag[slot].id, price))
                .collect(),
        })
    }

    /// The stall lines of the bot: (bag slot, item, unit price) of the
    /// listed slots that still hold the item that was priced, the dearest
    /// piece first (owner rule).
    pub(super) fn stall_lines(&self) -> Vec<(usize, Item, u32)> {
        let mut lines: Vec<(usize, Item, u32)> = self
            .stall
            .iter()
            .flat_map(|s| s.prices.iter())
            .filter_map(|&(slot, id, price)| {
                let item = *self.bag.get(slot)?;
                (item.id == id && id != 0).then_some((slot, item, price))
            })
            .collect();
        lines.sort_by_key(|l| std::cmp::Reverse(l.2));
        lines
    }
}

fn power_of(catalog: &Catalog, id: u32) -> i32 {
    catalog.item(id).map_or(0, |(base, ext)| {
        let extra = |c| ext.map_or(0, |row| integer(row, c).max(0));
        integer(base, 15).max(0) + extra(8) + integer(base, 22).max(0) + extra(14)
    })
}

/// A natural bot's town visit: inn, selling, supplies, gear and upgrades,
/// and the choice to stand as a merchant on the way out.
pub(super) fn town_visit(
    config: &Config,
    catalog: &Catalog,
    brain: &mut Brain,
    character: &Character,
    now: u64,
) {
    let Some(mut nat) = brain.nat.take() else {
        return;
    };
    let econ = config.economy();
    if let Some(econ) = econ {
        nat.enchants = econ.enchants();
    }
    brain.clerk_due = brain.zone == brain.nation;
    let level = brain.level;
    let archer = brain.job == 2 && brain.spec == "archer";
    if matches!(brain.zone, 11 | 12) {
        // The entrance of Eslant has a quest NPC and nothing else.
        let xp = quests::visit(config, catalog, brain, &mut nat, character, now);
        nat.equip_better(catalog, character, level, archer);
        // (A quest it could not hand in is tried again later, not at once.)
        if nat.ready_quest(config, brain.job, brain.nation, brain.zone) {
            brain.supply_check = now + RESTOCK_MINUTES * 60_000;
        }
        brain.nat = Some(nat);
        if xp > 0.0 {
            brain.gain(config, xp);
        }
        return;
    }
    nat.equip_better(catalog, character, level, archer);
    nat.retrieve_wearable(catalog, character, level);
    // Quests first: finished ones pay, the items the active ones need are kept.
    let quest_xp = quests::visit(config, catalog, brain, &mut nat, character, now);
    let level = brain.level;
    nat.equip_better(catalog, character, level, archer);
    let scrolls = |nat: &NatData, brain: &Brain| -> HashMap<u32, u32> {
        let Some(econ) = econ.filter(|e| e.anvils.contains_key(&brain.zone)) else {
            return HashMap::new();
        };
        let at = Anvil {
            name: &brain.name,
            level,
            zone: brain.zone,
            reserve: nat.upgrade_reserve(
                econ,
                catalog,
                &config.support,
                &Pool::of(brain),
                brain.zone,
            ),
            stock: true,
        };
        nat.upgrade_scrolls(econ, catalog, &at)
    };
    if let Some(econ) = econ {
        let reserve =
            nat.upgrade_reserve(econ, catalog, &config.support, &Pool::of(brain), brain.zone);
        nat.fetch_unlock_scroll(econ, catalog, brain.zone, reserve);
    }
    if let Some(econ) = econ {
        nat.plan_compound(econ, catalog, character, level);
    }
    let planned = scrolls(&nat, brain);
    nat.dispose_with(econ, catalog, character, level, &planned);
    nat.tidy_supplies(catalog, &config.support);
    if let Some(econ) = econ {
        // Chests and fragments: a bagful at a time, what comes out is worn,
        // kept or sold before the next.
        if brain.zone == prizes::PRIZE_TOWN {
            for _ in 0..PRIZE_ROUNDS {
                if nat.open_prizes(&econ.prizes, catalog, &brain.name, &mut brain.rng) == 0 {
                    break;
                }
                nat.equip_better(catalog, character, level, archer);
                let planned = scrolls(&nat, brain);
                nat.dispose_with(Some(econ), catalog, character, level, &planned);
            }
        }
        nat.shop_supplies(econ, catalog, &config.support, brain, false);
        if nat.shop_gear(econ, catalog, character, level, brain.zone, archer) {
            let planned = scrolls(&nat, brain);
            nat.dispose_with(Some(econ), catalog, character, level, &planned);
        }
        brain.gear_due = None;
        // The anvil is used by the squad's next step (`Squad::upgrade_at_anvils`),
        // which can buy a scroll from a stall; only a town with an anvil a
        // player could use has one (`Economy::anvils`), and only a bot with an
        // upgrade it can pay (the trip check's own test) is marked.
        if econ.anvils.contains_key(&brain.zone) {
            let at = Anvil {
                name: &brain.name,
                level,
                zone: brain.zone,
                reserve: nat.upgrade_reserve(
                    econ,
                    catalog,
                    &config.support,
                    &Pool::of(brain),
                    brain.zone,
                ),
                stock: true,
            };
            brain.anvil_due = nat.upgrade_wanted(econ, catalog, &at)
                || nat.unlock_wanted(econ, catalog, brain.zone, at.reserve);
            if !brain.anvil_due {
                brain.anvil_backoff = ANVIL_BACKOFF_CHECKS;
            }
        }
        // On its way out it may stand as a merchant instead of vanishing. Stalls
        // stand in Moradon only: a bot that wants one outside Moradon travels
        // there first (`Squad::natural_logout`, `stall_trip`), so the stall is
        // planned here, in Moradon, and the others keep their goods.
        if brain.plan == Plan::Logout
            && brain.zone == 21
            && brain.sold_at_exit
            && nat.stall.is_none()
            && (brain.stall_trip || nat.spent(now))
        {
            nat.stall = nat.plan_stall(econ, catalog, character, level, now, &mut brain.rng);
        }
    }
    nat.equip_better(catalog, character, level, archer);
    brain.supply_check = now + RESTOCK_MINUTES * 60_000;
    brain.nat = Some(nat);
    if quest_xp > 0.0 {
        // (With its data back: a natural bot's level cap depends on it.)
        brain.gain(config, quest_xp);
    }
}

/// A natural bot's visit at a shop NPC in the field: potions and arrows only
/// (no selling, gear, quests, inn or anvil: those need the town).
/// `long`: with potions for a stay that has no shop (the temple).
pub(super) fn supply_visit(
    config: &Config,
    catalog: &Catalog,
    brain: &mut Brain,
    long: bool,
    now: u64,
) {
    let Some(mut nat) = brain.nat.take() else {
        return;
    };
    if let Some(econ) = config.economy() {
        nat.shop_supplies(econ, catalog, &config.support, brain, long);
    }
    brain.supply_check = now + RESTOCK_MINUTES * 60_000;
    brain.nat = Some(nat);
}

/// Whether a bought fragment goes onto this stack of the bag.
fn joins(stack: &Item, bought: &Item) -> bool {
    prizes::is_fragment(bought.id)
        && stack.id == bought.id
        && !stack.sealed()
        && stack.count < 9_000
}

/// What a bot browsing stalls wants of a listing: `Some(true)` an upgrade
/// for itself, `Some(false)` an underpriced item to resell.
#[allow(clippy::too_many_arguments)]
fn wants(
    econ: &Economy,
    catalog: &Catalog,
    nat: &NatData,
    character: &Character,
    level: u8,
    offer: &merchant::Offer,
    from_bot: bool,
    worth: u64,
) -> Option<bool> {
    let item = offer.item;
    if !from_bot && nat.buys_chest(&item, offer.price) {
        return Some(false);
    }
    if item.count != 1 || item.sealed() || is_supply(item.id) || offer.count != 1 {
        return None;
    }
    if crate::trade::tradable(catalog, item.id).ok()? {
        return None;
    }
    // (Stackables never reach here, `tradable` is true for them: a stack just
    // dumped to an NPC is never rebought.)
    let price = u64::from(offer.price);
    let coins = u64::from(nat.coins);
    if price <= coins * BUY_UPGRADE_PERCENT / 100
        && (nat
            .better_slot(catalog, item.id, character, level)
            .is_some()
            || nat.better_altered(
                econ,
                catalog,
                character,
                level,
                item.id,
                (coins - price) * UPGRADE_PERCENT / 100,
            ))
    {
        return Some(true);
    }
    if nat.collects(econ, catalog, character, level, item.id, price) {
        return Some(true);
    }
    // Resale only from players and other natural bots: the merchant bots'
    // prices follow the same rules, so nothing there is underpriced.
    let value = econ.unit_value(catalog, item.id);
    (!from_bot
        && price <= coins * BUY_RESALE_PERCENT / 100
        && value.saturating_mul(100) >= price.saturating_mul(RESALE_MARGIN_PERCENT)
        && value >= TRADE_MIN_VALUE
        && nat.worth_trading(Some(econ), catalog, &item, worth.max(coins)))
    .then_some(false)
}

/// One gear check passes: whether it falls in the back-off after an anvil
/// visit that upgraded nothing (the check then looks for no anvil trip).
pub(super) fn take_anvil_backoff(counter: &mut u8) -> bool {
    let backing_off = *counter > 0;
    *counter = counter.saturating_sub(1);
    backing_off
}

#[cfg(test)]
impl Config {
    /// The selling group of the first HP potion the book offers (tests).
    pub(crate) fn potion_group_for_test(&self, catalog: &Catalog) -> Option<u32> {
        let id = self.support.potions(false).first()?.0;
        let (row, _) = catalog.item(id)?;
        Some(u32::try_from(integer(row, 35)).ok()? * 1000 + id % 1000)
    }
}

impl Squad {
    /// Natural bots standing in town look at the stalls of their zone and buy
    /// an upgrade for themselves or an underpriced item (see `wants`). The
    /// choice is made without any lock (from a snapshot of the stalls); only
    /// the purchase takes the database lock and then the hub lock (as the
    /// players' purchases do) and re-checks the listing. Items and Noah of
    /// both sides move in one transaction that also writes the bot's whole
    /// state; the bot's memory follows once it commits.
    pub(super) fn browse_stalls(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let Some(catalog) = lobby.combat.as_ref() else {
            return;
        };
        let Some(econ) = config.economy() else {
            return;
        };
        let shoppers: Vec<usize> = (0..self.brains.len())
            .filter(|&i| {
                let b = &self.brains[i];
                matches!(b.plan, Plan::Visit(Some(_)))
                    && !matches!(b.state, State::Away)
                    && b.hp > 0
                    && matches!(b.zone, 1 | 2 | 21)
                    && !b.field_visit
                    && now >= b.trade_at
                    && b.nat.as_ref().is_some_and(|n| n.stall.is_none())
            })
            .collect();
        if shoppers.is_empty() {
            return;
        }
        // A snapshot under the hub lock alone.
        let (offers, seeded, looks) = {
            let hub = lobby.social.lock().unwrap();
            let offers: HashMap<u8, Vec<merchant::Offer>> = [1u8, 2, 21]
                .into_iter()
                .map(|zone| (zone, merchant::offers(&hub, zone)))
                .collect();
            let seeded: HashSet<u16> = hub.bots.keys().copied().collect();
            let looks: HashMap<u16, Character> = shoppers
                .iter()
                .filter_map(|&i| {
                    let id = self.brains[i].id;
                    hub.hunters
                        .get(&id)
                        .map(|h| (id, h.session.character.clone()))
                })
                .collect();
            (offers, seeded, looks)
        };
        // The choices, with no lock held.
        let mut buys: Vec<(usize, usize, merchant::Offer)> = Vec::new();
        for slot in shoppers {
            let b = &mut self.brains[slot];
            let [lo, hi] = BROWSE_SECONDS;
            b.trade_at = now + b.rng.range(lo, hi) * 1000;
            let (Some(character), Some(nat)) = (looks.get(&b.id), b.nat.as_ref()) else {
                continue;
            };
            let Some(free) = nat.bag.iter().position(|i| i.id == 0) else {
                continue;
            };
            let worth = nat.net_worth(Some(econ), catalog);
            let mut pick: Option<(bool, u32, &merchant::Offer)> = None;
            for offer in offers.get(&b.zone).into_iter().flatten() {
                let from_bot = seeded.contains(&offer.seller);
                let Some(upgrade) = wants(
                    econ, catalog, nat, character, b.level, offer, from_bot, worth,
                ) else {
                    continue;
                };
                // Upgrades first, then the cheapest.
                if pick.is_none_or(|(u, p, _)| {
                    (upgrade, std::cmp::Reverse(offer.price)) > (u, std::cmp::Reverse(p))
                }) {
                    pick = Some((upgrade, offer.price, offer));
                }
            }
            if let Some((_, _, offer)) = pick {
                // (A fragment joins those it has.)
                let dest = nat
                    .bag
                    .iter()
                    .position(|i| joins(i, &offer.item))
                    .unwrap_or(free);
                buys.push((
                    slot,
                    dest,
                    merchant::Offer {
                        seller: offer.seller,
                        index: offer.index,
                        item: offer.item,
                        count: offer.count,
                        price: offer.price,
                    },
                ));
            }
        }
        if buys.is_empty() {
            return;
        }
        let mut db = lobby.db.lock().unwrap();
        let mut hub = lobby.social.lock().unwrap();
        let stamp = i64::try_from(skills::now_ms() / 1000).unwrap_or(0);
        for (slot, dest, offer) in buys {
            let b = &mut self.brains[slot];
            // The whole state of the bot with the purchase, written by the
            // purchase's own transaction.
            let mut ident = b.identity(config);
            let Some(nat) = ident.nat.as_mut() else {
                continue;
            };
            let held = nat.bag[dest];
            if held.id != 0 && !joins(&held, &offer.item) || nat.coins < offer.price {
                continue;
            }
            let bought = Item {
                count: held.count + 1,
                ..offer.item
            };
            nat.bag[dest] = bought;
            nat.coins -= offer.price;
            nat.items_dirty = true;
            let (id, name, coins) = (b.id, b.name.clone(), b.nat.as_ref().map_or(0, |n| n.coins));
            let write = |tx: &rusqlite::Connection| -> anyhow::Result<()> {
                Ok(super::natural::save(tx, &[(&ident, true)], stamp)?)
            };
            match merchant::bot_buy(
                &mut hub,
                &mut db,
                catalog,
                (id, &name, coins),
                &write,
                &offer,
                1,
            ) {
                Ok(cost) => {
                    let nat = b.nat.as_mut().unwrap();
                    nat.bag[dest] = bought;
                    nat.coins -= cost;
                    nat.items_dirty = true;
                    b.refit = true;
                    b.row_dirty = true;
                    if prizes::is_traded(bought.id) {
                        // Opened at once, and it looks for another.
                        b.sell_requested = true;
                        b.trade_at = now + 5_000;
                    }
                }
                Err(error) => {
                    tracing::debug!(%error, name, "natural bot purchase refused");
                }
            }
        }
    }

    /// Natural bots that visited a town with an anvil use it: their worn gear
    /// is upgraded by `NatData::upgrade_gear`, a scroll bought from a stall
    /// of the zone when one sells it cheaper than the shop (the stall
    /// purchase of `browse_stalls`: the bot's whole state and both sides'
    /// Noah and items in one transaction, memory after the commit). Takes the
    /// database lock and then the hub lock, so only when a bot is due.
    pub(super) fn upgrade_at_anvils(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        if let Some(catalog) = lobby.combat.as_ref() {
            self.announce_prizes(catalog);
        }
        let (Some(catalog), Some(econ)) = (lobby.combat.as_ref(), config.economy()) else {
            return;
        };
        // Due: a bot standing on a town visit (or on its way out, or in town
        // between hunts: the in-place shopping case of the gear trip) at a
        // town with an anvil, with nothing in a stall. Any other flag is
        // dropped, and the bot backs off anvil trips for a while.
        let mut due = Vec::new();
        for (i, b) in self.brains.iter_mut().enumerate() {
            if b.anvil_walk && !matches!(b.state, State::Walk) {
                // The walk was cut short (a fight, a new plan).
                b.anvil_walk = false;
                b.anvil_backoff = ANVIL_BACKOFF_CHECKS;
            }
            if !b.anvil_due {
                continue;
            }
            b.anvil_due = false;
            let in_town = config.route(b.zone, b.nation).is_none_or(|route| {
                let (sx, sz) = config.start_of(route);
                let (x, z) = b.at();
                (x - sx).hypot(z - sz) <= super::natural::TOWN_SHOP_RADIUS_M
            });
            if b.nat.as_ref().is_some_and(|n| n.stall.is_none())
                && !matches!(b.state, State::Away)
                && b.hp > 0
                && (matches!(b.plan, Plan::Visit(_) | Plan::Logout)
                    || (matches!(b.plan, Plan::Hunt) && in_town))
                && !b.field_visit
                && econ.anvils.contains_key(&b.zone)
            {
                due.push(i);
            } else {
                b.anvil_backoff = ANVIL_BACKOFF_CHECKS;
            }
        }
        for slot in due {
            // The bot goes to the anvil first: as a player must be within
            // range of the object, it walks there (shops and stalls are not
            // distance-checked, the anvil is) and the upgrade follows on
            // arrival.
            if !self.reach_anvil(config, econ, slot, now) {
                continue;
            }
            let b = &mut self.brains[slot];
            // The bot's state without its Noah and bag (they are the live
            // `nat` below), for the purchase's transaction.
            let base = b.identity(config);
            let Some(mut nat) = b.nat.take() else {
                continue;
            };
            let (id, name, zone, level) = (b.id, b.name.clone(), b.zone, b.level);
            let reserve = nat.upgrade_reserve(econ, catalog, &config.support, &Pool::of(b), zone);
            // The stalls of the zone, looked at once under the hub lock alone;
            // the choices then run with no lock held, and only a purchase
            // takes the database lock and then the hub lock.
            let offers = merchant::offers(&lobby.social.lock().unwrap(), zone);
            let stamp = i64::try_from(skills::now_ms() / 1000).unwrap_or(0);
            let mut buy = |nat: &mut NatData, offer: &merchant::Offer| -> Option<String> {
                let mut after = nat.clone();
                if !after.give(
                    catalog,
                    Item {
                        count: 1,
                        ..offer.item
                    },
                ) || after.coins < offer.price
                {
                    return None;
                }
                after.coins -= offer.price;
                let mut ident = base.clone();
                ident.nat = Some(Box::new(after.clone()));
                let write = |tx: &rusqlite::Connection| -> anyhow::Result<()> {
                    Ok(super::natural::save(tx, &[(&ident, true)], stamp)?)
                };
                let mut db = lobby.db.lock().unwrap();
                let mut hub = lobby.social.lock().unwrap();
                let seller = hub
                    .players
                    .get(&offer.seller)
                    .map(|p| p.s.character.name.clone())
                    .or_else(|| {
                        hub.hunters
                            .get(&offer.seller)
                            .map(|h| h.session.character.name.clone())
                    })
                    .or_else(|| {
                        hub.bots
                            .get(&offer.seller)
                            .map(|m| m.session.character.name.clone())
                    })
                    .unwrap_or_else(|| offer.seller.to_string());
                match merchant::bot_buy(
                    &mut hub,
                    &mut db,
                    catalog,
                    (id, &name, nat.coins),
                    &write,
                    offer,
                    1,
                ) {
                    Ok(_) => {
                        *nat = after;
                        Some(seller)
                    }
                    Err(error) => {
                        tracing::debug!(%error, name, "natural bot scroll purchase refused");
                        None
                    }
                }
            };
            let mut market = StallMarket {
                offers,
                buy: &mut buy,
            };
            let mut rng = Rng::new(self.brains[slot].rng.next());
            let changed = nat.upgrade_gear(
                econ,
                catalog,
                &Anvil {
                    name: &name,
                    level,
                    zone,
                    reserve,
                    stock: true,
                },
                &mut rng,
                Some(&mut market),
            );
            // The anvil's burned/upgraded effect for the players nearby, as a
            // player's upgrade shows it (`WIZ_OBJECT_EVENT`, sent to the region).
            let results = std::mem::take(&mut nat.anvil_results);
            if let Some(&npc) = econ.anvil_npcs.get(&zone)
                && !results.is_empty()
            {
                let mut hub = lobby.social.lock().unwrap();
                for r in &results {
                    hub.broadcast_anvil_effect(self.brains[slot].pos(), npc, u8::from(r.ok), None);
                }
            }
            for r in results {
                let notice = upgrading::upgrade_notice(catalog, &name, r.origin, r.target, r.ok);
                self.tell_upgrade(id, upgrading::plus_level(catalog, r.target), r.ok, now);
                self.item_log.push(crate::item_log::Entry {
                    bot: true,
                    zone,
                    scroll: r.scroll,
                    cost: r.cost,
                    source: r.source,
                    ..crate::item_log::Entry::upgrade(&name, r.origin, r.ok.then_some(r.target))
                });
                if let Some(message) = notice {
                    self.upgrade_notices.push((
                        name.clone(),
                        upgrading::upgrade_notice_packet(&message, r.ok),
                    ));
                    self.urgent = true;
                }
            }
            let b = &mut self.brains[slot];
            b.nat = Some(nat);
            if changed {
                b.refit = true;
                b.row_dirty = true;
            } else {
                // A trip that attempted nothing: no anvil trips for a while.
                b.anvil_backoff = ANVIL_BACKOFF_CHECKS;
            }
        }
    }

    /// Whether the bot is within the player's range of an anvil of its town
    /// (`upgrading::anvil_in_range`); when it is not, it sets off along its
    /// normal pathing to a walkable, reachable point beside the anvil and
    /// the upgrade follows on arrival (`Brain::arrive`). Never a jump. With no
    /// such path it upgrades only if already in range; a bot on its way out
    /// does not detour. Returns true when it may upgrade now.
    fn reach_anvil(&mut self, config: &Config, econ: &Economy, slot: usize, now: u64) -> bool {
        let b = &mut self.brains[slot];
        let Some(spots) = econ.anvil_spots.get(&b.zone) else {
            // (No object table, as in tests: the bot is at the anvil.)
            return true;
        };
        let zone = b.zone;
        if econ.at_anvil(b.pos()) == Some(true) {
            return true;
        }
        if b.plan == Plan::Logout || b.nat.as_ref().is_none() {
            b.anvil_backoff = ANVIL_BACKOFF_CHECKS;
            return false;
        }
        let from = b.at();
        let near = |x: f32, z: f32| (x - from.0).hypot(z - from.1);
        // Points three metres from an anvil, the nearest first, that are
        // walkable and connected to where the bot stands.
        let mut goals: Vec<(f32, f32)> = spots
            .iter()
            .flat_map(|&(x, z)| {
                let (x, z) = (f32::from(x) / 10.0, f32::from(z) / 10.0);
                [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)].map(|(dx, dz)| (x + dx, z + dz))
            })
            .filter(|&(x, z)| config.terrain.walkable(zone, x, z))
            .collect();
        goals.sort_by(|a, c| near(a.0, a.1).total_cmp(&near(c.0, c.1)));
        for goal in goals {
            match config.town_legs(zone, from, goal, 12_000) {
                life::Back::Legs(legs) => {
                    b.set_legs(&legs);
                    b.state = State::Walk;
                    b.packet_due = true;
                    b.anvil_walk = true;
                    return false;
                }
                life::Back::Later => {
                    // Give the next tick a chance to plan the same trip
                    // before the hunting or town plan starts another walk.
                    b.anvil_due = true;
                    b.pause_for(now, config.settings.tick_ms * 2);
                    return false;
                }
                life::Back::No => {}
            }
        }
        b.anvil_backoff = ANVIL_BACKOFF_CHECKS;
        false
    }

    /// Applies what stalls sold since the last look to the bots' memory, by the
    /// seller's name: to the bot standing now, else to its bench entry (it
    /// logged out meanwhile), never to another bot that took its slot. The
    /// rows already hold the sale (written as deltas by the purchase).
    pub(super) fn apply_sales(&mut self, hub: &mut Hub) {
        for (name, coins) in std::mem::take(&mut hub.nat_coins) {
            let online = self.brains.iter_mut().find(|b| {
                !matches!(b.state, State::Away)
                    && b.nat.is_some()
                    && b.name.eq_ignore_ascii_case(&name)
            });
            let slot = match online {
                Some(b) => {
                    b.row_dirty = true;
                    b.nat.as_mut()
                }
                None => self
                    .nat_bench
                    .iter_mut()
                    .find(|i| i.name.eq_ignore_ascii_case(&name))
                    .and_then(|i| i.nat.as_mut()),
            };
            if let Some(nat) = slot {
                nat.coins = u32::try_from(u64::from(nat.coins) + u64::from(coins))
                    .unwrap_or(MAX_COINS)
                    .min(MAX_COINS);
            }
        }
        for sale in std::mem::take(&mut hub.nat_sales) {
            let online = self.brains.iter_mut().find(|b| {
                !matches!(b.state, State::Away)
                    && b.nat.is_some()
                    && b.name.eq_ignore_ascii_case(&sale.name)
            });
            let nat = match online {
                Some(b) => b.nat.as_mut(),
                None => self
                    .nat_bench
                    .iter_mut()
                    .find(|i| i.name.eq_ignore_ascii_case(&sale.name))
                    .and_then(|i| i.nat.as_mut()),
            };
            let Some(nat) = nat else {
                tracing::warn!(
                    name = sale.name,
                    "a sale of a natural bot found no character"
                );
                continue;
            };
            if let Some(item) = nat.bag.get_mut(sale.slot)
                && item.id == sale.item
                && item.count >= sale.count
            {
                item.count -= sale.count;
                if item.count == 0 {
                    *item = Item::default();
                }
            }
            nat.coins = u32::try_from(u64::from(nat.coins) + u64::from(sale.cost))
                .unwrap_or(MAX_COINS)
                .min(MAX_COINS);
        }
    }

    /// Moves a natural bot that begins to stand at a stall to a random point
    /// around the plaza of the Moradon market (walkable, three metres from
    /// any wall, three metres from other stalls), and shows it there. When
    /// no such point is found, the old rule applies: a free merchant spot,
    /// else a point of the spots' bounding box. Seeded merchants and other
    /// stalls keep their places.
    fn place_stall(&mut self, config: &Config, hub: &mut Hub, slot: usize) {
        const SPACING_DM: f32 = 30.0;
        let b = &self.brains[slot];
        let id = b.id;
        let zone = b.zone;
        if zone != 21 {
            // Natural stalls stand in Moradon only.
            self.brains[slot].stall_pick = false;
            return;
        }
        let spots = &config.stall_spots;
        if spots.is_empty() {
            // No market data (no merchant rows): it stands where it is.
            self.brains[slot].stall_pick = false;
            return;
        }
        if let Some((x, z)) = self.brains[slot].stall_goal.take() {
            // The search for its place goes on (it spans ticks).
            self.brains[slot].stall_pick = false;
            self.go_to_stall(config, hub, slot, (x, z));
            return;
        }
        let mut taken: Vec<(f32, f32)> = hub
            .bots
            .values()
            .filter(|m| m.session.position.zone == zone)
            .map(|m| {
                (
                    f32::from(m.session.position.x),
                    f32::from(m.session.position.z),
                )
            })
            .collect();
        // Player stalls too (any open stall of the zone but its own).
        taken.extend(
            hub.stalls
                .iter()
                .filter(|&(&owner, st)| owner != id && st.position().zone == zone)
                .map(|(_, st)| (f32::from(st.position().x), f32::from(st.position().z))),
        );
        taken.extend(
            self.brains
                .iter()
                .enumerate()
                .filter(|&(i, o)| i != slot && o.zone == zone && matches!(o.plan, Plan::Stall(_)))
                // A bot still walking to its stall holds the place it walks to.
                .map(|(_, o)| {
                    o.stall_goal.unwrap_or_else(|| match o.path.first() {
                        Some(&(x, z, _)) if o.stall_walk => (x, z),
                        _ => (o.x, o.z),
                    })
                }),
        );
        let near = |taken: &[(f32, f32)], p: (f32, f32), gap: f32| {
            taken.iter().any(|t| (t.0 - p.0).hypot(t.1 - p.1) < gap)
        };
        let walkable = |p: (f32, f32)| config.terrain.walkable(zone, p.0 / 10.0, p.1 / 10.0);
        // Reachable on foot from the spot it is near (no enclosed pocket).
        let reachable = |from: (f32, f32), p: (f32, f32)| {
            config.terrain.connected(
                zone,
                (from.0 / 10.0, from.1 / 10.0),
                (p.0 / 10.0, p.1 / 10.0),
            )
        };
        // A stall restored at login stays where it was saved when that place
        // complies and is three metres from every other stand.
        let restored = std::mem::take(&mut self.brains[slot].stall_restore);
        let here = (self.brains[slot].x, self.brains[slot].z);
        if restored && stall_site_ok(config, zone, here) && !near(&taken, here, STALL_GAP_DM) {
            self.brains[slot].stall_pick = false;
            return;
        }
        let mut rng = Rng::new(self.rng.next());
        let mut pick = pick_plaza_stall(config, zone, &taken, &mut rng);
        let mut free: Vec<(f32, f32)> = if pick.is_some() {
            Vec::new()
        } else {
            spots
                .iter()
                .map(|&(x, z, _)| (x, z))
                .filter(|&p| !near(&taken, p, SPACING_DM))
                .collect()
        };
        while !free.is_empty() && pick.is_none() {
            let (x, z) = free.swap_remove(rng.range(0, free.len() as u64 - 1) as usize);
            // Up to 1.5 m either way so that a spot reused later does not stack.
            for _ in 0..8 {
                let jitter = |rng: &mut Rng| rng.range(0, 300) as f32 / 10.0 - 15.0;
                let p = (x + jitter(&mut rng), z + jitter(&mut rng));
                if walkable(p) && reachable((x, z), p) && !near(&taken, p, 10.0) {
                    pick = Some(p);
                    break;
                }
            }
            if pick.is_none() && walkable((x, z)) {
                pick = Some((x, z));
            }
        }
        if pick.is_none() {
            // Every spot is taken: anywhere in their box, two metres from the others.
            let (mut lo, mut hi) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
            for &(x, z, _) in spots {
                lo = (lo.0.min(x), lo.1.min(z));
                hi = (hi.0.max(x), hi.1.max(z));
            }
            // Clear of walls first; only when nothing is, any reachable point.
            let clear = |p: (f32, f32)| {
                config
                    .terrain
                    .open_around(zone, p.0 / 10.0, p.1 / 10.0, STALL_WALL_CLEARANCE_M)
            };
            for attempt in 0..160 {
                let at = |rng: &mut Rng, lo: f32, hi: f32| {
                    lo + rng.range(0, 10_000) as f32 / 10_000.0 * (hi - lo)
                };
                let p = (at(&mut rng, lo.0, hi.0), at(&mut rng, lo.1, hi.1));
                let gap_ok = attempt % 80 >= 60 || !near(&taken, p, 20.0);
                if walkable(p)
                    && reachable((spots[0].0, spots[0].1), p)
                    && gap_ok
                    && (attempt >= 80 || clear(p))
                {
                    pick = Some(p);
                    break;
                }
            }
        }
        let b = &mut self.brains[slot];
        b.stall_pick = false;
        let Some((x, z)) = pick else {
            // No spot list (or nothing walkable): it stands where it is.
            return;
        };
        self.go_to_stall(config, hub, slot, (x, z));
    }

    /// Sends a bot that begins to stand to its stall place: it walks there
    /// and the stall opens on arrival (`run_stalls`). The clients ignore a
    /// jump of a character they already show, so a bot moved at once was
    /// still seen where it was, apart from its stall.
    fn go_to_stall(&mut self, config: &Config, hub: &mut Hub, slot: usize, (x, z): (f32, f32)) {
        let b = &mut self.brains[slot];
        let (id, zone) = (b.id, b.zone);
        match config.town_legs(zone, b.at(), (x / 10.0, z / 10.0), 80_000) {
            life::Back::Legs(legs) => {
                b.set_legs(&legs);
                b.state = State::Walk;
                b.packet_due = true;
                b.stall_walk = true;
                return;
            }
            life::Back::Later => {
                // The search budget of this tick is spent: the same place
                // again next tick.
                b.stall_goal = Some((x, z));
                b.stall_pick = true;
                return;
            }
            life::Back::No => {}
        }
        // No path: moved at once, as before (a restored stall not shown yet
        // is seen there).
        b.x = x;
        b.z = z;
        b.y = config.height_dm(zone, x, z);
        b.path.clear();
        b.moving = false;
        b.row_dirty = true;
        let position = b.pos();
        // `announce`: viewers that already see it get the record again at the new place.
        hub.place_hunter(id, position, true);
        let stop = super::move_packet(id, b.x, b.z, b.y, 0, 0);
        hub.broadcast_visual(id, None, None, &stop);
        b.next_move_packet = 0;
    }

    /// Opens the stalls of bots that just began standing (the tick after
    /// their rows were written, so the rows always hold what is listed), and
    /// ends the stall of a bot whose stall is gone (sold out) or empty.
    pub(super) fn run_stalls(&mut self, config: &Config, hub: &mut Hub, now: u64) {
        // Bots resting without a grinder's place beyond the cap (the ids the
        // grinders leave free) close their stall and log out: resting bots
        // never keep grinders from logging in (e.g. after a higher count).
        // With no natural bots wanted (`op bots natural 0`) their stalls close.
        let cap = if config.natural_wanted() == 0 {
            0
        } else {
            Self::natural_rest_cap(config)
        };
        let mut resting = self
            .brains
            .iter()
            .skip(HUNTER_MAX)
            .filter(|b| Self::natural_resting(b))
            .count();
        for slot in 0..self.brains.len() {
            if self.brains[slot].stall_pick && self.brains[slot].stall_open {
                self.place_stall(config, hub, slot);
            }
            let b = &mut self.brains[slot];
            let Plan::Stall(until) = b.plan else {
                continue;
            };
            if matches!(b.state, State::Away) || b.stall_pick {
                continue;
            }
            if b.stall_walk {
                if matches!(b.state, State::Walk) {
                    continue;
                }
                // Arrived (or stopped on the way): the stall opens where it stands.
                b.stall_walk = false;
                b.row_dirty = true;
            }
            if b.stall_open {
                if !b.stall_flushed {
                    // First write its whole state; the stall opens next tick.
                    b.stall_flushed = true;
                    b.row_dirty = true;
                    if let Some(nat) = b.nat.as_mut() {
                        nat.items_dirty = true;
                    }
                    self.urgent = true;
                    continue;
                }
                b.stall_open = false;
                b.stall_flushed = false;
                let Some(nat) = b.nat.as_ref() else {
                    continue;
                };
                let lines = nat.stall_lines();
                if lines.is_empty() || (resting > cap && (cap > 0 || slot >= HUNTER_MAX)) {
                    resting -= 1;
                    b.done = Some(Done::Logout);
                    continue;
                }
                let mut rng = Rng::new(self.rng.next());
                let advert = config
                    .economy()
                    .and_then(|e| e.market())
                    .map(|m| m.advert_line(&mut rng))
                    .unwrap_or_default();
                merchant::open_natural(hub, b.id, &lines, advert.as_bytes());
                continue;
            }
            let over = resting > cap && (cap > 0 || slot >= HUNTER_MAX);
            if now >= until || !hub.stalls.contains_key(&b.id) || over {
                if b.done.is_none() {
                    resting = resting.saturating_sub(1);
                }
                b.done = Some(Done::Logout);
            }
        }
    }
}

/// A random point around the plaza: uniform angle, distance from a
/// triangular law (dense at the mode, thin toward the outer market).
fn plaza_point(rng: &mut Rng) -> (f32, f32) {
    let (lo, mode, hi) = STALL_RING_M;
    let u = rng.range(0, 10_000) as f32 / 10_000.0;
    let split = (mode - lo) / (hi - lo);
    let r = if u < split {
        lo + (u * (hi - lo) * (mode - lo)).sqrt()
    } else {
        hi - ((1.0 - u) * (hi - lo) * (hi - mode)).sqrt()
    };
    let a = rng.range(0, 10_000) as f32 / 10_000.0 * std::f32::consts::TAU;
    (PLAZA.0 + r * 10.0 * a.cos(), PLAZA.1 + r * 10.0 * a.sin())
}

/// A uniformly random point of the disc around the plaza.
fn disc_point(rng: &mut Rng) -> (f32, f32) {
    let r = STALL_RING_M.2 * (rng.range(0, 10_000) as f32 / 10_000.0).sqrt();
    let a = rng.range(0, 10_000) as f32 / 10_000.0 * std::f32::consts::TAU;
    (PLAZA.0 + r * 10.0 * a.cos(), PLAZA.1 + r * 10.0 * a.sin())
}

/// A free place around the plaza for a natural stall, `None` when the tries
/// at every gap fail. The gap to the `taken` places relaxes from three metres
/// to two and one; the wall clearance never does.
pub(super) fn pick_plaza_stall(
    config: &Config,
    zone: u8,
    taken: &[(f32, f32)],
    rng: &mut Rng,
) -> Option<(f32, f32)> {
    let near = |p: (f32, f32), gap: f32| taken.iter().any(|t| (t.0 - p.0).hypot(t.1 - p.1) < gap);
    // The ring law first; when the dense part is full, anywhere in the disc
    // at the full gap before the gap relaxes.
    for (gap, anywhere) in [
        (STALL_GAP_DM, false),
        (STALL_GAP_DM, true),
        (20.0, true),
        (10.0, true),
    ] {
        for _ in 0..STALL_TRIES {
            let p = if anywhere {
                disc_point(rng)
            } else {
                plaza_point(rng)
            };
            if stall_site_ok(config, zone, p) && !near(p, gap) {
                return Some(p);
            }
        }
    }
    None
}

/// Whether a natural stall may stand at `p` (decimetres): inside the market
/// ring around the plaza, clear of walls and reachable on foot.
pub(super) fn stall_site_ok(config: &Config, zone: u8, p: (f32, f32)) -> bool {
    let (dx, dz) = (p.0 - PLAZA.0, p.1 - PLAZA.1);
    dx.hypot(dz) <= STALL_RING_M.2 * 10.0
        && config
            .terrain
            .open_around(zone, p.0 / 10.0, p.1 / 10.0, STALL_WALL_CLEARANCE_M)
        && config.terrain.connected(
            zone,
            (MARKET_ANCHOR.0 / 10.0, MARKET_ANCHOR.1 / 10.0),
            (p.0 / 10.0, p.1 / 10.0),
        )
}

#[cfg(test)]
impl NatData {
    /// Whether the character would wear the item (it beats what it wears).
    pub(crate) fn would_wear(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        self.better_slot(catalog, id, character, level).is_some()
    }

    /// `is_litter` with the configured economy (tests).
    pub(crate) fn litter_for_test(
        &self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        self.is_litter(config.economy(), catalog, character, level, id)
    }

    /// Whether an item cannot stack (tests).
    pub(crate) fn unstackable_for_test(catalog: &Catalog, id: u32) -> bool {
        stack_limit(catalog, id) <= 1
    }

    pub(crate) fn held_for_test(&self, id: u32) -> u32 {
        self.held_units(id)
    }

    /// A town visit's selling pass with the configured economy (tests).
    pub(crate) fn dispose_in_economy_for_test(
        &mut self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) -> bool {
        self.dispose_with(config.economy(), catalog, character, level, &HashMap::new())
    }

    /// Whether a stall pays more than an NPC for the item (tests).
    pub(crate) fn stall_worthy_for_test(config: &Config, catalog: &Catalog, id: u32) -> bool {
        stall_worthy(config.economy(), catalog, id)
    }

    /// What an NPC pays for `count` units of an item.
    pub(crate) fn payout_for_test(catalog: &Catalog, id: u32, count: u16) -> u64 {
        npc_payout(
            catalog,
            &Item {
                id,
                durability: 0,
                count,
                flag: 0,
            },
        )
    }

    pub(crate) fn retrieve_for_test(&mut self, catalog: &Catalog, slot: usize) -> bool {
        self.retrieve(catalog, slot)
    }
}

/// Test access to the economy (see `hunt_bot_tests`).
#[cfg(test)]
impl Config {
    /// The plaza centre (decimetres) and the outer radius (metres) of the
    /// natural stall ring (tests).
    pub(crate) fn plaza_for_test() -> ((f32, f32), f32) {
        (PLAZA, STALL_RING_M.2)
    }

    /// Whether a natural stall may stand at the point, decimetres (tests).
    pub(crate) fn stall_site_ok_for_test(&self, p: (f32, f32)) -> bool {
        stall_site_ok(self, 21, p)
    }

    /// `count` natural stalls placed one after the other beside `taken`
    /// places, as the squad does (tests).
    pub(crate) fn plaza_stalls_for_test(
        &self,
        taken: &[(f32, f32)],
        count: usize,
        seed: u64,
    ) -> Vec<(f32, f32)> {
        let mut rng = Rng::new(seed);
        let mut all = taken.to_vec();
        let mut placed = Vec::new();
        for _ in 0..count {
            let Some(p) = pick_plaza_stall(self, 21, &all, &mut rng) else {
                break;
            };
            all.push(p);
            placed.push(p);
        }
        placed
    }

    /// Whether a gear trip looks worth it for the bot, and whether buying
    /// there really buys something (tests: the two must agree).
    pub(crate) fn gear_trip_and_purchase_for_test(
        &self,
        catalog: &Catalog,
        nat: &NatData,
        character: &Character,
        level: u8,
        zone: u8,
    ) -> Option<(bool, bool)> {
        let econ = self.economy()?;
        let wanted = nat.gear_wanted(econ, catalog, character, level, zone);
        let mut copy = nat.clone();
        let bought = copy.shop_gear(econ, catalog, character, level, zone, false);
        Some((wanted, bought))
    }

    /// The slots the shops of a town have a piece for at a level (tests).
    pub(crate) fn shop_slots_for_test(&self, catalog: &Catalog, zone: u8, level: u8) -> [bool; 14] {
        let mut slots = [false; 14];
        if let Some(econ) = self.economy() {
            for offer in econ.gear.iter().filter(|o| o.low <= level) {
                if econ.sells(zone, offer.id) {
                    for (slot, has) in slots.iter_mut().enumerate() {
                        *has |= catalog.equip_slot(offer.id, slot);
                    }
                }
            }
        }
        slots
    }

    /// Normal and high-plus gear ids the market lists (tests).
    pub(crate) fn market_gear_for_test(&self) -> (Vec<u32>, Vec<u32>) {
        self.economy()
            .map(|e| e.gear_ids_for_test())
            .unwrap_or_default()
    }

    /// Market value of one unit of an item.
    pub(crate) fn economy_value(&self, catalog: &Catalog, id: u32) -> Option<u64> {
        self.economy().map(|e| e.unit_value(catalog, id))
    }

    /// What an NPC shop charges for an item (`None`: not sold).
    pub(crate) fn shop_price(&self, id: u32) -> Option<u64> {
        self.economy()?.shops.get(&21)?.get(&id).copied()
    }
}

#[cfg(test)]
impl Squad {
    /// What the shops of its town offer a bot and why it does not wear it
    /// (the simulation's diagnostics).
    pub(crate) fn gear_diag_for_test(
        &self,
        config: &Config,
        catalog: &Catalog,
        id: u16,
        character: &Character,
    ) -> String {
        let b = &self.brains[Self::slot(id)];
        let (Some(nat), Some(econ)) = (b.nat.as_ref(), config.economy()) else {
            return String::new();
        };
        let town = if matches!(b.zone, 11 | 12) {
            21
        } else {
            b.zone
        };
        let (mut low, mut sold, mut dear, mut fits, mut better) = (0, 0, 0, 0, 0);
        let limit = u64::from(nat.coins) * GEAR_PERCENT / 100;
        for o in econ.gear.iter().filter(|o| o.low <= b.level) {
            low += 1;
            let Some((price, _)) = econ.quote(catalog, town, o.id) else {
                continue;
            };
            sold += 1;
            if price > limit {
                dear += 1;
                continue;
            }
            if catalog.eligible(o.id, character, b.level).is_ok() {
                fits += 1;
            }
            if nat.better_slot(catalog, o.id, character, b.level).is_some() {
                better += 1;
            }
        }
        let sells21: Vec<String> = econ
            .shops
            .get(&town)
            .into_iter()
            .flat_map(|m| m.keys().copied())
            .filter(|&i| (0..14).any(|s| catalog.equip_slot(i, s)))
            .map(|i| {
                format!(
                    "{i}[{:?}|{}]",
                    catalog.level_bound(i),
                    catalog.eligible(i, character, b.level).is_ok()
                )
            })
            .collect();
        let bag: Vec<String> = nat
            .bag
            .iter()
            .chain(nat.inn.iter())
            .filter(|i| i.id != 0 && (0..14).any(|s| catalog.equip_slot(i.id, s)))
            .map(|i| {
                format!(
                    "{}[{:?}|{}|{:?}]",
                    i.id,
                    catalog.level_bound(i.id),
                    catalog
                        .eligible(i.id, character, b.level)
                        .map_or_else(|e| e.to_string(), |()| "ok".into()),
                    nat.better_slot(catalog, i.id, character, b.level)
                )
            })
            .collect();
        let per_zone: Vec<(u8, usize)> = econ.shops.iter().map(|(z, m)| (*z, m.len())).collect();
        let worn: Vec<String> = (0..14)
            .filter(|&s| nat.equip[s].id != 0)
            .map(|s| format!("{s}:{}", nat.equip[s].id))
            .collect();
        format!(
            "job {} lvl {} class {} noah {} zone {} offers {} low_ok {low} sold {sold} too_dear {dear} eligible {fits} better {better} worn {worn:?} due {:?} shop-equip {sells21:?} shops {per_zone:?} carried {bag:?}",
            b.job,
            b.level,
            character.class,
            nat.coins,
            b.zone,
            econ.gear.len(),
            b.gear_due
        )
    }

    /// Tidies a bot's supplies as a town visit does; the HP ladder's first
    /// potion (tests).
    pub(crate) fn tidy_supplies_for_test(
        &mut self,
        config: &Config,
        catalog: &Catalog,
        id: u16,
    ) -> Option<u32> {
        self.nat_mut(id).tidy_supplies(catalog, &config.support);
        config.support.potions(false).first().map(|p| p.0)
    }

    pub(crate) fn nat_mut(&mut self, id: u16) -> &mut NatData {
        self.brains[Self::slot(id)]
            .nat
            .as_mut()
            .expect("a natural bot")
    }

    /// Moves a bot (metres) and marks it standing in town on a visit.
    /// Where a bot is and what it is doing (the simulation's diagnostics).
    pub(crate) fn where_for_test(&self, id: u16) -> String {
        let b = &self.brains[Self::slot(id)];
        format!(
            "lvl {} zone {} at ({:.0}, {:.0}) plan {:?} state {} transfer_to {} party {:?}",
            b.level,
            b.zone,
            b.x / 10.0,
            b.z / 10.0,
            b.plan,
            match b.state {
                State::Idle { .. } => "idle",
                State::Walk => "walk",
                State::Rest => "rest",
                State::Fight { .. } => "fight",
                _ => "other",
            },
            b.transfer_to,
            b.party
        )
    }

    /// A bot's visit and trip state with the time left on its visit (stuck
    /// report of the simulation).
    pub(crate) fn trip_detail_for_test(&self, id: u16, now: u64) -> String {
        let b = &self.brains[Self::slot(id)];
        let left = match b.plan {
            Plan::Visit(Some(until)) => format!("{} s", (until as i64 - now as i64) / 1000),
            _ => "-".to_owned(),
        };
        format!(
            "{} name {} visit_left {left} rest_visit {} stall_trip {} field_visit {} after {:?} done {:?} retire {} parked {} idle_until {:?}",
            self.where_for_test(id),
            b.name,
            b.rest_visit,
            b.stall_trip,
            b.field_visit,
            b.after,
            b.done,
            b.retire,
            b.parked,
            match b.state {
                State::Idle { until } => Some(until as i64 - now as i64),
                _ => None,
            }
        )
    }

    /// Moves a bot to a spot (metres) without changing its plan (tests).
    pub(crate) fn move_for_test(&mut self, id: u16, x: f32, z: f32) {
        let b = &mut self.brains[Self::slot(id)];
        b.x = x * 10.0;
        b.z = z * 10.0;
    }

    pub(crate) fn stand_in_town(&mut self, id: u16, x: f32, z: f32, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.x = x * 10.0;
        b.z = z * 10.0;
        b.plan = Plan::Visit(Some(now + 3_600_000));
        b.state = State::Idle {
            until: now + 3_600_000,
        };
        b.trade_at = 0;
        b.sell_requested = true;
        b.refit = true;
    }

    /// A bot on its way out that has sold in town and stands up its stall.
    pub(crate) fn begin_stall(&mut self, config: &Config, id: u16, rec: StallRec, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.nat.as_mut().expect("a natural bot").stall = Some(rec);
        b.plan = Plan::Logout;
        b.sold_at_exit = true;
        // (The visit's selling is over: it must not touch the listed goods.)
        b.sell_requested = false;
        b.refit = false;
        b.arrive(config, now);
    }

    pub(crate) fn plan_stall_for_test(
        &mut self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        id: u16,
        now: u64,
    ) -> Option<StallRec> {
        let b = &mut self.brains[Self::slot(id)];
        let level = b.level;
        let econ = config.economy()?;
        b.nat
            .as_mut()?
            .plan_stall(econ, catalog, character, level, now, &mut Rng::new(5))
    }

    /// Whether a bot leaving through town in this zone plans a stall (it has
    /// 60 chances; `false` for every zone but Moradon).
    pub(crate) fn exit_visit_stalls_for_test(
        &mut self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        id: u16,
        zone: u8,
        now: u64,
    ) -> bool {
        let b = &mut self.brains[Self::slot(id)];
        b.zone = zone;
        b.plan = Plan::Logout;
        b.sold_at_exit = true;
        for _ in 0..60 {
            town_visit(config, catalog, b, character, now);
            if b.nat.as_ref().is_some_and(|n| n.stall.is_some()) {
                return true;
            }
        }
        false
    }

    /// The seller's stall lines (bag slot, item, price).
    pub(crate) fn lines_for_test(&self, id: u16) -> Vec<(usize, Item, u32)> {
        self.brains[Self::slot(id)]
            .nat
            .as_ref()
            .map(|n| n.stall_lines())
            .unwrap_or_default()
    }

    /// The bot logs out now (as when its walk ended).
    pub(crate) fn finish_logout_for_test(&mut self, config: &Config, id: u16, now: u64) {
        self.finish_natural_logout(config, Self::slot(id), now);
    }

    /// Applies the sales the stalls queued (the tick does it before it saves).
    pub(crate) fn apply_sales_for_test(&mut self, lobby: &Lobby) {
        self.apply_sales(&mut lobby.social.lock().unwrap());
    }

    /// The lines the stall would open with (tests).
    pub(crate) fn stall_lines_for_test(&self, id: u16) -> Vec<(usize, Item, u32)> {
        self.lines_for_test(id)
    }

    /// Whether the bot is in a party.
    pub(crate) fn in_party(&self, id: u16) -> bool {
        self.brains[Self::slot(id)].party.is_some()
    }

    /// Allows a supply trip now.
    pub(crate) fn allow_supply_trip(&mut self, id: u16) {
        self.brains[Self::slot(id)].supply_check = 0;
    }

    /// One anvil step as the tick runs it (flags as the visits left them).
    pub(crate) fn anvil_step_for_test(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        self.upgrade_at_anvils(config, lobby, now);
    }

    /// Gear checks left without an anvil trip, and whether a walk to the anvil
    /// is under way (tests).
    pub(crate) fn anvil_state_for_test(&self, id: u16) -> (u8, bool) {
        let b = &self.brains[Self::slot(id)];
        (b.anvil_backoff, b.anvil_walk)
    }

    /// Sets the back-off, the plan and the place of a bot (tests).
    pub(crate) fn set_anvil_for_test(&mut self, id: u16, backoff: u8, plan: &str, at: (f32, f32)) {
        let b = &mut self.brains[Self::slot(id)];
        b.anvil_backoff = backoff;
        b.plan = match plan {
            "hunt" => Plan::Hunt,
            _ => Plan::Visit(Some(u64::MAX)),
        };
        b.x = at.0 * 10.0;
        b.z = at.1 * 10.0;
        b.state = State::Idle { until: 0 };
        b.refit = false;
        b.sell_requested = false;
        b.row_dirty = false;
    }

    /// The town start of a bot's zone and nation, in metres (tests).
    pub(crate) fn town_start_for_test(&self, config: &Config, id: u16) -> Option<(f32, f32)> {
        let b = &self.brains[Self::slot(id)];
        config.route(b.zone, b.nation).map(|r| config.start_of(r))
    }

    /// Plans a return from the anvil to a real Moradon hunting area.
    pub(crate) fn anvil_return_route_for_test(
        &mut self,
        config: &Config,
        id: u16,
        now: u64,
    ) -> bool {
        let b = &mut self.brains[Self::slot(id)];
        b.area = config
            .areas
            .iter()
            .position(|a| a.name == "Moradon Southwest Wolds")
            .unwrap();
        b.zone = 21;
        config.search_budget.store(SEARCH_BUDGET, Ordering::Relaxed);
        config.long_quiet.store(0, Ordering::Relaxed);
        let start = config.start_of(config.route(21, b.nation).unwrap());
        let anvil = b.at();
        let life::Back::Legs(outbound) = config.town_legs(21, start, anvil, 12_000) else {
            return false;
        };
        assert!(outbound.contains(&(320.0, 358.0, Some(11.1))));
        config.search_budget.store(SEARCH_BUDGET, Ordering::Relaxed);
        config.long_quiet.store(0, Ordering::Relaxed);
        b.route_path(config, now);
        if !matches!(b.state, State::Walk)
            || !b
                .path
                .iter()
                .any(|&(x, z, _)| (x / 10.0 - start.0).hypot(z / 10.0 - start.1) < 1.0)
            || !b.path.contains(&(3200.0, 3580.0, Some(111.0)))
        {
            return false;
        }
        for _ in 0..1000 {
            if b.walk(config, 22.5) {
                return (b.at().0 - anvil.0).hypot(b.at().1 - anvil.1) > 80.0;
            }
        }
        false
    }

    /// One gear check's look at the back-off (tests).
    pub(crate) fn take_backoff_for_test(&mut self, id: u16) -> bool {
        take_anvil_backoff(&mut self.brains[Self::slot(id)].anvil_backoff)
    }

    /// Flags a bot as due at the anvil, as a finished visit does (tests).
    pub(crate) fn arm_anvil_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].anvil_due = true;
    }

    /// Where a bot stands, in decimetres (tests).
    pub(crate) fn dm_for_test(&self, id: u16) -> (f32, f32) {
        let b = &self.brains[Self::slot(id)];
        (b.x, b.z)
    }

    /// One round at the anvils for the bots in towns (as the tick does it).
    pub(crate) fn upgrade_for_test(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        for b in &mut self.brains {
            b.anvil_due = b.nat.is_some();
        }
        self.upgrade_at_anvils(config, lobby, now);
    }

    /// One round of stall browsing (as the tick does it).
    pub(crate) fn browse_for_test(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        self.browse_stalls(config, lobby, now);
    }

    /// Writes the dirty natural rows at once.
    pub(crate) fn save_now(&mut self, config: &Config, lobby: &Lobby) {
        for b in &mut self.brains {
            if b.nat.is_some() && !matches!(b.state, State::Away) {
                b.row_dirty = true;
                if let Some(nat) = b.nat.as_mut() {
                    nat.items_dirty = true;
                    nat.quests_dirty = true;
                }
            }
        }
        let (rows, deletes) = self.take_dirty(config, true);
        life::save_roster(&lobby.db.lock().unwrap(), &rows, &deletes).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Noah a test bot keeps (a stand-in for a potion kit).
    const RESERVE: u64 = 2_000;
    /// A reserve that makes a bot rich enough to risk the test's cheap sword.
    const RICH_RESERVE: u64 = 100_000;

    fn at(name: &str, zone: u8) -> Anvil<'_> {
        Anvil {
            name,
            level: 10,
            zone,
            reserve: RESERVE,
            stock: true,
        }
    }

    fn recipe(index: u32, origin: u32, rate: u32, coins: u32) -> String {
        let mut row = serde_json::json!({
            "nIndex": index, "nNPCNum": 5001, "nOriginType": -1, "nOriginItem": origin,
            "nReqItem1": 379021000, "nReqNoah": coins, "bRateType": 3,
            "nGenRate": rate, "nGiveItem": 1
        });
        for i in 2..=8 {
            row[format!("nReqItem{i}")] = 0.into();
        }
        row.to_string()
    }

    /// A catalog, and an economy whose upgrade table has two recipes: +1 to +2
    /// of the test sword (cost 100 Noah and a 1,000 Noah scroll) at `rate`, and
    /// +2 to +3 at 3,000 (too unlikely for a bot to try).
    fn setup(rate: u32) -> Option<(crate::lobby::Lobby, Economy)> {
        setup_rates(rate, 3000)
    }

    fn setup_rates(rate: u32, second: u32) -> Option<(crate::lobby::Lobby, Economy)> {
        let (lobby, _) = crate::world_service_tests::setup()?;
        let economy = {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(110110000,3,0)",
                [],
            )
            .unwrap();
            for (index, row) in [
                (100000, recipe(100000, 10001, rate, 100)),
                (100001, recipe(100001, 10002, second, 100)),
            ] {
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',?1,?2)",
                    rusqlite::params![index, row],
                )
                .unwrap();
            }
            // Accessory enchants as the real table has them: the dex ring
            // (310610030) takes the STR+1 variant (row 601) with one scroll and the
            // STA+1 variant (row 611) with another; the STR ring (310610010) takes
            // the CHA+1 variant (row 531).
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(310610000,0,0)",
                [],
            )
            .unwrap();
            for (index, origin, scroll, give) in [
                (300001, 10030, 379160000u32, 571),
                (300002, 10030, 379161000, 581),
                (300003, 10010, 379160000, 521),
            ] {
                let mut row: serde_json::Value =
                    serde_json::from_str(&recipe(index, origin, 10_000, 100)).unwrap();
                row["nReqItem1"] = scroll.into();
                row["nGiveItem"] = give.into();
                row["bRateType"] = 0.into();
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',?1,?2)",
                    rusqlite::params![index, row.to_string()],
                )
                .unwrap();
            }
            let mut economy = Economy::build(&db, lobby.combat.as_ref()?, None);
            economy.shops.entry(21).or_default().insert(379021000, 1000);
            economy.shops.entry(1).or_default().insert(379021000, 1000);
            for scroll in [379160000, 379161000] {
                economy.shops.entry(21).or_default().insert(scroll, 1000);
            }
            economy
        };
        Some((lobby, economy))
    }

    fn ring(id: u32) -> Item {
        Item {
            id,
            durability: 4000,
            count: 1,
            flag: 0,
        }
    }

    /// The shipped upgrade table and merchant prices with a real anvil in Moradon.
    fn shipped() -> Option<(crate::lobby::Lobby, Economy)> {
        let (lobby, _) = crate::world_service_tests::setup()?;
        let text = std::fs::read_to_string("../../data/world-template.json").unwrap();
        let template: serde_json::Value = serde_json::from_str(&text).unwrap();
        let economy = {
            let mut db = lobby.db.lock().unwrap();
            let tx = db.transaction().unwrap();
            for table in ["world_upgrade_item_types", "world_reference_rules"] {
                for row in template["payload"]["tables"][table]["rows"]
                    .as_array()
                    .unwrap()
                {
                    if table == "world_reference_rules"
                        && !matches!(
                            row[0].as_str(),
                            Some("ITEM_UPGRADE" | "MERCHANT_BOT" | "ACCESSORY_UPGRADE")
                        )
                    {
                        continue;
                    }
                    let cell = |i: usize| match &row[i] {
                        serde_json::Value::String(s) => s.clone().into(),
                        v => rusqlite::types::Value::Integer(v.as_i64().unwrap()),
                    };
                    tx.execute(
                        &format!("INSERT OR REPLACE INTO {table} VALUES(?1,?2,?3)"),
                        rusqlite::params![cell(0), cell(1), cell(2)],
                    )
                    .unwrap();
                }
            }
            tx.commit().unwrap();
            let mut economy = Economy::build(&db, lobby.combat.as_ref()?, None);
            economy.anvils = HashMap::from([(21, vec![5001])]);
            // (No shop sells these scrolls.)
            economy.shops.clear();
            economy.shops.insert(21, HashMap::new());
            let Economy {
                market, upgrades, ..
            } = &mut economy;
            market.as_mut().unwrap().link_uniques(|id| {
                let plans = upgrades.unlocks(lobby.combat.as_ref().unwrap(), id, &[5001]);
                Some(plans.first()?.upgraded)
            });
            economy
        };
        Some((lobby, economy))
    }

    /// Owner rule: every unique weapon and shield becomes +1 with an Elemental
    /// Scroll and then takes the usual scrolls; it stays worth its price.
    #[test]
    fn every_unique_of_the_market_is_made_plus_one_with_an_elemental_scroll() {
        let Some((lobby, economy)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let uniques = [
            120510255, 180110251, 180110252, 180110253, 190610256, 120550256, 125350258, 130450256,
            130650255, 135750258, 135750259, 155550255, 160450255, 160450256, 190250251, 190250252,
            190250253, 190250255, 170210255, 170250256,
        ];
        for id in uniques {
            let plans = economy.upgrades.unlocks(catalog, id, &[5001]);
            let scrolls: Vec<u32> = plans.iter().map(|p| p.scroll).collect();
            assert_eq!(scrolls, [379020000, 379025000], "{id}");
            let first = plans[0].upgraded;
            assert!(power_of(catalog, first) >= power_of(catalog, id), "{id}");
            assert!(power_of(catalog, first + 1) > power_of(catalog, id), "{id}");
            assert!(economy.upgrades.unlocks(catalog, first, &[5001]).is_empty());
            let next = economy.upgrades.options(catalog, first, &[5001]);
            assert!(
                next.iter()
                    .any(|p| p.scroll == 379021000 && p.upgraded == first + 1)
            );
            // (The merchants' price of a unique varies by a few percent.)
            let price = economy.unit_value(catalog, id);
            assert!(
                economy.unit_value(catalog, first + 2) >= price * 7 / 10,
                "{id}"
            );
        }
    }

    #[test]
    fn a_bot_takes_the_scroll_for_its_unique_from_the_inn_and_never_sells_it() {
        let Some((lobby, economy)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let blessed = Item {
            id: 379025000,
            durability: 1,
            count: 1,
            flag: 0,
        };
        let mut bot = NatData {
            coins: 2_000_000,
            ..Default::default()
        };
        bot.bag = [Item::default(); 28];
        bot.inn = vec![blessed];
        bot.equip[6] = ring(155550255);
        assert!(bot.unlock_wanted(&economy, catalog, 21, RESERVE));
        assert!(
            !bot.unlock_wanted(&economy, catalog, 1, RESERVE),
            "no anvil there"
        );
        bot.fetch_unlock_scroll(&economy, catalog, 21, RESERVE);
        assert!(bot.carries_scroll(379025000));
        let at = at("Unique", 21);
        assert!(bot.upgrade_wanted(&economy, catalog, &at));
        assert!(
            bot.upgrade_scrolls(&economy, catalog, &at)
                .contains_key(&379025000)
        );
        assert!(bot.upgrade_gear(&economy, catalog, &at, &mut Rng::new(1), None));
        assert_eq!(bot.equip[6].id, 155550261);
        assert_eq!((bot.coins, bot.count_of(379025000)), (1_750_000, 0));
        assert!(
            !bot.unlock_wanted(&economy, catalog, 21, RESERVE),
            "done once"
        );
        // Too poor for the anvil: the scroll stays in the inn.
        let mut poor = NatData {
            coins: 300_000,
            ..Default::default()
        };
        poor.bag = [Item::default(); 28];
        poor.inn = vec![blessed];
        poor.equip[6] = ring(155550255);
        poor.fetch_unlock_scroll(&economy, catalog, 21, RESERVE);
        assert!(!poor.carries_scroll(379025000));
    }

    /// Owner rule: 9,000 arrows for ten times their price in Noah.
    #[test]
    fn a_wealthy_archer_carries_nine_thousand_arrows() {
        assert_eq!(arrow_target(0, 5), 3_000);
        assert_eq!(arrow_target(449_999, 5), 3_000);
        assert_eq!(arrow_target(450_000, 5), 9_000);
    }

    #[test]
    fn an_accessory_is_enchanted_for_the_stat_of_the_job_and_never_for_nothing() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let slot = (0..14).find(|&s| catalog.equip_slot(310610030, s)).unwrap();
        let step = |job: u8, id: u32| {
            let mut bot = NatData {
                coins: 1_000_000,
                gear: super::super::builds::GearPref::for_bot(job, 1),
                ..NatData::default()
            };
            bot.equip[slot] = ring(id);
            bot.next_upgrade(
                &econ,
                catalog,
                &at("Ring", 21),
                Target::Worn(slot),
                500_000,
                &[],
            )
            .map(|s| s.plan.upgraded)
        };
        // A rogue's DEX ring: of its two enchants only the STA+1 one raises
        // its score (STR+1 counts nothing for a rogue), so that one is taken.
        assert_eq!(step(2, 310610030), Some(310610030 + 581));
        // A rogue gains nothing from the CHA+1 variant of the STR ring: skipped.
        assert_eq!(step(2, 310610010), None);
        // A mage does (CHA is mana), and a build without a job counts only attack
        // and defence, so no enchant adds anything for it.
        assert_eq!(step(3, 310610010), Some(310610010 + 521));
        assert_eq!(step(0, 310610030), None);
    }

    fn sword(id: u32) -> Item {
        Item {
            id,
            durability: 4000,
            count: 1,
            flag: 0,
        }
    }

    #[test]
    fn a_worn_item_is_never_risked_but_a_spare_copy_is() {
        // Owner: bots burned what they wore and fought with their fists. An
        // attempt that can fail goes to a spare piece only; the worn one is
        // kept whatever happens.
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let mut worn_only = NatData {
            coins: 1_000_000,
            ..NatData::default()
        };
        worn_only.equip[6] = sword(110110001);
        assert!(!worn_only.upgrade_gear(&econ, catalog, &at("Worn", 21), &mut Rng::new(1), None));
        assert_eq!(worn_only.equip[6].id, 110110001);
        for seed in 0..20 {
            let mut bot = NatData {
                coins: 1_000_000,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            bot.bag[0] = sword(110110001);
            bot.spares = vec![110110001];
            assert!(bot.upgrade_gear(&econ, catalog, &at("Spare", 21), &mut Rng::new(seed), None));
            assert_eq!(bot.equip[6].id, 110110001, "the worn sword is untouched");
            assert!(matches!(bot.bag[0].id, 0 | 110110002), "{:?}", bot.bag[0]);
        }
        // A spare that already beats the worn sword is the next one to wear and
        // is not risked, in the bag or the inn (a bot once burned a +8 hammer
        // one attempt after it had outgrown the weapon in its hand).
        for seed in 0..20 {
            let mut bot = NatData {
                coins: 1_000_000,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            bot.bag[0] = sword(110110002);
            bot.spares = vec![110110002];
            assert!(!bot.upgrade_gear(&econ, catalog, &at("Prize", 21), &mut Rng::new(seed), None));
            assert_eq!(bot.bag[0].id, 110110002, "the better sword is kept");
        }
        // A piece it could not wear is no spare.
        let mut stranger = NatData {
            coins: 1_000_000,
            ..NatData::default()
        };
        stranger.bag[0] = sword(110110001);
        assert!(!stranger.upgrade_gear(&econ, catalog, &at("Loot", 21), &mut Rng::new(1), None));
    }

    #[test]
    fn upgrades_use_the_real_rate_keep_only_a_reserve_and_work_in_any_town_with_an_anvil() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let mut rng = Rng::new(3);
        let cost = 1_100;
        // One attempt costs 1,100 on top of the reserve: a Noah short, none.
        let mut poor = NatData {
            coins: RESERVE as u32 + cost - 1,
            ..NatData::default()
        };
        poor.equip[6] = sword(110110001);
        let before = poor.coins;
        assert!(!poor.upgrade_gear(&econ, catalog, &at("Poor", 21), &mut rng, None));
        assert_eq!((poor.equip[6].id, poor.coins), (110110001, before));
        // With exactly enough: one certain upgrade in Moradon (21) and in a
        // homeland town (1), and the dearer +3 recipe is not paid for.
        for zone in [21, 1] {
            let mut bot = NatData {
                coins: RESERVE as u32 + cost,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            assert!(bot.upgrade_gear(&econ, catalog, &at("Rich", zone), &mut rng, None));
            assert_eq!(bot.equip[6].id, 110110002, "zone {zone}");
            assert_eq!(u64::from(bot.coins), RESERVE, "zone {zone}");
        }
        // A town whose shop lacks the scroll, or without an anvil, upgrades nothing.
        for zone in [2, 12] {
            let mut bot = NatData {
                coins: 1_000_000,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            assert!(!bot.upgrade_gear(&econ, catalog, &at("Rich", zone), &mut rng, None));
        }
        // Never an item it only carries.
        let mut carried = NatData {
            coins: 100_000,
            ..NatData::default()
        };
        carried.bag[0] = sword(110110001);
        assert!(!carried.upgrade_gear(&econ, catalog, &at("Carry", 21), &mut rng, None));
        assert_eq!(carried.coins, 100_000);
    }

    #[test]
    fn a_bot_uses_a_scroll_it_carries_and_has_no_limit_on_rate_or_plus() {
        let Some((lobby, mut econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // No shop sells the scroll, but the bot carries one: it pays only the
        // anvil's Noah (100) and tries the 30 % recipe too (no rate floor).
        econ.shops.clear();
        // (Rich enough to take the 30 % risk: `UPGRADE_GAMBLE_PERCENT`.)
        let carrier = Anvil {
            reserve: RICH_RESERVE,
            ..at("Carrier", 21)
        };
        for seed in 0..40 {
            let mut b = NatData {
                coins: RICH_RESERVE as u32 + 100,
                ..NatData::default()
            };
            b.equip[6] = sword(110110002);
            b.bag[1] = sword(110110002);
            b.spares = vec![110110002];
            b.bag[0] = Item {
                id: 379021000,
                durability: 1,
                count: 1,
                flag: 0,
            };
            assert!(b.upgrade_gear(&econ, catalog, &carrier, &mut Rng::new(seed), None));
            // The spare copy ends on +3 or burns; the worn sword is untouched.
            assert_eq!(u64::from(b.coins), RICH_RESERVE, "the attempt is paid");
            assert_eq!(b.equip[6].id, 110110002);
            assert_eq!(b.count_of(379021000), 0);
            assert!(matches!(b.bag[1].id, 110110003 | 0), "{}", b.bag[1].id);
        }
    }

    #[test]
    fn the_45_percent_cap_covers_all_attempts_and_slots_of_a_visit_and_the_trip_check() {
        // (Both recipes certain: the risk rule plays no part here.)
        let Some((lobby, econ)) = setup_rates(10_000, 10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let no_reserve = Anvil {
            reserve: 0,
            ..at("Cap", 21)
        };
        // Two upgradable weapons, 3,000 Noah: the cap is 1,350 and one
        // attempt costs 1,100, so exactly one of them is upgraded.
        let mut bot = NatData {
            coins: 3_000,
            ..NatData::default()
        };
        bot.bag[0] = sword(110110001);
        bot.bag[1] = sword(110110001);
        bot.spares = vec![110110001, 110110001];
        assert!(bot.upgrade_gear(&econ, catalog, &no_reserve, &mut Rng::new(5), None));
        let upgraded = [0, 1]
            .iter()
            .filter(|&&s| bot.bag[s].id == 110110002)
            .count();
        assert_eq!((upgraded, bot.coins), (1, 1_900));
        // One slot, a chain: with 4,000 the cap is 1,800, so the second
        // attempt (+2 to +3, 1,100 more) does not fit; with 10,000 it does.
        for (coins, id, left) in [(4_000, 110110002, 2_900), (10_000, 110110003, 7_800)] {
            let mut b = NatData {
                coins,
                ..NatData::default()
            };
            b.bag[0] = sword(110110001);
            b.spares = vec![110110001];
            b.upgrade_gear(&econ, catalog, &no_reserve, &mut Rng::new(1), None);
            assert_eq!((b.bag[0].id, b.coins), (id, left));
        }
        // The trip check is the same figure: 2,300 gives a cap of 1,035 (no
        // trip), 2,500 a cap of 1,125 (a trip); the reserve can also forbid it.
        let wanted = |coins: u32, reserve: u64| {
            let b = NatData {
                coins,
                bag: {
                    let mut bag = [Item::default(); 28];
                    bag[0] = sword(110110001);
                    bag
                },
                spares: vec![110110001],
                ..NatData::default()
            };
            b.upgrade_wanted(
                &econ,
                catalog,
                &Anvil {
                    reserve,
                    ..at("Cap", 21)
                },
            )
        };
        assert!(!wanted(2_300, 0));
        assert!(wanted(2_500, 0));
        assert!(!wanted(2_500, 2_000));
        assert!(wanted(3_200, 2_000));
    }

    /// Owner rule: what it wears goes to +3 while nothing can fail, the weapon
    /// first, for at most 45 % of its Noah; a scroll it keeps at the inn is used.
    #[test]
    fn a_worn_piece_goes_to_plus_three_within_the_cap_and_with_scrolls_of_the_inn() {
        let Some((lobby, econ)) = setup_rates(10_000, 10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // One attempt costs 1,100, 100 with a scroll of its own.
        for (coins, scrolls, id, left) in [
            (2_400, 0, 110110001, 2_400),
            (4_000, 0, 110110002, 2_900),
            (9_000, 0, 110110003, 6_800),
            (2_400, 2, 110110003, 2_200),
            (2_000, 2, 110110001, 2_000),
        ] {
            let mut b = NatData {
                coins,
                inn: vec![Item {
                    id: if scrolls > 0 { 379021000 } else { 0 },
                    count: scrolls,
                    durability: 1,
                    flag: 0,
                }],
                ..NatData::default()
            };
            b.equip[6] = sword(110110001);
            assert_eq!(
                b.upgrade_wanted(&econ, catalog, &at("Safe", 21)),
                id != 110110001
            );
            b.upgrade_gear(&econ, catalog, &at("Safe", 21), &mut Rng::new(1), None);
            assert_eq!((b.equip[6].id, b.coins), (id, left));
            assert!(id == 110110001 || b.inn[0].id == 0, "used up");
        }
        assert_eq!(
            NatData::default().targets()[..3],
            [Target::Worn(6), Target::Worn(8), Target::Worn(0)]
        );
    }

    /// Owner rule: nobody sells a unique to an NPC; it goes on a stall.
    #[test]
    fn a_unique_is_never_sold_to_an_npc_but_listed_on_a_stall() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            slot: 0,
            name: "Rich".into(),
            race: 1,
            class: 105,
            face: 0,
            hair: 0,
            stats: [255, 255, 60, 60, 60],
        };
        // The shield of a rich bot (Defender of the Lord): far below one
        // percent of what it owns.
        const SHIELD: u32 = 179101110;
        let mut bot = NatData {
            coins: 50_000_000,
            inn: vec![Item::default(); INN_SLOTS],
            ..NatData::default()
        };
        // (A two-handed weapon in its hands: it has no use for a shield.)
        bot.equip[6] = ring(156110043);
        bot.bag[0] = ring(SHIELD);
        bot.dispose(Some(&econ), catalog, &ch, 60);
        assert_eq!(bot.coins, 50_000_000);
        let held = |b: &NatData| b.bag.iter().chain(&b.inn).any(|i| i.id == SHIELD);
        assert!(held(&bot));
        assert!(!bot.is_litter(Some(&econ), catalog, &ch, 60, SHIELD));
        let stall = bot
            .plan_stall(&econ, catalog, &ch, 60, 1, &mut Rng::new(1))
            .expect("a stall");
        let price = stall.prices.iter().find(|p| p.1 == SHIELD).unwrap().2;
        assert!((8_000_000..=12_000_000).contains(&price), "{price}");
        // Its stall shows the dearest piece first, by the price of one.
        bot.bag[1] = Item {
            count: 9_000,
            ..ring(389160000)
        };
        bot.bag[2] = ring(125350258);
        bot.stall = Some(StallRec {
            until: 1,
            prices: vec![
                (1, 389160000, 9_000),
                (0, SHIELD, 5_000_000),
                (2, 125350258, 7_000_000),
            ],
        });
        let slots: Vec<usize> = bot.stall_lines().iter().map(|l| l.0).collect();
        assert_eq!(slots, [2, 0, 1]);
        bot.stall = None;
        // The usual gear and the accessories keep their prices. The better the
        // unique weapon the dearer, and each plus level costs more.
        let value = |id| econ.unit_value(catalog, id);
        assert!(value(110110001) < 5_000_000);
        assert!(value(125350258) >= 5_000_000);
        assert!(value(125350258) < value(120510255));
        assert!(value(120510255) < value(169101104));
        assert!(value(169101104) < value(155550255));
        // (Enion Bow +1 to +10.)
        let mut last = 0;
        for id in 169101231..=169101240 {
            assert!(value(id) > last * 95 / 100, "{id}");
            last = value(id);
        }
        // Up to +4 a blessed try more per step; +7 and +8 above the dearest usual
        // gear of that plus (150 and 350 million).
        assert!((8_000_000..14_000_000).contains(&(value(169101234) - value(169101104))));
        assert!(value(169101237) > 150_000_000 && value(169101238) > 350_000_000);
    }

    /// Owner rule: a scroll of the item's own class, no other.
    #[test]
    fn a_bot_uses_scrolls_of_the_class_of_the_item() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // High, middle and low class pieces with their upgrade scrolls.
        let scrolls = [379016000, 379205000, 379221000];
        for (id, own) in [(205001001, 0), (168210001, 1), (110110001, 2)] {
            for (n, scroll) in scrolls.into_iter().enumerate() {
                assert_eq!(
                    econ.upgrades.own_class_scroll(catalog, id, scroll),
                    n == own,
                    "{id} {scroll}"
                );
            }
        }
        assert!(
            econ.upgrades
                .own_class_scroll(catalog, 169101104, 379020000)
        );
    }

    #[test]
    fn a_bot_stocks_the_cost_effective_grade_and_never_one_it_cannot_afford() {
        let Some((_lobby, mut econ)) = setup(10_000) else {
            return;
        };
        let spells = crate::skills::Catalog::load(&reko_common::game_dir()).unwrap();
        let book = support::Book::load(&spells);
        // The shop prices of the potions (the balance table) in Moradon.
        let shop = econ.shops.entry(21).or_default();
        for (id, price) in [
            (389011000, 32),
            (389012000, 120),
            (389013000, 400),
            (389014000, 5_250),
            (389016000, 32),
            (389017000, 120),
            (389018000, 400),
            (389019000, 5_250),
            (389020000, 11_250),
        ] {
            shop.insert(id, price);
        }
        let pool = |job: u8, level: u8, hp: f64, mp: f64, up: u8| Pool {
            job,
            archer: false,
            hp,
            mp,
            level,
            up: [up, up],
            stones: false,
        };
        let stock = |coins: u32, pool: &Pool| {
            let bot = NatData {
                coins,
                ..NatData::default()
            };
            bot.supply_wants(&econ, &book, pool, 21)
                .into_iter()
                .map(|(item, _, _)| item)
                .collect::<Vec<_>>()
        };
        // A level 46 warrior (1,275 HP): Water of Grace and Sagacity, no dearer
        // mana potion under pressure; a small pool takes the usual grade.
        let warrior = pool(1, 46, 1_275.0, 900.0, 0);
        assert_eq!(stock(1_000_000, &warrior), [389013000, 389018000]);
        assert_eq!(
            stock(1_000_000, &pool(1, 46, 1_275.0, 900.0, 1)),
            [389014000, 389018000]
        );
        assert_eq!(
            stock(1_000_000, &pool(1, 30, 700.0, 440.0, 0))[1],
            389016000
        );
        // It stocks up to 100 of them for 15 % of its Noah, never under 10; a
        // priest 100 for 20 % and 50 health potions for 12 %; a mage
        // 100 for 20 %.
        let mana = |coins: u32, pool: &Pool| {
            let bot = NatData {
                coins,
                ..NatData::default()
            };
            bot.supply_wants(&econ, &book, pool, 21)[1].1
        };
        assert_eq!(mana(1_000_000, &warrior), 100);
        assert_eq!(mana(100_000, &warrior), 37);
        assert_eq!(mana(15_000, &warrior), 10);
        let priest = pool(4, 46, 1_260.0, 2_188.0, 0);
        assert_eq!(mana(1_000_000, &priest), 100);
        assert_eq!(mana(100_000, &priest), 50);
        assert_eq!(mana(15_000, &priest), 10);
        assert_eq!(mana(1_000_000, &pool(3, 46, 900.0, 2_188.0, 0)), 100);
        let stocked = NatData {
            coins: 1_000_000,
            ..NatData::default()
        };
        let health = stocked.supply_wants(&econ, &book, &priest, 21)[0];
        assert_eq!((health.1, health.2), (50, 0));
        // The upgrade reserve counts a usual kit only: 15 and 10 of them.
        let reserve =
            stocked.upgrade_reserve(&econ, _lobby.combat.as_ref().unwrap(), &book, &priest, 21);
        assert!((10_000..=13_000).contains(&reserve), "{reserve}");
        // A level 46 priest: Grace and Potion of Sagacity, never Favors/Wisdom.
        assert_eq!(
            stock(1_000_000, &pool(4, 46, 1_260.0, 2_188.0, 0)),
            [389013000, 389018000]
        );
        // Under pressure one grade higher, and no more than that.
        assert_eq!(
            stock(1_000_000, &pool(4, 46, 1_260.0, 2_188.0, 1)),
            [389014000, 389019000]
        );
        // A mage at level 30 takes the grade its pool asks for.
        assert_eq!(
            stock(1_000_000, &pool(3, 30, 629.0, 1_641.0, 0)),
            [389012000, 389018000]
        );
        // A bot that cannot pay a small kit of the grade (a third of the
        // target within the supply share) takes a cheaper one.
        assert_eq!(
            stock(300, &pool(4, 46, 1_260.0, 2_188.0, 1)),
            [389011000, 389016000]
        );
        assert_eq!(
            stock(2_000, &pool(4, 46, 1_260.0, 2_188.0, 0)),
            [389012000, 389017000],
            "700 Noah of supply share: 5 Grace (2,000) or 3 Sagacity (1,200) do not fit"
        );
    }

    #[test]
    fn the_trip_check_counts_the_restock_and_backs_off_and_the_reserve_is_a_full_kit() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let spells = crate::skills::Catalog::load(&reko_common::game_dir()).unwrap();
        let book = support::Book::load(&spells);
        let pool = Pool {
            job: 2,
            archer: false,
            hp: 2_000.0,
            mp: 1_000.0,
            level: 40,
            up: [0, 0],
            stones: false,
        };
        let bot = |coins: u32, potions: bool| {
            let mut b = NatData {
                coins,
                ..NatData::default()
            };
            b.equip[6] = sword(110110001);
            // (A bag that holds the whole kit: nothing to restock.)
            if potions {
                for (slot, (item, _, _)) in
                    b.supply_wants(&econ, &book, &pool, 21).iter().enumerate()
                {
                    b.bag[slot] = Item {
                        id: *item,
                        durability: 1,
                        count: 500,
                        flag: 0,
                    };
                }
            }
            b
        };
        // The reserve is the price of the whole kit, with or without it carried.
        let empty = bot(1, false);
        let reserve = empty.upgrade_reserve(&econ, catalog, &book, &pool, 21);
        assert!(reserve > 0, "the shops sell potions");
        assert_eq!(
            bot(1, true).upgrade_reserve(&econ, catalog, &book, &pool, 21),
            reserve
        );
        assert_eq!(
            bot(1_000_000, true).restock_spend(&econ, catalog, &book, &pool, 21),
            0
        );
        // The lowest Noah at which the plain check passes: the restock would
        // take more than the margin, so no trip; with the kit carried, a trip.
        let at = Anvil {
            name: "",
            level: 10,
            zone: 21,
            reserve,
            stock: true,
        };
        let edge = (1..)
            .map(|n| n * 50)
            .find(|&c| bot(c, false).upgrade_wanted(&econ, catalog, &at))
            .unwrap();
        let lacking = bot(edge, false);
        assert!(lacking.restock_spend(&econ, catalog, &book, &pool, 21) > 50);
        assert_eq!(
            lacking.anvil_trip(&econ, catalog, &book, &pool, 10, &[21], false),
            None
        );
        let rich = bot(edge * 20, false);
        assert_eq!(
            rich.anvil_trip(&econ, catalog, &book, &pool, 10, &[21], false),
            Some(21)
        );
        assert_eq!(
            rich.anvil_trip(&econ, catalog, &book, &pool, 10, &[21], true),
            None
        );
        assert_eq!(
            bot(edge, true).anvil_trip(&econ, catalog, &book, &pool, 10, &[21], false),
            Some(21)
        );
    }

    #[test]
    fn bots_buy_gear_only_in_moradon_never_the_castle_plus_zero_pieces() {
        let Some((lobby, _)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let db = lobby.db.lock().unwrap();
        let shop = |zone: u8, group: u32, id: u16| {
            crate::shops::merchant(crate::population::Spawn {
                id,
                monster: false,
                position: Position {
                    zone,
                    x: 0,
                    z: 0,
                    y: 0,
                },
                prototype: 9000 + id,
                appearance: 0,
                name: "Armor".into(),
                kind: 21,
                group,
                nation: 0,
                level: 1,
                size: 100,
                weapons: [0, 0],
                direction: 0,
                bounds: [0; 4],
                hp: 1,
                armor: 0,
                resistance: [0; 6],
                respawn_ms: 0,
                regen_type: 0,
                move_type: 0,
                route: None,
            })
        };
        // The castle armour shop (group ending 000) and Moradon's (001).
        let merchants = [shop(1, 202_000, 1), shop(21, 202_001, 2)];
        let econ = Economy::build(&db, catalog, Some(&merchants));
        let castle = econ.shops.get(&1).map_or(0, |s| {
            s.keys()
                .filter(|&&id| (0..14).any(|slot| catalog.equip_slot(id, slot)))
                .count()
        });
        assert!(castle > 0, "the castle shop sells +0 armour");
        assert!(!econ.gear.is_empty(), "Moradon's +1 armour is offered");
        for offer in &econ.gear {
            assert_ne!(offer.id % 1000, 0, "{} is a +0 piece", offer.id);
            assert!(
                econ.shops[&21].contains_key(&offer.id),
                "{} is sold in Moradon",
                offer.id
            );
        }
    }

    #[test]
    fn the_anvil_table_gives_the_towns_with_an_anvil_and_where_it_stands() {
        let Some((lobby, _)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let merchant_at = |zone: u8, kind: u8, id: u16| {
            crate::shops::merchant(crate::population::Spawn {
                id,
                monster: false,
                position: Position {
                    zone,
                    x: 0,
                    z: 0,
                    y: 0,
                },
                prototype: 5001,
                appearance: 0,
                name: "Anvil".into(),
                kind,
                group: 0,
                nation: 0,
                level: 1,
                size: 100,
                weapons: [0, 0],
                direction: 0,
                bounds: [0; 4],
                hp: 1,
                armor: 0,
                resistance: [0; 6],
                respawn_ms: 0,
                regen_type: 0,
                move_type: 0,
                route: None,
            })
        };
        let db = lobby.db.lock().unwrap();
        for (zone, kind) in [(21u32, 8), (1, 2)] {
            db.execute(
                "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',?1,?2)",
                rusqlite::params![
                    zone * 100_000 + 5001,
                    serde_json::json!({"Type": kind.to_string(), "PosX": "337.9", "PosZ": "389.9"})
                        .to_string()
                ],
            )
            .unwrap();
        }
        let merchants = [
            merchant_at(21, 24, 1),
            merchant_at(1, 24, 2),
            merchant_at(2, 24, 3),
        ];
        let econ = Economy::build(&db, catalog, Some(&merchants));
        // Only a type 8 object with an anvil NPC counts: Moradon here.
        assert_eq!(econ.anvil_zones(), vec![21]);
        assert_eq!(econ.anvil_spots[&21], vec![(3379, 3899)]);
    }

    #[test]
    fn a_stall_scroll_is_bought_only_when_cheaper_than_the_shop() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let listing = |price| merchant::Offer {
            seller: 7,
            index: 0,
            item: Item {
                id: 379021000,
                durability: 1,
                count: 5,
                flag: 0,
            },
            count: 5,
            price,
        };
        for (price, from_stall) in [(900u32, true), (1_000, false), (1_500, false)] {
            let mut asked = Vec::new();
            let mut buy = |nat: &mut NatData, o: &merchant::Offer| {
                asked.push(o.price);
                assert!(nat.give(catalog, Item { count: 1, ..o.item }));
                nat.coins -= o.price;
                Some("Seller".to_string())
            };
            let mut market = StallMarket {
                offers: vec![listing(price)],
                buy: &mut buy,
            };
            let mut bot = NatData {
                coins: RESERVE as u32 + 1_950,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            assert!(bot.upgrade_gear(
                &econ,
                catalog,
                &at("Shopper", 21),
                &mut Rng::new(1),
                Some(&mut market)
            ));
            assert_eq!(asked.len(), usize::from(from_stall), "price {price}");
            let paid = if from_stall { price } else { 1_000 };
            assert_eq!(
                u64::from(bot.coins),
                RESERVE + 1_950 - u64::from(paid) - 100,
                "price {price}"
            );
            assert_eq!(bot.equip[6].id, 110110002);
            // The scroll was used, none is left over.
            assert_eq!(bot.count_of(379021000), 0);
        }
    }

    #[test]
    fn a_bot_and_a_player_get_the_same_result_and_noah_for_the_same_item_scroll_and_roll() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let (econ, catalog) = {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(110110000,3,0)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',100000,?1)",
                [recipe(100000, 10001, 5_000, 100)],
            )
            .unwrap();
            let mut economy = Economy::build(&db, lobby.combat.as_ref().unwrap(), None);
            economy.shops.entry(21).or_default().insert(379021000, 1000);
            (economy, lobby.combat.as_ref().unwrap())
        };
        s.anvil = Some((5001, 0, s.position));
        let request = {
            let mut p = vec![0x5b, 2, 1, 0, 0];
            for (id, pos) in [(110110001u32, 0u8), (379021000, 1)]
                .into_iter()
                .chain(std::iter::repeat_n((0, 255), 8))
            {
                p.extend(u32::to_le_bytes(id));
                p.push(pos);
            }
            p
        };
        let (mut won, mut lost) = (0, 0);
        for k in 0..60u64 {
            {
                let db = lobby.db.lock().unwrap();
                db.execute("DELETE FROM character_inventory", []).unwrap();
                db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,110110001,100,1),('test',0,1,379021000,1,1)",[]).unwrap();
                db.execute("UPDATE character_wallets SET coins=1000000", [])
                    .unwrap();
            }
            let seed = Rng::new(k).next();
            let (bag, coins, _, success) =
                crate::upgrading::attempt_seeded(&lobby, "test", &s, &request, seed).unwrap();
            // Rich enough to take the 50 % risk on the cheap sword
            // (`UPGRADE_GAMBLE_PERCENT`), one attempt's Noah above the reserve.
            let mut bot = NatData {
                coins: RICH_RESERVE as u32 + 1_100,
                ..NatData::default()
            };
            // (The same sword in its hand: the copy is a spare to risk.)
            bot.equip[6] = sword(110110001);
            bot.bag[1] = sword(110110001);
            bot.spares = vec![110110001];
            let twin = Anvil {
                reserve: RICH_RESERVE,
                ..at("Twin", 21)
            };
            assert!(bot.upgrade_gear(&econ, catalog, &twin, &mut Rng::new(k), None));
            // The same roll gives the same item (or the burn) ...
            assert_eq!(bag[0].id, bot.bag[1].id, "roll {k}");
            assert_eq!(bag[0].durability, bot.bag[1].durability, "roll {k}");
            assert_eq!(success == 1, bot.bag[1].id == 110110002);
            // ... and the anvil's Noah is the same; the bot also paid the
            // scroll the player already owned.
            assert_eq!(1_000_000 - coins, 100);
            assert_eq!(u64::from(bot.coins), RICH_RESERVE);
            if success == 1 {
                won += 1;
            } else {
                lost += 1;
            }
        }
        assert!(won > 5 && lost > 5, "won {won}, lost {lost}");
    }

    #[test]
    fn a_mage_buys_the_staff_with_the_best_attack_and_elements_not_the_dearest() {
        let Some((lobby, mut econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            slot: 0,
            name: "Mage".into(),
            race: 3,
            class: 109,
            face: 0,
            hair: 0,
            stats: [60, 60, 255, 255, 60],
        };
        // Staffs a level-80 mage may wield with their attack and element damage.
        let mut staffs: Vec<(u32, i32, [i32; 3])> = Vec::new();
        for base in catalog.base_ids().filter(|id| id % 1000 == 0) {
            for id in base..base + 300 {
                let Some((_, Some(ext))) = catalog.item(id) else {
                    continue;
                };
                if catalog.two_handed(id)
                    && catalog.equip_slot(id, 6)
                    && catalog.eligible(id, &ch, 80).is_ok()
                {
                    staffs.push((
                        id,
                        super::super::natural::power(catalog, id).0,
                        [21, 22, 23].map(|c| integer(ext, c).max(0)),
                    ));
                }
            }
        }
        let worth = |spec: &str, s: &(u32, i32, [i32; 3])| {
            let pref = super::super::builds::GearPref::for_bot(3, 1).with_spec(spec);
            pref.weapon_score(catalog, s.0)
        };
        let pick = staffs.iter().find_map(|a| {
            staffs
                .iter()
                .find(|b| worth("fire", a) > worth("fire", b) && worth("ice", a) < worth("ice", b))
                .map(|b| (a.0, b.0))
        });
        let Some((fire_pick, ice_pick)) = pick else {
            panic!("the catalog has a fire/glacier trade-off");
        };
        // The glacier staff is the dearer one: price alone would choose it.
        econ.shops.entry(21).or_default().insert(fire_pick, 1_000);
        econ.shops.entry(21).or_default().insert(ice_pick, 2_000);
        econ.gear = [fire_pick, ice_pick]
            .map(|id| Offer {
                id,
                low: 1,
                durability: 100,
            })
            .into();
        let bought = |spec: &str| {
            let mut bot = NatData {
                coins: 10_000_000,
                gear: super::super::builds::GearPref::for_bot(3, 1).with_spec(spec),
                ..NatData::default()
            };
            assert!(bot.shop_gear(&econ, catalog, &ch, 80, 21, false));
            // (Bought and worn at once.)
            Some(bot.equip[6].id).filter(|&id| id != 0)
        };
        assert_eq!(bought("fire"), Some(fire_pick));
        assert_eq!(bought("ice"), Some(ice_pick));
    }

    #[test]
    fn a_town_tariff_raises_the_shop_price_and_the_surcharge_is_owed() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let (base, none) = econ.quote(catalog, 21, 379021000).unwrap();
        assert_eq!((base, none), (1_000, 0));
        econ.tariff.lock().unwrap().insert(21, 15);
        let (price, tax) = econ.quote(catalog, 21, 379021000).unwrap();
        assert!(price > base && tax == price - base, "{price} {tax}");
        econ.owe(21, tax);
        assert_eq!(econ.tax.lock().unwrap().get(&21), Some(&tax));
    }

    #[test]
    fn a_risky_upgrade_is_tried_only_when_it_pays_or_the_bot_can_afford_the_loss() {
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let plan = econ
            .upgrades
            .options(catalog, 110110001, econ.anvils.get(&21).unwrap())
            .into_iter()
            .find(|p| p.upgraded == 110110002)
            .unwrap();
        let (now, after) = (
            econ.unit_value(catalog, 110110001),
            econ.unit_value(catalog, 110110002),
        );
        let chance = crate::upgrading::success_chance(plan.rate, false);
        let cost = 1_100;
        let pays = chance * after as f64 >= (now + cost) as f64;
        let poor = NatData {
            coins: 3_000,
            ..NatData::default()
        };
        // (Coins low enough that the loss is more than 10 % of them.)
        assert!((now + cost) * 100 > 3_000 * UPGRADE_GAMBLE_PERCENT);
        assert_eq!(
            poor.worth_the_risk(&econ, catalog, 110110001, &plan, cost),
            pays,
            "a poor bot follows the odds: {chance:.2} x {after} against {now} + {cost}"
        );
        let rich = NatData {
            coins: u32::try_from((now + cost) * 100 / UPGRADE_GAMBLE_PERCENT).unwrap(),
            ..NatData::default()
        };
        assert!(rich.worth_the_risk(&econ, catalog, 110110001, &plan, cost));
        // A long shot never pays for a bot that is not rich.
        let long_shot = crate::upgrading::Plan { rate: 1, ..plan };
        assert!(now > 0, "the sword has a market value");
        assert!(!poor.worth_the_risk(&econ, catalog, 110110001, &long_shot, cost));
        // A certain attempt is always worth its strength.
        let sure = crate::upgrading::Plan {
            rate: 10_000,
            ..plan
        };
        assert!(poor.worth_the_risk(&econ, catalog, 110110001, &sure, u64::MAX / 2));
        // The anvil's real chance: 50 % is a little better than half.
        let half = crate::upgrading::success_chance(5_000, false);
        assert!((0.52..0.53).contains(&half), "{half}");
        assert_eq!(crate::upgrading::success_chance(10_000, false), 1.0);
        let high = crate::upgrading::success_chance(9_000, false);
        assert!((0.94..0.95).contains(&high), "90 % can still fail: {high}");
    }

    #[test]
    fn plus_eight_and_above_is_tried_only_with_an_item_worth_half_its_noah_at_most() {
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        for (item, upgraded) in [
            (110110007u32, 110110008u32),
            (110110008, 110110009),
            (110110009, 110110010),
        ] {
            let mut plan = econ
                .upgrades
                .options(catalog, 110110001, econ.anvils.get(&21).unwrap())
                .remove(0);
            plan.upgraded = upgraded;
            // (Odds so good that only the money rule can refuse it.)
            plan.rate = 9_500;
            let value = econ.high_plus_value(catalog, item);
            let with = |coins: u64| NatData {
                coins: u32::try_from(coins).unwrap(),
                ..NatData::default()
            };
            assert!(value > 0);
            assert!(!with(value * 2 - 2).worth_the_risk(&econ, catalog, item, &plan, 0));
            assert!(with(value * 2).worth_the_risk(&econ, catalog, item, &plan, 0));
        }
    }

    #[test]
    fn cheap_and_useless_gear_leaves_the_inn_for_the_npc() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            race: 1,
            class: 106,
            stats: [255; 5],
            slot: 0,
            name: "Warrior".into(),
            face: 0,
            hair: 0,
        };
        // Craft pads, a magic and a rare item without a wanted
        // bonus; an HP recovery staff, a Bone Cleaver +1 and Chitin pads +5 stay.
        let (pads, cleaver) = (244002286, 136110001);
        let stay = [cleaver, 245002005];
        for id in [pads, 180110124] {
            assert!(econ.npc_gear(catalog, id), "{id}");
        }
        for id in stay {
            assert!(!econ.npc_gear(catalog, id), "{id}");
        }
        // Bone Staffs: one with an element, one with HP recovery.
        let (plain, recovery) = (180550161, 180550201);
        assert!(matches!(catalog.item(recovery), Some((_, Some(e))) if wanted_bonus(e)));
        assert!(!econ.npc_gear(catalog, recovery) && econ.npc_gear(catalog, plain));
        let mut bot = NatData {
            coins: 5_000_000,
            gear: super::super::builds::GearPref::for_bot(1, 1),
            inn: [pads, plain, recovery, cleaver, 245002005]
                .map(sword)
                .to_vec(),
            ..NatData::default()
        };
        bot.equip[6] = sword(136110005);
        bot.dispose(Some(&econ), catalog, &ch, 60);
        let left: Vec<u32> = bot.inn.iter().map(|i| i.id).filter(|&i| i != 0).collect();
        assert_eq!(left, [recovery, cleaver, 245002005]);
        assert!(bot.coins > 5_000_000);
        // Cheap copies of a weapon it upgrades for itself: the best two stay.
        let spear = 150_210_001;
        let mut bot = NatData {
            coins: 5_000_000,
            gear: super::super::builds::GearPref::for_bot(1, 1),
            inn: vec![sword(spear); 5],
            ..NatData::default()
        };
        assert!(econ.npc_gear(catalog, spear));
        bot.equip[6] = sword(spear);
        bot.dispose(Some(&econ), catalog, &ch, 60);
        assert_eq!(
            bot.inn.iter().filter(|i| i.id == spear).count(),
            CHEAP_SPARES
        );
    }

    #[test]
    fn low_class_gear_is_stalled_by_poor_bots_and_at_plus_seven_by_all() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            race: 1,
            class: 106,
            stats: [255; 5],
            slot: 0,
            name: "Warrior".into(),
            face: 0,
            hair: 0,
        };
        // Stiletto +3 (92,000), Spear +3 (23,000) and two Rogue Half Plate
        // Pauldrons (14,000), which a warrior cannot wear.
        let (stiletto, spear, pauldron8, pauldron7) = (110610003, 150210003, 242001008, 242001007);
        assert!(econ.npc_gear(catalog, stiletto) && econ.npc_gear(catalog, spear));
        assert!(!econ.npc_gear(catalog, pauldron8) && !econ.npc_gear(catalog, pauldron7));
        let run = |coins: u32| {
            let mut bot = NatData {
                coins,
                gear: super::super::builds::GearPref::for_bot(1, 1),
                inn: [stiletto, stiletto, stiletto, spear, pauldron8, pauldron7]
                    .map(sword)
                    .to_vec(),
                ..NatData::default()
            };
            bot.equip[6] = sword(111010007);
            bot.equip[8] = sword(111010007);
            bot.dispose(Some(&econ), catalog, &ch, 60);
            let left: Vec<u32> = bot.inn.iter().map(|i| i.id).filter(|&i| i != 0).collect();
            let stall = bot
                .plan_stall(&econ, catalog, &ch, 60, 0, &mut Rng::new(7))
                .unwrap();
            let mut listed: Vec<u32> = stall.prices.iter().map(|p| p.1).collect();
            listed.sort_unstable();
            (left, listed)
        };
        // A rich bot: only the +7 and +8 pieces.
        assert_eq!(
            run(20_000_000),
            (vec![pauldron8, pauldron7], vec![pauldron7, pauldron8])
        );
        // A poor one: its three dearest cheap pieces too.
        assert_eq!(
            run(100_000),
            (
                vec![stiletto, stiletto, stiletto, pauldron8, pauldron7],
                vec![stiletto, stiletto, stiletto, pauldron7, pauldron8]
            )
        );
    }

    #[test]
    fn low_class_gear_costs_gently_more_with_each_plus() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // Rogue Shirt, Spear, Stiletto, Mage Staff; no market list has them.
        for base in [241001000, 150210000, 110610000, 180610000] {
            let price = |plus: u32| econ.unit_value(catalog, base + plus);
            assert_eq!(econ.pool_value(base + 5), 0);
            for plus in 4..=10 {
                assert!(price(plus) > price(plus - 1), "{base} +{plus}");
            }
            let times = |plus| price(plus) as f64 / price(3) as f64;
            assert!((3.0..5.0).contains(&times(7)), "{base}: {}", times(7));
            assert!((6.0..10.0).contains(&times(8)), "{base}: {}", times(8));
        }
        // An elemental Stiletto costs what the plain one of its plus does.
        let (fire, plain) = (110610048, 110610008);
        let ratio = econ.unit_value(catalog, fire) as f64 / econ.unit_value(catalog, plain) as f64;
        assert!((0.8..1.25).contains(&ratio), "{ratio}");
    }

    #[test]
    fn an_archer_wears_plain_chitin_and_keeps_the_bow_it_can_make_better() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            race: 12,
            class: 207,
            stats: [60, 92, 192, 50, 50],
            slot: 0,
            name: "Archer".into(),
            face: 0,
            hair: 0,
        };
        // Worn: a fire Crossbow and craft Full Plate with DEX. Owned: a plain
        // Horn Crossbow +3 (two of them) and Rogue Chitin +5.
        let (fire_bow, horn) = (168110165, 168210003);
        let craft = [(4usize, 244001286), (10, 244002286)];
        let chitin = [245001005, 245002005];
        let mut bot = NatData {
            coins: 5_814_300,
            gear: super::super::builds::GearPref::for_bot(2, 1)
                .with_spec("archer")
                .with_base([60, 60, 70, 50, 50]),
            inn: [horn, horn, chitin[0], chitin[1]].map(sword).to_vec(),
            enchants: econ.enchants(),
            ..NatData::default()
        };
        bot.equip[6] = sword(fire_bow);
        for (slot, id) in craft {
            bot.equip[slot] = sword(id);
        }
        // The Chitin is worn, plain as it is, and the craft pieces do not come back.
        for _ in 0..3 {
            bot.equip_better(catalog, &ch, 49, true);
            bot.retrieve_wearable(catalog, &ch, 49);
        }
        assert_eq!([bot.equip[4].id, bot.equip[10].id], chitin);
        assert_eq!(bot.equip[6].id, fire_bow, "the stronger bow for now");
        // One Horn Crossbow is worked on, only the other is for sale.
        let stall = bot
            .plan_stall(&econ, catalog, &ch, 49, 0, &mut Rng::new(7))
            .unwrap();
        let listed: Vec<u32> = stall.prices.iter().map(|p| p.1).collect();
        assert_eq!(listed, [horn], "neither the Chitin nor the last bow");
        // The anvil's next step on it: a sure element, with the scroll it holds.
        assert!(bot.works_on(catalog, horn));
        let index = bot
            .inn
            .iter()
            .position(|i| i.id == horn)
            .map(Target::Inn)
            .or_else(|| bot.bag.iter().position(|i| i.id == horn).map(Target::Bag))
            .unwrap();
        let free = bot.bag.iter().position(|i| i.id == 0).unwrap();
        bot.bag[free] = sword(379214000);
        let step = bot
            .next_upgrade(&econ, catalog, &at("Archer", 21), index, 2_000_000, &[])
            .expect("a step for the spare bow");
        assert_eq!(upgrading::success_chance(step.plan.rate, false), 1.0);
        assert!(bot.upgrade_score(catalog, step.plan.upgraded) > bot.upgrade_score(catalog, horn));
    }

    #[test]
    fn three_copies_of_an_accessory_make_a_better_one_and_two_are_kept() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            race: 12,
            class: 208,
            stats: [60, 92, 192, 50, 50],
            slot: 0,
            name: "Rogue".into(),
            face: 0,
            hair: 0,
        };
        // Silver Earring: Dexterity, and its +1.
        let (silver, better) = (310_110_102, 310_110_211);
        let step = econ.compound_step(catalog, silver).expect("a recipe");
        assert_eq!((step.upgraded, step.rate), (better, 10_000));
        let price = econ.unit_value(catalog, silver);
        let bot = |spare: usize, coins: u64| {
            let mut bot = NatData {
                coins: u32::try_from(coins.min(2_000_000_000)).unwrap(),
                gear: super::super::builds::GearPref::for_bot(2, 1)
                    .with_base([60, 92, 192, 50, 50]),
                bag: [Item::default(); 28],
                inn: vec![sword(silver); spare],
                enchants: econ.enchants(),
                ..NatData::default()
            };
            bot.equip[0] = sword(silver);
            bot.bag[0] = sword(crate::accessory::COMPOUND_SCROLL);
            bot.plan_compound(&econ, catalog, &ch, 60);
            bot
        };
        // It wears one and has two more: they become one, on its ear.
        let mut three = bot(2, 5_000_000);
        assert_eq!(three.compound, silver);
        assert!(three.needed_soon(catalog, &ch, 60, &sword(silver)));
        assert!(three.compound_copies(&econ, catalog, &at("Rogue", 21), &mut Rng::new(3)));
        assert_eq!(three.equip[0].id, better);
        assert_eq!(three.coins, 5_000_000 - step.coins);
        assert!(three.inn.iter().chain(&three.bag).all(|i| i.id == 0));
        assert_eq!(three.compound, 0);
        // One that lacks a copy buys it only with the Noah for all of it.
        let rich = bot(1, price * 4 + 4_000_000);
        assert_eq!(rich.compound, silver);
        assert!(rich.collects(&econ, catalog, &ch, 60, silver, price));
        assert!(!rich.collects(&econ, catalog, &ch, 60, silver, price * 2));
        assert!(!rich.collects(&econ, catalog, &ch, 60, 310_110_103, 1));
        assert!(!rich.compounds(&econ, catalog, u64::MAX), "two are too few");
        assert_eq!(bot(1, 600_000).compound, 0);
        // Two worn ones are not melted down: a slot would stay empty.
        let mut worn = bot(1, 5_000_000);
        worn.equip[2] = sword(silver);
        assert!(!worn.compounds(&econ, catalog, u64::MAX));
    }

    #[test]
    fn a_worn_piece_is_risked_only_when_the_bot_can_buy_another() {
        let Some((lobby, mut econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        econ.shops.entry(21).or_default().insert(379205000, 100_000);
        let cleaver = 111010003;
        let step = |coins: u32, id: u32| {
            let mut bot = NatData {
                coins,
                gear: super::super::builds::GearPref::for_bot(2, 1),
                bag: [Item::default(); 28],
                ..NatData::default()
            };
            bot.equip[6] = sword(id);
            bot.next_upgrade(
                &econ,
                catalog,
                &at("Rogue", 21),
                Target::Worn(6),
                bot.upgrade_budget(RESERVE),
                &[],
            )
            .map(|s| {
                (
                    s.plan.upgraded,
                    upgrading::success_chance(s.plan.rate, false),
                )
            })
        };
        let stake = econ.high_plus_value(catalog, cleaver) as u32 + 200_000;
        assert!(step(stake * 3, cleaver).is_none_or(|s| s.1 >= 1.0));
        let rich = step(stake * 12, cleaver);
        assert!(rich.is_some_and(|s| s.1 >= WORN_CHANCE), "{rich:?}");
    }

    #[test]
    fn a_similar_spare_climbs_past_the_worn_weapon_while_the_noah_lasts() {
        let Some((lobby, mut econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // The middle class Upgrade Scroll.
        econ.shops.entry(21).or_default().insert(379205000, 100_000);
        // Worn Cleaver +5, spare Cleaver +3: +4 alone does not beat the worn one.
        let (worn, spare) = (111010005, 111010003);
        let mut bot = NatData {
            coins: 5_000_000,
            gear: super::super::builds::GearPref::for_bot(2, 1),
            inn: vec![sword(spare)],
            spares: vec![spare],
            ..NatData::default()
        };
        bot.equip[6] = sword(worn);
        let step = |bot: &NatData| {
            bot.next_upgrade(
                &econ,
                catalog,
                &at("Rogue", 21),
                Target::Inn(0),
                2_000_000,
                &[],
            )
            .map(|s| upgrading::plus_level(catalog, s.plan.upgraded))
        };
        assert_eq!(step(&bot), Some(4));
        // A magic weapon takes no plus: nothing to work on, for the NPC or a stall.
        bot.inn = vec![sword(111010165)];
        bot.spares = vec![111010165];
        assert!(bot.works_on(catalog, 111010005) && !bot.works_on(catalog, 111010165));
        assert!(econ.has_plus_recipe(catalog, 111010005));
        assert!(
            !econ.has_plus_recipe(catalog, 170450004),
            "a shield without a recipe"
        );
    }

    #[test]
    fn shell_armour_is_raised_until_it_is_worn_and_never_left_at_plus_two() {
        let Some((lobby, mut econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // Upgrade Scroll (High Class) and Blessed Upgrade Scroll.
        let (scroll, blessed) = (379016000, 379021000);
        let shop = econ.shops.entry(21).or_default();
        shop.insert(scroll, 204_000);
        shop.insert(blessed, 2_400_000);
        // Also beside a worn piece that has read its stat scroll already.
        let enchants = econ.enchants();
        for (job, chitin, shell) in [
            (1, 205001005, 206001000),
            (1, 205004015, 206004000),
            (2, 245001005, 246001000),
            (2, 245004515, 246004000),
            (3, 265001005, 266001000),
            (3, 265004505, 266004000),
            (4, 285001005, 286001000),
        ] {
            let holds = |coins, plus| {
                let mut bot = NatData {
                    coins,
                    enchants: enchants.clone(),
                    gear: super::super::builds::GearPref::for_bot(job, 1),
                    inn: vec![sword(shell + plus)],
                    spares: vec![shell + plus],
                    ..NatData::default()
                };
                let slot = if chitin / 1000 % 10 == 4 { 12 } else { 4 };
                bot.equip[slot] = sword(chitin);
                bot
            };
            let step = |coins, plus| {
                let bot = holds(coins, plus);
                let budget = bot.upgrade_budget(100_000);
                bot.next_upgrade(&econ, catalog, &at("Bot", 21), Target::Inn(0), budget, &[])
                    .map(|s| (s.plan.upgraded - shell, s.plan.scroll))
            };
            // With the Noah it goes on, +3 a sure step for a rich bot, until it is worn.
            let bot = holds(0, 0);
            let worn = (1..8)
                .find(|plus| bot.takes_over(catalog, shell + plus, chitin))
                .unwrap();
            assert!((3..=5).contains(&worn), "job {job}: +{worn}");
            for plus in 1..worn {
                let next = step(15_000_000, plus).map(|s| s.0);
                assert_eq!(next, Some(plus + 1), "job {job}");
            }
            assert_eq!(step(15_000_000, 2).unwrap().1, blessed);
            // One that beats what it wears is not risked any more.
            assert_eq!(step(15_000_000, worn), None, "job {job}");
            // Without the Noah for the whole road not even the sure +2 is made.
            assert_eq!(step(500_000, 1), None, "job {job}");
        }
        // A piece for the stall: no +2 either when the road to +4 does not pay.
        let mut bot = NatData {
            coins: 15_000_000,
            gear: super::super::builds::GearPref::for_bot(1, 1),
            ..NatData::default()
        };
        bot.bag[0] = sword(246001001);
        let step = bot.next_upgrade(
            &econ,
            catalog,
            &at("Bot", 21),
            Target::Bag(0),
            6_000_000,
            &[],
        );
        println!(
            "stock {:?}",
            step.as_ref().map(|s| (s.plan.upgraded, s.cost))
        );
        assert!(step.is_none());
    }

    #[test]
    fn a_mage_raises_an_erenion_until_it_beats_its_staff() {
        let Some((lobby, mut econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // Elemental Scroll (High Class) and Blessed Upgrade Scroll.
        let shop = econ.shops.entry(21).or_default();
        shop.insert(379020000, 240_000);
        shop.insert(379021000, 2_400_000);
        let ch = Character {
            race: 1,
            class: 110,
            stats: [255; 5],
            slot: 0,
            name: "Mage".into(),
            face: 0,
            hair: 0,
        };
        let (wreath, staff) = (189101106, 180110508);
        let mut bot = NatData {
            coins: 20_000_000,
            gear: super::super::builds::GearPref::for_bot(3, 1).with_spec("fire"),
            ..NatData::default()
        };
        bot.equip[6] = sword(staff);
        bot.bag[0] = sword(wreath);
        bot.equip_better(catalog, &ch, 60, false);
        assert_eq!(bot.equip[6].id, staff, "a +0 Wreath of Erenion is weaker");
        // It is not for sale.
        let stall = bot
            .clone()
            .plan_stall(&econ, catalog, &ch, 60, 0, &mut Rng::new(7));
        assert!(stall.is_none_or(|s| s.prices.iter().all(|p| p.1 != wreath)));
        // Every step to +3 is a sure one; there it is stronger, and worn.
        for plus in 1..=3 {
            let step = bot
                .next_upgrade(
                    &econ,
                    catalog,
                    &at("Mage", 21),
                    Target::Bag(0),
                    9_000_000,
                    &[],
                )
                .unwrap_or_else(|| panic!("a step to +{plus}"));
            assert_eq!(upgrading::success_chance(step.plan.rate, false), 1.0);
            assert_eq!(upgrading::plus_level(catalog, step.plan.upgraded), plus);
            bot.bag[0].id = step.plan.upgraded;
            bot.spares = vec![step.plan.upgraded];
        }
        bot.equip_better(catalog, &ch, 60, false);
        assert_eq!(bot.equip[6].id, 189101303);
    }

    #[test]
    fn a_dear_magic_weapon_with_an_element_is_for_a_stall() {
        let Some((lobby, econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // Cleaver with fire (millions); Crossbow with fire (cheap).
        assert!(!econ.npc_gear(catalog, 111010165));
        assert!(econ.npc_gear(catalog, 168110165));
    }

    #[test]
    fn a_bot_upgrades_gear_it_cannot_wear_to_sell_it_when_the_odds_pay() {
        let Some((lobby, mut econ)) = shipped() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // The Blessed and the middle class Upgrade Scroll at their NPC price.
        for scroll in [379021000, 379205000] {
            let price = merchant_bot::npc_unit_price(catalog, scroll).unwrap();
            println!("scroll {scroll}: {price}");
            econ.shops.entry(21).or_default().insert(scroll, price);
        }
        let anvil = |stock| Anvil {
            level: 60,
            stock,
            ..at("Dealer", 21)
        };
        let with = |id| {
            let mut bot = NatData {
                coins: 20_000_000,
                ..NatData::default()
            };
            bot.bag[0] = sword(id);
            bot
        };
        // A Shard, a Cleaver and Chitin Shell at +3, +4 and +5: the next plus pays.
        for base in [111210000, 111010000, 206001000] {
            let mut higher = 0;
            for plus in [3, 4, 5] {
                for seed in 0..12 {
                    let mut bot = with(base + plus);
                    assert!(
                        bot.upgrade_gear(&econ, catalog, &anvil(true), &mut Rng::new(seed), None),
                        "{base} +{plus}"
                    );
                    assert!(bot.coins >= 11_000_000, "within its 45 %");
                    let id = bot.bag[0].id;
                    assert!(id == 0 || id > base + plus, "{id}");
                    higher += u32::from(id != 0);
                }
                // Never the reason for a trip to the anvil.
                assert!(!with(base + plus).upgrade_wanted(&econ, catalog, &anvil(false)));
            }
            assert!(higher > 0, "{base}");
        }
        // No gain at +1: the scroll costs more than +2 adds.
        assert!(!with(111210001).upgrade_wanted(&econ, catalog, &anvil(true)));
    }

    #[test]
    fn quest_armour_gives_way_to_chitin_and_goes_to_the_npc_and_a_bonus_counts() {
        let Some((lobby, _)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let econ = {
            let db = lobby.db.lock().unwrap();
            let rules: serde_json::Value =
                serde_json::from_str(include_str!("../../../data/merchant-bots.json")).unwrap();
            for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
                    rusqlite::params![index, rule.to_string()],
                )
                .unwrap();
            }
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(205001000,3,13)",
                [],
            )
            .unwrap();
            // Chitin +5 takes a STR +8 bonus with a scroll, without risk.
            let mut row: serde_json::Value =
                serde_json::from_str(&recipe(200428, 1005, 10_000, 0)).unwrap();
            row["nReqItem1"] = 379017000.into();
            row["nGiveItem"] = 10.into();
            db.execute(
                "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',200428,?1)",
                [row.to_string()],
            )
            .unwrap();
            let mut econ = Economy::build(&db, catalog, None);
            econ.shops.entry(21).or_default().insert(379017000, 240_000);
            econ
        };
        let one = |id| Item {
            id,
            durability: 1,
            count: 1,
            flag: 0,
        };
        let (destruction, chitin, bonus) = (203011003, 205001005, 205001015);
        let ch = Character {
            race: 1,
            class: 106,
            stats: [255; 5],
            slot: 0,
            name: "Warrior".into(),
            face: 0,
            hair: 0,
        };
        let slot = (0..14).find(|&s| catalog.equip_slot(chitin, s)).unwrap();
        let wearing = |id| {
            let mut nat = NatData {
                coins: 5_000_000,
                gear: super::super::builds::GearPref::for_bot(1, 1),
                ..NatData::default()
            };
            nat.equip[slot] = one(id);
            nat
        };
        // Chitin beats the quest armour, which only an NPC takes; the version
        // made by the quest itself stays ordinary gear.
        assert!(
            wearing(destruction)
                .better_slot(catalog, chitin, &ch, 60)
                .is_some()
        );
        assert!(
            wearing(chitin)
                .better_slot(catalog, destruction, &ch, 60)
                .is_none()
        );
        assert!(npc_direct(catalog, destruction) && !npc_direct(catalog, chitin));
        assert!(!npc_direct(catalog, 203011337));
        // So does white +0 gear, which no anvil takes; +1 is worth trading.
        assert!(npc_direct(catalog, 120910000) && !npc_direct(catalog, 120910001));
        let anvils = econ.anvils.get(&21).unwrap();
        assert!(econ.upgrades.options(catalog, 120910000, anvils).is_empty());
        // The bonus never makes a piece cheaper than the plain one.
        assert_eq!(
            econ.unit_value(catalog, bonus),
            econ.unit_value(catalog, chitin)
        );
        // A weapon with an element or a stat costs what the plain one costs, on
        // the market's list or not.
        for (variant, plain) in [
            (120510045, 120510005),
            (120510015, 120510005),
            (110110044, 110110004),
        ] {
            let price = |id| {
                let market = econ.market().unwrap();
                market.price_item(catalog, id, &mut Rng::new(7))
            };
            assert!(price(plain).is_some());
            assert_eq!(price(variant), price(plain), "{variant}");
        }
        // Weapons take elements, never stats; armour takes stats.
        assert!(stat_bonus_on_weapon(catalog, 120510005, 120510015));
        assert!(!stat_bonus_on_weapon(catalog, 120510005, 120510045));
        assert!(!stat_bonus_on_weapon(catalog, 120510015, 120510016));
        assert!(!stat_bonus_on_weapon(catalog, chitin, bonus));
        // A quest piece that cannot be upgraded stays in the inn as a backup and
        // is worn again when the better one is gone; the lesser of two goes.
        econ.note_quest_gear(catalog, [205001289, 204001285].into_iter());
        let mut nat = wearing(bonus);
        nat.bag[0] = one(205001289);
        nat.bag[1] = one(204001285);
        assert!(nat.keeps_backup(&econ, catalog, &ch, 60, &one(205001289)));
        assert!(!nat.keeps_backup(&econ, catalog, &ch, 60, &one(204001285)));
        assert!(!nat.keeps_backup(&econ, catalog, &ch, 60, &one(chitin)));
        nat.dispose(Some(&econ), catalog, &ch, 60);
        assert!(nat.inn.iter().any(|i| i.id == 205001289));
        let listed = nat.plan_stall(&econ, catalog, &ch, 60, 1, &mut Rng::new(1));
        assert!(
            nat.inn.iter().any(|i| i.id == 205001289),
            "{}",
            listed.is_some()
        );
        // What the NPC takes is sold at once, also when it was just taken off.
        let mut off = wearing(bonus);
        off.bag[0] = one(destruction);
        off.bag[1] = one(120910000);
        off.replaced = vec![destruction, 120910000];
        off.dispose(Some(&econ), catalog, &ch, 60);
        assert!(off.bag.iter().chain(off.inn.iter()).all(|i| i.id == 0));
        assert!(off.coins > 5_000_000);
        // Out of the inn too, without a stall; what can be upgraded stays there.
        let mut inn = wearing(bonus);
        inn.inn = vec![one(destruction), one(chitin)];
        assert!(inn.dispose(Some(&econ), catalog, &ch, 60));
        let left: Vec<u32> = inn.inn.iter().map(|i| i.id).filter(|&i| i != 0).collect();
        assert_eq!(left, [chitin]);
        nat.equip[slot] = Item::default();
        nat.retrieve_wearable(catalog, &ch, 60);
        nat.equip_better(catalog, &ch, 60, false);
        assert_eq!(nat.equip[slot].id, 205001289);
        // Plain chitin +5 is no better than the unique +0 one worn, but it is with
        // its bonus: kept for the anvil when the scroll can be paid.
        let nat = wearing(205001289);
        assert!(nat.better_slot(catalog, chitin, &ch, 60).is_none());
        assert!(nat.better_altered(&econ, catalog, &ch, 60, chitin, 240_000));
        assert!(!nat.better_altered(&econ, catalog, &ch, 60, chitin, 239_999));
        assert!(!wearing(bonus).better_altered(&econ, catalog, &ch, 60, chitin, 240_000));
        // A quest that pays it is a gear quest for the same bot.
        let pays = quests::Def {
            flag: 857,
            npc: 1,
            zone: 1,
            level: 43,
            exp: 0,
            class: 0,
            nation: 0,
            exchange: 1,
            kills: vec![(vec![1], 30)],
            items: Vec::new(),
            noah: 0,
            kind: 0,
            rewards: vec![(chitin, 1)],
            repeatable: false,
        };
        assert!(nat.gear_quest(Some(&econ), catalog, &ch, 60, &pays));
        assert!(!nat.gear_quest(None, catalog, &ch, 60, &pays));
        assert!(!wearing(bonus).gear_quest(Some(&econ), catalog, &ch, 60, &pays));
    }

    #[test]
    fn one_bot_in_five_dares_plus_eight_and_never_more_or_at_poor_odds() {
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let dared = |upgraded: u32, rate: u32| {
            let mut plan = econ
                .upgrades
                .options(catalog, 110110001, econ.anvils.get(&21).unwrap())
                .remove(0);
            plan.upgraded = upgraded;
            plan.rate = rate;
            (0..1000)
                .filter(|i| dares(catalog, &format!("Bot{i}"), 110110007, &plan))
                .count()
        };
        let few = dared(110110008, 7_000);
        assert!((120..=280).contains(&few), "{few}");
        assert_eq!(dared(110110009, 7_000), 0);
        assert_eq!(dared(110110008, 500), 0);
    }

    #[test]
    fn a_failed_upgrade_destroys_the_item_and_the_rate_is_the_players() {
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let (mut won, mut lost) = (0, 0);
        // A bot rich enough to risk the cheap sword (`UPGRADE_GAMBLE_PERCENT`)
        // with a large reserve, so that one attempt is all it may pay.
        let reserve = 100_000;
        let anvil = Anvil {
            reserve,
            ..at("Burn", 21)
        };
        for seed in 0..60 {
            let mut bot = NatData {
                coins: reserve as u32 + 1_100,
                ..NatData::default()
            };
            // (The same sword in its hand: the copy is a spare to risk.)
            bot.equip[6] = sword(110110001);
            bot.bag[1] = sword(110110001);
            bot.spares = vec![110110001];
            bot.upgrade_gear(&econ, catalog, &anvil, &mut Rng::new(seed), None);
            // One attempt only (the dearer +3 recipe is not affordable).
            match bot.bag[1].id {
                110110002 => won += 1,
                0 => lost += 1,
                other => panic!("unexpected item {other}"),
            }
            assert_eq!(u64::from(bot.coins), reserve, "scroll and Noah are spent");
        }
        assert!(won > 5 && lost > 5, "won {won}, lost {lost}");
        // The roll is the anvil's: a 40 % recipe wins 25-50 % of the time.
        let wins = (0..2_000u64)
            .filter(|n| crate::upgrading::succeeds(4_000, false, &mut (n * 7919 + 13)))
            .count();
        assert!((500..=1_000).contains(&wins), "{wins}");
    }

    #[test]
    fn a_mage_gets_the_master_2_scroll_once_and_never_sells_stores_or_stalls_it_or_the_stones() {
        let Some((lobby, econ)) = setup(10_000) else {
            panic!("the original assets are missing")
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let ch = Character {
            slot: 0,
            name: "Mage".into(),
            race: 3,
            class: 110,
            face: 0,
            hair: 0,
            stats: [60, 60, 255, 255, 60],
        };
        let mut bot = NatData::default();
        bot.bag[0] = Item {
            id: MAGE_STONE,
            durability: 1,
            count: 30,
            flag: 0,
        };
        assert!(!bot.grant_master_scroll(catalog, 3, 61), "level 62 first");
        assert!(!bot.grant_master_scroll(catalog, 1, 70), "mages only");
        assert!(bot.grant_master_scroll(catalog, 3, 62));
        assert!(!bot.grant_master_scroll(catalog, 3, 62), "once");
        assert_eq!(bot.count_of(MASTER_SCROLL), 1);
        // Sold, stored, stalled and traded: none of them touch the two.
        bot.coins = 1_000;
        let book =
            support::Book::load(&crate::skills::Catalog::load(&reko_common::game_dir()).unwrap());
        bot.dispose_with(Some(&econ), catalog, &ch, 70, &HashMap::new());
        bot.tidy_supplies(catalog, &book);
        bot.plan_stall(&econ, catalog, &ch, 70, 0, &mut Rng::new(3));
        assert_eq!(bot.count_of(MASTER_SCROLL), 1);
        assert_eq!(bot.count_of(MAGE_STONE), 30);
        assert!(bot.inn.iter().all(|i| i.id == 0) && bot.stall.is_none());
        assert!(is_supply(MASTER_SCROLL) && is_supply(MAGE_STONE));
        // A full bag waits: the scroll comes when a slot is free.
        let mut full = NatData::default();
        for (n, slot) in full.bag.iter_mut().enumerate() {
            *slot = Item {
                id: 110_110_001 + n as u32,
                durability: 1,
                count: 1,
                flag: 0,
            };
        }
        assert!(!full.grant_master_scroll(catalog, 3, 80));
        full.bag[5] = Item::default();
        assert!(full.grant_master_scroll(catalog, 3, 80));
    }

    #[test]
    fn a_mage_buys_stones_below_half_of_the_target_only_with_the_skill_and_the_scroll() {
        let Some((lobby, mut econ)) = setup(10_000) else {
            panic!("the original assets are missing")
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let spells = crate::skills::Catalog::load(&reko_common::game_dir()).unwrap();
        let book = support::Book::load(&spells);
        econ.shops.entry(21).or_default().insert(MAGE_STONE, 520);
        assert!(stack_limit(catalog, MAGE_STONE) >= STONE_TARGET as u16);
        let pool = |stones| Pool {
            job: 3,
            archer: false,
            hp: 1_500.0,
            mp: 3_000.0,
            level: 62,
            up: [0, 0],
            stones,
        };
        let wants = |bot: &NatData, pool: &Pool, econ: &Economy| {
            bot.supply_wants(econ, &book, pool, 21)
                .into_iter()
                .find(|w| w.0 == MAGE_STONE)
        };
        let mut bot = NatData {
            coins: 1_000_000,
            ..NatData::default()
        };
        assert_eq!(wants(&bot, &pool(true), &econ), None, "no scroll yet");
        bot.bag[0] = Item {
            id: MASTER_SCROLL,
            durability: 1,
            count: 1,
            flag: 0,
        };
        assert_eq!(wants(&bot, &pool(true), &econ), Some((MAGE_STONE, 40, 0)));
        assert_eq!(wants(&bot, &pool(false), &econ), None, "skill not opened");
        assert!(
            bot.missing_supplies(&econ, &book, &pool(true), 21)
                .contains(&MAGE_STONE)
        );
        bot.bag[1] = Item {
            id: MAGE_STONE,
            durability: 1,
            count: 20,
            flag: 0,
        };
        assert_eq!(wants(&bot, &pool(true), &econ), None, "half is enough");
        bot.bag[1].count = 19;
        assert_eq!(wants(&bot, &pool(true), &econ), Some((MAGE_STONE, 40, 19)));
        // Transformation Scrolls: from the level of the parties that need them,
        // for a tenth of its Noah at most.
        econ.shops.entry(21).or_default().insert(DISGUISE, 400_000);
        for (level, coins, target) in [
            (59, 100_000_000, None),
            (60, 3_900_000, None),
            (60, 4_000_000, Some(1)),
            (60, 100_000_000, Some(2)),
        ] {
            bot.coins = coins;
            let pool = Pool {
                level,
                ..pool(true)
            };
            let want = bot.supply_wants(&econ, &book, &pool, 21);
            let want = want.into_iter().find(|w| w.0 == DISGUISE);
            assert_eq!(want.map(|w| w.1), target, "{level} {coins}");
        }
        econ.shops.entry(21).or_default().remove(&MAGE_STONE);
        assert_eq!(
            wants(&bot, &pool(true), &econ),
            None,
            "the shop does not sell it"
        );
    }
}
