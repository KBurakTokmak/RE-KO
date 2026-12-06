//! Monster loot editor of the admin tool: reads and edits the world loot
//! tables of a save (`world_monster_loot`, `world_drop_rules`,
//! `world_drop_groups`), with the semantics of the server's loot book.
//!
//! A monster prototype owns coins and a drop table id. A table has five slots
//! (0..=4); each rolls on its own and fires with `chance / 10000`. Slots 0-1
//! hold either a generated-item grade code (below 100) or an item group id
//! (100 and above, exactly 30 entries, one picked per kill); slots 2-4 hold
//! the item itself. The client's loot window shows coins plus five items,
//! which is why there are only five slots. The server reads the tables at
//! startup, so edits apply after a restart.

use anyhow::{Result, ensure};
use reko_server::admin_api::search_key;
use reko_server::drop_api::{CHANCE_SCALE, GROUP_SIZE, PROCEDURAL_SLOTS, coin_range};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const SLOTS: u8 = 5;
/// New drop tables and groups get ids from these high ranges, far from the
/// ids that future world migrations will add.
pub const TABLE_ID_FLOOR: i64 = 50_000;
pub const GROUP_ID_FLOOR: i64 = 900_000;
/// Largest base coin amount accepted: above 32,767 the server pays 32,000
/// anyway, and the bound keeps `base * 100` inside 32 bits.
pub const COINS_MAX: u32 = 40_000_000;

/// Item catalog access, so the logic runs without the client tables in tests.
pub struct Items<'a> {
    pub exists: &'a dyn Fn(u32) -> bool,
    pub name: &'a dyn Fn(u32) -> Option<String>,
}

fn table_present(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn ensure_tables(conn: &Connection) -> Result<()> {
    for t in [
        "world_monster_loot",
        "world_drop_rules",
        "world_drop_groups",
    ] {
        ensure!(
            table_present(conn, t)?,
            "This save has no world loot data (missing table {t})"
        );
    }
    Ok(())
}

struct Monster {
    prototype: u16,
    name: String,
    level: Option<u8>,
}

/// Every monster prototype known from loot rows, spawns and templates.
fn monsters(conn: &Connection) -> Result<BTreeMap<u16, Monster>> {
    let mut templates: HashMap<u16, (Option<String>, Option<u8>)> = HashMap::new();
    if table_present(conn, "world_reference_rules")? {
        for row in conn
            .prepare(
                "SELECT rule_id,json_extract(data,'$.name'),json_extract(data,'$.level') \
                 FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE'",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })?
        {
            let (id, name, level) = row?;
            if let Ok(id) = u16::try_from(id) {
                templates.insert(
                    id,
                    (
                        name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
                        level.and_then(|l| u8::try_from(l).ok()),
                    ),
                );
            }
        }
    }
    let mut spawn_name: HashMap<u16, String> = HashMap::new();
    let mut spawn_level: HashMap<u16, u8> = HashMap::new();
    if table_present(conn, "world_spawns")? {
        for row in conn
            .prepare(
                "SELECT prototype,name,MAX(level) FROM world_spawns \
                 WHERE monster=1 GROUP BY prototype,name",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
        {
            let (p, name, level) = row?;
            let Ok(p) = u16::try_from(p) else { continue };
            if !name.trim().is_empty() {
                spawn_name
                    .entry(p)
                    .or_insert_with(|| name.trim().to_owned());
            }
            let l = spawn_level.entry(p).or_insert(0);
            *l = (*l).max(u8::try_from(level).unwrap_or(0));
        }
    }
    let mut ids: BTreeSet<u16> = templates.keys().copied().collect();
    ids.extend(spawn_name.keys().copied());
    ids.extend(spawn_level.keys().copied());
    ids.extend(loot_rows(conn)?.keys().copied());
    let mut out = BTreeMap::new();
    for p in ids {
        let t = templates.get(&p);
        let name = spawn_name
            .get(&p)
            .cloned()
            .or_else(|| t.and_then(|t| t.0.clone()))
            .unwrap_or_else(|| format!("Monster {p}"));
        let level = spawn_level.get(&p).copied().or_else(|| t.and_then(|t| t.1));
        out.insert(
            p,
            Monster {
                prototype: p,
                name,
                level,
            },
        );
    }
    Ok(out)
}

fn loot_rows(conn: &Connection) -> Result<BTreeMap<u16, (u32, u32)>> {
    let mut out = BTreeMap::new();
    for row in conn
        .prepare("SELECT prototype,coins,drop_id FROM world_monster_loot")?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
    {
        let (p, c, d) = row?;
        if let Ok(p) = u16::try_from(p) {
            out.insert(
                p,
                (
                    u32::try_from(c.max(0)).unwrap_or(u32::MAX),
                    u32::try_from(d.max(0)).unwrap_or(0),
                ),
            );
        }
    }
    Ok(out)
}

/// Monster search by name (case and punctuation ignored) or prototype id.
pub fn search_monsters(conn: &Connection, query: &str) -> Result<Value> {
    ensure_tables(conn)?;
    let all = monsters(conn)?;
    let loot = loot_rows(conn)?;
    let mut shared: HashMap<u32, usize> = HashMap::new();
    for (_, d) in loot.values() {
        *shared.entry(*d).or_default() += 1;
    }
    let q = query.trim();
    let key = search_key(q);
    let digits = !q.is_empty() && q.chars().all(|c| c.is_ascii_digit());
    let mut hits: Vec<&Monster> = all
        .values()
        .filter(|m| {
            if q.is_empty() {
                true
            } else if digits {
                m.prototype.to_string().starts_with(q) || search_key(&m.name).contains(&key)
            } else {
                !key.is_empty() && search_key(&m.name).contains(&key)
            }
        })
        .collect();
    hits.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then(a.prototype.cmp(&b.prototype))
    });
    let total = hits.len();
    let rows: Vec<Value> = hits
        .into_iter()
        .take(200)
        .map(|m| {
            let l = loot.get(&m.prototype);
            json!({"prototype": m.prototype, "name": m.name, "level": m.level,
                   "coins": l.map(|l| l.0), "drop_id": l.map(|l| l.1),
                   "has_loot": l.is_some(),
                   "sharing": l.map_or(0, |l| if l.1 == 0 { 1 } else { shared[&l.1] })})
        })
        .collect();
    Ok(json!({"total": total, "monsters": rows}))
}

fn group_entries(conn: &Connection, id: u32) -> Result<Vec<u32>> {
    let mut v = Vec::new();
    for row in conn
        .prepare("SELECT item FROM world_drop_groups WHERE group_id=?1 ORDER BY slot")?
        .query_map([id], |r| r.get::<_, i64>(0))?
    {
        v.push(u32::try_from(row?.max(0)).unwrap_or(0));
    }
    Ok(v)
}

fn name_json(items: &Items, id: u32) -> Value {
    if id == 0 {
        Value::Null
    } else {
        (items.name)(id).map_or(Value::Null, Value::from)
    }
}

/// Tables (drop id, slot) that reference `group` in a procedural slot.
fn group_tables(conn: &Connection, group: u32) -> Result<BTreeSet<u32>> {
    let mut v = BTreeSet::new();
    for row in conn
        .prepare("SELECT DISTINCT drop_id FROM world_drop_rules WHERE item=?1 AND slot<?2")?
        .query_map(params![group, PROCEDURAL_SLOTS], |r| r.get::<_, i64>(0))?
    {
        v.insert(u32::try_from(row?).unwrap_or(0));
    }
    Ok(v)
}

