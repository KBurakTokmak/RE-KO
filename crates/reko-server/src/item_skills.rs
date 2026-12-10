//! Group-0 item skills beyond potions and buff scrolls: thrown damage items,
//! self-resurrection scrolls and cosmetic fireworks. Teleport scrolls reuse the
//! Type 8 transport in `mage_special`, enemy debuff items the curse path in
//! `priest`.
//!
//! Known 1453 behavior: item skills (ids above 400000) skip the class damage
//! formula, so a Type 3 direct hit subtracts the table's first damage as is
//! (`ExecuteType3`: `GetMagicDamage` only runs below id 400000). Type 5
//! self-resurrection (`RESURRECTION_SELF`) needs a dead caster that still has
//! an unrecovered experience loss, revives in place with zero MP and returns
//! the table's share of that loss (`ExecuteType5`, `CUser::Regene`).
//! Siege shells (Type 3 direct 3/4/5), summoning staffs, pet/guardian summons
//! and size curses have no supported route here; see `docs/re/skills-combat.md`.

use crate::{
    combat, death, lobby::Lobby, monsters, resources, skills, utility, world_entry::Session,
};
use reko_assets::CellValue;
use std::{collections::HashMap, net::SocketAddr};
use tokio::net::TcpStream;

/// Cosmetic Lunar New Year fireworks: area Type 4 rows with no buff category.
const FIREWORKS: [u32; 2] = [490403, 491017];
/// Item skills deliberately left without a route (owner decision).
const NOT_OFFERED: [u32; 2] = [490029, 490404];

/// Whether `spell` (group 0) has a server route in this module or in the
/// Type 8 / curse paths that accept item skills. Evaluated while the catalog
/// loads, from the effect rows.
pub(crate) fn supported(
    spell: &skills::Spell,
    effects: &HashMap<(u8, u32), Vec<CellValue>>,
) -> bool {
    if spell.skill_group != 0 || spell.use_item == 0 {
        return false;
    }
    // Owner decision: Prayer of Earth (near-root) and Madness Scroll (L)
    // (speeds the target up) stay unavailable.
    if NOT_OFFERED.contains(&spell.id) {
        return false;
    }
    let row = |kind: u8| effects.get(&(kind, spell.id));
    match spell.types {
        [8, 0] => {
            matches!(spell.id, 490042 | 490050 | 500022 | 500038 | 500106)
                || crate::mage_special::BIFROST_CHAMBERS
                    .iter()
                    .any(|c| c.0 == spell.id)
        }
        [5, 0] => {
            spell.moral == 1
                && (480002..=480009).contains(&spell.id)
                && row(5).is_some_and(|r| combat::integer(r, 1) == 4)
        }
        [9, 0] => spell.id == 490211 && spell.moral == 1,
        [3, 0] if spell.id >= 400000 => row(3).is_some_and(|r| {
            // Direct 1 = HP, 2 = MP (HP for monsters), 4 = armor wear (acid).
            matches!(combat::integer(r, 2), 1 | 2 | 4)
                && match spell.moral {
                    10 | 13 if combat::integer(r, 2) == 4 => false,
                    7 | 10 | 13 => combat::integer(r, 3) < 0,
                    2 => combat::integer(r, 2) == 1 && combat::integer(r, 3) > 0,
                    _ => false,
                }
        }),
        [4, 0] => {
            FIREWORKS.contains(&spell.id) && spell.moral == 10
                || matches!(spell.moral, 7 | 10)
                    && spell.id >= 400000
                    && row(4)
                        .is_some_and(|r| matches!(combat::integer(r, 1), 1 | 2 | 4 | 5 | 6 | 7))
        }
        _ => false,
    }
}

/// Item skills that may name another player or a ground area, not only the
/// caster (the generic consumable guard otherwise requires a self target).
pub(crate) fn targets_other(spell: &skills::Spell, target: u16) -> bool {
    if !spell.item_use {
        return false;
    }
    match spell.types {
        [8, 0] => matches!(target, u16::MAX) || spell.moral == 3,
        [3, 0] => matches!(spell.moral, 2 | 7 | 10 | 13),
        [4, 0] => matches!(spell.moral, 7 | 10),
        _ => false,
    }
}

