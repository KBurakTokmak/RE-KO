use super::*;
use crate::{characters, chat, starter, world_service_tests};
use std::collections::BTreeSet;

const RULES: &str = include_str!("../../../data/merchant-bots.json");
const SCROLL: u32 = 379221000;
const SWORD: u32 = 120310000;

/// The shipped rules as database rows (the migration does the same in Python).
fn install_rules(db: &Connection, edit: impl Fn(&mut serde_json::Value)) {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS world_reference_rules (table_name TEXT NOT NULL, rule_id INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(table_name,rule_id));",
    )
    .unwrap();
    let rules: serde_json::Value = serde_json::from_str(RULES).unwrap();
    for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
        let mut rule = rule.clone();
        edit(&mut rule);
        db.execute(
            "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
            rusqlite::params![index, rule.to_string()],
        )
        .unwrap();
    }
}

/// A lobby with the shipped bot rules loaded and one player (`test`) standing
/// in Moradon; `None` without the original client data.
fn world() -> Option<(Lobby, u16)> {
    world_with(|_| {})
}

fn world_with(edit: impl Fn(&mut serde_json::Value)) -> Option<(Lobby, u16)> {
    let (mut lobby, mut s) = world_service_tests::setup()?;
    install_rules(&lobby.db.lock().unwrap(), edit);
    lobby.merchant_bots = Market::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref()?).unwrap();
    s.position = Position {
        zone: 21,
        x: 3300,
        z: 4050,
        y: 0,
    };
    lobby.social.lock().unwrap().synchronize("test", &s);
    Some((lobby, s.player_id))
}

fn market(lobby: &Lobby) -> &Market {
    lobby.merchant_bots.as_ref().unwrap()
}

fn spawn_bots(lobby: &Lobby, seed: u64) -> usize {
    spawn(
        &mut lobby.social.lock().unwrap(),
        &lobby.db.lock().unwrap(),
        market(lobby),
        lobby.combat.as_ref().unwrap(),
        1_000,
        seed,
    )
    .unwrap()
}

fn stocks(lobby: &Lobby, count: u64) -> Vec<Stock> {
    (0..count)
        .map(|seed| market(lobby).generate(&mut Rng::new(seed + 1)))
        .collect()
}

fn coins(lobby: &Lobby) -> u32 {
    starter::coins(&lobby.db.lock().unwrap(), "test", 0).unwrap()
}

fn bag(lobby: &Lobby) -> [Item; 28] {
    starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()
}

fn set_coins(lobby: &Lobby, coins: u32) {
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_wallets SET coins=?1 WHERE account='test'",
            [coins],
        )
        .unwrap();
}

fn view(lobby: &Lobby, buyer: u16, bot: u16) {
    let [lo, hi] = bot.to_le_bytes();
    merchant::process(lobby, buyer, &[0x68, 5, lo, hi]);
}

fn buy(lobby: &Lobby, buyer: u16, item: u32, count: u16, index: u8, dest: u8) {
    let mut packet = vec![0x68, 6];
    packet.extend(item.to_le_bytes());
    packet.extend(count.to_le_bytes());
    packet.extend([index, dest]);
    merchant::process(lobby, buyer, &packet);
}

fn stall(lobby: &Lobby, bot: u16) -> Option<Vec<(u32, u16, u32)>> {
    merchant::stall_lines(&lobby.social.lock().unwrap(), bot)
}

/// A Moradon bot with a controlled two-line stall next to the buyer.
fn controlled(lobby: &Lobby) -> u16 {
    spawn_bots(lobby, 7);
    let bot = FIRST_ID;
    let mut hub = lobby.social.lock().unwrap();
    hub.bots.get_mut(&bot).unwrap().next_restock = crate::skills::now_ms() + 3 * 3_600_000;
    let sword = Item {
        id: SWORD,
        durability: 5000,
        count: 1,
        flag: 0,
    };
    let scrolls = Item {
        id: SCROLL,
        durability: 1,
        count: 5,
        flag: 0,
    };
    merchant::restock_bot(
        &mut hub,
        bot,
        &[(scrolls, 9000), (sword, 1000)],
        b"Test shop",
    );
    hub.take_queue(1);
    bot
}

fn queue(lobby: &Lobby, id: u16) -> Vec<Vec<u8>> {
    lobby.social.lock().unwrap().take_queue(id)
}

#[test]
fn shipped_rules_load_with_the_owner_counts_and_every_pool_has_items() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let spots = &market.config.spots;
    let per_zone = |zone| spots.iter().filter(|s| s.zone == zone).count();
    assert_eq!((per_zone(21), per_zone(1), per_zone(2)), (20, 4, 4));
    for (category, size) in market.sizes() {
        assert!(size > 0, "{category:?} has no products");
    }
    assert_eq!(market.fragments.len(), 7);
    assert!(market.chests.len() == 3);
    assert!(market.high_plus.iter().all(|h| (7..=10).contains(&h.plus)));
    assert!(
        market
            .equipment
            .iter()
            .all(|p| (1..=6).contains(&(p.id % 1000)))
    );
}

