//! Validated skill phases and physical effects against training targets.

use crate::{
    chat, combat, lobby::Lobby, monsters, resources, skills, utility, world_entry::Session,
};
use std::net::SocketAddr;
use tokio::net::TcpStream;

#[derive(Clone)]
pub(crate) struct Cast {
    pub skill: u32,
    pub target: u16,
    pub expires_at: u64,
}

impl Cast {
    pub(crate) fn matches(&self, skill: u32, target: u16, now: u64) -> bool {
        self.skill == skill && self.target == target && now <= self.expires_at
    }
}

pub(crate) fn visibility(lobby: &Lobby, session: &Session, invisible: bool) {
    let mut packet = vec![0x29];
    packet.extend(session.player_id.to_le_bytes());
    packet.push(7);
    packet.extend(u32::from(invisible).to_le_bytes());
    if let Some(world) = lobby.monsters.as_ref() {
        let _ = world.events.send(monsters::Event {
            personal_hp: Vec::new(),
            zone: session.position.zone,
            packet,
        });
    }
}

/// Known 1453 `WIZ_STEALTH`: tells the client the radius within which it sees
/// stealthed enemies (Cat's / Lupine Eyes), or `[0x42, 0, 0, 0]` when none is
/// active. Sent on world entry, zone change and respawn (`InitializeStealth`),
/// because detection is client-side state that those transitions must reset.
pub(crate) fn detection_packet(lobby: &Lobby, session: &Session, now: u64) -> Vec<u8> {
    let Some(buff) = session.skills.buffs.get(&92).filter(|b| now < b.until) else {
        return vec![0x42, 0, 0, 0];
    };
    let radius = lobby
        .skills
        .as_ref()
        .and_then(|c| c.effects.get(&(9, buff.skill)))
        .map_or(25, |r| combat::integer(r, 8))
        .clamp(1, 200) as u16;
    let mut packet = vec![0x42, 1];
    packet.extend(radius.to_le_bytes());
    packet
}

pub(crate) fn remove_stealth(
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    movement: bool,
) -> rusqlite::Result<bool> {
    let Some(buff) = session.skills.buffs.get(&91) else {
        return Ok(false);
    };
    if movement
        && !lobby
            .skills
            .as_ref()
            .and_then(|c| c.effects.get(&(9, buff.skill)))
            .is_some_and(|row| combat::integer(row, 7) == 1)
    {
        return Ok(false);
    }
    let db = lobby.db.lock().unwrap();
    let mut next = skills::load(&db, account, session.character.slot)?;
    next.buffs.remove(&91);
    skills::save(&db, account, session.character.slot, &next)?;
    session.skills = next;
    visibility(lobby, session, false);
    Ok(true)
}

pub(crate) async fn refused(
    sock: &mut TcpStream,
    peer: SocketAddr,
    session: &Session,
    id: u32,
    reason: &str,
) {
    let mut failure = skills::effect(id, session.player_id);
    failure[1] = 4;
    failure[10..].fill(0);
    super::send_response(sock, peer, &None, &failure, "SKILL_FAILED").await;
    let notice = chat::packet(
        7,
        session.character.nation(),
        u16::MAX,
        "",
        reason.as_bytes(),
    );
    super::send_response(sock, peer, &None, &notice, "SKILL_NOTICE").await;
    tracing::info!(%peer,id,reason,"skill refused");
}

/// Lag allowance of known 1453 `isInAttackRange` for melee and magic skills.
const SKILL_BASE_REACH: f32 = 15.0;

/// Reach of a targeted type 1 (melee) or type 3 (magic) attack skill on the
/// generic skill path, shaped like known 1453 `isInAttackRange`: 15 m plus the
/// skill range, or when the skill has none the weapon reach (type 1) or
/// another 15 m (type 3); type 1 adds the weapon reach once more. `weapon` is
/// RE-KO's reach in metres (1453 adds the raw item range, 5-10 for daggers),
/// so the result stays tighter than 1453. Rogue melee skills have range 0;
/// this lets moving characters land them although the server's view of both
/// positions lags the client (owner request; the client checks its own reach
/// before sending). Monster and player checks add body size or slack on top.
pub(crate) fn skill_reach(kind: u8, range: u16, weapon: f32) -> f32 {
    let weapon = if kind == 1 { weapon } else { 0.0 };
    let base = if range > 0 {
        f32::from(range)
    } else if kind == 1 {
        weapon
    } else {
        SKILL_BASE_REACH
    };
    SKILL_BASE_REACH + base + weapon
}