/// Dead players may use only the self-resurrection scrolls.
pub(crate) fn usable_while_dead(spell: &skills::Spell) -> bool {
    spell.item_use && spell.types == [5, 0]
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
    payload: &[u8],
) -> Option<Result<(), &'static str>> {
    if !spell.item_use {
        return None;
    }
    match spell.types {
        [3, 0] if spell.moral != 2 => {
            Some(thrown(sock, peer, lobby, account, session, spell, payload).await)
        }
        [5, 0] => Some(resurrect_self(sock, peer, lobby, account, session, spell).await),
        [9, 0] => Some(abyss_eye(sock, peer, lobby, account, session, spell).await),
        [4, 0] if FIREWORKS.contains(&spell.id) => {
            Some(fireworks(sock, peer, lobby, account, session, spell, payload).await)
        }
        _ => None,
    }
}

fn ground(
    session: &Session,
    spell: &skills::Spell,
    payload: &[u8],
) -> Result<crate::movement::Position, &'static str> {
    if u16::from_le_bytes([payload[8], payload[9]]) != u16::MAX {
        return Err("Choose a ground area for this item.");
    }
    crate::mage::center(session.position, spell, payload)
}

async fn fireworks(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
    payload: &[u8],
) -> Result<(), &'static str> {
    ground(session, spell, payload)?;
    let paid = resources::commit(lobby, account, session.character.slot, spell, 1, |_| Ok(()))?;
    resources::sync(sock, peer, lobby, account, session, paid).await;
    let mut effect = payload.to_vec();
    effect[12..14].copy_from_slice(&1u16.to_le_bytes());
    super::send_response(sock, peer, &None, &effect, "ITEM_FIREWORKS").await;
    Ok(())
}

async fn thrown(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
    payload: &[u8],
) -> Result<(), &'static str> {
    let catalog = lobby.skills.as_ref().ok_or("Skill data unavailable.")?;
    let row = catalog
        .effects
        .get(&(3, spell.id))
        .ok_or("Item skill data unavailable.")?;
    let world = lobby
        .monsters
        .as_ref()
        .ok_or("Combat targets unavailable.")?;
    let target = u16::from_le_bytes([payload[8], payload[9]]);
    let magic = monsters::MagicDamage {
        element: combat::integer(row, 6).clamp(0, 6) as u8,
        first: combat::integer(row, 3).unsigned_abs().min(32767) as u16,
        over_time: combat::integer(row, 4).min(0).unsigned_abs().min(32767) as u16,
        duration: combat::integer(row, 5).clamp(0, 255) as u8,
        charisma: 60,
        bonus: 0,
        raw_over_time: true,
        raw_first: true,
    };
    let attack = |position, range| monsters::Attack {
        position,
        range,
        attack: 0,
        percent: 0,
        extra: 0,
        skill: true,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: Some(magic),
    };
    let mana_damage = combat::integer(row, 2) == 2;
    if combat::integer(row, 2) == 4 {
        // Acid Potion: no damage, every worn armor piece of an enemy player
        // loses durability; monsters have none to wear.
        if !crate::pvp::is_player_id(target) {
            return Err("This item only affects enemy players.");
        }
        crate::pvp::validate_target(
            lobby,
            session,
            target,
            session.position,
            f32::from(spell.range),
        )?;
        let alive = lobby
            .social
            .lock()
            .unwrap()
            .players
            .get(&target)
            .is_some_and(|p| p.s.skills.hp > 0);
        if !alive {
            return Err("The target is already dead.");
        }
        let paid = resources::commit(lobby, account, session.character.slot, spell, 1, |_| Ok(()))?;
        resources::sync(sock, peer, lobby, account, session, paid).await;
        crate::pvp::acid_armor(lobby, target, magic.first);
        let mut effect = payload.to_vec();
        effect[12..14].copy_from_slice(&1u16.to_le_bytes());
        super::send_response(sock, peer, &None, &effect, "ITEM_ACID_EFFECT").await;
        return Ok(());
    }
    let nation = session.character.nation();
    let mut paid = None;
    let mut failure = None;
    let mut hits: Vec<(u16, u32)> = Vec::new();
    if spell.moral == 7 {
        if target == u16::MAX {
            return Err("Select a target for this item.");
        }
        if crate::pvp::is_player_id(target) && mana_damage {
            // Direct type 2 (Styx): players lose MP, monsters lose HP.
            let drained = crate::pvp::drain_player_mana(
                lobby,
                session,
                target,
                session.position,
                f32::from(spell.range),
                magic.first,
                || {
                    paid = Some(resources::commit(
                        lobby,
                        account,
                        session.character.slot,
                        spell,
                        1,
                        |_| Ok(()),
                    )?);
                    Ok(())
                },
            );
            match drained {
                Ok(d) => hits.push((target, d)),
                Err(e) => failure = Some(e),
            }
        } else if crate::pvp::is_player_id(target) {
            let hit = crate::pvp::hit_player(
                lobby,
                account,
                session,
                target,
                attack(session.position, f32::from(spell.range)),
                false,
                None,
                || {
                    paid = Some(resources::commit(
                        lobby,
                        account,
                        session.character.slot,
                        spell,
                        1,
                        |_| Ok(()),
                    )?);
                    Ok(())
                },
            );
            match hit {
                Ok(h) => hits.push((target, h.damage)),
                Err(e) => failure = Some(e),
            }
        } else {
            let hit = world.hit_owned_elemental(
                target,
                attack(session.position, f32::from(spell.range)),
                Some(&session.character.name),
                session.combat.elemental,
                || {
                    paid = Some(resources::commit(
                        lobby,
                        account,
                        session.character.slot,
                        spell,
                        1,
                        |_| Ok(()),
                    )?);
                    Ok(())
                },
            );
            match hit {
                Ok(h) => hits.push((target, h.damage)),
                Err(e) => failure = Some(e),
            }
        }
    } else {
        // Area items: Explosive Arrow (ground target, moral 10) and Prayer of
        // Anger (centered on the caster, moral 13). The caster is never hit.
        let center = if spell.moral == 10 {
            ground(session, spell, payload)?
        } else {
            session.position
        };
        let radius = combat::integer(row, 1).max(0) as f32;
        if radius == 0.0 {
            return Err("Invalid item area radius.");
        }
        paid = Some(resources::commit(
            lobby,
            account,
            session.character.slot,
            spell,
            1,
            |_| Ok(()),
        )?);
        for id in world.area_targets(center, radius, nation, session.event_room) {
            if let Ok(hit) = world.hit_owned_elemental(
                id,
                attack(center, (radius - 2.0).max(0.0)),
                Some(&session.character.name),
                session.combat.elemental,
                || Ok(()),
            ) {
                hits.push((id, hit.damage));
            }
        }
        for id in crate::pvp::area_targets(lobby, session, center, radius) {
            if let Ok(hit) = crate::pvp::hit_player(
                lobby,
                account,
                session,
                id,
                attack(center, (radius - 2.0).max(0.0)),
                false,
                None,
                || Ok(()),
            ) {
                hits.push((id, hit.damage));
            }
        }
    }
    if let Some(paid) = paid {
        resources::sync(sock, peer, lobby, account, session, paid).await;
    }
    // A target that changed after payment (for example died meanwhile) still
    // leaves the client's bag in step with the committed payment above.
    if let Some(error) = failure {
        return Err(error);
    }
    let mut effect = payload.to_vec();
    effect[12..14].copy_from_slice(&1u16.to_le_bytes());
    super::send_response(sock, peer, &None, &effect, "ITEM_THROWN_EFFECT").await;
    tracing::info!(%peer,id=spell.id,name=%spell.name,targets=hits.len(),"item skill damage applied");
    Ok(())
}

