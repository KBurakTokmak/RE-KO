//! Small public surface for the offline admin tool (`admin-tool/`).
//!
//! The tool edits saves while the server is stopped, so it must agree with the
//! server on what an item is: this module wraps the server's item catalog
//! (names, extension rows, slot rules, requirements, limits) and its account
//! password hashing instead of letting the tool copy them. Nothing here is used
//! by the running server.

use crate::{characters::Character, combat, durability, starter};
use reko_assets::{CellValue, Table};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

/// Native quest titles, resolved by flag, class and nation like the journal.
pub struct QuestTitles {
    guide: Vec<Vec<CellValue>>,
    helpers: Vec<Vec<CellValue>>,
}

impl QuestTitles {
    pub fn load(game_dir: &Path) -> Self {
        let read = |file| {
            std::fs::read(game_dir.join("Data").join(file))
                .ok()
                .and_then(|bytes| Table::from_encrypted_bytes(&bytes).ok())
                .map_or_else(Vec::new, |table| table.rows)
        };
        Self {
            guide: read("Quest_guide_us.tbl"),
            helpers: read("Quest_Helper_us.tbl"),
        }
    }

    pub fn title(&self, class: u16, nation: u8, id: u16) -> String {
        crate::quest_journal::guide_row_for(&self.guide, &self.helpers, class, nation, id)
            .map(|row| string(row, 3).trim().to_owned())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| format!("Quest {id}"))
    }
}

/// Largest Noah amount the server stores (wallet, inn bank, mail).
pub const COIN_MAX: u32 = 2_100_000_000;
/// Largest stack in a bag or inn slot (database `count` check).
pub const STACK_MAX: u16 = 9999;
/// Native item flag byte of a sealed item.
pub const FLAG_SEALED: u8 = starter::FLAG_SEALED;
/// Highest character level.
pub const LEVEL_CAP: u8 = crate::progress::LEVEL_CAP;
/// Port the game server listens on (probed to tell whether one is running).
pub const DEFAULT_GAME_PORT: u16 = crate::DEFAULT_GAME_PORT;
/// Item rows that are no items but stand for Noah, experience, kills and the
/// like in quests and trades. Real items follow above them.
const MARKER_ITEMS: std::ops::Range<u32> = 900_000_000..910_000_000;
/// Longest typed account password whose encoded form the login accepts.
pub const PASSWORD_MAX: usize = crate::auth::TYPED_MAX;

/// Equipment slot names, indexed like `character_equipment.equipment_slot`.
/// The index order is the native inventory panel read row by row, three per
/// row; "left"/"right" name the screen side (index 0 is the character's right
/// earring, drawn on the left). Slot 5 (shoulder) takes no 1453 item.
pub const EQUIPMENT_SLOTS: [&str; 14] = [
    "Earring (left)",
    "Helmet",
    "Earring (right)",
    "Necklace",
    "Pauldron",
    "Shoulder",
    "Main hand",
    "Belt",
    "Off hand",
    "Ring (left)",
    "Pads",
    "Ring (right)",
    "Gloves",
    "Boots",
];

/// Item table kind code to a readable label (weapon type, armour class, ...).
pub fn kind_label(kind: i32) -> &'static str {
    match kind {
        0 => "Currency",
        11 => "Dagger",
        21 => "One-handed sword",
        22 => "Two-handed sword",
        31 => "One-handed axe",
        32 => "Two-handed axe",
        41 => "One-handed mace",
        42 => "Two-handed mace",
        51 => "Spear",
        52 => "Two-handed spear",
        60 => "Shield",
        70 => "Bow",
        71 => "Crossbow",
        91 => "Earring",
        92 => "Necklace",
        93 => "Ring",
        94 => "Belt",
        95 => "Scroll / skill item",
        97 => "Consumable",
        98 => "Upgrade / enchant scroll",
        110 => "Staff",
        120 => "Arrow",
        130 => "Throwing spear",
        160 => "Cypher ring",
        210 => "Warrior armour",
        220 => "Rogue armour",
        230 => "Mage armour",
        240 => "Priest armour",
        250 | 255 => "Special scroll",
        _ => "Other",
    }
}

