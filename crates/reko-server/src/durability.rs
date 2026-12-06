//! Authoritative equipment wear and repair.

use crate::{
    combat, inventory, lobby::Lobby, resources, skills, starter, utility, world_entry::Session,
};
use rusqlite::params;
use std::net::SocketAddr;
use tokio::net::TcpStream;

/// Committed wear: the updated equipment, the owner's native `0x38` packets
/// and the slots whose damaged look changed for other players.
pub(crate) struct Worn {
    pub gear: [starter::Item; 14],
    pub packets: Vec<Vec<u8>>,
    pub looks: Vec<u8>,
}

/// Weapon slots worn by the attacker's hits.
const WEAPONS: [usize; 2] = [6, 8];
/// Armour worn on defence in known 1453 behavior: helmet, pauldron, pads,
/// gauntlets and boots (not shields or accessories).
const ARMOUR: [usize; 5] = [1, 4, 10, 12, 13];
/// Slots other players render: the armour above plus both hands.
const VISIBLE: [usize; 7] = [1, 4, 6, 8, 10, 12, 13];

/// Maximum durability of `item_id` (base plus extension), as the native
/// client and repair use it.
pub(crate) fn maximum(catalog: &combat::Catalog, item_id: u32) -> Option<u16> {
    let (base, extension) = catalog.item(item_id)?;
    let total = combat::integer(base, 19) + extension.map_or(0, |e| combat::integer(e, 12));
    u16::try_from(total).ok().filter(|&m| m > 0)
}

/// Native client damaged-look tier: `durability * 100 / maximum` (integer)
/// at or below 30 draws hard dust (2), at or below 70 soft dust (1), above
/// 70 the normal look (0).
pub(crate) fn look_tier(durability: u16, maximum: u16) -> u8 {
    match u32::from(durability) * 100 / u32::from(maximum.max(1)) {
        0..=30 => 2,
        31..=70 => 1,
        _ => 0,
    }
}

/// Visible slots holding the same item before and after whose damaged-look
/// tier changed, so other players must be sent a look change.
pub(crate) fn look_changes(
    catalog: &combat::Catalog,
    before: &[starter::Item; 14],
    after: &[starter::Item; 14],
) -> Vec<u8> {
    VISIBLE
        .into_iter()
        .filter(|&pos| {
            let (old, new) = (before[pos], after[pos]);
            old.id != 0
                && old.id == new.id
                && old.durability != new.durability
                && maximum(catalog, new.id).is_some_and(|max| {
                    look_tier(old.durability, max) != look_tier(new.durability, max)
                })
        })
        .map(|pos| pos as u8)
        .collect()
}

/// Sends `WIZ_USERLOOK_CHANGE` for each changed slot to the players who can
/// see `player_id`; the native client ignores its own id, so the owner is
/// excluded like known 1453 behavior's region send.
pub(crate) fn broadcast_looks(
    hub: &mut crate::social::Hub,
    player_id: u16,
    gear: &[starter::Item; 14],
    looks: &[u8],
) {
    for &slot in looks {
        let item = gear[usize::from(slot)];
        let packet = crate::pvp::user_look_change(player_id, slot, item.id, item.durability);
        hub.broadcast_visual(player_id, None, None, &packet);
    }
}

/// Wears `positions` by floor(sqrt(damage / 10)) inside the caller's
/// transaction; broken (0) items and items flagged non-wearing are skipped.
/// Returns the equipment and native `0x38` packets, or `None` if nothing wore.
fn wear_in(
    db: &rusqlite::Connection,
    account: &str,
    slot: u8,
    catalog: &combat::Catalog,
    damage: u16,
    positions: &[usize],
) -> anyhow::Result<Option<Worn>> {
    let amount = (f64::from(damage) / 10.0).sqrt() as u16;
    if amount == 0 {
        return Ok(None);
    }
    let before = starter::equipment(db, account, slot)?;
    let mut gear = before;
    let mut packets = Vec::new();
    for &pos in positions {
        let item = &mut gear[pos];
        if item.id == 0 || item.durability == 0 {
            continue;
        }
        let (row, _) = catalog
            .item(item.id)
            .ok_or_else(|| anyhow::anyhow!("unknown worn item"))?;
        if combat::integer(row, 12) == 2 {
            continue;
        }
        item.durability = item.durability.saturating_sub(amount);
        let updated = db.execute("UPDATE character_equipment SET durability=?4 WHERE account=?1 AND slot=?2 AND equipment_slot=?3 AND item_id=?5",
            params![account, slot, pos, item.durability, item.id])?;
        anyhow::ensure!(updated == 1, "missing worn item");
        let mut p = vec![0x38, pos as u8];
        p.extend(item.durability.to_le_bytes());
        packets.push(p);
    }
    let looks = look_changes(catalog, &before, &gear);
    Ok((!packets.is_empty()).then_some(Worn {
        gear,
        packets,
        looks,
    }))
}