#[test]
fn gear_is_middle_and_high_class_and_never_plus_zero() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let catalog = lobby.combat.as_ref().unwrap();
    let grade = |id: u32| combat::integer(catalog.item(id).unwrap().0, 36);
    let gear: Vec<u32> = market
        .equipment
        .iter()
        .map(|p| p.id)
        .chain(market.high_plus.iter().map(|h| h.product.id))
        .collect();
    for grades in [[2], [3]] {
        assert!(
            gear.iter().any(|&id| grades.contains(&grade(id))),
            "no grade {grades:?} gear"
        );
    }
    assert!(
        gear.iter()
            .all(|&id| matches!(grade(id), 2 | 3) && id % 1000 != 0)
    );
    for h in &market.high_plus {
        assert_eq!(h.grade, grade(h.product.id));
    }
    // Both classes also reach real stalls.
    let mut classes = HashSet::new();
    for stock in stocks(&lobby, 300) {
        classes.extend(
            stock
                .lines
                .iter()
                .filter(|l| gear.contains(&l.item.id))
                .map(|l| grade(l.item.id)),
        );
    }
    assert_eq!(classes, HashSet::from([2, 3]));
}

#[test]
fn chests_and_boss_materials_use_their_fixed_price_bands() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let chest = |id: u32| market.chests.iter().find(|p| p.id == id).unwrap().fixed;
    assert_eq!(chest(379154000), Some([2_000_000, 2_500_000]));
    assert_eq!(chest(379155000), Some([3_500_000, 4_500_000]));
    assert_eq!(chest(379156000), Some([5_500_000, 7_000_000]));
    let boss = [379040000, 379041000, 379042000, 379046000, 379047000];
    for p in &market.materials {
        if boss.contains(&p.id) {
            assert_eq!(p.fixed, Some([1_000_000, 2_000_000]), "{}", p.id);
            assert_eq!((p.min, p.max), (1, 3), "{}", p.id);
        } else {
            assert_eq!(p.fixed, None, "{}", p.id);
        }
    }
    assert_eq!(
        market
            .materials
            .iter()
            .filter(|p| boss.contains(&p.id))
            .count(),
        5
    );
    let mut seen = HashSet::new();
    for stock in stocks(&lobby, 600) {
        for line in &stock.lines {
            if boss.contains(&line.item.id) {
                assert!((1..=3).contains(&line.item.count));
                assert!((1_000_000..=2_000_000).contains(&line.price) && line.price % 50_000 == 0);
                seen.insert(line.item.id);
            }
        }
    }
    assert_eq!(seen.len(), 5, "every boss material shows up: {seen:?}");
}

#[test]
fn neighbouring_seeds_give_different_streams_and_stocks() {
    for seed in 0..64u64 {
        let (mut a, mut b) = (Rng::new(seed), Rng::new(seed + 1));
        assert_ne!(a.next(), b.next(), "seed {seed}");
    }
    let Some((lobby, _)) = world() else {
        return;
    };
    let lines = |stock: &Stock| -> Vec<(u32, u32)> {
        stock.lines.iter().map(|l| (l.item.id, l.price)).collect()
    };
    for seed in [2u64, 4, 10] {
        let a = market(&lobby).generate(&mut Rng::new(seed));
        let b = market(&lobby).generate(&mut Rng::new(seed + 1));
        assert_ne!(lines(&a), lines(&b), "seed {seed}");
    }
}

#[test]
fn scroll_pool_is_the_useful_upgrade_scrolls_and_materials_are_quest_items() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let scrolls: BTreeSet<u32> = market.scrolls.iter().map(|p| p.id).collect();
    assert_eq!(
        scrolls,
        BTreeSet::from([
            379016000, 379021000, 379022000, 379024000, 379025000, 379030000, 379031000, 379032000,
            379033000, 379205000, 379221000
        ])
    );
    let settings = &market.config.settings;
    assert!(settings.weights["materials"] > settings.weights["scrolls"]);
    assert!(settings.weights["scrolls"] >= settings.weights["equipment"]);
    assert!(market.materials.len() >= 40);
    // Every material is an origin item of a quest exchange: none is a scroll,
    // chest or fragment, and quest materials may cost less than the minimum.
    assert!(market.materials.iter().all(|p| {
        let id = p.id;
        !scrolls.contains(&id) && (379_000_000..390_000_000).contains(&id)
    }));
    assert!(market.materials.iter().any(|p| p.unit < settings.min_price));
}

