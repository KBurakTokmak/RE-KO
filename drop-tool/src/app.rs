//! Request routing of the drop tool: a read-only JSON API plus exports.

use crate::{
    data::{Book, Entry, GeneratedSlot, Kind, Monster, one_in, percent},
    export::{self, Row},
};
use anyhow::{Result, anyhow, bail};
use reko_server::admin_api::{ItemCatalog, family_name, search_key};
use reko_server::drop_api::zone_name;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub filename: Option<String>,
}

impl Reply {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: value.to_string().into_bytes(),
            filename: None,
        }
    }
    fn file(content_type: &'static str, filename: &str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            content_type,
            body,
            filename: Some(filename.to_owned()),
        }
    }
}

/// Droppable items grouped by in-game name (upgrade levels folded together).
struct ItemIndex {
    families: BTreeMap<String, Vec<(u32, String)>>,
}

struct Loaded {
    path: PathBuf,
    book: Book,
    items: OnceLock<ItemIndex>,
}

pub struct App {
    repo: PathBuf,
    catalog: ItemCatalog,
    loaded: Mutex<Option<Arc<Loaded>>>,
}

/// Monster filters shared by the list, the item view and the exports.
#[derive(Debug, Clone)]
pub struct Filters {
    pub q: String,
    pub spawned: bool,
    pub zone: Option<u8>,
    pub level_min: Option<u8>,
    pub level_max: Option<u8>,
    pub with_drops: bool,
}

impl Filters {
    fn parse(q: &BTreeMap<String, String>) -> Self {
        let get = |k: &str| q.get(k).map(|v| v.trim()).unwrap_or("");
        let flag = |k: &str, default: bool| match get(k) {
            "" => default,
            v => matches!(v, "1" | "true" | "on" | "yes"),
        };
        Self {
            q: get("q").to_owned(),
            spawned: flag("spawned", true),
            zone: get("zone").parse().ok(),
            level_min: get("level_min").parse().ok(),
            level_max: get("level_max").parse().ok(),
            with_drops: flag("with_drops", true),
        }
    }

    /// Matches everything (the "export all" option).
    fn all() -> Self {
        Self {
            q: String::new(),
            spawned: false,
            zone: None,
            level_min: None,
            level_max: None,
            with_drops: false,
        }
    }

    fn matches(&self, m: &Monster) -> bool {
        let key = search_key(&self.q);
        if !key.is_empty()
            && !search_key(&m.name).contains(&key)
            && self.q.trim() != m.prototype.to_string()
        {
            return false;
        }
        if self.spawned && !m.spawned() {
            return false;
        }
        if self
            .zone
            .is_some_and(|z| !m.zones.iter().any(|(id, _)| *id == z))
        {
            return false;
        }
        if (self.level_min.is_some() || self.level_max.is_some()) && m.level.is_none() {
            return false;
        }
        let level = m.level.unwrap_or(0);
        self.level_min.is_none_or(|l| level >= l) && self.level_max.is_none_or(|l| level <= l)
    }
}

