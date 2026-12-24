//! Request routing of the admin tool: JSON API over the operations in `ops`.

use crate::drops::{self, Items, MonsterSave};
use crate::finder::Finder;
use crate::ops::{self, Filters, Save, SlotRequest, StatsRequest};
use anyhow::{Result, anyhow, bail};
use reko_server::admin_api::{
    BaseInfo, DEFAULT_GAME_PORT, ItemCatalog, PriceRow, Rules, level_thresholds, search_key,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub struct App {
    pub repo: PathBuf,
    catalog: Mutex<ItemCatalog>,
    /// Item numbers loot may hand out (the server's own valid set).
    loot_ids: std::collections::HashSet<u32>,
    thresholds: BTreeMap<u8, u32>,
    quest_titles: reko_server::admin_api::QuestTitles,
    bases: Mutex<Vec<BaseInfo>>,
    save: Mutex<Option<Save>>,
    rules: Option<Rules>,
    /// The price list of the open save, worked out at its first use.
    prices: Mutex<Option<Vec<PriceRow>>>,
    /// The item search of the open save, built at its first use.
    finder: Mutex<Option<Finder>>,
    /// Port probed to learn whether a server is running (tests use another).
    probe_port: u16,
    /// Last probe result; each probe is a real game connection, so reuse it briefly.
    probed: Mutex<Option<(std::time::Instant, bool)>>,
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ItemFilters {
    name: String,
    id: String,
    kind: Option<i32>,
    slot: Option<i32>,
    class_family: Option<i32>,
    race: Option<i32>,
    nation: Option<u8>,
    level_min: Option<i32>,
    level_max: Option<i32>,
    attack_min: Option<i32>,
    attack_max: Option<i32>,
    defence_min: Option<i32>,
    defence_max: Option<i32>,
    stackable: Option<bool>,
    limit: Option<usize>,
}

pub(crate) fn class_family_of(item_class: i32) -> Option<i32> {
    match item_class {
        1..=4 => Some(item_class),
        5 | 6 => Some(1),
        7 | 8 => Some(2),
        9 | 10 => Some(3),
        11 | 12 => Some(4),
        _ => None,
    }
}

fn matches_filters(b: &BaseInfo, f: &ItemFilters) -> bool {
    let key = search_key(&f.name);
    if !key.is_empty() && !search_key(&b.name).contains(&key) {
        return false;
    }
    if !f.id.trim().is_empty() && !b.base_id.to_string().starts_with(f.id.trim()) {
        return false;
    }
    if f.kind.is_some_and(|k| k != b.kind) || f.slot.is_some_and(|s| s != b.slot) {
        return false;
    }
    if let Some(family) = f.class_family
        && b.class != 0
        && class_family_of(b.class) != Some(family)
    {
        return false;
    }
    let race_ok = |race: i32| b.race == 0 || b.race >= 100 || b.race == race;
    if f.race.is_some_and(|r| !race_ok(r)) {
        return false;
    }
    if let Some(nation) = f.nation
        && !(b.race == 0 || b.race >= 100 || (b.race < 10) == (nation == 1))
    {
        return false;
    }
    let range = |value: i32, min: Option<i32>, max: Option<i32>| {
        min.is_none_or(|m| value >= m) && max.is_none_or(|m| value <= m)
    };
    range(b.min_level, f.level_min, f.level_max)
        && range(b.attack, f.attack_min, f.attack_max)
        && range(b.defence, f.defence_min, f.defence_max)
        && f.stackable.is_none_or(|s| s == b.stackable)
}

impl App {
    pub fn new(repo: &Path, game_dir: &Path) -> Result<Self> {
        let catalog = ItemCatalog::load(game_dir).map_err(|e| {
            anyhow!(
                "Item tables not found in the client folder '{}' ({e}). Set REKO_GAME_DIR or local-data/client-dir.txt.",
                game_dir.display()
            )
        })?;
        let thresholds = level_thresholds(game_dir)?;
        let bases = catalog.bases();
        Ok(Self {
            repo: repo.to_path_buf(),
            loot_ids: catalog.loot_item_ids(),
            catalog: Mutex::new(catalog),
            thresholds,
            quest_titles: reko_server::admin_api::QuestTitles::load(game_dir),
            bases: Mutex::new(bases),
            save: Mutex::new(None),
            rules: Rules::load(game_dir).ok(),
            prices: Mutex::new(None),
            finder: Mutex::new(None),
            probe_port: DEFAULT_GAME_PORT,
            probed: Mutex::new(None),
        })
    }

    /// Whether a server accepts connections on the game port. Online marks are
    /// only believed while it does (a killed server leaves them behind).
    pub fn server_running(&self) -> bool {
        let mut probed = self.probed.lock().unwrap();
        if let Some((at, running)) = *probed
            && at.elapsed() < std::time::Duration::from_secs(3)
        {
            return running;
        }
        let running = probe(self.probe_port);
        *probed = Some((std::time::Instant::now(), running));
        running
    }

    fn bot_status(&self, save: &Save, running: bool) -> crate::bots::Status {
        let active = save
            .path
            .canonicalize()
            .ok()
            .zip(self.repo.join("reko.db").canonicalize().ok())
            .is_some_and(|(a, b)| a == b);
        if !active {
            crate::bots::Status::Snapshot
        } else if running {
            crate::bots::Status::Running
        } else {
            crate::bots::Status::Stopped
        }
    }

    fn backup_dir(&self) -> PathBuf {
        self.repo.join("logs")
    }

    pub fn open(&self, path: &Path) -> Result<Value> {
        let save = ops::open_save(path, &self.backup_dir())?;
        {
            let mut catalog = self.catalog.lock().unwrap();
            // Level bounds are save rules; a save without them just has none.
            let _ = catalog.load_rules(&save.conn);
            *self.bases.lock().unwrap() = catalog.bases();
        }
        let characters: i64 =
            save.conn
                .query_row("SELECT count(*) FROM lobby_characters", [], |r| r.get(0))?;
        let info = json!({"path": save.path.display().to_string(), "characters": characters});
        *self.save.lock().unwrap() = Some(save);
        *self.prices.lock().unwrap() = None;
        *self.finder.lock().unwrap() = None;
        Ok(info)
    }

    /// Candidate saves for the picker: the repo's own plus any `.db` files beside it.
    fn candidates(&self) -> Vec<String> {
        let mut found: Vec<PathBuf> = vec![self.repo.join("reko.db")];
        for dir in [self.repo.clone(), self.backup_dir()] {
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

    fn with_save<T>(&self, f: impl FnOnce(&mut Save) -> Result<T>) -> Result<T> {
        let mut guard = self.save.lock().unwrap();
        let save = guard
            .as_mut()
            .ok_or_else(|| anyhow!("No save is loaded: select a database first"))?;
        f(save)
    }

    pub fn handle(&self, method: &str, path: &str, query: &str, body: &str) -> Reply {
        match self.route(method, path, query, body) {
            Ok(body) => Reply { status: 200, body },
            Err(error) => Reply {
                status: 400,
                body: json!({"error": format!("{error:#}")}),
            },
        }
    }

    fn route(&self, method: &str, path: &str, query: &str, body: &str) -> Result<Value> {
        let running = self.server_running();
        ops::set_server_running(running);
        let q = parse_query(query);
        let param = |name: &str| q.get(name).cloned().unwrap_or_default();
        let json_body = || -> Result<Value> {
            if body.trim().is_empty() {
                Ok(json!({}))
            } else {
                Ok(serde_json::from_str(body).map_err(|e| anyhow!("Bad request: {e}"))?)
            }
        };
        fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
            serde_json::from_value(v).map_err(|e| anyhow!("Bad request: {e}"))
        }
        let catalog = &self.catalog;
        let loot_ids = &self.loot_ids;
        Ok(match (method, path) {
            ("GET", "/api/state") => {
                let current = self.save.lock().unwrap().as_ref().map(|s| {
                    json!({"path": s.path.display().to_string(),
                           "backup": s.backup_path().map(|p| p.display().to_string())})
                });
                json!({"candidates": self.candidates(), "current": current,
                       "server_running": running,
                       "items": self.bases.lock().unwrap().len()})
            }
            ("POST", "/api/open") => {
                let v = json_body()?;
                let p = v["path"].as_str().unwrap_or("").trim().trim_matches('"');
                if p.is_empty() {
                    bail!("Enter or choose a database path");
                }
                self.open(Path::new(p))?
            }
            ("POST", "/api/browse") => {
                // Start beside the loaded save, else in the repository.
                let start = self
                    .save
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|s| s.path.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| self.repo.clone());
                json!({"path": crate::picker::choose_database(&start)?})
            }
            ("GET", "/api/filters") => self.with_save(|s| ops::filter_options(&s.conn))?,
            ("POST", "/api/search") => {
                let f: Filters = parse(json_body()?)?;
                self.with_save(|s| ops::search_characters(&s.conn, &f))?
            }
            ("POST", "/api/bots/search") => {
                let filters: crate::bots::Filters = parse(json_body()?)?;
                self.with_save(|s| {
                    crate::bots::search(&s.conn, &filters, self.bot_status(s, running))
                })?
            }
            ("POST", "/api/bots/items") => {
                let filters: crate::bots::Filters = parse(json_body()?)?;
                let catalog = catalog.lock().unwrap();
                self.with_save(|s| {
                    crate::bots::find_items(
                        &s.conn,
                        &catalog,
                        &filters,
                        self.bot_status(s, running),
                    )
                })?
            }
            ("GET", "/api/bots/detail") => {
                let catalog = catalog.lock().unwrap();
                self.with_save(|s| {
                    crate::bots::detail(
                        &s.conn,
                        &catalog,
                        &self.quest_titles,
                        self.rules.as_ref(),
                        &param("kind"),
                        &param("name"),
                        self.bot_status(s, running),
                    )
                })?
            }
            ("GET", "/api/character") => {
                let slot: u8 = param("slot").parse().map_err(|_| anyhow!("Bad slot"))?;
                let catalog = catalog.lock().unwrap();
                self.with_save(|s| {
                    ops::character_json(
                        &s.conn,
                        &catalog,
                        &self.thresholds,
                        &param("account"),
                        slot,
                    )
                })?
            }
            ("POST", "/api/character/stats") => {
                let mut req: StatsRequest = parse(json_body()?)?;
                if req.adjust_points {
                    req.base_stats = self.with_save(|s| {
                        let c = ops::load_character(&s.conn, &req.account, req.slot)?;
                        Ok(self
                            .rules
                            .as_ref()
                            .and_then(|r| r.base_stats(c.race, c.class)))
                    })?;
                }
                self.with_save(|s| s.write(|c| ops::edit_stats(c, &self.thresholds, &req)))?;
                json!({"ok": true})
            }
            ("POST", "/api/slot") => {
                let req: SlotRequest = parse(json_body()?)?;
                let catalog = catalog.lock().unwrap();
                let warnings = self.with_save(|s| s.write(|c| ops::slot_op(c, &catalog, &req)))?;
                json!({"ok": true, "warnings": warnings})
            }
            ("GET", "/api/character/skills") => {
                let slot: u8 = param("slot").parse().map_err(|_| anyhow!("Bad slot"))?;
                self.with_save(|s| {
                    ops::skills_json(&s.conn, self.rules.as_ref(), &param("account"), slot)
                })?
            }
            ("POST", "/api/online/clear") => {
                if running {
                    bail!(
                        "A server is running: online marks are live. Log the character out or stop the server first."
                    );
                }
                let v = json_body()?;
                let account = v["account"].as_str().unwrap_or("").to_string();
                self.with_save(|s| s.write(|c| ops::clear_online(c, &account)))?;
                json!({"ok": true})
            }
            ("GET", "/api/drops/monsters") => {
                self.with_save(|s| drops::search_monsters(&s.conn, &param("q")))?
            }
            ("GET", "/api/drops/monster") => {
                let id: u16 = param("id").parse().map_err(|_| anyhow!("Bad monster id"))?;
                let catalog = catalog.lock().unwrap();
                let items = Items {
                    exists: &|i| loot_ids.contains(&i),
                    name: &|i| {
                        Some(
                            catalog
                                .info(i)
                                .map_or_else(|| format!("Item {i}"), |n| n.name),
                        )
                    },
                };
                let mut v = self.with_save(|s| drops::monster_json(&s.conn, &items, id))?;
                v["server_running"] = json!(running);
                v
            }
            ("GET", "/api/drops/xp/preview") => {
                let m: f64 = param("m")
                    .trim()
                    .parse()
                    .map_err(|_| anyhow!("The multiplier must be a number"))?;
                self.with_save(|s| drops::multiplier_preview(&s.conn, m))?
            }
            ("POST", "/api/drops/xp/multiply") => {
                // Read by the server on every kill: no restart needed.
                let v = json_body()?;
                let m = v["multiplier"]
                    .as_f64()
                    .ok_or_else(|| anyhow!("The multiplier must be a number"))?;
                let changed = self.with_save(|s| s.write(|c| drops::apply_multiplier(c, m)))?;
                json!({"ok": true, "changed": changed})
            }
            ("GET", "/api/drops/group") => {
                let id: u32 = param("id").parse().map_err(|_| anyhow!("Bad group id"))?;
                let catalog = catalog.lock().unwrap();
                let items = Items {
                    exists: &|i| loot_ids.contains(&i),
                    name: &|i| {
                        Some(
                            catalog
                                .info(i)
                                .map_or_else(|| format!("Item {i}"), |n| n.name),
                        )
                    },
                };
                self.with_save(|s| drops::group_json(&s.conn, &items, id))?
            }
            ("GET", "/api/drops/group/next") => {
                json!({"id": self.with_save(|s| drops::next_group_id(&s.conn))?})
            }
            ("POST", "/api/drops/group/fill") => {
                let v = json_body()?;
                let ids: Vec<u32> = parse(v["items"].clone())?;
                if let Some(bad) = ids.iter().find(|i| !self.loot_ids.contains(i)) {
                    bail!("Item {bad} is not in the client item table");
                }
                json!({"entries": drops::fill_round_robin(&ids)?})
            }
            ("POST", "/api/drops/monster/save") => {
                // World rules, not live characters: allowed while a server runs,
                // but the server only reads loot at startup.
                let req: MonsterSave = parse(json_body()?)?;
                let catalog = catalog.lock().unwrap();
                let items = Items {
                    exists: &|i| loot_ids.contains(&i),
                    name: &|i| {
                        Some(
                            catalog
                                .info(i)
                                .map_or_else(|| format!("Item {i}"), |n| n.name),
                        )
                    },
                };
                let mut v =
                    self.with_save(|s| s.write(|c| drops::save_monster(c, &items, &req)))?;
                *self.finder.lock().unwrap() = None;
                v["ok"] = json!(true);
                v["restart_required"] = json!(true);
                v["server_running"] = json!(running);
                v
            }
            ("GET", "/api/accounts") => {
                self.with_save(|s| ops::search_accounts(&s.conn, &param("q")))?
            }
            ("GET", "/api/account") => {
                self.with_save(|s| ops::account_json(&s.conn, &param("account")))?
            }
            ("POST", "/api/account/password") => {
                let v = json_body()?;
                let (a, p) = (
                    v["account"].as_str().unwrap_or(""),
                    v["password"].as_str().unwrap_or(""),
                );
                self.with_save(|s| s.write(|c| ops::set_password(c, a, p)))?;
                json!({"ok": true})
            }
            ("POST", "/api/account/seal-reset") => {
                let v = json_body()?;
                let a = v["account"].as_str().unwrap_or("");
                let removed = self.with_save(|s| s.write(|c| ops::reset_seal_password(c, a)))?;
                json!({"ok": true, "removed": removed})
            }
            ("POST", "/api/account/bank") => {
                let v = json_body()?;
                let a = v["account"].as_str().unwrap_or("");
                let noah = v["noah"]
                    .as_u64()
                    .ok_or_else(|| anyhow!("Noah must be a whole number"))?;
                self.with_save(|s| s.write(|c| ops::set_bank(c, a, noah)))?;
                json!({"ok": true})
            }
            ("POST", "/api/character/admin") => {
                let v = json_body()?;
                let a = v["account"].as_str().unwrap_or("");
                let slot = v["slot"]
                    .as_u64()
                    .and_then(|s| u8::try_from(s).ok())
                    .ok_or_else(|| anyhow!("Bad slot"))?;
                let admin = v["admin"]
                    .as_bool()
                    .ok_or_else(|| anyhow!("Say whether to grant or revoke"))?;
                self.with_save(|s| s.write(|c| ops::set_admin(c, a, slot, admin)))?;
                json!({"ok": true})
            }
            ("POST", "/api/account/ban") => {
                let v = json_body()?;
                let a = v["account"].as_str().unwrap_or("");
                let ban = v["ban"].as_bool().unwrap_or(true);
                let reason = v["reason"].as_str().unwrap_or("");
                let hours = v["hours"].as_u64().map(|h| h.min(24 * 365 * 10) as u32);
                self.with_save(|s| s.write(|c| ops::set_ban(c, a, ban, reason, hours)))?;
                json!({"ok": true})
            }
            ("POST", "/api/items/search") => {
                let f: ItemFilters = parse(json_body()?)?;
                let bases = self.bases.lock().unwrap();
                let limit = f.limit.unwrap_or(300).clamp(1, 2000);
                let hits: Vec<&BaseInfo> =
                    bases.iter().filter(|b| matches_filters(b, &f)).collect();
                json!({"total": hits.len(), "items": hits.into_iter().take(limit).collect::<Vec<_>>()})
            }
            ("POST", "/api/prices") => {
                let filters: crate::prices::Filters = parse(json_body()?)?;
                let mut prices = self.prices.lock().unwrap();
                if prices.is_none() {
                    let catalog = catalog.lock().unwrap();
                    *prices =
                        Some(self.with_save(|s| {
                            reko_server::admin_api::price_list(&s.conn, &catalog)
                        })?);
                }
                crate::prices::search(prices.as_deref().unwrap_or_default(), &filters)
            }
            ("POST", "/api/points") => {
                let filters: crate::points::Filters = parse(json_body()?)?;
                self.with_save(|s| crate::points::search(&s.conn, &filters))?
            }
            ("POST", "/api/log") => {
                let filters: crate::log::Filters = parse(json_body()?)?;
                let catalog = catalog.lock().unwrap();
                self.with_save(|s| crate::log::search(&s.conn, &catalog, &filters))?
            }
            ("POST", "/api/finder") => {
                let filters: crate::finder::Filters = parse(json_body()?)?;
                let mut finder = self.finder.lock().unwrap();
                let catalog = catalog.lock().unwrap();
                if finder.is_none() {
                    *finder = Some(self.with_save(|s| Finder::load(&s.conn, &catalog, loot_ids))?);
                }
                finder
                    .as_ref()
                    .map_or(Value::Null, |f| f.search(&catalog, &filters))
            }
            ("GET", "/api/finder/monsters") => {
                let index: usize = param("index").parse().map_err(|_| anyhow!("Bad item"))?;
                let finder = self.finder.lock().unwrap();
                finder
                    .as_ref()
                    .ok_or_else(|| anyhow!("Search the item again"))?
                    .droppers(index, param("plus").parse().ok())?
            }
            ("GET", "/api/items/meta") => {
                let bases = self.bases.lock().unwrap();
                let mut kinds: BTreeMap<i32, &str> = BTreeMap::new();
                let mut slots: BTreeMap<i32, &str> = BTreeMap::new();
                for b in bases.iter() {
                    kinds.insert(b.kind, b.kind_label);
                    slots.insert(b.slot, b.slot_label);
                }
                json!({"kinds": kinds.iter().map(|(k, l)| json!({"code": k, "label": l})).collect::<Vec<_>>(),
                       "slots": slots.iter().map(|(k, l)| json!({"code": k, "label": l})).collect::<Vec<_>>()})
            }
            ("GET", "/api/items/variants") => {
                let base: u32 = param("base").parse().map_err(|_| anyhow!("Bad base id"))?;
                let family = param("family");
                let catalog = catalog.lock().unwrap();
                if family.is_empty() {
                    json!(catalog.variants(base))
                } else {
                    json!(catalog.family_variants(base, &family))
                }
            }
            ("GET", "/api/item") => {
                let id: u32 = param("id").parse().map_err(|_| anyhow!("Bad item id"))?;
                let catalog = catalog.lock().unwrap();
                json!(
                    catalog
                        .info(id)
                        .ok_or_else(|| anyhow!("Item {id} does not exist"))?
                )
            }
            _ => bail!("Unknown request {method} {path}"),
        })
    }
}

/// True when something accepts connections on 127.0.0.1:`port`.
pub fn probe(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    )
    .is_ok()
}

fn parse_query(query: &str) -> BTreeMap<String, String> {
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

#[cfg(test)]
mod tests {
    use super::probe;

    #[test]
    fn probe_sees_a_listener_and_its_absence() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(probe(port));
        drop(listener);
        assert!(!probe(port));
    }
}