fn wear(
    db: &rusqlite::Connection,
    account: &str,
    slot: u8,
    catalog: &combat::Catalog,
    damage: u16,
) -> anyhow::Result<Worn> {
    let tx = db.unchecked_transaction()?;
    let worn = wear_in(&tx, account, slot, catalog, damage, &WEAPONS)?;
    tx.commit()?;
    Ok(match worn {
        Some(worn) => worn,
        None => Worn {
            gear: starter::equipment(db, account, slot)?,
            packets: Vec::new(),
            looks: Vec::new(),
        },
    })
}

/// Defence wear of a victim, inside the transaction that saves the hit.
pub(crate) fn defence_in(
    db: &rusqlite::Connection,
    account: &str,
    slot: u8,
    catalog: &combat::Catalog,
    damage: u16,
) -> anyhow::Result<Option<Worn>> {
    wear_in(db, account, slot, catalog, damage, &ARMOUR)
}

/// Applies committed wear to the live session: durability packets, look
/// changes for nearby players, and the attribute refresh only when an item
/// broke and the stats changed.
pub(crate) async fn apply_wear(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    session: &mut Session,
    worn: Worn,
) {
    let Some(catalog) = lobby.combat.as_ref() else {
        return;
    };
    let Worn {
        gear,
        packets,
        looks,
    } = worn;
    let before = (session.combat.attack, session.combat.defence);
    session.equipment = gear;
    if !looks.is_empty() {
        broadcast_looks(
            &mut lobby.social.lock().unwrap(),
            session.player_id,
            &gear,
            &looks,
        );
    }
    for p in packets {
        super::send_response(sock, peer, &None, &p, "ITEM_DURABILITY").await;
    }
    refresh(session, catalog, lobby.skills.as_ref());
    if before != (session.combat.attack, session.combat.defence) {
        attributes(sock, peer, session).await;
    }
}

pub(crate) async fn attack(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    damage: u16,
) {
    let Some(catalog) = lobby.combat.as_ref() else {
        return;
    };
    let result = wear(
        &lobby.db.lock().unwrap(),
        account,
        session.character.slot,
        catalog,
        damage,
    );
    match result {
        Ok(worn) => apply_wear(sock, peer, lobby, session, worn).await,
        Err(error) => tracing::error!(%peer,%error,"weapon wear persistence failed"),
    }
}

