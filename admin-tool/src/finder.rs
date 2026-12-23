//! Item search: every item of a name and the monsters that drop it. The
//! chances are the drop tool's own (`reko_drops::data`).

use crate::ops::{Slot, slot_json};
use anyhow::{Context, Result};
use reko_drops::data::{Book, EL_MORAD, KARUS, Monster, at_least_one, one_in, percent};
use reko_server::{
    admin_api::{ItemCatalog, family_name, search_key},
    drop_api::zone_name,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

const PAGE: usize = 200;

/// All items of one name, type and grade.
struct Family {
    name: String,
    key: String,
    kind: &'static str,
    grade: i32,
    /// Plus level and item number, lowest first.
    ids: Vec<(u32, u32)>,
    /// Names of the monsters of the world that drop at least one of them.
    monsters: HashSet<String>,
    /// Only monsters that stand nowhere now drop them.
    absent_only: bool,
}

pub struct Finder {
    book: Book,
    families: Vec<Family>,
    /// Monsters that appear only as a boss.
    bosses: HashSet<u16>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// Part of the name, or an item number.
    name: String,
    kind: String,
    grades: Vec<i32>,
    /// Only items some monster of the world drops.
    dropped: bool,
    page: usize,
}

/// A monster in the list of those that drop an item.
#[derive(Serialize)]
struct Row<'a> {
    prototype: u16,
    name: &'a str,
    level: Option<u8>,
    boss: bool,
    /// Zone names with how many stand there.
    zones: BTreeMap<String, u32>,
    versions: BTreeSet<u32>,
    nation: u8,
    percent: String,
    one_in: String,
}

impl Row<'_> {
    fn same(&self, other: &Self) -> bool {
        (self.name, self.level, self.boss, self.nation)
            == (other.name, other.level, other.boss, other.nation)
            && self.versions == other.versions
            && self.percent == other.percent
    }
}