/// One group with its entries, distinct items and weights.
pub fn group_json(conn: &Connection, items: &Items, id: u32) -> Result<Value> {
    ensure_tables(conn)?;
    let entries = group_entries(conn, id)?;
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    for e in &entries {
        *counts.entry(*e).or_default() += 1;
    }
    let distinct: Vec<Value> = counts
        .iter()
        .map(|(item, n)| {
            json!({"item": item, "name": name_json(items, *item),
                   "valid": *item == 0 || (items.exists)(*item), "count": n,
                   "weight": *n as f64 / GROUP_SIZE as f64})
        })
        .collect();
    Ok(json!({
        "id": id, "exists": !entries.is_empty(), "size": entries.len(),
        "ok": entries.len() == GROUP_SIZE,
        "entries": entries.iter().enumerate().map(|(i, item)| json!({
            "index": i, "item": item, "name": name_json(items, *item),
            "valid": *item == 0 || (items.exists)(*item)})).collect::<Vec<_>>(),
        "distinct": distinct,
        "tables": group_tables(conn, id)?.len(),
    }))
}

/// The monster's loot: coins, table, sharers and the five slots with their
/// per-kill probabilities.
pub fn monster_json(conn: &Connection, items: &Items, prototype: u16) -> Result<Value> {
    ensure_tables(conn)?;
    let all = monsters(conn)?;
    let m = all
        .get(&prototype)
        .ok_or_else(|| anyhow::anyhow!("Unknown monster {prototype}"))?;
    let loot = loot_rows(conn)?;
    let row = loot.get(&prototype).copied();
    let (coins, drop_id) = row.unwrap_or((0, 0));
    let sharers: Vec<Value> = if drop_id == 0 {
        vec![]
    } else {
        loot.iter()
            .filter(|(p, (_, d))| *d == drop_id && **p != prototype)
            .map(|(p, _)| {
                json!({"prototype": p,
                       "name": all.get(p).map_or(format!("Monster {p}"), |m| m.name.clone())})
            })
            .collect()
    };
    let mut rules: BTreeMap<u8, (u32, u32)> = BTreeMap::new();
    if drop_id != 0 {
        for r in conn
            .prepare("SELECT slot,item,chance FROM world_drop_rules WHERE drop_id=?1")?
            .query_map([drop_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
        {
            let (s, i, c) = r?;
            if let Ok(s) = u8::try_from(s) {
                rules.insert(
                    s,
                    (
                        u32::try_from(i.max(0)).unwrap_or(0),
                        u32::try_from(c.max(0)).unwrap_or(0),
                    ),
                );
            }
        }
    }
    let (lo, hi) = coin_range(coins);
    let mut slots = Vec::new();
    let mut miss = 1.0f64;
    let mut generated = false;
    for slot in 0..SLOTS {
        let (item, chance) = rules.get(&slot).copied().unwrap_or((0, 0));
        let p = f64::from(chance.min(CHANCE_SCALE)) / f64::from(CHANCE_SCALE);
        let mut warning: Option<String> = None;
        let mut share = 1.0f64;
        let kind = if item == 0 {
            "empty"
        } else if slot < PROCEDURAL_SLOTS {
            if item < 100 { "generated" } else { "group" }
        } else {
            "item"
        };
        let mut v = json!({"slot": slot, "kind": kind, "item": item, "chance": chance,
            "percent": f64::from(chance) / 100.0, "probability": p,
            "one_in": (chance > 0).then(|| f64::from(CHANCE_SCALE) / f64::from(chance.min(CHANCE_SCALE)))});
        match kind {
            "item" => {
                v["name"] = name_json(items, item);
                if !(items.exists)(item) {
                    warning = Some("The client has no such item: it never drops.".into());
                }
            }
            "generated" => generated = true,
            "group" => {
                let g = group_json(conn, items, item)?;
                // Only filled, client-known entries can drop.
                share = g["entries"].as_array().map_or(0.0, |e| {
                    e.iter()
                        .filter(|x| x["item"] != json!(0) && x["valid"] == json!(true))
                        .count() as f64
                        / GROUP_SIZE as f64
                });
                if g["size"] == 0 {
                    warning = Some(format!(
                        "{item} is not an item group (it has no entries), so the server drops nothing here. Choose a group or a generated code, or move a plain item to slots 2-4."
                    ));
                } else if g["ok"] != json!(true) {
                    warning = Some(format!(
                        "Group {item} has {} entries instead of {GROUP_SIZE}: nothing drops.",
                        g["size"]
                    ));
                }
                v["group"] = g;
            }
            _ => {}
        }
        if kind != "empty" && warning.is_none() {
            miss *= 1.0 - p * share;
        }
        if let Some(w) = warning {
            v["warning"] = json!(w);
        }
        slots.push(v);
    }
    Ok(json!({
        "prototype": prototype, "name": m.name, "level": m.level,
        "has_loot": row.is_some(), "coins": coins, "coin_min": lo, "coin_max": hi,
        "drop_id": drop_id, "sharing": sharers.len(),
        "sharers": sharers.into_iter().take(200).collect::<Vec<_>>(),
        "slots": slots, "any_item": 1.0 - miss, "any_item_upper": generated,
        "reward": reward(conn, prototype)?.map(|(e, n)| json!({"exp": e, "np": n})),
        "stats": stats_json(conn, prototype)?,
    }))
}

/// Largest hit points an edit may set (the server stores a u32).
pub const HP_MAX: u32 = 2_000_000_000;
/// Largest defence or resistance an edit may set (the server stores a u16).
pub const DEFENCE_MAX: u32 = 65_535;
const RESIST_COLUMNS: [&str; 6] = [
    "fire_r",
    "cold_r",
    "lightning_r",
    "magic_r",
    "disease_r",
    "poison_r",
];

/// Hit points, defence and resistances of a monster as the live spawns hold
/// them. `null` when the monster has no spawn row (nothing to change in the
/// world). `mixed` lists fields whose spawns disagree (the first is shown).
fn stats_json(conn: &Connection, prototype: u16) -> Result<Value> {
    if !table_present(conn, "world_spawns")? {
        return Ok(Value::Null);
    }
    let mut q = conn.prepare(
        "SELECT hp,armor,fire_r,cold_r,lightning_r,magic_r,disease_r,poison_r \
         FROM world_spawns WHERE monster=1 AND prototype=?1 ORDER BY id",
    )?;
    let rows: Vec<[i64; 8]> = q
        .query_map([prototype], |r| {
            let mut a = [0i64; 8];
            for (i, v) in a.iter_mut().enumerate() {
                *v = r.get(i)?;
            }
            Ok(a)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let Some(first) = rows.first() else {
        return Ok(Value::Null);
    };
    let names = [
        "hp",
        "armor",
        "fire",
        "cold",
        "lightning",
        "magic",
        "disease",
        "poison",
    ];
    let mixed: Vec<&str> = (0..8)
        .filter(|&i| rows.iter().any(|r| r[i] != first[i]))
        .map(|i| names[i])
        .collect();
    Ok(json!({
        "spawns": rows.len(), "hp": first[0], "armor": first[1],
        "resistance": first[2..].to_vec(), "mixed": mixed,
    }))
}

/// Writes the edited stats to every spawn of the prototype, its template and
/// its reward row (strings there), in the caller's transaction.
fn set_stats(conn: &Connection, req: &MonsterSave) -> Result<()> {
    const PATHS: [&str; 6] = [
        "$.resistance[0]",
        "$.resistance[1]",
        "$.resistance[2]",
        "$.resistance[3]",
        "$.resistance[4]",
        "$.resistance[5]",
    ];
    let mut edits: Vec<(&str, &str, u32)> = Vec::new(); // (column, json path, value)
    if let Some(v) = req.hp {
        ensure!((1..=HP_MAX).contains(&v), "Hit points must be 1..={HP_MAX}");
        edits.push(("hp", "$.hp", v));
    }
    if let Some(v) = req.armor {
        ensure!(v <= DEFENCE_MAX, "Defence must be 0..={DEFENCE_MAX}");
        edits.push(("armor", "$.armor", v));
    }
    for (i, v) in req.resistance.iter().enumerate() {
        if let Some(v) = *v {
            ensure!(v <= DEFENCE_MAX, "Resistances must be 0..={DEFENCE_MAX}");
            edits.push((RESIST_COLUMNS[i], PATHS[i], v));
        }
    }
    if edits.is_empty() {
        return Ok(());
    }
    ensure!(
        table_present(conn, "world_spawns")?,
        "This save has no monster spawns"
    );
    let rules = table_present(conn, "world_reference_rules")?;
    let mut spawns = 0;
    let mut templates = 0;
    for (col, path, v) in &edits {
        spawns = conn.execute(
            &format!("UPDATE world_spawns SET {col}=?1 WHERE monster=1 AND prototype=?2"),
            params![v, req.prototype],
        )?;
        if rules {
            templates = conn.execute(
                "UPDATE world_reference_rules SET data=json_set(data,?1,?2) \
                 WHERE table_name='MONSTER_TEMPLATE' AND rule_id=?3",
                params![path, v, req.prototype],
            )?;
        }
    }
    ensure!(
        spawns + templates > 0,
        "This monster has no spawns or spawn template to change"
    );
    if rules {
        // Informational copies; the server reads only experience from here.
        for (col, key) in [("hp", "$.iHpPoint"), ("armor", "$.sAc")] {
            if let Some((_, _, v)) = edits.iter().find(|e| e.0 == col) {
                conn.execute(
                    "UPDATE world_reference_rules SET data=json_set(data,?1,CAST(?2 AS TEXT)) \
                     WHERE table_name='MONSTER_REWARD' AND rule_id=?3",
                    params![key, v, req.prototype],
                )?;
            }
        }
    }
    Ok(())
}

/// Largest experience or national points value an edit may set.
pub const REWARD_MAX: u32 = 2_000_000_000;

fn rewards_present(conn: &Connection) -> Result<bool> {
    table_present(conn, "world_reference_rules")
}

/// Experience and national points of a monster (`MONSTER_REWARD`); the values
/// are JSON strings, which the server parses as u32 on every kill.
fn reward(conn: &Connection, prototype: u16) -> Result<Option<(Option<u32>, Option<u32>)>> {
    if !rewards_present(conn)? {
        return Ok(None);
    }
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='MONSTER_REWARD' AND rule_id=?1",
            [prototype],
            |r| r.get(0),
        )
        .optional()?;
    let Some(data) = data else { return Ok(None) };
    let v: Value = serde_json::from_str(&data)?;
    let num = |k: &str| v[k].as_str().and_then(|t| t.parse::<u32>().ok());
    Ok(Some((num("iExp"), num("iLoyalty"))))
}

/// Writes one reward value as a JSON string, keeping every other key.
fn set_reward_key(conn: &Connection, prototype: u16, key: &str, value: u32) -> Result<()> {
    ensure!(
        value <= REWARD_MAX,
        "Experience and national points must be 0..={REWARD_MAX}"
    );
    let n = conn.execute(
        "UPDATE world_reference_rules SET data=json_set(data,?1,CAST(?2 AS TEXT)) \
         WHERE table_name='MONSTER_REWARD' AND rule_id=?3",
        params![format!("$.{key}"), value, prototype],
    )?;
    ensure!(
        n == 1,
        "This monster has no experience row (it gives no experience); none is created here"
    );
    Ok(())
}

fn check_multiplier(m: f64) -> Result<()> {
    ensure!(
        m.is_finite() && m > 0.0 && m <= 100.0,
        "The multiplier must be a number above 0 and at most 100"
    );
    Ok(())
}

fn scaled(old: u32, m: f64) -> u32 {
    (f64::from(old) * m)
        .round()
        .clamp(0.0, f64::from(REWARD_MAX)) as u32
}

/// Every monster reward row with a readable experience value.
fn reward_rows(conn: &Connection) -> Result<Vec<(u16, u32)>> {
    if !rewards_present(conn)? {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for row in conn
        .prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name='MONSTER_REWARD' ORDER BY rule_id")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
    {
        let (id, data) = row?;
        let exp = serde_json::from_str::<Value>(&data)
            .ok()
            .and_then(|v| v["iExp"].as_str().and_then(|t| t.parse::<u32>().ok()));
        if let (Ok(id), Some(exp)) = (u16::try_from(id), exp) {
            out.push((id, exp));
        }
    }
    Ok(out)
}

/// Before/after of a multiplier over all monster experience, without writing.
pub fn multiplier_preview(conn: &Connection, m: f64) -> Result<Value> {
    check_multiplier(m)?;
    let rows = reward_rows(conn)?;
    let names = monsters(conn).unwrap_or_default();
    let total_before: u64 = rows.iter().map(|r| u64::from(r.1)).sum();
    let total_after: u64 = rows.iter().map(|r| u64::from(scaled(r.1, m))).sum();
    let mut examples: Vec<&(u16, u32)> = rows.iter().filter(|r| r.1 > 0).collect();
    examples.sort_by_key(|r| std::cmp::Reverse(r.1));
    let step = (examples.len() / 6).max(1);
    let examples: Vec<Value> = examples
        .into_iter()
        .step_by(step)
        .take(6)
        .map(|r| {
            json!({"prototype": r.0,
                   "name": names.get(&r.0).map_or(format!("Monster {}", r.0), |n| n.name.clone()),
                   "before": r.1, "after": scaled(r.1, m)})
        })
        .collect();
    let affected = rows.iter().filter(|r| r.1 > 0).count();
    // Zero is permanent (no later multiplier restores it); the clamp loses the excess.
    let become_zero = rows
        .iter()
        .filter(|r| r.1 > 0 && scaled(r.1, m) == 0)
        .count();
    let clamped = rows
        .iter()
        .filter(|r| f64::from(r.1) * m > f64::from(REWARD_MAX))
        .count();
    Ok(json!({"monsters": rows.len(), "affected": affected,
              "already_zero": rows.len() - affected,
              "become_zero": become_zero, "clamped": clamped,
              "total_before": total_before,
              "total_after": total_after, "examples": examples}))
}

/// Multiplies the experience of every monster in the caller's transaction:
/// new = round(old x m), clamped to 0..=REWARD_MAX. Values stay JSON strings.
pub fn apply_multiplier(conn: &Connection, m: f64) -> Result<usize> {
    check_multiplier(m)?;
    let rows = reward_rows(conn)?;
    for (id, old) in &rows {
        set_reward_key(conn, *id, "iExp", scaled(*old, m))?;
    }
    Ok(rows.len())
}

fn max_of(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<i64> {
    Ok(conn.query_row(sql, p, |r| r.get(0))?)
}

fn next_table_id(conn: &Connection) -> Result<u32> {
    let a = max_of(
        conn,
        "SELECT COALESCE(MAX(drop_id),0) FROM world_monster_loot",
        [],
    )?;
    let b = max_of(
        conn,
        "SELECT COALESCE(MAX(drop_id),0) FROM world_drop_rules",
        [],
    )?;
    Ok(u32::try_from((a.max(b) + 1).max(TABLE_ID_FLOOR))?)
}

/// Next group id above every existing group (from [`GROUP_ID_FLOOR`] up, so
/// it is always at least 100 and never reads as a generated-item grade), not
/// referenced by any slot 0-1 rule (some old rules there hold plain item ids,
/// which are no groups) and not in `reserved`.
pub fn next_group_id_excluding(conn: &Connection, reserved: &BTreeSet<u32>) -> Result<u32> {
    let top = max_of(
        conn,
        "SELECT COALESCE(MAX(group_id),0) FROM world_drop_groups",
        [],
    )?;
    let mut referenced = BTreeSet::new();
    for row in conn
        .prepare("SELECT DISTINCT item FROM world_drop_rules WHERE slot<?1 AND item>=100")?
        .query_map([PROCEDURAL_SLOTS], |r| r.get::<_, i64>(0))?
    {
        referenced.insert(row?);
    }
    let mut id = (top + 1).max(GROUP_ID_FLOOR);
    while referenced.contains(&id) || reserved.contains(&u32::try_from(id)?) {
        id += 1;
    }
    Ok(u32::try_from(id)?)
}

pub fn next_group_id(conn: &Connection) -> Result<u32> {
    next_group_id_excluding(conn, &BTreeSet::new())
}

/// Repeats `items` round-robin up to a full group so each gets equal weight
/// (as far as 30 divides evenly).
pub fn fill_round_robin(items: &[u32]) -> Result<Vec<u32>> {
    ensure!(!items.is_empty(), "Give at least one item");
    ensure!(
        items.len() <= GROUP_SIZE,
        "A group holds at most {GROUP_SIZE} entries ({} given)",
        items.len()
    );
    Ok((0..GROUP_SIZE).map(|i| items[i % items.len()]).collect())
}

#[derive(Debug, Clone, Deserialize)]
pub struct SlotEdit {
    pub slot: u8,
    /// 0 empties the slot.
    pub item: u32,
    /// Out of 10000.
    pub chance: u32,
    /// Declared type: `empty`, `generated`, `group` (slots 0-1) or `item`
    /// (slots 2-4). When absent it is inferred from the slot and value.
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupEdit {
    /// Existing group, or a new id (from `next_group_id`).
    pub group_id: u32,
    pub entries: Vec<u32>,
    /// Write a new group and repoint this monster's table to it.
    #[serde(default)]
    pub copy: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MonsterSave {
    pub prototype: u16,
    pub coins: Option<u32>,
    /// Give this monster its own copy of a shared table first.
    #[serde(default)]
    pub copy_table: bool,
    #[serde(default)]
    pub slots: Vec<SlotEdit>,
    #[serde(default)]
    pub groups: Vec<GroupEdit>,
    /// New experience per kill; the monster must already have a reward row.
    #[serde(default)]
    pub exp: Option<u32>,
    #[serde(default)]
    pub np: Option<u32>,
    /// New hit points for every spawn of the monster (restart needed).
    #[serde(default)]
    pub hp: Option<u32>,
    #[serde(default)]
    pub armor: Option<u32>,
    /// Fire, cold, lightning, magic, disease, poison; null entries stay.
    #[serde(default)]
    pub resistance: [Option<u32>; 6],
}

/// Entries must be 30 and known to the client; unchanged entries of an
/// existing group pass (old data may name items the client lacks).
fn check_group_entries(items: &Items, entries: &[u32], previous: &[u32]) -> Result<()> {
    ensure!(
        entries.len() == GROUP_SIZE,
        "A group needs exactly {GROUP_SIZE} entries (got {}); the server ignores any other size",
        entries.len()
    );
    for (i, e) in entries.iter().enumerate() {
        if *e == 0 || previous.get(i) == Some(e) {
            continue;
        }
        ensure!(
            (items.exists)(*e),
            "Item {e} is not in the client item table"
        );
    }
    Ok(())
}

/// Applies a monster loot edit in the caller's transaction. Returns the new
/// ids for the page.
pub fn save_monster(conn: &Connection, items: &Items, req: &MonsterSave) -> Result<Value> {
    ensure_tables(conn)?;
    ensure!(
        monsters(conn)?.contains_key(&req.prototype),
        "Unknown monster {}",
        req.prototype
    );
    if let Some(c) = req.coins {
        ensure!(c <= COINS_MAX, "Coins must be 0..={COINS_MAX}");
    }
    let mut seen = BTreeSet::new();
    for s in &req.slots {
        ensure!(
            s.slot < SLOTS,
            "Slot {} does not exist: slots are 0..={}",
            s.slot,
            SLOTS - 1
        );
        ensure!(seen.insert(s.slot), "Slot {} appears twice", s.slot);
        ensure!(
            s.chance <= CHANCE_SCALE,
            "Chance must be 0..={CHANCE_SCALE} (out of {CHANCE_SCALE})"
        );
    }
    let mut group_seen = BTreeSet::new();
    for g in &req.groups {
        ensure!(
            g.group_id >= 100,
            "Group ids start at 100 (lower numbers are generated-item grades)"
        );
        ensure!(
            group_seen.insert(g.group_id),
            "Group {} appears twice",
            g.group_id
        );
    }

    let loot = loot_rows(conn)?;
    let (mut coins, mut drop_id) = loot.get(&req.prototype).copied().unwrap_or((0, 0));
    let sharers = if drop_id == 0 {
        0
    } else {
        loot.values().filter(|l| l.1 == drop_id).count()
    };
    let mut created_table = None;
    // Table 0 means "no table": such a monster always gets its own. Copying a
    // group on a shared table needs its own table too, or the repoint would
    // rewrite the shared one.
    let shared = sharers > 1;
    let copy_tbl =
        drop_id == 0 || (shared && (req.copy_table || req.groups.iter().any(|g| g.copy)));
    // Once the table is a copy, every group it edits must be copied as well,
    // or the monsters still on the old table would change with it.
    let force_group_copy = shared && copy_tbl;
    if copy_tbl {
        let new_id = next_table_id(conn)?;
        if drop_id != 0 {
            conn.execute(
                "INSERT INTO world_drop_rules(drop_id,slot,item,chance) \
                 SELECT ?1,slot,item,chance FROM world_drop_rules WHERE drop_id=?2",
                params![new_id, drop_id],
            )?;
        }
        drop_id = new_id;
        created_table = Some(new_id);
    }
    if let Some(c) = req.coins {
        coins = c;
    }
    conn.execute(
        "INSERT INTO world_monster_loot(prototype,coins,drop_id) VALUES (?1,?2,?3) \
         ON CONFLICT(prototype) DO UPDATE SET coins=excluded.coins, drop_id=excluded.drop_id",
        params![req.prototype, coins, drop_id],
    )?;

    // Groups first: slots may refer to groups created here.
    let mut repoint: HashMap<u32, u32> = HashMap::new();
    let mut created_groups = Vec::new();
    // Copies never take an id the request names for another group.
    let mut reserved: BTreeSet<u32> = req.groups.iter().map(|g| g.group_id).collect();
    for g in &req.groups {
        let previous = group_entries(conn, g.group_id)?;
        check_group_entries(items, &g.entries, &previous)?;
        ensure!(
            !g.copy || !previous.is_empty(),
            "Group {} does not exist and cannot be copied",
            g.group_id
        );
        let target = if (g.copy || force_group_copy) && !previous.is_empty() {
            let id = next_group_id_excluding(conn, &reserved)?;
            reserved.insert(id);
            repoint.insert(g.group_id, id);
            created_groups.push(id);
            id
        } else {
            if previous.is_empty() {
                created_groups.push(g.group_id);
            }
            g.group_id
        };
        conn.execute("DELETE FROM world_drop_groups WHERE group_id=?1", [target])?;
        for (i, e) in g.entries.iter().enumerate() {
            conn.execute(
                "INSERT INTO world_drop_groups(group_id,slot,item) VALUES (?1,?2,?3)",
                params![target, i, e],
            )?;
        }
    }
    // A copied group replaces the old id in this monster's own table, also in
    // slots the request leaves alone.
    for (old, new) in &repoint {
        conn.execute(
            "UPDATE world_drop_rules SET item=?1 WHERE drop_id=?2 AND slot<?3 AND item=?4",
            params![new, drop_id, PROCEDURAL_SLOTS, old],
        )?;
    }

    for s in &req.slots {
        let item = repoint.get(&s.item).copied().unwrap_or(s.item);
        let stored: Option<u32> = conn
            .query_row(
                "SELECT item FROM world_drop_rules WHERE drop_id=?1 AND slot=?2",
                params![drop_id, s.slot],
                |r| r.get(0),
            )
            .optional()?;
        // A slot that keeps its stored value passes unchecked: old data may
        // hold ids the editor would refuse (the page shows a warning).
        let unchanged = stored == Some(item);
        if let Some(kind) = s.kind.as_deref() {
            let ok = match kind {
                "empty" => item == 0,
                "generated" => s.slot < PROCEDURAL_SLOTS && (1..100).contains(&item),
                "group" => s.slot < PROCEDURAL_SLOTS && item >= 100,
                "item" => s.slot >= PROCEDURAL_SLOTS && item != 0,
                _ => false,
            };
            ensure!(
                ok || unchanged,
                "Slot {}: '{kind}' does not fit item/group number {item} (groups start at 100, generated codes are 1-99; slots 0-1 take groups or generated codes, slots 2-4 items)",
                s.slot
            );
        }
        if item == 0 {
            conn.execute(
                "DELETE FROM world_drop_rules WHERE drop_id=?1 AND slot=?2",
                params![drop_id, s.slot],
            )?;
            continue;
        }
        if unchanged {
        } else if s.slot < PROCEDURAL_SLOTS {
            if item >= 100 {
                ensure!(
                    group_entries(conn, item)?.len() == GROUP_SIZE,
                    "Slot {}: group {item} must exist with exactly {GROUP_SIZE} entries",
                    s.slot
                );
            }
        } else {
            ensure!(
                (items.exists)(item),
                "Slot {}: item {item} is not in the client item table",
                s.slot
            );
        }
        conn.execute(
            "INSERT INTO world_drop_rules(drop_id,slot,item,chance) VALUES (?1,?2,?3,?4) \
             ON CONFLICT(drop_id,slot) DO UPDATE SET item=excluded.item, chance=excluded.chance",
            params![drop_id, s.slot, item, s.chance],
        )?;
    }
    if let Some(exp) = req.exp {
        set_reward_key(conn, req.prototype, "iExp", exp)?;
    }
    if let Some(np) = req.np {
        set_reward_key(conn, req.prototype, "iLoyalty", np)?;
    }
    set_stats(conn, req)?;
    Ok(
        json!({"drop_id": drop_id, "created_table": created_table, "created_groups": created_groups}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exists(id: u32) -> bool {
        (100_000_000..1_000_000_000).contains(&id)
    }
    fn name(id: u32) -> Option<String> {
        exists(id).then(|| format!("Item {id}"))
    }
    const ITEMS: Items = Items {
        exists: &exists,
        name: &name,
    };

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_monster_loot (prototype INTEGER PRIMARY KEY, coins INTEGER NOT NULL, drop_id INTEGER NOT NULL);
             CREATE TABLE world_drop_rules (drop_id INTEGER NOT NULL, slot INTEGER NOT NULL, item INTEGER NOT NULL, chance INTEGER NOT NULL, PRIMARY KEY(drop_id,slot));
             CREATE TABLE world_drop_groups (group_id INTEGER NOT NULL, slot INTEGER NOT NULL, item INTEGER NOT NULL, PRIMARY KEY(group_id,slot));
             CREATE TABLE world_reference_rules (table_name TEXT, rule_id INTEGER, data TEXT);
             CREATE TABLE world_spawns (id INT, monster INT, zone INT, prototype INT, name TEXT, level INT, hp INT DEFAULT 100, armor INT DEFAULT 10, fire_r INT DEFAULT 1, cold_r INT DEFAULT 2, lightning_r INT DEFAULT 3, magic_r INT DEFAULT 4, disease_r INT DEFAULT 5, poison_r INT DEFAULT 6);
             INSERT INTO world_reference_rules VALUES ('MONSTER_TEMPLATE',100,'{\"name\":\"Kecoon\",\"level\":6}');
             INSERT INTO world_reference_rules VALUES ('MONSTER_TEMPLATE',101,'{\"name\":\"Kecoon-Warrior\",\"level\":8}');
             INSERT INTO world_reference_rules VALUES ('MONSTER_TEMPLATE',102,'{\"name\":\"Bandit\",\"level\":9}');
             INSERT INTO world_monster_loot VALUES (100,1000,7),(101,2000,7);
             INSERT INTO world_drop_rules VALUES (7,0,200,5000),(7,2,389010000,2500);",
        )
        .unwrap();
        for i in 0..30 {
            db.execute(
                "INSERT INTO world_drop_groups VALUES (200,?1,?2)",
                params![i, 389_010_000 + i * 1000],
            )
            .unwrap();
        }
        db
    }

    const T: u32 = TABLE_ID_FLOOR as u32;
    const G: u32 = GROUP_ID_FLOOR as u32;
    fn slot(slot: u8, item: u32, chance: u32) -> SlotEdit {
        SlotEdit {
            slot,
            item,
            chance,
            kind: None,
        }
    }
    fn typed(slot: u8, kind: &str, item: u32, chance: u32) -> SlotEdit {
        SlotEdit {
            slot,
            item,
            chance,
            kind: Some(kind.into()),
        }
    }
    fn req(prototype: u16) -> MonsterSave {
        MonsterSave {
            prototype,
            coins: None,
            copy_table: false,
            slots: vec![],
            groups: vec![],
            exp: None,
            np: None,
            hp: None,
            armor: None,
            resistance: [None; 6],
        }
    }
    fn rule(db: &Connection, d: u32, s: u8) -> Option<(u32, u32)> {
        db.query_row(
            "SELECT item,chance FROM world_drop_rules WHERE drop_id=?1 AND slot=?2",
            params![d, s],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
    }
    fn table_of(db: &Connection, p: u16) -> u32 {
        db.query_row(
            "SELECT drop_id FROM world_monster_loot WHERE prototype=?1",
            [p],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn search_shows_sharing_and_ignores_punctuation() {
        let db = db();
        let r = search_monsters(&db, "kecoon warrior").unwrap();
        assert_eq!(r["total"], 1);
        assert_eq!(r["monsters"][0]["prototype"], 101);
        assert_eq!(r["monsters"][0]["sharing"], 2);
        let r = search_monsters(&db, "10").unwrap();
        assert_eq!(r["total"], 3);
        let m = monster_json(&db, &ITEMS, 100).unwrap();
        assert_eq!(m["sharing"], 1);
        assert_eq!(m["slots"][0]["kind"], "group");
        assert_eq!(m["slots"][0]["group"]["ok"], true);
        assert_eq!(m["slots"][2]["kind"], "item");
        assert!((m["slots"][2]["probability"].as_f64().unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(m["slots"][1]["kind"], "empty");
    }

    #[test]
    fn edits_a_slot_and_coins_in_the_shared_table() {
        let db = db();
        let mut r = req(100);
        r.coins = Some(5000);
        r.slots = vec![slot(3, 389_020_000, 10000), slot(2, 0, 0)];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(rule(&db, 7, 3), Some((389_020_000, 10000)));
        assert_eq!(rule(&db, 7, 2), None);
        let coins: u32 = db
            .query_row(
                "SELECT coins FROM world_monster_loot WHERE prototype=100",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(coins, 5000);
        assert_eq!(table_of(&db, 101), 7);
    }

    #[test]
    fn bounds_and_unknown_items_are_refused() {
        let db = db();
        for (s, i, c) in [
            (5, 389_010_000, 100),
            (2, 389_010_000, 10001),
            (2, 5, 100),
            (2, 12345, 100),
            (0, 150, 100),
        ] {
            let mut r = req(100);
            r.slots = vec![slot(s, i, c)];
            assert!(save_monster(&db, &ITEMS, &r).is_err(), "{s} {i} {c}");
        }
        let mut r = req(100);
        r.coins = Some(COINS_MAX + 1);
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        let mut r = req(100);
        r.slots = vec![slot(2, 389_010_000, 1), slot(2, 389_010_000, 2)];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        assert_eq!(rule(&db, 7, 2), Some((389_010_000, 2500)));
        assert!(save_monster(&db, &ITEMS, &req(9999)).is_err());
    }

    #[test]
    fn generated_slot_is_kept() {
        let db = db();
        let mut r = req(100);
        r.slots = vec![slot(1, 12, 3000)];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(rule(&db, 7, 1), Some((12, 3000)));
        let m = monster_json(&db, &ITEMS, 100).unwrap();
        assert_eq!(m["slots"][1]["kind"], "generated");
    }

    #[test]
    fn group_must_have_thirty_entries_and_valid_items() {
        let db = db();
        let mut r = req(100);
        r.groups = vec![GroupEdit {
            group_id: 300,
            entries: vec![389_010_000; 29],
            copy: false,
        }];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        r.groups = vec![GroupEdit {
            group_id: 300,
            entries: vec![42; 30],
            copy: false,
        }];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        r.groups = vec![GroupEdit {
            group_id: 50,
            entries: vec![389_010_000; 30],
            copy: false,
        }];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        assert!(group_entries(&db, 300).unwrap().is_empty());
        // a new group with empty filler is fine and a slot may use it
        let mut entries = vec![0; 30];
        entries[0] = 389_010_000;
        r.groups = vec![GroupEdit {
            group_id: 300,
            entries,
            copy: false,
        }];
        r.slots = vec![slot(1, 300, 100)];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(rule(&db, 7, 1), Some((300, 100)));
        // a slot pointing at a missing group is refused
        let mut r = req(100);
        r.slots = vec![slot(1, 301, 100)];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
    }

    #[test]
    fn round_robin_fill_weights_items_equally() {
        let f = fill_round_robin(&[1, 2, 3]).unwrap();
        assert_eq!(f.len(), 30);
        assert_eq!(f.iter().filter(|x| **x == 2).count(), 10);
        let f = fill_round_robin(&[9]).unwrap();
        assert!(f.iter().all(|x| *x == 9));
        assert!(fill_round_robin(&[]).is_err());
        assert!(fill_round_robin(&[1; 31]).is_err());
        let f = fill_round_robin(&[1, 2, 3, 4, 5, 6, 7]).unwrap();
        assert_eq!(f[28], 1);
    }

    #[test]
    fn copy_on_write_table_repoints_only_this_monster() {
        let db = db();
        let mut r = req(101);
        r.copy_table = true;
        r.slots = vec![slot(3, 389_020_000, 500)];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(out["created_table"], T);
        assert_eq!(table_of(&db, 101), T);
        assert_eq!(table_of(&db, 100), 7);
        assert_eq!(rule(&db, T, 0), Some((200, 5000)));
        assert_eq!(rule(&db, T, 3), Some((389_020_000, 500)));
        assert_eq!(rule(&db, 7, 3), None);
        // an unshared table is not copied again
        let mut r = req(101);
        r.copy_table = true;
        assert!(save_monster(&db, &ITEMS, &r).unwrap()["created_table"].is_null());
    }

    #[test]
    fn copy_on_write_group_repoints_the_own_table() {
        let db = db();
        let mut r = req(101);
        r.copy_table = true;
        let mut entries = group_entries(&db, 200).unwrap();
        entries[0] = 389_090_000;
        r.groups = vec![GroupEdit {
            group_id: 200,
            entries,
            copy: true,
        }];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(out["created_groups"][0], G);
        assert_eq!(rule(&db, T, 0), Some((G, 5000)));
        assert_eq!(rule(&db, 7, 0), Some((200, 5000)));
        assert_eq!(group_entries(&db, 200).unwrap()[0], 389_010_000);
        assert_eq!(group_entries(&db, G).unwrap()[0], 389_090_000);
        // an in-place edit of the original leaves the copy alone
        let mut r = req(100);
        r.groups = vec![GroupEdit {
            group_id: 200,
            entries: vec![389_030_000; 30],
            copy: false,
        }];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(group_entries(&db, 200).unwrap(), vec![389_030_000; 30]);
        assert_eq!(group_entries(&db, G).unwrap()[0], 389_090_000);
        assert_eq!(group_json(&db, &ITEMS, 200).unwrap()["tables"], 1);
        assert_eq!(next_group_id(&db).unwrap(), G + 1);
        // ids held by slot 0-1 rules are skipped (old data keeps plain item ids there)
        db.execute("INSERT INTO world_drop_rules VALUES (7,1,900001,1)", [])
            .unwrap();
        assert_eq!(next_group_id(&db).unwrap(), G + 2);
    }

    #[test]
    fn monster_without_loot_row_gets_a_new_table() {
        let db = db();
        let mut r = req(102);
        r.coins = Some(300);
        r.slots = vec![slot(4, 389_010_000, 10000)];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(out["drop_id"], T);
        assert_eq!(table_of(&db, 102), T);
        assert_eq!(rule(&db, T, 4), Some((389_010_000, 10000)));
        let m = monster_json(&db, &ITEMS, 102).unwrap();
        assert_eq!(m["coins"], 300);
        assert_eq!(m["has_loot"], true);
        // table 0 is never edited: such a monster gets its own table
        db.execute("INSERT INTO world_monster_loot VALUES (103,0,0)", [])
            .unwrap();
        db.execute(
            "INSERT INTO world_reference_rules VALUES ('MONSTER_TEMPLATE',103,'{\"name\":\"X\"}')",
            [],
        )
        .unwrap();
        let mut r = req(103);
        r.slots = vec![slot(2, 389_010_000, 1)];
        assert_eq!(save_monster(&db, &ITEMS, &r).unwrap()["drop_id"], T + 1);
    }

    fn add_rewards(db: &Connection) {
        db.execute(
            "INSERT INTO world_reference_rules VALUES ('MONSTER_REWARD',100,'{\"iExp\":\"593\",\"iLoyalty\":\"7\",\"sName\":\"Kecoon\"}')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO world_reference_rules VALUES ('MONSTER_REWARD',101,'{\"iExp\":\"3\",\"iLoyalty\":\"0\"}')",
            [],
        )
        .unwrap();
    }
    fn exp_of(db: &Connection, p: u16) -> String {
        db.query_row(
            "SELECT json_extract(data,'$.iExp') FROM world_reference_rules WHERE table_name='MONSTER_REWARD' AND rule_id=?1",
            [p],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn single_experience_edit_keeps_keys_and_string_type() {
        let db = db();
        add_rewards(&db);
        let mut r = req(100);
        r.exp = Some(1234);
        r.np = Some(9);
        save_monster(&db, &ITEMS, &r).unwrap();
        let data: String = db
            .query_row(
                "SELECT data FROM world_reference_rules WHERE table_name='MONSTER_REWARD' AND rule_id=100",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let v: Value = serde_json::from_str(&data).unwrap();
        // the server's parse: a string that is a u32
        assert_eq!(v["iExp"].as_str().unwrap().parse::<u32>().unwrap(), 1234);
        assert_eq!(v["iLoyalty"], "9");
        assert_eq!(v["sName"], "Kecoon");
        assert_eq!(
            monster_json(&db, &ITEMS, 100).unwrap()["reward"]["exp"],
            1234
        );
        // too large, and no reward row: refused, nothing created
        let mut r = req(100);
        r.exp = Some(REWARD_MAX + 1);
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        let mut r = req(102);
        r.exp = Some(5);
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        assert!(monster_json(&db, &ITEMS, 102).unwrap()["reward"].is_null());
    }

    #[test]
    fn multiplier_rounds_clamps_and_refuses_bad_values() {
        let db = db();
        add_rewards(&db);
        db.execute(
            "INSERT INTO world_reference_rules VALUES ('MONSTER_REWARD',102,'{\"iExp\":\"1900000000\",\"iLoyalty\":\"1\"}')",
            [],
        )
        .unwrap();
        let p = multiplier_preview(&db, 0.5).unwrap();
        assert_eq!(p["monsters"], 3);
        assert_eq!(p["affected"], 3);
        assert_eq!(p["already_zero"], 0);
        assert_eq!(p["become_zero"], 0);
        let q = multiplier_preview(&db, 0.1).unwrap();
        assert_eq!(q["become_zero"], 1); // exp 3 -> 0.3 -> 0
        let q = multiplier_preview(&db, 0.01).unwrap();
        assert_eq!(q["become_zero"], 1); // only exp 3 -> 0.03 -> 0
        let q = multiplier_preview(&db, 2.0).unwrap();
        assert_eq!(q["clamped"], 1);
        db.execute(
            "INSERT INTO world_reference_rules VALUES ('MONSTER_REWARD',103,'{\"iExp\":\"0\",\"iLoyalty\":\"0\"}')",
            [],
        )
        .unwrap();
        let z = multiplier_preview(&db, 2.0).unwrap();
        assert_eq!(
            (
                z["monsters"].as_u64(),
                z["affected"].as_u64(),
                z["already_zero"].as_u64()
            ),
            (Some(4), Some(3), Some(1))
        );
        db.execute("DELETE FROM world_reference_rules WHERE rule_id=103", [])
            .unwrap();
        assert_eq!(exp_of(&db, 101), "3", "preview writes nothing");
        assert_eq!(apply_multiplier(&db, 0.5).unwrap(), 3);
        assert_eq!(exp_of(&db, 100), "297"); // 296.5 rounds up
        assert_eq!(exp_of(&db, 101), "2"); // 1.5 rounds up
        assert_eq!(exp_of(&db, 102), "950000000");
        apply_multiplier(&db, 2.0).unwrap();
        assert_eq!(exp_of(&db, 100), "594"); // not 593: rounding is lossy
        assert_eq!(exp_of(&db, 101), "4");
        apply_multiplier(&db, 100.0).unwrap();
        assert_eq!(exp_of(&db, 102), "2000000000", "clamped");
        let data: String = db
            .query_row(
                "SELECT data FROM world_reference_rules WHERE rule_id=100 AND table_name='MONSTER_REWARD'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let v: Value = serde_json::from_str(&data).unwrap();
        assert!(v["iExp"].as_str().unwrap().parse::<u32>().is_ok());
        assert_eq!(v["iLoyalty"], "7");
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 100.5] {
            assert!(apply_multiplier(&db, bad).is_err(), "{bad}");
            assert!(multiplier_preview(&db, bad).is_err(), "{bad}");
        }
    }

    fn old_group(db: &Connection) -> Vec<u32> {
        group_entries(db, 200).unwrap()
    }

    #[test]
    fn table_copy_never_edits_the_shared_group() {
        let db = db();
        let before = old_group(&db);
        let mut r = req(101);
        r.copy_table = true;
        // the request asks for an in-place edit, but the table is a copy
        r.groups = vec![GroupEdit {
            group_id: 200,
            entries: vec![389_030_000; 30],
            copy: false,
        }];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(old_group(&db), before);
        assert_eq!(rule(&db, 7, 0), Some((200, 5000)));
        let g = out["created_groups"][0].as_u64().unwrap() as u32;
        assert_eq!(rule(&db, T, 0), Some((g, 5000)));
        assert_eq!(group_entries(&db, g).unwrap(), vec![389_030_000; 30]);
    }

    #[test]
    fn group_copy_on_a_shared_table_copies_the_table_too() {
        let db = db();
        let before = old_group(&db);
        let mut r = req(101);
        r.groups = vec![GroupEdit {
            group_id: 200,
            entries: vec![389_030_000; 30],
            copy: true,
        }];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(out["created_table"], T);
        assert_eq!(table_of(&db, 100), 7);
        assert_eq!(rule(&db, 7, 0), Some((200, 5000)));
        assert_eq!(old_group(&db), before);
    }

    #[test]
    fn copied_group_ids_do_not_collide_with_new_groups() {
        let db = db();
        let mut r = req(100);
        r.slots = vec![slot(1, G, 100)];
        r.groups = vec![
            GroupEdit {
                group_id: 200,
                entries: vec![389_030_000; 30],
                copy: true,
            },
            // the id the next copy would take
            GroupEdit {
                group_id: G,
                entries: vec![389_040_000; 30],
                copy: false,
            },
        ];
        let out = save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(group_entries(&db, G).unwrap(), vec![389_040_000; 30]);
        assert_eq!(out["created_groups"][0], G + 1);
        assert_eq!(group_entries(&db, G + 1).unwrap(), vec![389_030_000; 30]);
    }

    #[test]
    fn quest_items_above_900_million_are_valid_loot() {
        let db = db();
        let mut r = req(100);
        r.slots = vec![slot(4, 910_042_000, 100)];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(rule(&db, 7, 4), Some((910_042_000, 100)));
        let m = monster_json(&db, &ITEMS, 100).unwrap();
        assert!(m["slots"][4]["warning"].is_null());
    }

    #[test]
    fn unchanged_legacy_slots_pass_and_changed_ones_are_checked() {
        let db = db();
        // legacy data: a plain item id in slot 1 (no such group)
        db.execute(
            "INSERT INTO world_drop_rules VALUES (7,1,330620270,100)",
            [],
        )
        .unwrap();
        let mut r = req(100);
        r.coins = Some(5);
        r.slots = vec![
            typed(0, "group", 200, 5000),
            typed(1, "group", 330_620_270, 100),
            typed(2, "item", 389_010_000, 2500),
        ];
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(rule(&db, 7, 1), Some((330_620_270, 100)));
        // changing its chance keeps it valid too; pointing to another missing group does not
        r.slots = vec![typed(1, "group", 330_620_271, 100)];
        assert!(save_monster(&db, &ITEMS, &r).is_err());
        assert_eq!(rule(&db, 7, 1), Some((330_620_270, 100)));
    }

    #[test]
    fn declared_slot_type_must_fit_the_number() {
        let db = db();
        for bad in [
            typed(1, "group", 50, 100),
            typed(1, "group", 0, 100),
            typed(1, "generated", 150, 100),
            typed(1, "item", 389_010_000, 100),
            typed(3, "group", 200, 100),
        ] {
            let mut r = req(100);
            r.slots = vec![bad];
            assert!(save_monster(&db, &ITEMS, &r).is_err());
        }
        let mut r = req(100);
        r.slots = vec![typed(1, "generated", 20, 100), typed(3, "empty", 0, 0)];
        save_monster(&db, &ITEMS, &r).unwrap();
    }

    #[test]
    fn at_least_one_item_counts_only_filled_group_entries() {
        let db = db();
        let mut entries = [0; 30];
        entries[0] = 389_010_000;
        db.execute("DELETE FROM world_drop_groups WHERE group_id=200", [])
            .unwrap();
        for (i, e) in entries.iter().enumerate() {
            db.execute(
                "INSERT INTO world_drop_groups VALUES (200,?1,?2)",
                params![i, e],
            )
            .unwrap();
        }
        db.execute("DELETE FROM world_drop_rules WHERE slot=2", [])
            .unwrap();
        let m = monster_json(&db, &ITEMS, 100).unwrap();
        let expect = 0.5 / 30.0;
        assert!((m["any_item"].as_f64().unwrap() - expect).abs() < 1e-9);
        assert_eq!(m["any_item_upper"], false);
    }

    #[test]
    fn a_failing_edit_is_rolled_back_by_the_transaction() {
        let mut db = db();
        let tx = db.transaction().unwrap();
        let mut r = req(101);
        r.copy_table = true;
        r.coins = Some(9);
        // the first slot is fine, the second is refused after the copy happened
        r.slots = vec![slot(3, 389_020_000, 500), slot(4, 7, 1)];
        assert!(save_monster(&tx, &ITEMS, &r).is_err());
        drop(tx);
        assert_eq!(table_of(&db, 101), 7);
        assert_eq!(rule(&db, T, 0), None);
        let coins: u32 = db
            .query_row(
                "SELECT coins FROM world_monster_loot WHERE prototype=101",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(coins, 2000);
    }

    fn stat_db() -> Connection {
        let db = db();
        db.execute_batch(
            "INSERT INTO world_spawns(id,monster,zone,prototype,name,level) VALUES (1,1,1,100,'Kecoon',6),(2,1,1,100,'Kecoon',6),(3,1,1,101,'W',8),(4,0,1,100,'Npc',1);
             UPDATE world_reference_rules SET data='{\"name\":\"Kecoon\",\"hp\":100,\"armor\":10,\"level\":6,\"resistance\":[1,2,3,4,5,6]}' WHERE table_name='MONSTER_TEMPLATE' AND rule_id=100;
             INSERT INTO world_reference_rules VALUES ('MONSTER_REWARD',100,'{\"iExp\":\"5\",\"iHpPoint\":\"100\",\"sAc\":\"10\"}');",
        )
        .unwrap();
        db
    }
    fn spawn_stats(db: &Connection, id: i64) -> Vec<i64> {
        db.query_row(
            "SELECT hp,armor,fire_r,cold_r,lightning_r,magic_r,disease_r,poison_r FROM world_spawns WHERE id=?1",
            [id],
            |r| (0..8).map(|i| r.get(i)).collect(),
        )
        .unwrap()
    }
    fn data_of(db: &Connection, t: &str, p: u16) -> Value {
        let s: String = db
            .query_row(
                "SELECT data FROM world_reference_rules WHERE table_name=?1 AND rule_id=?2",
                params![t, p],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str(&s).unwrap()
    }

    #[test]
    fn stats_edit_updates_spawns_template_and_reward() {
        let db = stat_db();
        let mut r = req(100);
        r.hp = Some(5000);
        r.armor = Some(77);
        r.resistance[3] = Some(900);
        save_monster(&db, &ITEMS, &r).unwrap();
        for id in [1, 2] {
            assert_eq!(spawn_stats(&db, id), vec![5000, 77, 1, 2, 3, 900, 5, 6]);
        }
        assert_eq!(
            spawn_stats(&db, 3),
            vec![100, 10, 1, 2, 3, 4, 5, 6],
            "other prototype"
        );
        assert_eq!(spawn_stats(&db, 4)[0], 100, "non-monster row");
        let t = data_of(&db, "MONSTER_TEMPLATE", 100);
        assert_eq!(t["hp"], json!(5000));
        assert_eq!(t["armor"], json!(77));
        assert_eq!(t["resistance"], json!([1, 2, 3, 900, 5, 6]));
        assert_eq!(
            (t["name"].as_str(), t["level"].as_i64()),
            (Some("Kecoon"), Some(6))
        );
        let w = data_of(&db, "MONSTER_REWARD", 100);
        assert_eq!(w["iHpPoint"], json!("5000"));
        assert_eq!(w["sAc"], json!("77"));
        assert_eq!(w["iExp"], json!("5"));
        let s = monster_json(&db, &ITEMS, 100).unwrap()["stats"].clone();
        assert_eq!(
            (s["hp"].clone(), s["spawns"].clone()),
            (json!(5000), json!(2))
        );
        assert_eq!(s["mixed"], json!([]));
    }

    #[test]
    fn unchanged_stats_are_not_written_and_mixed_is_reported() {
        let db = stat_db();
        db.execute("UPDATE world_spawns SET armor=99 WHERE id=2", [])
            .unwrap();
        let s = monster_json(&db, &ITEMS, 100).unwrap()["stats"].clone();
        assert_eq!(s["mixed"], json!(["armor"]));
        let mut r = req(100);
        r.hp = Some(1);
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(spawn_stats(&db, 2)[..2], [1, 99], "armor untouched");
        assert_eq!(data_of(&db, "MONSTER_TEMPLATE", 100)["armor"], json!(10));
        assert_eq!(data_of(&db, "MONSTER_REWARD", 100)["sAc"], json!("10"));
        // setting all spawns to one value resolves the disagreement
        let mut r = req(100);
        r.armor = Some(10);
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(
            monster_json(&db, &ITEMS, 100).unwrap()["stats"]["mixed"],
            json!([])
        );
    }

    #[test]
    fn stat_bounds_are_refused_and_write_nothing() {
        let db = stat_db();
        let edits: [fn(&mut MonsterSave); 4] = [
            |r| r.hp = Some(0),
            |r| r.hp = Some(HP_MAX + 1),
            |r| r.armor = Some(DEFENCE_MAX + 1),
            |r| r.resistance[5] = Some(DEFENCE_MAX + 1),
        ];
        for f in edits {
            let mut r = req(100);
            f(&mut r);
            assert!(save_monster(&db, &ITEMS, &r).is_err());
        }
        assert_eq!(spawn_stats(&db, 1), vec![100, 10, 1, 2, 3, 4, 5, 6]);
        let mut r = req(100);
        r.hp = Some(HP_MAX);
        r.armor = Some(DEFENCE_MAX);
        r.resistance[0] = Some(0);
        save_monster(&db, &ITEMS, &r).unwrap();
        // negative and fractional values do not deserialize
        assert!(serde_json::from_str::<MonsterSave>(r#"{"prototype":100,"hp":-1}"#).is_err());
        assert!(serde_json::from_str::<MonsterSave>(r#"{"prototype":100,"armor":1.5}"#).is_err());
        assert_eq!(spawn_stats(&db, 3)[0], 100);
    }

    #[test]
    fn a_template_only_monster_updates_its_template_and_one_without_either_is_refused() {
        let db = stat_db();
        let mut r = req(102);
        r.hp = Some(5);
        // 102 has a template but no spawns: the template alone is edited
        save_monster(&db, &ITEMS, &r).unwrap();
        assert_eq!(data_of(&db, "MONSTER_TEMPLATE", 102)["hp"], json!(5));
        assert!(monster_json(&db, &ITEMS, 102).unwrap()["stats"].is_null());
        db.execute("DELETE FROM world_reference_rules WHERE rule_id=102", [])
            .unwrap();
        assert!(save_monster(&db, &ITEMS, &r).is_err());
    }

    #[test]
    fn a_failing_save_rolls_stat_edits_back() {
        let mut db = stat_db();
        // One request: a valid loot edit plus an out-of-range HP. The whole
        // transaction fails and neither the loot nor the stats change.
        let tx = db.transaction().unwrap();
        let mut r = req(100);
        r.slots = vec![slot(2, 389010000, 9000)];
        r.hp = Some(2_000_000_001);
        assert!(save_monster(&tx, &ITEMS, &r).is_err());
        drop(tx); // rolled back, as SaveFile::write does on error
        let chance: u32 = db
            .query_row(
                "SELECT chance FROM world_drop_rules WHERE drop_id=7 AND slot=2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chance, 2500);
        assert_eq!(spawn_stats(&db, 1)[0], 100);
        assert_eq!(data_of(&db, "MONSTER_TEMPLATE", 100)["hp"], json!(100));
    }
}
