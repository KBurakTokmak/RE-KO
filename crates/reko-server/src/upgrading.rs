//! Map anvil objects and transactional reference-table upgrades.
use crate::{combat, lobby::Lobby, movement::Position, starter, world_entry::Session};
use rusqlite::{OptionalExtension, params};
use std::{collections::HashSet, net::SocketAddr};
use tokio::net::TcpStream;

pub(crate) fn anvil_in_range(a: Position, b: Position) -> bool {
    in_range(a, b)
}
fn in_range(a: Position, b: Position) -> bool {
    a.zone == b.zone
        && u32::from(a.x.abs_diff(b.x)).pow(2) + u32::from(a.z.abs_diff(b.z)).pow(2) <= 10000
}
fn object(lobby: &Lobby, s: &Session, index: u16) -> anyhow::Result<(u8, Position)> {
    let db = lobby.db.lock().unwrap();
    Ok(db.query_row("SELECT CAST(json_extract(data,'$.Type') AS INTEGER),CAST(round(json_extract(data,'$.PosX')*10) AS INTEGER),CAST(round(json_extract(data,'$.PosZ')*10) AS INTEGER) FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id=?1",[u32::from(s.position.zone)*100000+u32::from(index)],|r|Ok((r.get(0)?,Position{zone:s.position.zone,x:r.get(1)?,z:r.get(2)?,y:0})))?)
}
#[derive(Clone)]
pub(crate) struct Recipe {
    index: u32,
    origin: u32,
    kind: i32,
    required: Vec<u32>,
    coins: u32,
    tier: u8,
    rate: u32,
    delta: i32,
    npc: u16,
}
fn recipes(db: &rusqlite::Connection) -> anyhow::Result<Vec<Recipe>> {
    let fields = [
        "nIndex",
        "nOriginItem",
        "nOriginType",
        "nReqNoah",
        "bRateType",
        "nGenRate",
        "nGiveItem",
        "nNPCNum",
        "nReqItem1",
        "nReqItem2",
        "nReqItem3",
        "nReqItem4",
        "nReqItem5",
        "nReqItem6",
        "nReqItem7",
        "nReqItem8",
    ];
    let sql = format!(
        "SELECT {} FROM world_reference_rules WHERE table_name='ITEM_UPGRADE' ORDER BY rule_id",
        fields
            .map(|f| format!("CAST(json_extract(data,'$.{f}') AS INTEGER)"))
            .join(",")
    );
    Ok(db
        .prepare(&sql)?
        .query_map([], |r| {
            Ok(Recipe {
                index: r.get(0)?,
                origin: r.get(1)?,
                kind: r.get(2)?,
                coins: r.get(3)?,
                tier: r.get(4)?,
                rate: r.get(5)?,
                delta: r.get(6)?,
                npc: r.get(7)?,
                required: (8..16).map(|i| r.get(i)).collect::<rusqlite::Result<_>>()?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
/// Recipes of the upgrade table, plus the owner's light variants of the
/// reverse poison conversions (read by the anvil and by natural bots alike).
fn all_recipes(db: &rusqlite::Connection) -> anyhow::Result<Vec<Recipe>> {
    let mut candidates = recipes(db)?;
    // The owner also permits unenchanted weapons to convert. Derive the matching
    // light reverse variant from the source poison conversion, retaining its cost.
    let light: Vec<_> = candidates
        .iter()
        .filter(|r| {
            (100000..200000).contains(&r.index)
                && (47..=50).contains(&(r.origin % 1000))
                && r.required
                    .iter()
                    .filter(|&&id| id != 0)
                    .copied()
                    .collect::<Vec<_>>()
                    == [379256000]
        })
        .map(|r| {
            let mut r = r.clone();
            r.origin -= 40;
            r.delta += 10;
            r
        })
        .collect();
    candidates.extend(light);
    Ok(candidates)
}

/// Accessories upgrade only with one Accessory Enchant Scroll (known 1453
/// server behavior: class 0 rows in the normal upgrade table).
fn is_accessory(origin: u32, weapon_kind: i32) -> bool {
    origin / 100_000_000 == 3 || matches!(weapon_kind, 91..=94)
}

/// Whether the item's class admits this upgrade at all, for the anvil of
/// players and bots: class 0 items stay excluded except accessories with an
/// enchant scroll, rebirth items (ext 11|12) and the +10 unique conversions.
fn class_allows(
    class: u8,
    ext_kind: i32,
    accessory: bool,
    enchant: bool,
    has_bonus: bool,
    reverse_window: bool,
    ingredients: &[u32],
) -> bool {
    if accessory {
        enchant && !has_bonus && !reverse_window && class == 0
    } else {
        class != 8
            && (matches!(class, 1..=4)
                || (class == 0
                    && (matches!(ext_kind, 11 | 12)
                        || (ingredients == [379256000] && ext_kind == 4))))
    }
}

/// The reverse conversion (poison scroll) must end on a rebirth variant.
fn reverse_result_allows(
    ingredients: &[u32],
    has_bonus: bool,
    result_class: Option<u8>,
    result_ext: &[reko_assets::CellValue],
) -> bool {
    ingredients != [379256000]
        || (!has_bonus
            && matches!(result_class, Some(4) | Some(0))
            && matches!(combat::integer(result_ext, 7), 11 | 12))
}

/// Durability of a freshly upgraded item.
pub(crate) fn upgraded_durability(
    base: &[reko_assets::CellValue],
    ext: &[reko_assets::CellValue],
) -> u16 {
    (combat::integer(base, 19) + combat::integer(ext, 12)).clamp(0, 65535) as u16
}

fn kind_matches(kind: i32, weapon: i32, id: u32) -> bool {
    match kind {
        -1 => true,
        0 => weapon == 110,
        1 => weapon == 21,
        2 => weapon == 22,
        3 => weapon == 31,
        4 => weapon == 32,
        5 => weapon == 41,
        6 => weapon == 42,
        7 => weapon == 51,
        8 => weapon == 52,
        9 => matches!(weapon, 70 | 71),
        10 => weapon == 110,
        11 => id / 10000000 == 19,
        12 => weapon == 60,
        13 => matches!(weapon, 210 | 220 | 230 | 240),
        14 => weapon == 11,
        23 => true,
        _ => false,
    }
}
/// The original recipe for an origin item and exactly these (sorted)
/// ingredients; `object` is the anvil's object id (`None`: any anvil).
#[allow(clippy::too_many_arguments)]
fn select_recipe<'a>(
    candidates: &'a [Recipe],
    origin: u32,
    weapon_kind: i32,
    class: u8,
    accessory: bool,
    enchant: bool,
    ingredients: &[u32],
    bonus: Option<u32>,
    object: Option<u16>,
) -> Option<&'a Recipe> {
    candidates.iter().find(|r| {
        // The origin first: it rejects almost every row before anything is built.
        if r.origin != origin % 100000
            || !(r.index >= 300000 || r.index / 100000 == origin / 100000000)
            || !object.is_none_or(|o| r.npc == 0 || r.npc == o)
        {
            return false;
        }
        let mut required: Vec<_> = r.required.iter().copied().filter(|i| *i != 0).collect();
        required.sort_unstable();
        let class_ok = match r.tier {
            1 => class <= 1,
            2 => class <= 2,
            3 => class <= 3,
            4 => class <= 4,
            0 => accessory && enchant && class == 0,
            _ => false,
        };
        required == ingredients
            && class_ok
            && (r.index >= 200000 || kind_matches(r.kind, weapon_kind, origin))
            && bonus.is_none_or(|id| {
                if r.tier == 4 {
                    id == 379258000
                } else {
                    id == 700002000
                }
            })
    })
}

/// The upgrade table and item classes, read once for natural bots.
#[derive(Default)]
pub(crate) struct Book {
    recipes: Vec<Recipe>,
    classes: std::collections::HashMap<u32, (u8, u8)>,
}

/// What one scroll upgrade of an item costs and gives.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plan {
    pub scroll: u32,
    pub coins: u32,
    pub upgraded: u32,
    /// Chance in 10,000.
    pub rate: u32,
}

impl Book {
    pub(crate) fn load(db: &rusqlite::Connection) -> anyhow::Result<Self> {
        let mut classes = std::collections::HashMap::new();
        if let Ok(mut q) =
            db.prepare("SELECT item_id,item_class,item_ext FROM world_upgrade_item_types")
        {
            for row in q.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))? {
                let (id, kind) = row?;
                classes.insert(id, kind);
            }
        }
        Ok(Self {
            recipes: all_recipes(db)?,
            classes,
        })
    }

    /// Whether a scroll is of the item's own class (Low, Middle or High). A
    /// policy of the bots, not a rule of the anvil: uniques and scrolls without a class pass.
    pub(crate) fn own_class_scroll(&self, catalog: &combat::Catalog, id: u32, scroll: u32) -> bool {
        let scroll_class = match scroll / 1000 {
            379_221..=379_235 => 1,
            379_205..=379_220 => 2,
            379_016..=379_035 | 379_138..=379_141 => 3,
            _ => return true,
        };
        crate::unique_notice::is_unique(catalog, id)
            || self
                .class_of(id)
                .is_none_or(|(class, _)| class.min(3) == scroll_class)
    }

    fn class_of(&self, id: u32) -> Option<(u8, u8)> {
        self.classes
            .get(&id)
            .or_else(|| self.classes.get(&(id / 1000 * 1000)))
            .copied()
    }

    /// Every upgrade of an item with exactly one scroll (no bonus item) that
    /// an anvil of `anvils` (object ids) offers, whatever the scroll: the
    /// player's rules, so bots can do nothing a player could not.
    pub(crate) fn options(
        &self,
        catalog: &combat::Catalog,
        origin: u32,
        anvils: &[u16],
    ) -> Vec<Plan> {
        let mut scrolls: Vec<u32> = self
            .recipes
            .iter()
            .filter(|r| r.origin == origin % 100000)
            .filter_map(|r| {
                let mut need = r.required.iter().copied().filter(|i| *i != 0);
                let first = need.next()?;
                need.next().is_none().then_some(first)
            })
            .collect();
        scrolls.sort_unstable();
        scrolls.dedup();
        scrolls
            .into_iter()
            .filter_map(|s| self.plan(catalog, origin, s, anvils))
            .collect()
    }

    /// The sure upgrades that make a +0 unique weapon or armour +1 (an
    /// Elemental Scroll); only then the usual upgrade scrolls work on it.
    pub(crate) fn unlocks(
        &self,
        catalog: &combat::Catalog,
        origin: u32,
        anvils: &[u16],
    ) -> Vec<Plan> {
        if !plain_unique(catalog, origin) {
            return Vec::new();
        }
        let mut plans = self.options(catalog, origin, anvils);
        plans.retain(|p| is_unlock(catalog, origin, p));
        plans
    }

    /// The upgrade of an item with this one scroll, by the rules of the
    /// player's anvil request (class, recipe, reverse and rebirth checks).
    pub(crate) fn plan(
        &self,
        catalog: &combat::Catalog,
        origin: u32,
        scroll: u32,
        anvils: &[u16],
    ) -> Option<Plan> {
        let (base, ext) = catalog.item(origin)?;
        let ext = ext?;
        let (class, _) = self.class_of(origin)?;
        let weapon = combat::integer(base, 10);
        let ext_kind = combat::integer(ext, 7);
        let accessory = is_accessory(origin, weapon);
        let enchant = ENCHANT_SCROLLS.contains(&scroll);
        let ingredients = [scroll];
        if !class_allows(
            class,
            ext_kind,
            accessory,
            enchant,
            false,
            false,
            &ingredients,
        ) || (scroll == 379257000 && !matches!(ext_kind, 11 | 12))
        {
            return None;
        }
        let r = anvils.iter().find_map(|&anvil| {
            select_recipe(
                &self.recipes,
                origin,
                weapon,
                class,
                accessory,
                enchant,
                &ingredients,
                None,
                Some(anvil),
            )
        })?;
        let upgraded = origin.checked_add_signed(r.delta)?;
        let (_, new_ext) = catalog.item(upgraded)?;
        let new_ext = new_ext?;
        let result_class = self.class_of(upgraded).map(|(class, _)| class);
        reverse_result_allows(&ingredients, false, result_class, new_ext).then_some(Plan {
            scroll,
            coins: r.coins,
            upgraded,
            rate: r.rate,
        })
    }
}

/// The lowest plus level whose attempts are announced to everybody and that a
/// bot only tries with an item it can afford to lose.
pub(crate) const HIGH_PLUS: u32 = 8;

/// A +0 unique weapon or armour.
fn plain_unique(catalog: &combat::Catalog, id: u32) -> bool {
    matches!(id / 100_000_000, 1 | 2)
        && plus_level(catalog, id) == 0
        && matches!(catalog.item(id), Some((_, Some(ext))) if combat::integer(ext, 7) == 4)
}

/// Whether a plan is the step that makes a +0 unique +1 (`Book::unlocks`).
pub(crate) fn is_unlock(catalog: &combat::Catalog, origin: u32, plan: &Plan) -> bool {
    plain_unique(catalog, origin)
        && plus_level(catalog, plan.upgraded) == 1
        && success_chance(plan.rate, false) >= 1.0
}

/// The plus level of a normal (not rebirth) item, 0 when it has none.
pub(crate) fn plus_level(catalog: &combat::Catalog, id: u32) -> u32 {
    match catalog.item(id) {
        Some((base, Some(ext))) if !matches!(combat::integer(ext, 7), 11 | 12) => {
            combat::extension_level(combat::integer(base, 1), ext).unwrap_or(0)
        }
        _ => 0,
    }
}

/// Global upgrade notices use the target item and grade even when it
/// burns. Only normal upgrades to +8, +9 and +10 (owner rule) and existing
/// rebirth level upgrades are publicly announced.
pub(crate) fn upgrade_notice(
    catalog: &combat::Catalog,
    name: &str,
    origin: u32,
    target: u32,
    succeeded: bool,
) -> Option<String> {
    let (old_base, Some(old_ext)) = catalog.item(origin)? else {
        return None;
    };
    let (base, Some(ext)) = catalog.item(target)? else {
        return None;
    };
    let old_level = combat::extension_level(combat::integer(old_base, 1), old_ext)?;
    let level = combat::extension_level(combat::integer(base, 1), ext)?;
    let old_rebirth = matches!(combat::integer(old_ext, 7), 11 | 12);
    let rebirth = matches!(combat::integer(ext, 7), 11 | 12);
    if old_rebirth != rebirth
        || level != old_level + 1
        || (!rebirth && !(HIGH_PLUS..=10).contains(&level))
    {
        return None;
    }
    let item = item_name(catalog, target, name)?;
    let result = if succeeded { "succeeded" } else { "failed" };
    let suffix = if rebirth { " (Rebirth)" } else { "" };
    Some(format!(
        "{name} has {result} to upgrade {item} (+{level}){suffix}."
    ))
}

/// The name a notice gives an item of `owner`, without its plus level.
pub(crate) fn item_name(catalog: &combat::Catalog, id: u32, owner: &str) -> Option<String> {
    let (base, Some(ext)) = catalog.item(id)? else {
        return None;
    };
    // Generic extension headers describe elemental/stat variants. Unique
    // items instead carry their complete name in the extension itself.
    let reko_assets::CellValue::String(base_name) = base.get(2)? else {
        return None;
    };
    let reko_assets::CellValue::String(header) = ext.get(1)? else {
        return None;
    };
    let item = if !header.is_empty() && (header.contains("(+") || combat::integer(ext, 2) != 0) {
        header
            .rsplit_once("(+")
            .map_or(header.as_str(), |(item, _)| item)
    } else {
        base_name
    };
    let item = item.trim().replace("<selfname>", owner);
    (!item.is_empty()).then_some(item)
}

/// Successful upgrades stay in the yellow notice channel. The native
/// 1453 shout channel renders failed upgrades in orange-red (0xFFF86605).
pub(crate) fn upgrade_notice_packet(message: &str, succeeded: bool) -> Vec<u8> {
    let channel = if succeeded { 7 } else { 5 };
    let bytes: Vec<u8> = message.chars().take(240).map(|c| c as u8).collect();
    crate::chat::packet(channel, 0, u16::MAX, "", &bytes)
}

/// The exact chance (0..=1) that `succeeds` passes: the roll's upper bound is
/// itself drawn from 9000..=10000, so a rate is worth a little more than
/// rate/10000.
pub(crate) fn success_chance(rate: u32, bonus: bool) -> f64 {
    let target = f64::from(rate.saturating_add(if bonus { 1000 } else { 0 }).min(10000)) + 1.0;
    (9000..=10000u32)
        .map(|upper| (target / f64::from(upper + 1)).min(1.0))
        .sum::<f64>()
        / 1001.0
}

/// Whether an upgrade succeeds at this rate (in 10,000), as the anvil rolls it.
pub(crate) fn succeeds(rate: u32, bonus: bool, seed: &mut u64) -> bool {
    let upper = crate::loot::roll(seed, 9000, 10000);
    crate::loot::roll(seed, 0, upper)
        <= rate.saturating_add(if bonus { 1000 } else { 0 }).min(10000)
}

fn upgrade_item_type(tx: &rusqlite::Connection, item_id: u32) -> anyhow::Result<Option<(u8, u8)>> {
    let exact = tx
        .query_row(
            "SELECT item_class,item_ext FROM world_upgrade_item_types WHERE item_id=?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if exact.is_some() {
        return Ok(exact);
    }
    Ok(tx
        .query_row(
            "SELECT item_class,item_ext FROM world_upgrade_item_types WHERE item_id=?1",
            [item_id / 1000 * 1000],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}
/// Accessory Enchant Scrolls (STR, HP, DEX, INT, MP).
const ENCHANT_SCROLLS: [u32; 5] = [
    379_160_000,
    379_161_000,
    379_162_000,
    379_163_000,
    379_164_000,
];
type Outcome = ([starter::Item; 28], u32, Vec<u8>, u8);
fn attempt(lobby: &Lobby, account: &str, s: &Session, p: &[u8]) -> anyhow::Result<Outcome> {
    attempt_seeded(lobby, account, s, p, crate::skills::now_ms())
}
/// The anvil request with the success roll's seed given (tests compare a
/// player's anvil with a bot's on the same roll).
pub(crate) fn attempt_seeded(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    p: &[u8],
    mut rng: u64,
) -> anyhow::Result<Outcome> {
    anyhow::ensure!(
        s.entered && s.skills.hp > 0 && matches!(p.get(1), Some(2 | 7)),
        "upgrade unavailable"
    );
    let &(object_id, npc, position) = s
        .anvil
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("open an anvil first"))?;
    anyhow::ensure!(in_range(s.position, position), "anvil out of range");
    let modern = p.len() == 55;
    anyhow::ensure!(modern || p.len() == 54, "malformed upgrade request");
    let mode = if modern { p[2] } else { 1 };
    anyhow::ensure!(matches!(mode, 1 | 2), "invalid upgrade mode");
    let offset = if modern { 3 } else { 2 };
    anyhow::ensure!(
        u16::from_le_bytes([p[offset], p[offset + 1]]) == npc,
        "anvil mismatch"
    );
    let mut entries = [(0u32, 255u8); 10];
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction()?;
    let mut bag = starter::inventory(&tx, account, s.character.slot)?;
    let mut slots = HashSet::new();
    for (i, e) in entries.iter_mut().enumerate() {
        let start = offset + 2 + i * 5;
        *e = (
            u32::from_le_bytes(p[start..start + 4].try_into()?),
            p[start + 4],
        );
        if e.1 == 255 {
            anyhow::ensure!(e.0 == 0, "item without a slot");
            continue;
        }
        let item = bag
            .get(usize::from(e.1))
            .ok_or_else(|| anyhow::anyhow!("invalid slot"))?;
        anyhow::ensure!(
            slots.insert(e.1) && item.id == e.0 && item.id != 0 && item.count > 0,
            "item ownership or duplicate slot"
        );
    }
    let (origin, origin_pos) = entries[0];
    anyhow::ensure!(
        origin_pos < 28
            && bag[usize::from(origin_pos)].count == 1
            // Known 1453 behavior: a sealed item cannot be upgraded.
            && !bag[usize::from(origin_pos)].sealed(),
        "invalid origin"
    );
    let catalog = lobby
        .combat
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("catalog unavailable"))?;
    let (base, ext) = catalog
        .item(origin)
        .ok_or_else(|| anyhow::anyhow!("unknown item"))?;
    let ext = ext.ok_or_else(|| anyhow::anyhow!("unknown extension"))?;
    let (class, _ext): (u8, u8) = upgrade_item_type(&tx, origin)?
        .ok_or_else(|| anyhow::anyhow!("missing upgrade metadata"))?;
    let supplied: Vec<u32> = entries[1..]
        .iter()
        .filter(|(_, pos)| *pos != 255)
        .map(|(id, _)| *id)
        .collect();
    let bonus = supplied
        .iter()
        .copied()
        .find(|id| matches!(id, 700002000 | 379258000));
    let mut ingredients = supplied.clone();
    if let Some(id) = bonus {
        ingredients.remove(ingredients.iter().position(|i| *i == id).unwrap());
    }
    ingredients.sort_unstable();
    let ext_kind = combat::integer(ext, 7);
    let weapon_kind = combat::integer(base, 10);
    // Accessories upgrade only with one Accessory Enchant Scroll (known 1453 server
    // behavior: class 0 rows in the normal upgrade table). Other class 0 items stay
    // excluded; rebirth items (ext 11|12) and +10 unique conversions keep class 0 support.
    let accessory = is_accessory(origin, weapon_kind);
    let enchant = ingredients.len() == 1 && ENCHANT_SCROLLS.contains(&ingredients[0]);
    anyhow::ensure!(
        class_allows(
            class,
            ext_kind,
            accessory,
            enchant,
            bonus.is_some(),
            p[1] == 7,
            &ingredients
        ),
        "unsupported upgrade class"
    );
    anyhow::ensure!(
        ingredients != [379257000] || matches!(ext_kind, 11 | 12),
        "rebirth upgrade scroll requires a rebirth item"
    );
    anyhow::ensure!(
        p[1] != 7 || ingredients == [379256000] || ingredients == [379257000],
        "invalid reverse materials"
    );
    let candidates = all_recipes(&tx)?;
    let recipe = select_recipe(
        &candidates,
        origin,
        combat::integer(base, 10),
        class,
        accessory,
        enchant,
        &ingredients,
        bonus,
        Some(object_id),
    )
    .cloned()
    .ok_or_else(|| anyhow::anyhow!("no matching original upgrade recipe"))?;
    let coins = starter::coins(&tx, account, s.character.slot)?;
    anyhow::ensure!(coins >= recipe.coins, "insufficient coins");
    let upgraded = origin
        .checked_add_signed(recipe.delta)
        .ok_or_else(|| anyhow::anyhow!("invalid upgrade delta"))?;
    let (newbase, newext) = catalog
        .item(upgraded)
        .ok_or_else(|| anyhow::anyhow!("result absent from client"))?;
    let newext = newext.ok_or_else(|| anyhow::anyhow!("result extension absent from client"))?;
    let result_class = upgrade_item_type(&tx, upgraded)?.map(|(class, _)| class);
    anyhow::ensure!(
        reverse_result_allows(&ingredients, bonus.is_some(), result_class, newext),
        "item has no compatible reverse variant"
    );
    let success = mode == 2 || succeeds(recipe.rate, bonus.is_some(), &mut rng);
    let mut response = vec![0x5b, p[1], mode, u8::from(success)];
    if success {
        entries[0].0 = upgraded;
    }
    for (id, pos) in entries {
        response.extend(id.to_le_bytes());
        response.push(pos);
    }
    if mode == 2 {
        return Ok((bag, coins, response, 1));
    }
    let pos = usize::from(origin_pos);
    bag[pos] = if success {
        starter::Item {
            flag: 0,
            id: upgraded,
            count: 1,
            durability: upgraded_durability(newbase, newext),
        }
    } else {
        starter::Item::default()
    };
    for &(_, pos) in &entries[1..] {
        if pos == 255 {
            continue;
        }
        let i = &mut bag[usize::from(pos)];
        i.count -= 1;
        if i.count == 0 {
            *i = starter::Item::default();
        }
    }
    for pos in slots {
        let i = bag[usize::from(pos)];
        tx.execute(
            "DELETE FROM character_inventory WHERE account=?1 AND slot=?2 AND inventory_slot=?3",
            params![account, s.character.slot, pos],
        )?;
        if i.id != 0 {
            tx.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count,flag) VALUES (?1,?2,?3,?4,?5,?6,?7)",params![account,s.character.slot,pos,i.id,i.durability,i.count,i.flag])?;
        }
    }
    let coins = coins - recipe.coins;
    anyhow::ensure!(
        tx.execute(
            "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
            params![account, s.character.slot, coins]
        )? == 1,
        "wallet missing"
    );
    tx.commit()?;
    drop(db);
    tracing::info!(character=%s.character.name,origin,upgraded,success,cost=recipe.coins,"anvil upgrade committed");
    crate::item_log::record(
        lobby,
        crate::item_log::Entry {
            zone: s.position.zone,
            scroll: ingredients.first().copied().unwrap_or(0),
            cost: recipe.coins,
            ..crate::item_log::Entry::upgrade(
                &s.character.name,
                origin,
                success.then_some(upgraded),
            )
        },
    );
    if let Some(message) = upgrade_notice(catalog, &s.character.name, origin, upgraded, success) {
        let packet = upgrade_notice_packet(&message, success);
        crate::event_runtime::send_where(lobby, &packet, |_| true);
    }
    Ok((bag, coins, response, u8::from(success)))
}
pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    p: &[u8],
) {
    if p.starts_with(&[0x5b, 5]) {
        crate::chaotic::handle(sock, peer, lobby, account, s, p).await;
        return;
    }
    if p.starts_with(&[0x5b, 8]) {
        for packet in crate::seal::process(lobby, account, s, p).await {
            super::send_response(sock, peer, &None, &packet, "ITEM_SEAL").await;
        }
        return;
    }
    if p.first() == Some(&0x33) {
        if p.len() != 5 || !s.entered || s.skills.hp == 0 {
            return;
        }
        let index = u16::from_le_bytes([p[1], p[2]]);
        let npc = u16::from_le_bytes([p[3], p[4]]);
        match object(lobby, s, index) {
            Ok((8, position)) if in_range(s.position, position) => {
                let Some(instance) = lobby.merchants.iter().find(|m| {
                    m.kind == 24 && m.prototype == index && m.nearby(s) && (npc == 0 || m.id == npc)
                }) else {
                    tracing::info!(%peer,index,npc,"anvil instance unavailable or mismatched");
                    return;
                };
                let npc = instance.id;
                s.anvil = Some((index, npc, position));
                s.merchant = None;
                let mut reply = vec![0x5b, 1];
                reply.extend(npc.to_le_bytes());
                super::send_response(sock, peer, &None, &reply, "ANVIL_OPEN").await;
            }
            Ok((kind @ (crate::bind::BIND | crate::bind::REMOVE_BIND), position)) => {
                let reply = if in_range(s.position, position) {
                    crate::bind::touch(&lobby.db.lock().unwrap(), account, s, index)
                } else {
                    vec![0x33, kind, 0]
                };
                super::send_response(sock, peer, &None, &reply, "OBJECT_BIND").await;
            }
            Ok((3, position)) => {
                let refused = if in_range(s.position, position) {
                    crate::object_events::lever(lobby, account, s, index, npc).err()
                } else {
                    Some("The lever is out of reach.")
                };
                if let Some(text) = refused {
                    let notice =
                        crate::chat::packet(7, s.character.nation(), u16::MAX, "", text.as_bytes());
                    super::send_response(sock, peer, &None, &notice, "OBJECT_LEVER_REFUSED").await;
                }
            }
            Ok((1 | 2, position)) => {
                // Gate and lever object packets are longer than `[0x33, type, 0]`;
                // answer with the current state or stay silent.
                if in_range(s.position, position)
                    && let Some(state) = crate::object_events::gate_state(lobby, s, index, npc)
                {
                    super::send_response(sock, peer, &None, &state, "OBJECT_GATE_STATE").await;
                }
            }
            Ok((kind, _)) => {
                super::send_response(sock, peer, &None, &[0x33, kind, 0], "OBJECT_UNAVAILABLE")
                    .await
            }
            Err(e) => {
                tracing::info!(%peer,%e,index,"unknown map object");
            }
        }
        return;
    }
    let result = if p.get(1) == Some(&3) {
        let roll = crate::loot::roll(&mut crate::skills::now_ms(), 0, 9999);
        crate::accessory::attempt(lobby, account, s, p, roll).map_err(|(code, reason)| {
            tracing::info!(%peer,reason,code,"accessory compound refused");
            code
        })
    } else {
        attempt(lobby, account, s, p).map_err(|e| {
            tracing::info!(%peer,%e,"anvil request refused");
            crate::accessory::NO_MATCH
        })
    };
    match result {
        Ok((bag, coins, response, effect)) => {
            let spent = s.coins.saturating_sub(coins);
            s.inventory = bag;
            s.coins = coins;
            super::send_response(sock, peer, &None, &response, "ANVIL_RESULT").await;
            if spent > 0 {
                let gold = crate::wallet::change(coins + spent, coins);
                super::send_response(sock, peer, &None, &gold, "ANVIL_COINS").await;
            }
            if p.len() == 54 || p.get(2) == Some(&1) {
                let mut event = vec![0x33, 8, effect];
                event.extend(s.anvil.unwrap().1.to_le_bytes());
                super::send_response(sock, peer, &None, &event, "ANVIL_EFFECT").await;
                // The anvil's effect is shown to the region too (the native
                // server sends it with SendToRegion).
                lobby.social.lock().unwrap().broadcast_anvil_effect(
                    s.position,
                    s.anvil.unwrap().1,
                    effect,
                    Some(s.player_id),
                );
            }
            if let Some(c) = lobby.combat.as_ref() {
                crate::durability::refresh(s, c, lobby.skills.as_ref());
                crate::durability::attributes(sock, peer, s).await;
            }
        }
        Err(code) => {
            // Each upgrade window waits for a reply with its own subtype.
            let (subtype, mode) = match p.get(1) {
                Some(&7) => (7, 1),
                Some(&3) => (
                    3,
                    p.get(2)
                        .copied()
                        .filter(|m| matches!(m, 1 | 2))
                        .unwrap_or(1),
                ),
                _ => (2, 1),
            };
            super::send_response(
                sock,
                peer,
                &None,
                &[0x5b, subtype, mode, code],
                "ANVIL_REFUSED",
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn upgrade_notices_use_target_names_and_levels() {
        let Ok(catalog) = combat::Catalog::load_items(&reko_common::game_dir()) else {
            return;
        };
        let notice = |origin, target, succeeded| {
            upgrade_notice(&catalog, "PlayerName", origin, target, succeeded)
        };
        for (origin, target) in [(156210007, 156210008), (156210047, 156210048)] {
            assert_eq!(
                notice(origin, target, true).as_deref(),
                Some("PlayerName has succeeded to upgrade Raptor (+8).")
            );
            assert_eq!(
                notice(origin, target, false).as_deref(),
                Some("PlayerName has failed to upgrade Raptor (+8).")
            );
        }
        assert_eq!(
            notice(156211004, 156211005, true).as_deref(),
            Some("PlayerName has succeeded to upgrade Raptor (+5) (Rebirth).")
        );
        assert_eq!(
            notice(156211031, 156211032, false).as_deref(),
            Some("PlayerName has failed to upgrade Raptor (+2) (Rebirth).")
        );
        assert_eq!(
            notice(170251244, 170251245, true).as_deref(),
            Some("PlayerName has succeeded to upgrade Chitin Shield (+5) (Rebirth).")
        );
        assert!(notice(156210006, 156210007, true).is_none());
        assert_eq!(
            notice(156210008, 156210009, false).as_deref(),
            Some("PlayerName has failed to upgrade Raptor (+9).")
        );
        assert_eq!(
            notice(156210009, 156210010, true).as_deref(),
            Some("PlayerName has succeeded to upgrade Raptor (+10).")
        );
        assert_eq!(plus_level(&catalog, 156210009), 9);
        assert!(notice(156210007, 156211001, true).is_none());
    }

    use super::*;

    #[test]
    fn player_upgrade_notice_is_global_only_after_a_committed_attempt() {
        for (origin, scroll, subtype, class, rate, expected) in [
            (
                156210007u32,
                379021000u32,
                2,
                3,
                10_000,
                "ServiceTest has succeeded to upgrade Raptor (+8).",
            ),
            (
                156210007,
                379021000,
                2,
                3,
                0,
                "ServiceTest has failed to upgrade Raptor (+8).",
            ),
            (
                156211004,
                379257000,
                7,
                4,
                10_000,
                "ServiceTest has succeeded to upgrade Raptor (+5) (Rebirth).",
            ),
            (
                156211004,
                379257000,
                7,
                4,
                0,
                "ServiceTest has failed to upgrade Raptor (+5) (Rebirth).",
            ),
        ] {
            let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
                return;
            };
            s.player_id = 1;
            s.anvil = Some((5001, 0, s.position));
            let mut observer = s.clone();
            observer.player_id = 2;
            observer.position.zone = 2;
            observer.character.name = "Observer".into();
            observer.character.race = 12;
            observer.character.class = 208;
            {
                let mut hub = lobby.social.lock().unwrap();
                hub.synchronize("test", &s);
                hub.synchronize("observer", &observer);
                hub.take_queue(1);
                hub.take_queue(2);
            }
            {
                let db = lobby.db.lock().unwrap();
                db.execute(
                    "INSERT INTO world_upgrade_item_types VALUES (?1,?2,0)",
                    params![origin / 1000 * 1000, class],
                )
                .unwrap();
                db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,0,?1,100,1),('test',0,1,?2,1,2)", params![origin, scroll]).unwrap();
                let row = serde_json::json!({
                    "nIndex": 100000, "nOriginItem": origin % 100000, "nOriginType": -1,
                    "nReqNoah": 100, "bRateType": 4, "nGenRate": rate, "nGiveItem": 1,
                    "nNPCNum": 5001, "nReqItem1": scroll, "nReqItem2": 0,
                    "nReqItem3": 0, "nReqItem4": 0, "nReqItem5": 0, "nReqItem6": 0,
                    "nReqItem7": 0, "nReqItem8": 0
                });
                db.execute(
                    "INSERT INTO world_reference_rules VALUES ('ITEM_UPGRADE',100000,?1)",
                    [row.to_string()],
                )
                .unwrap();
            }
            let channel = if rate == 10_000 { 7 } else { 5 };
            let packet = crate::chat::packet(channel, 0, u16::MAX, "", expected.as_bytes());
            let count = |id| {
                lobby
                    .social
                    .lock()
                    .unwrap()
                    .take_queue(id)
                    .iter()
                    .filter(|p| **p == packet)
                    .count()
            };
            let mut request = vec![0x5b, subtype, 2, 0, 0];
            for (id, pos) in [(origin, 0), (scroll, 1)]
                .into_iter()
                .chain(std::iter::repeat_n((0, 255), 8))
            {
                request.extend(id.to_le_bytes());
                request.push(pos);
            }
            let seed = (0..100)
                .find(|&seed| {
                    let mut roll_seed = seed;
                    !succeeds(0, false, &mut roll_seed)
                })
                .unwrap();
            attempt_seeded(&lobby, "test", &s, &request, seed).unwrap();
            assert_eq!((count(1), count(2)), (0, 0), "preview is silent");
            request[2] = 1;
            // A failed SQL transaction cannot announce an uncommitted result.
            lobby
                .db
                .lock()
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER abort_upgrade BEFORE UPDATE ON character_wallets
                 BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
                )
                .unwrap();
            assert!(attempt_seeded(&lobby, "test", &s, &request, seed).is_err());
            assert_eq!((count(1), count(2)), (0, 0));
            lobby
                .db
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER abort_upgrade")
                .unwrap();
            let (bag, coins, _, success) =
                attempt_seeded(&lobby, "test", &s, &request, seed).unwrap();
            assert_eq!(success, u8::from(rate == 10_000));
            assert_eq!(bag[0].id, if success == 1 { origin + 1 } else { 0 });
            assert_eq!(coins, 999900);
            assert_eq!(
                (count(1), count(2)),
                (1, 1),
                "both nations receive one notice"
            );
            assert!(attempt_seeded(&lobby, "test", &s, &request, seed).is_err());
            assert_eq!((count(1), count(2)), (0, 0), "replay is silent");
        }
    }

    #[test]
    fn reverse_conversion_accepts_source_poison_and_owner_light_but_preserves_invalid_inputs() {
        for (origin, result) in [
            (111210047, 111211031),
            (111210007, 111211001),
            (111310007, 111311001),
        ] {
            let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
                return;
            };
            s.anvil = Some((5001, 0, s.position));
            {
                let db = lobby.db.lock().unwrap();
                db.execute(
                    "INSERT INTO world_upgrade_item_types VALUES (?1,3,0),(?2,4,24)",
                    params![origin / 1000 * 1000, result / 1000 * 1000],
                )
                .unwrap();
                db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,?1,100,1),('test',0,1,379256000,1,2)",[origin]).unwrap();
                let mut row = serde_json::json!({"nIndex":101722,"nNPCNum":5001,"nOriginType":-1,"nOriginItem":10047,"nReqItem1":379256000,"nReqNoah":100,"bRateType":4,"nGenRate":10000,"nGiveItem":984});
                for i in 2..=8 {
                    row[format!("nReqItem{i}")] = 0.into();
                }
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',101722,?1)",
                    [row.to_string()],
                )
                .unwrap();
            }
            let request = |mode, origin| {
                let mut p = vec![0x5b, 7, mode, 0, 0];
                for (id, pos) in [(origin, 0), (379256000, 1)]
                    .into_iter()
                    .chain(std::iter::repeat_n((0, 255), 8))
                {
                    p.extend(u32::to_le_bytes(id));
                    p.push(pos);
                }
                p
            };
            let (preview, coins, reply, _) =
                attempt(&lobby, "test", &s, &request(2, origin)).unwrap();
            assert_eq!(
                (preview[0].id, preview[1].count, coins),
                (origin, 2, 1000000)
            );
            assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), result);
            assert_eq!(&reply[..4], &[0x5b, 7, 2, 1]);
            let (bag, coins, _, _) = attempt(&lobby, "test", &s, &request(1, origin)).unwrap();
            assert_eq!((bag[0].id, bag[1].count, coins), (result, 1, 999900));
            assert!(attempt(&lobby, "test", &s, &request(1, origin)).is_err());
            assert_eq!(
                starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
                bag
            );
        }
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.anvil = Some((5001, 0, s.position));
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES(111010000,2,0)",
                [],
            )
            .unwrap();
            db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,111010007,100,1),('test',0,1,379256000,1,1)",[]).unwrap();
            let mut row = serde_json::json!({"nIndex":101722,"nNPCNum":5001,"nOriginType":-1,"nOriginItem":10047,"nReqItem1":379256000,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":984});
            for i in 2..=8 {
                row[format!("nReqItem{i}")] = 0.into();
            }
            db.execute(
                "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',101722,?1)",
                [row.to_string()],
            )
            .unwrap();
        }
        let mut p = vec![0x5b, 2, 1, 0, 0];
        for (id, pos) in [(111010007u32, 0), (379256000, 1)]
            .into_iter()
            .chain(std::iter::repeat_n((0, 255), 8))
        {
            p.extend(id.to_le_bytes());
            p.push(pos);
        }
        assert!(attempt(&lobby, "test", &s, &p).is_err());
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[1].count,
            1
        );
    }
    #[tokio::test]
    async fn visible_anvil_opens_from_map_or_npc_and_resolves_real_instance_id() {
        let Some((mut lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_reference_rules VALUES ('K_OBJECTPOS',2105001,?1)",[r#"{"ZoneID":"21","sIndex":"5001","Type":"8","Status":"1","PosX":"337.887726","PosY":"13.5151672","PosZ":"389.9475"}"#]).unwrap();
            db.execute("INSERT INTO world_reference_rules VALUES ('OBJECT_NPC',5001,?1)",[r#"{"sSid":"5001","sPid":"5001","strName":"Magic anvil","sSize":"100","byType":"24","iSellingGroup":"0","sLevel":"60"}"#]).unwrap();
        }
        lobby.merchants = crate::shops::load_objects(&lobby.db.lock().unwrap()).unwrap();
        s.position = lobby.merchants[0].position;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        use tokio::io::AsyncReadExt;
        for p in [
            vec![0x33, 0x89, 0x13, 0, 0],
            vec![0x33, 0x89, 0x13, 0x30, 0x75],
            vec![0x20, 0x30, 0x75],
        ] {
            if p[0] == 0x33 {
                handle(&mut socket, peer, &lobby, "test", &mut s, &p).await;
            } else {
                crate::shops::handle(&mut socket, peer, &lobby, "test", &mut s, &p).await;
            }
            let mut reply = [0u8; 10];
            client.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply[4..8], &[0x5b, 1, 0x30, 0x75]);
            assert_eq!(s.anvil.unwrap().1, 30000);
        }
        s.anvil = None;
        handle(
            &mut socket,
            peer,
            &lobby,
            "test",
            &mut s,
            &[0x33, 0x89, 0x13, 1, 0],
        )
        .await;
        assert!(s.anvil.is_none());
        s.position.x += 101;
        handle(
            &mut socket,
            peer,
            &lobby,
            "test",
            &mut s,
            &[0x33, 0x89, 0x13, 0x30, 0x75],
        )
        .await;
        assert!(s.anvil.is_none());
    }

    #[test]
    fn preview_preserves_items_and_upgrade_commits_once_without_slot_forgery() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.anvil = Some((5001, 0, s.position));
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,0,110110001,100,1),('test',0,1,379021000,1,2)",[]).unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES (110110000,1,0)",
                [],
            )
            .unwrap();
            db.execute("INSERT INTO world_reference_rules VALUES ('ITEM_UPGRADE',100000,?1)",[r#"{"nIndex":100000,"nOriginItem":10001,"nOriginType":-1,"nReqNoah":100,"bRateType":3,"nGenRate":10000,"nGiveItem":1,"nNPCNum":5001,"nReqItem1":379021000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#]).unwrap();
        }
        let mut p = vec![0x5b, 2, 2, 0, 0];
        for (id, pos) in [(110110001u32, 0), (379021000, 1)]
            .into_iter()
            .chain(std::iter::repeat_n((0, 255), 8))
        {
            p.extend(id.to_le_bytes());
            p.push(pos);
        }
        let (_, coins, reply, _) = attempt(&lobby, "test", &s, &p).unwrap();
        assert_eq!(coins, 1000000);
        assert_eq!(reply.len(), 54);
        assert_eq!(
            u32::from_le_bytes(reply[4..8].try_into().unwrap()),
            110110002
        );
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[0].id,
            110110001
        );
        p[2] = 1;
        let mut duplicate = p.clone();
        duplicate[14] = 0;
        assert!(attempt(&lobby, "test", &s, &duplicate).is_err());
        let (bag, coins, reply, _) = attempt(&lobby, "test", &s, &p).unwrap();
        assert_eq!(
            (bag[0].id, bag[1].count, coins, reply[3]),
            (110110002, 1, 999900, 1)
        );
        assert!(bag[0].durability > 100);
        assert!(attempt(&lobby, "test", &s, &p).is_err());
        assert_eq!(
            starter::coins(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
            999900
        );
        s.position.x += 101;
        assert!(attempt(&lobby, "test", &s, &p).is_err());
    }

    #[test]
    fn accessory_enchant_scroll_converts_one_accessory_atomically_and_rejects_misuse() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.anvil = Some((5001, 0, s.position));
        let rule = |index: u32, origin: u32, scroll: u32, give: u32| {
            lobby.db.lock().unwrap().execute(
                "INSERT INTO world_reference_rules VALUES ('ITEM_UPGRADE',?1,?2)",
                rusqlite::params![index, serde_json::json!({"nIndex":index,"nOriginItem":origin,"nOriginType":-1,"nReqNoah":0,"bRateType":0,"nGenRate":10000,"nGiveItem":give,"nNPCNum":5001,"nReqItem1":scroll,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}).to_string()],
            ).unwrap();
        };
        rule(300830, 10020, 379160000, 531);
        rule(300870, 10010, 379161000, 491);
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO world_upgrade_item_types VALUES (310110020,0,18),(310110551,0,18)",
                [],
            )
            .unwrap();
        let stock = |items: &[(u8, u32, u16)]| {
            let db = lobby.db.lock().unwrap();
            db.execute("DELETE FROM character_inventory", []).unwrap();
            for &(pos, id, count) in items {
                db.execute(
                    "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,?1,?2,5,?3)",
                    rusqlite::params![pos, id, count],
                )
                .unwrap();
            }
        };
        let request = |mode: u8, entries: &[(u32, u8)]| {
            let mut p = vec![0x5b, 2, mode, 0, 0];
            for &(id, pos) in entries.iter().chain(std::iter::repeat(&(0, 255))).take(10) {
                p.extend(id.to_le_bytes());
                p.push(pos);
            }
            p
        };
        stock(&[(0, 310110020, 1), (1, 379160000, 2)]);
        let ok = request(1, &[(310110020, 0), (379160000, 1)]);
        let (_, _, reply, _) = attempt(
            &lobby,
            "test",
            &s,
            &request(2, &[(310110020, 0), (379160000, 1)]),
        )
        .unwrap();
        assert_eq!(
            u32::from_le_bytes(reply[4..8].try_into().unwrap()),
            310110551
        );
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[1].count,
            2
        );
        let (bag, _, reply, _) = attempt(&lobby, "test", &s, &ok).unwrap();
        assert_eq!((bag[0].id, bag[1].count, reply[3]), (310110551, 1, 1));
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
            bag
        );
        // A replay no longer owns the +0 accessory, so the second scroll survives.
        assert!(attempt(&lobby, "test", &s, &ok).is_err());
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[1].count,
            1
        );
        // Enchanted result is not enchantable again; the wrong-stat scroll has no recipe.
        let again = request(1, &[(310110551, 0), (379160000, 1)]);
        assert!(attempt(&lobby, "test", &s, &again).is_err());
        stock(&[
            (0, 310110020, 1),
            (1, 379161000, 1),
            (2, 700002000, 1),
            (3, 379160000, 1),
        ]);
        assert!(
            attempt(
                &lobby,
                "test",
                &s,
                &request(1, &[(310110020, 0), (379161000, 1)])
            )
            .is_err()
        );
        let boosted = request(1, &[(310110020, 0), (379160000, 3), (700002000, 2)]);
        assert!(attempt(&lobby, "test", &s, &boosted).is_err());
        // Stacked accessories, duplicate slots and the reverse subtype are refused.
        stock(&[(0, 310110020, 2), (1, 379160000, 1)]);
        assert!(attempt(&lobby, "test", &s, &ok).is_err());
        stock(&[(0, 310110020, 1), (1, 379160000, 1)]);
        let mut reverse = ok.clone();
        reverse[1] = 7;
        assert!(attempt(&lobby, "test", &s, &reverse).is_err());
        assert!(
            attempt(
                &lobby,
                "test",
                &s,
                &request(1, &[(310110020, 0), (379160000, 0)])
            )
            .is_err()
        );
        // Nothing changed after every refusal.
        let bag = starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap();
        assert_eq!((bag[0].id, bag[1].count), (310110020, 1));
    }

    #[test]
    fn unique_chitin_shield_converts_to_rebirth_and_upgrades_with_rebirth_scroll() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.anvil = Some((5001, 0, s.position));
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,0,170250267,100,1),('test',0,1,379256000,1,1),('test',0,2,379257000,1,1)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO world_upgrade_item_types VALUES (170250000,1,12),(170250267,3,12),(170251000,0,36),(170251241,4,36),(170251242,4,36)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES ('ITEM_UPGRADE',102003,?1),('ITEM_UPGRADE',101200,?2)",
                [
                    r#"{"nIndex":102003,"nOriginItem":50267,"nOriginType":12,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":974,"nNPCNum":5001,"nReqItem1":379256000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#,
                    r#"{"nIndex":101200,"nOriginItem":51241,"nOriginType":12,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":1,"nNPCNum":5001,"nReqItem1":379257000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#,
                ],
            )
            .unwrap();
        }
        let build_packet = |mode: u8, item: u32, scroll: u32, scroll_pos: u8| {
            let mut p = vec![0x5b, 2, mode, 0, 0];
            for (id, pos) in [(item, 0u8), (scroll, scroll_pos)]
                .into_iter()
                .chain(std::iter::repeat_n((0, 255), 8))
            {
                p.extend(id.to_le_bytes());
                p.push(pos);
            }
            p
        };
        let (bag, _, reply, success) = attempt(
            &lobby,
            "test",
            &s,
            &build_packet(1, 170250267, 379256000, 1),
        )
        .unwrap();
        assert_eq!((success, reply[3], bag[0].id), (1, 1, 170251241));
        let (bag, _, reply, success) = attempt(
            &lobby,
            "test",
            &s,
            &build_packet(1, 170251241, 379257000, 2),
        )
        .unwrap();
        assert_eq!((success, reply[3], bag[0].id), (1, 1, 170251242));

        // +10 unique Chitin Shield (class 0, ext 4) converts to +21 rebirth, while non-rebirth class-0 items and accessories fail.
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,0,170250270,100,1),('test',0,1,379256000,1,1),('test',0,2,379257000,1,2),('test',0,3,310150211,100,1),('test',0,4,110111070,100,1)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT OR REPLACE INTO world_upgrade_item_types VALUES (170250270,0,12),(170251261,4,36),(310150000,0,18),(110111070,0,0)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES ('ITEM_UPGRADE',102006,?1),('ITEM_UPGRADE',101006,?2),('ITEM_UPGRADE',900348,?3)",
                [
                    r#"{"nIndex":102006,"nOriginItem":50270,"nOriginType":12,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":991,"nNPCNum":5001,"nReqItem1":379256000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#,
                    r#"{"nIndex":101006,"nOriginItem":11070,"nOriginType":23,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":1,"nNPCNum":5001,"nReqItem1":379257000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#,
                    r#"{"nIndex":900348,"nOriginItem":50211,"nOriginType":2,"nReqNoah":0,"bRateType":4,"nGenRate":10000,"nGiveItem":1,"nNPCNum":5001,"nReqItem1":379257000,"nReqItem2":0,"nReqItem3":0,"nReqItem4":0,"nReqItem5":0,"nReqItem6":0,"nReqItem7":0,"nReqItem8":0}"#,
                ],
            )
            .unwrap();
        }
        let (bag, _, reply, success) = attempt(
            &lobby,
            "test",
            &s,
            &build_packet(1, 170250270, 379256000, 1),
        )
        .unwrap();
        assert_eq!((success, reply[3], bag[0].id), (1, 1, 170251261));
        assert!(
            attempt(&lobby, "test", &s, &{
                let mut p = vec![0x5b, 2, 1, 0, 0];
                for (id, pos) in [(310150211u32, 3u8), (379257000, 2)]
                    .into_iter()
                    .chain(std::iter::repeat_n((0, 255), 8))
                {
                    p.extend(id.to_le_bytes());
                    p.push(pos);
                }
                p
            },)
            .is_err()
        );
        assert!(
            attempt(&lobby, "test", &s, &{
                let mut p = vec![0x5b, 2, 1, 0, 0];
                for (id, pos) in [(110111070u32, 4u8), (379257000, 2)]
                    .into_iter()
                    .chain(std::iter::repeat_n((0, 255), 8))
                {
                    p.extend(id.to_le_bytes());
                    p.push(pos);
                }
                p
            },)
            .is_err()
        );
    }
}
