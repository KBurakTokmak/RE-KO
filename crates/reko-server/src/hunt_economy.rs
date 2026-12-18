//! Natural bots' economy (part of `hunt_bot`; seeded hunters never use it).
//!
//! A natural bot lives on what it earns. In a town visit (arrival, or on the
//! way out) it, in this order: takes wearable items out of its inn, sells to
//! an NPC what it does not need (or keeps what is worth trading, by its net
//! worth), buys potions and arrows as real items, buys a better piece of gear
//! an NPC shop sells, and in Moradon spends part of its Noah on upgrade
//! scrolls. When its play time ends it may stand in town as a merchant
//! instead of vanishing. While it is in town it also browses the stalls of
//! players and other bots.
//!
//! Prices are the real NPC prices (unit price of the item row times the
//! extension factor; the zone tariff and the shop's durability on a bought
//! piece are not simulated, see `docs/re/social.md`). Stall prices come from
//! the merchant bots' own price rules (`Market::price_item`).
use super::natural::{INN_SLOTS, MAX_COINS, NatData, StallRec};
use super::*;
use crate::combat::integer;
use crate::merchant;
use crate::merchant_bot::{self, Market, ShopRules};
use crate::starter::Item;
use crate::upgrading;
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
/// Largest share of its Noah one upgrade attempt sequence may spend.
pub(super) const UPGRADE_PERCENT: u64 = 45;
/// Upgrades only at or above this success chance (of 10,000) ...
const UPGRADE_MIN_RATE: u32 = 4000;
/// ... and only up to this plus level.
const UPGRADE_MAX_PLUS: u32 = 7;
/// Potions and arrows a bot tries to carry.
const HP_TARGET: u32 = 15;
const MP_TARGET: u32 = 10;
const ARROW_TARGET: u32 = 300;
/// Potions an hour of fighting uses off-screen (HP, MP) and arrows an hour.
pub(super) const BURN_PER_HOUR: [f64; 3] = [5.0, 3.0, 150.0];
/// Out of potions (or arrows) the death risk of unwatched hunting grows by this factor.
pub(super) const UNSUPPLIED_RISK: f64 = 1.6;
/// A bot out of supplies judges a spot's danger by this share of the usual limit.
pub(super) const UNSUPPLIED_DANGER: f64 = 0.6;
/// Minutes between two supply trips of one bot.
pub(super) const RESTOCK_MINUTES: u64 = 20;
/// Share of the bots that stop playing and have something to sell that stand
/// as merchants (percent) and the minutes they stand.
pub(super) const MERCHANT_PERCENT: u64 = 60;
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

