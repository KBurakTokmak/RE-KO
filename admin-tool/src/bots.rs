//! Read-only snapshots of the server's saved bot populations.

use crate::ops::{BAG, INN, Slot, class_label, slot_json};
use anyhow::{Result, ensure};
use reko_server::admin_api::{
    EQUIPMENT_SLOTS, ItemCatalog, QuestTitles, Rules, STAT_NAMES, search_key, skill_budget,
    stat_budget,
};
use reko_server::drop_api::zone_name;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter, types::Value as Sql};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Running,
    Stopped,
    Snapshot,
}

impl Status {
    fn source(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Snapshot => "snapshot",
        }
    }

    fn trust_saved_online(self) -> bool {
        self != Self::Stopped
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Filters {
    name: String,
    kind: String,
    status: String,
    nation: Option<u8>,
    job: Option<u8>,
    zone: Option<u8>,
    level_min: Option<u8>,
    level_max: Option<u8>,
    sort: String,
    desc: bool,
    page: usize,
    /// Search over the items of all natural bots: name or number, grades of
    /// the extension rows, `equip`, `bag` or `inn`, and the lowest upgrade.
    item: String,
    grades: Vec<i32>,
    place: String,
    plus_min: Option<u32>,
}

const PAGE_SIZE: usize = 100;

/// The bots a filter lets through (arguments: [`Filters::values`]).
const PREDICATE: &str = " WHERE instr(lower(name),lower(?1))>0 AND (?2='' OR kind=?2)
        AND (?3 IS NULL OR nation=?3) AND level>=?4 AND level<=?5
        AND (?6 IS NULL OR (online<>0 AND ?7) = ?6)
        AND (?8 IS NULL OR job=?8) AND (?9 IS NULL OR zone=?9)";

impl Filters {
    fn values(&self, status: Status) -> Vec<Sql> {
        let number = |v: Option<u8>| v.map_or(Sql::Null, |v| Sql::Integer(v.into()));
        vec![
            Sql::Text(self.name.trim().to_owned()),
            Sql::Text(self.kind.clone()),
            number(self.nation),
            Sql::Integer(self.level_min.unwrap_or(1).into()),
            Sql::Integer(self.level_max.unwrap_or(80).into()),
            match self.status.as_str() {
                "online" => Sql::Integer(1),
                "offline" => Sql::Integer(0),
                _ => Sql::Null,
            },
            Sql::Integer(status.trust_saved_online().into()),
            number(self.job),
            number(self.zone),
        ]
    }
}

fn has(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn roster_sql(conn: &Connection) -> Result<Option<String>> {
    let mut selects = Vec::new();
    if has(conn, "natural_bots")? {
        // A bot on a trip is shown where it is, not where it will return to.
        selects.push(if has(conn, "natural_bot_away")? {
            "SELECT 'natural' AS kind,b.name AS name,nation,class,job,spec,level,xp,coins,
             ifnull(a.zone,b.zone) AS zone,area,ifnull(a.x,b.x) AS x,ifnull(a.z,b.z) AS z,
             online,updated_at,a.zone IS NOT NULL AS away
             FROM natural_bots b LEFT JOIN natural_bot_away a ON a.name=b.name AND b.online<>0"
        } else {
            "SELECT 'natural' AS kind,name,nation,class,job,spec,level,xp,coins,zone,area,x,z,online,updated_at,0 AS away FROM natural_bots"
        });
    }
    if has(conn, "hunt_bots")? {
        selects.push("SELECT 'hunter' AS kind,name,nation,class,job,spec,level,xp,NULL AS coins,zone,area,x,z,online,updated_at,0 AS away FROM hunt_bots");
    }
    Ok((!selects.is_empty()).then(|| selects.join(" UNION ALL ")))
}

fn bot_json(row: &Row<'_>, status: Status) -> rusqlite::Result<Value> {
    let class: u16 = row.get("class")?;
    let saved_online = row.get::<_, i64>("online")? != 0;
    let online = status.trust_saved_online() && saved_online;
    Ok(json!({
        "kind": row.get::<_, String>("kind")?,
        "name": row.get::<_, String>("name")?,
        "nation": row.get::<_, u8>("nation")?,
        "class": class,
        "class_label": class_label(class),
        "job": row.get::<_, u8>("job")?,
        "spec": row.get::<_, String>("spec")?,
        "level": row.get::<_, u8>("level")?,
        "xp": row.get::<_, u64>("xp")?,
        "coins": row.get::<_, Option<u64>>("coins")?,
        "zone": row.get::<_, u8>("zone")?,
        "zone_name": zone_name(row.get("zone")?),
        "area": row.get::<_, String>("area")?,
        "x": row.get::<_, f64>("x")?,
        "z": row.get::<_, f64>("z")?,
        "away": row.get::<_, i64>("away")? != 0,
        "online": online,
        "saved_online": saved_online,
        "updated_at": row.get::<_, u64>("updated_at")?,
    }))
}

fn counts(conn: &Connection, status: Status) -> Result<Value> {
    let mut result = json!({});
    let configured = has(conn, "bot_counts")?;
    for (kind, table) in [
        ("natural", Some("natural_bots")),
        ("hunter", Some("hunt_bots")),
        ("merchant", None),
    ] {
        let wanted = if configured {
            conn.query_row("SELECT count FROM bot_counts WHERE kind=?1", [kind], |r| {
                r.get::<_, u64>(0)
            })
            .optional()?
            .unwrap_or(0)
        } else {
            0
        };
        let (saved, online) = if let Some(table) = table
            && has(conn, table)?
        {
            let (total, online) = conn.query_row(
                &format!("SELECT count(*),count(CASE WHEN online<>0 THEN 1 END) FROM {table}"),
                [],
                |r| Ok((r.get::<_, u64>(0)?, r.get::<_, u64>(1)?)),
            )?;
            (
                Some(total),
                Some(if status.trust_saved_online() {
                    online
                } else {
                    0
                }),
            )
        } else {
            (None, None)
        };
        result[kind] = json!({"target": wanted, "saved": saved, "online": online});
    }
    Ok(result)
}

pub(crate) fn search(conn: &Connection, filters: &Filters, status: Status) -> Result<Value> {
    // Reading both the summary and the page in one SQLite snapshot prevents
    // a server save or logout from producing inconsistent counts.
    let tx = conn.unchecked_transaction()?;
    let summary = counts(&tx, status)?;
    let Some(roster) = roster_sql(&tx)? else {
        return Ok(
            json!({"bots": [], "zones": [], "total": 0, "pages": 1, "page": 1, "counts": summary,
            "status_source": status.source()}),
        );
    };
    let order = match filters.sort.as_str() {
        "name" => "name COLLATE NOCASE",
        "coins" => "coins",
        "online" => "(online<>0 AND ?7)",
        _ => "level",
    };
    let args = filters.values(status);
    let total: usize = tx.query_row(
        &format!("SELECT count(*) FROM ({roster}){PREDICATE}"),
        params_from_iter(&args),
        |r| r.get(0),
    )?;
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    let page = filters.page.clamp(1, pages);
    let direction = if filters.desc || filters.sort.is_empty() {
        "DESC"
    } else {
        "ASC"
    };
    let sql = format!(
        "SELECT * FROM ({roster}){PREDICATE} ORDER BY {order} {direction},name COLLATE NOCASE,kind LIMIT {PAGE_SIZE} OFFSET {}",
        (page - 1) * PAGE_SIZE
    );
    let bots = {
        let mut stmt = tx.prepare(&sql)?;
        stmt.query_map(params_from_iter(&args), |row| bot_json(row, status))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let zones = zones(&tx, &roster)?;
    tx.commit()?;
    Ok(
        json!({"bots": bots, "zones": zones, "total": total, "pages": pages, "page": page, "counts": summary,
        "status_source": status.source()}),
    )
}

/// Every zone with a bot in it, whatever the filters say.
fn zones(conn: &Connection, roster: &str) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT DISTINCT zone FROM ({roster}) ORDER BY zone"
    ))?;
    let rows = stmt.query_map([], |row| {
        let zone: u8 = row.get(0)?;
        Ok(json!({"id": zone, "name": zone_name(zone)}))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every item that fits the search in the gear, bags and banks of the bots the
/// other filters let through, the best upgrades first.
pub(crate) fn find_items(
    conn: &Connection,
    catalog: &ItemCatalog,
    filters: &Filters,
    status: Status,
) -> Result<Value> {
    let tx = conn.unchecked_transaction()?;
    let summary = counts(&tx, status)?;
    let mut sources = Vec::new();
    if has(&tx, "natural_bot_items")? {
        sources.push("SELECT name AS owner,place,slot,item_id,count,durability,flag FROM natural_bot_items WHERE item_id<>0");
    }
    if has(&tx, "natural_bot_inn")? {
        sources.push("SELECT name AS owner,'inn' AS place,slot,item_id,count,durability,flag FROM natural_bot_inn WHERE item_id<>0");
    }
    let (Some(roster), false) = (roster_sql(&tx)?, sources.is_empty()) else {
        return Ok(
            json!({"found": [], "zones": [], "total": 0, "pages": 1, "page": 1, "pieces": 0,
            "counts": summary, "status_source": status.source()}),
        );
    };
    let sources = sources.join(" UNION ALL ");
    // Which of the items there are fit; the names are in the client's tables.
    let key = search_key(&filters.item);
    let number = filters.item.trim();
    let mut fits: HashMap<u32, (String, u32)> = HashMap::new();
    let mut stmt = tx.prepare(&format!("SELECT DISTINCT item_id FROM ({sources})"))?;
    for id in stmt.query_map([], |r| r.get::<_, u32>(0))? {
        let id = id?;
        let Some((name, plus)) = catalog.display_name(id) else {
            continue;
        };
        let plus = plus.unwrap_or(0);
        let named = search_key(&name).contains(&key) || id.to_string() == number;
        let graded = filters.grades.is_empty()
            || catalog
                .details(id)
                .is_some_and(|d| filters.grades.contains(&d.grade));
        if named && graded && plus >= filters.plus_min.unwrap_or(0) {
            fits.insert(id, (name, plus));
        }
    }
    drop(stmt);
    let mut stmt = tx.prepare(&format!(
        "SELECT b.*,i.place,i.slot,i.item_id,i.count,i.durability,i.flag FROM ({sources}) i
         JOIN (SELECT * FROM ({roster}){PREDICATE} AND kind='natural') b
           ON b.name=i.owner COLLATE NOCASE
         WHERE ?10='' OR i.place=?10"
    ))?;
    let mut args = filters.values(status);
    args.push(Sql::Text(filters.place.clone()));
    let mut rows = stmt.query(params_from_iter(&args))?;
    let mut found = Vec::new();
    let mut pieces = 0u64;
    while let Some(row) = rows.next()? {
        let id: u32 = row.get("item_id")?;
        let Some((name, plus)) = fits.get(&id) else {
            continue;
        };
        let item = Slot {
            id,
            count: row.get("count")?,
            durability: row.get("durability")?,
            flag: row.get("flag")?,
        };
        pieces += u64::from(item.count);
        let owner: String = row.get("name")?;
        let level: u8 = row.get("level")?;
        found.push((
            (
                std::cmp::Reverse(*plus),
                name,
                std::cmp::Reverse(level),
                owner,
            ),
            item,
            row.get::<_, String>("place")?,
            row.get::<_, u32>("slot")?,
            bot_json(row, status)?,
        ));
    }
    drop(rows);
    drop(stmt);
    found.sort_by(|a, b| (&a.0, &a.2, a.3).cmp(&(&b.0, &b.2, b.3)));
    let total = found.len();
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    let page = filters.page.clamp(1, pages);
    let shown: Vec<Value> = found
        .into_iter()
        .skip((page - 1) * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|(_, item, place, slot, bot)| {
            json!({"bot": bot, "place": place, "slot": slot, "item": slot_json(catalog, &Some(item))})
        })
        .collect();
    let zones = zones(&tx, &roster)?;
    tx.commit()?;
    Ok(
        json!({"found": shown, "zones": zones, "total": total, "pages": pages, "page": page,
        "pieces": pieces, "counts": summary, "status_source": status.source()}),
    )
}

fn items(
    conn: &Connection,
    catalog: &ItemCatalog,
    name: &str,
    area: &str,
    size: usize,
) -> Result<Value> {
    let (table, sql) = if area == "inn" {
        (
            "natural_bot_inn",
            "SELECT slot,item_id,count,durability,flag FROM natural_bot_inn WHERE name=?1 COLLATE NOCASE AND ?2='inn'",
        )
    } else {
        (
            "natural_bot_items",
            "SELECT slot,item_id,count,durability,flag FROM natural_bot_items WHERE name=?1 COLLATE NOCASE AND place=?2",
        )
    };
    if !has(conn, table)? {
        return Ok(Value::Null);
    }
    let mut slots = vec![Value::Null; size];
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![name, area], |r| {
        Ok((
            r.get::<_, usize>(0)?,
            Slot {
                id: r.get(1)?,
                count: r.get(2)?,
                durability: r.get(3)?,
                flag: r.get(4)?,
            },
        ))
    })?;
    for row in rows {
        let (index, item) = row?;
        if let Some(slot) = slots.get_mut(index)
            && item.id != 0
        {
            *slot = slot_json(catalog, &Some(item));
        }
    }
    Ok(json!(slots))
}

fn quests(
    conn: &Connection,
    titles: &QuestTitles,
    catalog: &ItemCatalog,
    name: &str,
    class: u16,
    nation: u8,
) -> Result<Value> {
    if !has(conn, "natural_bot_quests")? {
        return Ok(Value::Null);
    }
    let mut stmt = conn.prepare(
        "SELECT q.quest,q.state,q.c1,q.c2,q.c3,q.c4,r.data
         FROM natural_bot_quests q LEFT JOIN world_reference_rules r
         ON r.table_name='QUEST_MONSTER' AND r.rule_id=q.quest
         WHERE q.name=?1 COLLATE NOCASE
         ORDER BY CASE q.state WHEN 1 THEN 0 WHEN 2 THEN 1 ELSE 2 END,q.quest",
    )?;
    let rows = stmt.query_map([name], |r| {
        Ok((
            r.get::<_, u16>(0)?,
            r.get::<_, u8>(1)?,
            [r.get::<_, u8>(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut quests = Vec::new();
    for row in rows {
        let (id, state, counts, data) = row?;
        let data = data
            .and_then(|data| serde_json::from_str::<Value>(&data).ok())
            .unwrap_or_default();
        let mut objectives = Vec::new();
        for (i, count) in counts.into_iter().enumerate() {
            let field = &data[format!("sCount{}", i + 1)];
            let required = field
                .as_u64()
                .or_else(|| field.as_str()?.trim().parse().ok());
            if required.is_some_and(|n| n > 0) || count > 0 {
                objectives.push(json!({"group":i+1,"count":count,"required":required}));
            }
        }
        let mut collections = Vec::new();
        if state == 1 {
            let job = match class % 100 {
                1 | 5 | 6 => 1,
                2 | 7 | 8 => 2,
                3 | 9 | 10 => 3,
                4 | 11 | 12 => 4,
                _ => 0,
            };
            let exchange: Option<String> = conn.query_row(
                "SELECT e.data FROM world_reference_rules h JOIN world_reference_rules e
                 ON e.table_name='ITEM_EXCHANGE' AND e.rule_id=CAST(json_extract(h.data,'$.nExchangeIndex') AS INTEGER)
                 WHERE h.table_name='QUEST_HELPER'
                 AND CAST(json_extract(h.data,'$.sEventDataIndex') AS INTEGER)=?1
                 AND CAST(json_extract(h.data,'$.bEventStatus') AS INTEGER)=1
                 AND CAST(json_extract(h.data,'$.bClass') AS INTEGER) IN (5,?2)
                 AND CAST(json_extract(h.data,'$.bNation') AS INTEGER) IN (3,?3)
                 ORDER BY CAST(json_extract(h.data,'$.bClass') AS INTEGER)=?2 DESC,
                 CAST(json_extract(h.data,'$.bNation') AS INTEGER)=?3 DESC,h.rule_id LIMIT 1",
                params![id, job, nation], |r| r.get(0),
            ).optional()?;
            if let Some(exchange) =
                exchange.and_then(|text| serde_json::from_str::<Value>(&text).ok())
                && has(conn, "natural_bot_items")?
            {
                let number = |field: &str| {
                    exchange[field]
                        .as_u64()
                        .or_else(|| exchange[field].as_str()?.trim().parse().ok())
                        .unwrap_or(0)
                };
                let mut required = std::collections::BTreeMap::<u32, u64>::new();
                for i in 1..=11 {
                    let item = number(&format!("nOriginItemNum{i}"));
                    let count = number(&format!("nOriginItemCount{i}"));
                    if item > 0
                        && count > 0
                        && let Ok(item) = u32::try_from(item)
                        && catalog.exists(item)
                    {
                        *required.entry(item).or_default() += count;
                    }
                }
                for (item, required) in required {
                    let Some(info) = catalog.info(item) else {
                        continue;
                    };
                    let count: u64 = conn.query_row(
                        "SELECT coalesce(sum(count),0) FROM natural_bot_items WHERE name=?1 COLLATE NOCASE AND place='bag' AND item_id=?2",
                        params![name,item], |r| r.get(0),
                    )?;
                    collections.push(json!({"name":info.name,"count":count,"required":required}));
                }
            }
        }
        let label = match state {
            1 => "Accepted",
            2 => "Completed",
            4 => "Re-offered",
            _ => "Unknown",
        };
        quests.push(json!({"id":id,"title":titles.title(class,nation,id),"state":label,"objectives":objectives,"collections":collections}));
    }
    Ok(json!(quests))
}

/// Where a natural bot has put its stat and skill points, and what they opened.
fn build(conn: &Connection, rules: Option<&Rules>, name: &str) -> Result<Value> {
    let Some(rules) = rules else {
        return Ok(Value::Null);
    };
    let (race, class, job, spec, level, seed) = conn.query_row(
        "SELECT race,class,job,spec,level,seed FROM natural_bots WHERE name=?1 COLLATE NOCASE",
        [name],
        |r| {
            Ok((
                r.get::<_, u8>(0)?,
                r.get::<_, u16>(1)?,
                r.get::<_, u8>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u8>(4)?,
                r.get::<_, i64>(5)? as u64,
            ))
        },
    )?;
    let Some(build) = rules.natural_build(race, class, job, &spec, level, seed) else {
        return Ok(Value::Null);
    };
    let trees = match job {
        1 => ["Attack", "Defence", "Berserker"],
        2 => ["Archery", "Assassin", "Explore"],
        3 => ["Fire", "Glacier", "Lightning"],
        _ => ["Heal", "Buff", "Debuff"],
    };
    let points = &build.skills;
    let mut skills: Vec<Value> = trees
        .into_iter()
        .chain(["Master"])
        .zip(&points[5..])
        .map(|(label, points)| json!({"label": label, "points": points}))
        .collect();
    skills.push(json!({"label": "Free", "points": points[0]}));
    let stats: Vec<Value> = STAT_NAMES
        .iter()
        .zip(build.base.iter().zip(&build.stats))
        .map(|(label, (base, now))| json!({"label": label, "base": base, "value": now, "added": now.saturating_sub(*base)}))
        .collect();
    Ok(json!({
        "stats": stats,
        "stat_budget": stat_budget(level),
        "skills": skills,
        "skill_budget": skill_budget(level),
        "learned": rules.learned_skills(class, level, build.skills),
    }))
}

pub(crate) fn detail(
    conn: &Connection,
    catalog: &ItemCatalog,
    titles: &QuestTitles,
    rules: Option<&Rules>,
    kind: &str,
    name: &str,
    status: Status,
) -> Result<Value> {
    ensure!(
        matches!(kind, "natural" | "hunter"),
        "Unknown bot population"
    );
    let tx = conn.unchecked_transaction()?;
    let roster = roster_sql(&tx)?.ok_or_else(|| anyhow::anyhow!("This save has no bot roster"))?;
    let mut bot = tx
        .query_row(
            &format!("SELECT * FROM ({roster}) WHERE kind=?1 AND name=?2 COLLATE NOCASE"),
            params![kind, name],
            |row| bot_json(row, status),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Bot not found"))?;
    bot["status_source"] = json!(status.source());
    bot["equip_names"] = json!(EQUIPMENT_SLOTS);
    if kind == "natural" {
        bot["equip"] = items(&tx, catalog, name, "equip", EQUIPMENT_SLOTS.len())?;
        bot["bag"] = items(&tx, catalog, name, "bag", BAG)?;
        bot["inn"] = items(&tx, catalog, name, "inn", INN)?;
        let class = bot["class"].as_u64().unwrap_or_default() as u16;
        let nation = bot["nation"].as_u64().unwrap_or_default() as u8;
        bot["build"] = build(&tx, rules, name)?;
        bot["np"] = crate::points::of_bot(&tx, name)?;
        bot["quests"] = quests(&tx, titles, catalog, name, class, nation)?;
    }
    tx.commit()?;
    Ok(bot)
}
// Fixtures use the real runtime table definitions, with no game server needed.
#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../crates/reko-server/src/hunt_bots.sql"))
            .unwrap();
        db.execute_batch(include_str!(
            "../../crates/reko-server/src/hunt_natural.sql"
        ))
        .unwrap();
        db.execute_batch(r#"CREATE TABLE bot_counts(kind TEXT PRIMARY KEY,count INTEGER);
            INSERT INTO bot_counts VALUES ('natural',2),('merchant',3);
            CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT);
            INSERT INTO natural_bots(name,nation,race,class,job,face,hair,level,xp,coins,zone,x,z,online,updated_at)
              VALUES('NightShift',1,2,107,2,0,0,31,125,2000,1,540,270,1,1700000000),
                    ('MoonVeil',2,13,204,4,0,0,12,960,500,21,300,350,0,1700000000);
            INSERT INTO hunt_bots(name,nation,race,class,job,spec,face,hair,level,xp,seed,zone,x,z)
              VALUES('StoneWolf',1,1,105,1,'',0,0,40,180,121,1,420,260);
            INSERT INTO natural_bot_items VALUES('NightShift','equip',6,389014000,1,1,0);
            INSERT INTO natural_bot_items VALUES('NightShift','bag',2,389014000,1,3,0);
            INSERT INTO natural_bot_inn VALUES('NightShift',191,389014000,1,7,0);
            INSERT INTO natural_bot_quests VALUES('NightShift',101,1,3,0,0,0);
            INSERT INTO natural_bot_quests VALUES('NightShift',102,2,0,0,0,0);
            INSERT INTO world_reference_rules VALUES('QUEST_MONSTER',101,'{"sCount1":"5"}');
            INSERT INTO world_reference_rules VALUES('QUEST_HELPER',1000,'{"sEventDataIndex":"101","bEventStatus":"1","bClass":"5","bNation":"3","nExchangeIndex":"12"}');
            INSERT INTO world_reference_rules VALUES('ITEM_EXCHANGE',12,'{"nOriginItemNum1":"900005000","nOriginItemCount1":"101","nOriginItemNum2":"389014000","nOriginItemCount2":"5"}');"#).unwrap();
        db
    }

    #[test]
    fn a_bot_on_a_trip_is_shown_where_it_is() {
        let db = fixture();
        db.execute_batch(
            "INSERT INTO natural_bot_away VALUES('NightShift',71,1000,1050),('MoonVeil',72,500,520)",
        )
        .unwrap();
        let there = |zone| Filters {
            zone: Some(zone),
            ..Default::default()
        };
        let result = search(&db, &there(71), Status::Running).unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["bots"][0]["name"], "NightShift");
        assert_eq!(result["bots"][0]["x"], 1000.0);
        assert_eq!(result["bots"][0]["away"], true);
        // One that logged out is at its own place.
        assert_eq!(
            search(&db, &there(72), Status::Running).unwrap()["total"],
            0
        );
        assert_eq!(
            search(&db, &there(21), Status::Running).unwrap()["total"],
            1
        );
    }

    #[test]
    fn roster_filters_separate_populations_and_saved_online_status() {
        let db = fixture();
        let result = search(&db, &Filters::default(), Status::Running).unwrap();
        assert_eq!(result["total"], 3);
        assert_eq!(result["bots"][0]["name"], "StoneWolf");
        assert_eq!(result["counts"]["natural"]["online"], 1);
        assert_eq!(result["counts"]["merchant"]["target"], 3);
        let filters = Filters {
            name: "night".into(),
            kind: "natural".into(),
            status: "online".into(),
            nation: Some(1),
            level_min: Some(30),
            ..Default::default()
        };
        let result = search(&db, &filters, Status::Running).unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["bots"][0]["coins"], 2000);
        assert_eq!(search(&db, &filters, Status::Stopped).unwrap()["total"], 0);
        let snapshot = search(&db, &filters, Status::Snapshot).unwrap();
        assert_eq!(snapshot["status_source"], "snapshot");
        assert_eq!(snapshot["bots"][0]["online"], true);
        assert_eq!(
            search(
                &Connection::open_in_memory().unwrap(),
                &Filters::default(),
                Status::Stopped
            )
            .unwrap()["total"],
            0
        );
    }

    #[test]
    fn roster_filters_by_class_and_zone_and_names_the_zones() {
        let db = fixture();
        let find = |job, zone| {
            let filters = Filters {
                job,
                zone,
                ..Default::default()
            };
            search(&db, &filters, Status::Running).unwrap()
        };
        let rogues = find(Some(2), None);
        assert_eq!(rogues["total"], 1);
        assert_eq!(rogues["bots"][0]["name"], "NightShift");
        let moradon = find(None, Some(21));
        assert_eq!(moradon["total"], 1);
        assert_eq!(moradon["bots"][0]["zone_name"], "Moradon");
        assert_eq!(find(Some(2), Some(21))["total"], 0);
        assert_eq!(
            moradon["zones"],
            json!([{"id": 1, "name": "Luferson (Karus)"}, {"id": 21, "name": "Moradon"}])
        );
    }

    #[test]
    fn an_item_is_found_on_every_bot_worn_carried_or_banked() {
        let db = fixture();
        let Ok(catalog) = ItemCatalog::load(&reko_common::game_dir()) else {
            return;
        };
        // Any unique of the item tables.
        let unique = catalog
            .loot_item_ids()
            .into_iter()
            .filter(|&id| catalog.details(id).is_some_and(|d| d.grade == 4))
            .min()
            .unwrap();
        db.execute(
            "INSERT INTO natural_bot_inn VALUES('MoonVeil',3,?1,1,1,0)",
            [unique],
        )
        .unwrap();
        let find = |filters: Filters| find_items(&db, &catalog, &filters, Status::Running).unwrap();
        let potions = find(Filters {
            item: "water of FAVORS".into(),
            ..Default::default()
        });
        assert_eq!(
            (&potions["total"], &potions["pieces"]),
            (&json!(3), &json!(11))
        );
        let banked = find(Filters {
            item: "389014000".into(),
            place: "inn".into(),
            ..Default::default()
        });
        assert_eq!(banked["total"], 1);
        assert_eq!(banked["found"][0]["slot"], 191);
        assert_eq!(banked["found"][0]["bot"]["name"], "NightShift");
        let uniques = |job| {
            find(Filters {
                grades: vec![4, 12],
                job,
                ..Default::default()
            })
        };
        assert_eq!(uniques(None)["total"], 1);
        assert_eq!(uniques(None)["found"][0]["bot"]["name"], "MoonVeil");
        assert_eq!(uniques(Some(2))["total"], 0, "the bot filters hold too");
    }

    #[test]
    fn large_rosters_paginate_without_dropping_names() {
        let db = fixture();
        for i in 0..205 {
            db.execute("INSERT INTO natural_bots(name,nation,race,class,job,face,hair,level,zone,x,z) VALUES(?1,1,1,101,1,0,0,1,21,0,0)",[format!("TestBot{i:03}")]).unwrap();
        }
        let filters = Filters {
            name: "testbot".into(),
            page: 3,
            sort: "name".into(),
            ..Default::default()
        };
        let result = search(&db, &filters, Status::Running).unwrap();
        assert_eq!(result["total"], 205);
        assert_eq!(result["pages"], 3);
        assert_eq!(result["bots"].as_array().unwrap().len(), 5);
        assert_eq!(result["bots"][0]["name"], "TestBot200");
    }

    #[test]
    fn details_expose_saved_items_bank_and_quests_without_writes() {
        let db = fixture();
        let game = reko_common::game_dir();
        let Ok(catalog) = ItemCatalog::load(&game) else {
            return;
        };
        let titles = QuestTitles::load(&game);
        let before = db.total_changes();
        let row = detail(
            &db,
            &catalog,
            &titles,
            Rules::load(&game).ok().as_ref(),
            "natural",
            "nightshift",
            Status::Running,
        )
        .unwrap();
        assert_eq!(row["name"], "NightShift");
        assert_eq!(row["equip"][6]["id"], 389014000);
        assert!(row["equip"][6]["details"]["icon"].as_u64().unwrap() > 0);
        // Every point of the level is somewhere: the save holds none of them.
        let sum = |rows: &Value, key: &str| -> u64 {
            let rows = rows.as_array().unwrap();
            rows.iter().map(|r| r[key].as_u64().unwrap()).sum()
        };
        let build = &row["build"];
        assert_eq!(build["skill_budget"], 44);
        assert_eq!(sum(&build["skills"], "points"), 44);
        assert_eq!(
            sum(&build["stats"], "added"),
            build["stat_budget"].as_u64().unwrap()
        );
        assert_eq!(row["bag"][2]["count"], 3);
        assert_eq!(row["inn"][191]["count"], 7);
        assert_eq!(row["quests"][0]["state"], "Accepted");
        assert_eq!(row["quests"][0]["objectives"][0]["count"], 3);
        assert_eq!(row["quests"][0]["objectives"][0]["required"], 5);
        assert_eq!(row["quests"][0]["collections"].as_array().unwrap().len(), 1);
        assert_eq!(row["quests"][0]["collections"][0]["count"], 3);
        assert_eq!(row["quests"][0]["collections"][0]["required"], 5);
        assert_eq!(row["quests"][1]["state"], "Completed");
        assert_eq!(row["x"], 540.0);
        let hunter = detail(
            &db,
            &catalog,
            &titles,
            Rules::load(&game).ok().as_ref(),
            "hunter",
            "StoneWolf",
            Status::Stopped,
        )
        .unwrap();
        assert!(hunter["coins"].is_null() && hunter["bag"].is_null());
        assert_eq!(db.total_changes(), before);
    }
}