/// Item table slot code to a label (where it is worn).
pub fn slot_label(slot: i32) -> &'static str {
    match slot {
        0 => "Any hand",
        1 => "Right hand",
        2 => "Left hand",
        3 => "Two-handed",
        4 => "Bow (two-handed)",
        5 => "Pauldron",
        6 => "Lower body",
        7 => "Helmet",
        8 => "Gloves",
        9 => "Boots",
        10 => "Earring",
        11 => "Necklace",
        12 => "Ring",
        13 => "Shoulder",
        14 => "Belt",
        105..=109 => "Costume",
        _ => "Not worn",
    }
}

/// A base item row of the original item table.
#[derive(Debug, Clone, Serialize)]
pub struct BaseInfo {
    pub base_id: u32,
    /// Name the player sees, without the `(+n)` upgrade suffix. One base item
    /// can carry several (e.g. "Rare Accessories" holds "Elf-Metal Earring").
    pub name: String,
    /// Name of the base row in the item table.
    pub base_name: String,
    pub kind: i32,
    pub kind_label: &'static str,
    pub slot: i32,
    pub slot_label: &'static str,
    pub race: i32,
    pub class: i32,
    pub min_level: i32,
    pub attack: i32,
    pub defence: i32,
    pub weight: i32,
    pub stackable: bool,
    pub max_durability: i32,
    pub variants: usize,
}

/// One concrete item id (base plus extension) with its display name.
#[derive(Debug, Clone, Serialize)]
pub struct VariantInfo {
    pub id: u32,
    pub ext: u32,
    pub name: String,
    /// Upgrade or power level shown as `(+n)`; `None` for plain items.
    pub level: Option<u32>,
    pub max_durability: u16,
    pub attack: i32,
    pub defence: i32,
}

/// Everything the editor needs to know about one item id.
#[derive(Debug, Clone, Serialize)]
pub struct ItemInfo {
    pub id: u32,
    pub base_id: u32,
    pub name: String,
    pub level: Option<u32>,
    pub kind: i32,
    pub kind_label: &'static str,
    pub slot: i32,
    pub slot_label: &'static str,
    pub stackable: bool,
    pub stack_limit: u16,
    pub max_durability: u16,
    pub two_handed: bool,
    /// Equipment slots (0..14) that accept the item.
    pub equip_slots: Vec<usize>,
    pub costume: bool,
}