async fn resurrect_self(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
) -> Result<(), &'static str> {
    let catalog = lobby.skills.as_ref().ok_or("Skill data unavailable.")?;
    let row = catalog
        .effects
        .get(&(5, spell.id))
        .ok_or("Resurrection data unavailable.")?;
    if session.skills.hp != 0 {
        return Err("This scroll can only be used while dead.");
    }
    let percent = combat::integer(row, 2).clamp(0, 100) as u32;
    let now = skills::now_ms();
    let previous_level = session.progress.level;
    let (state, stats, refund, changed) = {
        let db = lobby.db.lock().unwrap();
        let tx = db
            .unchecked_transaction()
            .map_err(|_| "Unable to start resurrection transaction.")?;
        let mut state = skills::load(&tx, account, session.character.slot)
            .map_err(|_| "Unable to load skill resources.")?;
        if state.hp != 0 {
            return Err("This scroll can only be used while dead.");
        }
        if state
            .cooldowns
            .get(&spell.id)
            .is_some_and(|deadline| now < *deadline)
        {
            return Err("This skill is still cooling down.");
        }
        // Known 1453: without a recorded experience loss the scroll does nothing.
        if death::pending(&tx, account, session.character.slot).unwrap_or(0) == 0 {
            return Err("You have no lost experience to recover.");
        }
        let charged = lobby
            .combat
            .as_ref()
            .and_then(|c| c.item(spell.use_item))
            .is_some_and(|(base, _)| combat::integer(base, 10) == 255);
        let changed = if charged {
            crate::inventory::consume_charges(
                &tx,
                account,
                session.character.slot,
                spell.use_item,
                1,
            )
        } else {
            crate::inventory::consume(&tx, account, session.character.slot, spell.use_item, 1)
        }
        .map_err(|_| "You do not have the required consumable items.")?;
        state.cooldowns.insert(spell.id, now + spell.cooldown_ms);
        let refund = death::refund(&tx, lobby, account, session, &mut state, percent)
            .map_err(|_| "Unable to restore lost experience.")?;
        // A refund can level the player up: limits use the adopted progress.
        let mut revived = session.clone();
        if let Some(next) = &refund {
            death::adopt(&mut revived, next);
        }
        crate::travel::clear_zone_effects(&mut state, Some(catalog));
        let stats = utility::effective(&revived, &state, Some(catalog), lobby.combat.as_ref());
        state.set_limits(stats.hp, stats.mp);
        state.hp = state.max_hp;
        state.mana = 0;
        skills::save_in(&tx, account, session.character.slot, &state)
            .map_err(|_| "Unable to save resurrection.")?;
        tx.commit().map_err(|_| "Unable to commit resurrection.")?;
        (state, stats, refund, changed)
    };
    if let Some(next) = &refund {
        death::adopt(session, next);
    }
    session.combat = stats;
    session.pending_cast = None;
    session.merchant = None;
    session.anvil = None;
    session.npc_dialog = None;
    session.sitting = false;
    let mut regene = vec![0x12];
    regene.extend(session.position.x.to_le_bytes());
    regene.extend(session.position.z.to_le_bytes());
    regene.extend(session.position.y.to_le_bytes());
    super::send_response(sock, peer, &None, &regene, "ITEM_RESURRECTION").await;
    if refund.is_some() {
        let packet = death::packet(previous_level != session.progress.level, session);
        super::send_response(sock, peer, &None, &packet, "ITEM_RESURRECTION_XP").await;
    }
    resources::sync(
        sock,
        peer,
        lobby,
        account,
        session,
        resources::Paid { state, changed },
    )
    .await;
    super::send_response(
        sock,
        peer,
        &None,
        &crate::inventory::attributes(&session.combat, 2),
        "ITEM_RESURRECTION_ATTRIBUTES",
    )
    .await;
    for status in 1..=4 {
        super::send_response(
            sock,
            peer,
            &None,
            &[0x5e, 2, status, 0],
            "ITEM_RESURRECTION_STATUS_CLEAR",
        )
        .await;
    }
    for packet in utility::buff_restore_packets(session, skills::now_ms()) {
        super::send_response(sock, peer, &None, &packet, "ITEM_RESURRECTION_BUFFS").await;
    }
    let detect = crate::magic::detection_packet(lobby, session, skills::now_ms());
    super::send_response(sock, peer, &None, &detect, "ITEM_RESURRECTION_DETECT").await;
    let mut effect = skills::effect(spell.id, session.player_id);
    effect[12..14].copy_from_slice(&1u16.to_le_bytes());
    super::send_response(sock, peer, &None, &effect, "ITEM_RESURRECTION_EFFECT").await;
    session.entity_region = None;
    crate::population::refresh(sock, peer, lobby, session).await;
    crate::social::refresh_region(lobby, account, session);
    tracing::info!(%peer,id=spell.id,percent,"self-resurrection scroll used");
    Ok(())
}

