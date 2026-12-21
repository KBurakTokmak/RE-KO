//! Legacy MAKE_* procedural item number construction.
use crate::loot::roll;
use rusqlite::Connection;
use std::collections::HashMap;

pub(crate) struct Generator {
    weights: HashMap<(u8, u32), Vec<u32>>,
}
/// Accessory rarity digit whose items are uniques (ids ending 101-109).
const UNIQUE_ACCESSORY_RARITY: u32 = 10;

/// Whether a generated armour number is a quest reward ("... of Destruction",
/// "Talia skin"): those share the numbers the legacy roll builds for some Karus
/// races. Owner rule: they never drop, the roll gives nothing.
fn quest_armour(id: u32) -> bool {
    id / 100_000_000 == 2 && matches!(id / 1000 % 10_000, 3011 | 3012 | 2013 | 3014 | 3015 | 3021)
}

fn choose(weights: &[u32], value: u32) -> Option<u32> {
    let mut sum = 0;
    for (i, &weight) in weights.iter().enumerate() {
        if value >= sum && value < sum + weight {
            return Some(i as u32 + 1);
        }
        sum += weight;
    }
    None
}
impl Generator {
    pub fn load(db: &Connection) -> anyhow::Result<Self> {
        let mut weights = HashMap::new();
        for (kind, table, columns) in [
            (
                0,
                "MAKE_ITEM_GRADECODE",
                (1..=9).map(|i| format!("byGrade_{i}")).collect::<Vec<_>>(),
            ),
            (
                1,
                "MAKE_WEAPON",
                (1..=12).map(|i| format!("sClass_{i}")).collect(),
            ),
            (
                2,
                "MAKE_DEFENSIVE",
                (1..=7).map(|i| format!("sClass_{i}")).collect(),
            ),
            (
                3,
                "MAKE_ITEM_LARECODE",
                ["sLareItem", "sMagicItem", "sGereralItem"]
                    .map(str::to_owned)
                    .to_vec(),
            ),
        ] {
            let sql = format!(
                "SELECT rule_id,{} FROM world_reference_rules WHERE table_name=?1",
                columns
                    .iter()
                    .map(|c| format!("CAST(json_extract(data,'$.{c}') AS INTEGER)"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            for row in db.prepare(&sql)?.query_map([table], |r| {
                let values = (1..=columns.len())
                    .map(|i| r.get(i))
                    .collect::<rusqlite::Result<Vec<u32>>>()?;
                Ok((r.get(0)?, values))
            })? {
                let (key, value) = row?;
                weights.insert((kind, key), value);
            }
        }
        Ok(Self { weights })
    }
    fn weighted(&self, kind: u8, key: u32, value: u32) -> Option<u32> {
        choose(self.weights.get(&(kind, key))?, value)
    }
    fn rarity(&self, level: u32, kind: u8, seed: &mut u64) -> Option<u32> {
        let weights = self.weights.get(&(3, level))?;
        let rarity = choose(weights, roll(seed, 0, 1000)).unwrap_or(0);
        Some(match (rarity, kind) {
            (1, 1) => roll(seed, 16, 24),
            (1, 2) => roll(seed, 12, 24),
            (2, 1) => roll(seed, 6, 15),
            (2, 2) => roll(seed, 6, 11),
            (1..=3, 3) => roll(seed, 0, 10),
            (3, 1 | 2) => 5,
            _ => 0,
        })
    }
    pub fn generate(&self, group: u32, level: u8, nation: u8, seed: &mut u64) -> u32 {
        let category = roll(seed, 1, 10000);
        let Some(grade) = self.weighted(0, group, roll(seed, 1, 1000)) else {
            return 0;
        };
        let level = u32::from(level);
        if category <= 4000 {
            let weapon = choose(
                &[700, 700, 700, 700, 700, 2000, 1000, 2000, 1500],
                roll(seed, 1, 10000) - 1,
            )
            .unwrap();
            let Some(class) = self.weighted(1, level / 10, roll(seed, 0, 1000)) else {
                return 0;
            };
            let nation = if roll(seed, 1, 10000) < 5000 {
                10000
            } else {
                50000
            };
            let hands = if roll(seed, 1, 10000) < 5000 {
                0
            } else {
                5000000
            };
            let Some(rarity) = self.rarity(level / 5, 1, seed) else {
                return 0;
            };
            100000000 + class * 100000 + weapon * 10000000 + nation + hands + rarity * 10 + grade
        } else if category <= 8000 {
            let Some(class) = self.weighted(2, level / 10, roll(seed, 0, 1000)) else {
                return 0;
            };
            let r = roll(seed, 0, 10000);
            let (job, race) = match nation {
                1 => match r {
                    0..2000 => (0, 10000),
                    2000..4000 => (40000000, 20000),
                    4000..6000 => (60000000, 30000),
                    _ => (
                        80000000,
                        if roll(seed, 0, 10000) < 5000 {
                            20000
                        } else {
                            40000
                        },
                    ),
                },
                2 => match r {
                    0..3300 => (
                        0,
                        match roll(seed, 0, 10000) {
                            0..3333 => 110000,
                            3333..6666 => 120000,
                            _ => 130000,
                        },
                    ),
                    3300..5600 => (
                        40000000,
                        if roll(seed, 0, 10000) < 5000 {
                            120000
                        } else {
                            130000
                        },
                    ),
                    5600..7800 => (
                        60000000,
                        if roll(seed, 0, 10000) < 5000 {
                            120000
                        } else {
                            130000
                        },
                    ),
                    _ => (
                        80000000,
                        if roll(seed, 0, 10000) < 5000 {
                            120000
                        } else {
                            130000
                        },
                    ),
                },
                _ => return 0,
            };
            let part = (roll(seed, 0, 10000) / 2000 + 1).min(5) * 1000;
            let Some(rarity) = self.rarity(level / 5, 2, seed) else {
                return 0;
            };
            let id = 200000000 + job + class * 1000000 + race + part + rarity * 10 + grade;
            if quest_armour(id) {
                return 0;
            }
            id
        } else {
            let kind = (roll(seed, 0, 10000) / 2500 + 1).min(4) * 10000000;
            let nation = if roll(seed, 1, 10000) < 5000 {
                110000
            } else {
                150000
            };
            let Some(rarity) = self.rarity(level / 5, 3, seed) else {
                return 0;
            };
            // Owner rule: rarity 10 makes the unique accessories (Elf-Metal,
            // Golden or Silver Earring, Belt of Life, Iron Belt, ...). Those
            // come only from bosses' own tables, so this roll drops nothing.
            if rarity == UNIQUE_ACCESSORY_RARITY {
                return 0;
            }
            300000000 + kind + nation + rarity * 10 + grade
        }
    }
}

/// Probability distribution of a stochastic outcome, merged by value.
fn spread<T: Ord>(lo: u32, hi: u32, f: impl Fn(u32) -> T) -> Vec<(T, f64)> {
    let mut counts = std::collections::BTreeMap::new();
    for v in lo..=hi {
        *counts.entry(f(v)).or_insert(0u32) += 1;
    }
    let n = f64::from(hi - lo + 1);
    counts
        .into_iter()
        .map(|(k, c)| (k, f64::from(c) / n))
        .collect()
}
fn pair<T: Copy>(first: T, second: T, first_count: u32, total: u32) -> Vec<(T, f64)> {
    let p = f64::from(first_count) / f64::from(total);
    vec![(first, p), (second, 1.0 - p)]
}
impl Generator {
    /// Rarity digit distribution of `rarity`; `None` when the table is missing
    /// (the generator then yields no item).
    fn rarity_distribution(&self, level: u32, kind: u8) -> Option<Vec<(u32, f64)>> {
        let weights = self.weights.get(&(3, level))?;
        let mut out: std::collections::BTreeMap<u32, f64> = std::collections::BTreeMap::new();
        for (rarity, p) in spread(0, 1000, |v| choose(weights, v).unwrap_or(0)) {
            let sub: Vec<(u32, f64)> = match (rarity, kind) {
                (1, 1) => spread(16, 24, |v| v),
                (1, 2) => spread(12, 24, |v| v),
                (2, 1) => spread(6, 15, |v| v),
                (2, 2) => spread(6, 11, |v| v),
                (1..=3, 3) => spread(0, 10, |v| v),
                (3, 1 | 2) => vec![(5, 1.0)],
                _ => vec![(0, 1.0)],
            };
            for (value, q) in sub {
                *out.entry(value).or_default() += p * q;
            }
        }
        Some(out.into_iter().collect())
    }

    /// Exact distribution of `generate(group, level, nation, ..)`: every item
    /// number it can return with its probability. Item 0 (no item, from missing
    /// tables or an unknown nation) is left out, so the probabilities sum to
    /// at most 1. Mirrors `generate` step by step; a test compares both.
    pub fn distribution(&self, group: u32, level: u8, nation: u8) -> Vec<(u32, f64)> {
        let mut out: std::collections::BTreeMap<u32, f64> = std::collections::BTreeMap::new();
        let grades = spread(1, 1000, |v| self.weighted(0, group, v));
        let level = u32::from(level);
        let mut add = |id: u32, p: f64| *out.entry(id).or_default() += p;
        for (grade, pg) in grades {
            let Some(grade) = grade else { continue };
            // category <= 4000: weapon
            if let (Some(rarities), true) = (
                self.rarity_distribution(level / 5, 1),
                self.weights.contains_key(&(1, level / 10)),
            ) {
                let weapons = spread(0, 9999, |v| {
                    choose(&[700, 700, 700, 700, 700, 2000, 1000, 2000, 1500], v).unwrap()
                });
                let classes = spread(0, 1000, |v| self.weighted(1, level / 10, v));
                let nations = pair(10000, 50000, 4999, 10000);
                let hands = pair(0, 5_000_000, 4999, 10000);
                for (weapon, pw) in &weapons {
                    for (class, pc) in &classes {
                        let Some(class) = class else { continue };
                        for (n, pn) in &nations {
                            for (h, ph) in &hands {
                                for (r, pr) in &rarities {
                                    add(
                                        100_000_000
                                            + class * 100_000
                                            + weapon * 10_000_000
                                            + n
                                            + h
                                            + r * 10
                                            + grade,
                                        0.4 * pg * pw * pc * pn * ph * pr,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            // category <= 8000: armour
            if matches!(nation, 1 | 2)
                && self.weights.contains_key(&(2, level / 10))
                && let Some(rarities) = self.rarity_distribution(level / 5, 2)
            {
                let classes = spread(0, 1000, |v| self.weighted(2, level / 10, v));
                let mut job_race: std::collections::BTreeMap<(u32, u32), f64> =
                    std::collections::BTreeMap::new();
                let mut put =
                    |job: u32, race: u32, p: f64| *job_race.entry((job, race)).or_default() += p;
                let r_total = 10001.0;
                // Built once: it is the costly part of this loop.
                let third = spread(0, 10000, |v| match v {
                    0..3333 => 110000,
                    3333..6666 => 120000,
                    _ => 130000,
                });
                for r in 0..=10000u32 {
                    let pr = 1.0 / r_total;
                    if nation == 1 {
                        match r {
                            0..2000 => put(0, 10000, pr),
                            2000..4000 => put(40_000_000, 20000, pr),
                            4000..6000 => put(60_000_000, 30000, pr),
                            _ => {
                                for (race, q) in pair(20000, 40000, 5000, 10001) {
                                    put(80_000_000, race, pr * q);
                                }
                            }
                        }
                    } else {
                        let half = |job: u32, put: &mut dyn FnMut(u32, u32, f64)| {
                            for (race, q) in pair(120000, 130000, 5000, 10001) {
                                put(job, race, pr * q);
                            }
                        };
                        match r {
                            0..3300 => {
                                for &(race, q) in &third {
                                    put(0, race, pr * q);
                                }
                            }
                            3300..5600 => half(40_000_000, &mut put),
                            5600..7800 => half(60_000_000, &mut put),
                            _ => half(80_000_000, &mut put),
                        }
                    }
                }
                let parts = spread(0, 10000, |v| (v / 2000 + 1).min(5) * 1000);
                for (class, pc) in &classes {
                    let Some(class) = class else { continue };
                    for ((job, race), pj) in &job_race {
                        for (part, pp) in &parts {
                            for (r, pr) in &rarities {
                                let id = 200_000_000
                                    + job
                                    + class * 1_000_000
                                    + race
                                    + part
                                    + r * 10
                                    + grade;
                                if quest_armour(id) {
                                    continue;
                                }
                                add(id, 0.4 * pg * pc * pj * pp * pr);
                            }
                        }
                    }
                }
            }
            // otherwise: accessory
            if let Some(rarities) = self.rarity_distribution(level / 5, 3) {
                let kinds = spread(0, 10000, |v| (v / 2500 + 1).min(4) * 10_000_000);
                let nations = pair(110000, 150000, 4999, 10000);
                for (kind, pk) in &kinds {
                    for (n, pn) in &nations {
                        for (r, pr) in &rarities {
                            if *r == UNIQUE_ACCESSORY_RARITY {
                                continue;
                            }
                            add(
                                300_000_000 + kind + n + r * 10 + grade,
                                0.2 * pg * pk * pn * pr,
                            );
                        }
                    }
                }
            }
        }
        out.into_iter().filter(|(id, _)| *id != 0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn synthetic() -> Generator {
        let mut weights = HashMap::new();
        weights.insert((0, 1), vec![500, 300, 200, 0, 0, 0, 0, 0, 0]);
        weights.insert(
            (1, 2),
            vec![100, 100, 200, 300, 100, 100, 50, 50, 0, 0, 0, 0],
        );
        weights.insert((2, 2), vec![200, 200, 200, 100, 100, 100, 100]);
        weights.insert((3, 4), vec![400, 300, 200]);
        Generator { weights }
    }

    #[test]
    fn quest_armour_never_drops() {
        let generator = synthetic();
        let all = generator.distribution(1, 24, 1);
        // Class 3 of the other Karus parts and races still drops.
        assert!(
            all.iter()
                .any(|(id, _)| id / 1_000_000 == 203 || id / 1_000_000 == 243)
        );
        assert!(all.iter().all(|(id, _)| !quest_armour(*id)));
        let mut seed = 0x1234_5678_9abc_def0u64;
        for _ in 0..200_000 {
            let id = generator.generate(1, 24, 1, &mut seed);
            assert!(!quest_armour(id), "{id}");
        }
    }

    #[test]
    fn distribution_matches_generate() {
        let generator = synthetic();
        for nation in [0u8, 1, 2] {
            let exact: HashMap<u32, f64> =
                generator.distribution(1, 24, nation).into_iter().collect();
            let total: f64 = exact.values().sum();
            assert!(total <= 1.0 + 1e-9, "probabilities sum to {total}");
            let mut seed = 0x1234_5678_9abc_def0u64;
            let samples = 400_000u32;
            let mut seen: HashMap<u32, u32> = HashMap::new();
            for _ in 0..samples {
                let id = generator.generate(1, 24, nation, &mut seed);
                *seen.entry(id).or_default() += 1;
            }
            let nothing = f64::from(seen.get(&0).copied().unwrap_or(0)) / f64::from(samples);
            assert!(
                (nothing - (1.0 - total)).abs() < 0.01,
                "nation {nation}: no-item share {nothing} vs {}",
                1.0 - total
            );
            for (id, p) in &exact {
                let observed = f64::from(seen.get(id).copied().unwrap_or(0)) / f64::from(samples);
                let sigma = (p * (1.0 - p) / f64::from(samples)).sqrt();
                assert!(
                    (observed - p).abs() < 6.0 * sigma + 2e-5,
                    "nation {nation} item {id}: observed {observed} expected {p}"
                );
            }
            for id in seen.keys().filter(|id| **id != 0) {
                assert!(exact.contains_key(id), "generated unknown item {id}");
            }
        }
    }

    #[test]
    fn generated_drops_never_make_a_unique_accessory() {
        let generator = synthetic();
        let unique = |id: u32| (300_000_000..400_000_000).contains(&id) && id % 1000 >= 100;
        let mut seed = 0x0bad_5eed_u64;
        let mut accessories = 0;
        for _ in 0..200_000 {
            let id = generator.generate(1, 24, 1, &mut seed);
            assert!(!unique(id), "generated unique accessory {id}");
            accessories += u32::from((300_000_000..400_000_000).contains(&id));
        }
        assert!(accessories > 1000, "the test reaches the accessory branch");
        for nation in [1u8, 2] {
            assert!(
                generator
                    .distribution(1, 24, nation)
                    .iter()
                    .all(|(id, _)| !unique(*id)),
                "the drop tool shows no unique accessory"
            );
        }
    }

    #[test]
    fn reference_intervals_are_half_open_and_keep_empty_weight() {
        assert_eq!(choose(&[800, 200, 0], 0), Some(1));
        assert_eq!(choose(&[800, 200, 0], 799), Some(1));
        assert_eq!(choose(&[800, 200, 0], 800), Some(2));
        assert_eq!(choose(&[800, 200, 0], 999), Some(2));
        assert_eq!(choose(&[800, 200, 0], 1000), None);
    }
}
