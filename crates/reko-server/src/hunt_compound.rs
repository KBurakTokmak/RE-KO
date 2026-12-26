//! Natural bots compound accessories as players do (`accessory.rs`): three
//! identical ones and a scroll make one a plus higher. A bot collects copies of
//! one accessory whose next plus it would wear, from its loot and from stalls,
//! and keeps them until it has three. Only steps that cannot fail are done with
//! what it wears.

use super::economy::{Anvil, Economy};
use super::natural::{AnvilResult, NatData};
use super::*;
use crate::accessory::{COMPOUND_SCROLL, Step};
use crate::starter::Item;
use crate::upgrading;

/// Three make one.
const COPIES: usize = 3;
/// A copy is bought up to this share of its market value (percent).
const FAIR_PERCENT: u64 = 125;

impl NatData {
    /// Copies it can give away: one it wears at most, since two worn ones would
    /// leave a slot empty.
    fn copies(&self, id: u32) -> usize {
        let spare = self
            .bag
            .iter()
            .chain(self.inn.iter())
            .filter(|i| i.id == id && i.count == 1 && !i.sealed())
            .count();
        spare + usize::from(self.equip.iter().any(|i| i.id == id && !i.sealed()))
    }

    /// The next plus of an accessory, if that is one it would wear, is certain
    /// to work and what the anvil takes for it (with the scroll).
    fn next_copy(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> Option<(Step, u64)> {
        let step = econ.compound_step(catalog, id)?;
        if step.rate < 10_000 || catalog.eligible(step.upgraded, character, level).is_err() {
            return None;
        }
        let gain = self.upgrade_score(catalog, step.upgraded) > self.upgrade_score(catalog, id);
        if !gain
            || self
                .better_slot(catalog, step.upgraded, character, level)
                .is_none()
        {
            return None;
        }
        let scroll = if self.owns_scroll(COMPOUND_SCROLL) {
            0
        } else {
            econ.compound_scroll(catalog)?.0
        };
        Some((step, scroll + u64::from(step.coins)))
    }

    /// Picks the accessory it collects: the one it has most copies of, then the
    /// one that gains most. It must be able to pay for the missing ones.
    pub(super) fn plan_compound(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) {
        let budget = u64::from(self.coins) * economy::UPGRADE_PERCENT / 100;
        let mut ids: Vec<u32> = self
            .equip
            .iter()
            .chain(self.bag.iter())
            .chain(self.inn.iter())
            .map(|i| i.id)
            .filter(|&id| econ.compound_step(catalog, id).is_some())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let best = ids
            .into_iter()
            .filter_map(|id| {
                let (step, cost) = self.next_copy(econ, catalog, character, level, id)?;
                let missing = COPIES.saturating_sub(self.copies(id)) as u64;
                let price = econ.unit_value(catalog, id);
                (missing * price + cost <= budget).then(|| {
                    let gain = self.upgrade_score(catalog, step.upgraded)
                        - self.upgrade_score(catalog, id);
                    (std::cmp::Reverse(missing), gain, id)
                })
            })
            .max();
        self.compound = best.map_or(0, |b| b.2);
    }

    /// Whether it buys this listing as a copy of what it collects.
    pub(super) fn collects(
        &self,
        econ: &Economy,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
        price: u64,
    ) -> bool {
        if id == 0 || id != self.compound {
            return false;
        }
        let missing = COPIES.saturating_sub(self.copies(id)) as u64;
        missing > 0
            && price * 100 <= econ.unit_value(catalog, id) * FAIR_PERCENT
            && self
                .next_copy(econ, catalog, character, level, id)
                .is_some_and(|(_, cost)| {
                    missing * price + cost <= u64::from(self.coins) * economy::UPGRADE_PERCENT / 100
                })
    }

    /// Whether it has three copies and the Noah to compound them now.
    pub(super) fn compounds(&self, econ: &Economy, catalog: &Catalog, budget: u64) -> bool {
        self.compound != 0
            && self.copies(self.compound) >= COPIES
            && econ
                .compound_step(catalog, self.compound)
                .is_some_and(|step| {
                    let scroll = if self.owns_scroll(COMPOUND_SCROLL) {
                        Some(0)
                    } else {
                        econ.compound_scroll(catalog).map(|q| q.0)
                    };
                    scroll.is_some_and(|s| s + u64::from(step.coins) <= budget)
                })
    }

    /// Compounds the three at the anvil, by the player's rule and price.
    pub(super) fn compound_copies(
        &mut self,
        econ: &Economy,
        catalog: &Catalog,
        at: &Anvil,
        rng: &mut Rng,
    ) -> bool {
        let id = self.compound;
        if !self.compounds(econ, catalog, self.upgrade_budget(at.reserve)) {
            return false;
        }
        let Some(step) = econ.compound_step(catalog, id) else {
            return false;
        };
        let Some((row, Some(ext))) = catalog.item(step.upgraded) else {
            return false;
        };
        let (scroll, tax, source) = if self.owns_scroll(COMPOUND_SCROLL) {
            self.use_scroll(COMPOUND_SCROLL);
            (0, 0, "carried")
        } else {
            let Some((price, tax)) = econ.compound_scroll(catalog) else {
                return false;
            };
            (price, tax, "shop")
        };
        let cost = scroll + u64::from(step.coins);
        self.pay(econ, at.zone, cost, tax);
        let won = rng.range(0, 9_999) < u64::from(step.rate);
        let made = Item {
            id: step.upgraded,
            durability: upgrading::upgraded_durability(row, ext),
            count: 1,
            flag: 0,
        };
        // The spare ones first, then the worn one, whose place the new one takes.
        let mut left = COPIES;
        let mut place = won.then_some(made);
        let gone = |i: &Item| i.id == id && i.count == 1 && !i.sealed();
        if let Some(worn) = self.equip.iter_mut().find(|i| gone(i)) {
            *worn = place.take().unwrap_or_default();
            left -= 1;
        }
        for item in self.bag.iter_mut().filter(|i| gone(i)).take(left) {
            *item = place.take().unwrap_or_default();
            left -= 1;
        }
        for item in self.inn.iter_mut().filter(|i| gone(i)).take(left) {
            *item = place.take().unwrap_or_default();
            self.inn_dirty = true;
        }
        self.items_dirty = true;
        self.compound = 0;
        tracing::info!(
            target: "reko_server::hunt_bot",
            bot = at.name,
            origin = id,
            upgraded = step.upgraded,
            won,
            cost,
            "natural bot compounded accessories"
        );
        self.anvil_results.push(AnvilResult {
            origin: id,
            target: step.upgraded,
            ok: won,
            scroll: COMPOUND_SCROLL,
            cost: u32::try_from(cost).unwrap_or(u32::MAX),
            source: source.to_owned(),
        });
        true
    }
}
