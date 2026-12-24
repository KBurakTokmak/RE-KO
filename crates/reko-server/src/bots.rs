//! Shared parts of the server-only bots (merchant stalls now, hunters later):
//! the reserved player-id range, the process-wide set of reserved character
//! names, a small random generator and the nickname generator.
//!
//! Bots are never in `Hub::players`; see `merchant_bot.rs` for what that means.
use crate::{
    characters::Character,
    combat::{self, Catalog},
    starter::Item,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Mutex,
};

/// Monsters and NPCs begin here. Player and bot IDs stay below this boundary.
const NPC_FIRST: u16 = 10_000;
/// First player id reserved for bots; real players get lower ids.
pub(crate) const FIRST_ID: u16 = NPC_FIRST - MAX_BOTS as u16;
/// Combined limit of all three populations.
pub(crate) const MAX_BOTS: usize = MERCHANT_MAX + HUNTER_MAX + NATURAL_MAX;
/// Id of the first merchant bot (ids are `MERCHANT_FIRST + index`).
pub(crate) const MERCHANT_FIRST: u16 = FIRST_ID;
/// Most merchant bots.
pub(crate) const MERCHANT_MAX: usize = 110;
/// Id of the first hunting bot.
pub(crate) const HUNTER_FIRST: u16 = MERCHANT_FIRST + MERCHANT_MAX as u16;
/// Most hunting bots.
pub(crate) const HUNTER_MAX: usize = 250;
/// Id of the first natural bot (a real-progression player, see `hunt_natural.rs`).
pub(crate) const NATURAL_FIRST: u16 = HUNTER_FIRST + HUNTER_MAX as u16;
/// Natural bot ids (and so the most natural bots online at once): the
/// grinders (`NATURAL_WANTED_MAX`) plus the resting ones standing at stalls.
pub(crate) const NATURAL_MAX: usize = NATURAL_WANTED_MAX + NATURAL_REST_MAX;
/// Most natural bots an administrator may ask to play (`op bots natural`);
/// the rest of the ids hold bots resting at a stall.
pub(crate) const NATURAL_WANTED_MAX: usize = 3_000;
/// Most natural bots resting at a stall: they all stand in Moradon, where a
/// player's client draws every one of them.
pub(crate) const NATURAL_REST_MAX: usize = 700;

const _: () = assert!(MAX_BOTS < NPC_FIRST as usize);

/// Whether `id` belongs to the bot range.
#[cfg(test)]
pub(crate) fn is_bot_id(id: u16) -> bool {
    (FIRST_ID..FIRST_ID + MAX_BOTS as u16).contains(&id)
}

// ---- Head counts ---------------------------------------------------------

/// The three bot populations an administrator sizes with `op bots`. They are
/// independent: each has its own count, id range and roster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Merchant,
    Hunter,
    /// Real-progression players (`hunt_natural.rs`).
    Natural,
}

impl Kind {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Kind::Merchant => "merchant",
            Kind::Hunter => "hunter",
            Kind::Natural => "natural",
        }
    }
}

/// Runtime table of the administrator's bot head counts. It is not part of
/// the world template: a new save has no rows, so every kind starts at 0. A
/// table made before the natural bots existed is rebuilt with the wider kind
/// list (rows kept).
pub(crate) fn initialize(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    const CREATE: &str = "CREATE TABLE bot_counts (
        kind TEXT PRIMARY KEY CHECK(kind IN ('merchant','hunter','natural')),
        count INTEGER NOT NULL CHECK(count >= 0))";
    use rusqlite::OptionalExtension;
    let sql: Option<String> = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='bot_counts'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    match sql {
        None => db.execute_batch(CREATE),
        Some(sql) if sql.contains("'natural'") => Ok(()),
        Some(_) => {
            let tx = db.unchecked_transaction()?;
            tx.execute_batch(&format!(
                "ALTER TABLE bot_counts RENAME TO bot_counts_old; {CREATE};
                 INSERT INTO bot_counts SELECT kind,count FROM bot_counts_old;
                 DROP TABLE bot_counts_old;"
            ))?;
            tx.commit()
        }
    }
}