#[test]
fn spawned_bots_have_matching_looks_and_spaced_walkable_spots() {
    let Some((lobby, _)) = world() else {
        return;
    };
    assert_eq!(spawn_bots(&lobby, 3), 28);
    let hub = lobby.social.lock().unwrap();
    let mut nations = HashMap::new();
    for (&id, bot) in &hub.bots {
        let s = &bot.session;
        assert!(id >= FIRST_ID && s.entered && s.sitting && s.skills.hp > 0);
        assert!((20..=80).contains(&s.progress.level));
        if s.position.zone != 21 {
            assert_eq!(
                s.character.nation(),
                if s.position.zone == 1 { 1 } else { 2 }
            );
        }
        *nations
            .entry((s.position.zone, s.character.nation()))
            .or_insert(0) += 1;
        // Not naked: body armour, legs, head, gloves, boots and a weapon.
        for slot in [4, 10, 1, 12, 13, 6] {
            assert_ne!(s.equipment[slot].id, 0, "{} slot {slot}", s.character.name);
        }
        let record = hub.user_in(id);
        assert_eq!(&record[..4], &[7, 1, id as u8, (id >> 8) as u8]);
        assert_eq!(record[4] as usize, s.character.name.len());
        assert_eq!(
            *record.last().unwrap(),
            21.min(s.position.zone).max(s.position.zone)
        );
        let (_, near) = hub.presence(id).unwrap();
        assert_eq!(near, s.position);
        assert!(
            crate::merchant::stall_lines(&hub, id).is_some_and(|l| (4..=12).contains(&l.len()))
        );
    }
    assert_eq!(
        nations[&(21, 1)] + nations[&(21, 2)],
        20,
        "Moradon has both nations"
    );
    assert!(nations[&(21, 1)] > 0 && nations[&(21, 2)] > 0);
    assert_eq!(nations[&(1, 1)], 4);
    assert_eq!(nations[&(2, 2)], 4);
    let spots: Vec<_> = hub.bots.values().map(|b| b.session.position).collect();
    for (i, a) in spots.iter().enumerate() {
        for b in &spots[i + 1..] {
            assert!(
                a.zone != b.zone || !social::near(*a, *b, 6),
                "bots overlap at {a:?} {b:?}"
            );
        }
    }
}

use crate::social;

#[test]
fn listings_are_modest_unique_and_priced_between_85_and_99_percent_above_npc_sell_back() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let catalog = lobby.combat.as_ref().unwrap();
    let special: HashSet<u32> = market
        .fragments
        .iter()
        .chain(market.chests.iter())
        .chain(market.materials.iter().filter(|p| p.fixed.is_some()))
        .map(|p| p.id)
        .chain(market.high_plus.iter().map(|h| h.product.id))
        .collect();
    let mut seen = BTreeSet::new();
    for stock in stocks(&lobby, 400) {
        assert!(
            (4..=12).contains(&stock.lines.len()),
            "{}",
            stock.lines.len()
        );
        assert!(stock.advert.len() <= 40 && stock.advert.is_ascii());
        let ids: HashSet<_> = stock.lines.iter().map(|l| l.item.id).collect();
        assert_eq!(ids.len(), stock.lines.len(), "no repeated item");
        for line in &stock.lines {
            let id = line.item.id;
            seen.insert(id);
            let count = u64::from(line.item.count);
            assert!(count >= 1);
            assert!(u64::from(line.price) * count <= u64::from(trade::COIN_MAX));
            // Never profit by buying from a bot and selling to an NPC.
            let back = npc_sell_back(catalog, id, 1).unwrap();
            assert!(
                u64::from(line.price) > back,
                "{id} price {} back {back}",
                line.price
            );
            assert!(u64::from(line.price) * count > npc_sell_back(catalog, id, count).unwrap());
            let unit = npc_unit_price(catalog, id).unwrap();
            if !market.materials.iter().any(|p| p.id == id) {
                assert!(unit >= 10_000, "{id} is cheaper than the minimum price");
            }
            if let Some(band) = market
                .chests
                .iter()
                .chain(&market.materials)
                .find(|p| p.id == id)
                .and_then(|p| p.fixed)
            {
                assert!(
                    (band[0]..=band[1]).contains(&u64::from(line.price))
                        && line.price % 50_000 == 0,
                    "{id} price {}",
                    line.price
                );
            }
            if market.chests.iter().any(|p| p.id == id) {
                assert_eq!(line.item.count, 1);
            }
            if special.contains(&id) {
                continue;
            }
            let (low, high) = price_bounds(unit, [85, 99]);
            assert!(
                (low..=high).contains(&u64::from(line.price)),
                "{id}: {} not in {low}..={high}",
                line.price
            );
            let (stack_low, stack_high) = if market.materials.iter().any(|p| p.id == id) {
                (1, 10)
            } else if let Some(p) = market.scrolls.iter().find(|p| p.id == id) {
                (1, p.max)
            } else {
                (1, 3)
            };
            assert!((stack_low..=stack_high).contains(&line.item.count), "{id}");
        }
    }
    assert!(seen.len() > 100, "stock varies widely: {}", seen.len());
}

