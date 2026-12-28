//! Natural bots at the level cap (owner rule). Experience is of no use to them
//! any more: they go to Ronark Land more often and stay longer, get
//! half of the places in the Border Defence War, Bifrost and the boss hunts (by
//! lot among themselves), hunt where the loot is worth most, and now and then join the
//! party of a lower member of their clan. Their day covers all events.

use super::{Brain, Config, Squad, economy::Economy, natural, natural::Candidate, temple};
use crate::combat::Catalog;
use crate::monsters::World;
use std::collections::HashMap;

pub(super) const TOP: u8 = natural::MAX_LEVEL;
/// Their day of play starts within the hour after this one (local time): the
/// shortest budget then lasts from the war at noon to the evening's boss hunts.
const DAY_FROM_HOUR: u64 = 8;
const HOUR_MS: u64 = 3_600_000;
/// One in so many hours a bot looks for a party of its clan to help.
const HELP_ONE_IN: u64 = 4;
/// A party has members of at least two thirds of the highest level.
const HELP_FROM: u8 = TOP - TOP / 3;
/// Spots worth at least this share (percent) of the best one are as good.
const RICH_PERCENT: u64 = 50;
/// Damage a full party does in a second, for the time a spot takes to clear.
const PARTY_DAMAGE: u64 = 8_000;
const LOOK_MS: u64 = 5 * 60_000;
/// Monsters whose loot is valued in one tick.
const VALUED_PER_TICK: usize = 2;

/// Where the day of a bot of this level starts (`natural::day_offset`).
pub(super) fn day_offset(name: &str, level: u8) -> u64 {
    let own = natural::day_offset(name);
    if level < TOP {
        return own;
    }
    let ahead = i64::from(chrono::Local::now().offset().local_minus_utc()) * 1_000;
    let start = DAY_FROM_HOUR * HOUR_MS + own % HOUR_MS;
    (ahead - start as i64).rem_euclid(natural::DAY_MS as i64) as u64
}

/// Turns a list into one where those at the cap and the others alternate, both
/// in the order they had: however many are at the cap, half of the places go to
/// others while there are any (owner rule).
fn alternate(list: &mut Vec<usize>, top: impl Fn(usize) -> bool) {
    let (top, rest): (Vec<usize>, Vec<usize>) = list.iter().partition(|&&i| top(i));
    let (mut top, mut rest) = (top.into_iter(), rest.into_iter());
    list.clear();
    loop {
        let pair = [top.next(), rest.next()];
        if pair == [None, None] {
            return;
        }
        list.extend(pair.into_iter().flatten());
    }
}

/// What the loot of the monsters and of the spots is worth.
#[derive(Default)]
pub(super) struct Riches {
    next: u64,
    /// Noah of one kill, by monster.
    kills: HashMap<u16, u64>,
    /// Noah a party makes in an hour, by spot.
    pub(super) spots: HashMap<usize, u64>,
}

impl Brain {
    pub(super) fn veteran(&self) -> bool {
        self.natural() && self.level >= TOP
    }

    /// Whether it looks for a clan mate's party this hour.
    pub(super) fn helps_clan(&self, now: u64) -> bool {
        self.veteran()
            && self.clan != 0
            && temple::turn_key(&HashMap::new(), &self.name, now / HOUR_MS)
                .1
                .is_multiple_of(HELP_ONE_IN)
    }
}

impl Squad {
    /// Shares places between those at the cap and the others (`alternate`).
    pub(super) fn share_places(&self, list: &mut Vec<usize>) {
        alternate(list, |i| self.brains[i].veteran());
    }

    /// Whether a clan mate of `slot` is in this party, whose leader's level lets
    /// a bot at the cap in.
    pub(super) fn clan_party(&self, slot: usize, party: u32) -> bool {
        let clan = self.brains[slot].clan;
        self.parties.get(&party).is_some_and(|p| {
            let mut members = p.members.iter().map(|&m| &self.brains[Self::slot(m)]);
            clan != 0
                && members.clone().all(|b| b.level >= HELP_FROM)
                && members.any(|b| b.clan == clan && b.level < TOP)
        })
    }

