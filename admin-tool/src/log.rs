//! The log page: the latest anvil attempts and unique finds (`item_log`).

use crate::ops::{Slot, slot_json};
use anyhow::Result;
use reko_server::{
    admin_api::{ItemCatalog, search_key},
    drop_api::zone_name,
};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Upgrades looked at (all uniques kept are).
const LATEST: i64 = 2_000;
const PAGE: usize = 100;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// `upgrade`, `unique` or empty for both.
    kind: String,
    /// Part of the character's name.
    who: String,
    /// Part of the item's name, or an item number.
    item: String,
    /// `ok` or `burned`.
    outcome: String,
    /// `bot` or `player`.
    by: String,
    /// Only attempts that aimed at this plus level or a higher one.
    plus: Option<u32>,
    page: usize,
}

struct Row {
    at: i64,
    upgrade: bool,
    name: String,
    bot: bool,
    zone: u8,
    item: u32,
    result: u32,
    scroll: u32,
    cost: u32,
    source: String,
}

fn rows(db: &Connection, kind: &str) -> Result<Vec<Row>> {
    let mut found = Vec::new();
    for name in ["upgrade", "unique"] {
        if !kind.is_empty() && kind != name {
            continue;
        }
        let mut query = db.prepare_cached(
            "SELECT at,name,bot,zone,item,result,scroll,cost,source FROM item_log
             WHERE kind=?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let list = query.query_map(rusqlite::params![name, LATEST], |r| {
            Ok(Row {
                at: r.get(0)?,
                upgrade: name == "upgrade",
                name: r.get(1)?,
                bot: r.get(2)?,
                zone: r.get(3)?,
                item: r.get(4)?,
                result: r.get(5)?,
                scroll: r.get(6)?,
                cost: r.get(7)?,
                source: r.get(8)?,
            })
        })?;
        found.extend(list.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    // (Stable: entries of one second keep their order.)
    found.sort_by_key(|r| std::cmp::Reverse(r.at));
    Ok(found)
}

pub fn search(db: &Connection, catalog: &ItemCatalog, f: &Filters) -> Result<Value> {
    let known = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='item_log'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !known {
        return Ok(
            json!({"missing": true, "total": 0, "page": 1, "pages": 1, "rows": [], "ok": 0, "burned": 0, "uniques": 0}),
        );
    }
    let who = f.who.trim().to_lowercase();
    let key = search_key(&f.item);
    let id: Option<u32> = f.item.trim().parse().ok();
    // Few different items, many lines: each is looked up once.
    let mut names: HashMap<u32, (String, u32)> = HashMap::new();
    let mut named = |item: u32| -> (String, u32) {
        names
            .entry(item)
            .or_insert_with(|| {
                catalog.info(item).map_or_else(
                    || (String::new(), 0),
                    |i| (search_key(&i.name), i.level.unwrap_or(0)),
                )
            })
            .clone()
    };
    let hits: Vec<Row> = rows(db, &f.kind)?
        .into_iter()
        .filter(|r| {
            (who.is_empty() || r.name.to_lowercase().contains(&who))
                && (f.by.is_empty() || (f.by == "bot") == r.bot)
                && match f.outcome.as_str() {
                    "ok" => r.upgrade && r.result != 0,
                    "burned" => r.upgrade && r.result == 0,
                    _ => true,
                }
                && (key.is_empty()
                    || id == Some(r.item)
                    || id == Some(r.result)
                    || named(r.item).0.contains(&key))
                && f.plus.is_none_or(|p| {
                    r.upgrade
                        && match r.result {
                            0 => named(r.item).1 + 1 >= p,
                            made => named(made).1 >= p,
                        }
                })
        })
        .collect();
    let count = |test: fn(&Row) -> bool| hits.iter().filter(|r| test(r)).count();
    let pages = hits.len().div_ceil(PAGE).max(1);
    let page = f.page.clamp(1, pages);
    let item = |id: u32| {
        slot_json(
            catalog,
            &(id != 0).then(|| Slot {
                id,
                count: 1,
                durability: catalog.max_durability(id).unwrap_or(0),
                flag: 0,
            }),
        )
    };
    let shown: Vec<Value> = hits
        .iter()
        .skip((page - 1) * PAGE)
        .take(PAGE)
        .map(|r| {
            json!({
                "at": r.at, "upgrade": r.upgrade, "name": r.name, "bot": r.bot,
                "zone": zone_name(r.zone), "item": item(r.item), "result": item(r.result),
                "scroll": catalog.info(r.scroll).map(|i| i.name), "cost": r.cost,
                "source": r.source,
            })
        })
        .collect();
    Ok(json!({
        "total": hits.len(), "page": page, "pages": pages, "rows": shown,
        "ok": count(|r| r.upgrade && r.result != 0),
        "burned": count(|r| r.upgrade && r.result == 0),
        "uniques": count(|r| !r.upgrade),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_lists_the_latest_first_and_filters() {
        let Ok(catalog) = ItemCatalog::load(&reko_common::game_dir()) else {
            return;
        };
        let db = Connection::open_in_memory().unwrap();
        let all = Filters::default();
        assert_eq!(search(&db, &catalog, &all).unwrap()["missing"], true);
        reko_server::database::initialize(&db).unwrap();
        // Shard +1 to +2, +7 burned, a player's Scorpion Side.
        db.execute_batch(
            "INSERT INTO item_log(at,kind,name,bot,zone,item,result,scroll,cost,source) VALUES
             (10,'upgrade','Mavix',1,21,111210001,111210002,379016000,500,'shop'),
             (20,'upgrade','Orhan',1,21,111210007,0,379016000,0,'carried'),
             (15,'unique','Ahmet',0,71,155550255,0,0,0,'monster');",
        )
        .unwrap();
        let find = |f: Filters| search(&db, &catalog, &f).unwrap();
        let list = find(all);
        let names: Vec<&str> = list["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Orhan", "Ahmet", "Mavix"]);
        assert_eq!(
            (&list["ok"], &list["burned"], &list["uniques"]),
            (&json!(1), &json!(1), &json!(1))
        );
        assert!(list["rows"][0]["result"].is_null());
        assert_eq!(list["rows"][2]["result"]["id"], 111_210_002);
        let total = |f: Filters| find(f)["total"].clone();
        let with = |edit: fn(&mut Filters)| {
            let mut f = Filters::default();
            edit(&mut f);
            f
        };
        assert_eq!(total(with(|f| f.kind = "unique".into())), 1);
        assert_eq!(total(with(|f| f.who = "MAV".into())), 1);
        assert_eq!(total(with(|f| f.item = "shard".into())), 2);
        assert_eq!(total(with(|f| f.item = "155550255".into())), 1);
        assert_eq!(total(with(|f| f.outcome = "burned".into())), 1);
        assert_eq!(total(with(|f| f.by = "player".into())), 1);
        assert_eq!(total(with(|f| f.plus = Some(8))), 1);
    }
}