#[test]
fn ordinary_prices_are_tidy() {
    assert_eq!(tidy(27_900, 25_500, 29_700), 28_000);
    assert_eq!(tidy(2_970, 2_550, 2_970), 2_970);
    assert_eq!(tidy(2_997, 2_550, 2_970), 2_970);
    assert_eq!(tidy(95, 85, 99), 95);
    assert_eq!(price_bounds(10_000, [85, 99]), (8_500, 9_900));
    assert_eq!(price_bounds(150, [85, 99]), (128, 148));
}

#[test]
fn every_candidate_item_is_a_real_tradable_plain_upgrade_item() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let catalog = lobby.combat.as_ref().unwrap();
    let kinds = &market.config.settings.equipment_kinds;
    let gear = market
        .equipment
        .iter()
        .chain(market.high_plus.iter().map(|h| &h.product))
        .chain(market.scrolls.iter())
        .chain(market.materials.iter())
        .chain(market.chests.iter())
        .chain(market.fragments.iter());
    for product in gear {
        let (row, ext) = catalog.item(product.id).unwrap();
        assert!(ext.is_some() && trade::tradable(catalog, product.id).is_ok());
        assert_ne!(
            combat::integer(row, 21),
            1,
            "NPC pays full price for {}",
            product.id
        );
        assert_ne!(combat::integer(row, 13), 20, "cash item {}", product.id);
        assert!(product.unit >= MIN_UNIT_PRICE);
    }
    for product in &market.equipment {
        let (row, _) = catalog.item(product.id).unwrap();
        assert!(kinds.contains(&combat::integer(row, 10)));
        assert!(
            matches!(combat::integer(row, 36), 2 | 3),
            "Middle or High Class only"
        );
        assert!(combat::integer(row, 26) >= 40, "{}", product.id);
        assert!(product.unit >= 10_000);
        assert_eq!(
            combat::integer(row, 13),
            0,
            "no quest, unique or bound items"
        );
    }
    let plus: BTreeSet<_> = market.equipment.iter().map(|p| p.id % 1000).collect();
    assert_eq!(plus, (1..=6).collect());
    let high: BTreeSet<_> = market.high_plus.iter().map(|h| h.plus).collect();
    assert_eq!(high, (7..=10).collect());
    for h in &market.high_plus {
        let (row, _) = catalog.item(h.product.id).unwrap();
        assert_eq!(h.grade, combat::integer(row, 36));
        assert!(matches!(h.grade, 2 | 3));
        assert!(combat::integer(row, 26) >= 40 && kinds.contains(&combat::integer(row, 10)));
    }
}