/// Abyss Eye: the Type 9 detection state (category 92) of Cat's Eyes, paid with
/// the item, for the table duration and radius.
async fn abyss_eye(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
) -> Result<(), &'static str> {
    let row = lobby
        .skills
        .as_ref()
        .and_then(|c| c.effects.get(&(9, spell.id)))
        .ok_or("Item skill data unavailable.")?;
    let duration = combat::integer(row, 10).max(0) as u64 * 1000;
    let radius = combat::integer(row, 8).clamp(1, 200) as u16;
    let now = skills::now_ms();
    let paid = resources::commit(lobby, account, session.character.slot, spell, 1, |state| {
        if state.buffs.get(&92).is_some_and(|b| now < b.until) {
            return Err("This visibility skill category is already active.");
        }
        state.buffs.insert(
            92,
            skills::Buff {
                skill: spell.id,
                until: now + duration,
            },
        );
        Ok(())
    })?;
    resources::sync(sock, peer, lobby, account, session, paid).await;
    let mut detect = vec![0x42, 1];
    detect.extend(radius.to_le_bytes());
    super::send_response(sock, peer, &None, &detect, "ITEM_STEALTH_DETECT").await;
    super::send_response(
        sock,
        peer,
        &None,
        &skills::effect(spell.id, session.player_id),
        "ITEM_STEALTH_EFFECT",
    )
    .await;
    Ok(())
}

#[cfg(test)]
#[path = "item_skill_tests.rs"]
mod tests;
