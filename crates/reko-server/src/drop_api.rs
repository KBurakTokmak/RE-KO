//! Public surface for the read-only drop-rate tool (`drop-tool/`).
//!
//! The tool reports the chances of the server's loot rules, so it reuses the
//! server's own generator tables, coin formula and slot probability instead of
//! copying them. Nothing here is used by the running server.

use crate::{loot, loot_generation::Generator, zone_rules};
use rusqlite::Connection;

/// Table values of drop slots are chances out of this many.
pub const CHANCE_SCALE: u32 = 10000;
/// Slots below this number may produce generated items or item groups.
pub const PROCEDURAL_SLOTS: u8 = 2;
/// Items per procedural item group; any other size is ignored by the server.
pub const GROUP_SIZE: usize = 30;

/// The procedural item generator with the save's `MAKE_*` tables.
pub struct LootGenerator(Generator);

impl LootGenerator {
    pub fn load(db: &Connection) -> anyhow::Result<Self> {
        Ok(Self(Generator::load(db)?))
    }

    /// Every item number the generator can return for `group` (the item
    /// column of the drop rule, below 100), monster level and killer nation
    /// (1 Karus, 2 El Morad), with its probability. Item numbers that the
    /// client lacks are still included; the caller filters them.
    pub fn distribution(&self, group: u32, level: u8, nation: u8) -> Vec<(u32, f64)> {
        self.0.distribution(group, level, nation)
    }

    /// One generated item (tests compare it with [`Self::distribution`]).
    pub fn generate(&self, group: u32, level: u8, nation: u8, seed: &mut u64) -> u32 {
        self.0.generate(group, level, nation, seed)
    }
}

/// Probability that a slot with this table value fires.
pub fn slot_probability(chance: u16) -> f64 {
    loot::slot_probability(chance)
}

/// Smallest and largest coin amount a kill of a monster with this base coin
/// value can produce (the server rolls 70..=100 percent of the base).
pub fn coin_range(base: u32) -> (u16, u16) {
    // The 32,000 cap means the amount does not always grow with the percent.
    let amounts = (70..=100).map(|percent| loot::coin_amount(base, percent));
    (
        amounts.clone().min().unwrap_or(0),
        amounts.max().unwrap_or(0),
    )
}

/// Zone name from the server's zone rules.
pub fn zone_name(zone: u8) -> String {
    let rule = zone_rules::rule(zone);
    if rule.zone == zone {
        rule.name.to_owned()
    } else {
        format!("Zone {zone}")
    }
}