fn zones_text(m: &Monster) -> String {
    m.zones
        .iter()
        .map(|(z, n)| format!("{} x{n}", zone_name(*z)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn coins_text(m: &Monster) -> String {
    let (lo, hi) = m.coin_range();
    match (lo, hi) {
        (0, 0) => String::new(),
        (lo, hi) if lo == hi => lo.to_string(),
        (lo, hi) => format!("{lo}-{hi}"),
    }
}

fn source_text(e: &Entry) -> Vec<String> {
    e.sources
        .iter()
        .map(|s| {
            let what = match s.kind {
                Kind::Item => format!("slot {}", s.slot),
                Kind::Group => format!("slot {}, item group {} (1 of 30)", s.slot, s.group),
                Kind::Generated => {
                    format!("slot {}, generated item (grade code {})", s.slot, s.group)
                }
            };
            format!("{what}: {}", percent(s.chance))
        })
        .collect()
}

fn generated_label(g: &GeneratedSlot) -> String {
    format!("Random generated item (grade code {})", g.group)
}

impl App {
    pub fn new(repo: &Path, game_dir: &Path) -> Result<Self> {
        let catalog = ItemCatalog::load(game_dir).map_err(|e| {
            anyhow!(
                "Item tables not found in the client folder '{}' ({e}). Set REKO_GAME_DIR or local-data/client-dir.txt.",
                game_dir.display()
            )
        })?;
        Ok(Self {
            repo: repo.to_path_buf(),
            catalog,
            loaded: Mutex::new(None),
        })
    }

    /// Opens a save read-only and reads its loot rules.
    pub fn open(&self, path: &Path) -> Result<Value> {
        anyhow::ensure!(path.is_file(), "File not found: {}", path.display());
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| anyhow!("Cannot open {}: {e}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let book = Book::load(&conn, self.catalog.loot_item_ids())?;
        let info = json!({
            "path": path.display().to_string(),
            "monsters": book.monsters().count(),
            "spawned": book.monsters().filter(|m| m.spawned()).count(),
        });
        *self.loaded.lock().unwrap() = Some(Arc::new(Loaded {
            path: path.to_path_buf(),
            book,
            items: OnceLock::new(),
        }));
        Ok(info)
    }

    fn candidates(&self) -> Vec<String> {
        let mut found: Vec<PathBuf> = vec![self.repo.join("reko.db")];
        for dir in [self.repo.clone(), self.repo.join("logs")] {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "db") && !found.contains(&p) {
                        found.push(p);
                    }
                }
            }
        }
        found
            .into_iter()
            .filter(|p| p.is_file())
            .map(|p| p.display().to_string())
            .collect()
    }

    fn current(&self) -> Result<Arc<Loaded>> {
        self.loaded
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("No save is loaded: select a database first"))
    }

    fn item_name(&self, id: u32) -> String {
        self.catalog
            .display_name(id)
            .map(|(name, _)| name)
            .unwrap_or_else(|| format!("Item {id}"))
    }

    fn item_label(&self, e: &Entry) -> String {
        let name = self.item_name(e.item);
        if e.qty > 1 {
            format!("{name} x{}", e.qty)
        } else {
            name
        }
    }

    fn index<'a>(&self, loaded: &'a Loaded) -> &'a ItemIndex {
        loaded.items.get_or_init(|| {
            let mut families: BTreeMap<String, Vec<(u32, String)>> = BTreeMap::new();
            let mut ids: Vec<u32> = loaded.book.droppable_items().into_iter().collect();
            ids.sort_unstable();
            for id in ids {
                let name = self.item_name(id);
                families
                    .entry(family_name(&name).to_owned())
                    .or_default()
                    .push((id, name));
            }
            ItemIndex { families }
        })
    }

    pub fn handle(&self, method: &str, path: &str, query: &str) -> Reply {
        match self.route(method, path, query) {
            Ok(reply) => reply,
            Err(error) => Reply::json(400, &json!({"error": format!("{error:#}")})),
        }
    }

    fn matching<'a>(&self, loaded: &'a Loaded, f: &Filters) -> Vec<&'a Monster> {
        loaded
            .book
            .monsters()
            .filter(|m| f.matches(m))
            .filter(|m| {
                !f.with_drops
                    || !loaded.book.entries(m, None).is_empty()
                    || !loaded.book.generated_slots(m).is_empty()
            })
            .collect()
    }

    /// Export rows: explicit drops plus one row per generated-item slot.
    fn rows(&self, loaded: &Loaded, monsters: &[&Monster]) -> Vec<Row> {
        monsters
            .iter()
            .map(|m| {
                let mut drops: Vec<(String, f64)> = loaded
                    .book
                    .entries(m, None)
                    .iter()
                    .filter(|e| e.explicit())
                    .map(|e| (self.item_label(e), e.chance))
                    .collect();
                drops.extend(
                    loaded
                        .book
                        .generated_slots(m)
                        .iter()
                        .map(|g| (generated_label(g), g.chance)),
                );
                drops.sort_by(|a, b| b.1.total_cmp(&a.1));
                Row {
                    name: m.name.clone(),
                    prototype: m.prototype,
                    level: m.level,
                    spawned: m.spawned(),
                    zones: zones_text(m),
                    coins: coins_text(m),
                    drops,
                }
            })
            .collect()
    }

    fn monster_json(&self, loaded: &Loaded, m: &Monster, desc: bool, full: bool) -> Value {
        let entries = loaded.book.entries(m, None);
        let (explicit, generated): (Vec<&Entry>, Vec<&Entry>) =
            entries.iter().partition(|e| e.explicit());
        let mut drops: Vec<Value> = explicit.iter().map(|e| self.entry_json(e)).collect();
        let mut slots: Vec<Value> = loaded
            .book
            .generated_slots(m)
            .iter()
            .map(|g| {
                json!({"slot": g.slot, "group": g.group, "label": generated_label(g),
                       "chance": g.chance, "pct": percent(g.chance), "one_in": one_in(g.chance),
                       "level": g.level, "items": g.items,
                       "yield_karus": percent(g.yield_karus),
                       "yield_el_morad": percent(g.yield_el_morad)})
            })
            .collect();
        if !desc {
            drops.reverse();
            slots.reverse();
        }
        let shown = if full {
            generated.len()
        } else {
            generated.len().min(300)
        };
        let generated_items: Vec<Value> = generated
            .iter()
            .take(shown)
            .map(|e| self.entry_json(e))
            .collect();
        json!({
            "monster": self.monster_summary(loaded, m),
            "drops": drops,
            "generated": slots,
            "generated_items": generated_items,
            "generated_items_total": generated.len(),
        })
    }

    fn monster_summary(&self, loaded: &Loaded, m: &Monster) -> Value {
        let zones: Vec<Value> = m
            .zones
            .iter()
            .map(|(z, n)| json!({"zone": z, "name": zone_name(*z), "count": n}))
            .collect();
        let drops = loaded.book.entries(m, None).len();
        json!({"prototype": m.prototype, "name": m.name, "level": m.level,
               "spawned": m.spawned(), "spawn_count": m.spawn_count(), "zones": zones,
               "coins": coins_text(m), "has_table": m.has_table, "drop_id": m.drop_id,
               "drop_count": drops})
    }

    fn entry_json(&self, e: &Entry) -> Value {
        json!({"item": e.item, "name": self.item_name(e.item), "qty": e.qty,
               "chance": e.chance, "pct": percent(e.chance), "one_in": one_in(e.chance),
               "nation": e.nation, "sources": source_text(e)})
    }

    /// Rows of the item view: every matching monster with the item's chance.
    fn item_rows(
        &self,
        loaded: &Loaded,
        q: &BTreeMap<String, String>,
        f: &Filters,
    ) -> Result<Vec<(Monster, Entry)>> {
        let index = self.index(loaded);
        let mut ids: HashSet<u32> = HashSet::new();
        if let Some(family) = q.get("family").filter(|v| !v.is_empty()) {
            let variants = index
                .families
                .get(family)
                .ok_or_else(|| anyhow!("Unknown item '{family}'"))?;
            ids.extend(variants.iter().map(|(id, _)| *id));
        }
        for id in q.get("ids").map(String::as_str).unwrap_or("").split(',') {
            if let Ok(id) = id.trim().parse::<u32>() {
                ids.insert(id);
            }
        }
        if ids.is_empty() {
            bail!("Choose an item first");
        }
        let min: f64 = q
            .get("min_chance")
            .and_then(|v| v.parse::<f64>().ok())
            .map_or(0.0, |pct| pct / 100.0);
        let mut rows = Vec::new();
        for m in loaded.book.monsters().filter(|m| f.matches(m)) {
            for e in loaded.book.entries(m, Some(&ids)) {
                if e.chance >= min {
                    rows.push((m.clone(), e));
                }
            }
        }
        let desc = q.get("sort").map(String::as_str) != Some("asc");
        rows.sort_by(|a, b| {
            let o =
                b.1.chance
                    .total_cmp(&a.1.chance)
                    .then(a.0.name.cmp(&b.0.name));
            if desc { o } else { o.reverse() }
        });
        Ok(rows)
    }

    fn route(&self, method: &str, path: &str, query: &str) -> Result<Reply> {
        let q = parse_query(query);
        let param = |name: &str| q.get(name).cloned().unwrap_or_default();
        if method != "GET" && method != "POST" {
            bail!("Unsupported method");
        }
        Ok(match path {
            "/api/state" => {
                let current = self.loaded.lock().unwrap().as_ref().map(|l| {
                    json!({"path": l.path.display().to_string(),
                           "monsters": l.book.monsters().count()})
                });
                Reply::json(
                    200,
                    &json!({"candidates": self.candidates(), "current": current}),
                )
            }
            "/api/open" => {
                // Only the page's own POST may switch the save; never a
                // network share (a foreign GET could otherwise trigger one).
                if method != "POST" {
                    bail!("Use the Load button");
                }
                let p = param("path");
                let p = p.trim().trim_matches('"');
                if p.is_empty() {
                    bail!("Enter or choose a database path");
                }
                if p.starts_with("\\\\") || p.starts_with("//") {
                    bail!("Network paths are not supported");
                }
                Reply::json(200, &self.open(Path::new(p))?)
            }
            "/api/zones" => {
                let loaded = self.current()?;
                let mut zones: BTreeMap<u8, (u32, u32)> = BTreeMap::new();
                for m in loaded.book.monsters() {
                    for (z, n) in &m.zones {
                        let e = zones.entry(*z).or_default();
                        e.0 += 1;
                        e.1 += n;
                    }
                }
                let list: Vec<Value> = zones
                    .into_iter()
                    .map(|(z, (kinds, count))| {
                        json!({"zone": z, "name": zone_name(z), "monsters": kinds, "spawns": count})
                    })
                    .collect();
                Reply::json(200, &json!(list))
            }
            "/api/monsters" => {
                let loaded = self.current()?;
                let f = Filters::parse(&q);
                let list: Vec<Value> = self
                    .matching(&loaded, &f)
                    .iter()
                    .map(|m| self.monster_summary(&loaded, m))
                    .collect();
                Reply::json(200, &json!(list))
            }
            "/api/monster" => {
                let loaded = self.current()?;
                let id: u16 = param("id").parse().map_err(|_| anyhow!("Bad monster id"))?;
                let m = loaded
                    .book
                    .monster(id)
                    .ok_or_else(|| anyhow!("Unknown monster {id}"))?;
                Reply::json(
                    200,
                    &self.monster_json(&loaded, m, param("sort") != "asc", param("full") == "1"),
                )
            }
            "/api/items" => {
                let loaded = self.current()?;
                let key = search_key(&param("q"));
                let raw = param("q");
                let id: Option<u32> = raw.trim().parse().ok();
                let index = self.index(&loaded);
                let mut list: Vec<Value> = Vec::new();
                for (family, variants) in &index.families {
                    let hit = key.is_empty()
                        || variants
                            .iter()
                            .any(|(vid, name)| search_key(name).contains(&key) || Some(*vid) == id);
                    if hit {
                        list.push(json!({"family": family, "variants": variants.len(),
                                         "ids": variants.iter().map(|(id, _)| id).collect::<Vec<_>>()}));
                    }
                    if list.len() >= 300 {
                        break;
                    }
                }
                Reply::json(200, &json!(list))
            }
            "/api/item_drops" => {
                let loaded = self.current()?;
                let f = Filters::parse(&q);
                let rows = self.item_rows(&loaded, &q, &f)?;
                let out: Vec<Value> = rows
                    .iter()
                    .map(|(m, e)| {
                        let mut v = self.entry_json(e);
                        v["monster"] = self.monster_summary(&loaded, m);
                        v
                    })
                    .collect();
                Reply::json(200, &json!(out))
            }
            "/api/export/monsters.csv" | "/api/export/monsters.pdf" => {
                let loaded = self.current()?;
                let all = param("all") == "1";
                let f = if all {
                    Filters::all()
                } else {
                    Filters::parse(&q)
                };
                let monsters = self.matching(&loaded, &f);
                let rows = self.rows(&loaded, &monsters);
                let scope = if all { "all" } else { "filtered" };
                if path.ends_with(".csv") {
                    Reply::file(
                        "text/csv; charset=utf-8",
                        &format!("reko-mob-drops-{scope}.csv"),
                        export::monsters_csv(&rows).into_bytes(),
                    )
                } else {
                    let subtitle = if all {
                        format!("all monsters ({})", rows.len())
                    } else {
                        format!("{} monsters, filtered view", rows.len())
                    };
                    Reply::file(
                        "application/pdf",
                        &format!("reko-mob-drops-{scope}.pdf"),
                        export::monsters_pdf(&rows, &subtitle),
                    )
                }
            }
            "/api/export/item.csv" => {
                let loaded = self.current()?;
                let f = Filters::parse(&q);
                let rows = self.item_rows(&loaded, &q, &f)?;
                let table: Vec<Vec<String>> = rows
                    .iter()
                    .map(|(m, e)| {
                        vec![
                            self.item_label(e),
                            e.item.to_string(),
                            m.name.clone(),
                            m.prototype.to_string(),
                            m.level.map(|l| l.to_string()).unwrap_or_default(),
                            if m.spawned() { "yes" } else { "no" }.to_owned(),
                            zones_text(m),
                            percent(e.chance).trim_end_matches('%').to_owned(),
                            one_in(e.chance),
                            source_text(e).join("; "),
                        ]
                    })
                    .collect();
                Reply::file(
                    "text/csv; charset=utf-8",
                    "reko-item-drops.csv",
                    export::table_csv(
                        &[
                            "Item",
                            "Item id",
                            "Monster",
                            "Prototype",
                            "Level",
                            "Spawned",
                            "Zones",
                            "Chance (%)",
                            "One in",
                            "Sources",
                        ],
                        &table,
                    )
                    .into_bytes(),
                )
            }
            _ => bail!("Unknown request {path}"),
        })
    }
}

pub fn parse_query(query: &str) -> BTreeMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((percent_decode(k), percent_decode(v)))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