/// Potions and arrows are supplies: they are carried, never sold or listed.
pub(super) fn is_supply(id: u32) -> bool {
    matches!(id / 1_000_000, POTION_FAMILY | ARROW_FAMILY)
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
    /// Per town zone: what its shops sell (the selling groups of the loaded
    /// merchants, by the rules of `shops::trade`) with the unit price.
    shops: HashMap<u8, HashMap<u32, u64>>,
    gear: Vec<Offer>,
    /// The tariff of each town zone (refreshed by the tick) and the surcharge
    /// bots owe the treasury (paid by the tick).
    tariff: Mutex<HashMap<u8, u16>>,
    tax: Mutex<HashMap<u8, u64>>,
}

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
        let mut shops: HashMap<u8, HashMap<u32, u64>> = HashMap::new();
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
            let mut sold = false;
            for zone in TOWNS {
                if merchants.is_none() || groups.get(&zone).is_some_and(|g| g.contains(&key)) {
                    shops.entry(zone).or_default().insert(id, unit);
                    sold = true;
                }
            }
            if sold && (0..14).any(|slot| catalog.equip_slot(id, slot)) {
                let low = catalog.level_bound(id).map_or(0, |(low, _)| low);
                gear.push(Offer {
                    id,
                    low,
                    durability: u16::try_from(integer(row, 19) + integer(ext, 12)).unwrap_or(0),
                });
            }
        }
        Self {
            market: Market::load(db, catalog).ok().flatten(),
            upgrades: upgrading::Book::load(db).unwrap_or_default(),
            shops,
            gear,
            tariff: Mutex::new(HashMap::new()),
            tax: Mutex::new(HashMap::new()),
        }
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

    /// Takes `n` of an item from the bag (all of it or nothing).
    pub(crate) fn take_item(&mut self, id: u32, n: u16) -> bool {
        self.take_where(n, |i| i.id == id)
    }

    /// Takes `n` arrows (any arrow item), all or nothing.
    pub(super) fn take_arrows(&mut self, n: u16) -> bool {
        self.take_where(n, |i| i.id / 1_000_000 == ARROW_FAMILY)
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
        let value = stack_value(econ, catalog, item);
        econ.is_some_and(|e| e.market.is_some())
            && value >= TRADE_MIN_VALUE
            && value.saturating_mul(100) >= net_worth.saturating_mul(TRADE_NET_WORTH_PERCENT)
            && crate::trade::tradable(catalog, item.id).is_ok()
            && value > npc_payout(catalog, item)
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
    pub(crate) fn dispose(
        &mut self,
        econ: Option<&Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) -> bool {
        let mut sold = false;
        let worth = self.net_worth(econ, catalog);
        for index in 0..self.bag.len() {
            let item = self.bag[index];
            if item.id == 0 || item.sealed() || is_supply(item.id) {
                continue;
            }
            if catalog.item(item.id).is_none_or(|(_, ext)| ext.is_none())
                || self.needed_soon(catalog, character, level, &item)
            {
                continue;
            }
            if self.worth_trading(econ, catalog, &item, worth)
                || self.worth_keeping(econ, catalog, &item)
            {
                if self.store(catalog, index) {
                    continue;
                }
                // The inn is full: it stays in the bag for a stall.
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
        sold
    }

    /// A piece an upgrade replaced goes to the inn rather than to an NPC when
    /// it is worth that much and the inn has room to spare.
    fn worth_keeping(&self, econ: Option<&Economy>, catalog: &Catalog, item: &Item) -> bool {
        self.replaced.contains(&item.id)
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

    /// Takes out of the inn what the character may wear now and that beats what it wears.
    fn retrieve_wearable(&mut self, catalog: &Catalog, character: &Character, level: u8) {
        let wanted: Vec<usize> = self
            .inn
            .iter()
            .enumerate()
            .filter(|(_, i)| {
                i.id != 0
                    && !i.sealed()
                    && i.count == 1
                    && self.better_slot(catalog, i.id, character, level).is_some()
            })
            .map(|(slot, _)| slot)
            .collect();
        for slot in wanted {
            self.retrieve(catalog, slot);
        }
    }

    /// Pays `price` (and notes the surcharge in it) for a purchase.
    fn pay(&mut self, econ: &Economy, zone: u8, price: u64, tax: u64) {
        self.coins = self
            .coins
            .saturating_sub(u32::try_from(price).unwrap_or(u32::MAX));
        econ.owe(zone, tax);
    }

    /// Buys potions and arrows at the town's shops (`zone`), at the shop
    /// price with the zone tariff, spending at most a share of its Noah.
    pub(super) fn shop_supplies(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        book: &support::Book,
        brain: &Brain,
    ) {
        let zone = brain.zone;
        let mut budget = u64::from(self.coins) * SUPPLY_PERCENT / 100;
        let archer = brain.job == 2 && brain.spec == "archer";
        let mut wants: Vec<(u32, u32)> = Vec::new();
        for (mp, target) in [(false, HP_TARGET), (true, MP_TARGET)] {
            if mp && brain.job == 1 {
                continue;
            }
            let options = book.potions(mp);
            let pool = if mp {
                f64::from(brain.supplies.max_mana)
            } else {
                f64::from(brain.max_hp)
            };
            // The strongest potion that restores no more than about 60 % of
            // the pool (and is sold), else the weakest that is sold.
            let sold: Vec<_> = options
                .iter()
                .filter(|(item, _)| econ.sells(zone, *item))
                .collect();
            let pick = sold
                .iter()
                .rev()
                .find(|(_, amount)| f64::from(*amount) <= pool * 0.6)
                .or_else(|| sold.first());
            let Some(&&(item, _)) = pick else {
                continue;
            };
            let have: u32 = options.iter().map(|(i, _)| self.count_of(*i)).sum();
            wants.push((item, target.saturating_sub(have)));
        }
        if archer && econ.sells(zone, ARROW) {
            wants.push((ARROW, ARROW_TARGET.saturating_sub(self.arrows())));
        }
        for (item, need) in wants {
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
        // A mage's weapon is ranked by its score (attack plus main element
        // damage) first, then by price.
        let mage = self.gear.job == 3;
        econ.gear
            .iter()
            .filter(|o| o.low <= level)
            .filter_map(|offer| {
                let (price, tax) = econ.quote(catalog, zone, offer.id)?;
                if price > limit {
                    return None;
                }
                let slot = self.better_slot(catalog, offer.id, character, level)?;
                let score = if mage && catalog.equip_slot(offer.id, 6) {
                    self.gear.weapon_score(catalog, offer.id)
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

    /// Spends Noah on upgrade scrolls (bought in `zone`) for the worn items it
    /// will keep using, by the real recipes and success rates: a failed
    /// attempt destroys the item. All attempts of one visit together spend at
    /// most 45 % of the Noah the bot had when the visit's upgrading began.
    pub(super) fn upgrade_gear(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        level: u8,
        zone: u8,
        rng: &mut Rng,
    ) -> bool {
        let mut changed = false;
        let cap = u64::from(self.coins) * UPGRADE_PERCENT / 100;
        let mut spent = 0u64;
        for slot in 0..14 {
            loop {
                let item = self.equip[slot];
                if item.id == 0 || item.sealed() || !self.keeps_using(catalog, level, &item) {
                    break;
                }
                // The most likely upgrade whose cost still fits the cap.
                let plan = econ
                    .upgrades
                    .options(catalog, item.id)
                    .into_iter()
                    .filter_map(|p| {
                        let (scroll, tax) = econ.quote(catalog, zone, p.scroll)?;
                        let cost = scroll + u64::from(p.coins);
                        (p.rate >= UPGRADE_MIN_RATE
                            && p.upgraded % 1000 <= UPGRADE_MAX_PLUS
                            && power_of(catalog, p.upgraded) > power_of(catalog, item.id)
                            && spent + cost <= cap)
                            .then_some((p, cost, tax))
                    })
                    .max_by_key(|(p, _, _)| (p.rate, std::cmp::Reverse(p.scroll)));
                let Some((plan, cost, tax)) = plan else {
                    break;
                };
                if u64::from(self.coins) < cost {
                    break;
                }
                self.pay(econ, zone, cost, tax);
                spent += cost;
                changed = true;
                let mut seed = rng.next();
                if upgrading::succeeds(plan.rate, false, &mut seed) {
                    let Some((row, Some(ext))) = catalog.item(plan.upgraded) else {
                        break;
                    };
                    self.equip[slot] = Item {
                        id: plan.upgraded,
                        durability: u16::try_from(integer(row, 19) + integer(ext, 12))
                            .unwrap_or(item.durability),
                        ..item
                    };
                } else {
                    // The anvil destroys the item.
                    self.equip[slot] = Item::default();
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

    /// Uses potions and arrows an hour of play burns when the bot is not
    /// simulated in detail. Returns whether it lacked something.
    pub(super) fn burn_supplies(
        &mut self,
        book: &support::Book,
        brain_job: u8,
        archer: bool,
        seconds: f64,
    ) -> bool {
        let mut lacking = false;
        for (kind, per_hour) in BURN_PER_HOUR.iter().enumerate() {
            if (kind == 1 && brain_job == 1) || (kind == 2 && !archer) {
                continue;
            }
            self.burn[kind] += per_hour * seconds / 3600.0;
            while self.burn[kind] >= 1.0 {
                self.burn[kind] -= 1.0;
                let taken = if kind == 2 {
                    self.take_arrows(1)
                } else {
                    book.potions(kind == 1)
                        .into_iter()
                        .rev()
                        .any(|(item, _)| self.take_item(item, 1))
                };
                lacking |= !taken;
            }
        }
        lacking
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
        let mut inn: Vec<usize> = (0..self.inn.len())
            .filter(|&s| self.inn[s].id != 0)
            .collect();
        inn.sort_by_key(|&s| std::cmp::Reverse(stack_value(Some(econ), catalog, &self.inn[s])));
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
                || is_supply(item.id)
                || crate::trade::tradable(catalog, item.id).is_err()
                || self.needed_soon(catalog, character, level, item)
                || self
                    .better_slot(catalog, item.id, character, level)
                    .is_some()
            {
                continue;
            }
            let Some(price) = market.price_item(catalog, item.id, rng) else {
                continue;
            };
            let total = u64::from(price) * u64::from(item.count);
            if total <= npc_payout(catalog, item) || total < TRADE_MIN_VALUE.min(worth) {
                continue;
            }
            lines.push((total, slot, price));
        }
        lines.sort_by_key(|l| std::cmp::Reverse(l.0));
        lines.truncate(12);
        if lines.is_empty() {
            return None;
        }
        let [lo, hi] = STALL_MINUTES;
        self.items_dirty = true;
        Some(StallRec {
            until: now + rng.range(lo, hi) * 60_000,
            prices: lines
                .into_iter()
                .map(|(_, slot, price)| (slot, self.bag[slot].id, price))
                .collect(),
        })
    }

    /// The stall lines of the bot: (bag slot, item, unit price) of the
    /// listed slots that still hold the item that was priced.
    pub(super) fn stall_lines(&self) -> Vec<(usize, Item, u32)> {
        self.stall
            .iter()
            .flat_map(|s| s.prices.iter())
            .filter_map(|&(slot, id, price)| {
                let item = *self.bag.get(slot)?;
                (item.id == id && id != 0).then_some((slot, item, price))
            })
            .collect()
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
    let level = brain.level;
    let archer = brain.job == 2 && brain.spec == "archer";
    nat.equip_better(catalog, character, level, archer);
    nat.retrieve_wearable(catalog, character, level);
    // Quests first: finished ones pay, the items the active ones need are kept.
    let quest_xp = quests::visit(config, catalog, brain, &mut nat, character, now);
    let level = brain.level;
    nat.equip_better(catalog, character, level, archer);
    nat.dispose(econ, catalog, character, level);
    if let Some(econ) = econ {
        nat.shop_supplies(econ, catalog, &config.support, brain);
        if nat.shop_gear(econ, catalog, character, level, brain.zone, archer) {
            nat.dispose(Some(econ), catalog, character, level);
        }
        brain.gear_due = None;
        if brain.zone == 21 {
            nat.upgrade_gear(econ, catalog, level, brain.zone, &mut brain.rng);
        }
        // On its way out it may stand as a merchant instead of vanishing. Stalls
        // stand in Moradon only: a bot that wants one outside Moradon travels
        // there first (`Squad::natural_logout`, `stall_trip`), so the stall is
        // planned here, in Moradon, and the others keep their goods.
        if brain.plan == Plan::Logout
            && brain.zone == 21
            && brain.sold_at_exit
            && nat.stall.is_none()
            && (brain.stall_trip || brain.rng.range(1, 100) <= MERCHANT_PERCENT)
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
    if item.count != 1 || item.sealed() || is_supply(item.id) || offer.count != 1 {
        return None;
    }
    if crate::trade::tradable(catalog, item.id).ok()? {
        return None;
    }
    let price = u64::from(offer.price);
    let coins = u64::from(nat.coins);
    if price <= coins * BUY_UPGRADE_PERCENT / 100
        && nat
            .better_slot(catalog, item.id, character, level)
            .is_some()
    {
        return Some(true);
    }
    // Resale only from players and other natural bots: the merchant bots'
    // prices follow the same rules, so nothing there is underpriced.
    let value = econ.unit_value(catalog, item.id);
    (!from_bot
        && price <= coins * BUY_RESALE_PERCENT / 100
        && value.saturating_mul(100) >= price.saturating_mul(RESALE_MARGIN_PERCENT)
        && nat.worth_trading(Some(econ), catalog, &item, worth.max(coins)))
    .then_some(false)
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
            let Some(dest) = nat.bag.iter().position(|i| i.id == 0) else {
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
            let bought = Item {
                count: 1,
                ..offer.item
            };
            if nat.bag[dest].id != 0 || nat.coins < offer.price {
                continue;
            }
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
                }
                Err(error) => {
                    tracing::debug!(%error, name, "natural bot purchase refused");
                }
            }
        }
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
                .map(|(_, o)| (o.x, o.z)),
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
        b.x = x;
        b.z = z;
        b.y = config.height_dm(zone, x, z);
        b.path.clear();
        b.moving = false;
        b.row_dirty = true;
        let position = b.pos();
        // `announce`: viewers that already see it get the record again at the new place.
        hub.place_hunter(id, position, true);
    }

    /// Opens the stalls of bots that just began standing (the tick after
    /// their rows were written, so the rows always hold what is listed), and
    /// ends the stall of a bot whose stall is gone (sold out) or empty.
    pub(super) fn run_stalls(&mut self, config: &Config, hub: &mut Hub, now: u64) {
        for slot in 0..self.brains.len() {
            if self.brains[slot].stall_pick && self.brains[slot].stall_open {
                self.place_stall(config, hub, slot);
            }
            let b = &mut self.brains[slot];
            let Plan::Stall(until) = b.plan else {
                continue;
            };
            if matches!(b.state, State::Away) {
                continue;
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
                if lines.is_empty() {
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
            if now >= until || !hub.stalls.contains_key(&b.id) {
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
        let (lobby, _) = crate::world_service_tests::setup()?;
        let economy = {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(110110000,1,0)",
                [],
            )
            .unwrap();
            for (index, row) in [
                (100000, recipe(100000, 10001, rate, 100)),
                (100001, recipe(100001, 10002, 3000, 100)),
            ] {
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',?1,?2)",
                    rusqlite::params![index, row],
                )
                .unwrap();
            }
            let mut economy = Economy::build(&db, lobby.combat.as_ref()?, None);
            economy.shops.entry(21).or_default().insert(379021000, 1000);
            economy
        };
        Some((lobby, economy))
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
    fn upgrades_spend_at_most_45_percent_and_use_the_real_rate() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let mut rng = Rng::new(3);
        // The attempt costs 1,100 Noah: with 2,000 the limit is 900, no attempt.
        let mut poor = NatData {
            coins: 2_000,
            ..NatData::default()
        };
        poor.equip[6] = sword(110110001);
        assert!(!poor.upgrade_gear(&econ, catalog, 10, 21, &mut rng));
        assert_eq!((poor.equip[6].id, poor.coins), (110110001, 2_000));
        // With 3,000 the limit is 1,350: one certain upgrade, and the +3 recipe
        // (a 30 % chance) is not tried.
        let mut bot = NatData {
            coins: 3_000,
            ..NatData::default()
        };
        bot.equip[6] = sword(110110001);
        assert!(bot.upgrade_gear(&econ, catalog, 10, 21, &mut rng));
        assert_eq!(bot.equip[6].id, 110110002);
        assert_eq!(bot.coins, 3_000 - 1_100);
        // Never an item it only carries, nor one it would not keep using.
        let mut carried = NatData {
            coins: 100_000,
            ..NatData::default()
        };
        carried.bag[0] = sword(110110001);
        assert!(!carried.upgrade_gear(&econ, catalog, 10, 21, &mut rng));
        assert_eq!(carried.coins, 100_000);
    }

    #[test]
    fn a_mage_buys_the_staff_with_the_best_attack_plus_main_element_not_the_dearest() {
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
        let pick = staffs.iter().find_map(|a| {
            staffs
                .iter()
                .find(|b| a.1 + a.2[0] > b.1 + b.2[0] && a.1 + a.2[1] < b.1 + b.2[1])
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
    fn the_upgrade_cap_is_one_budget_for_all_slots_of_a_visit() {
        let Some((lobby, econ)) = setup(10_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // Two upgradable weapons, 3,000 Noah: the limit is 1,350, one attempt
        // costs 1,100, so exactly one of them is upgraded.
        let mut bot = NatData {
            coins: 3_000,
            ..NatData::default()
        };
        bot.equip[6] = sword(110110001);
        bot.equip[8] = sword(110110001);
        assert!(bot.upgrade_gear(&econ, catalog, 10, 21, &mut Rng::new(5)));
        assert!(bot.coins >= 3_000 - 1_350, "spent {}", 3_000 - bot.coins);
        let upgraded = [6, 8]
            .iter()
            .filter(|&&s| bot.equip[s].id == 110110002)
            .count();
        assert_eq!(upgraded, 1);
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
    fn a_failed_upgrade_destroys_the_item_and_the_rate_is_the_players() {
        let Some((lobby, econ)) = setup(5_000) else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let (mut won, mut lost) = (0, 0);
        for seed in 0..60 {
            let mut bot = NatData {
                coins: 1_000_000,
                ..NatData::default()
            };
            bot.equip[6] = sword(110110001);
            bot.upgrade_gear(&econ, catalog, 10, 21, &mut Rng::new(seed));
            // One attempt at most (it has far more Noah than the 45 % cap needs).
            match bot.equip[6].id {
                110110002 => won += 1,
                0 => lost += 1,
                other => panic!("unexpected item {other}"),
            }
            assert_eq!(bot.coins, 1_000_000 - 1_100, "scroll and Noah are spent");
        }
        assert!(won > 5 && lost > 5, "won {won}, lost {lost}");
        // The roll is the anvil's: a 40 % recipe wins 25-50 % of the time.
        let wins = (0..2_000u64)
            .filter(|n| crate::upgrading::succeeds(4_000, false, &mut (n * 7919 + 13)))
            .count();
        assert!((500..=1_000).contains(&wins), "{wins}");
    }
}
