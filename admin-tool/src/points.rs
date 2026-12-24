//! The National Points page: every player character by its points.
//! Natural bots have no National Points.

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

pub fn search(db: &Connection, f: &Filters) -> Result<Value> {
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
    let mut rows = query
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
    }
}
