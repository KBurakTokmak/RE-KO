//! Shared parts of the server-only bots (merchant stalls now, hunters later):
//! the reserved player-id range, the process-wide set of reserved character
//! names, a small random generator and the nickname generator.
//!
//! Bots are never in `Hub::players`; see `merchant_bot.rs` for what that means.
use serde::Deserialize;
use std::{collections::HashSet, sync::Mutex};

/// First player id reserved for bots; real players get lower ids.
pub(crate) const FIRST_ID: u16 = 9600;
/// Most bots the reserved id range can hold.
pub(crate) const MAX_BOTS: usize = 400;
/// Id of the first merchant bot (ids are `MERCHANT_FIRST + index`).
pub(crate) const MERCHANT_FIRST: u16 = FIRST_ID;
/// Most merchant bots.
pub(crate) const MERCHANT_MAX: usize = 110;
/// Id of the first hunting bot.
#[allow(dead_code)] // used by the hunters
pub(crate) const HUNTER_FIRST: u16 = MERCHANT_FIRST + MERCHANT_MAX as u16;
/// Most hunting bots.
#[allow(dead_code)] // used by the hunters
pub(crate) const HUNTER_MAX: usize = 250;

// Monsters and NPCs start at 10000 (`pvp::is_player_id`): the range must end below.
const _: () = assert!(FIRST_ID as usize + MAX_BOTS <= 10_000);
const _: () = assert!(MERCHANT_MAX + HUNTER_MAX <= MAX_BOTS);

/// Whether `id` belongs to the bot range.
#[allow(dead_code)] // used by the hunters
pub(crate) fn is_bot_id(id: u16) -> bool {
    (FIRST_ID..FIRST_ID + MAX_BOTS as u16).contains(&id)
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

// ---- Nicknames -----------------------------------------------------------

/// Word lists of the nickname generator (the `names` rule of the hunter data).
/// Every entry is ASCII letters (words, first names, suffixes, tags) or digits
/// (numbers), already capitalised the way it should appear.
#[derive(Deserialize, Clone, Debug, Default)]
#[allow(dead_code)] // loaded by the hunters
pub(crate) struct NameStyles {
    /// Turkish words and epithets (Kurt, Kartal, Gece).
    pub turkish: Vec<String>,
    /// English MMO words (Shadow, Blade, Storm).
    pub english: Vec<String>,
    /// Turkish first names.
    pub first: Vec<String>,
    /// Tags after a first name or word (`Emre_TR`).
    pub tags: Vec<String>,
    /// Honorific endings (Pasa, Reis, Bey).
    pub suffixes: Vec<String>,
    /// Years, city plates and other lucky numbers.
    pub numbers: Vec<String>,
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
}

const SHAPES: [(Shape, u64); 9] = [
    (Shape::TwoWords, 24),
    (Shape::FirstNumber, 15),
    (Shape::WordNumber, 12),
    (Shape::Wrapped, 8),
    (Shape::FirstTag, 8),
    (Shape::King, 5),
    (Shape::FirstSuffix, 10),
    (Shape::Underscore, 6),
    (Shape::Leet, 8),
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
#[allow(dead_code)] // used by the hunters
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
        // Rare fallback so small word lists cannot run out.
        if attempt >= 200 {
            name.push_str(&rng.range(1, 99).to_string());
        }
        if (4..=20).contains(&name.len())
            && name.as_bytes()[0].is_ascii_alphabetic()
            && crate::characters::valid_name_chars(name.as_bytes())
            && !taken.contains(&name.to_ascii_lowercase())
            && !name_reserved(&name)
        {
            return Some(name);
        }
    }
    None
}

#[cfg(test)]
#[path = "bots_tests.rs"]
mod tests;