pub(crate) async fn hammer(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
) -> Option<Result<(), &'static str>> {
    let effect = lobby.skills.as_ref()?.effects.get(&(3, spell.id))?;
    if spell.types != [3, 0]
        || spell.skill_group != 0
        || spell.use_item == 0
        || combat::integer(effect, 2) != 4
        || combat::integer(effect, 3) <= 0
    {
        return None;
    }
    let Some(catalog) = lobby.combat.as_ref() else {
        return Some(Err("The repair item catalog is unavailable."));
    };
    let result = (|| {
        let db = lobby.db.lock().unwrap();
        let tx = db
            .unchecked_transaction()
            .map_err(|_| "Unable to start repair.")?;
        let slot = session.character.slot;
        let paid = resources::commit_in(&tx, account, slot, spell, 1, Some(catalog), |_| Ok(()))?;
        let mut gear =
            starter::equipment(&tx, account, slot).map_err(|_| "Unable to load equipped items.")?;
        let before = gear;
        let mut repaired = Vec::new();
        for (position, item) in gear.iter_mut().enumerate() {
            let Some((base, Some(extension))) = catalog.item(item.id) else {
                continue;
            };
            if combat::integer(base, 10) == 255 {
                continue;
            }
            let maximum = u16::try_from(combat::integer(base, 19) + combat::integer(extension, 12))
                .map_err(|_| "Invalid maximum durability.")?;
            if maximum <= 1 || item.durability >= maximum {
                continue;
            }
            let updated = tx.execute(
                "UPDATE character_equipment SET durability=?4 WHERE account=?1 AND slot=?2 AND equipment_slot=?3 AND item_id=?5",
                params![account, slot, position, maximum, item.id],
            ).map_err(|_| "Unable to save repaired equipment.")?;
            if updated != 1 {
                return Err("An equipped item changed during repair.");
            }
            item.durability = maximum;
            repaired.push((position as u8, maximum));
        }
        tx.commit()
            .map_err(|_| "Unable to commit Magic Hammer repair.")?;
        let looks = look_changes(catalog, &before, &gear);
        Ok((paid, gear, repaired, looks))
    })();
    let (paid, gear, repaired, looks) = match result {
        Ok(result) => result,
        Err(reason) => return Some(Err(reason)),
    };
    session.equipment = gear;
    // Known 1453 Magic Hammer repair restores the normal look for others.
    broadcast_looks(
        &mut lobby.social.lock().unwrap(),
        session.player_id,
        &gear,
        &looks,
    );
    resources::sync(sock, peer, lobby, account, session, paid).await;
    for (position, maximum) in repaired {
        let mut packet = vec![0x38, position];
        packet.extend(maximum.to_le_bytes());
        super::send_response(sock, peer, &None, &packet, "ITEM_DURABILITY").await;
    }
    refresh(session, catalog, lobby.skills.as_ref());
    attributes(sock, peer, session).await;
    super::send_response(
        sock,
        peer,
        &None,
        &skills::effect(spell.id, session.player_id),
        "MAGIC_HAMMER",
    )
    .await;
    Some(Ok(()))
}

pub(crate) fn refresh(
    session: &mut Session,
    catalog: &combat::Catalog,
    skills: Option<&crate::skills::Catalog>,
) {
    if let Ok(mut base) =
        catalog.calculate(&session.character, &session.progress, &session.equipment)
    {
        base.weight = base
            .weight
            .saturating_add(catalog.bag_weight(&session.inventory));
        session.base_combat = base;
        utility::refresh(session, skills, Some(catalog));
    }
}

