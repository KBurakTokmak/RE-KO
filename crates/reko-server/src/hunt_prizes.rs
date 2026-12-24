//! Treasure chests and fragments of natural bots (part of `hunt_bot`).
//!
//! Owner rule: a bot opens the Red, Green and Blue Treasure Chests it gets and
//! breaks its fragments instead of selling them. It does so on a town visit in
//! Moradon, where `[Operator] Moira` and the Chaotic Generator stand, with the
//! draws of the player (`chests`, `chaotic`): a random exchange row of the
//! chest, then one of its prizes by weight. As with the shops, the way to the
//! NPC inside the town is not walked. What comes out is treated as loot: worn
//! if it is better, kept for a stall, or sold.
//!
//! The Red chest is the pay of the Border Defence War (owner rule: its owner
//! breaks or sells it, and other bots buy and break it): a bot that is short of
//! Noah puts it on its stall, and one with plenty buys it there.
use super::natural::NatData;
use super::*;
use crate::chests::CHESTS;
use crate::combat::integer;
use crate::npc_scripts::weighted_slot;
use crate::starter::Item;
use rusqlite::Connection;

/// The town of Moira and the Chaotic Generator.
pub(super) const PRIZE_TOWN: u8 = 21;
/// Bag slots left free while opening.
const SPARE: usize = 2;
/// Fragments that are worth a trip to Moradon (a chest always is).
const TRIP_FRAGMENTS: u32 = 10;
/// The chest the Border Defence War pays.
pub(super) const RED_CHEST: u32 = 379_154_000;
/// A bot with less Noah than this sells its Red chests.
const SELL_BELOW: u32 = 2_000_000;
/// A Red chest on a stall is bought for this share of the Noah at most (percent).
const BUY_PERCENT: u64 = 25;
/// The seven fragments the Chaotic Generator breaks.
const FRAGMENTS: std::ops::RangeInclusive<u32> = 389_160_000..=389_166_000;

/// Whether an item is one of the three treasure chests.
pub(super) fn is_chest(id: u32) -> bool {
    CHESTS.iter().any(|c| c.item == id)
}

/// Whether an item is a fragment.
pub(super) fn is_fragment(id: u32) -> bool {
    FRAGMENTS.contains(&id) && id.is_multiple_of(1000)
}

/// Whether a bot opens the item in Moradon (and sells it only by
/// `NatData::sells_prize`).
pub(super) fn is_prize(id: u32) -> bool {
    is_chest(id) || is_fragment(id)
}

/// Per chest and fragment: the exchange rows, each a list of (prize, weight
/// out of 10000).
#[derive(Default)]
pub(super) struct Prizes(HashMap<u32, Vec<Vec<(u32, u32)>>>);

impl Prizes {
    pub(super) fn load(db: &Connection, catalog: &Catalog) -> Self {
        let mut all = HashMap::new();
        for chest in &CHESTS {
            let rows: Vec<Vec<(u32, u32)>> = (chest.first..chest.first + chest.rows)
                .filter_map(|id| row(db, id, chest.item))
                .collect();
            // (A chest with rows missing would have other odds: left closed.)
            if rows.len() == chest.rows as usize {
                all.insert(chest.item, rows);
            }
        }
        for id in FRAGMENTS.step_by(1000) {
            if let Ok(pool) = crate::chaotic::pool(db, catalog, id) {
                all.insert(id, vec![pool]);
            }
        }
        Self(all)
    }

    /// What opening one gives, by the player's odds.
    fn draw(&self, id: u32, rng: &mut Rng) -> Option<u32> {
        let row = rng.pick(self.0.get(&id)?)?;
        let slot = weighted_slot(row.iter().map(|p| p.1), rng.range(0, 9999) as u32);
        row.get(slot).map(|p| p.0)
    }

    #[cfg(test)]
    pub(super) fn rows_for_test(&self, id: u32) -> &[Vec<(u32, u32)>] {
        self.0.get(&id).map_or(&[], Vec::as_slice)
    }
}

/// The five prizes of an exchange row that takes one `origin`.
fn row(db: &Connection, id: u32, origin: u32) -> Option<Vec<(u32, u32)>> {
    let text: String = db
        .query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='ITEM_EXCHANGE' AND rule_id=?1",
            [id],
            |r| r.get(0),
        )
        .ok()?;
    let data: serde_json::Value = serde_json::from_str(&text).ok()?;
    let number = |key: &str| -> Option<u32> {
        let v = &data[key];
        v.as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| v.as_u64().and_then(|n| n.try_into().ok()))
    };
    if number("nOriginItemNum1")? != origin || number("bRandomFlag")? != 101 {
        return None;
    }
    (1..=5)
        .map(|i| {
            Some((
                number(&format!("nExchangeItemNum{i}"))?,
                number(&format!("nExchangeItemCount{i}"))?,
            ))
        })
        .collect()
}

impl NatData {
    fn free_slots(&self) -> usize {
        self.bag.iter().filter(|i| i.id == 0).count()
    }

    /// Whether it puts the prize on its stall instead of opening it.
    pub(super) fn sells_prize(&self, id: u32) -> bool {
        id == RED_CHEST && self.coins < SELL_BELOW
    }