#[test]
fn fragments_cost_three_to_five_million_more_per_level() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let ids: Vec<u32> = market.fragments.iter().map(|f| f.id).collect();
    assert_eq!(
        ids,
        (389160000..=389166000).step_by(1000).collect::<Vec<_>>()
    );
    let mut rng = Rng::new(99);
    let mut firsts = HashSet::new();
    for _ in 0..500 {
        let chain = market.fragment_prices(&mut rng);
        assert_eq!(chain.len(), 7);
        assert!((4_500_000..=5_500_000).contains(&chain[0]), "{}", chain[0]);
        firsts.insert(chain[0]);
        for pair in chain.windows(2) {
            assert!(
                (3_000_000..=5_000_000).contains(&(pair[1] - pair[0])),
                "{pair:?}"
            );
        }
        assert!(
            chain
                .iter()
                .all(|&p| p < u64::from(trade::COIN_MAX) && p % 100_000 == 0)
        );
    }
    assert!(firsts.len() > 3, "the base price is randomised");
    // Inside real stalls the same chain applies to whichever fragments appear.
    let mut checked = 0;
    for stock in stocks(&lobby, 600) {
        let mut found: Vec<_> = stock
            .lines
            .iter()
            .filter(|l| ids.contains(&l.item.id))
            .map(|l| (l.item.id, u64::from(l.price)))
            .collect();
        found.sort();
        for pair in found.windows(2) {
            let levels = u64::from((pair[1].0 - pair[0].0) / 1000);
            let step = pair[1].1 - pair[0].1;
            assert!(
                (3_000_000 * levels..=5_000_000 * levels).contains(&step),
                "{pair:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 20);
}

#[test]
fn high_plus_gear_is_middle_or_high_class_with_grade_bands_and_rises_with_plus() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let market = market(&lobby);
    let mut rng = Rng::new(5);
    // (grade, plus) -> lowest and highest price seen.
    let mut seen: BTreeMap<(i32, u32), (u64, u64)> = BTreeMap::new();
    for item in market.high_plus.iter().cycle().take(20_000) {
        let price = market.high_plus_price(item, &mut rng);
        let top = if item.grade == 2 {
            500_000_000
        } else {
            999_000_000
        };
        assert!((100_000_000..=top).contains(&price), "{price}");
        assert!(price.is_multiple_of(1_000_000) && price < u64::from(trade::COIN_MAX));
        let range = seen
            .entry((item.grade, item.plus))
            .or_insert((price, price));
        range.0 = range.0.min(price);
        range.1 = range.1.max(price);
    }
    let keys: Vec<_> = seen.keys().copied().collect();
    for pair in keys.windows(2).filter(|p| p[0].0 == p[1].0) {
        // Within a grade a higher plus always costs more.
        assert!(seen[&pair[0]].1 < seen[&pair[1]].0, "{pair:?} {seen:?}");
    }
    assert!(seen.keys().all(|(grade, _)| matches!(grade, 2 | 3)));
    assert!(seen.keys().any(|(grade, _)| *grade == 2) && seen.keys().any(|(grade, _)| *grade == 3));
    // High-plus lines do appear in stalls, at most three per stall.
    let mut appeared = 0;
    for stock in stocks(&lobby, 800) {
        let high: Vec<_> = stock
            .lines
            .iter()
            .filter(|l| market.high_plus.iter().any(|h| h.product.id == l.item.id))
            .collect();
        assert!(high.len() <= 3);
        assert!(
            high.iter()
                .all(|l| l.item.count == 1 && l.price >= 100_000_000)
        );
        appeared += high.len();
    }
    assert!(appeared > 50);
}

#[test]
fn restock_changes_products_message_and_staggers_the_next_change() {
    let Some((lobby, _)) = world() else {
        return;
    };
    spawn_bots(&lobby, 11);
    let market = market(&lobby);
    let before: HashMap<u16, Vec<_>> = {
        let hub = lobby.social.lock().unwrap();
        hub.bots
            .keys()
            .map(|&id| (id, merchant::stall_lines(&hub, id).unwrap()))
            .collect()
    };
    let due: BTreeSet<u64> = {
        let hub = lobby.social.lock().unwrap();
        hub.bots.values().map(|b| b.next_restock).collect()
    };
    assert!(due.len() > 10, "restock times differ per bot");
    for time in &due {
        let minutes = (time - 1_000) / 60_000;
        assert!((120..=240).contains(&minutes), "{minutes}");
    }
    let now = *due.iter().max().unwrap();
    let restocked = restock_due(&mut lobby.social.lock().unwrap(), market, now);
    assert_eq!(restocked, 28);
    let hub = lobby.social.lock().unwrap();
    let changed = hub
        .bots
        .keys()
        .filter(|id| merchant::stall_lines(&hub, **id).unwrap() != before[id])
        .count();
    assert!(changed >= 27, "{changed} stalls changed");
    let later: BTreeSet<u64> = hub.bots.values().map(|b| b.next_restock).collect();
    assert!(later.len() > 10 && later.iter().all(|t| *t > now + 119 * 60_000));
    drop(hub);
    assert_eq!(
        restock_due(&mut lobby.social.lock().unwrap(), market, now),
        0,
        "nothing is due right after a restock"
    );
}

#[test]
fn players_see_bots_enter_and_leave_with_icons_and_message() {
    let Some((lobby, player)) = world() else {
        return;
    };
    queue(&lobby, player);
    spawn_bots(&lobby, 21);
    let packets = queue(&lobby, player);
    let user_in = packets.iter().filter(|p| p.starts_with(&[7, 1])).count();
    assert_eq!(user_in, 20, "every Moradon bot appears");
    let icons: Vec<_> = packets
        .iter()
        .filter(|p| p.starts_with(&[0x69, 1]))
        .collect();
    assert_eq!(
        icons
            .iter()
            .map(|p| u16::from_le_bytes([p[2], p[3]]))
            .sum::<u16>(),
        20
    );
    assert!(
        icons
            .iter()
            .all(|p| p.len() == 4 + (2 + 1 + 16) * usize::from(u16::from_le_bytes([p[2], p[3]])))
    );
    assert_eq!(
        packets
            .iter()
            .filter(|p| p.starts_with(&[0x10, chat::MERCHANT_CHANNEL]))
            .count(),
        0,
        "messages come later on each bot's timer, not as a burst"
    );
    let region = packets.iter().rev().find(|p| p[0] == 0x15).unwrap();
    assert!(u16::from_le_bytes([region[1], region[2]]) >= 21);
    // Walking out of range removes them like players.
    let mut away = lobby.social.lock().unwrap().players[&player].s.clone();
    away.position.x = 100;
    away.position.z = 100;
    lobby.social.lock().unwrap().synchronize("test", &away);
    let packets = queue(&lobby, player);
    assert_eq!(
        packets.iter().filter(|p| p.starts_with(&[7, 2])).count(),
        20
    );
    // Another zone: the four Luferson bots, whatever the player's nation.
    away.position = Position {
        zone: 1,
        x: 4400,
        z: 16500,
        y: 0,
    };
    lobby.social.lock().unwrap().synchronize("test", &away);
    let packets = queue(&lobby, player);
    assert_eq!(packets.iter().filter(|p| p.starts_with(&[7, 1])).count(), 4);
    // A restock re-announces: close, then the new stall and message.
    let (id, minutes) = {
        let hub = lobby.social.lock().unwrap();
        let id = *hub
            .bots
            .iter()
            .find(|(_, b)| b.session.position.zone == 1)
            .unwrap()
            .0;
        (id, hub.bots[&id].next_restock)
    };
    restock_due(&mut lobby.social.lock().unwrap(), market(&lobby), minutes);
    let packets = queue(&lobby, player);
    let close = packets
        .iter()
        .position(|p| p == &[0x68, 2, id as u8, (id >> 8) as u8]);
    let publish = packets.iter().position(|p| {
        p.starts_with(&[0x68, 7, 1, 0]) && p.windows(2).any(|w| w == id.to_le_bytes())
    });
    assert!(
        close.is_some() && publish.is_some() && close < publish,
        "{packets:?}"
    );
}

#[test]
fn entering_the_region_shows_icons_but_no_adverts() {
    let Some((lobby, player)) = world() else {
        return;
    };
    spawn_bots(&lobby, 31);
    queue(&lobby, player);
    let ids: Vec<u16> = lobby.social.lock().unwrap().bots.keys().copied().collect();
    merchant::show_region(&mut lobby.social.lock().unwrap(), player, ids.into_iter());
    let packets = queue(&lobby, player);
    assert_eq!(
        packets.iter().filter(|p| p.starts_with(&[0x69, 1])).count(),
        1
    );
    assert!(
        !packets
            .iter()
            .any(|p| p.starts_with(&[0x10, chat::MERCHANT_CHANNEL])),
        "no advert dump for newcomers"
    );
}

#[test]
fn adverts_are_scheduled_per_bot_and_capped_per_tick() {
    let Some((lobby, player)) = world() else {
        return;
    };
    spawn_bots(&lobby, 41);
    let adverts = |lobby: &Lobby| {
        queue(lobby, player)
            .iter()
            .filter(|p| p.starts_with(&[0x10, chat::MERCHANT_CHANNEL]))
            .count()
    };
    {
        let hub = lobby.social.lock().unwrap();
        let times: BTreeSet<u64> = hub.bots.values().map(|b| b.next_advert).collect();
        assert!(times.len() > 10, "advert times differ per bot");
        assert!(
            times
                .iter()
                .all(|t| (1_000 + 60_000..=1_000 + 15 * 60_000).contains(t))
        );
    }
    queue(&lobby, player);
    let now = 1_000 + 16 * 60_000;
    // Everyone is due: only two go out, the rest stay due.
    assert_eq!(advertise_due(&mut lobby.social.lock().unwrap(), now), 2);
    assert_eq!(adverts(&lobby), 2);
    {
        let hub = lobby.social.lock().unwrap();
        let due = hub.bots.values().filter(|b| b.next_advert <= now).count();
        assert_eq!(due, 26);
        let later: Vec<u64> = hub
            .bots
            .values()
            .map(|b| b.next_advert)
            .filter(|&t| t > now)
            .collect();
        assert_eq!(later.len(), 2);
        assert!(
            later
                .iter()
                .all(|t| (now + 8 * 60_000..=now + 15 * 60_000).contains(t))
        );
    }
    // Repeated ticks drain the backlog two at a time.
    for _ in 0..13 {
        assert_eq!(advertise_due(&mut lobby.social.lock().unwrap(), now), 2);
    }
    assert_eq!(advertise_due(&mut lobby.social.lock().unwrap(), now), 0);
    // A restock reschedules the bot's next message.
    let id = FIRST_ID;
    {
        let mut hub = lobby.social.lock().unwrap();
        let bot = hub.bots.get_mut(&id).unwrap();
        bot.next_restock = now;
        bot.next_advert = now;
    }
    restock_due(&mut lobby.social.lock().unwrap(), market(&lobby), now);
    let hub = lobby.social.lock().unwrap();
    assert!(hub.bots[&id].next_advert >= now + 8 * 60_000);
    drop(hub);
    // Unpublished or empty messages are skipped.
    let mut hub = lobby.social.lock().unwrap();
    hub.bots.get_mut(&id).unwrap().next_advert = now;
    merchant::restock_bot(&mut hub, id, &[], b"");
    assert_eq!(advertise_due(&mut hub, now), 0);
}

#[test]
fn buying_lists_partial_full_and_sold_out_stalls() {
    let Some((lobby, player)) = world() else {
        return;
    };
    let bot = controlled(&lobby);
    queue(&lobby, player);
    view(&lobby, player, bot);
    let packets = queue(&lobby, player);
    let list = packets
        .iter()
        .find(|p| p.starts_with(&[0x68, 5, 1, 0]))
        .unwrap();
    assert_eq!(&list[4..6], &bot.to_le_bytes());
    assert_eq!(u32::from_le_bytes(list[6..10].try_into().unwrap()), SCROLL);
    assert_eq!(u16::from_le_bytes(list[10..12].try_into().unwrap()), 5);
    assert_eq!(u32::from_le_bytes(list[14..18].try_into().unwrap()), 9000);
    let start = coins(&lobby);
    // Partial purchase.
    buy(&lobby, player, SCROLL, 2, 0, 0);
    assert_eq!(coins(&lobby), start - 18_000);
    assert_eq!((bag(&lobby)[0].id, bag(&lobby)[0].count), (SCROLL, 2));
    assert_eq!(stall(&lobby, bot).unwrap()[0], (SCROLL, 3, 9000));
    let packets = queue(&lobby, player);
    assert!(packets.iter().any(|p| p.starts_with(&[0x68, 6, 1, 0])));
    // More than listed, and a wrong price line, change nothing.
    buy(&lobby, player, SCROLL, 4, 0, 0);
    buy(&lobby, player, SWORD, 1, 0, 1);
    assert_eq!(coins(&lobby), start - 18_000);
    // The rest of the scrolls stack onto the same slot.
    buy(&lobby, player, SCROLL, 3, 0, 0);
    assert_eq!((bag(&lobby)[0].count, coins(&lobby)), (5, start - 45_000));
    assert_eq!(stall(&lobby, bot).unwrap(), vec![(SWORD, 1, 1000)]);
    // The last line closes the stall; the bot restocks soon, not hours later.
    buy(&lobby, player, SWORD, 1, 1, 1);
    assert_eq!(bag(&lobby)[1].id, SWORD);
    assert_eq!(coins(&lobby), start - 46_000);
    assert!(stall(&lobby, bot).is_none());
    let hub = lobby.social.lock().unwrap();
    assert!(!hub.merchant_views.contains_key(&player));
    let wait = hub.bots[&bot]
        .next_restock
        .saturating_sub(crate::skills::now_ms());
    assert!((9 * 60_000..=20 * 60_000).contains(&wait), "{wait}");
}

#[test]
fn buying_fails_cleanly_without_coins_or_room() {
    let Some((lobby, player)) = world() else {
        return;
    };
    let bot = controlled(&lobby);
    view(&lobby, player, bot);
    let start = coins(&lobby);
    set_coins(&lobby, 8_999);
    buy(&lobby, player, SCROLL, 1, 0, 0);
    assert_eq!((coins(&lobby), bag(&lobby)[0].id), (8_999, 0));
    set_coins(&lobby, start);
    // Occupied destination slot (full bag): another item is already there.
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count)
             VALUES ('test',0,0,391010000,0,3)",
            [],
        )
        .unwrap();
    buy(&lobby, player, SCROLL, 1, 0, 0);
    assert_eq!(
        (coins(&lobby), stall(&lobby, bot).unwrap()[0].1),
        (start, 5)
    );
    // Out of reach: too far away, nothing is sold either.
    let mut away = lobby.social.lock().unwrap().players[&player].s.clone();
    away.position.x += 300;
    lobby.social.lock().unwrap().synchronize("test", &away);
    buy(&lobby, player, SCROLL, 1, 0, 2);
    assert_eq!((coins(&lobby), bag(&lobby)[2].id), (start, 0));
}

