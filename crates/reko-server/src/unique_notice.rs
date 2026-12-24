//! Global chat notice for a unique item (owner rule): when a player or a bot
//! gets one from a monster, a treasure chest or a fragment, everybody online
//! reads who got what. Items that change hands (trades, stalls, the inn) and
//! quest rewards are not announced.
use crate::combat::{Catalog, integer};
use crate::lobby::Lobby;
use crate::starter::Item;

/// The item grades (extension column 7) of a unique and a reverse unique.
const GRADES: [i32; 2] = [4, 12];

/// Whether the client shows the item as a unique. The weapons named after their
/// owner ("Dagger of <selfname>") share the grade but are no uniques.
pub(crate) fn is_unique(catalog: &Catalog, id: u32) -> bool {
    matches!(catalog.item(id), Some((_, Some(ext))) if GRADES.contains(&integer(ext, 7))
        && !matches!(ext.get(1), Some(reko_assets::CellValue::String(n)) if n.contains("<selfname>")))
}

/// The notice of a unique item, `None` for any other item.
pub(crate) fn packet(catalog: &Catalog, name: &str, id: u32) -> Option<Vec<u8>> {
    if !is_unique(catalog, id) {
        return None;
    }
    let item = crate::upgrading::item_name(catalog, id, name)?;
    let message = format!("{name} has obtained the unique item {item}!");
    Some(crate::upgrading::upgrade_notice_packet(&message, true))
}

/// Tells everybody online that a player got an item, if it is a unique, and
/// logs it. The caller holds neither the database nor the social lock.
pub(crate) fn announce(lobby: &Lobby, (name, zone): (&str, u8), id: u32, source: &str) {
    let packet = lobby
        .combat
        .as_ref()
        .and_then(|catalog| packet(catalog, name, id));
    if let Some(packet) = packet {
        crate::event_runtime::send_where(lobby, &packet, |_| true);
        crate::item_log::record(
            lobby,
            crate::item_log::Entry {
                zone,
                ..crate::item_log::Entry::unique(name, id, source)
            },
        );
    }
}

/// Announces the uniques a bag holds more of than before (a chest, a fragment).
pub(crate) fn announce_gained(lobby: &Lobby, who: (&str, u8), before: &[Item], after: &[Item]) {
    let count = |bag: &[Item], id: u32| bag.iter().filter(|i| i.id == id).count();
    let mut seen = Vec::new();
    for item in after.iter().filter(|i| i.id != 0) {
        if !seen.contains(&item.id) && count(after, item.id) > count(before, item.id) {
            seen.push(item.id);
            announce(lobby, who, item.id, "chest");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unique_is_announced_once_by_its_full_name_and_nothing_else_is() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.player_id = 1;
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.synchronize("test", &s);
            hub.take_queue(1);
        }
        let queue = || lobby.social.lock().unwrap().take_queue(1);
        let item = |id| Item {
            id,
            count: 1,
            durability: 1,
            flag: 0,
        };
        for (id, name) in [(330_310_014, "Kekuri Ring"), (155_550_255, "Scorpion Side")] {
            announce_gained(&lobby, ("Finder", 21), &[], &[item(id)]);
            let text = format!("Finder has obtained the unique item {name}!");
            let expected = crate::operator_chat::notice(text.as_bytes());
            assert_eq!(queue().iter().filter(|p| **p == expected).count(), 1);
            // Already held: moving the bag about announces nothing.
            announce_gained(&lobby, ("Finder", 21), &[item(id)], &[item(0), item(id)]);
            assert!(queue().is_empty());
        }
        for id in [130_410_001, 379_155_000, 389_014_000] {
            announce_gained(&lobby, ("Finder", 21), &[], &[item(id)]);
            assert!(queue().is_empty(), "{id}");
        }
    }
}