/// Monsters with a boss place and no ordinary one.
fn bosses(db: &Connection) -> Result<HashSet<u16>> {
    let known: bool = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='world_boss_members'",
        [],
        |r| r.get::<_, i64>(0).map(|n| n > 0),
    )?;
    if !known {
        return Ok(HashSet::new());
    }
    Ok(db
        .prepare(
            "SELECT prototype FROM world_spawns WHERE monster=1 GROUP BY prototype \
             HAVING min(id IN (SELECT entity_id FROM world_boss_members))=1",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

impl Finder {
    pub fn load(db: &Connection, catalog: &ItemCatalog, valid: &HashSet<u32>) -> Result<Self> {
        let book = Book::load(db, valid.clone())?;
        // Monsters of one level that share a table drop the same.
        let mut tables: HashMap<(u32, Option<u8>), Vec<&Monster>> = HashMap::new();
        for m in book.monsters().filter(|m| m.has_table) {
            tables.entry((m.drop_id, m.level)).or_default().push(m);
        }
        let mut droppers: HashMap<u32, Vec<&Vec<&Monster>>> = HashMap::new();
        for monsters in tables.values() {
            let items: BTreeSet<u32> = book
                .entries(monsters[0], None)
                .iter()
                .map(|e| e.item)
                .collect();
            for item in items {
                droppers.entry(item).or_default().push(monsters);
            }
        }
        let mut map: BTreeMap<(String, &'static str, i32), Family> = BTreeMap::new();
        for &id in valid {
            let (Some(info), Some(details)) = (catalog.info(id), catalog.details(id)) else {
                continue;
            };
            let name = family_name(&info.name).to_string();
            if name.is_empty() {
                continue;
            }
            let family = map
                .entry((name.clone(), info.kind_label, details.grade))
                .or_insert_with(|| Family {
                    key: search_key(&name),
                    name,
                    kind: info.kind_label,
                    grade: details.grade,
                    ids: Vec::new(),
                    monsters: HashSet::new(),
                    absent_only: false,
                });
            family.ids.push((info.level.unwrap_or(0), id));
            for m in droppers.get(&id).into_iter().flatten().copied().flatten() {
                if m.spawned() {
                    family.monsters.insert(m.name.clone());
                } else {
                    family.absent_only = true;
                }
            }
        }
        let mut families: Vec<Family> = map.into_values().collect();
        for family in &mut families {
            family.ids.sort_unstable();
            family.absent_only &= family.monsters.is_empty();
        }
        Ok(Self {
            bosses: bosses(db)?,
            book,
            families,
        })
    }

    pub fn search(&self, catalog: &ItemCatalog, f: &Filters) -> Value {
        let key = search_key(&f.name);
        let id: Option<u32> = f.name.trim().parse().ok();
        let mut hits: Vec<(usize, &Family)> = self
            .families
            .iter()
            .enumerate()
            .filter(|(_, x)| {
                (x.key.contains(&key) || id.is_some_and(|id| x.ids.iter().any(|v| v.1 == id)))
                    && (f.kind.is_empty() || f.kind == x.kind)
                    && (f.grades.is_empty() || f.grades.contains(&x.grade))
                    && (!f.dropped || !x.monsters.is_empty())
            })
            .collect();
        // What drops comes first, then the names that begin with the words.
        hits.sort_by_key(|(_, x)| {
            let begins = !key.is_empty() && x.key.starts_with(&key);
            (x.monsters.is_empty(), !begins, &x.key, x.grade)
        });
        let pages = hits.len().div_ceil(PAGE).max(1);
        let page = f.page.clamp(1, pages);
        let kinds: BTreeSet<&str> = self.families.iter().map(|x| x.kind).collect();
        let rows: Vec<Value> = hits
            .iter()
            .skip((page - 1) * PAGE)
            .take(PAGE)
            .map(|(index, x)| {
                json!({
                    "index": index, "name": x.name, "kind": x.kind, "grade": x.grade,
                    "monsters": x.monsters.len(), "absent_only": x.absent_only,
                    "versions": x.ids.len(),
                    "item": x.ids.first().map(|v| item_json(catalog, v.1)),
                })
            })
            .collect();
        json!({"total": hits.len(), "page": page, "pages": pages, "kinds": kinds, "rows": rows})
    }

    /// The monsters that drop an item of the family, the likeliest first.
    pub fn droppers(&self, index: usize, plus: Option<u32>) -> Result<Value> {
        let family = self.families.get(index).context("Search the item again")?;
        let levels: HashMap<u32, u32> = family.ids.iter().map(|v| (v.1, v.0)).collect();
        let ids: HashSet<u32> = family
            .ids
            .iter()
            .filter(|v| plus.is_none_or(|p| p == v.0))
            .map(|v| v.1)
            .collect();
        let mut drop_levels: BTreeSet<u32> = BTreeSet::new();
        let mut found: Vec<(&Monster, f64, BTreeSet<u32>, u8)> = Vec::new();
        let all: HashSet<u32> = levels.keys().copied().collect();
        type Drops = Option<(f64, BTreeSet<u32>, u8)>;
        let mut known: HashMap<(u32, Option<u8>), Arc<Drops>> = HashMap::new();
        for m in self.book.monsters().filter(|m| m.has_table) {
            let drops = known.entry((m.drop_id, m.level)).or_insert_with(|| {
                let entries = self.book.entries(m, Some(&all));
                drop_levels.extend(entries.iter().map(|e| levels[&e.item]));
                let entries: Vec<_> = entries
                    .into_iter()
                    .filter(|e| ids.contains(&e.item))
                    .collect();
                if entries.is_empty() {
                    return Arc::new(None);
                }
                // A slot gives one item, so its chances add up; slots are
                // independent. Some armour is only for killers of one nation.
                let chance = |nation: u8| {
                    let mut slots: BTreeMap<u8, f64> = BTreeMap::new();
                    for e in entries.iter().filter(|e| [0, nation].contains(&e.nation)) {
                        for s in &e.sources {
                            *slots.entry(s.slot).or_default() += s.chance;
                        }
                    }
                    at_least_one(slots.into_values().map(|p| p.min(1.0)))
                };
                let (karus, morad) = (chance(KARUS), chance(EL_MORAD));
                let nation = match (karus > 0.0, morad > 0.0) {
                    (true, false) => KARUS,
                    (false, true) => EL_MORAD,
                    _ => 0,
                };
                let versions = entries.iter().map(|e| levels[&e.item]).collect();
                Arc::new(Some((karus.max(morad), versions, nation)))
            });
            if let Some((chance, versions, nation)) = drops.as_ref() {
                found.push((m, *chance, versions.clone(), *nation));
            }
        }
        found.sort_by(|a, b| {
            b.0.spawned()
                .cmp(&a.0.spawned())
                .then(b.1.total_cmp(&a.1))
                .then(a.0.name.cmp(&b.0.name))
        });
        // Kinds of one monster that drop alike share a row. Those that stand
        // nowhere are left out when their namesake does stand somewhere.
        let standing: HashSet<&str> = found
            .iter()
            .filter(|f| f.0.spawned())
            .map(|f| f.0.name.as_str())
            .collect();
        let mut rows: Vec<Row> = Vec::new();
        for (m, chance, versions, nation) in found {
            if !m.spawned() && standing.contains(m.name.as_str()) {
                continue;
            }
            let row = Row {
                prototype: m.prototype,
                name: &m.name,
                level: m.level,
                boss: self.bosses.contains(&m.prototype),
                zones: BTreeMap::new(),
                versions,
                nation,
                percent: percent(chance),
                one_in: one_in(chance),
            };
            let at = rows.iter().position(|r| r.same(&row)).unwrap_or_else(|| {
                rows.push(row);
                rows.len() - 1
            });
            for (zone, count) in &m.zones {
                *rows[at].zones.entry(zone_name(*zone)).or_default() += count;
            }
        }
        Ok(json!({
            "name": family.name, "grade": family.grade, "kind": family.kind,
            "levels": drop_levels, "rows": rows,
        }))
    }
}

/// The item as its tooltip shows it.
fn item_json(catalog: &ItemCatalog, id: u32) -> Value {
    slot_json(
        catalog,
        &Some(Slot {
            id,
            count: 1,
            durability: catalog.max_durability(id).unwrap_or(0),
            flag: 0,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(fang: u32) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE world_monster_loot(prototype INTEGER,coins INTEGER,drop_id INTEGER);
             CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER);
             CREATE TABLE world_drop_groups(group_id INTEGER,slot INTEGER,item INTEGER);
             CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT);
             CREATE TABLE world_spawns(id INTEGER,zone INTEGER,prototype INTEGER,name TEXT,level INTEGER,monster INTEGER);
             CREATE TABLE world_boss_members(entity_id INTEGER,pool_id INTEGER);
             INSERT INTO world_monster_loot VALUES(100,10,1),(200,10,2),(300,10,2);
             INSERT INTO world_drop_rules VALUES(1,2,{fang},100),(2,2,{fang},5000);
             INSERT INTO world_spawns VALUES(1,21,100,'Worm',5,1),(2,21,100,'Worm',5,1),(3,1,200,'King',60,1);
             INSERT INTO world_boss_members VALUES(3,1);"
        ))
        .unwrap();
        db
    }

    #[test]
    fn a_name_lists_its_items_and_the_monsters_that_drop_them() {
        let Ok(catalog) = ItemCatalog::load(&reko_common::game_dir()) else {
            return;
        };
        let valid = catalog.loot_item_ids();
        // Shard (+1), a sword.
        let shard = 111_210_001;
        assert!(valid.contains(&shard));
        let finder = Finder::load(&fixture(shard), &catalog, &valid).unwrap();
        let find = |f: Filters| finder.search(&catalog, &f);
        let by = |name: &str| Filters {
            name: name.into(),
            ..Default::default()
        };
        let hits = find(by("SHARD"));
        let rows = hits["rows"].as_array().unwrap();
        assert!(rows.len() > 1, "{hits}");
        assert!(
            rows.iter()
                .all(|r| r["name"].as_str().unwrap().to_lowercase().contains("shard"))
        );
        // What drops is first; the monster that stands nowhere is not counted.
        assert_eq!(rows[0]["monsters"], 2);
        assert_eq!(rows[1]["monsters"], 0);
        let dropped = find(Filters {
            dropped: true,
            ..by("shard")
        });
        assert_eq!(dropped["total"], 1);
        assert_eq!(find(by(&shard.to_string()))["total"], 1);

        let index = rows[0]["index"].as_u64().unwrap() as usize;
        let list = finder.droppers(index, None).unwrap();
        let rows = list["rows"].as_array().unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["King", "Worm", "Monster 300"]);
        assert_eq!(
            (&rows[0]["boss"], &rows[1]["boss"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(rows[0]["one_in"], "1 in 2.0");
        assert_eq!(rows[1]["percent"], "1.00%");
        assert_eq!(
            rows[1]["zones"].as_object().unwrap().values().next(),
            Some(&json!(2))
        );
        assert!(rows[2]["zones"].as_object().unwrap().is_empty());
        let level = list["levels"][0].as_u64().unwrap() as u32;
        let of = |plus| {
            finder.droppers(index, Some(plus)).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!((of(level), of(level + 1)), (3, 0));
        assert!(finder.droppers(usize::MAX, None).is_err());
    }
}