#[test]
fn bots_are_not_players_for_counts_whispers_parties_trades_or_combat() {
    let Some((lobby, player)) = world() else {
        return;
    };
    spawn_bots(&lobby, 31);
    let mut hub = lobby.social.lock().unwrap();
    assert_eq!(hub.players.len(), 1, "bots are not online players");
    assert!(hub.players.keys().all(|&id| id < FIRST_ID));
    let name = hub.bots[&FIRST_ID].session.character.name.clone();
    assert!(hub.named(&name).is_none());
    // Whisper selection answers "not found" (status 0, empty name).
    assert_eq!(
        hub.select_whisper(player, Some(&name)),
        vec![0x35, 1, 0, 0, 0, 0]
    );
    assert!(!hub.whisper(player, b"hello"));
    // Party invitation of a bot id fails without a panic and sets nothing up.
    crate::party::invite(&mut hub, player, FIRST_ID, 1, 1, false);
    assert!(hub.party_invites.is_empty() && hub.party(player).is_none());
    drop(hub);
    // A trade request to a bot id changes nothing.
    let [lo, hi] = FIRST_ID.to_le_bytes();
    crate::trade::process(&lobby, player, &[0x30, 1, lo, hi]);
    let hub = lobby.social.lock().unwrap();
    assert!(hub.exchanges.is_empty() && !crate::trade::busy(&hub, player));
    // Bots cannot be targeted for HP bars or died/hit, and are not in the db.
    assert!(!hub.players.contains_key(&FIRST_ID));
    drop(hub);
    let online: i64 = lobby
        .db
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM online_characters", [], |r| r.get(0))
        .unwrap();
    assert_eq!(online, 0);
    assert!(
        lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM lobby_characters WHERE name=?1",
                [&name],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
            == 0
    );
}