/// The saved head count of a kind (0 when never set).
pub(crate) fn load_count(db: &rusqlite::Connection, kind: Kind) -> rusqlite::Result<usize> {
    use rusqlite::OptionalExtension;
    Ok(db
        .query_row(
            "SELECT count FROM bot_counts WHERE kind=?1",
            [kind.key()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map_or(0, |n| n.max(0) as usize))
}

pub(crate) fn save_count(
    db: &rusqlite::Connection,
    kind: Kind,
    count: usize,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO bot_counts(kind,count) VALUES(?1,?2)
         ON CONFLICT(kind) DO UPDATE SET count=excluded.count",
        rusqlite::params![kind.key(), count as i64],
    )?;
    Ok(())
}

// ---- Names ---------------------------------------------------------------

static RESERVED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Whether a bot uses this character name (any case). Character creation and
/// renaming refuse these names for as long as the server runs.
pub(crate) fn name_reserved(name: &str) -> bool {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|names| names.contains(&name.to_ascii_lowercase()))
}

/// Names characters took while the server runs (creation and rename record
/// them), so a bot never picks one. Each lock is held alone, briefly.
static CHARACTER_NAMES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub(crate) fn note_character_name(name: &str) {
    CHARACTER_NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(name.to_ascii_lowercase());
}

fn character_name_used(name: &str) -> bool {
    CHARACTER_NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|names| names.contains(&name.to_ascii_lowercase()))
}

/// Frees a retired bot's name again (never one a character uses).
pub(crate) fn release(name: &str) {
    if character_name_used(name) {
        return;
    }
    if let Some(names) = RESERVED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        names.remove(&name.to_ascii_lowercase());
    }
}

pub(crate) fn reserve(name: &str) {
    RESERVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(name.to_ascii_lowercase());
}

// ---- Random numbers ------------------------------------------------------

/// Small xorshift generator; stock, looks and names need variety, not security.
#[derive(Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        // splitmix64 finaliser: neighbouring seeds give unrelated streams.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self((z ^ (z >> 31)) | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in `lo..=hi`.
    pub(crate) fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            lo
        } else {
            lo + self.next() % (hi - lo + 1)
        }
    }
    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        (!items.is_empty()).then(|| &items[self.range(0, items.len() as u64 - 1) as usize])
    }
}

// ---- Dressing ------------------------------------------------------------

/// Highest upgrade level a worn variant can have.
const MAX_PLUS: u8 = 10;

/// The id of the `+plus` variant of an item, when the item tables list it as
/// an upgrade row (`base + plus`, extension header "Upgrade").
pub(crate) fn upgrade_variant(catalog: &Catalog, base: u32, plus: u8) -> Option<u32> {
    if plus == 0 || plus > MAX_PLUS {
        return None;
    }
    let id = base / 1000 * 1000 + u32::from(plus);
    let (_, Some(ext)) = catalog.item(id)? else {
        return None;
    };
    let header = match ext.get(1) {
        Some(reko_assets::CellValue::String(text)) => text.trim(),
        _ => "",
    };
    (header == "Upgrade" && combat::integer(ext, 0) == i32::from(plus)).then_some(id)
}

/// Upgrade level of a hunter by character level: mostly +1..+3 below 20,
/// +1..+5 for 20 to 40, +3..+7 above, and a rare +8.
pub(crate) fn plus_for_level(level: u8, rng: &mut Rng) -> u8 {
    let (low, high) = match level {
        0..=19 => (1, 3),
        20..=40 => (1, 5),
        _ => (3, 7),
    };
    if rng.range(1, 100) <= 4 {
        (high + 1).min(8) as u8
    } else {
        rng.range(low, high) as u8
    }
}

/// An armour set's piece differs from the set's level now and then by one.
pub(crate) fn jitter_plus(set: u8, rng: &mut Rng) -> u8 {
    match rng.range(0, 9) {
        0 if set > 1 => set - 1,
        1 if set < MAX_PLUS => set + 1,
        _ => set,
    }
}

fn worn(catalog: &Catalog, id: u32) -> Item {
    let (row, ext) = catalog.item(id).unzip();
    Item {
        id,
        durability: u16::try_from(
            row.map_or(0, |r| combat::integer(r, 19))
                + ext.flatten().map_or(0, |e| combat::integer(e, 12)),
        )
        .unwrap_or(100),
        count: 1,
        flag: 0,
    }
}

/// Weapons in the 1453 +41..+48 series carry the base family's element.
/// Check the actual row: the same suffix on a shield can mean reflection.
pub(crate) fn elemental_weapon(catalog: &Catalog, base: u32, plus: u8) -> Option<Item> {
    if !(1..=8).contains(&plus) {
        return None;
    }
    let id = base / 1000 * 1000 + 40 + u32::from(plus);
    let (_, Some(ext)) = catalog.item(id)? else {
        return None;
    };
    (combat::integer(ext, 0) == (id % 1000) as i32
        && combat::integer(ext, 7) == 5
        && (21..25).any(|column| combat::integer(ext, column) > 0))
    .then(|| worn(catalog, id))
}