pub(crate) async fn attributes(sock: &mut TcpStream, peer: SocketAddr, session: &Session) {
    super::send_response(
        sock,
        peer,
        &None,
        &inventory::attributes(&session.combat, 2),
        "DURABILITY_ATTRIBUTES",
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wear_survives_reload_clamps_and_ignores_shields_and_small_damage() {
        let game = reko_common::game_dir();
        let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let catalog = combat::Catalog::load(&game, rules).unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::characters::initialize(&db).unwrap();
        crate::characters::ensure_account(&db, "test").unwrap();
        crate::characters::set_nation(&db, "test", 1).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES ('test',0,'WearTest',2,108,0,0,?1)",
            [[60u8, 60, 70, 50, 50].as_slice()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('test',0,6,110110001,3)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('test',0,8,170150001,100)",
            [],
        )
        .unwrap();
        assert!(
            wear(&db, "test", 0, &catalog, 9)
                .unwrap()
                .packets
                .is_empty()
        );
        let Worn { gear, packets, .. } = wear(&db, "test", 0, &catalog, 100).unwrap();
        assert_eq!(gear[6].durability, 0);
        assert_eq!(gear[8].durability, 100);
        assert_eq!(packets, vec![vec![0x38, 6, 0, 0]]);
        assert_eq!(starter::equipment(&db, "test", 0).unwrap(), gear);
        assert!(
            wear(&db, "test", 0, &catalog, 100)
                .unwrap()
                .packets
                .is_empty()
        );
    }

    #[test]
    fn defence_wears_only_armour_persists_and_broken_armour_lowers_defence() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        {
            let db = lobby.db.lock().unwrap();
            // Cap, pauldron, pads, gauntlets (broken), boots, weapon and shield.
            for (pos, id, durability) in [
                (1, 201003001, 4000),
                (4, 201001001, 2),
                (10, 201002001, 4000),
                (12, 201004001, 0),
                (13, 201005001, 4000),
                (6, 110110001, 3000),
                (8, 170150001, 3000),
            ] {
                db.execute(
                    "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('test',0,?1,?2,?3)",
                    params![pos, id, durability],
                )
                .unwrap();
            }
            s.equipment = starter::equipment(&db, "test", 0).unwrap();
        }
        refresh(&mut s, catalog, None);
        let defence = s.combat.defence;
        let db = lobby.db.lock().unwrap();
        // Hits under 10 damage wear nothing (floor(sqrt(damage / 10)) == 0).
        assert!(defence_in(&db, "test", 0, catalog, 9).unwrap().is_none());
        let Worn { gear, packets, .. } = defence_in(&db, "test", 0, catalog, 100).unwrap().unwrap();
        assert_eq!(
            [1, 4, 10, 12, 13, 6, 8].map(|p| gear[p].durability),
            [3997, 0, 3997, 0, 3997, 3000, 3000]
        );
        // Native 0x38 per worn slot; the already broken gauntlets are skipped.
        assert_eq!(
            packets,
            vec![
                vec![0x38, 1, 0x9d, 0x0f],
                vec![0x38, 4, 0, 0],
                vec![0x38, 10, 0x9d, 0x0f],
                vec![0x38, 13, 0x9d, 0x0f]
            ]
        );
        // Persisted (relog reloads the same durabilities).
        assert_eq!(starter::equipment(&db, "test", 0).unwrap(), gear);
        drop(db);
        s.equipment = gear;
        refresh(&mut s, catalog, None);
        assert!(s.combat.defence < defence, "broken pauldron lowers defence");
    }

    #[test]
    fn look_tier_matches_native_client_thresholds() {
        // durability * 100 / maximum: >70 normal, 31..=70 soft, <=30 hard.
        assert_eq!(look_tier(1000, 1000), 0);
        assert_eq!(look_tier(710, 1000), 0);
        assert_eq!(look_tier(709, 1000), 1);
        assert_eq!(look_tier(700, 1000), 1);
        assert_eq!(look_tier(310, 1000), 1);
        assert_eq!(look_tier(309, 1000), 2);
        assert_eq!(look_tier(0, 1000), 2);
    }

    #[test]
    fn armour_wear_reports_look_changes_only_when_crossing_thresholds() {
        let Some((lobby, _)) = crate::world_service_tests::setup() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        let (cap, boots) = (201003001, 201005001);
        let max = maximum(catalog, cap).unwrap();
        let boots_max = maximum(catalog, boots).unwrap();
        // The lowest durability still drawn normally; one more point of wear
        // switches to the soft-dust look.
        let normal = (u32::from(max) * 71).div_ceil(100) as u16;
        let db = lobby.db.lock().unwrap();
        for (pos, id, durability) in [(1, cap, normal), (13, boots, boots_max)] {
            db.execute(
                "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('test',0,?1,?2,?3)",
                params![pos, id, durability],
            )
            .unwrap();
        }
        // floor(sqrt(10 / 10)) == 1 point of wear on every armour piece.
        let worn = defence_in(&db, "test", 0, catalog, 10).unwrap().unwrap();
        assert_eq!(worn.gear[1].durability, normal - 1);
        assert_eq!(worn.gear[13].durability, boots_max - 1);
        assert_eq!(worn.looks, vec![1], "only the cap crossed 71% -> 70%");
        // Staying inside the soft tier sends no further look change.
        let again = defence_in(&db, "test", 0, catalog, 10).unwrap().unwrap();
        assert!(again.looks.is_empty());
        // Crossing 31% -> 30% switches to the hard-dust look.
        let soft = (u32::from(max) * 31).div_ceil(100) as u16;
        db.execute(
            "UPDATE character_equipment SET durability=?1 WHERE equipment_slot=1",
            [soft],
        )
        .unwrap();
        let hard = defence_in(&db, "test", 0, catalog, 10).unwrap().unwrap();
        assert_eq!(look_tier(hard.gear[1].durability, max), 2);
        assert_eq!(hard.looks, vec![1]);
        // Repair to maximum restores the normal look; unchanged slots stay quiet.
        let mut repaired = hard.gear;
        repaired[1].durability = max;
        assert_eq!(look_changes(catalog, &hard.gear, &repaired), vec![1]);
        assert!(look_changes(catalog, &repaired, &repaired).is_empty());
    }
}