#[test]
fn bot_names_avoid_existing_characters_and_cannot_be_created_or_renamed_to() {
    let tiny = |value: &mut serde_json::Value| {
        if value["kind"] == "names" {
            value["karus"] = serde_json::json!({"first":["Qu","Xo"],"last":["gan","dak"]});
            value["elmorad"] = serde_json::json!({"first":["Yae","Yar"],"last":["wen","dor"]});
        }
    };
    let Some((lobby, _)) = world_with(tiny) else {
        return;
    };
    {
        // Existing characters already use some of the few possible names.
        let mut db = lobby.db.lock().unwrap();
        for (slot, name) in ["Qugan", "XODAK", "Yaewen"].into_iter().enumerate() {
            let account = format!("holder{slot}");
            characters::ensure_account(&db, &account).unwrap();
            characters::set_nation(&db, &account, if name.starts_with("Yae") { 2 } else { 1 })
                .unwrap();
            let character = characters::Character {
                slot: 0,
                name: name.into(),
                race: if name.starts_with("Yae") { 12 } else { 2 },
                class: if name.starts_with("Yae") { 208 } else { 108 },
                face: 0,
                hair: 0,
                stats: [60, 150, 255, 50, 50],
            };
            assert_eq!(
                characters::create(&mut db, &account, &character).unwrap(),
                0
            );
        }
    }
    assert_eq!(spawn_bots(&lobby, 41), 28);
    let hub = lobby.social.lock().unwrap();
    let names: Vec<String> = hub
        .bots
        .values()
        .map(|b| b.session.character.name.to_ascii_lowercase())
        .collect();
    let unique: HashSet<_> = names.iter().collect();
    assert_eq!(unique.len(), 28, "bot names are unique");
    for taken in ["qugan", "xodak", "yaewen"] {
        assert!(!names.iter().any(|n| n == taken), "{taken}");
    }
    let sample = hub.bots[&FIRST_ID].session.character.name.clone();
    drop(hub);
    assert!(name_reserved(&sample) && name_reserved(&sample.to_ascii_uppercase()));
    // Creation refuses a bot's name (reported like a taken name), renaming too.
    let mut db = lobby.db.lock().unwrap();
    characters::ensure_account(&db, "newcomer").unwrap();
    characters::set_nation(&db, "newcomer", 1).unwrap();
    let wanted = characters::Character {
        slot: 0,
        name: sample.clone(),
        race: 2,
        class: 108,
        face: 0,
        hair: 0,
        stats: [60, 150, 255, 50, 50],
    };
    assert_eq!(characters::create(&mut db, "newcomer", &wanted).unwrap(), 3);
    assert!(!name_reserved("SomeoneElseEntirely"));
}