    /// Values the spots by what a party earns there in an hour.
    pub(super) fn refresh_riches(
        &mut self,
        world: &World,
        config: &Config,
        econ: &Economy,
        catalog: &Catalog,
        now: u64,
    ) {
        if now < self.riches.next || !self.brains.iter().any(Brain::veteran) {
            return;
        }
        let mut open: Vec<usize> = self.profiles.keys().copied().collect();
        open.retain(|&i| config.areas[i].natural && config.areas[i].level[1] >= TOP);
        let mut left = VALUED_PER_TICK;
        for kind in open.iter().flat_map(|i| &self.profiles[i]) {
            if self.riches.kills.contains_key(&kind.proto) {
                continue;
            }
            if left == 0 {
                return;
            }
            left -= 1;
            let worth = world.loot_worth(kind.proto, &|id| econ.unit_value(catalog, id));
            self.riches.kills.insert(kind.proto, worth);
        }
        self.riches.next = now + LOOK_MS;
        let mut zones: Vec<u8> = open.iter().map(|&i| config.areas[i].zone).collect();
        zones.sort_unstable();
        zones.dedup();
        let kinds: HashMap<u16, (u64, u64)> = world
            .spawn_view(&zones)
            .into_iter()
            .map(|m| (m.prototype, (u64::from(m.max_hp), m.respawn_seconds)))
            .collect();
        self.riches.spots = open
            .into_iter()
            .map(|i| {
                let (mut noah, mut hp, mut back) = (0, 0, 1);
                for k in &self.profiles[&i] {
                    let (max, respawn) = kinds.get(&k.proto).copied().unwrap_or((1, 1));
                    noah += u64::from(k.count) * self.riches.kills[&k.proto];
                    hp += u64::from(k.count) * max;
                    back = back.max(respawn);
                }
                (i, noah * 3_600 / back.max(hp / PARTY_DAMAGE))
            })
            .collect();
    }

    /// Of the spots a group at the cap may choose, those with the best loot.
    /// `false`: another group, no spot, or their worth is not known yet.
    pub(super) fn keep_rich(&self, members: &[usize], spots: &mut Vec<Candidate>) -> bool {
        if !members.iter().all(|&m| self.brains[m].veteran()) {
            return false;
        }
        let worth = |c: &Candidate| self.riches.spots.get(&c.area).copied().unwrap_or(0);
        let best = spots.iter().map(worth).max().unwrap_or(0);
        spots.retain(|c| worth(c) * 100 >= best * RICH_PERCENT);
        best > 0
    }
}

#[cfg(test)]
impl Squad {
    pub(crate) fn set_riches_for_test(&mut self, spots: HashMap<usize, u64>) {
        self.riches.spots = spots;
        self.riches.next = u64::MAX;
    }

    pub(crate) fn slot_for_test(id: u16) -> usize {
        Self::slot(id)
    }

    pub(crate) fn clan_for_test(&mut self, id: u16, clan: u16) {
        self.brains[Self::slot(id)].clan = clan;
    }

    pub(crate) fn clan_party_for_test(&self, slot: usize, party: u32) -> bool {
        self.clan_party(slot, party)
    }

    pub(crate) fn helps_clan_for_test(&self, slot: usize, now: u64) -> bool {
        self.brains[slot].helps_clan(now)
    }

    /// Which of these spots a group at the cap would choose among.
    pub(crate) fn rich_for_test(&self, id: u16, areas: &[usize]) -> Vec<usize> {
        let mut spots: Vec<Candidate> = areas
            .iter()
            .map(|&area| Candidate {
                area,
                safe: Vec::new(),
                mobs: 0,
                wanted: 0,
                gear_wanted: 0,
                overflow: false,
            })
            .collect();
        self.keep_rich(&[Self::slot(id)], &mut spots);
        spots.iter().map(|c| c.area).collect()
    }

    /// Spots by name with their worth (simulations).
    pub(crate) fn riches_for_test(&self, config: &Config) -> Vec<(u64, String)> {
        let mut all: Vec<(u64, String)> = self
            .riches
            .spots
            .iter()
            .map(|(&i, &w)| (w, config.areas[i].name.clone()))
            .collect();
        all.sort_by(|a, b| b.cmp(a));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_shared_however_many_are_at_the_cap() {
        let shared = |list: &[usize]| {
            let mut list = list.to_vec();
            alternate(&mut list, |i| i >= 80);
            list
        };
        assert_eq!(shared(&[81, 82, 83, 84, 1, 2]), [81, 1, 82, 2, 83, 84]);
        assert_eq!(shared(&[1, 2, 3, 80]), [80, 1, 2, 3]);
        assert_eq!(shared(&[2, 1]), [2, 1]);
        assert!(shared(&[]).is_empty());
    }

    #[test]
    fn a_day_at_the_cap_holds_every_event() {
        let ahead = i64::from(chrono::Local::now().offset().local_minus_utc()) * 1_000;
        for n in 0..200 {
            let name = format!("Bot{n}");
            assert_eq!(day_offset(&name, TOP - 1), natural::day_offset(&name));
            let offset = day_offset(&name, TOP);
            assert!(offset < natural::DAY_MS);
            // (Minutes of the local day: the wars, Bifrost and the boss hunts.)
            for minute in [11 * 60 + 55, 17 * 60 + 45, 19 * 60 + 30, 22 * 60 + 30] {
                let utc = (minute * 60_000 - ahead).rem_euclid(natural::DAY_MS as i64) as u64;
                let ran = (utc + offset) % natural::DAY_MS;
                assert!(
                    ran < natural::BUDGET_HOURS[0] * HOUR_MS,
                    "{name} at {minute}"
                );
            }
        }
    }
}
