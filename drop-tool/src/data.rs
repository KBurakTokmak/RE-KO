//! Drop model: monsters, loot rules and the exact per-item drop chances.
//!
//! Mirrors the server's loot rules (`Book::create` in the server's loot
//! module): every drop slot of a monster's table fires independently with
//! `chance / 10000`; slots below 2 with an item number below 100 hand out a
//! generated item, slots below 2 with a larger number pick one of exactly 30
//! group items uniformly, other slots hand out the item itself. Only items the
//! client's item table knows are given.

use anyhow::{Context, Result};
use reko_server::drop_api::{
    GROUP_SIZE, LootGenerator, PROCEDURAL_SLOTS, coin_range, slot_probability,
};
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};

pub const KARUS: u8 = 1;
pub const EL_MORAD: u8 = 2;

#[derive(Clone, Debug)]
pub struct Monster {
    pub prototype: u16,
    pub name: String,
    pub level: Option<u8>,
    /// `(zone, spawn count)` of the world's monster spawns.
    pub zones: Vec<(u8, u32)>,
    pub coins: u32,
    pub drop_id: u32,
    /// The monster has a loot table row (else it drops nothing at all).
    pub has_table: bool,
}

impl Monster {
    pub fn spawned(&self) -> bool {
        !self.zones.is_empty()
    }
    pub fn spawn_count(&self) -> u32 {
        self.zones.iter().map(|(_, n)| n).sum()
    }
    /// Smallest and largest coin amount of a kill.
    pub fn coin_range(&self) -> (u16, u16) {
        coin_range(self.coins)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The slot's item itself.
    Item,
    /// One of the 30 items of an item group.
    Group,
    /// A procedurally generated item.
    Generated,
}

/// One drop slot that can yield an item.
#[derive(Clone, Debug)]
pub struct Source {
    pub slot: u8,
    pub kind: Kind,
    /// Group number (groups) or grade code (generated); the item for plain slots.
    pub group: u32,
    /// Chance that this slot yields the item.
    pub chance: f64,
}

/// An item a monster can drop, with the chance of at least one copy per kill.
#[derive(Clone, Debug)]
pub struct Entry {
    pub item: u32,
    pub qty: u32,
    pub chance: f64,
    /// 0 for any killer, else the only nation that can receive it (generated
    /// armour); the chance is given for such a killer.
    pub nation: u8,
    pub sources: Vec<Source>,
}

impl Entry {
    /// Whether a plain or group slot can give the item (not only generated).
    pub fn explicit(&self) -> bool {
        self.sources.iter().any(|s| s.kind != Kind::Generated)
    }
}

/// A slot that hands out a generated item.
#[derive(Clone, Debug)]
pub struct GeneratedSlot {
    pub slot: u8,
    pub group: u32,
    /// The slot's own chance.
    pub chance: f64,
    pub level: u8,
    /// Probability that the generator yields a client item, per nation.
    pub yield_karus: f64,
    pub yield_el_morad: f64,
    /// Number of different items it can produce.
    pub items: usize,
}

type Distribution = Arc<Vec<(u32, f64)>>;

pub struct Book {
    monsters: BTreeMap<u16, Monster>,
    rules: HashMap<u32, Vec<(u8, u32, u16)>>,
    groups: HashMap<u32, Vec<u32>>,
    valid: HashSet<u32>,
    generator: LootGenerator,
    cache: Mutex<HashMap<(u32, u8, u8), Distribution>>,
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .is_ok_and(|n| n > 0)
}

impl Book {
    /// Reads the loot rules, spawns and monster templates of a save. `valid`
    /// are the item numbers the client's tables define.
    pub fn load(db: &Connection, valid: HashSet<u32>) -> Result<Self> {
        for table in [
            "world_monster_loot",
            "world_drop_rules",
            "world_drop_groups",
            "world_spawns",
            "world_reference_rules",
        ] {
            anyhow::ensure!(
                table_exists(db, table),
                "Not a RE-KO save with world data (missing table {table})"
            );
        }
        let mut loot: HashMap<u16, (u32, u32)> = HashMap::new();
        for row in db
            .prepare("SELECT prototype,coins,drop_id FROM world_monster_loot")?
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        {
            let (k, v) = row?;
            loot.insert(k, v);
        }
        let mut rules: HashMap<u32, Vec<(u8, u32, u16)>> = HashMap::new();
        for row in db
            .prepare("SELECT drop_id,slot,item,chance FROM world_drop_rules ORDER BY drop_id,slot")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        {
            let (k, s, i, p) = row?;
            rules.entry(k).or_default().push((s, i, p));
        }
        let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
        for row in db
            .prepare("SELECT group_id,item FROM world_drop_groups ORDER BY group_id,slot")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        {
            let (k, i) = row?;
            groups.entry(k).or_default().push(i);
        }
        // Names and levels: monster templates cover unspawned variants too.
        let mut names: HashMap<u16, String> = HashMap::new();
        let mut template_levels: HashMap<u16, u8> = HashMap::new();
        for row in db
            .prepare(
                "SELECT rule_id,json_extract(data,'$.name'),json_extract(data,'$.level') \
                 FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, u16>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<u8>>(2)?,
                ))
            })?
        {
            let (id, name, level) = row?;
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                names.insert(id, name.trim().to_owned());
            }
            if let Some(level) = level {
                template_levels.insert(id, level);
            }
        }
        // Spawn levels win over template levels, as the server's loot book does.
        let mut spawn_levels: HashMap<u16, u8> = HashMap::new();
        let mut zones: HashMap<u16, BTreeMap<u8, u32>> = HashMap::new();
        for row in db
            .prepare(
                "SELECT prototype,zone,level,name,count(*) FROM world_spawns \
                 WHERE monster=1 GROUP BY prototype,zone,level,name",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, u16>(0)?,
                    r.get::<_, u8>(1)?,
                    r.get::<_, u8>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, u32>(4)?,
                ))
            })?
        {
            let (prototype, zone, level, name, count) = row?;
            let l = spawn_levels.entry(prototype).or_insert(level);
            *l = (*l).max(level);
            *zones.entry(prototype).or_default().entry(zone).or_default() += count;
            if !name.trim().is_empty() {
                names
                    .entry(prototype)
                    .or_insert_with(|| name.trim().to_owned());
            }
        }
        let mut monsters = BTreeMap::new();
        for prototype in loot
            .keys()
            .chain(zones.keys())
            .copied()
            .collect::<HashSet<_>>()
        {
            let (coins, drop_id) = loot.get(&prototype).copied().unwrap_or((0, 0));
            monsters.insert(
                prototype,
                Monster {
                    prototype,
                    name: names
                        .get(&prototype)
                        .cloned()
                        .unwrap_or_else(|| format!("Monster {prototype}")),
                    level: spawn_levels
                        .get(&prototype)
                        .or_else(|| template_levels.get(&prototype))
                        .copied(),
                    zones: zones
                        .get(&prototype)
                        .map(|z| z.iter().map(|(z, n)| (*z, *n)).collect())
                        .unwrap_or_default(),
                    coins,
                    drop_id,
                    has_table: loot.contains_key(&prototype),
                },
            );
        }
        Ok(Self {
            monsters,
            rules,
            groups,
            valid,
            generator: LootGenerator::load(db).context("loading the item generator tables")?,
            cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn monsters(&self) -> impl Iterator<Item = &Monster> {
        self.monsters.values()
    }

    pub fn monster(&self, prototype: u16) -> Option<&Monster> {
        self.monsters.get(&prototype)
    }

    /// Generated items of one rule for a killer nation, limited to client items.
    fn distribution(&self, group: u32, level: u8, nation: u8) -> Distribution {
        let key = (group, level, nation);
        if let Some(found) = self.cache.lock().unwrap().get(&key) {
            return found.clone();
        }
        let list: Vec<(u32, f64)> = self
            .generator
            .distribution(group, level, nation)
            .into_iter()
            .filter(|(id, _)| self.valid.contains(id))
            .collect();
        let list = Arc::new(list);
        self.cache.lock().unwrap().insert(key, list.clone());
        list
    }

    fn rules_of(&self, monster: &Monster) -> &[(u8, u32, u16)] {
        if !monster.has_table {
            return &[];
        }
        self.rules
            .get(&monster.drop_id)
            .map_or(&[], |rules| rules.as_slice())
    }

    /// Every item the monster can drop. `only` limits the work and the result
    /// to those item numbers. Sorted by chance, highest first.
    pub fn entries(&self, monster: &Monster, only: Option<&HashSet<u32>>) -> Vec<Entry> {
        let wanted =
            |id: u32| id != 0 && self.valid.contains(&id) && only.is_none_or(|s| s.contains(&id));
        let level = monster.level.unwrap_or(0);
        let mut map: HashMap<(u32, u32), Entry> = HashMap::new();
        let mut add = |item: u32, qty: u32, nation: u8, source: Source| {
            let e = map.entry((item, qty)).or_insert_with(|| Entry {
                item,
                qty,
                chance: 0.0,
                nation,
                sources: Vec::new(),
            });
            // A nation label only holds when every source agrees.
            if e.nation != nation {
                e.nation = 0;
            }
            e.sources.push(source);
        };
        for &(slot, item, chance) in self.rules_of(monster) {
            if item == 0 || chance == 0 {
                continue;
            }
            let p = slot_probability(chance);
            if slot < PROCEDURAL_SLOTS {
                if item < 100 {
                    let mut per_item: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
                    for (nation, which) in [(KARUS, 0), (EL_MORAD, 1)] {
                        for &(id, q) in self.distribution(item, level, nation).iter() {
                            if wanted(id) {
                                let e = per_item.entry(id).or_default();
                                if which == 0 { e.0 = q } else { e.1 = q }
                            }
                        }
                    }
                    for (id, (k, m)) in per_item {
                        let (q, nation) = match (k > 0.0, m > 0.0) {
                            (true, true) => (k.max(m), 0),
                            (true, false) => (k, KARUS),
                            _ => (m, EL_MORAD),
                        };
                        add(
                            id,
                            1,
                            nation,
                            Source {
                                slot,
                                kind: Kind::Generated,
                                group: item,
                                chance: p * q,
                            },
                        );
                    }
                } else if let Some(group) = self.groups.get(&item).filter(|g| g.len() == GROUP_SIZE)
                {
                    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
                    for &id in group {
                        if wanted(id) {
                            *counts.entry(id).or_default() += 1;
                        }
                    }
                    for (id, n) in counts {
                        add(
                            id,
                            1,
                            0,
                            Source {
                                slot,
                                kind: Kind::Group,
                                group: item,
                                chance: p * f64::from(n) / GROUP_SIZE as f64,
                            },
                        );
                    }
                }
            } else if wanted(item) {
                let qty = if (391_010_000..392_010_000).contains(&item) {
                    20
                } else {
                    1
                };
                add(
                    item,
                    qty,
                    0,
                    Source {
                        slot,
                        kind: Kind::Item,
                        group: item,
                        chance: p,
                    },
                );
            }
        }
        let mut out: Vec<Entry> = map.into_values().collect();
        for e in &mut out {
            e.chance = at_least_one(e.sources.iter().map(|s| s.chance));
        }
        out.sort_by(|a, b| {
            b.chance
                .total_cmp(&a.chance)
                .then(a.item.cmp(&b.item))
                .then(a.qty.cmp(&b.qty))
        });
        out
    }

    /// Slots of the monster that hand out generated items.
    pub fn generated_slots(&self, monster: &Monster) -> Vec<GeneratedSlot> {
        let level = monster.level.unwrap_or(0);
        self.rules_of(monster)
            .iter()
            .filter(|(slot, item, chance)| {
                *slot < PROCEDURAL_SLOTS && (1..100).contains(item) && *chance > 0
            })
            .map(|&(slot, group, chance)| {
                let karus = self.distribution(group, level, KARUS);
                let morad = self.distribution(group, level, EL_MORAD);
                let items: HashSet<u32> = karus
                    .iter()
                    .chain(morad.iter())
                    .map(|(id, _)| *id)
                    .collect();
                GeneratedSlot {
                    slot,
                    group,
                    chance: slot_probability(chance),
                    level,
                    yield_karus: karus.iter().map(|(_, p)| p).sum(),
                    yield_el_morad: morad.iter().map(|(_, p)| p).sum(),
                    items: items.len(),
                }
            })
            .collect()
    }

    /// Every item number some monster can drop.
    pub fn droppable_items(&self) -> HashSet<u32> {
        let mut ids = HashSet::new();
        for monster in self.monsters.values() {
            for e in self.entries(monster, None) {
                ids.insert(e.item);
            }
        }
        ids
    }
}

/// Chance of at least one success of independent events: `1 - prod(1 - p)`,
/// computed so that tiny chances keep their precision.
pub fn at_least_one(chances: impl Iterator<Item = f64>) -> f64 {
    let log_miss: f64 = chances.map(|p| (-p).ln_1p()).sum();
    -log_miss.exp_m1()
}

/// Percent text with a precision that suits the size: "2.00%", "0.0123%",
/// "1.2e-5%".
pub fn percent(p: f64) -> String {
    let pct = p * 100.0;
    if pct >= 0.01 || pct == 0.0 {
        format!("{pct:.2}%")
    } else if pct >= 0.0001 {
        format!("{pct:.4}%")
    } else {
        format!("{pct:.1e}%")
    }
}

/// "1 in N" text.
pub fn one_in(p: f64) -> String {
    if p <= 0.0 {
        return "never".into();
    }
    let n = 1.0 / p;
    if n < 10.0 {
        format!("1 in {n:.1}")
    } else if n < 1e7 {
        format!("1 in {n:.0}")
    } else {
        format!("1 in {n:.1e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save with the given rules and no generator tables.
    fn book(rules: &[(u32, u8, u32, u16)], groups: &[(u32, Vec<u32>)], valid: &[u32]) -> Book {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_monster_loot(prototype INT, coins INT, drop_id INT);
             CREATE TABLE world_drop_rules(drop_id INT, slot INT, item INT, chance INT);
             CREATE TABLE world_drop_groups(group_id INT, slot INT, item INT);
             CREATE TABLE world_spawns(id INT, monster INT, zone INT, prototype INT, name TEXT, level INT);
             CREATE TABLE world_reference_rules(table_name TEXT, rule_id INT, data TEXT);
             INSERT INTO world_monster_loot VALUES (150, 73, 150);
             INSERT INTO world_reference_rules VALUES ('MONSTER_TEMPLATE',150,'{\"name\":\"Kecoon\",\"level\":6}');
             INSERT INTO world_spawns VALUES (1,1,21,150,'Kecoon',6);",
        )
        .unwrap();
        for (drop, slot, item, chance) in rules {
            db.execute(
                "INSERT INTO world_drop_rules VALUES (?1,?2,?3,?4)",
                (drop, slot, item, chance),
            )
            .unwrap();
        }
        for (group, items) in groups {
            for (slot, item) in items.iter().enumerate() {
                db.execute(
                    "INSERT INTO world_drop_groups VALUES (?1,?2,?3)",
                    (group, slot, item),
                )
                .unwrap();
            }
        }
        Book::load(&db, valid.iter().copied().collect()).unwrap()
    }

    fn chance_of(book: &Book, item: u32) -> Option<f64> {
        let m = book.monster(150).unwrap();
        book.entries(m, None)
            .into_iter()
            .find(|e| e.item == item)
            .map(|e| e.chance)
    }

    #[test]
    fn plain_slot_is_chance_over_ten_thousand() {
        let b = book(&[(150, 4, 330310014, 200)], &[], &[330310014]);
        assert!((chance_of(&b, 330310014).unwrap() - 0.02).abs() < 1e-12);
    }

    #[test]
    fn zero_chance_zero_item_and_unknown_items_drop_nothing() {
        let b = book(
            &[(150, 2, 5, 0), (150, 3, 0, 5000), (150, 4, 77, 5000)],
            &[],
            &[5],
        );
        let m = b.monster(150).unwrap();
        assert!(b.entries(m, None).is_empty());
    }

    #[test]
    fn full_chance_is_certain() {
        let b = book(&[(150, 2, 5, 10000), (150, 3, 6, 65535)], &[], &[5, 6]);
        assert_eq!(chance_of(&b, 5), Some(1.0));
        assert_eq!(chance_of(&b, 6), Some(1.0));
    }

    #[test]
    fn group_slot_picks_one_of_thirty() {
        let mut items: Vec<u32> = (1000..1030).collect();
        items[1] = 1000; // duplicate member counts twice
        let b = book(
            &[(150, 0, 140, 10000)],
            &[(140, items)],
            &(1000..1030).collect::<Vec<_>>(),
        );
        assert!((chance_of(&b, 1005).unwrap() - 1.0 / 30.0).abs() < 1e-12);
        assert!((chance_of(&b, 1000).unwrap() - 2.0 / 30.0).abs() < 1e-12);
        assert!(chance_of(&b, 1001).is_none());
        let half = book(
            &[(150, 1, 140, 5000)],
            &[(140, (1000..1030).collect())],
            &(1000..1030).collect::<Vec<_>>(),
        );
        assert!((chance_of(&half, 1005).unwrap() - 0.5 / 30.0).abs() < 1e-12);
    }

    #[test]
    fn group_of_other_size_and_invalid_members_are_ignored() {
        let b = book(
            &[(150, 0, 140, 10000)],
            &[(140, (1000..1029).collect())],
            &(1000..1030).collect::<Vec<_>>(),
        );
        assert!(b.entries(b.monster(150).unwrap(), None).is_empty());
        let b = book(
            &[(150, 0, 140, 10000)],
            &[(140, (1000..1030).collect())],
            &[1000],
        );
        assert!((chance_of(&b, 1000).unwrap() - 1.0 / 30.0).abs() < 1e-12);
    }

    #[test]
    fn same_item_in_two_slots_combines() {
        let b = book(&[(150, 2, 5, 2000), (150, 3, 5, 5000)], &[], &[5]);
        let want = 1.0 - 0.8 * 0.5;
        assert!((chance_of(&b, 5).unwrap() - want).abs() < 1e-12);
        let m = b.monster(150).unwrap();
        assert_eq!(b.entries(m, None)[0].sources.len(), 2);
        // A group slot and a plain slot combine as well.
        let b = book(
            &[(150, 0, 140, 10000), (150, 2, 1000, 1000)],
            &[(140, (1000..1030).collect())],
            &(1000..1030).collect::<Vec<_>>(),
        );
        let want = 1.0 - (1.0 - 1.0 / 30.0) * 0.9;
        assert!((chance_of(&b, 1000).unwrap() - want).abs() < 1e-12);
    }

    #[test]
    fn arrows_come_as_twenty_from_plain_slots() {
        let b = book(&[(150, 2, 391010000, 5000)], &[], &[391010000]);
        let e = &b.entries(b.monster(150).unwrap(), None)[0];
        assert_eq!(e.qty, 20);
    }

    #[test]
    fn entries_sorted_high_to_low() {
        let b = book(
            &[(150, 2, 5, 100), (150, 3, 6, 9000), (150, 4, 7, 500)],
            &[],
            &[5, 6, 7],
        );
        let ids: Vec<u32> = b
            .entries(b.monster(150).unwrap(), None)
            .iter()
            .map(|e| e.item)
            .collect();
        assert_eq!(ids, vec![6, 7, 5]);
    }

    #[test]
    fn monster_metadata_and_coins() {
        let b = book(&[], &[], &[]);
        let m = b.monster(150).unwrap();
        assert_eq!(
            (m.name.as_str(), m.level, m.spawned()),
            ("Kecoon", Some(6), true)
        );
        assert_eq!(m.coin_range(), (51, 73));
    }

    #[test]
    fn number_formatting() {
        assert_eq!(percent(0.02), "2.00%");
        assert_eq!(percent(0.001), "0.10%");
        assert_eq!(percent(0.00005), "0.0050%");
        assert_eq!(percent(1e-9), "1.0e-7%");
        assert_eq!(one_in(0.02), "1 in 50");
        assert_eq!(one_in(0.3), "1 in 3.3");
        assert_eq!(one_in(1.0 / 66.0), "1 in 66");
        assert!((at_least_one([1e-12, 1e-12].into_iter()) - 2e-12).abs() < 1e-24);
    }
}
