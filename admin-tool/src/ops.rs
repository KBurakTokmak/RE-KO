//! Save operations of the admin tool: search, character detail and validated edits.
//!
//! Every edit runs in one immediate transaction through [`Save::write`], which
//! first makes the session backup and brings the schema up to date with the
//! server's own idempotent init. Item, stat and Noah edits are refused while the
//! character is online; password and seal-password changes are not.

use anyhow::{Context, Result, anyhow, bail, ensure};
use reko_server::admin_api::{
    COIN_MAX, EQUIPMENT_SLOTS, FLAG_SEALED, ItemCatalog, LEVEL_CAP, Rules, STACK_MAX, skill_budget,
    stat_budget,
};
use rusqlite::{Connection, OptionalExtension, params, types::Value as Sql};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

/// Tables every RE-KO save has; anything else is not loaded.
const REQUIRED: [&str; 8] = [
    "lobby_accounts",
    "lobby_characters",
    "account_passwords",
    "character_equipment",
    "character_inventory",
    "character_wallets",
    "character_progress",
    "world_reference_rules",
];

pub const BAG: usize = 28;
pub const INN: usize = 192;
pub const COSTUMES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub id: u32,
    pub count: u16,
    pub durability: u16,
    pub flag: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    Equip,
    Bag,
    Costume,
    Inn,
}