    /// Whether it buys this Red chest off a stall, to open it.
    pub(super) fn buys_chest(&self, item: &Item, price: u32) -> bool {
        item.id == RED_CHEST
            && !item.sealed()
            && u64::from(price) * 100 <= u64::from(self.coins) * BUY_PERCENT
            && self.free_slots() > SPARE
    }

    /// Takes an event's chest: into the bag, or the inn when that is full.
    pub(super) fn receive_prize(&mut self, catalog: &Catalog, item: Item) -> bool {
        if self.give(catalog, item) {
            return true;
        }
        if self.inn.len() < super::natural::INN_SLOTS {
            self.inn.resize(super::natural::INN_SLOTS, Item::default());
        }
        let Some(slot) = self.inn.iter_mut().find(|i| i.id == 0) else {
            return false;
        };
        *slot = item;
        self.items_dirty = true;
        self.inn_dirty = true;
        true
    }

    /// Whether what it holds is worth a trip to Moradon: a chest or some
    /// fragments, with room in the bag for what comes out.
    pub(super) fn prizes_wait(&self) -> bool {
        let held = self.bag.iter().chain(self.inn.iter());
        let (mut chest, mut fragments) = (false, 0);
        for item in held.filter(|i| !i.sealed() && !self.sells_prize(i.id)) {
            chest |= is_chest(item.id);
            if is_fragment(item.id) {
                fragments += u32::from(item.count);
            }
        }
        self.free_slots() > SPARE && (chest || fragments >= TRIP_FRAGMENTS)
    }

    /// Opens chests and breaks fragments, from the bag and the inn, while the
    /// bag has room. Returns how many.
    pub(super) fn open_prizes(
        &mut self,
        prizes: &Prizes,
        catalog: &Catalog,
        name: &str,
        rng: &mut Rng,
    ) -> usize {
        let mut opened = 0;
        for inn in [false, true] {
            let slots = if inn { self.inn.len() } else { self.bag.len() };
            for slot in 0..slots {
                loop {
                    let held = if inn { self.inn[slot] } else { self.bag[slot] };
                    if !is_prize(held.id)
                        || self.sells_prize(held.id)
                        || held.sealed()
                        || self.free_slots() <= SPARE
                    {
                        break;
                    }
                    let Some(prize) = prizes.draw(held.id, rng) else {
                        break;
                    };
                    let Some((base, Some(ext))) = catalog.item(prize) else {
                        break;
                    };
                    let item = Item {
                        flag: 0,
                        id: prize,
                        count: 1,
                        durability: (integer(base, 19) + integer(ext, 12)).clamp(0, 65535) as u16,
                    };
                    if !self.give(catalog, item) {
                        break;
                    }
                    let source = if inn {
                        self.inn_dirty = true;
                        &mut self.inn[slot]
                    } else {
                        &mut self.bag[slot]
                    };
                    source.count = source.count.saturating_sub(1);
                    if source.count == 0 {
                        *source = Item::default();
                    }
                    self.items_dirty = true;
                    opened += 1;
                    if crate::unique_notice::is_unique(catalog, prize) {
                        self.new_uniques.push((prize, "chest"));
                    }
                    tracing::info!(
                        target: "reko_server::hunt_bot",
                        bot = name,
                        opened = held.id,
                        prize,
                        "natural bot opened a chest or fragment"
                    );
                }
            }
        }
        opened
    }
}