#[test]
fn bots_without_rules_stay_off() {
    let Some((lobby, _)) = world() else {
        return;
    };
    let empty = Connection::open_in_memory().unwrap();
    empty
        .execute_batch("CREATE TABLE world_reference_rules (table_name TEXT NOT NULL, rule_id INTEGER NOT NULL, data TEXT NOT NULL);")
        .unwrap();
    assert!(
        Market::load(&empty, lobby.combat.as_ref().unwrap())
            .unwrap()
            .is_none()
    );
    let broken = Connection::open_in_memory().unwrap();
    broken
        .execute_batch("CREATE TABLE world_reference_rules (table_name TEXT NOT NULL, rule_id INTEGER NOT NULL, data TEXT NOT NULL); INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',1,'{\"kind\":\"spot\",\"zone\":21,\"nation\":1,\"x\":1,\"z\":1}');")
        .unwrap();
    assert!(Market::load(&broken, lobby.combat.as_ref().unwrap()).is_err());
}

#[test]
fn gear_is_stocked_when_the_client_table_has_no_selling_groups() {
    let Some((mut lobby, _)) = world() else {
        return;
    };
    // Some client copies zero column 35 (NPC selling group) for every item.
    lobby.combat.as_mut().unwrap().set_item_column(35, 0);
    let market = Market::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap())
        .unwrap()
        .unwrap();
    assert!(!market.equipment.is_empty());
    assert!(!market.high_plus.is_empty());
}