/// A wearable `+plus` variant of `base` (a lower one when the stats or class
/// cannot wear that upgrade level), never a +0 item.
fn variant_for(
    catalog: &Catalog,
    character: &Character,
    level: u8,
    base: u32,
    plus: u8,
) -> Option<Item> {
    (1..=plus.clamp(1, MAX_PLUS))
        .rev()
        .chain(plus.saturating_add(1)..=MAX_PLUS)
        .filter_map(|p| upgrade_variant(catalog, base, p))
        .find(|&id| catalog.eligible(id, character, level).is_ok())
        .map(|id| worn(catalog, id))
}

/// Dresses a bot: for every `(slot, base item)` of `wanted` the variant
/// `plus` (armour pieces jittered by one now and then) the character can wear;
/// when a wanted item cannot be worn, or a `required` slot has none, the best
/// wearable item of `spare[slot]` (highest item level first). Never leaves a
/// required slot empty or wears an item the character may not.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dress(
    catalog: &Catalog,
    character: &Character,
    level: u8,
    wanted: &BTreeMap<usize, u32>,
    spare: &HashMap<usize, Vec<u32>>,
    required: &[usize],
    plus: u8,
    rng: &mut Rng,
) -> anyhow::Result<Vec<(usize, Item)>> {
    let mut slots: Vec<usize> = wanted.keys().copied().collect();
    for &slot in required {
        if !slots.contains(&slot) {
            slots.push(slot);
        }
    }
    let mut out = Vec::new();
    for slot in slots {
        let own = jitter_plus(plus, rng);
        let mut item = wanted
            .get(&slot)
            .and_then(|&base| variant_for(catalog, character, level, base, own));
        if item.is_none() {
            let mut options: Vec<u32> = spare.get(&slot).cloned().unwrap_or_default();
            options.sort_by_key(|&id| {
                std::cmp::Reverse(
                    catalog
                        .item(id)
                        .map_or(0, |(row, _)| combat::integer(row, 26)),
                )
            });
            item = options
                .into_iter()
                .find_map(|base| variant_for(catalog, character, level, base, own));
        }
        match item {
            Some(item) => out.push((slot, item)),
            None if required.contains(&slot) => {
                anyhow::bail!("nothing wearable for slot {slot} at level {level}")
            }
            None => {}
        }
    }
    Ok(out)
}

// ---- Nicknames -----------------------------------------------------------

/// Word lists of the nickname generator (the `names` rule of the hunter data).
/// Every entry is ASCII letters (words, first names, suffixes, tags) or digits
/// (numbers), already capitalised the way it should appear.
#[derive(Deserialize, Clone, Debug, Default)]
pub(crate) struct NameStyles {
    /// Turkish words and epithets (Kurt, Kartal, Gece).
    pub turkish: Vec<String>,
    /// English MMO words (Shadow, Blade, Storm).
    pub english: Vec<String>,
    /// Turkish and international first names.
    pub first: Vec<String>,
    /// Tags after a first name or word (`Emre_TR`).
    pub tags: Vec<String>,
    /// Honorific endings (Pasa, Reis, Bey).
    pub suffixes: Vec<String>,
    /// Years, city plates and other lucky numbers.
    pub numbers: Vec<String>,
    /// Short fantasy names and ready-made MMO handles.
    #[serde(default)]
    pub handles: Vec<String>,
}

/// Shapes of a nickname, with their relative weight.
#[derive(Clone, Copy)]
enum Shape {
    /// `KaraWolf`, `ShadowKurt`
    TwoWords,
    /// `Emre1905`
    FirstNumber,
    /// `Bozkurt34`
    WordNumber,
    /// `xKurtx`
    Wrapped,
    /// `Mert_TR`
    FirstTag,
    /// `KralBurak`
    King,
    /// `OnurReis`
    FirstSuffix,
    /// `Dark_Phoenix`
    Underscore,
    /// `Sh4dowKurt`: a two-word name with light leetspeak.
    Leet,
    /// A short standalone handle, sometimes with a number.
    Handle,
}

const SHAPES: [(Shape, u64); 10] = [
    (Shape::TwoWords, 27),
    (Shape::FirstNumber, 8),
    (Shape::WordNumber, 9),
    (Shape::Wrapped, 6),
    (Shape::FirstTag, 4),
    (Shape::King, 2),
    (Shape::FirstSuffix, 3),
    (Shape::Underscore, 5),
    (Shape::Leet, 7),
    (Shape::Handle, 29),
];