impl Squad {
    /// Queues the chat notice of every unique the bots got since the last look;
    /// it goes out once the bot's items are saved.
    pub(super) fn announce_prizes(&mut self, catalog: &Catalog) {
        for b in &mut self.brains {
            let Some(nat) = b.nat.as_mut().filter(|n| !n.new_uniques.is_empty()) else {
                continue;
            };
            for (id, source) in std::mem::take(&mut nat.new_uniques) {
                self.item_log.push(crate::item_log::Entry {
                    bot: true,
                    zone: b.zone,
                    ..crate::item_log::Entry::unique(&b.name, id, source)
                });
                if let Some(packet) = crate::unique_notice::packet(catalog, &b.name, id) {
                    self.upgrade_notices.push((b.name.clone(), packet));
                    self.urgent = true;
                    b.row_dirty = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::natural::INN_SLOTS;
    use super::*;
    use std::collections::HashSet;

    const GREEN: u32 = 379_155_000;
    const FRAGMENT: u32 = 389_160_000;

    /// The shipped exchange rows.
    fn setup() -> Option<(crate::lobby::Lobby, Prizes)> {
        let (lobby, _) = crate::world_service_tests::setup()?;
        let text = std::fs::read_to_string("../../data/world-template.json").unwrap();
        let template: serde_json::Value = serde_json::from_str(&text).unwrap();
        let prizes = {
            let mut db = lobby.db.lock().unwrap();
            let tx = db.transaction().unwrap();
            for row in template["payload"]["tables"]["world_reference_rules"]["rows"]
                .as_array()
                .unwrap()
            {
                if row[0].as_str() == Some("ITEM_EXCHANGE") {
                    tx.execute(
                        "INSERT OR REPLACE INTO world_reference_rules VALUES('ITEM_EXCHANGE',?1,?2)",
                        rusqlite::params![row[1].as_i64(), row[2].as_str()],
                    )
                    .unwrap();
                }
            }
            tx.commit().unwrap();
            Prizes::load(&db, lobby.combat.as_ref()?)
        };
        Some((lobby, prizes))
    }

    fn item(id: u32, count: u16) -> Item {
        Item {
            id,
            count,
            durability: 1,
            flag: 0,
        }
    }

    #[test]
    fn every_chest_and_fragment_has_its_prizes_and_all_are_items_of_the_client() {
        let Some((lobby, prizes)) = setup() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        for id in CHESTS.iter().map(|c| c.item).chain(FRAGMENTS.step_by(1000)) {
            assert!(is_prize(id));
            let rows = prizes.rows_for_test(id);
            assert_eq!(rows.len(), if is_chest(id) { 20 } else { 1 }, "{id}");
            for &(prize, weight) in rows.iter().flatten() {
                assert!(
                    weight == 0 || matches!(catalog.item(prize), Some((_, Some(_)))),
                    "{id} gives {prize}"
                );
            }
        }
        assert!(!is_prize(389_167_000) && !is_prize(389_160_001) && !is_prize(379_106_000));
        // The odds are the player's: a Green chest gives a unique in 5 %.
        let mut rng = Rng::new(7);
        let last: HashSet<u32> = prizes.rows_for_test(GREEN).iter().map(|r| r[4].0).collect();
        let hits = (0..40_000)
            .filter(|_| last.contains(&prizes.draw(GREEN, &mut rng).unwrap()))
            .count();
        assert!((1_600..2_200).contains(&hits), "{hits}");
    }

    #[test]
    fn a_bot_opens_what_the_bag_has_room_for_and_never_sells_a_chest_or_fragment() {
        let Some((lobby, prizes)) = setup() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let mut nat = NatData {
            inn: vec![Item::default(); INN_SLOTS],
            ..Default::default()
        };
        nat.inn[3] = item(GREEN, 1);
        assert!(nat.prizes_wait(), "a chest in the inn is worth a trip");
        nat.bag[0] = item(FRAGMENT, 40);
        let character = Character {
            slot: 0,
            name: "Test".into(),
            race: 1,
            class: 106,
            face: 0,
            hair: 0,
            stats: [255, 60, 60, 60, 60],
        };
        nat.dispose(None, catalog, &character, 60);
        let held = |nat: &NatData, id: u32| nat.held_for_test(id);
        assert_eq!(held(&nat, FRAGMENT), 40, "fragments are not sold");
        assert_eq!(held(&nat, GREEN), 1);
        let mut rng = Rng::new(3);
        let opened = nat.open_prizes(&prizes, catalog, "Test", &mut rng);
        assert!(opened > 0);
        assert!(nat.free_slots() >= SPARE);
        assert_eq!(
            held(&nat, FRAGMENT) + held(&nat, GREEN) + opened as u32,
            41,
            "each opening takes one"
        );
        // Bagful after bagful, all are opened.
        for _ in 0..41 {
            nat.bag = Default::default();
            nat.open_prizes(&prizes, catalog, "Test", &mut rng);
        }
        assert_eq!(held(&nat, FRAGMENT) + held(&nat, GREEN), 0);
        assert!(
            nat.new_uniques
                .iter()
                .all(|&(id, _)| crate::unique_notice::is_unique(catalog, id))
        );
        assert!(!nat.prizes_wait());
        nat.bag = Default::default();
        nat.bag[0] = item(FRAGMENT, 9);
        assert!(!nat.prizes_wait(), "a few fragments wait for the next trip");
        nat.bag = [item(130_410_001, 1); 28];
        nat.inn[0] = item(GREEN, 1);
        assert!(!nat.prizes_wait(), "no room for what comes out");
        assert_eq!(nat.open_prizes(&prizes, catalog, "Test", &mut rng), 0);
        // A Red chest is sold by a bot short of Noah and opened by any other.
        nat.bag = Default::default();
        nat.inn = vec![Item::default(); INN_SLOTS];
        nat.coins = SELL_BELOW - 1;
        assert!(nat.receive_prize(catalog, item(RED_CHEST, 1)));
        assert!(!nat.prizes_wait());
        nat.dispose(None, catalog, &character, 60);
        assert_eq!(nat.open_prizes(&prizes, catalog, "Test", &mut rng), 0);
        assert_eq!(held(&nat, RED_CHEST), 1, "kept for the stall");
        nat.coins = SELL_BELOW;
        assert!(nat.prizes_wait());
        assert_eq!(nat.open_prizes(&prizes, catalog, "Test", &mut rng), 1);
        assert_eq!(held(&nat, RED_CHEST), 0);
        // With a full bag it goes into the inn.
        nat.bag = [item(130_410_001, 1); 28];
        assert!(nat.receive_prize(catalog, item(RED_CHEST, 1)));
        assert_eq!(held(&nat, RED_CHEST), 1);
    }
}