impl Area {
    pub fn size(self) -> usize {
        match self {
            Area::Equip => EQUIPMENT_SLOTS.len(),
            Area::Bag => BAG,
            Area::Costume => COSTUMES,
            Area::Inn => INN,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Place {
    pub area: Area,
    pub index: usize,
}

/// What the caller wants in a slot; unset fields get the item's defaults.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ItemSpec {
    pub id: u32,
    pub count: Option<u32>,
    pub durability: Option<u32>,
    pub flag: Option<u32>,
}

/// An opened save plus the per-session state (backup done).
pub struct Save {
    pub path: PathBuf,
    pub conn: Connection,
    backup_dir: PathBuf,
    backed_up: Option<PathBuf>,
    schema_ready: bool,
}

fn has(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
    .unwrap_or(false)
}

/// Opens a file as a RE-KO save after checking it has the expected tables.
pub fn open_save(path: &Path, backup_dir: &Path) -> Result<Save> {
    ensure!(path.is_file(), "File not found: {}", path.display());
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("Cannot open {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let missing: Vec<&str> = match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => REQUIRED
            .iter()
            .copied()
            .filter(|t| !has(&conn, t))
            .collect(),
        Err(_) => bail!("{} is not a SQLite database", path.display()),
    };
    ensure!(
        missing.is_empty(),
        "Not a RE-KO save (missing tables: {})",
        missing.join(", ")
    );
    Ok(Save {
        path: path.to_path_buf(),
        conn,
        backup_dir: backup_dir.to_path_buf(),
        backed_up: None,
        schema_ready: false,
    })
}

impl Save {
    pub fn backup_path(&self) -> Option<&Path> {
        self.backed_up.as_deref()
    }

    /// Copies the save with SQLite's online backup once per session.
    fn ensure_backup(&mut self) -> Result<()> {
        if self.backed_up.is_some() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.backup_dir)?;
        let target = self.backup_dir.join(format!(
            "admin-backup-{}.db",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ));
        {
            let mut dest = Connection::open(&target)?;
            let backup = rusqlite::backup::Backup::new(&self.conn, &mut dest)?;
            // One step: a stepwise copy restarts whenever the running server
            // writes, which could keep this call (and the save lock) busy forever.
            ensure!(
                backup.step(-1)? == rusqlite::backup::StepResult::Done,
                "The backup could not finish (the save is busy); try again"
            );
        }
        self.backed_up = Some(target);
        Ok(())
    }

    /// Runs `f` in one immediate transaction after the backup and schema init;
    /// nothing is kept when `f` fails.
    pub fn write<T>(&mut self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.ensure_backup()?;
        if !self.schema_ready {
            reko_server::database::initialize(&self.conn).context("schema upgrade")?;
            self.schema_ready = true;
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )
        .context("cannot lock the save for writing (is another tool writing to it?)")?;
        // Dropping the transaction on error rolls everything back.
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }
}

// ---------------------------------------------------------------- characters

#[derive(Debug, Clone)]
pub struct Character {
    pub account: String,
    pub name: String,
    pub race: u8,
    pub class: u16,
    pub stats: [u8; 5],
}

pub fn load_character(conn: &Connection, account: &str, slot: u8) -> Result<Character> {
    conn.query_row(
        "SELECT account,slot,name,race,class,stats FROM lobby_characters WHERE account=?1 AND slot=?2",
        params![account, slot],
        |r| {
            let stats: Vec<u8> = r.get(5)?;
            Ok(Character {
                account: r.get(0)?,
                name: r.get(2)?,
                race: r.get(3)?,
                class: r.get(4)?,
                stats: stats.try_into().unwrap_or([0; 5]),
            })
        },
    )
    .optional()?
    .ok_or_else(|| anyhow!("No such character ({account}, slot {slot})"))
}

pub fn nation_of(race: u8) -> u8 {
    if race < 10 { 1 } else { 2 }
}

pub fn class_label(class: u16) -> String {
    let nation = if class / 100 == 1 {
        "Karus"
    } else {
        "El Morad"
    };
    let name = match class % 100 {
        1 => "Warrior (novice)",
        2 => "Rogue (novice)",
        3 => "Mage (novice)",
        4 => "Priest (novice)",
        5 => "Warrior (skilled)",
        6 => "Warrior (master)",
        7 => "Rogue (skilled)",
        8 => "Rogue (master)",
        9 => "Mage (skilled)",
        10 => "Mage (master)",
        11 => "Priest (skilled)",
        12 => "Priest (master)",
        _ => "Unknown class",
    };
    format!("{name}, {nation}")
}

fn is_master(class: u16) -> bool {
    matches!(class % 100, 6 | 8 | 10 | 12)
}

// Whether the online marks can be believed. They are written by the running
// server only; with no server listening they are leftovers of a kill or crash.
thread_local! {
    // The tool answers requests on one thread; per-thread state keeps tests independent.
    static MARKS_TRUSTED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Set from the server probe before each request (default: trusted).
pub fn set_server_running(running: bool) {
    MARKS_TRUSTED.with(|t| t.set(running));
}

pub fn marks_trusted() -> bool {
    MARKS_TRUSTED.with(std::cell::Cell::get)
}

/// The tool never changes a character that is logged in. Marks left behind
/// while no server runs count as offline.
pub fn online_since(conn: &Connection, account: &str, slot: Option<u8>) -> Result<Option<i64>> {
    if !marks_trusted() {
        return Ok(None);
    }
    marked_since(conn, account, slot)
}

/// The raw online mark, trusted or not.
pub fn marked_since(conn: &Connection, account: &str, slot: Option<u8>) -> Result<Option<i64>> {
    if !has(conn, "online_characters") {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT since FROM online_characters WHERE account=?1 AND (?2 IS NULL OR slot=?2)",
            params![account, slot],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn refuse_if_online(conn: &Connection, account: &str, slot: Option<u8>) -> Result<()> {
    if online_since(conn, account, slot)?.is_some() {
        bail!(
            "This character is online (the live session would overwrite the edit). Log the character out first, or use 'Clear online flag' if the server is stopped."
        );
    }
    Ok(())
}

pub fn clear_online(conn: &Connection, account: &str) -> Result<()> {
    if has(conn, "online_characters") {
        conn.execute("DELETE FROM online_characters WHERE account=?1", [account])?;
    }
    Ok(())
}

// -------------------------------------------------------------------- items

fn read_area(conn: &Connection, account: &str, slot: u8, area: Area) -> Result<Vec<Option<Slot>>> {
    let mut out = vec![None; area.size()];
    let (table, sql) = match area {
        Area::Equip => (
            "character_equipment",
            "SELECT equipment_slot,item_id,durability,1,flag FROM character_equipment WHERE account=?1 AND slot=?2",
        ),
        Area::Bag => (
            "character_inventory",
            "SELECT inventory_slot,item_id,durability,count,flag FROM character_inventory WHERE account=?1 AND slot=?2",
        ),
        Area::Costume => (
            "character_costumes",
            "SELECT costume_slot,item_id,durability,1,flag FROM character_costumes WHERE account=?1 AND slot=?2",
        ),
        Area::Inn => (
            "account_storage",
            "SELECT position,item_id,durability,count,flag FROM account_storage WHERE account=?1 AND ?2>=0",
        ),
    };
    if !has(conn, table) {
        return Ok(out);
    }
    let mut q = conn.prepare(sql)?;
    let rows = q.query_map(params![account, slot], |r| {
        Ok((
            r.get::<_, usize>(0)?,
            Slot {
                id: r.get(1)?,
                durability: r.get(2)?,
                count: r.get(3)?,
                flag: r.get(4)?,
            },
        ))
    })?;
    for row in rows {
        let (index, item) = row?;
        if item.id != 0
            && let Some(cell) = out.get_mut(index)
        {
            *cell = Some(item);
        }
    }
    Ok(out)
}

fn write_slot(
    tx: &Connection,
    account: &str,
    slot: u8,
    place: Place,
    item: Option<Slot>,
) -> Result<()> {
    let index = place.index as i64;
    match (place.area, item) {
        (Area::Equip, None) => tx.execute(
            "DELETE FROM character_equipment WHERE account=?1 AND slot=?2 AND equipment_slot=?3",
            params![account, slot, index],
        )?,
        (Area::Bag, None) => tx.execute(
            "DELETE FROM character_inventory WHERE account=?1 AND slot=?2 AND inventory_slot=?3",
            params![account, slot, index],
        )?,
        (Area::Costume, None) => tx.execute(
            "DELETE FROM character_costumes WHERE account=?1 AND slot=?2 AND costume_slot=?3",
            params![account, slot, index],
        )?,
        (Area::Inn, None) => tx.execute(
            "DELETE FROM account_storage WHERE account=?1 AND position=?2",
            params![account, index],
        )?,
        (Area::Equip, Some(i)) => tx.execute(
            "INSERT OR REPLACE INTO character_equipment(account,slot,equipment_slot,item_id,durability,flag) VALUES (?1,?2,?3,?4,?5,?6)",
            params![account, slot, index, i.id, i.durability, i.flag],
        )?,
        (Area::Bag, Some(i)) => tx.execute(
            "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count,flag) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![account, slot, index, i.id, i.durability, i.count, i.flag],
        )?,
        (Area::Costume, Some(i)) => tx.execute(
            "INSERT OR REPLACE INTO character_costumes(account,slot,costume_slot,item_id,durability,flag) VALUES (?1,?2,?3,?4,?5,?6)",
            params![account, slot, index, i.id, i.durability, i.flag],
        )?,
        (Area::Inn, Some(i)) => tx.execute(
            "INSERT OR REPLACE INTO account_storage(account,position,item_id,durability,count,flag) VALUES (?1,?2,?3,?4,?5,?6)",
            params![account, index, i.id, i.durability, i.count, i.flag],
        )?,
    };
    Ok(())
}

/// Turns a request into a storable slot, applying defaults and range checks.
pub fn build_slot(catalog: &ItemCatalog, spec: ItemSpec) -> Result<Slot> {
    ensure!(
        catalog.exists(spec.id),
        "Item {} cannot be placed (it does not exist in the item tables or only stands for Noah, experience or the like)",
        spec.id
    );
    let info = catalog
        .info(spec.id)
        .ok_or_else(|| anyhow!("Item {} does not exist in the item tables", spec.id))?;
    let count = spec.count.unwrap_or(1);
    ensure!(
        (1..=u32::from(info.stack_limit)).contains(&count),
        "Count must be 1..{} for {}{}",
        info.stack_limit,
        info.name,
        if info.stackable {
            ""
        } else {
            " (not stackable)"
        }
    );
    let durability = spec.durability.unwrap_or(u32::from(info.max_durability));
    ensure!(
        durability <= u32::from(info.max_durability)
            && (durability >= 1 || info.max_durability == 0),
        "Durability must be {}..{} for {}",
        u32::from(info.max_durability > 0),
        info.max_durability,
        info.name
    );
    let flag = spec.flag.unwrap_or(0);
    ensure!(
        flag == 0 || flag == u32::from(FLAG_SEALED),
        "Flag must be 0 (normal) or {FLAG_SEALED} (sealed)"
    );
    Ok(Slot {
        id: spec.id,
        count: count as u16,
        durability: durability as u16,
        flag: flag as u8,
    })
}

/// Placement rules of one slot. Returns warnings (eligibility) that the
/// caller may override; hard problems are errors.
fn check_place(
    catalog: &ItemCatalog,
    character: &Character,
    level: u8,
    area_items: &[Option<Slot>],
    place: Place,
    item: &Slot,
    ignore_index: Option<usize>,
) -> Result<Vec<String>> {
    ensure!(place.index < place.area.size(), "Slot index out of range");
    let info = catalog
        .info(item.id)
        .ok_or_else(|| anyhow!("Unknown item {}", item.id))?;
    let mut warnings = Vec::new();
    match place.area {
        Area::Equip => {
            ensure!(
                catalog.fits_slot(item.id, place.index),
                "{} cannot be worn in the {} slot (it goes to: {})",
                info.name,
                EQUIPMENT_SLOTS[place.index],
                if info.equip_slots.is_empty() {
                    "nowhere".to_string()
                } else {
                    info.equip_slots
                        .iter()
                        .map(|s| EQUIPMENT_SLOTS[*s])
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
            ensure!(item.count == 1, "Equipped items have count 1");
            let occupied =
                |i: usize| Some(i) != ignore_index && area_items[i].is_some() && i != place.index;
            if info.two_handed && (occupied(6) || occupied(8)) {
                bail!("{} is two-handed: empty both hands first", info.name);
            }
            if matches!(place.index, 6 | 8) {
                let other = if place.index == 6 { 8 } else { 6 };
                if let Some(held) = area_items[other].filter(|_| Some(other) != ignore_index)
                    && catalog.info(held.id).is_some_and(|h| h.two_handed)
                {
                    bail!("A two-handed weapon is held; empty the other hand first");
                }
            }
            if let Err(reason) = catalog.eligibility(
                item.id,
                character.race,
                character.class,
                level,
                character.stats,
            ) {
                warnings.push(format!(
                    "{} is not usable by this character: {reason}",
                    info.name
                ));
            }
        }
        Area::Costume => {
            ensure!(
                catalog.is_costume(item.id),
                "{} is not a costume item",
                info.name
            );
            ensure!(item.count == 1, "Costumes have count 1");
        }
        Area::Bag | Area::Inn => {
            ensure!(
                !info.stackable || item.count <= STACK_MAX,
                "Stack limit is {STACK_MAX}"
            );
        }
    }
    Ok(warnings)
}

fn progress_level(conn: &Connection, account: &str, slot: u8) -> u8 {
    conn.query_row(
        "SELECT level FROM character_progress WHERE account=?1 AND slot=?2",
        params![account, slot],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(1)
}

fn scope(area: Area, slot: Option<u8>) -> (Option<u8>, bool) {
    // The inn is account wide: any online character of the account blocks it.
    if area == Area::Inn {
        (None, true)
    } else {
        (slot, false)
    }
}

#[derive(Debug, Deserialize)]
pub struct SlotRequest {
    pub account: String,
    pub slot: u8,
    pub op: String,
    pub area: Area,
    pub index: usize,
    pub item: Option<ItemSpec>,
    pub to: Option<Place>,
    #[serde(default, rename = "override")]
    pub allow_ineligible: bool,
}

/// Applies a slot operation: `set` (place or replace), `clear`, `move`, `swap`.
/// Returns the warnings that were overridden (or refused with an error).
pub fn slot_op(conn: &Connection, catalog: &ItemCatalog, req: &SlotRequest) -> Result<Vec<String>> {
    let character = load_character(conn, &req.account, req.slot)?;
    let account = character.account.clone();
    for place in [Some(req.area), req.to.map(|p| p.area)]
        .into_iter()
        .flatten()
    {
        let (slot, _) = scope(place, Some(req.slot));
        refuse_if_online(conn, &account, slot)?;
    }
    let level = progress_level(conn, &account, req.slot);
    let here = Place {
        area: req.area,
        index: req.index,
    };
    ensure!(req.index < req.area.size(), "Slot index out of range");
    let mut warnings = Vec::new();
    match req.op.as_str() {
        "clear" => write_slot(conn, &account, req.slot, here, None)?,
        "set" => {
            let spec = req.item.ok_or_else(|| anyhow!("No item given"))?;
            let item = build_slot(catalog, spec)?;
            let items = read_area(conn, &account, req.slot, req.area)?;
            warnings = check_place(
                catalog,
                &character,
                level,
                &items,
                here,
                &item,
                Some(req.index),
            )?;
            write_slot(conn, &account, req.slot, here, Some(item))?;
        }
        "move" | "swap" => {
            let to = req.to.ok_or_else(|| anyhow!("No destination given"))?;
            ensure!(to.index < to.area.size(), "Destination index out of range");
            ensure!(
                !(to.area == req.area && to.index == req.index),
                "Source and destination are the same slot"
            );
            let from_items = read_area(conn, &account, req.slot, req.area)?;
            let to_items = read_area(conn, &account, req.slot, to.area)?;
            let moving =
                from_items[req.index].ok_or_else(|| anyhow!("The source slot is empty"))?;
            let target = to_items[to.index];
            match target {
                None => {
                    let skip = (to.area == req.area).then_some(req.index);
                    warnings =
                        check_place(catalog, &character, level, &to_items, to, &moving, skip)?;
                    write_slot(conn, &account, req.slot, here, None)?;
                    write_slot(conn, &account, req.slot, to, Some(moving))?;
                }
                Some(other) if req.op == "move" => {
                    let stackable = catalog.info(moving.id).is_some_and(|i| i.stackable);
                    let merge = stackable
                        && other.id == moving.id
                        && other.flag == moving.flag
                        && to.area != Area::Equip
                        && to.area != Area::Costume;
                    ensure!(
                        merge,
                        "The destination slot is occupied (use swap to exchange the items)"
                    );
                    let total = u32::from(other.count) + u32::from(moving.count);
                    ensure!(total <= u32::from(STACK_MAX), "Stack limit is {STACK_MAX}");
                    write_slot(conn, &account, req.slot, here, None)?;
                    write_slot(
                        conn,
                        &account,
                        req.slot,
                        to,
                        Some(Slot {
                            count: total as u16,
                            ..other
                        }),
                    )?;
                }
                Some(other) => {
                    let mut a = check_place(
                        catalog,
                        &character,
                        level,
                        &to_items,
                        to,
                        &moving,
                        (to.area == req.area).then_some(req.index),
                    )?;
                    a.extend(check_place(
                        catalog,
                        &character,
                        level,
                        &from_items,
                        here,
                        &other,
                        (to.area == req.area).then_some(to.index),
                    )?);
                    warnings = a;
                    write_slot(conn, &account, req.slot, here, Some(other))?;
                    write_slot(conn, &account, req.slot, to, Some(moving))?;
                }
            }
        }
        other => bail!("Unknown slot operation '{other}'"),
    }
    if !warnings.is_empty() && !req.allow_ineligible {
        bail!(
            "{} (tick 'Allow ineligible' to place it anyway)",
            warnings.join("; ")
        );
    }
    Ok(warnings)
}

// ------------------------------------------------------------------ details

pub(crate) fn slot_json(catalog: &ItemCatalog, item: &Option<Slot>) -> Value {
    let Some(item) = item else {
        return Value::Null;
    };
    match catalog.info(item.id) {
        Some(info) => json!({
            "id": item.id, "count": item.count, "durability": item.durability,
            "flag": item.flag, "sealed": item.flag == FLAG_SEALED,
            "name": info.name, "level": info.level, "base_id": info.base_id,
            "max_durability": info.max_durability, "stackable": info.stackable,
            "stack_limit": info.stack_limit, "kind": info.kind_label, "slot_label": info.slot_label,
            "two_handed": info.two_handed, "details": catalog.details(item.id),
        }),
        None => json!({
            "id": item.id, "count": item.count, "durability": item.durability,
            "flag": item.flag, "sealed": item.flag == FLAG_SEALED,
            "name": format!("Unknown item {}", item.id), "unknown": true,
        }),
    }
}

fn area_json(
    conn: &Connection,
    catalog: &ItemCatalog,
    account: &str,
    slot: u8,
    area: Area,
) -> Result<Value> {
    Ok(Value::Array(
        read_area(conn, account, slot, area)?
            .iter()
            .map(|s| slot_json(catalog, s))
            .collect(),
    ))
}

fn scalar<T: rusqlite::types::FromSql>(
    conn: &Connection,
    table: &str,
    sql: &str,
    account: &str,
    slot: u8,
) -> Option<T> {
    if !has(conn, table) {
        return None;
    }
    conn.query_row(sql, params![account, slot], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

pub fn account_json(conn: &Connection, account: &str) -> Result<Value> {
    let bank: Option<i64> = has(conn, "account_bank")
        .then(|| {
            conn.query_row(
                "SELECT coins FROM account_bank WHERE account=?1",
                [account],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        })
        .flatten();
    let ban =
        if has(conn, "account_bans") {
            conn.query_row(
            "SELECT banned_at,until,reason,banned_by FROM account_bans WHERE account=?1",
            [account],
            |r| {
                Ok(json!({"banned_at": r.get::<_, i64>(0)?, "until": r.get::<_, Option<i64>>(1)?,
                          "reason": r.get::<_, String>(2)?, "by": r.get::<_, String>(3)?}))
            },
        )
        .optional()?
        } else {
            None
        };
    let seal = has(conn, "account_seal_passwords")
        && conn
            .query_row(
                "SELECT 1 FROM account_seal_passwords WHERE account=?1",
                [account],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
    let has_password = conn
        .query_row(
            "SELECT 1 FROM account_passwords WHERE account=?1",
            [account],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let nation: Option<i64> = conn
        .query_row(
            "SELECT nation FROM lobby_accounts WHERE name=?1",
            [account],
            |r| r.get(0),
        )
        .optional()?;
    let name: String = conn
        .query_row(
            "SELECT name FROM lobby_accounts WHERE name=?1",
            [account],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow!("No such account"))?;
    let mut q = conn.prepare(
        "SELECT slot,name,race,class FROM lobby_characters WHERE account=?1 ORDER BY slot",
    )?;
    let mut characters: Vec<Value> = q
        .query_map([account], |r| {
            Ok(
                json!({"slot": r.get::<_, u8>(0)?, "name": r.get::<_, String>(1)?,
                      "race": r.get::<_, u8>(2)?, "class": r.get::<_, u16>(3)?}),
            )
        })?
        .collect::<rusqlite::Result<_>>()?;
    for c in &mut characters {
        let slot = c["slot"].as_u64().unwrap_or(0) as u8;
        c["admin"] = json!(is_admin(conn, &name, slot)?);
    }
    Ok(json!({
        "account": name, "nation": nation, "has_password": has_password,
        "seal_password_set": seal, "bank_noah": bank.unwrap_or(0),
        "online": online_since(conn, account, None)?, "ban": ban, "characters": characters,
    }))
}

pub fn character_json(
    conn: &Connection,
    catalog: &ItemCatalog,
    thresholds: &BTreeMap<u8, u32>,
    account: &str,
    slot: u8,
) -> Result<Value> {
    let c = load_character(conn, account, slot)?;
    let account = c.account.as_str();
    let level: u8 = progress_level(conn, account, slot);
    let points: Vec<u8> = scalar(
        conn,
        "character_progress",
        "SELECT points FROM character_progress WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or_else(|| vec![0; 9]);
    let experience: u32 = scalar(
        conn,
        "character_quest_rewards",
        "SELECT experience FROM character_quest_rewards WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(0);
    let loyalty: u32 = scalar(
        conn,
        "character_quest_rewards",
        "SELECT loyalty FROM character_quest_rewards WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(300);
    let monthly: u32 = scalar(
        conn,
        "character_quest_rewards",
        "SELECT monthly FROM character_quest_rewards WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(0);
    let noah: u32 = scalar(
        conn,
        "character_wallets",
        "SELECT coins FROM character_wallets WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(0);
    let free_stat: u16 = scalar(
        conn,
        "character_stat_points",
        "SELECT remaining FROM character_stat_points WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(0);
    let vitals = has(conn, "character_skill_state")
        .then(|| {
            conn.query_row(
                "SELECT hp,max_hp,mana,max_mana FROM character_skill_state WHERE account=?1 AND slot=?2",
                params![account, slot],
                |r| {
                    Ok(json!({"hp": r.get::<_, i64>(0)?, "max_hp": r.get::<_, i64>(1)?,
                              "mp": r.get::<_, i64>(2)?, "max_mp": r.get::<_, i64>(3)?}))
                },
            )
            .optional()
            .ok()
            .flatten()
        })
        .flatten();
    let position = has(conn, "character_positions")
        .then(|| {
            conn.query_row(
                "SELECT zone,x,z,y FROM character_positions WHERE account=?1 AND slot=?2",
                params![account, slot],
                |r| {
                    Ok(
                        json!({"zone": r.get::<_, i64>(0)?, "x": r.get::<_, i64>(1)?,
                              "z": r.get::<_, i64>(2)?, "y": r.get::<_, i64>(3)?}),
                    )
                },
            )
            .optional()
            .ok()
            .flatten()
        })
        .flatten();
    let clan = if has(conn, "clan_members") && has(conn, "clans") {
        conn.query_row(
            "SELECT c.id,c.name,m.fame FROM clan_members m JOIN clans c ON c.id=m.clan_id WHERE m.account=?1 AND m.slot=?2",
            params![account, slot],
            |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "fame": r.get::<_, i64>(2)?})),
        )
        .optional()?
    } else {
        None
    };
    let max_exp = thresholds.get(&level).copied();
    Ok(json!({
        "account": account, "slot": slot, "name": c.name, "race": c.race, "class": c.class,
        "class_label": class_label(c.class), "nation": nation_of(c.race),
        "master": is_master(c.class),
        "level": level, "experience": experience, "max_experience": max_exp,
        "noah": noah, "loyalty": loyalty, "monthly_loyalty": monthly,
        "stats": c.stats, "free_stat_points": free_stat, "points": points,
        "vitals": vitals, "position": position, "clan": clan,
        "admin": is_admin(conn, account, slot)?,
        "online": online_since(conn, account, Some(slot))?,
        "stale_online": !marks_trusted() && marked_since(conn, account, Some(slot))?.is_some(),
        "server_running": marks_trusted(),
        "equip": area_json(conn, catalog, account, slot, Area::Equip)?,
        "bag": area_json(conn, catalog, account, slot, Area::Bag)?,
        "costume": area_json(conn, catalog, account, slot, Area::Costume)?,
        "inn": area_json(conn, catalog, account, slot, Area::Inn)?,
        "equip_names": EQUIPMENT_SLOTS,
        "account_info": account_json(conn, account)?,
    }))
}

// -------------------------------------------------------------------- stats

#[derive(Debug, Default, Deserialize)]
pub struct StatsRequest {
    pub account: String,
    pub slot: u8,
    pub level: Option<u32>,
    pub experience: Option<u64>,
    pub noah: Option<u64>,
    pub loyalty: Option<u64>,
    pub monthly_loyalty: Option<u64>,
    pub stats: Option<[u32; 5]>,
    pub free_stat_points: Option<u32>,
    /// Skill points: [free, tree 5, tree 6, tree 7, tree 8].
    pub skill_points: Option<[u32; 5]>,
    pub hp: Option<u32>,
    pub mp: Option<u32>,
    pub position: Option<PositionRequest>,
    #[serde(default)]
    pub home: bool,
    /// Reset the free stat points and free skill points to what the level
    /// allows (the level budget minus what is already spent).
    #[serde(default)]
    pub adjust_points: bool,
    /// Original creation stats of the character, filled in by the caller
    /// (needed by `adjust_points`).
    #[serde(skip)]
    pub base_stats: Option<[u8; 5]>,
}

#[derive(Debug, Deserialize)]
pub struct PositionRequest {
    pub zone: u32,
    pub x: u32,
    pub z: u32,
    pub y: i32,
}

pub fn edit_stats(
    conn: &Connection,
    thresholds: &BTreeMap<u8, u32>,
    req: &StatsRequest,
) -> Result<()> {
    let c = load_character(conn, &req.account, req.slot)?;
    let account = c.account.as_str();
    let slot = req.slot;
    refuse_if_online(conn, account, Some(slot))?;
    let current_level = progress_level(conn, account, slot);
    let level = match req.level {
        Some(level) => {
            ensure!(
                (1..=u32::from(LEVEL_CAP)).contains(&level),
                "Level must be 1..{LEVEL_CAP}"
            );
            level as u8
        }
        None => current_level,
    };
    let max_exp = *thresholds
        .get(&level)
        .ok_or_else(|| anyhow!("No experience threshold for level {level}"))?;
    let existing_xp: u32 = scalar(
        conn,
        "character_quest_rewards",
        "SELECT experience FROM character_quest_rewards WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .unwrap_or(0);
    let experience = match req.experience {
        Some(xp) => {
            let limit = if level == LEVEL_CAP {
                max_exp
            } else {
                max_exp - 1
            };
            ensure!(
                xp <= u64::from(limit),
                "Experience must be 0..{limit} at level {level}"
            );
            xp as u32
        }
        // A new level keeps the XP only when it still fits below the threshold.
        None if existing_xp >= max_exp && level != LEVEL_CAP => 0,
        None => existing_xp.min(max_exp),
    };
    let cap = u64::from(COIN_MAX);
    for (label, value) in [
        ("Noah", req.noah),
        ("National points", req.loyalty),
        ("Monthly national points", req.monthly_loyalty),
    ] {
        if let Some(value) = value {
            ensure!(value <= cap, "{label} must be 0..{COIN_MAX}");
        }
    }
    if let Some(stats) = req.stats {
        ensure!(
            stats.iter().all(|s| (1..=255).contains(s)),
            "Each stat must be 1..255"
        );
        let bytes: Vec<u8> = stats.iter().map(|s| *s as u8).collect();
        conn.execute(
            "UPDATE lobby_characters SET stats=?3 WHERE account=?1 AND slot=?2",
            params![account, slot, bytes],
        )?;
    }
    if let Some(free) = req.free_stat_points {
        ensure!(free <= 65535, "Free stat points must be 0..65535");
        conn.execute(
            "INSERT INTO character_stat_points(account,slot,remaining) VALUES (?1,?2,?3)
             ON CONFLICT(account,slot) DO UPDATE SET remaining=excluded.remaining",
            params![account, slot, free],
        )?;
    }
    // Progress row: level plus skill points (tree rules follow the server's allocation).
    let mut points: Vec<u8> = scalar(
        conn,
        "character_progress",
        "SELECT points FROM character_progress WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .filter(|p: &Vec<u8>| p.len() == 9)
    .unwrap_or_else(|| vec![0; 9]);
    // Death XP loss keeps points across a lost level, so stored values above
    // the current rule stay acceptable as long as an edit does not raise them.
    let stored = points.clone();
    if let Some(sp) = req.skill_points {
        ensure!(sp[0] <= 255, "Free skill points must be 0..255");
        points[0] = sp[0] as u8;
        for (offset, value) in sp[1..].iter().enumerate() {
            let tree = 5 + offset;
            let cap = if tree == 8 {
                u32::from(level.saturating_sub(60)).min(u32::from(LEVEL_CAP - 60))
            } else {
                u32::from(level)
            };
            ensure!(
                *value <= cap || *value <= u32::from(stored[tree]),
                "Skill tree {} allows at most {cap} points at level {level}",
                tree - 4
            );
            ensure!(
                *value == 0 || c.class % 100 >= 5,
                "Novice classes have no skill trees"
            );
            ensure!(
                tree != 8 || *value == 0 || is_master(c.class),
                "The master tree needs a mastered class"
            );
            points[tree] = *value as u8;
        }
        let total: u32 = sp.iter().sum();
        let budget = u32::from(skill_budget(level));
        let stored_total =
            u32::from(stored[0]) + stored[5..].iter().map(|p| u32::from(*p)).sum::<u32>();
        ensure!(
            total <= budget || total <= stored_total,
            "Skill points in total (free plus trees) must be at most {budget} at level {level}, got {total}"
        );
    } else if level < current_level {
        // Keep existing points valid when the admin lowers the level.
        #[allow(clippy::needless_range_loop)]
        for tree in 5..=8usize {
            let cap = if tree == 8 {
                level.saturating_sub(60)
            } else {
                level
            };
            ensure!(
                points[tree] <= cap,
                "Skill tree {} holds {} points; lower them first or set skill points together with the level",
                tree - 4,
                points[tree]
            );
        }
    }
    if req.adjust_points {
        let budget = skill_budget(level);
        let spent: u16 = points[5..].iter().map(|p| u16::from(*p)).sum();
        ensure!(
            spent <= budget,
            "The skill trees hold {spent} points but level {level} allows {budget}; lower the trees first"
        );
        let free = budget - spent;
        ensure!(free <= 255, "Free skill points would exceed 255");
        points[0] = free as u8;
        let base = req.base_stats.ok_or_else(|| {
            anyhow!(
                "The creation stats of this race and class are unknown; cannot adjust stat points"
            )
        })?;
        let stats: [u8; 5] = match req.stats {
            Some(s) => s.map(|v| v as u8),
            None => c.stats,
        };
        let added: i32 = stats.iter().map(|v| i32::from(*v)).sum::<i32>()
            - base.iter().map(|v| i32::from(*v)).sum::<i32>();
        let free = i32::from(stat_budget(level)) - added;
        ensure!(
            free >= 0,
            "The base stats hold {added} added points but level {level} allows {}; lower them first",
            stat_budget(level)
        );
        conn.execute(
            "INSERT INTO character_stat_points(account,slot,remaining) VALUES (?1,?2,?3)
             ON CONFLICT(account,slot) DO UPDATE SET remaining=excluded.remaining",
            params![account, slot, free],
        )?;
    }
    conn.execute(
        "INSERT INTO character_progress(account,slot,level,points) VALUES (?1,?2,?3,?4)
         ON CONFLICT(account,slot) DO UPDATE SET level=excluded.level,points=excluded.points",
        params![account, slot, level, points],
    )?;
    let keep = |loaded: Option<u32>, default: u32| loaded.unwrap_or(default);
    let loyalty = req.loyalty.map_or_else(
        || {
            keep(
                scalar(
                    conn,
                    "character_quest_rewards",
                    "SELECT loyalty FROM character_quest_rewards WHERE account=?1 AND slot=?2",
                    account,
                    slot,
                ),
                300,
            )
        },
        |v| v as u32,
    );
    let monthly = req.monthly_loyalty.map_or_else(
        || {
            keep(
                scalar(
                    conn,
                    "character_quest_rewards",
                    "SELECT monthly FROM character_quest_rewards WHERE account=?1 AND slot=?2",
                    account,
                    slot,
                ),
                0,
            )
        },
        |v| v as u32,
    );
    conn.execute(
        "INSERT INTO character_quest_rewards(account,slot,experience,loyalty,monthly) VALUES (?1,?2,?3,?4,?5)
         ON CONFLICT(account,slot) DO UPDATE SET experience=excluded.experience,loyalty=excluded.loyalty,monthly=excluded.monthly",
        params![account, slot, experience, loyalty, monthly],
    )?;
    if let Some(noah) = req.noah {
        conn.execute(
            "INSERT INTO character_wallets(account,slot,coins) VALUES (?1,?2,?3)
             ON CONFLICT(account,slot) DO UPDATE SET coins=excluded.coins",
            params![account, slot, noah as u32],
        )?;
    }
    if req.hp.is_some() || req.mp.is_some() {
        let (max_hp, max_mp): (i64, i64) = conn
            .query_row(
                "SELECT max_hp,max_mana FROM character_skill_state WHERE account=?1 AND slot=?2",
                params![account, slot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| {
                anyhow!("This character has no saved HP/MP yet (it has never logged in)")
            })?;
        if let Some(hp) = req.hp {
            ensure!(
                (1..=max_hp as u32).contains(&hp),
                "HP must be 1..{max_hp} (the server recalculates the maximum at login)"
            );
            conn.execute(
                "UPDATE character_skill_state SET hp=?3 WHERE account=?1 AND slot=?2",
                params![account, slot, hp],
            )?;
        }
        if let Some(mp) = req.mp {
            ensure!(mp <= max_mp as u32, "MP must be 0..{max_mp}");
            conn.execute(
                "UPDATE character_skill_state SET mana=?3 WHERE account=?1 AND slot=?2",
                params![account, slot, mp],
            )?;
        }
    }
    ensure!(
        !(req.home && req.position.is_some()),
        "Choose either a position or 'move to home town'"
    );
    if let Some(p) = &req.position {
        ensure!((1..=255).contains(&p.zone), "Zone must be 1..255");
        ensure!(p.x <= 65535 && p.z <= 65535, "x and z must be 0..65535");
        ensure!((-32768..=32767).contains(&p.y), "y must be -32768..32767");
        set_position(conn, account, slot, p.zone, p.x, p.z, p.y)?;
    }
    if req.home {
        let nation = nation_of(c.race);
        let (zone, kx, kz, ex, ez): (u32, u32, u32, u32, u32) = conn
            .query_row(
                "SELECT zone,karus_x,karus_z,elmo_x,elmo_z FROM world_town_starts WHERE zone=?1",
                [u32::from(nation)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow!("The save has no home town start for this nation"))?;
        let (x, z) = if nation == 1 { (kx, kz) } else { (ex, ez) };
        ensure!(
            x * 10 <= 65535 && z * 10 <= 65535,
            "Home town coordinates are out of range"
        );
        set_position(conn, account, slot, zone, x * 10, z * 10, 0)?;
    }
    Ok(())
}

fn set_position(
    conn: &Connection,
    account: &str,
    slot: u8,
    zone: u32,
    x: u32,
    z: u32,
    y: i32,
) -> Result<()> {
    conn.execute(
        "INSERT INTO character_positions(account,slot,zone,x,z,y) VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(account,slot) DO UPDATE SET zone=excluded.zone,x=excluded.x,z=excluded.z,y=excluded.y",
        params![account, slot, zone, x, z, y],
    )?;
    Ok(())
}

// ------------------------------------------------------------------ account

fn canonical_account(conn: &Connection, account: &str) -> Result<String> {
    conn.query_row(
        "SELECT name FROM lobby_accounts WHERE name=?1",
        [account],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| anyhow!("No such account '{account}'"))
}

pub fn set_password(conn: &Connection, account: &str, password: &str) -> Result<()> {
    let account = canonical_account(conn, account)?;
    // The native client encodes the typed ANSI bytes (`hash_password` does too).
    ensure!(
        password.bytes().all(|b| (0x20..=0x7E).contains(&b)),
        "Password may only contain printable ASCII characters (no accents or symbols outside the keyboard basics)"
    );
    let hash = reko_server::admin_api::hash_password(password.as_bytes())?;
    conn.execute(
        "INSERT INTO account_passwords(account,password_hash) VALUES (?1,?2)
         ON CONFLICT(account) DO UPDATE SET password_hash=excluded.password_hash",
        params![account, hash],
    )?;
    Ok(())
}

pub fn reset_seal_password(conn: &Connection, account: &str) -> Result<bool> {
    let account = canonical_account(conn, account)?;
    Ok(conn.execute(
        "DELETE FROM account_seal_passwords WHERE account=?1",
        [account],
    )? > 0)
}

pub fn set_bank(conn: &Connection, account: &str, noah: u64) -> Result<()> {
    let account = canonical_account(conn, account)?;
    refuse_if_online(conn, &account, None)?;
    ensure!(
        noah <= u64::from(COIN_MAX),
        "Inn Noah must be 0..{COIN_MAX}"
    );
    conn.execute(
        "INSERT INTO account_bank(account,coins) VALUES (?1,?2)
         ON CONFLICT(account) DO UPDATE SET coins=excluded.coins",
        params![account, noah as u32],
    )?;
    Ok(())
}

pub fn set_ban(
    conn: &Connection,
    account: &str,
    ban: bool,
    reason: &str,
    hours: Option<u32>,
) -> Result<()> {
    let account = canonical_account(conn, account)?;
    if !ban {
        conn.execute("DELETE FROM account_bans WHERE account=?1", [account])?;
        return Ok(());
    }
    ensure!(reason.len() <= 200, "Reason is too long");
    let now = chrono::Utc::now().timestamp();
    let until = hours.map(|h| now + i64::from(h) * 3600);
    conn.execute(
        "INSERT INTO account_bans(account,banned_at,until,reason,banned_by) VALUES (?1,?2,?3,?4,'admin-tool')
         ON CONFLICT(account) DO UPDATE SET banned_at=excluded.banned_at,until=excluded.until,reason=excluded.reason,banned_by=excluded.banned_by",
        params![account, now, until, reason],
    )?;
    Ok(())
}

/// Whether the character holds the server's administrator privilege.
pub fn is_admin(conn: &Connection, account: &str, slot: u8) -> Result<bool> {
    if !has(conn, "character_privileges") {
        return Ok(false);
    }
    Ok(conn
        .query_row(
            "SELECT is_admin=1 FROM character_privileges WHERE account=?1 AND slot=?2",
            params![account, slot],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Grants or revokes the administrator privilege of one character
/// (`character_privileges.is_admin`, the server's only admin source). The
/// server reads it at login and on every admin command, so the character must
/// be offline. `Save::write` has already created the table.
pub fn set_admin(conn: &Connection, account: &str, slot: u8, admin: bool) -> Result<()> {
    let c = load_character(conn, account, slot)?;
    refuse_if_online(conn, &c.account, Some(slot))?;
    conn.execute(
        "INSERT INTO character_privileges(account,slot,is_admin) VALUES (?1,?2,?3)
         ON CONFLICT(account,slot) DO UPDATE SET is_admin=excluded.is_admin",
        params![c.account, slot, admin],
    )?;
    Ok(())
}

pub fn search_accounts(conn: &Connection, query: &str) -> Result<Value> {
    let like = format!("%{}%", escape_like(query));
    let mut q = conn.prepare(
        "SELECT a.name,a.nation,(SELECT count(*) FROM lobby_characters c WHERE c.account=a.name),
                (SELECT group_concat(name,', ') FROM lobby_characters c WHERE c.account=a.name)
         FROM lobby_accounts a WHERE a.name LIKE ?1 ESCAPE '\\' OR EXISTS
         (SELECT 1 FROM lobby_characters c WHERE c.account=a.name AND c.name LIKE ?1 ESCAPE '\\')
         ORDER BY a.name LIMIT 200",
    )?;
    let rows: Vec<Value> = q
        .query_map([like], |r| {
            Ok(
                json!({"account": r.get::<_, String>(0)?, "nation": r.get::<_, i64>(1)?,
                      "characters": r.get::<_, i64>(2)?, "names": r.get::<_, Option<String>>(3)?}),
            )
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Value::Array(rows))
}

// ------------------------------------------------------------------- search

fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub name: String,
    pub account: String,
    pub nation: Option<u8>,
    pub race: Option<u8>,
    pub class_family: Option<u8>,
    /// novice, skilled or master
    pub class_stage: String,
    pub level_min: Option<u32>,
    pub level_max: Option<u32>,
    pub clan: String,
    pub zone: Option<u32>,
    /// "online", "offline" or empty
    pub online: String,
    pub noah_min: Option<u64>,
    pub noah_max: Option<u64>,
    pub np_min: Option<u64>,
    pub np_max: Option<u64>,
    pub sort: String,
    pub desc: bool,
    pub limit: Option<usize>,
}

#[derive(Default)]
struct Where {
    cond: Vec<String>,
    args: Vec<Sql>,
}

impl Where {
    fn push(&mut self, condition: &str, value: Sql) {
        self.args.push(value);
        self.cond
            .push(condition.replace('?', &format!("?{}", self.args.len())));
    }
}

pub fn search_characters(conn: &Connection, f: &Filters) -> Result<Value> {
    let tables = |n: &str| has(conn, n);
    let (progress, wallets, rewards, positions, clans, online) = (
        tables("character_progress"),
        tables("character_wallets"),
        tables("character_quest_rewards"),
        tables("character_positions"),
        tables("clan_members") && tables("clans"),
        tables("online_characters"),
    );
    let mut sql = String::from("SELECT c.account,c.slot,c.name,c.race,c.class,");
    sql += if progress {
        "COALESCE(p.level,1),"
    } else {
        "1,"
    };
    sql += if wallets {
        "COALESCE(w.coins,0),"
    } else {
        "0,"
    };
    sql += if rewards {
        "COALESCE(q.loyalty,300),"
    } else {
        "300,"
    };
    sql += if positions { "pos.zone," } else { "NULL," };
    sql += if clans { "cl.name," } else { "NULL," };
    sql += if online { "o.since" } else { "NULL" };
    sql += " FROM lobby_characters c";
    if progress {
        sql += " LEFT JOIN character_progress p ON p.account=c.account AND p.slot=c.slot";
    }
    if wallets {
        sql += " LEFT JOIN character_wallets w ON w.account=c.account AND w.slot=c.slot";
    }
    if rewards {
        sql += " LEFT JOIN character_quest_rewards q ON q.account=c.account AND q.slot=c.slot";
    }
    if positions {
        sql += " LEFT JOIN character_positions pos ON pos.account=c.account AND pos.slot=c.slot";
    }
    if clans {
        sql += " LEFT JOIN clan_members cm ON cm.account=c.account AND cm.slot=c.slot LEFT JOIN clans cl ON cl.id=cm.clan_id";
    }
    if online {
        sql += " LEFT JOIN online_characters o ON o.account=c.account AND o.slot=c.slot";
    }
    let mut w = Where::default();
    if !f.name.is_empty() {
        w.push(
            "c.name LIKE ? ESCAPE '\\'",
            Sql::Text(format!("%{}%", escape_like(&f.name))),
        );
    }
    if !f.account.is_empty() {
        w.push(
            "c.account LIKE ? ESCAPE '\\'",
            Sql::Text(format!("%{}%", escape_like(&f.account))),
        );
    }
    match f.nation {
        Some(1) => w.cond.push("c.race<10".into()),
        Some(2) => w.cond.push("c.race>=10".into()),
        _ => {}
    }
    if let Some(race) = f.race {
        w.push("c.race=?", Sql::Integer(i64::from(race)));
    }
    if let Some(family) = f.class_family {
        w.push(
            "(CASE c.class%100 WHEN 1 THEN 1 WHEN 5 THEN 1 WHEN 6 THEN 1 WHEN 2 THEN 2 WHEN 7 THEN 2 WHEN 8 THEN 2 WHEN 3 THEN 3 WHEN 9 THEN 3 WHEN 10 THEN 3 ELSE 4 END)=?",
            Sql::Integer(i64::from(family)),
        );
    }
    match f.class_stage.as_str() {
        "novice" => w.cond.push("c.class%100 BETWEEN 1 AND 4".into()),
        "skilled" => w.cond.push("c.class%100 IN (5,7,9,11)".into()),
        "master" => w.cond.push("c.class%100 IN (6,8,10,12)".into()),
        _ => {}
    }
    if progress {
        if let Some(v) = f.level_min {
            w.push("COALESCE(p.level,1)>=?", Sql::Integer(i64::from(v)));
        }
        if let Some(v) = f.level_max {
            w.push("COALESCE(p.level,1)<=?", Sql::Integer(i64::from(v)));
        }
    }
    if clans && !f.clan.is_empty() {
        w.push(
            "cl.name LIKE ? ESCAPE '\\'",
            Sql::Text(format!("%{}%", escape_like(&f.clan))),
        );
    }
    if positions && let Some(zone) = f.zone {
        w.push("pos.zone=?", Sql::Integer(i64::from(zone)));
    }
    if online {
        match f.online.as_str() {
            "online" => w.cond.push("o.since IS NOT NULL".into()),
            "offline" => w.cond.push("o.since IS NULL".into()),
            _ => {}
        }
    }
    if wallets {
        if let Some(v) = f.noah_min {
            w.push(
                "COALESCE(w.coins,0)>=?",
                Sql::Integer(v.min(i64::MAX as u64) as i64),
            );
        }
        if let Some(v) = f.noah_max {
            w.push(
                "COALESCE(w.coins,0)<=?",
                Sql::Integer(v.min(i64::MAX as u64) as i64),
            );
        }
    }
    if rewards {
        if let Some(v) = f.np_min {
            w.push(
                "COALESCE(q.loyalty,300)>=?",
                Sql::Integer(v.min(i64::MAX as u64) as i64),
            );
        }
        if let Some(v) = f.np_max {
            w.push(
                "COALESCE(q.loyalty,300)<=?",
                Sql::Integer(v.min(i64::MAX as u64) as i64),
            );
        }
    }
    if !w.cond.is_empty() {
        sql += " WHERE ";
        sql += &w.cond.join(" AND ");
    }
    let order = match f.sort.as_str() {
        "account" => "c.account",
        "race" => "c.race",
        "class" => "c.class",
        "level" => "6",
        "noah" => "7",
        "np" => "8",
        "zone" => "9",
        "clan" => "10",
        "online" => "11",
        _ => "c.name",
    };
    sql += &format!(
        " ORDER BY {order} {} , c.name LIMIT {}",
        if f.desc { "DESC" } else { "ASC" },
        f.limit.unwrap_or(500).clamp(1, 2000)
    );
    let mut q = conn.prepare(&sql)?;
    let rows: Vec<Value> = q
        .query_map(rusqlite::params_from_iter(w.args.iter()), |r| {
            let race: u8 = r.get(3)?;
            let class: u16 = r.get(4)?;
            Ok(json!({
                "account": r.get::<_, String>(0)?, "slot": r.get::<_, u8>(1)?,
                "name": r.get::<_, String>(2)?, "race": race, "class": class,
                "class_label": class_label(class), "nation": nation_of(race),
                "level": r.get::<_, i64>(5)?, "noah": r.get::<_, i64>(6)?,
                "np": r.get::<_, i64>(7)?, "zone": r.get::<_, Option<i64>>(8)?,
                "clan": r.get::<_, Option<String>>(9)?, "online": r.get::<_, Option<i64>>(10)?.is_some(),
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Value::Array(rows))
}

/// Values for the filter drop-downs: races, zones and clans present in the save.
pub fn filter_options(conn: &Connection) -> Result<Value> {
    let list = |sql: &str| -> Result<Vec<i64>> {
        let mut q = conn.prepare(sql)?;
        let rows = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    };
    let races = list("SELECT DISTINCT race FROM lobby_characters ORDER BY race")?;
    let zones = if has(conn, "character_positions") {
        list("SELECT DISTINCT zone FROM character_positions ORDER BY zone")?
    } else {
        Vec::new()
    };
    let clans: Vec<String> = if has(conn, "clans") {
        let mut q = conn.prepare("SELECT name FROM clans ORDER BY name")?;
        q.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        Vec::new()
    };
    Ok(json!({"races": races, "zones": zones, "clans": clans}))
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;

// ------------------------------------------------------------------- skills

/// Skill points per tree and the skills the server derives from them. The save
/// stores no separate learned-skill list: skills follow level and tree points.
pub fn skills_json(
    conn: &Connection,
    rules: Option<&Rules>,
    account: &str,
    slot: u8,
) -> Result<Value> {
    let c = load_character(conn, account, slot)?;
    let account = c.account.as_str();
    let level = progress_level(conn, account, slot);
    let points: [u8; 9] = scalar::<Vec<u8>>(
        conn,
        "character_progress",
        "SELECT points FROM character_progress WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .and_then(|p| p.try_into().ok())
    .unwrap_or([0; 9]);
    let learned = rules.map(|r| r.learned_skills(c.class, level, points));
    let hotkeys: Option<usize> = scalar::<Vec<u8>>(
        conn,
        "character_hotkeys",
        "SELECT entries FROM character_hotkeys WHERE account=?1 AND slot=?2",
        account,
        slot,
    )
    .map(|e| e.len() / 4);
    Ok(json!({
        "level": level, "class": c.class, "master": is_master(c.class),
        "has_trees": c.class % 100 >= 5,
        "free": points[0], "trees": &points[5..], "spent": points[5..].iter().map(|p| u32::from(*p)).sum::<u32>(),
        "budget": skill_budget(level),
        "tree_caps": [level, level, level, level.saturating_sub(60).min(LEVEL_CAP - 60)],
        "learned": learned, "skill_bar_entries": hotkeys,
    }))
}