fn leet(name: &str, rng: &mut Rng) -> String {
    let swaps: Vec<usize> = name
        .bytes()
        .enumerate()
        .filter(|(_, b)| matches!(b.to_ascii_lowercase(), b'a' | b'e' | b'i' | b'o' | b's'))
        .map(|(i, _)| i)
        .collect();
    let Some(&at) = rng.pick(&swaps) else {
        return name.to_string();
    };
    let digit = match name.as_bytes()[at].to_ascii_lowercase() {
        b'a' => '4',
        b'e' => '3',
        b'i' => '1',
        b'o' => '0',
        _ => '5',
    };
    let mut out = name.to_string();
    out.replace_range(at..=at, &digit.to_string());
    out
}

/// One name of the given shape, or `None` when its word lists are empty.
fn build(shape: Shape, rng: &mut Rng, parts: &NameStyles, words: &[&String]) -> Option<String> {
    let word = |rng: &mut Rng| rng.pick(words).map(|w| w.as_str());
    match shape {
        Shape::TwoWords | Shape::Leet => {
            let (a, b) = (word(rng)?, word(rng)?);
            (a != b).then(|| format!("{a}{b}"))
        }
        Shape::Underscore => {
            let (a, b) = (word(rng)?, word(rng)?);
            (a != b).then(|| format!("{a}_{b}"))
        }
        Shape::WordNumber => {
            let w = word(rng)?;
            Some(format!("{w}{}", rng.pick(&parts.numbers)?))
        }
        Shape::Wrapped => {
            let w = word(rng)?;
            Some(if rng.range(0, 3) == 0 {
                format!("xX{w}Xx")
            } else {
                format!("x{w}x")
            })
        }
        Shape::Handle => {
            let handle = rng.pick(&parts.handles)?;
            Some(match rng.range(0, 3) {
                0 => format!("{handle}{}", rng.pick(&parts.numbers)?),
                1 => handle.to_ascii_lowercase(),
                _ => handle.clone(),
            })
        }
        Shape::FirstNumber => Some(format!(
            "{}{}",
            rng.pick(&parts.first)?,
            rng.pick(&parts.numbers)?
        )),
        Shape::FirstTag => Some(format!(
            "{}_{}",
            rng.pick(&parts.first)?,
            rng.pick(&parts.tags)?
        )),
        Shape::King => Some(format!("Kral{}", rng.pick(&parts.first)?)),
        Shape::FirstSuffix => Some(format!(
            "{}{}",
            rng.pick(&parts.first)?,
            rng.pick(&parts.suffixes)?
        )),
    }
}

/// A varied, realistic MMO nickname (some in Turkish-MMO style), or `None`
/// when no free name was found. ASCII, 4 to 20 characters, starts with a
/// letter, and neither in `taken` (lowercase names) nor reserved. The result is
/// not reserved here. Deterministic for a given generator state.
pub(crate) fn nickname(
    rng: &mut Rng,
    parts: &NameStyles,
    taken: &HashSet<String>,
) -> Option<String> {
    let words: Vec<&String> = parts.turkish.iter().chain(&parts.english).collect();
    let total: u64 = SHAPES.iter().map(|&(_, w)| w).sum();
    for attempt in 0..400 {
        let mut roll = rng.range(0, total - 1);
        let shape = SHAPES
            .iter()
            .find(|&&(_, w)| {
                let hit = roll < w;
                roll = roll.saturating_sub(w);
                hit
            })
            .map_or(Shape::TwoWords, |&(s, _)| s);
        let Some(mut name) = build(shape, rng, parts, &words) else {
            continue;
        };
        if matches!(shape, Shape::Leet) {
            name = leet(&name, rng);
        }
        // Rare fallback so small word lists and large tables of names cannot
        // run out: two digits first, then up to four.
        if attempt >= 300 {
            name.push_str(&rng.range(100, 9_999).to_string());
        } else if attempt >= 200 {
            name.push_str(&rng.range(1, 99).to_string());
        }
        if (4..=20).contains(&name.len())
            && name.as_bytes()[0].is_ascii_alphabetic()
            && crate::characters::valid_name_chars(name.as_bytes())
            && !taken.contains(&name.to_ascii_lowercase())
            && !name_reserved(&name)
            && !character_name_used(&name)
        {
            return Some(name);
        }
    }
    None
}

#[cfg(test)]
#[path = "bots_tests.rs"]
mod tests;
