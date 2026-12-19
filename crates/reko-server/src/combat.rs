//! Class coefficients and original-item contributions for combat attributes.

use crate::{characters::Character, progress::Progress, starter::Item};
use reko_assets::{CellValue, Table};
use std::{collections::HashMap, path::Path};

pub(crate) fn integer(row: &[CellValue], column: usize) -> i32 {
    match row.get(column) {
        Some(CellValue::U8(v)) => i32::from(*v),
        Some(CellValue::I8(v)) => i32::from(*v),
        Some(CellValue::U16(v)) => i32::from(*v),
        Some(CellValue::I16(v)) => i32::from(*v),
        Some(CellValue::U32(v)) => *v as i32,
        Some(CellValue::I32(v)) => *v,
        _ => 0,
    }
}

/// Upgrade level a generic extension row stands for.
pub(crate) fn extension_level(group: i32, ext: &[CellValue]) -> Option<u32> {
    let id = integer(ext, 0);
    let header = match ext.get(1) {
        Some(CellValue::String(text)) => text.as_str(),
        _ => "",
    };
    if let Some(at) = header.rfind("(+") {
        let digits: String = header[at + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(level) = digits.parse() {
            return Some(level);
        }
    }
    let remark = match ext.get(3) {
        Some(CellValue::String(text)) => text.as_str(),
        _ => "",
    };
    let trailing: String = remark
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if let Ok(level) = trailing.parse::<u32>()
        && level > 0
        && integer(ext, 2) == 0
    {
        return Some(level);
    }
    if id == 0 {
        return None;
    }
    // Weapon/armour tables list power series in blocks (10 rows early, 30 in
    // the later groups); accessory tables carry no level in the id.
    let block = match group {
        0..=17 => 10,
        24..=41 => 30,
        _ => return None,
    };
    (integer(ext, 2) == 0).then(|| ((id - 1) % block + 1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_equip_requirements_preserve_starter_dagger_and_gate_master_armor() {
        let game = reko_common::game_dir();
        let rules = Path::new("../../logs/reference-coefficients.csv");
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let mut catalog = Catalog::load(&game, rules).unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::loot::initialize(&db).unwrap();
        db.execute_batch("INSERT INTO world_reference_rules VALUES ('ITEM_LEVEL',110110001,'[1,80]'),('ITEM_LEVEL',246002001,'[60,80]');").unwrap();
        catalog.load_level_bounds(&db).unwrap();
        let mut c = Character {
            slot: 0,
            name: "Requirements".into(),
            race: 2,
            class: 108,
            face: 0,
            hair: 0,
            stats: [60, 150, 255, 50, 50],
        };
        assert!(
            catalog.eligible(110110001, &c, 1).is_ok(),
            "server level1 dagger rule takes precedence over unused client gear-level value"
        );
        assert!(catalog.eligible(246002001, &c, 80).is_ok());
        assert!(catalog.eligible(246002001, &c, 59).is_err());
        // Mage Cotton Robe(+7): the client formula asks INT 74, the 1453 server INT 62 / CHA 63.
        let mut mage = c.clone();
        mage.race = 1;
        mage.class = 109;
        mage.stats = [0, 0, 0, 70, 213];
        assert!(
            catalog.eligible(261001007, &mage, 80).is_err(),
            "without the rule the client formula applies"
        );
        db.execute_batch(
            "INSERT INTO world_reference_rules VALUES ('ITEM_REQUIREMENT',261001007,'{\"int\":62}');",
        )
        .unwrap();
        catalog.load_level_bounds(&db).unwrap();
        assert!(catalog.eligible(261001007, &mage, 80).is_ok());
        mage.stats[3] = 61;
        assert!(catalog.eligible(261001007, &mage, 80).is_err());
        mage.stats = [0, 0, 0, 70, 62];
        assert!(
            catalog.eligible(261001007, &mage, 80).is_err(),
            "charisma still gates"
        );
        assert!(
            catalog.eligible(206002001, &c, 80).is_err(),
            "warrior pads cannot equip on rogue"
        );
        // Set armour (race 111 is a SET_ITEM key, not a race) follows the class rule.
        c.race = 1;
        c.class = 106;
        c.stats = [255; 5];
        assert!(
            catalog.eligible(507004008, &c, 80).is_ok(),
            "Dragon Flight on a warrior"
        );
        // The King's Sceptor needs rank 1, which only the king has.
        assert!(catalog.eligible(910074311, &c, 80).is_err());
        assert!(catalog.eligible_ranked(910074311, &c, 80, 1).is_ok());
        c.class = 108;
        c.race = 2;
        c.stats = [60, 150, 255, 50, 50];
        assert!(
            catalog.eligible(507004008, &c, 80).is_err(),
            "Dragon Flight is warrior-only"
        );
        c.class = 208;
        c.race = 12;
        assert!(
            catalog.eligible(246002001, &c, 80).is_ok(),
            "other nation uses same class family"
        );
        c.class = 107;
        assert!(
            catalog.eligible(246002001, &c, 80).is_err(),
            "unmastered rogue cannot wear master armor"
        );
        c.class = 108;
        c.stats[2] = 65;
        assert!(
            catalog.eligible(110110001, &c, 80).is_err(),
            "base stats alone must meet requirements"
        );
        c.stats[2] = 66;
        assert!(catalog.eligible(110110001, &c, 80).is_ok());
        assert!(catalog.eligible(110110001, &c, 81).is_err());
        catalog.items.get_mut(&110110000).unwrap()[13] = CellValue::U8(2);
        c.race = 12;
        assert!(catalog.eligible(110110001, &c, 80).is_err());
        c.race = 2;
        assert!(catalog.eligible(110110001, &c, 80).is_ok());
    }

    #[test]
    fn equipment_attributes_feed_formulas_and_stack_with_timed_bonuses() {
        let mut base = vec![CellValue::I32(0); 37];
        base[1] = CellValue::I32(23);
        let mut ext = vec![CellValue::I32(0); 53];
        for (col, value) in [
            (30, 10),
            (31, 20),
            (32, 30),
            (33, 40),
            (34, 50),
            (35, 150),
            (36, 200),
            (10, 25),
            (11, 50),
            (37, 11),
            (38, 12),
            (39, 13),
            (40, 14),
            (41, 15),
            (42, 16),
        ] {
            ext[col] = CellValue::I32(value);
        }
        let catalog = Catalog {
            level_bounds: HashMap::new(),
            stat_requirements: HashMap::new(),
            coefficients: HashMap::from([(103, [0.001; 14])]),
            items: HashMap::from([(330310000, base)]),
            extensions: HashMap::from([(23, HashMap::from([(1, ext)]))]),
            sets: HashMap::new(),
        };
        let mut character = Character {
            slot: 0,
            name: "Bonuses".into(),
            race: 3,
            class: 103,
            face: 0,
            hair: 0,
            stats: [60; 5],
        };
        let progress = Progress {
            level: 80,
            points: [0; 9],
        };
        let empty = [Item::default(); 14];
        let mut gear = empty;
        gear[9] = Item {
            flag: 0,
            id: 330310001,
            durability: 0,
            count: 1,
        };
        let actual = catalog
            .calculate_bonuses(
                &character,
                &progress,
                &gear,
                [1, 2, 3, 4, 5],
                Enchantments::default(),
            )
            .unwrap();
        assert_eq!(actual.bonus_stats, [11, 22, 33, 44, 55]);
        character.stats = [71, 82, 93, 104, 115];
        let reference = catalog.calculate(&character, &progress, &empty).unwrap();
        assert_eq!(actual.hp, reference.hp + 150);
        assert_eq!(actual.mp, reference.mp + 200);
        assert_eq!(actual.max_weight, reference.max_weight);
        assert_eq!(actual.attack, reference.attack);
        assert!((actual.hit_rate - reference.hit_rate * 1.25).abs() < 0.0001);
        assert!((actual.evasion - reference.evasion * 1.5).abs() < 0.0001);
        assert_eq!(actual.resistance, [11, 12, 13, 14, 16, 15]);
    }

    #[test]
    fn equipped_elemental_and_mirror_columns_match_the_item_table() {
        let game = reko_common::game_dir();
        let rules = Path::new("../../logs/reference-coefficients.csv");
        let alternative = Path::new("logs/reference-coefficients.csv");
        let rules = if rules.exists() { rules } else { alternative };
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let catalog = Catalog::load(&game, rules).unwrap();
        let character = Character {
            slot: 1,
            name: "Elemental".into(),
            race: 2,
            class: 108,
            face: 0,
            hair: 0,
            stats: [60, 150, 255, 50, 50],
        };
        let progress = Progress {
            level: 80,
            points: [0; 9],
        };
        // Dagger(+1) fire 8 / ice 8 / lightning 8 / poison 10; shield mirror 10.
        for (id, expected, mirror) in [
            (110110161, [8, 0, 0, 0], 0),
            (110110171, [0, 8, 0, 0], 0),
            (110110181, [0, 0, 8, 0], 0),
            (110110041, [0, 0, 0, 10], 0),
            (170110041, [0, 0, 0, 0], 10),
        ] {
            let mut gear = [Item::default(); 14];
            gear[if id / 1000000 == 170 { 8 } else { 6 }] = Item {
                flag: 0,
                id,
                durability: 100,
                count: 1,
            };
            let stats = catalog.calculate(&character, &progress, &gear).unwrap();
            assert_eq!((stats.elemental, stats.mirror), (expected, mirror), "{id}");
        }
    }

    #[test]
    fn armour_set_bonuses_follow_the_worn_piece_combination() {
        let game = reko_common::game_dir();
        let rules = Path::new("../../logs/reference-coefficients.csv");
        let alternative = Path::new("logs/reference-coefficients.csv");
        let rules = if rules.exists() { rules } else { alternative };
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let mut catalog = Catalog::load(&game, rules).unwrap();
        let character = Character {
            slot: 1,
            name: "Sets".into(),
            race: 2,
            class: 101,
            face: 0,
            hair: 0,
            stats: [60, 60, 60, 60, 60],
        };
        let progress = Progress {
            level: 80,
            points: [0; 9],
        };
        let piece = |id| Item {
            flag: 0,
            id,
            durability: 100,
            count: 1,
        };
        let mut pair = [Item::default(); 14];
        pair[1] = piece(507003000); // race 111 helmet
        pair[5] = piece(507001000); // race 111 pauldron
        let mut single = [Item::default(); 14];
        single[1] = piece(507003000);
        let before = catalog.calculate(&character, &progress, &pair).unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT);
             INSERT INTO world_reference_rules VALUES('SET_ITEM',1110018,
             '{\"ac\":3,\"hp\":125,\"mp\":75,\"str\":2,\"sta\":1,\"fire\":10,\"curse\":4,\"poison\":6}');",
        )
        .unwrap();
        catalog.load_set_items(&db).unwrap();
        let after = catalog.calculate(&character, &progress, &pair).unwrap();
        // The +1 stamina also raises base HP, so the gain is at least the set HP.
        assert!(after.hp - before.hp >= 125);
        assert!(after.mp - before.mp >= 75);
        assert_eq!(after.bonus_stats[0] - before.bonus_stats[0], 2);
        assert_eq!(after.bonus_stats[1] - before.bonus_stats[1], 1);
        assert_eq!(after.resistance[0] - before.resistance[0], 10);
        assert_eq!(after.resistance[4] - before.resistance[4], 4);
        assert_eq!(after.resistance[5] - before.resistance[5], 6);
        assert!(after.defence > before.defence);
        // One piece, or no pieces, grants no set bonus.
        assert_eq!(catalog.set_bonus(&single).hp, 0);
        assert_eq!(catalog.set_bonus(&[Item::default(); 14]).hp, 0);
        assert_eq!(catalog.set_bonus(&pair).hp, 125);
    }

    #[test]
    fn elemental_bonus_is_reduced_by_matching_resistance() {
        assert_eq!(elemental_bonus([8, 0, 0, 10], [0; 4]), 18);
        assert_eq!(elemental_bonus([100, 0, 0, 0], [50, 0, 0, 0]), 75);
        assert_eq!(elemental_bonus([100, 0, 0, 0], [400, 0, 0, 0]), 0);
        assert_eq!(elemental_bonus([0, 100, 0, 0], [200, 0, 0, 0]), 100);
        assert_eq!(mirror_share(1000, 10), 100);
        assert_eq!(mirror_share(1000, 300), 1000);
    }

    #[test]
    fn master_rogue_attributes_use_original_daggers_and_reference_coefficients() {
        let game = reko_common::game_dir();
        let rules = Path::new("../../logs/reference-coefficients.csv");
        let alternative = Path::new("logs/reference-coefficients.csv");
        let rules = if rules.exists() { rules } else { alternative };
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let catalog = Catalog::load(&game, rules).unwrap();
        assert!(catalog.equip_slot(160100001, 8));
        assert!(!catalog.equip_slot(160100001, 6));
        assert!(catalog.two_handed(160100001));
        for id in [391010000, 370004000, 379064000, 379060000] {
            assert!(catalog.item(id).is_some(), "missing test item {id}");
        }
        let character = Character {
            slot: 1,
            name: "Rogue80".into(),
            race: 2,
            class: 108,
            face: 0,
            hair: 0,
            stats: [60, 150, 255, 50, 50],
        };
        let mut gear = [Item::default(); 14];
        gear[6] = Item {
            flag: 0,
            id: 110110001,
            durability: 4000,
            count: 1,
        };
        gear[8] = gear[6];
        let stats = catalog
            .calculate(
                &character,
                &Progress {
                    level: 80,
                    points: [0; 9],
                },
                &gear,
            )
            .unwrap();
        assert_eq!(
            (stats.hp, stats.mp, stats.attack, stats.defence),
            (2690, 4110, 75, 80)
        );
        assert_eq!((stats.weight, stats.max_weight), (40, 7000));
        let progress = Progress {
            level: 80,
            points: [0; 9],
        };
        gear[9] = Item {
            flag: 0,
            id: 330310014,
            durability: 1,
            count: 1,
        };
        let one_ring = catalog.calculate(&character, &progress, &gear).unwrap();
        assert_eq!(one_ring.bonus_stats, [0, 0, 8, 0, 0]);
        gear[11] = gear[9];
        let two_rings = catalog.calculate(&character, &progress, &gear).unwrap();
        assert_eq!(two_rings.bonus_stats, [0, 0, 16, 0, 0]);
        assert_eq!(two_rings.resistance, [30, 30, 30, 0, 0, 0]);
        assert!(two_rings.attack > one_ring.attack && one_ring.attack > stats.attack);
        assert!(two_rings.hit_rate > one_ring.hit_rate);
        let buffed = catalog
            .calculate_bonuses(
                &character,
                &progress,
                &gear,
                [0, 0, 15, 0, 0],
                Enchantments::default(),
            )
            .unwrap();
        assert_eq!(buffed.bonus_stats[2], 31);
        assert!(buffed.attack > two_rings.attack);
        gear[9] = Item::default();
        gear[11] = Item::default();
        gear[6].durability = 0;
        gear[8].durability = 0;
        let broken = catalog
            .calculate(
                &character,
                &Progress {
                    level: 80,
                    points: [0; 9],
                },
                &gear,
            )
            .unwrap();
        assert!(broken.attack < stats.attack);
        gear[6].durability = 4000;
        gear[8].durability = 4000;
        assert_eq!(
            catalog
                .calculate(
                    &character,
                    &Progress {
                        level: 80,
                        points: [0; 9]
                    },
                    &gear
                )
                .unwrap()
                .attack,
            stats.attack
        );
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Stats {
    pub hp: u16,
    pub mp: u16,
    pub attack: u16,
    pub defence: u16,
    pub max_weight: u16,
    pub weight: u16,
    pub delay_ms: u64,
    /// Unbuffed right-hand weapon table delay (0 when empty-handed), for the
    /// 1453 reported-interval check.
    pub right_delay: u16,
    pub range: f32,
    pub hit_rate: f32,
    pub evasion: f32,
    pub weapon_kind: u8,
    pub resistance: [u16; 6],
    pub bonus_stats: [u16; 5],
    /// Equipped fire, ice, lightning and poison bonus damage per hit.
    pub elemental: [u16; 4],
    /// Equipped mirror (reflect) percent of damage taken.
    pub mirror: u16,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            hp: 100,
            mp: 100,
            attack: 1,
            defence: 0,
            max_weight: 1500,
            weight: 0,
            delay_ms: 1100,
            right_delay: 0,
            range: 2.0,
            hit_rate: 1.0,
            evasion: 1.0,
            weapon_kind: 0,
            resistance: [0; 6],
            bonus_stats: [0; 5],
            elemental: [0; 4],
            mirror: 0,
        }
    }
}

/// Known 1453 `GetMagicDamage` item bonus: each equipped elemental amount
/// is reduced by the target's matching resistance (capped at 200, halved).
/// `resistance` is ordered fire, ice, lightning, poison.
pub(crate) fn elemental_bonus(elemental: [u16; 4], resistance: [u16; 4]) -> u32 {
    elemental
        .iter()
        .zip(resistance)
        .map(|(&amount, resist)| {
            let amount = u32::from(amount);
            amount - amount * u32::from(resist).min(200) / 200
        })
        .sum()
}

/// Mirror share of `damage` returned to the attacker (known 1453: percent of
/// the calculated damage).
pub(crate) fn mirror_share(damage: u32, percent: u16) -> u16 {
    (u64::from(damage) * u64::from(percent.min(100)) / 100).min(u64::from(u16::MAX)) as u16
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Enchantments {
    pub weapon_damage: i32,
    pub armor: i32,
}

pub(crate) struct Catalog {
    level_bounds: HashMap<u32, (u8, u8)>,
    /// Per item, the stat needs (str, sta, dex, int, cha) of the known 1453 server where
    /// they are lower than the client formula (`ITEM_REQUIREMENT` rules).
    stat_requirements: HashMap<u32, [Option<i32>; 5]>,
    coefficients: HashMap<u16, [f64; 14]>,
    items: HashMap<u32, Vec<CellValue>>,
    extensions: HashMap<u8, HashMap<u32, Vec<CellValue>>>,
    sets: HashMap<u32, SetBonus>,
}

/// Known 1453 armour set bonus (`SET_ITEM`), added once while the matching
/// pieces are worn.
#[derive(Debug, Default, Clone, Copy, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SetBonus {
    pub ac: u16,
    pub hp: u16,
    pub mp: u16,
    pub str: u16,
    pub sta: u16,
    pub dex: u16,
    pub int: u16,
    pub cha: u16,
    pub fire: u16,
    pub ice: u16,
    pub lightning: u16,
    pub poison: u16,
    pub magic: u16,
    pub curse: u16,
}

/// Set id contribution of an armour piece by item-table slot (known 1453
/// `ApplySetItemBonuses` keys): helmet, pauldron, pads, gloves, boots.
fn set_slot_value(slot: i32) -> u32 {
    match slot {
        7 => 2,
        5 => 16,
        6 => 512,
        8 => 2048,
        9 => 4096,
        _ => 0,
    }
}

impl Catalog {
    /// Loads the `SET_ITEM` reference rules (migration 022).
    pub fn load_set_items(&mut self, db: &rusqlite::Connection) -> anyhow::Result<()> {
        let mut query = db.prepare(
            "SELECT rule_id,data FROM world_reference_rules WHERE table_name='SET_ITEM'",
        )?;
        let rows = query.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?;
        self.sets.clear();
        for row in rows {
            let (id, text) = row?;
            self.sets.insert(id, serde_json::from_str(&text)?);
        }
        Ok(())
    }

    /// Sums the set bonuses of the worn armour. Pieces whose race is 100 or
    /// more form a set per race; the set exists in the table only for the
    /// piece combinations the original data defines (two or more pieces).
    pub(crate) fn set_bonus(&self, gear: &[Item; 14]) -> SetBonus {
        let mut keys: Vec<(i32, u32)> = Vec::new();
        for item in gear.iter().filter(|item| item.id != 0) {
            let Some((base, _)) = self.item(item.id) else {
                continue;
            };
            let race = integer(base, 13);
            if race < 100 {
                continue;
            }
            let value = set_slot_value(integer(base, 12));
            match keys.iter_mut().find(|(r, _)| *r == race) {
                Some((_, key)) => *key += value,
                None => keys.push((race, race as u32 * 10000 + value)),
            }
        }
        let mut total = SetBonus::default();
        for (_, key) in keys {
            if let Some(set) = self.sets.get(&key) {
                total.ac = total.ac.saturating_add(set.ac);
                total.hp = total.hp.saturating_add(set.hp);
                total.mp = total.mp.saturating_add(set.mp);
                total.str = total.str.saturating_add(set.str);
                total.sta = total.sta.saturating_add(set.sta);
                total.dex = total.dex.saturating_add(set.dex);
                total.int = total.int.saturating_add(set.int);
                total.cha = total.cha.saturating_add(set.cha);
                total.fire = total.fire.saturating_add(set.fire);
                total.ice = total.ice.saturating_add(set.ice);
                total.lightning = total.lightning.saturating_add(set.lightning);
                total.poison = total.poison.saturating_add(set.poison);
                total.magic = total.magic.saturating_add(set.magic);
                total.curse = total.curse.saturating_add(set.curse);
            }
        }
        total
    }

    /// Test hook: overwrite one column of every item row.
    #[cfg(test)]
    pub(crate) fn set_item_column(&mut self, column: usize, value: i32) {
        for row in self.items.values_mut() {
            if let Some(cell) = row.get_mut(column) {
                *cell = CellValue::I32(value);
            }
        }
    }

    pub fn load_item_economy(&mut self, db: &rusqlite::Connection) -> anyhow::Result<()> {
        #[derive(serde::Deserialize)]
        struct Economy {
            price: i32,
            weight: i16,
        }
        let mut query = db.prepare(
            "SELECT rule_id,data FROM world_reference_rules WHERE table_name='ITEM_ECONOMY'",
        )?;
        let mut changes = Vec::new();
        for row in query.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))? {
            let (id, text) = row?;
            let values: Economy = serde_json::from_str(&text)?;
            anyhow::ensure!(
                id % 1000 == 0 && values.price >= 0 && values.weight >= 0,
                "Invalid item economy rule for {id}"
            );
            anyhow::ensure!(
                self.items.get(&id).is_some_and(|row| row.len() > 20),
                "Unknown item economy ID {id}"
            );
            changes.push((id, values));
        }
        for (id, values) in changes {
            let row = self.items.get_mut(&id).unwrap();
            row[20] = CellValue::I32(values.price);
            row[18] = CellValue::I16(values.weight);
        }
        Ok(())
    }

    pub fn usable_item_skill(&self, spell: &crate::skills::Spell, level: u8) -> bool {
        self.item(spell.use_item).is_some_and(|(base, ext)| {
            let kind = integer(base, 10);
            ext.is_some()
                && matches!(kind, 95 | 97 | 255)
                && integer(base, 24) as u32 == spell.id
                && (kind != 255 || {
                    let (minimum, maximum) =
                        self.level_bounds.get(&spell.use_item).copied().unwrap_or((
                            integer(base, 26).max(0) as u8,
                            integer(base, 27).max(0) as u8,
                        ));
                    (minimum..=maximum).contains(&level)
                })
        })
    }

    /// Loads the known 1453 server requirement rows from the tracked rule
    /// file (the same rows the save's `ITEM_REQUIREMENT` rules hold).
    #[cfg(test)]
    pub fn load_requirement_file(&mut self, json: &str) -> anyhow::Result<()> {
        #[derive(serde::Deserialize)]
        struct File {
            rules: HashMap<String, HashMap<String, i32>>,
        }
        let file: File = serde_json::from_str(json)?;
        for (id, rule) in file.rules {
            let stat = |name: &str| rule.get(name).copied();
            self.stat_requirements.insert(
                id.parse()?,
                [
                    stat("str"),
                    stat("sta"),
                    stat("dex"),
                    stat("int"),
                    stat("cha"),
                ],
            );
        }
        Ok(())
    }

    pub fn load_level_bounds(&mut self, db: &rusqlite::Connection) -> anyhow::Result<()> {
        let mut q = db.prepare(
            "SELECT rule_id,data FROM world_reference_rules WHERE table_name='ITEM_LEVEL'",
        )?;
        for row in q.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))? {
            let (id, data) = row?;
            self.level_bounds.insert(id, serde_json::from_str(&data)?);
        }
        let mut q = db.prepare(
            "SELECT rule_id,data FROM world_reference_rules WHERE table_name='ITEM_REQUIREMENT'",
        )?;
        for row in q.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))? {
            let (id, data) = row?;
            let rule: HashMap<String, i32> = serde_json::from_str(&data)?;
            let stat = |name: &str| rule.get(name).copied();
            self.stat_requirements.insert(
                id,
                [
                    stat("str"),
                    stat("sta"),
                    stat("dex"),
                    stat("int"),
                    stat("cha"),
                ],
            );
        }
        Ok(())
    }
    /// The stats (STR, HP, DEX, INT, MP) an item needs: the table row plus
    /// its upgrade extension, never above the known server row.
    pub fn stat_needs(&self, id: u32) -> Option<[i32; 5]> {
        let (base, Some(ext)) = self.item(id)? else {
            return None;
        };
        let lower = self.stat_requirements.get(&id);
        let mut needs = [0; 5];
        for (index, need) in needs.iter_mut().enumerate() {
            let base_need = integer(base, 30 + index);
            *need = if base_need == 0 {
                0
            } else {
                base_need + integer(ext, 48 + index)
            };
            if let Some(known) = lower.and_then(|rule| rule[index]) {
                *need = (*need).min(known);
            }
        }
        Some(needs)
    }
    pub fn eligible(&self, id: u32, character: &Character, level: u8) -> anyhow::Result<()> {
        self.eligible_ranked(id, character, level, 0)
    }

    /// [`Self::eligible`] for a character of `rank` (1 for the king, else 0).
    pub fn eligible_ranked(
        &self,
        id: u32,
        character: &Character,
        level: u8,
        rank: u8,
    ) -> anyhow::Result<()> {
        let (base, Some(ext)) = self
            .item(id)
            .ok_or_else(|| anyhow::anyhow!("unknown equipment"))?
        else {
            anyhow::bail!("unknown equipment extension");
        };
        let race = integer(base, 13);
        anyhow::ensure!(
            race == 0
                // Races of 100 or more only key armour sets (SET_ITEM); known
                // 1453 server equip checks never test race, the class rule applies.
                || race >= 100
                || race == i32::from(character.race)
                || (matches!(integer(base, 12), 105 | 107) && matches!(race, 20 | 30)),
            "equipment race requirement"
        );
        let required = integer(base, 14);
        let class = i32::from(character.class % 100);
        let class_ok = match required {
            0 => true,
            1 => matches!(class, 1 | 5 | 6),
            2 => matches!(class, 2 | 7 | 8),
            3 => matches!(class, 3 | 9 | 10),
            4 => matches!(class, 4 | 11 | 12),
            5..=12 => class == required,
            _ => i32::from(character.class) == required,
        };
        anyhow::ensure!(class_ok, "equipment class requirement");
        // Gear level bounds are server ITEM rules; native UI does not enforce
        // its different ItemOrg level value on ordinary equipment.
        if let Some(&(minimum, maximum)) = self.level_bounds.get(&id) {
            anyhow::ensure!(
                (minimum..=maximum).contains(&level),
                "equipment level requirement"
            );
        }
        // Owner rule: never stricter than the known 1453 server's own ITEM row.
        // `ITEM_REQUIREMENT` holds that row where it is below the formula (INT only).
        let needs = self.stat_needs(id).unwrap_or_default();
        for (&stat, need) in character.stats.iter().zip(needs) {
            anyhow::ensure!(i32::from(stat) >= need, "equipment stat requirement");
        }
        // Known 1453 server: rank >= required rank (the king has rank 1, e.g. for the
        // King's Sceptor); titles are unused and always zero.
        anyhow::ensure!(
            integer(base, 28) + integer(ext, 46) <= i32::from(rank)
                && integer(base, 29) + integer(ext, 47) <= 0,
            "equipment rank/title requirement"
        );
        Ok(())
    }
    pub fn equip_slot(&self, id: u32, slot: usize) -> bool {
        let Some((row, Some(_))) = self.item(id) else {
            return false;
        };
        match integer(row, 12) {
            0 => matches!(slot, 6 | 8),
            1 | 3 => slot == 6,
            2 | 4 => slot == 8,
            5 => slot == 4,
            6 => slot == 10,
            7 => slot == 1,
            8 => slot == 12,
            9 => slot == 13,
            10 => matches!(slot, 0 | 2),
            11 => slot == 3,
            12 => matches!(slot, 9 | 11),
            13 => slot == 5,
            14 => slot == 7,
            _ => false,
        }
    }

    pub fn two_handed(&self, id: u32) -> bool {
        self.item(id)
            .is_some_and(|(row, _)| matches!(integer(row, 12), 3 | 4))
    }

    pub fn equipment_mask(&self, id: u32, slot: usize) -> Option<u16> {
        if !self.equip_slot(id, slot) {
            return None;
        }
        Some(if self.two_handed(id) {
            (1 << 6) | (1 << 8)
        } else {
            1 << slot
        })
    }

    pub fn bag_weight(&self, bag: &[Item]) -> u16 {
        bag.iter()
            .filter_map(|item| {
                self.item(item.id)
                    .map(|(row, _)| integer(row, 18).max(0) as u32 * u32::from(item.count))
            })
            .sum::<u32>()
            .min(32767) as u16
    }

    pub fn load(game: &Path, rules: &Path) -> anyhow::Result<Self> {
        let mut catalog = Self::load_items(game)?;
        catalog.coefficients = Self::read_coefficients(rules)?;
        Ok(catalog)
    }

    fn read_coefficients(rules: &Path) -> anyhow::Result<HashMap<u16, [f64; 14]>> {
        let mut coefficients = HashMap::new();
        for line in std::fs::read_to_string(rules)?
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            let cells: Vec<_> = line
                .trim()
                .trim_start_matches('\u{feff}')
                .split(',')
                .collect();
            anyhow::ensure!(cells.len() == 15, "invalid coefficient record");
            let class = cells[0].parse()?;
            let mut values = [0.0; 14];
            for (out, input) in values.iter_mut().zip(&cells[1..]) {
                *out = input.parse()?;
            }
            coefficients.insert(class, values);
        }
        Ok(coefficients)
    }

    /// Item and extension tables only (no combat coefficients), for tools
    /// that need names, requirements and limits.
    pub fn load_items(game: &Path) -> anyhow::Result<Self> {
        let table =
            Table::from_encrypted_bytes(&std::fs::read(game.join("Data/item_org_us.tbl"))?)?;
        let items = table
            .rows
            .into_iter()
            .map(|row| (integer(&row, 0) as u32, row))
            .collect::<HashMap<_, _>>();
        let mut extensions = HashMap::new();
        for row in items.values() {
            let group = integer(row, 1) as u8;
            if extensions.contains_key(&group) {
                continue;
            }
            let file = game.join(format!("Data/Item_Ext_{group}_us.tbl"));
            if file.exists() {
                let table = Table::from_encrypted_bytes(&std::fs::read(file)?)?;
                extensions.insert(
                    group,
                    table
                        .rows
                        .into_iter()
                        .map(|row| (integer(&row, 0) as u32, row))
                        .collect(),
                );
            }
        }
        Ok(Self {
            level_bounds: HashMap::new(),
            stat_requirements: HashMap::new(),
            coefficients: HashMap::new(),
            items,
            extensions,
            sets: HashMap::new(),
        })
    }

    pub(crate) fn item(&self, id: u32) -> Option<(&[CellValue], Option<&[CellValue]>)> {
        let base = self.items.get(&(id / 1000 * 1000))?;
        let extension = self
            .extensions
            .get(&(integer(base, 1) as u8))
            .and_then(|table| table.get(&(id % 1000)));
        Some((base, extension.map(Vec::as_slice)))
    }

    /// Base item ids (rows of the item table).
    pub(crate) fn base_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.items.keys().copied()
    }

    /// Rows of one extension table (empty when the group has none).
    pub(crate) fn extension_rows(&self, group: u8) -> impl Iterator<Item = &[CellValue]> + '_ {
        self.extensions
            .get(&group)
            .into_iter()
            .flat_map(|table| table.values().map(Vec::as_slice))
    }

    /// Server-side level bounds of an item id, when the save defines them.
    pub(crate) fn level_bound(&self, id: u32) -> Option<(u8, u8)> {
        self.level_bounds.get(&id).copied()
    }

    pub(crate) fn item_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.items.iter().flat_map(|(id, base)| {
            self.extensions
                .get(&(integer(base, 1) as u8))
                .into_iter()
                .flat_map(move |table| {
                    table
                        .keys()
                        .filter(|ext| **ext < 1000)
                        .map(move |ext| id + ext)
                })
        })
    }

    pub fn calculate(
        &self,
        character: &Character,
        progress: &Progress,
        gear: &[Item; 14],
    ) -> anyhow::Result<Stats> {
        self.calculate_bonuses(character, progress, gear, [0; 5], Enchantments::default())
    }

    pub fn calculate_bonuses(
        &self,
        character: &Character,
        progress: &Progress,
        gear: &[Item; 14],
        bonuses: [i16; 5],
        enchantments: Enchantments,
    ) -> anyhow::Result<Stats> {
        let c = self
            .coefficients
            .get(&character.class)
            .ok_or_else(|| anyhow::anyhow!("missing coefficient class {}", character.class))?;
        let mut signed_bonuses: [i32; 5] = std::array::from_fn(|i| i32::from(bonuses[i]));
        let mut item_hp = 0u32;
        let mut item_mp = 0u32;
        let mut resistance = [0u16; 6];
        let mut elemental = [0u16; 4];
        let mut mirror = 0u16;
        let mut accuracy = 100u32;
        let mut evasion = 100u32;
        let set = self.set_bonus(gear);
        for (bonus, value) in signed_bonuses
            .iter_mut()
            .zip([set.str, set.sta, set.dex, set.int, set.cha])
        {
            *bonus += i32::from(value);
        }
        item_hp += u32::from(set.hp);
        item_mp += u32::from(set.mp);
        for (value, extra) in resistance.iter_mut().zip([
            set.fire,
            set.ice,
            set.lightning,
            set.magic,
            set.curse,
            set.poison,
        ]) {
            *value = value.saturating_add(extra);
        }
        for item in gear.iter().filter(|item| item.id != 0) {
            let (_, extension) = self
                .item(item.id)
                .ok_or_else(|| anyhow::anyhow!("unresolved equipped item {}", item.id))?;
            if let Some(extension) = extension {
                for (bonus, column) in signed_bonuses.iter_mut().zip(30..35) {
                    *bonus += integer(extension, column).max(0);
                }
                item_hp += integer(extension, 35).max(0) as u32;
                item_mp += integer(extension, 36).max(0) as u32;
                accuracy += integer(extension, 10).max(0) as u32;
                evasion += integer(extension, 11).max(0) as u32;
                // Item_Ext columns 21..24 are fire/ice/lightning/poison damage
                // and 28 is mirror damage (known 1453 item-table order).
                for (value, column) in elemental.iter_mut().zip(21..25) {
                    *value = value.saturating_add(integer(extension, column).max(0) as u16);
                }
                mirror = mirror.saturating_add(integer(extension, 28).max(0) as u16);
                // Wire order ends in curse/poison; Item_Ext ends in poison/curse.
                for (value, column) in resistance.iter_mut().zip([37, 38, 39, 40, 42, 41]) {
                    *value = value.saturating_add(integer(extension, column).max(0) as u16);
                }
            }
        }
        let level = f64::from(progress.level);
        let [strength, stamina, dexterity, intelligence, _] = std::array::from_fn(|i| {
            (i32::from(character.stats[i]) + signed_bonuses[i]).max(0) as f64
        });
        let bonuses: [u16; 5] =
            std::array::from_fn(|i| signed_bonuses[i].clamp(0, i32::from(u16::MAX)) as u16);
        let rogue = matches!(character.class % 100, 2 | 7 | 8);
        let mut damage = 0;
        let mut kind = 0;
        let mut armor = enchantments.armor + i32::from(set.ac);
        let mut weight = 0;
        let mut delay_ms = 1100;
        let mut right_delay = 0u16;
        let mut range = 2.0;
        for (slot, item) in gear.iter().enumerate().filter(|(_, item)| item.id != 0) {
            let Some((base, extension)) = self.item(item.id) else {
                anyhow::bail!("unresolved equipped item {}", item.id);
            };
            let extra = |column| extension.map_or(0, |row| integer(row, column));
            weight += integer(base, 18).max(0);
            let condition = if item.durability == 0 { 2 } else { 1 };
            armor += (integer(base, 22).max(0) + extra(14).max(0)) / condition;
            if matches!(slot, 6 | 8) {
                let attack =
                    (integer(base, 15).max(0) + extra(8).max(0) + enchantments.weapon_damage)
                        / condition;
                let weapon_kind = integer(base, 10) as u8;
                let bow = matches!(weapon_kind / 10, 7 | 8 | 10);
                if slot == 6 {
                    right_delay = integer(base, 16).clamp(0, i32::from(u16::MAX)) as u16;
                }
                if slot == 6 || bow {
                    kind = weapon_kind;
                    damage = attack;
                    delay_ms = (integer(base, 16).max(1) as u64) * 10;
                    range = integer(base, 17).max(10) as f32 / 10.0;
                } else if weapon_kind / 10 != 6 {
                    damage += attack / 2;
                }
            }
        }
        damage = damage.max(3);
        let coefficient = match kind / 10 {
            1 => c[0],
            2 => c[1],
            3 => c[2],
            4 | 5 => c[3],
            6 => c[4],
            7 | 8 | 10 => c[7],
            11 => c[6],
            _ => 0.0,
        };
        let ap_stat = if rogue { dexterity } else { strength };
        let extra_ap = if rogue {
            3.0
        } else {
            3.0 + (strength - 150.0).max(0.0) - if strength == 160.0 { 1.0 } else { 0.0 }
        };
        let base_factor = if matches!(character.class % 100, 4 | 11 | 12) {
            0.010
        } else {
            0.005
        };
        let ap = (base_factor * f64::from(damage) * (ap_stat + 40.0)
            + coefficient * f64::from(damage) * level * ap_stat)
            .trunc()
            + extra_ap;
        let hp = (c[8] * level * level * stamina
            + 0.1 * level * stamina
            + (stamina / 5.0).trunc()
            + 20.0
            + f64::from(item_hp))
        .clamp(1.0, 14000.0) as u16;
        let mp = if c[9] != 0.0 {
            let intellect = intelligence + 30.0;
            c[9] * level * level * intellect
                + 0.2 * level * intellect
                + (intellect / 5.0).trunc()
                + 20.0
        } else {
            c[10] * level * level * stamina + 0.1 * level * stamina + (stamina / 5.0).trunc()
        };
        Ok(Stats {
            hp,
            mp: (mp + f64::from(item_mp)).clamp(1.0, 32767.0) as u16,
            attack: ap.clamp(1.0, 32767.0) as u16,
            defence: (c[11] * (level + f64::from(armor))).clamp(0.0, 32767.0) as u16,
            max_weight: ((strength + level) * 50.0).min(32767.0) as u16,
            weight: weight.min(32767) as u16,
            delay_ms,
            right_delay,
            range,
            hit_rate: ((1.0 + c[12] * level * dexterity) * f64::from(accuracy) / 100.0) as f32,
            evasion: ((1.0 + c[13] * level * dexterity) * f64::from(evasion) / 100.0) as f32,
            weapon_kind: kind,
            resistance,
            bonus_stats: bonuses,
            elemental,
            mirror,
        })
    }
}