/// Known 1453 Binding/Provoke table damage (`MAGIC_TYPE7.shDamage`), applied raw.
pub(crate) fn provoke_damage(position: crate::movement::Position, range: f32) -> monsters::Attack {
    monsters::Attack {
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
        magic: Some(monsters::MagicDamage {
            element: 0,
            first: 10,
            over_time: 0,
            duration: 0,
            charisma: 60,
            bonus: 0,
            raw_over_time: false,
            raw_first: true,
        }),
    }
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    payload: &[u8],
    lobby: &Lobby,
    account: Option<&str>,
    session: Option<&mut Session>,
) -> bool {
    let (Some(session), Some(account), Some(catalog)) = (
        session.filter(|s| s.entered),
        account,
        lobby.skills.as_ref(),
    ) else {
        return false;
    };
    if payload.len() != 22 {
        return false;
    }
    if crate::transformation::handle(sock, peer, lobby, account, session, payload).await {
        return true;
    }
    let mut id = u32::from_le_bytes(payload[2..6].try_into().unwrap());
    let mut recovered;
    let caster = u16::from_le_bytes([payload[6], payload[7]]);
    // The native client echoes monster casts back with the monster as caster
    // (Open-KO style). The server already resolved the spell; ignore silently.
    if !crate::pvp::is_player_id(caster) {
        return true;
    }
    let payload = if id == 0 && matches!(payload[1], 3 | 4) {
        // Nearby clients may report a visible projectile fired by another player.
        if caster != session.player_id {
            return true;
        }
        let Some(resolved) = crate::archery::resolve(lobby, session, payload) else {
            return true;
        };
        id = resolved;
        recovered = payload.to_vec();
        recovered[2..6].copy_from_slice(&id.to_le_bytes());
        &recovered[..]
    } else {
        payload
    };
    let Some(spell) = catalog.spells.get(&id) else {
        return false;
    };
    let target = u16::from_le_bytes([payload[8], payload[9]]);
    let now = skills::now_ms();
    if payload[1] == 4 && caster == session.player_id && matches!(id, 108780 | 208780) {
        let reason = i16::from_le_bytes([payload[16], payload[17]]);
        // The client sends -101 to remove the projectile after a successful impact.
        // A -100 casting cancellation can only discard a pending copy of this spell.
        if reason == -100
            && session
                .pending_cast
                .as_ref()
                .is_some_and(|pending| pending.skill == id)
        {
            session.pending_cast = None;
            session.magic_projectiles.remove(&id);
        }
        return true;
    }
    if payload[1] == 6 && target == caster && caster == session.player_id {
        if spell.types.contains(&4) && matches!(spell.moral, 7 | 10 | 12) {
            refused(
                sock,
                peer,
                session,
                id,
                "Hostile effects require a cure or must expire; they cannot be cancelled.",
            )
            .await;
            return true;
        }
        let category = session
            .skills
            .buffs
            .iter()
            .find(|(_, buff)| buff.skill == id)
            .map(|(kind, _)| *kind);
        if let Some(category) = category {
            let result = {
                let db = lobby.db.lock().unwrap();
                skills::load(&db, account, session.character.slot).and_then(|mut next| {
                    next.buffs.remove(&category);
                    if matches!(category, 1 | 7) {
                        let stats = utility::effective(
                            session,
                            &next,
                            Some(catalog),
                            lobby.combat.as_ref(),
                        );
                        next.set_limits(stats.hp, stats.mp);
                    }
                    skills::save(&db, account, session.character.slot, &next)?;
                    Ok(next)
                })
            };
            if let Ok(next) = result {
                session.skills = next;
                utility::refresh(session, Some(catalog), lobby.combat.as_ref());
                if category == 91 {
                    visibility(lobby, session, false);
                }
                if category == 92 {
                    super::send_response(sock, peer, &None, &[0x42, 0, 0, 0], "STEALTH_DETECT_END")
                        .await;
                }
                super::send_response(sock, peer, &None, &[0x31, 5, category], "BUFF_CANCELLED")
                    .await;
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &crate::inventory::attributes(&session.combat, 2),
                    "BUFF_ATTRIBUTES",
                )
                .await;
            }
        }
        return true;
    }
    let failure = if caster != session.player_id {
        Some("Skill caster does not match this session.")
    } else if !spell.learned_by(
        session.character.class,
        session.progress.level,
        &session.progress.points,
    ) {
        Some("This skill's class or learning requirements are not met.")
    } else if session.skills.hp == 0 && !crate::item_skills::usable_while_dead(spell) {
        Some("You cannot use skills while dead.")
    } else if spell.skill_group == 0
        && !lobby
            .combat
            .as_ref()
            .is_some_and(|items| items.usable_item_skill(spell, session.progress.level))
    {
        Some("This item does not provide the requested usable skill.")
    } else if spell.skill_group == 0
        && target != caster
        && !(target == u16::MAX && spell.moral == 4 && spell.types == [4, 0])
        && !crate::item_skills::targets_other(spell, target)
    {
        Some("This consumable must target your own character.")
    } else if !crate::quests::completed(
        &lobby.db.lock().unwrap(),
        account,
        session.character.slot,
        spell.required_quest,
    )
    .unwrap_or(false)
    {
        Some("Complete this skill's unlock quest before using it.")
    } else if session.skills.stunned(now) {
        Some("You cannot use skills while stunned.")
    } else if target != caster
        && crate::pvp::is_player_id(target)
        && spell.moral == 7
        && session.skills.buffs.get(&20).is_some_and(|b| now < b.until)
    {
        Some("You cannot target enemy players while affected by Smoke Screen.")
    } else if matches!(spell.types[0], 1 | 2)
        && session.skills.buffs.get(&32).is_some_and(|b| now < b.until)
    {
        Some("Your weapons are disabled.")
    } else if spell.item_group == 1 && session.combat.weapon_kind / 10 != 1 {
        Some("This skill requires an equipped dagger.")
    } else if spell.item_group == 7 && !matches!(session.combat.weapon_kind / 10, 7 | 8 | 10) {
        Some("This skill requires an equipped bow.")
    } else {
        None
    };
    if let Some(reason) = failure {
        refused(sock, peer, session, id, reason).await;
        return true;
    }
    session.sitting = false;
    if spell.types[0] == 4
        && let Some(row) = catalog.effects.get(&(4, id))
        && (matches!(combat::integer(row, 1), 26 | 32)
            || (combat::integer(row, 1) == 9 && spell.moral == 7)
            || (combat::integer(row, 1) == 20 && spell.moral == 12))
    {
        let category = combat::integer(row, 1) as u8;
        if payload[1] == 1 {
            session.pending_cast = Some(Cast {
                skill: id,
                target,
                expires_at: now + spell.cast_ms + 3000,
            });
            if spell.moral == 12 {
                session.magic_projectiles.remove(&id);
            }
            super::send_response(sock, peer, &None, payload, "CURSE_CASTING").await;
            return true;
        }
        if payload[1] == 2
            && session
                .pending_cast
                .as_ref()
                .is_some_and(|pending| pending.matches(id, target, now))
        {
            if spell.moral == 12
                && payload[10..16].iter().any(|&value| value != 0)
                && let Ok(center) = crate::mage::center(session.position, spell, payload)
            {
                session.magic_projectiles.insert(
                    id,
                    vec![crate::mage::Flight {
                        target,
                        expires: now + 5000,
                        origin: session.position,
                        center: Some(center),
                    }],
                );
            }
            super::send_response(sock, peer, &None, payload, "CURSE_FLYING").await;
            return true;
        }
        if payload[1] != 3 {
            refused(
                sock,
                peer,
                session,
                id,
                "This skill phase is not implemented yet.",
            )
            .await;
            return true;
        }
        if spell.cast_ms > 0
            && !session
                .skills
                .buffs
                .get(&23)
                .is_some_and(|buff| now < buff.until)
            && !session
                .pending_cast
                .as_ref()
                .is_some_and(|pending| pending.matches(id, target, now))
        {
            refused(
                sock,
                peer,
                session,
                id,
                "No matching active cast was found.",
            )
            .await;
            return true;
        }
        session.pending_cast = None;
        let duration_ms = combat::integer(row, 3).max(0) as u64 * 1000;
        if spell.moral == 12 {
            // Smoke Screen applies only to hostile players in the selected ground area.
            let radius = combat::integer(row, 2).max(1) as f32;
            let flight = session
                .magic_projectiles
                .remove(&id)
                .and_then(|flights| flights.into_iter().next())
                .filter(|flight| {
                    flight.target == target
                        && now <= flight.expires
                        && flight.origin.zone == session.position.zone
                });
            let center = if payload[10..16].iter().all(|&value| value == 0) {
                flight
                    .and_then(|flight| flight.center)
                    .unwrap_or(session.position)
            } else {
                match crate::mage::center(session.position, spell, payload) {
                    Ok(center) => center,
                    Err(reason) => {
                        refused(sock, peer, session, id, reason).await;
                        return true;
                    }
                }
            };
            let targets = crate::pvp::area_targets(lobby, session, center, radius);
            match resources::commit(lobby, account, session.character.slot, spell, 1, |_| Ok(())) {
                Ok(paid) => {
                    crate::pvp::strip_area_stealth(lobby, &targets);
                    for tid in targets {
                        let _ = crate::pvp::curse_player(
                            lobby,
                            session,
                            tid,
                            center,
                            radius,
                            category,
                            id,
                            duration_ms,
                            || Ok(()),
                        );
                    }
                    resources::sync(sock, peer, lobby, account, session, paid).await;
                    let mut packet = skills::effect(id, caster);
                    packet[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
                    packet[10..16].copy_from_slice(&payload[10..16]);
                    if payload[10..16].iter().all(|&value| value == 0) {
                        packet[10..12].copy_from_slice(&(center.x / 10).to_le_bytes());
                        packet[14..16].copy_from_slice(&(center.z / 10).to_le_bytes());
                    }
                    super::send_response(sock, peer, &None, &packet, "PVP_CURSE_EFFECT").await;
                }
                Err(reason) => refused(sock, peer, session, id, reason).await,
            }
            return true;
        }
        let mut paid = None;
        let outcome = crate::pvp::curse_player(
            lobby,
            session,
            target,
            session.position,
            f32::from(spell.range),
            category,
            id,
            duration_ms,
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
        match outcome {
            Ok(()) => {
                resources::sync(sock, peer, lobby, account, session, paid.unwrap()).await;
                let mut packet = skills::effect(id, caster);
                packet[8..10].copy_from_slice(&target.to_le_bytes());
                super::send_response(sock, peer, &None, &packet, "PVP_CURSE_EFFECT").await;
            }
            Err(reason) => refused(sock, peer, session, id, reason).await,
        }
        return true;
    }
    if spell.types[0] == 2 {
        if let Err(reason) =
            crate::archery::handle(sock, peer, lobby, account, session, spell, payload).await
        {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) =
        crate::mage::handle(sock, peer, lobby, account, session, spell, payload).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if payload[1] == 1 {
        session.pending_cast = Some(Cast {
            skill: id,
            target,
            expires_at: now + spell.cast_ms + 3000,
        });
        super::send_response(sock, peer, &None, payload, "SKILL_CASTING").await;
        return true;
    }
    if payload[1] == 2 {
        // Projectile launch phase for non-mage-damage skills such as Freezing Distance (110674/210674).
        // Echoing FLYING keeps the client's local cooldown intact instead of cancelling it with SKILL_FAILED.
        if session
            .pending_cast
            .as_ref()
            .is_some_and(|pending| pending.matches(id, target, now))
            || session
                .skills
                .buffs
                .get(&23)
                .is_some_and(|buff| now < buff.until)
            || spell.cast_ms == 0
        {
            session.pending_cast = Some(Cast {
                skill: id,
                target,
                expires_at: now + 5000,
            });
            super::send_response(sock, peer, &None, payload, "SKILL_FLYING").await;
        } else {
            refused(
                sock,
                peer,
                session,
                id,
                "No matching active cast was found.",
            )
            .await;
        }
        return true;
    }
    if payload[1] == 4 {
        if session
            .pending_cast
            .as_ref()
            .is_some_and(|pending| pending.skill == id)
        {
            session.pending_cast = None;
        }
        return true;
    }
    if payload[1] == 2
        && spell.types[0] == 3
        && session
            .pending_cast
            .as_ref()
            .is_some_and(|pending| pending.matches(id, target, now))
    {
        super::send_response(sock, peer, &None, payload, "SKILL_FLYING").await;
        return true;
    }
    if payload[1] != 3 {
        refused(
            sock,
            peer,
            session,
            id,
            "This skill phase is not implemented yet.",
        )
        .await;
        return true;
    }
    if spell.cast_ms > 0
        && spell.skill_group != 0
        && !session
            .skills
            .buffs
            .get(&23)
            .is_some_and(|buff| now < buff.until)
        && !session
            .pending_cast
            .as_ref()
            .is_some_and(|pending| pending.matches(id, target, now))
    {
        refused(
            sock,
            peer,
            session,
            id,
            "No matching active cast was found.",
        )
        .await;
        return true;
    }
    // TODO(re): Validate animation completion against original class/weapon clips.
    session.pending_cast = None;
    if let Some(result) =
        crate::durability::hammer(sock, peer, lobby, account, session, spell).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) =
        crate::friendly::handle(sock, peer, lobby, account, session, spell, target).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) =
        crate::item_skills::handle(sock, peer, lobby, account, session, spell, payload).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) =
        crate::mage_special::handle(sock, peer, lobby, account, session, spell, payload).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) =
        crate::priest::handle(sock, peer, lobby, account, session, spell, payload).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if let Some(result) = utility::handle(sock, peer, lobby, account, session, spell, target).await
    {
        if let Err(reason) = result {
            refused(sock, peer, session, id, reason).await;
        }
        return true;
    }
    if catalog.speeds.contains_key(&id) {
        return false;
    }
    let effect = catalog.effects.get(&(spell.types[0], id));
    let stealth = spell.types == [9, 0]
        && effect.is_some_and(|row| {
            matches!(
                (combat::integer(row, 6), combat::integer(row, 7)),
                (1, 1 | 2) | (2, 3 | 4)
            )
        });
    if stealth {
        if target != caster || !matches!(spell.moral, 1 | 2) {
            refused(
                sock,
                peer,
                session,
                id,
                "This stealth effect must target yourself.",
            )
            .await;
            return true;
        }
        let duration = combat::integer(effect.unwrap(), 10).max(0) as u64 * 1000;
        let category = if combat::integer(effect.unwrap(), 6) == 1 {
            91
        } else {
            92
        };
        let result = {
            let db = lobby.db.lock().unwrap();
            skills::load(&db, account, session.character.slot)
                .map_err(|_| "Unable to load stealth state.")
                .and_then(|mut next| {
                    if category == 91 && next.buffs.get(&26).is_some_and(|buff| now < buff.until) {
                        return Err("You cannot become invisible while marked.");
                    }
                    if next
                        .buffs
                        .get(&category)
                        .is_some_and(|buff| now < buff.until)
                    {
                        return Err("This visibility skill category is already active.");
                    }
                    next.spend(spell, now)?;
                    next.buffs.insert(
                        category,
                        skills::Buff {
                            skill: id,
                            until: now + duration,
                        },
                    );
                    skills::save(&db, account, session.character.slot, &next)
                        .map_err(|_| "Unable to save stealth state.")?;
                    Ok(next)
                })
        };
        match result {
            Ok(next) => {
                session.skills = next;
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &session.skills.mana_packet(),
                    "STEALTH_MANA",
                )
                .await;
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &skills::effect(id, caster),
                    "STEALTH_EFFECT",
                )
                .await;
                if category == 91 {
                    visibility(lobby, session, true);
                }
                if category == 92 {
                    let state_change = effect.map_or(3, |r| combat::integer(r, 7));
                    let radius = effect.map_or(25, |r| combat::integer(r, 8)).clamp(1, 200) as u16;
                    let mut detect_pkt = vec![0x42, 1];
                    detect_pkt.extend(radius.to_le_bytes());
                    super::send_response(sock, peer, &None, &detect_pkt, "STEALTH_DETECT").await;
                    // 1453 MagicInstance.cpp:2547-2571: Lupine Eyes (bStateChange == 4) applies to party members in range.
                    if state_change == 4 {
                        let db = lobby.db.lock().unwrap();
                        let mut hub = lobby.social.lock().unwrap();
                        let members = hub.group(session.player_id);
                        let peers: Vec<_> = hub
                            .players
                            .values()
                            .filter(|p| {
                                p.s.player_id != session.player_id
                                    && members.contains(&p.s.player_id)
                                    && p.s.entered
                                    && p.s.skills.hp > 0
                                    && crate::social::near(session.position, p.s.position, radius)
                            })
                            .cloned()
                            .collect();
                        for peer_player in peers {
                            if let Ok(mut pstate) = skills::load(
                                &db,
                                &peer_player.account,
                                peer_player.s.character.slot,
                            ) {
                                pstate.buffs.insert(
                                    92,
                                    skills::Buff {
                                        skill: id,
                                        until: now + duration,
                                    },
                                );
                                if skills::save(
                                    &db,
                                    &peer_player.account,
                                    peer_player.s.character.slot,
                                    &pstate,
                                )
                                .is_ok()
                                {
                                    hub.skill_refresh.insert(peer_player.s.player_id);
                                    if let Some(p) = hub.players.get_mut(&peer_player.s.player_id) {
                                        p.s.skills = pstate;
                                    }
                                    let mut peff = skills::effect(id, caster);
                                    peff[8..10]
                                        .copy_from_slice(&peer_player.s.player_id.to_le_bytes());
                                    hub.send(peer_player.s.player_id, peff);
                                    hub.send(peer_player.s.player_id, detect_pkt.clone());
                                }
                            }
                        }
                    }
                }
                tracing::info!(%peer,id,duration,category,"visibility skill applied");
            }
            Err(reason) => refused(sock, peer, session, id, reason).await,
        }
        return true;
    }
    if spell.types == [7, 0] {
        // Type 7: Warrior Binding/Provoke (monsters only) and Priest Sleep Wing/Carpet (monsters only).
        let Some(monsters) = lobby.monsters.as_ref() else {
            refused(sock, peer, session, id, "Combat targets unavailable.").await;
            return true;
        };
        let is_warrior = matches!(session.character.class % 100, 1 | 5 | 6);
        let is_priest = matches!(session.character.class % 100, 4 | 11 | 12);
        if !is_warrior && !is_priest {
            refused(
                sock,
                peer,
                session,
                id,
                "This skill is unavailable for your class.",
            )
            .await;
            return true;
        }
        let radius = effect.map_or(0, |r| combat::integer(r, 1).max(0)) as f32;
        if is_warrior && spell.moral == 7 && crate::pvp::is_player_id(target) {
            // Known 1453 behavior: the server's Type 7 handler only subtracts the
            // table damage (10 HP) from the target; it has no hold or taunt
            // effect on players. Binding applies that damage to hostile players.
            let mut paid = None;
            let hit = crate::pvp::hit_player(
                lobby,
                account,
                session,
                target,
                provoke_damage(session.position, f32::from(spell.range)),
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
                Ok(_) => {
                    resources::sync(sock, peer, lobby, account, session, paid.unwrap()).await;
                    let mut packet = skills::effect(id, caster);
                    packet[8..10].copy_from_slice(&target.to_le_bytes());
                    super::send_response(sock, peer, &None, &packet, "TYPE7_EFFECT").await;
                }
                Err(reason) => refused(sock, peer, session, id, reason).await,
            }
            return true;
        }
        if spell.moral == 7 && crate::pvp::is_player_id(target) {
            refused(
                sock,
                peer,
                session,
                id,
                "This skill applies to monsters only.",
            )
            .await;
            return true;
        }
        let ids: Vec<u16> = if spell.moral == 10 {
            monsters.area_targets(
                session.position,
                radius.max(f32::from(spell.range)),
                session.character.nation(),
                session.event_room,
            )
        } else {
            if monsters
                .validate(
                    target,
                    session.position,
                    f32::from(spell.range),
                    session.character.nation(),
                )
                .is_err()
            {
                refused(
                    sock,
                    peer,
                    session,
                    id,
                    "The monster target is unavailable or too far away.",
                )
                .await;
                return true;
            }
            vec![target]
        };
        // Provoke (moral 10) also reaches hostile players in the area, as the
        // known 1453 Type 7 handler hits every valid unit in range.
        let player_ids = if is_warrior && spell.moral == 10 {
            crate::pvp::area_targets(
                lobby,
                session,
                session.position,
                radius.max(f32::from(spell.range)),
            )
        } else {
            Vec::new()
        };
        match resources::commit(lobby, account, session.character.slot, spell, 1, |_| Ok(())) {
            Ok(paid) => {
                for player in player_ids {
                    let _ = crate::pvp::hit_player(
                        lobby,
                        account,
                        session,
                        player,
                        provoke_damage(session.position, f32::from(spell.range).max(radius)),
                        false,
                        None,
                        || Ok(()),
                    );
                }
                for mob_id in ids {
                    if is_warrior {
                        monsters.provoke(mob_id, session.player_id, session.character.nation());
                    } else {
                        monsters.sleep(mob_id, 20_000, session.character.nation());
                    }
                }
                resources::sync(sock, peer, lobby, account, session, paid).await;
                let mut packet = skills::effect(id, caster);
                packet[8..10].copy_from_slice(&target.to_le_bytes());
                super::send_response(sock, peer, &None, &packet, "TYPE7_EFFECT").await;
            }
            Err(reason) => refused(sock, peer, session, id, reason).await,
        }
        return true;
    }
    let drain = spell.types == [3, 0]
        && effect.is_some_and(|row| {
            combat::integer(row, 2) == 9
                && (1..100).contains(&combat::integer(row, 3))
                && combat::integer(row, 5) == 0
        });
    let secondary = catalog.effects.get(&(spell.types[1], id));
    let npc_secondary = spell.types[0] == 1
        && ((spell.types[1] == 4
            && secondary.is_some_and(|row| matches!(combat::integer(row, 1), 6 | 21 | 40)))
            || (matches!(session.character.class % 100, 1 | 5 | 6)
                && spell.types[1] == 3
                && secondary.is_some_and(|row| matches!(combat::integer(row, 2), 0 | 2 | 13)))
            || (spell.types[1] == 9 && secondary.is_some_and(|row| combat::integer(row, 6) == 1)));
    if (spell.types[0] != 1 || (spell.types[1] != 0 && !npc_secondary)) && !drain {
        refused(
            sock,
            peer,
            session,
            id,
            "This skill effect is not implemented yet; no mana was spent.",
        )
        .await;
        return true;
    }
    if spell.moral != 7 {
        refused(
            sock,
            peer,
            session,
            id,
            "This skill's target rules are not implemented yet.",
        )
        .await;
        return true;
    }
    let (Some(monsters), Some(effect)) = (lobby.monsters.as_ref(), effect) else {
        refused(
            sock,
            peer,
            session,
            id,
            "The skill or combat target data is unavailable.",
        )
        .await;
        return true;
    };
    let attack = monsters::Attack {
        position: session.position,
        range: skill_reach(spell.types[0], spell.range, session.combat.range),
        attack: session.combat.attack,
        percent: combat::integer(effect, 3).clamp(0, 32767) as u16,
        extra: catalog.type1_add_damage.get(&id).copied().unwrap_or(0),
        skill: true,
        drain_percent: if drain {
            combat::integer(effect, 3) as u8
        } else {
            0
        },
        arrow: false,
        penetrate: false,
        hit: (!drain).then(|| monsters::SkillHit {
            rate: combat::integer(effect, 2).clamp(0, 32767) as u16,
            relative: combat::integer(effect, 1) == 0,
        }),
        magic: if spell.types[1] == 3
            && secondary.is_some_and(|r| combat::integer(r, 2) == 2 && combat::integer(r, 5) > 0)
        {
            let row = secondary.unwrap();
            Some(monsters::MagicDamage {
                element: combat::integer(row, 6).clamp(0, 6) as u8,
                first: 0,
                over_time: combat::integer(row, 4).unsigned_abs().min(32767) as u16,
                duration: combat::integer(row, 5).clamp(0, 255) as u8,
                charisma: 60,
                bonus: 0,
                raw_over_time: true,
                raw_first: false,
            })
        } else {
            None
        },
    };
    let debuff = if spell.types[1] == 4
        && let Some(row) = secondary
        && matches!(combat::integer(row, 1), 6 | 21 | 40)
    {
        Some((
            combat::integer(row, 1) as u8,
            id,
            combat::integer(row, 3).max(0) as u64 * 1000,
        ))
    } else if matches!(id, 106820 | 206820) {
        // Warrior Master 20 Shock Stun: 3-second stun in PvP.
        Some((47u8, id, 3000))
    } else {
        None
    };
    let mut paid = None;
    let result = if crate::pvp::is_player_id(target) {
        crate::pvp::hit_player(
            lobby,
            account,
            session,
            target,
            attack,
            true,
            debuff,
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
        )
        .map(|h| (h.damage, h.dead, h.wear))
    } else {
        monsters
            .hit_session_owned(target, attack, session, false, || {
                paid = Some(resources::commit(
                    lobby,
                    account,
                    session.character.slot,
                    spell,
                    1,
                    |_| Ok(()),
                )?);
                Ok(())
            })
            .map(|h| (h.damage, h.dead, h.wear))
    };
    match result {
        Ok((damage, dead, wear)) => {
            resources::sync(sock, peer, lobby, account, session, paid.unwrap()).await;
            // Owner rule (beyond 1453): offensive skills wear the weapon once
            // per cast by the calculated damage; drains do not.
            if !drain {
                crate::durability::attack(
                    sock,
                    peer,
                    lobby,
                    account,
                    session,
                    wear.min(32767) as u16,
                )
                .await;
            }
            crate::item_drain::apply(sock, peer, lobby, account, session, &[(target, damage)])
                .await;
            if !crate::pvp::is_player_id(target)
                && damage > 0
                && !dead
                && spell.types[1] == 4
                && let Some(row) = secondary
                && matches!(combat::integer(row, 1), 6 | 40)
            {
                monsters.slow(
                    target,
                    combat::integer(row, 5).clamp(1, 200) as u16,
                    combat::integer(row, 3).max(0) as u64 * 1000,
                    !matches!(id, 105520 | 106520 | 205520 | 206520),
                    session.character.nation(),
                );
            }
            if damage > 0
                && !dead
                && !crate::pvp::is_player_id(target)
                && matches!(id, 106820 | 206820)
            {
                monsters.stun(target, 3000, session.character.nation());
            }
            if damage > 0
                && crate::pvp::is_player_id(target)
                && matches!(id, 106815 | 206815)
                && let Some(row) = secondary.filter(|row| combat::integer(row, 2) == 13)
            {
                crate::pvp::break_armor(
                    lobby,
                    target,
                    combat::integer(row, 3).unsigned_abs().min(32767) as u16,
                );
            }
            // Blood Drain (108610/208610) & Vampiric Touch (108650/208650): heal caster for drained HP.
            if drain && damage > 0 {
                let healed = (|| -> rusqlite::Result<Option<(skills::State, u16)>> {
                    let db = lobby.db.lock().unwrap();
                    let mut state = skills::load(&db, account, session.character.slot)?;
                    if state.hp == 0 {
                        return Ok(None);
                    }
                    let before = state.hp;
                    state.hp = state
                        .hp
                        .saturating_add(damage.min(32767) as u16)
                        .min(state.max_hp);
                    let delta = state.hp - before;
                    if delta > 0 {
                        skills::save(&db, account, session.character.slot, &state)?;
                    }
                    Ok(Some((state, delta)))
                })();
                if let Ok(Some((state, delta))) = healed
                    && delta > 0
                {
                    session.skills = state;
                    super::send_response(
                        sock,
                        peer,
                        &None,
                        &session.skills.hp_packet(delta as i16),
                        "DRAIN_ABSORB_HP",
                    )
                    .await;
                }
            }
            // Beast Hiding (108680/208680, T=[1,9]): grants 5s stealth on player hit instead of breaking stealth.
            let beast_hiding = spell.types == [1, 9] && crate::pvp::is_player_id(target);
            if beast_hiding {
                let dur = secondary.map_or(5, |row| combat::integer(row, 10).max(1)) as u64 * 1000;
                let granted = (|| -> rusqlite::Result<Option<skills::State>> {
                    let db = lobby.db.lock().unwrap();
                    let mut state = skills::load(&db, account, session.character.slot)?;
                    if state.buffs.get(&26).is_some_and(|b| now < b.until) {
                        return Ok(None);
                    }
                    state.buffs.insert(
                        91,
                        skills::Buff {
                            skill: id,
                            until: now + dur,
                        },
                    );
                    skills::save(&db, account, session.character.slot, &state)?;
                    Ok(Some(state))
                })();
                if let Ok(Some(state)) = granted {
                    session.skills = state;
                    visibility(lobby, session, true);
                }
            } else {
                match remove_stealth(lobby, account, session, false) {
                    Ok(true) => {
                        super::send_response(sock, peer, &None, &[0x31, 5, 91], "STEALTH_BROKEN")
                            .await
                    }
                    Err(error) => tracing::error!(%peer,%error,"stealth break failed"),
                    _ => {}
                }
            }
            let mut packet = skills::effect(id, caster);
            packet[8..10].copy_from_slice(&target.to_le_bytes());
            // Known 1453 ExecuteType1: zero damage reports "<skill> missed".
            if damage == 0 {
                packet[16..18].copy_from_slice(&(-104i16).to_le_bytes());
            }
            super::send_response(sock, peer, &None, &packet, "SKILL_EFFECT").await;
            if drain && damage > 32767 {
                let text = format!("{} inflicted {} damage.", spell.name, damage);
                let notice = crate::chat::packet(
                    7,
                    session.character.nation(),
                    u16::MAX,
                    "",
                    text.as_bytes(),
                );
                super::send_response(sock, peer, &None, &notice, "PERCENT_DAMAGE_TOTAL").await;
            }
            tracing::info!(%peer,id,name=%spell.name,target,damage,dead,drain,"combat skill applied");
        }
        Err(reason) => refused(sock, peer, session, id, reason).await,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::skill_reach;

    #[test]
    fn skill_reach_follows_the_known_1453_attack_range() {
        // Rogue Thrust (type 1, range 0) with a 1 m dagger: 15 + 1 + 1.
        assert!((skill_reach(1, 0, 1.0) - 17.0).abs() < 1e-6);
        // A type 1 skill with its own range adds the weapon once.
        assert!((skill_reach(1, 4, 1.0) - 20.0).abs() < 1e-6);
        // Type 3 ignores the weapon; range 0 means another 15 m.
        assert!((skill_reach(3, 0, 1.0) - 30.0).abs() < 1e-6);
        assert!((skill_reach(3, 20, 1.0) - 35.0).abs() < 1e-6);
    }

    use super::*;
    use rusqlite::Connection;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn rogue_completion_applies_drains_immediately_and_preserves_stealth_rules() {
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
            return;
        }
        let mut lobby = Lobby::new(
            Connection::open_in_memory().unwrap(),
            crate::characters::CreationRules::load(&game).unwrap(),
            crate::world_entry::Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        lobby.skills = Some(skills::Catalog::load(&game).unwrap());
        lobby.monsters = Some(Arc::new(monsters::World::load(&game).unwrap()));
        let character = crate::characters::Character {
            slot: 0,
            name: "RogueSkills".into(),
            race: 2,
            class: 108,
            face: 0,
            hair: 0,
            stats: [60, 150, 255, 50, 50],
        };
        {
            let mut db = lobby.db.lock().unwrap();
            crate::characters::ensure_account(&db, "admin").unwrap();
            crate::characters::set_nation(&db, "admin", 1).unwrap();
            crate::characters::create(&mut db, "admin", &character).unwrap();
        }
        let mut session = Session::new(character).unwrap();
        session.entered = true;
        session.position.x = 3250;
        session.position.z = 4000;
        session.progress.level = 80;
        session.progress.points = [0, 0, 0, 0, 0, 0, 80, 80, 0];
        session.combat.weapon_kind = 11;
        session.base_combat = session.combat;
        session.skills.set_limits(2690, 4110);
        skills::save(&lobby.db.lock().unwrap(), "admin", 0, &session.skills).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        for stage in [3, 4] {
            let mut foreign = skills::effect(0, session.player_id.wrapping_add(1));
            foreign[1] = stage;
            foreign[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
            assert!(
                handle(
                    &mut socket,
                    peer,
                    &foreign,
                    &lobby,
                    Some("admin"),
                    Some(&mut session)
                )
                .await
            );
        }
        assert_eq!(session.skills.mana, 4110);
        assert_eq!(
            client.try_read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let player_id = session.player_id;
        let request = |id, target, stage| {
            let mut p = skills::effect(id, player_id);
            p[1] = stage;
            p[8..10].copy_from_slice(&u16::to_le_bytes(target));
            p
        };
        session.pending_cast = Some(Cast {
            skill: 108780,
            target: u16::MAX,
            expires_at: skills::now_ms() + 5000,
        });
        for (reason, target, pending) in [(-101i16, u16::MAX, true), (-100, player_id, false)] {
            let mut smoke_fail = request(108780, target, 4);
            smoke_fail[16..18].copy_from_slice(&reason.to_le_bytes());
            assert!(
                handle(
                    &mut socket,
                    peer,
                    &smoke_fail,
                    &lobby,
                    Some("admin"),
                    Some(&mut session)
                )
                .await
            );
            assert_eq!(session.pending_cast.is_some(), pending);
            assert_eq!(
                client.try_read(&mut [0]).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            assert_eq!(session.skills.mana, 4110);
        }
        let vamp_cast = request(108650, 10000, 1);
        let vamp_fly = request(108650, 10000, 2);
        let vamp_hit = request(108650, 10000, 3);
        let stealth_cast = request(108645, session.player_id, 1);
        let stealth_hit = request(108645, session.player_id, 3);
        let hide_cast = request(108700, session.player_id, 1);
        let hide_hit = request(108700, session.player_id, 3);
        let blood_cast = request(108610, 10000, 1);
        let blood_hit = request(108610, 10000, 3);
        for payload in [&vamp_cast, &vamp_fly, &vamp_hit] {
            assert!(
                handle(
                    &mut socket,
                    peer,
                    payload,
                    &lobby,
                    Some("admin"),
                    Some(&mut session)
                )
                .await
            );
        }
        assert!(session.pending_cast.is_none());
        assert_eq!(session.skills.mana, 4060);
        assert_eq!(session.skills.hp, 2690);
        let health = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
        assert_eq!(u32::from_le_bytes(health[8..12].try_into().unwrap()), 22500);
        let mana = session.skills.mana;
        handle(
            &mut socket,
            peer,
            &vamp_hit,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        assert_eq!(session.skills.mana, mana);
        handle(
            &mut socket,
            peer,
            &blood_cast,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        handle(
            &mut socket,
            peer,
            &blood_hit,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        let health = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
        assert_eq!(u32::from_le_bytes(health[8..12].try_into().unwrap()), 21375);
        session.skills.buffs.insert(
            6,
            skills::Buff {
                skill: 108010,
                until: skills::now_ms() + 600000,
            },
        );
        skills::save(&lobby.db.lock().unwrap(), "admin", 0, &session.skills).unwrap();
        let mut events = lobby.monsters.as_ref().unwrap().events.subscribe();
        handle(
            &mut socket,
            peer,
            &stealth_cast,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        handle(
            &mut socket,
            peer,
            &stealth_hit,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        assert_eq!(session.skills.buffs[&91].skill, 108645);
        let event = events.try_recv().unwrap();
        let mut expected = vec![0x29];
        expected.extend(session.player_id.to_le_bytes());
        expected.extend([7, 1, 0, 0, 0]);
        assert_eq!(event.packet, expected);
        assert!(!remove_stealth(&lobby, "admin", &mut session, true).unwrap());
        assert!(remove_stealth(&lobby, "admin", &mut session, false).unwrap());
        assert!(
            !skills::load(&lobby.db.lock().unwrap(), "admin", 0)
                .unwrap()
                .buffs
                .contains_key(&91)
        );
        handle(
            &mut socket,
            peer,
            &hide_cast,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        handle(
            &mut socket,
            peer,
            &hide_hit,
            &lobby,
            Some("admin"),
            Some(&mut session),
        )
        .await;
        assert_eq!(session.skills.buffs[&91].skill, 108700);
        assert!(remove_stealth(&lobby, "admin", &mut session, true).unwrap());
        assert_eq!(session.skills.buffs[&6].skill, 108010);
        for (target, x, z, id) in [
            (10000, 3205, 4000, 108615),
            (10001, 3235, 4030, 108655),
            (10002, 3205, 4060, 108640),
        ] {
            session.position.x = x;
            session.position.z = z;
            let mut packet = skills::effect(id, session.player_id);
            packet[8..10].copy_from_slice(&u16::to_le_bytes(target));
            let mana = session.skills.mana;
            handle(
                &mut socket,
                peer,
                &packet,
                &lobby,
                Some("admin"),
                Some(&mut session),
            )
            .await;
            assert!(
                session.skills.mana < mana,
                "stationary 4.5m skill rejected for target {target}"
            );
        }
    }

    #[tokio::test]
    async fn source_marking_accepts_flying_phase_breaks_stealth_and_blocks_invisibility() {
        let Some((mut lobby, mut caster)) = crate::world_service_tests::setup() else {
            return;
        };
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
            return;
        }
        lobby.skills = Some(skills::Catalog::load(&game).unwrap());
        let lobby = Arc::new(lobby);
        let target_char = crate::characters::Character {
            slot: 0,
            name: "MarkTarget".into(),
            race: 12,
            class: 208,
            face: 0,
            hair: 0,
            stats: [60, 150, 255, 50, 50],
        };
        {
            let mut db = lobby.db.lock().unwrap();
            crate::characters::ensure_account(&db, "target_acc").unwrap();
            crate::characters::set_nation(&db, "target_acc", 2).unwrap();
            crate::characters::create(&mut db, "target_acc", &target_char).unwrap();
        }
        // Arena 48 fighting pit; the Judge lobby around (130, 120) refuses PvP.
        caster.position = crate::movement::Position {
            zone: 48,
            x: 1900,
            z: 1900,
            y: 0,
        };
        // Source Marking (group 1088) needs 15 points in master branch 8.
        caster.progress.level = 80;
        caster.progress.points[8] = 15;
        caster.skills = skills::load(&lobby.db.lock().unwrap(), "test", 0).unwrap();
        caster.skills.set_limits(5000, 5000);
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &caster.skills).unwrap();

        let mut target = crate::world_entry::Session::new(target_char).unwrap();
        target.entered = true;
        target.progress.level = 80;
        target.position = caster.position;
        target.skills = skills::load(&lobby.db.lock().unwrap(), "target_acc", 0).unwrap();
        target.skills.set_limits(5000, 5000);
        target.skills.buffs.insert(
            91,
            skills::Buff {
                skill: 108645,
                until: skills::now_ms() + 30_000,
            },
        );
        skills::save(&lobby.db.lock().unwrap(), "target_acc", 0, &target.skills).unwrap();

        crate::social::synchronize(&lobby, "test", &mut caster);
        crate::social::synchronize(&lobby, "target_acc", &mut target);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();

        let caster_id = caster.player_id;
        let request = |id: u32, to: u16, phase: u8| {
            let mut p = skills::effect(id, caster_id);
            p[1] = phase;
            p[8..10].copy_from_slice(&to.to_le_bytes());
            p
        };
        for phase in [1, 2, 3] {
            let packet = request(108815, target.player_id, phase);
            assert!(
                handle(
                    &mut socket,
                    peer,
                    &packet,
                    &lobby,
                    Some("test"),
                    Some(&mut caster),
                )
                .await
            );
        }
        let target_state = skills::load(&lobby.db.lock().unwrap(), "target_acc", 0).unwrap();
        assert!(target_state.buffs.contains_key(&26));
        assert!(!target_state.buffs.contains_key(&91));

        target.skills = target_state;
        for phase in [1, 3] {
            let mut p = skills::effect(208645, target.player_id);
            p[1] = phase;
            p[8..10].copy_from_slice(&target.player_id.to_le_bytes());
            assert!(
                handle(
                    &mut socket,
                    peer,
                    &p,
                    &lobby,
                    Some("target_acc"),
                    Some(&mut target),
                )
                .await
            );
        }
        assert!(
            !skills::load(&lobby.db.lock().unwrap(), "target_acc", 0)
                .unwrap()
                .buffs
                .contains_key(&91)
        );
    }
}