/// What the game shows of an item beyond its name.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ItemDetails {
    /// Number of its picture (0: none).
    pub icon: u32,
    /// Grade of the extension row (1 magic, 2 rare, 3 craft, 4 unique, 5
    /// upgrade, 11 and 12 reverse).
    pub grade: i32,
    pub remark: String,
    pub attack: i32,
    /// Seconds between two hits.
    pub delay: f32,
    /// Metres.
    pub range: f32,
    pub defence: i32,
    pub weight: f32,
    /// Label and value of every bonus that is not zero.
    pub bonuses: Vec<(&'static str, i32)>,
    /// Base stats it takes to wear it.
    pub needs: Vec<(&'static str, i32)>,
    /// Lowest and highest level that may wear it.
    pub levels: Option<(u8, u8)>,
}

/// Names of the five stats, as the game writes them.
pub const STAT_NAMES: [&str; 5] = ["STR", "HP", "DEX", "INT", "MP"];

/// Extension columns that add something to the wearer.
const BONUSES: [(usize, &str); 27] = [
    (30, "STR bonus"),
    (31, "HP (stamina) bonus"),
    (32, "DEX bonus"),
    (33, "INT bonus"),
    (34, "MP (magic power) bonus"),
    (35, "HP"),
    (36, "MP"),
    (21, "Fire damage"),
    (22, "Glacier damage"),
    (23, "Lightning damage"),
    (24, "Poison damage"),
    (25, "HP recovery %"),
    (26, "MP damage"),
    (27, "MP recovery %"),
    (28, "Mirror damage"),
    (37, "Fire resistance"),
    (38, "Glacier resistance"),
    (39, "Lightning resistance"),
    (40, "Magic resistance"),
    (41, "Poison resistance"),
    (42, "Curse resistance"),
    (15, "Defence against daggers"),
    (16, "Defence against swords"),
    (17, "Defence against maces"),
    (18, "Defence against axes"),
    (19, "Defence against spears"),
    (20, "Defence against arrows"),
];

/// The server's item catalog, loaded from the client's item tables.
pub struct ItemCatalog {
    inner: combat::Catalog,
    /// How often each generic header occurs per extension group; a header seen
    /// once on a row without a level is a full item name (e.g. an event pendant).
    header_counts: HashMap<u8, HashMap<String, u32>>,
}

fn string(row: &[CellValue], column: usize) -> String {
    match row.get(column) {
        Some(CellValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

impl ItemCatalog {
    /// Loads the item and extension tables from the client's `Data` folder.
    pub fn load(game_dir: &Path) -> anyhow::Result<Self> {
        let inner = combat::Catalog::load_items(game_dir)?;
        let mut header_counts: HashMap<u8, HashMap<String, u32>> = HashMap::new();
        for group in 0..=u8::MAX {
            for row in inner.extension_rows(group) {
                *header_counts
                    .entry(group)
                    .or_default()
                    .entry(string(row, 1).trim().to_string())
                    .or_default() += 1;
            }
        }
        Ok(Self {
            inner,
            header_counts,
        })
    }

    /// Applies the save's server-side level bounds (`ITEM_LEVEL` rules) so the
    /// eligibility check matches that save's server.
    pub fn load_rules(&mut self, db: &rusqlite::Connection) -> anyhow::Result<()> {
        self.inner.load_level_bounds(db)
    }

    fn display(&self, base: &[CellValue], ext: Option<&[CellValue]>) -> (String, Option<u32>) {
        let base_name = string(base, 2).trim().to_string();
        let Some(ext) = ext else {
            return (base_name, None);
        };
        let header = string(ext, 1).trim().to_string();
        let group = combat::integer(base, 1);
        let level = combat::extension_level(group, ext);
        let unique = level.is_none()
            && self
                .header_counts
                .get(&(group as u8))
                .and_then(|counts| counts.get(&header))
                .is_some_and(|n| *n == 1);
        let full = combat::integer(ext, 2) != 0 || header.contains("(+") || unique;
        let name = if full && !header.is_empty() {
            header
        } else {
            let prefix = if header.is_empty() || header == "Upgrade" {
                String::new()
            } else {
                format!("{header} ")
            };
            match level {
                Some(level) => format!("{prefix}{base_name}(+{level})"),
                None => format!("{prefix}{base_name}"),
            }
        };
        // Quest weapons are named after their owner in game.
        (name.replace("<selfname>", "<owner>"), level)
    }

    /// Display name and upgrade level of an item id, composed from the base
    /// name and extension row the way the tables lay them out.
    pub fn display_name(&self, id: u32) -> Option<(String, Option<u32>)> {
        let (base, ext) = self.inner.item(id)?;
        Some(self.display(base, ext))
    }

    /// Maximum durability (base plus extension), as repairs use it.
    pub fn max_durability(&self, id: u32) -> Option<u16> {
        durability::maximum(&self.inner, id)
    }

    /// Item numbers the loot rules may hand out: every base row with each
    /// extension row of its group (the server's `valid` set for drops).
    pub fn loot_item_ids(&self) -> std::collections::HashSet<u32> {
        self.inner.item_ids().collect()
    }

    /// Whether an id exists as a placeable item (base row and extension row).
    pub fn exists(&self, id: u32) -> bool {
        !MARKER_ITEMS.contains(&id) && matches!(self.inner.item(id), Some((_, Some(_))))
    }

    pub fn info(&self, id: u32) -> Option<ItemInfo> {
        let (base, ext) = self.inner.item(id)?;
        ext?;
        let (name, level) = self.display(base, ext);
        let slot = combat::integer(base, 12);
        let kind = combat::integer(base, 10);
        Some(ItemInfo {
            id,
            base_id: id / 1000 * 1000,
            name,
            level,
            kind,
            kind_label: kind_label(kind),
            slot,
            slot_label: slot_label(slot),
            stackable: combat::integer(base, 23) != 0,
            stack_limit: if combat::integer(base, 23) != 0 {
                STACK_MAX
            } else {
                1
            },
            max_durability: self.max_durability(id).unwrap_or(0),
            two_handed: self.inner.two_handed(id),
            equip_slots: (0..14).filter(|s| self.inner.equip_slot(id, *s)).collect(),
            costume: (105..=109).contains(&slot),
        })
    }

    /// Picture, bonuses and requirements of an item id.
    pub fn details(&self, id: u32) -> Option<ItemDetails> {
        let (base, Some(ext)) = self.inner.item(id)? else {
            return None;
        };
        let base = |column| combat::integer(base, column);
        let ext = |column| combat::integer(ext, column);
        let row = self.inner.item(id)?.0;
        let weapon = base(15) > 0;
        // (A unique has its own picture.)
        let icon = if ext(6) > 0 { ext(6) } else { base(7) };
        Some(ItemDetails {
            icon: icon.max(0) as u32,
            grade: ext(7),
            remark: string(row, 3).trim().to_string(),
            attack: if weapon { base(15) + ext(8) } else { 0 },
            delay: if weapon { base(16) as f32 / 100.0 } else { 0.0 },
            range: if weapon { base(17) as f32 / 10.0 } else { 0.0 },
            defence: base(22) + ext(14),
            weight: base(18) as f32 / 10.0,
            bonuses: BONUSES
                .iter()
                .map(|&(column, label)| (label, ext(column)))
                .filter(|&(_, value)| value != 0)
                .collect(),
            needs: STAT_NAMES
                .into_iter()
                .zip(self.inner.stat_needs(id).unwrap_or_default())
                .filter(|&(_, need)| need > 0)
                .collect(),
            levels: self.inner.level_bound(id),
        })
    }

    /// Whether the item can be worn in the equipment slot.
    pub fn fits_slot(&self, id: u32, slot: usize) -> bool {
        self.inner.equip_slot(id, slot)
    }

    /// Costume pieces (item slot codes 105..=109) go to the two costume slots.
    pub fn is_costume(&self, id: u32) -> bool {
        matches!(self.inner.item(id), Some((base, _)) if (105..=109).contains(&combat::integer(base, 12)))
    }

    /// Server equip rules (race, class, level, base stats, rank) for a
    /// character; `Err` carries the reason. The tool warns but may override.
    pub fn eligibility(
        &self,
        id: u32,
        race: u8,
        class: u16,
        level: u8,
        stats: [u8; 5],
    ) -> Result<(), String> {
        let character = Character {
            slot: 0,
            name: String::new(),
            race,
            class,
            face: 0,
            hair: 0,
            stats,
        };
        self.inner
            .eligible(id, &character, level)
            .map_err(|e| e.to_string())
    }

    /// Every in-game item name (upgrade levels folded together) of every base
    /// item that has extension rows, so can be placed at all.
    pub fn bases(&self) -> Vec<BaseInfo> {
        let mut bases: Vec<BaseInfo> = Vec::new();
        let mut ids: Vec<u32> = self.inner.base_ids().collect();
        ids.sort_unstable();
        for id in ids {
            let Some((base, _)) = self.inner.item(id) else {
                continue;
            };
            let mut families: Vec<(String, Vec<VariantInfo>)> = Vec::new();
            for variant in self.variants(id) {
                let family = family_name(&variant.name).to_string();
                match families.iter_mut().find(|(name, _)| *name == family) {
                    Some((_, members)) => members.push(variant),
                    None => families.push((family, vec![variant])),
                }
            }
            let kind = combat::integer(base, 10);
            let slot = combat::integer(base, 12);
            let base_name = string(base, 2).trim().to_string();
            for (family, members) in families {
                let first = members
                    .iter()
                    .min_by_key(|v| v.level.unwrap_or(0))
                    .expect("a family has members");
                let min_level = self
                    .inner
                    .level_bound(first.id)
                    .map_or(combat::integer(base, 26), |(low, _)| i32::from(low));
                bases.push(BaseInfo {
                    base_id: id,
                    name: family,
                    base_name: base_name.clone(),
                    kind,
                    kind_label: kind_label(kind),
                    slot,
                    slot_label: slot_label(slot),
                    race: combat::integer(base, 13),
                    class: combat::integer(base, 14),
                    min_level,
                    attack: first.attack,
                    defence: first.defence,
                    weight: combat::integer(base, 18),
                    stackable: combat::integer(base, 23) != 0,
                    max_durability: i32::from(first.max_durability),
                    variants: members.len(),
                });
            }
        }
        bases
    }

    /// Extension ids valid for a base: generic rows plus rows authored for it.
    fn variant_ids(&self, base_id: u32) -> Vec<u32> {
        let Some((base, _)) = self.inner.item(base_id) else {
            return Vec::new();
        };
        let mut ids: Vec<u32> = self
            .inner
            .extension_rows(combat::integer(base, 1) as u8)
            .filter(|row| {
                let ext = combat::integer(row, 0);
                let owner = combat::integer(row, 2);
                (0..1000).contains(&ext) && (owner == 0 || owner as u32 == base_id)
            })
            .map(|row| combat::integer(row, 0) as u32)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// All variants (extension rows) of a base item with their names.
    /// Variants of one in-game name of a base item (see [`family_name`]).
    pub fn family_variants(&self, base_id: u32, family: &str) -> Vec<VariantInfo> {
        self.variants(base_id)
            .into_iter()
            .filter(|v| family_name(&v.name) == family)
            .collect()
    }

    pub fn variants(&self, base_id: u32) -> Vec<VariantInfo> {
        let Some((base, _)) = self.inner.item(base_id) else {
            return Vec::new();
        };
        self.variant_ids(base_id)
            .into_iter()
            .filter_map(|ext| {
                let id = base_id + ext;
                let (_, row) = self.inner.item(id)?;
                let row = row?;
                let (name, level) = self.display(base, Some(row));
                Some(VariantInfo {
                    id,
                    ext,
                    name,
                    level,
                    max_durability: self.max_durability(id).unwrap_or(0),
                    attack: combat::integer(base, 15) + combat::integer(row, 8),
                    defence: combat::integer(base, 22) + combat::integer(row, 14),
                })
            })
            .collect()
    }
}

/// The price of one plus level of an item, in Noah for one unit.
#[derive(Debug, Clone, Serialize)]
pub struct PriceCell {
    pub id: u32,
    pub plus: u32,
    /// Lowest and highest price bots ask; `None` when they never list it.
    pub market: Option<[u32; 2]>,
    /// What an NPC pays.
    pub npc: u64,
}

/// An item with the prices of all its plus levels.
#[derive(Debug, Clone, Serialize)]
pub struct PriceRow {
    pub name: String,
    pub kind: i32,
    pub kind_label: &'static str,
    pub grade: i32,
    pub class: i32,
    pub level: i32,
    /// How many items share this name and these prices (one per race, say).
    pub versions: usize,
    pub cells: Vec<PriceCell>,
}

/// What natural bots ask on their stalls for every item, by the server's own
/// rule. Empty when the save has no merchant bot rules.
pub fn price_list(
    db: &rusqlite::Connection,
    catalog: &ItemCatalog,
) -> anyhow::Result<Vec<PriceRow>> {
    let inner = &catalog.inner;
    let Some(prices) = crate::hunt_bot::PriceList::load(db, inner)? else {
        return Ok(Vec::new());
    };
    let grade = |id| match inner.item(id) {
        Some((_, Some(ext))) => combat::integer(ext, 7),
        _ => 0,
    };
    let mut bases: Vec<u32> = inner.base_ids().filter(|&id| id < 900_000_000).collect();
    bases.sort_unstable();
    let mut rows: Vec<PriceRow> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for base_id in bases {
        let Some((base, _)) = inner.item(base_id) else {
            continue;
        };
        // (Reverse items count their levels anew, so they get their own row.)
        let mut families: BTreeMap<(String, bool), BTreeMap<u32, u32>> = BTreeMap::new();
        for variant in catalog.variants(base_id) {
            let family = family_name(&variant.name);
            if family.is_empty() {
                continue;
            }
            families
                .entry((family.to_string(), grade(variant.id) >= 11))
                .or_default()
                .entry(variant.level.unwrap_or(0))
                .or_insert(variant.id);
        }
        for ((name, _), levels) in families {
            let cells: Vec<PriceCell> = levels
                .iter()
                .map(|(&plus, &id)| PriceCell {
                    id,
                    plus,
                    market: prices.range(inner, id),
                    npc: crate::hunt_bot::PriceList::npc(inner, id),
                })
                .collect();
            let Some(first) = cells.first() else {
                continue;
            };
            let row = PriceRow {
                kind: combat::integer(base, 10),
                kind_label: kind_label(combat::integer(base, 10)),
                grade: grade(first.id),
                class: combat::integer(base, 14),
                level: inner
                    .level_bound(first.id)
                    .map_or(combat::integer(base, 26), |(low, _)| i32::from(low)),
                versions: 1,
                name,
                cells,
            };
            let key = format!(
                "{}|{}|{:?}",
                row.name,
                row.kind,
                row.cells
                    .iter()
                    .map(|c| (c.plus, c.market, c.npc))
                    .collect::<Vec<_>>()
            );
            if let Some(&at) = seen.get(&key) {
                rows[at].versions += 1;
            } else {
                seen.insert(key, rows.len());
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

/// An item name without its trailing `(+n)` upgrade suffix.
pub fn family_name(name: &str) -> &str {
    match name.rfind("(+") {
        Some(at) if name.ends_with(')') => name[..at].trim_end(),
        _ => name,
    }
}

/// Lowercase letters and digits only, so "elf metal" finds "Elf-Metal".
pub fn search_key(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Stat points a character of this level owns in total: the unspent plus the
/// ones added on top of the creation stats (what a stat reset hands back).
pub fn stat_budget(level: u8) -> u16 {
    crate::stat_points::stat_budget(level)
}

/// Skill points a character of this level owns in total (free plus the ones
/// spent in the skill trees): two per level from level 10, as a skill reset
/// restores them.
pub fn skill_budget(level: u8) -> u16 {
    u16::from(level.saturating_sub(9)) * 2
}

/// A skill the character has learned, derived from level and tree points.
#[derive(Debug, Clone, Serialize)]
pub struct LearnedSkill {
    pub id: u32,
    pub name: String,
    /// 0 basic skills (level gated), 5..=8 skill trees.
    pub tree: u16,
    pub required_points: u16,
    pub mana: u16,
}

/// Where a natural bot's stat and skill points are.
#[derive(Debug, Clone, Serialize)]
pub struct NaturalBuild {
    /// Stats at creation and now, without gear (see [`STAT_NAMES`]).
    pub base: [u8; 5],
    pub stats: [u8; 5],
    /// `[free, _, _, _, _, tree5..tree8]`.
    pub skills: [u8; 9],
}

/// Creation stats and the skill table, for the stat/skill budgets of a character.
pub struct Rules {
    creation: crate::characters::CreationRules,
    skills: crate::skills::Catalog,
}

impl Rules {
    pub fn load(game_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            creation: crate::characters::CreationRules::load(game_dir)?,
            skills: crate::skills::Catalog::load(game_dir)?,
        })
    }

    /// Original creation stats of a race and class.
    pub fn base_stats(&self, race: u8, class: u16) -> Option<[u8; 5]> {
        self.creation.base_stats(race, class)
    }

    /// The points of a natural bot. The save does not hold them: the server
    /// works them out from its level, build and seed, and so does this.
    pub fn natural_build(
        &self,
        race: u8,
        class: u16,
        job: u8,
        spec: &str,
        level: u8,
        seed: u64,
    ) -> Option<NaturalBuild> {
        let base = self.base_stats(race, class)?;
        let (stats, skills) = crate::hunt_bot::natural_build(base, job, spec, level, seed);
        Some(NaturalBuild {
            base,
            stats,
            skills,
        })
    }

    /// Class skills the server treats as learned with this level and
    /// `character_progress.points` (`[free, _, _, _, _, tree5..tree8]`).
    pub fn learned_skills(&self, class: u16, level: u8, points: [u8; 9]) -> Vec<LearnedSkill> {
        let mut out: Vec<LearnedSkill> = self
            .skills
            .spells
            .values()
            .filter(|s| s.skill_group != 0 && s.learned_by(class, level, &points))
            .map(|s| LearnedSkill {
                id: s.id,
                name: s.name.clone(),
                tree: s.skill_group % 10,
                required_points: s.required_points,
                mana: s.mana,
            })
            .collect();
        out.sort_by_key(|s| (s.tree, s.required_points, s.id));
        out
    }
}

/// Experience needed for each level (from the client's experience table).
pub fn level_thresholds(game_dir: &Path) -> anyhow::Result<BTreeMap<u8, u32>> {
    let table =
        Table::from_encrypted_bytes(&std::fs::read(game_dir.join("Data/Player_experience.tbl"))?)?;
    table
        .rows
        .iter()
        .map(|r| {
            Ok((
                u8::try_from(combat::integer(r, 0))?,
                u32::try_from(combat::integer(r, 1))?,
            ))
        })
        .collect()
}

/// Hashes a typed account password as the server does on first login (Argon2id,
/// PHC string): the native client encodes it before sending, so the hash is of
/// that form.
pub fn hash_password(password: &[u8]) -> anyhow::Result<String> {
    anyhow::ensure!(
        (1..=PASSWORD_MAX).contains(&password.len()) && !password.contains(&0),
        "password must be 1 to {PASSWORD_MAX} bytes"
    );
    crate::auth::hash(&crate::auth::native_form(password))
}

/// Checks a typed password against a stored hash with the server's verifier.
pub fn verify_password(hash: &str, password: &[u8]) -> anyhow::Result<bool> {
    crate::auth::verify(hash, &crate::auth::native_form(password))
}

/// Whether an account name is one the login accepts (stored lower-cased).
pub fn valid_account_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_hash_like_the_login_and_reject_unusable_input() {
        let hash = hash_password(b"Secret1").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password(&hash, b"Secret1").unwrap());
        assert!(!verify_password(&hash, b"secret1").unwrap());
        assert!(hash_password(b"").is_err());
        assert!(hash_password(&[b'a'; PASSWORD_MAX]).is_ok());
        assert!(hash_password(&[b'a'; PASSWORD_MAX + 1]).is_err());
        assert!(hash_password(b"a\0b").is_err());
        assert!(valid_account_name("Admin_1"));
        assert!(!valid_account_name("bad name"));
    }

    #[test]
    fn original_item_names_levels_and_variants_when_available() {
        let game = reko_common::game_dir();
        if !game.join("Data/item_org_us.tbl").exists() {
            return;
        }
        let catalog = ItemCatalog::load(&game).unwrap();
        assert_eq!(catalog.display_name(110110000).unwrap().0, "Dagger");
        assert_eq!(
            catalog.display_name(110110001).unwrap().0,
            "Dagger(+1)",
            "generic Upgrade rows read as base name plus level"
        );
        let vane = catalog.display_name(119111130).unwrap();
        assert_eq!(vane, ("Dark Vane(+10)".to_string(), Some(10)));
        let variants = catalog.variants(119111000);
        assert!(
            variants
                .iter()
                .any(|v| v.id == 119111127 && v.level == Some(7))
        );
        assert!(variants.iter().all(|v| v.name.starts_with("Dark Vane")
            || v.ext < 121
            || v.ext > 150
            || v.name.contains("Dark Vane")));
        assert!(catalog.exists(110110001));
        assert!(!catalog.exists(900000000));
        let info = catalog.info(110110001).unwrap();
        assert!(info.equip_slots.contains(&6) && info.equip_slots.contains(&8));
        assert!(!info.stackable);
        assert_eq!(
            info.max_durability,
            catalog.max_durability(110110001).unwrap()
        );
        let bases = catalog.bases();
        assert!(bases.len() > 500);
        // Unique names hidden under generic base rows are listed by their own name.
        let elf = bases
            .iter()
            .find(|b| b.name == "Elf-Metal Earring")
            .expect("Elf-Metal Earring is listed");
        assert_eq!(elf.base_name, "Rare Accessories");
        let family = catalog.family_variants(elf.base_id, &elf.name);
        assert_eq!(family.len(), elf.variants);
        assert!(family.iter().any(|v| v.level == Some(10)));
        assert!(
            family
                .iter()
                .all(|v| v.name.starts_with("Elf-Metal Earring"))
        );
        assert_eq!(search_key("Elf-Metal Earring"), "elfmetalearring");
        assert_eq!(family_name("Dark Vane(+10)"), "Dark Vane");
    }
}
