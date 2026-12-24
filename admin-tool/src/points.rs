//! The National Points page: player characters and natural bots by their points.

use crate::ops::{class_label, nation_of};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Value, json};

const PAGE: usize = 100;
/// What the server counts for a character without a reward row yet.
const START: u32 = 300;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// Part of the character's name.
    who: String,
    /// 1 Karus, 2 El Morad.
    nation: Option<u8>,
    /// `bot`, `player` or empty for both.
    by: String,
    /// `monthly` or, by default, the total points.
    sort: String,
    page: usize,
}

fn has(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

struct Row {
    monthly: u32,
    total: u32,
    name: String,
    nation: u8,
    json: Value,
}

/// The natural bots (one that never fought has a new character's points).
fn bots(db: &Connection) -> Result<Vec<Row>> {
    if !has(db, "natural_bots")? {
        return Ok(Vec::new());
    }
    let (points, join) = if has(db, "natural_bot_points")? {
        (
            "p.total,p.monthly,p.overall_rank,p.monthly_rank",
            " LEFT JOIN natural_bot_points p ON p.name=b.name",
        )
    } else {
        ("NULL,NULL,NULL,NULL", "")
    };
    let (clan, clans) = if has(db, "natural_bot_clans")? && has(db, "clans")? {
        (
            "k.name",
            " LEFT JOIN natural_bot_clans m ON m.name=b.name LEFT JOIN clans k ON k.id=m.clan_id",
        )
    } else {
        ("NULL", "")
    };
    let mut query = db.prepare(&format!(
        "SELECT b.name,b.nation,b.class,b.level,{points},{clan} FROM natural_bots b{join}{clans}"
    ))?;
    let rows = query.query_map([], |r| {
        let (name, nation): (String, u8) = (r.get(0)?, r.get(1)?);
        let total = r.get::<_, Option<u32>>(4)?.unwrap_or(START);
        let monthly = r.get::<_, Option<u32>>(5)?.unwrap_or(0);
        Ok(Row {
            monthly,
            total,
            nation,
            json: json!({
                "bot": true, "name": name, "nation": nation, "class": class_label(r.get(2)?),
                "level": r.get::<_, u8>(3)?, "np": total, "monthly": monthly, "admin": false,
                "rank": r.get::<_, Option<u8>>(6)?,
                "monthly_rank": r.get::<_, Option<u8>>(7)?,
                "clan": r.get::<_, Option<String>>(8)?,
            }),
            name,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One bot's points and ranks, for its own page.
pub fn of_bot(db: &Connection, name: &str) -> Result<Value> {
    let found = if has(db, "natural_bot_points")? {
        db.query_row(
            "SELECT total,monthly,overall_rank,monthly_rank FROM natural_bot_points
             WHERE name=?1 COLLATE NOCASE",
            [name],
            |r| {
                Ok(json!({
                    "total": r.get::<_, u32>(0)?, "monthly": r.get::<_, u32>(1)?,
                    "rank": r.get::<_, Option<u8>>(2)?, "monthly_rank": r.get::<_, Option<u8>>(3)?,
                }))
            },
        )
        .optional()?
    } else {
        None
    };
    Ok(found.unwrap_or_else(|| json!({"total": START, "monthly": 0})))
}

pub fn search(db: &Connection, f: &Filters) -> Result<Value> {
    let mut rows = Vec::new();
    if f.by != "bot" {
        rows = players(db)?;
    }
    if f.by != "player" {
        rows.extend(bots(db)?);
    }
    let who = f.who.trim().to_lowercase();
    rows.retain(|r| {
        (who.is_empty() || r.name.to_lowercase().contains(&who))
            && f.nation.is_none_or(|n| n == r.nation)
    });
    rows.sort_by(|a, b| {
        let key = |r: &Row| {
            if f.sort == "monthly" {
                (r.monthly, r.total)
            } else {
                (r.total, r.monthly)
            }
        };
        key(b).cmp(&key(a)).then_with(|| a.name.cmp(&b.name))
    });
    let pages = rows.len().div_ceil(PAGE).max(1);
    let page = f.page.clamp(1, pages);
    let shown: Vec<&Value> = rows
        .iter()
        .skip((page - 1) * PAGE)
        .take(PAGE)
        .map(|r| &r.json)
        .collect();
    Ok(json!({
        "total": rows.len(), "page": page, "pages": pages, "size": PAGE, "rows": shown,
    }))
}

fn players(db: &Connection) -> Result<Vec<Row>> {
    // An older save may lack some of the tables.
    let mut columns = String::new();
    let mut joins = String::new();
    for (table, alias, wanted) in [
        ("character_progress", "g", ["g.level", ""]),
        ("character_quest_rewards", "r", ["r.loyalty", "r.monthly"]),
        ("character_privileges", "p", ["p.is_admin", ""]),
        ("character_np_ranks", "n", ["n.overall", "n.monthly"]),
    ] {
        let known = has(db, table)?;
        if known {
            joins += &format!(
                " LEFT JOIN {table} {alias} ON {alias}.account=c.account AND {alias}.slot=c.slot"
            );
        }
        for column in wanted.into_iter().filter(|w| !w.is_empty()) {
            columns += if known { "," } else { ",NULL AS " };
            columns += &if known {
                column.to_owned()
            } else {
                column.replace('.', "_")
            };
        }
    }
    if has(db, "clan_members")? && has(db, "clans")? {
        columns += ",k.name";
        joins += " LEFT JOIN clan_members m ON m.account=c.account AND m.slot=c.slot
            LEFT JOIN clans k ON k.id=m.clan_id";
    } else {
        columns += ",NULL AS clan";
    }
    let mut query = db.prepare(&format!(
        "SELECT c.account,c.slot,c.name,c.race,c.class{columns} FROM lobby_characters c{joins}"
    ))?;
    let rows = query
        .query_map([], |r| {
            let (name, race): (String, u8) = (r.get(2)?, r.get(3)?);
            let total = r.get::<_, Option<u32>>(6)?.unwrap_or(START);
            let monthly = r.get::<_, Option<u32>>(7)?.unwrap_or(0);
            let nation = nation_of(race);
            Ok(Row {
                monthly,
                total,
                nation,
                json: json!({
                    "account": r.get::<_, String>(0)?, "slot": r.get::<_, u8>(1)?, "name": name,
                    "nation": nation, "class": class_label(r.get(4)?),
                    "level": r.get::<_, Option<u8>>(5)?.unwrap_or(1),
                    "np": total, "monthly": monthly,
                    "admin": r.get::<_, Option<bool>>(8)?.unwrap_or(false),
                    "rank": r.get::<_, Option<u8>>(9)?,
                    "monthly_rank": r.get::<_, Option<u8>>(10)?,
                    "clan": r.get::<_, Option<String>>(11)?,
                }),
                name,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_are_listed_by_total_or_monthly_points() {
        let db = Connection::open_in_memory().unwrap();
        // A save with nothing but the characters still lists them.
        db.execute_batch(
            "CREATE TABLE lobby_characters(account,slot,name,race,class);
             INSERT INTO lobby_characters VALUES('a',0,'Alp',1,101),('b',0,'Bora',11,201),
             ('b',1,'Cem',2,102);",
        )
        .unwrap();
        let find = |f: Filters| search(&db, &f).unwrap();
        let first = find(Filters::default());
        assert_eq!(
            (&first["total"], &first["rows"][0]["np"]),
            (&json!(3), &json!(300))
        );
        db.execute_batch(
            "CREATE TABLE character_progress(account,slot,level);
             INSERT INTO character_progress VALUES('a',0,70);
             CREATE TABLE character_quest_rewards(account,slot,loyalty,monthly);
             INSERT INTO character_quest_rewards VALUES('a',0,500,90),('b',0,900,10);
             CREATE TABLE character_privileges(account,slot,is_admin);
             INSERT INTO character_privileges VALUES('b',0,1);
             CREATE TABLE character_np_ranks(account,slot,overall,monthly);
             INSERT INTO character_np_ranks VALUES('a',0,1,2);
             CREATE TABLE clans(id,name); INSERT INTO clans VALUES(5,'Wolves');
             CREATE TABLE clan_members(account,slot,clan_id);
             INSERT INTO clan_members VALUES('a',0,5);",
        )
        .unwrap();
        let names = |v: &Value| -> Vec<String> {
            let rows = v["rows"].as_array().unwrap();
            rows.iter()
                .map(|r| r["name"].as_str().unwrap().to_owned())
                .collect()
        };
        let total = find(Filters::default());
        assert_eq!(names(&total), ["Bora", "Alp", "Cem"]);
        assert_eq!(total["rows"][0]["admin"], true);
        let alp = &total["rows"][1];
        assert_eq!(
            (
                &alp["level"],
                &alp["rank"],
                &alp["monthly_rank"],
                &alp["clan"]
            ),
            (&json!(70), &json!(1), &json!(2), &json!("Wolves"))
        );
        let monthly = find(Filters {
            sort: "monthly".into(),
            ..Default::default()
        });
        assert_eq!(names(&monthly), ["Alp", "Bora", "Cem"]);
        let karus = find(Filters {
            nation: Some(1),
            who: "AL".into(),
            ..Default::default()
        });
        assert_eq!(names(&karus), ["Alp"]);
        // The bots, from the server's own tables.
        db.execute_batch(
            "CREATE TABLE natural_bots(name,nation,class,level);
             INSERT INTO natural_bots VALUES('Rook',1,105,61),('Zed',2,205,62);
             CREATE TABLE natural_bot_points(name,total,monthly,overall_rank,monthly_rank);
             INSERT INTO natural_bot_points VALUES('Rook',700,400,2,1);",
        )
        .unwrap();
        let all = find(Filters::default());
        assert_eq!(names(&all), ["Bora", "Rook", "Alp", "Cem", "Zed"]);
        assert_eq!(
            (&all["rows"][1]["bot"], &all["rows"][1]["rank"]),
            (&json!(true), &json!(2))
        );
        let only = |by: &str| {
            find(Filters {
                by: by.into(),
                ..Default::default()
            })
        };
        assert_eq!(names(&only("bot")), ["Rook", "Zed"]);
        assert_eq!(names(&only("player")), ["Bora", "Alp", "Cem"]);
    }
}
