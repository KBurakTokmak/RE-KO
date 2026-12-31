//! Original-table rogue self utility effects and effective attributes.

use crate::{combat, inventory, lobby::Lobby, npc_magic, resources, skills, world_entry::Session};
use std::net::SocketAddr;
use tokio::net::TcpStream;

pub(crate) fn buff_restore_packet(player_id: u16, buff: skills::Buff, now: u64) -> Vec<u8> {
    let mut packet = skills::effect(buff.skill, player_id);
    let remaining = buff.until.saturating_sub(now).div_ceil(1000).min(32767) as u16;
    packet[16..18].copy_from_slice(&remaining.to_le_bytes());
    packet
}

pub(crate) fn buff_restore_packets(s: &Session, now: u64) -> Vec<Vec<u8>> {
    let mut buffs: Vec<_> = s
        .skills
        .buffs
        .iter()
        .filter(|(cat, b)| **cat < crate::travel::SUSPENDED_SCROLL_OFFSET && now < b.until)
        .collect();
    buffs.sort_by_key(|(category, _)| **category);
    buffs
        .into_iter()
        .map(|(_, buff)| buff_restore_packet(s.player_id, *buff, now))
        .collect()
}

pub(crate) async fn restore_after_zone(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
) {
    refresh(s, lobby.skills.as_ref(), lobby.combat.as_ref());
    crate::transformation::refresh(sock, peer, lobby, account, s).await;
    for packet in [
        s.skills.hp_packet(0),
        s.skills.mana_packet(),
        inventory::attributes(&s.combat, 2),
    ] {
        super::send_response(sock, peer, &None, &packet, "ZONE_BUFF_ATTRIBUTES").await;
    }
    let now = skills::now_ms();
    for packet in buff_restore_packets(s, now) {
        super::send_response(sock, peer, &None, &packet, "ZONE_BUFF_RESTORE").await;
    }
    if s.skills.buffs.get(&91).is_some_and(|b| now < b.until) {
        crate::magic::visibility(lobby, s, true);
    }
    let detect = crate::magic::detection_packet(lobby, s, now);
    super::send_response(sock, peer, &None, &detect, "ZONE_STEALTH_DETECT").await;
}

pub(crate) fn refresh(
    session: &mut Session,
    catalog: Option<&skills::Catalog>,
    items: Option<&combat::Catalog>,
) {
    session.combat = effective(session, &session.skills, catalog, items);
}

pub(crate) fn effective(
    session: &Session,
    state: &skills::State,
    catalog: Option<&skills::Catalog>,
    items: Option<&combat::Catalog>,
) -> combat::Stats {
    let mut result = session.base_combat;
    let mut bonuses = [0i16; 5];
    let now = skills::now_ms();
    let effect = |kind| {
        state
            .buffs
            .get(&kind)
            .filter(|b| now < b.until)
            .and_then(|b| catalog.and_then(|c| c.effects.get(&(4, b.skill))))
    };
    let stats_buff = effect(7);
    let enchantments = combat::Enchantments {
        weapon_damage: effect(13).map_or(0, |row| combat::integer(row, 8).max(0)),
        armor: effect(14).map_or(0, |row| combat::integer(row, 6).max(0)),
    };
    if let Some(row) = stats_buff {
        for (value, col) in bonuses.iter_mut().zip(14..19) {
            *value =
                combat::integer(row, col).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    }
    if (stats_buff.is_some() || enchantments.weapon_damage != 0 || enchantments.armor != 0)
        && let Some(items) = items
        && let Ok(mut stats) = items.calculate_bonuses(
            &session.character,
            &session.progress,
            &session.equipment,
            bonuses,
            enchantments,
        )
    {
        stats.weight = stats
            .weight
            .saturating_add(items.bag_weight(&session.inventory));
        result = stats;
    }
    crate::costumes::apply(&mut result, &session.costumes);
    if session.character.class % 100 == 8
        && u32::from(state.hp) * 100 <= u32::from(state.max_hp) * 30
    {
        for value in &mut result.resistance {
            *value = value.saturating_add(50);
        }
    }
    if matches!(session.character.class % 100, 1 | 5 | 6) {
        let passives: Vec<_> = catalog
            .into_iter()
            .flat_map(|c| c.spells.values())
            .filter(|s| {
                s.skill_group == session.character.class * 10 + 6
                    && s.required_points <= u16::from(session.progress.points[6])
                    && s.types == [0, 0]
            })
            .collect();
        let mut ac = u32::from(
            passives
                .iter()
                .max_by_key(|s| {
                    if s.passive_defence > 0 {
                        s.required_points
                    } else {
                        0
                    }
                })
                .map_or(0, |s| s.passive_defence),
        );
        let mut resistance = passives
            .iter()
            .max_by_key(|s| {
                if s.passive_resistance > 0 {
                    s.required_points
                } else {
                    0
                }
            })
            .map_or(0, |s| s.passive_resistance);
        let shield = items
            .and_then(|c| c.item(session.equipment[8].id))
            .is_some_and(|(r, _)| combat::integer(r, 12) == 2);
        if !shield {
            ac /= 2;
            resistance /= 2;
        }
        result.defence = (u32::from(result.defence) * (100 + ac) / 100).min(32767) as u16;
        for value in &mut result.resistance {
            *value = value.saturating_add(resistance);
        }
    }
    if matches!(session.character.class % 100, 6 | 12)
        && u32::from(state.hp) * 100 <= u32::from(state.max_hp) * 30
    {
        result.defence = (u32::from(result.defence) * 120 / 100).min(32767) as u16;
    }
    let base = result;
    if let Some(catalog) = catalog {
        let mut active: Vec<(u8, skills::Buff)> = state
            .buffs
            .iter()
            .filter(|(cat, buff)| {
                **cat < crate::travel::SUSPENDED_SCROLL_OFFSET && now < buff.until
            })
            .map(|(cat, buff)| (*cat, *buff))
            .collect();
        active.sort_unstable_by_key(|(cat, _)| *cat);
        for (category, buff) in active {
            let Some(row) = catalog.effects.get(&(4, buff.skill)) else {
                continue;
            };
            match category {
                1 => {
                    result.hp = if combat::integer(row, 10) != 0 {
                        (i32::from(base.hp) + combat::integer(row, 10)).clamp(1, 14000) as u16
                    } else {
                        (u32::from(base.hp) * combat::integer(row, 11).max(1) as u32 / 100)
                            .clamp(1, 14000) as u16
                    };
                    result.mp = if combat::integer(row, 12) != 0 {
                        (i32::from(base.mp) + combat::integer(row, 12)).clamp(1, 32767) as u16
                    } else {
                        (u32::from(base.mp) * combat::integer(row, 13).max(1) as u32 / 100)
                            .clamp(1, 32767) as u16
                    };
                }
                2 => {
                    result.defence = if combat::integer(row, 6) == 0 && combat::integer(row, 7) > 0
                    {
                        (u32::from(base.defence) * combat::integer(row, 7) as u32 / 100).min(32767)
                            as u16
                    } else {
                        (i32::from(base.defence) + combat::integer(row, 6)).clamp(0, 32767) as u16
                    }
                }
                4 => {
                    result.attack = (u32::from(base.attack) * combat::integer(row, 8).max(0) as u32
                        / 100)
                        .min(32767) as u16
                }
                8 => {
                    for (value, column) in result.resistance.iter_mut().zip(19..25) {
                        *value =
                            (*value).saturating_add(combat::integer(row, column).max(0) as u16);
                    }
                }
                5 => result.delay_ms = base.delay_ms * 100 / combat::integer(row, 4).max(1) as u64,
                18 => {
                    result.defence =
                        (i32::from(result.defence) + combat::integer(row, 6)).max(0) as u16;
                    result.delay_ms = result.delay_ms * 100 / combat::integer(row, 8).max(1) as u64;
                }
                28 => {
                    result.defence =
                        (u32::from(result.defence) * combat::integer(row, 7).max(0) as u32 / 100)
                            .min(32767) as u16
                }
                _ => {}
            }
        }
    }
    if let Some(row) = state
        .buffs
        .get(&24)
        .filter(|b| skills::now_ms() < b.until)
        .and_then(|b| catalog.and_then(|c| c.effects.get(&(4, b.skill))))
    {
        for (value, column) in result.resistance.iter_mut().zip(19..25) {
            *value = (u32::from(*value) * (100 - combat::integer(row, column).clamp(0, 100)) as u32
                / 100) as u16;
        }
    }
    result
}

/// Elysian Web (category 27): share of magic damage still received (ExpPct
/// column, 70 for the known 1453 skill); 100 without the buff.
pub(crate) fn magic_received_percent(
    state: &skills::State,
    catalog: Option<&skills::Catalog>,
) -> u32 {
    state
        .buffs
        .get(&27)
        .filter(|b| skills::now_ms() < b.until)
        .and_then(|b| catalog.and_then(|c| c.effects.get(&(4, b.skill))))
        .map_or(100, |row| combat::integer(row, 25).clamp(1, 100) as u32)
}

pub(crate) fn damage_received(amount: u16, session: &Session) -> u16 {
    let percent = master_received_percent(session.character.class, session.progress.points[8]);
    (u32::from(amount) * percent / 100) as u16
}

/// The share of a hit a master takes with its passives: Absoluteness (5 master
/// points, -10 %) or Matchless (10 points, -15 %).
pub(crate) fn master_received_percent(class: u16, points: u8) -> u32 {
    match points {
        _ if !matches!(class % 100, 6 | 8 | 10 | 12) => 100,
        10.. => 85,
        5..=9 => 90,
        _ => 100,
    }
}
pub(crate) async fn npc_strikes(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    now: u64,
) {
    let Some(world) = lobby.monsters.as_ref() else {
        return;
    };
    s.is_admin = crate::admin::is_admin(&lobby.db.lock().unwrap(), account, s.character.slot)
        .unwrap_or(false);
    world.observe(s, now);
    for strike in world.incoming(s.player_id) {
        if s.is_admin {
            continue;
        }
        if strike.zone != s.position.zone || s.skills.hp == 0 {
            continue;
        }
        let spell = strike.spell.clone();
        // Guards and towers reflect only where enemy players may hit them.
        let reflectable = world.reflectable(strike.npc, s.character.nation());
        let killer = crate::death::monster(world.kind(strike.npc));
        let mut spell_outcome = SpellOutcome::default();
        let mut experience = None;
        let mut armor_wear = None;
        let result = (|| -> rusqlite::Result<(skills::State, u16, Option<u8>, bool)> {
            let db = lobby.db.lock().unwrap();
            let tx = db.unchecked_transaction()?;
            let mut next = skills::load(&tx, account, s.character.slot)?;
            let incoming = if spell.is_some() {
                (u32::from(strike.amount) * magic_received_percent(&next, lobby.skills.as_ref())
                    / 100) as u16
            } else {
                strike.amount
            };
            let mut amount =
                damage_received(absorb_damage(&mut next, incoming, lobby.skills.as_ref()), s)
                    .min(next.hp);
            if let Some(hit) = &spell
                && hit.drain_percent > 0
            {
                amount = amount.saturating_add(
                    (u32::from(next.hp) * u32::from(hit.drain_percent) / 100) as u16,
                );
                amount = amount.min(next.hp);
            }
            next.hp -= amount;
            if let Some(hit) = &spell {
                spell_outcome =
                    apply_monster_spell(&mut next, hit, amount, now, lobby.skills.as_ref());
                // Max HP and stat debuffs clamp current HP/MP inside the save.
                if spell_outcome
                    .debuff
                    .is_some_and(|d| matches!(d.category, 1 | 7))
                {
                    let stats = effective(s, &next, lobby.skills.as_ref(), lobby.combat.as_ref());
                    next.set_limits(stats.hp, stats.mp);
                }
            }
            let stealth_broken = amount > 0 && next.buffs.remove(&91).is_some();
            // Mage Armor reflects physical hits (existing local rule) and instant
            // damage spells (known 1453 behavior), not DoTs, drains or mana spells.
            let instant = spell.as_ref().is_none_or(|h| {
                h.dot.is_none() && h.mana == 0 && !h.absorb && h.drain_percent == 0
            });
            let reflected = if amount > 0 && instant && reflectable {
                next.buffs
                    .get(&25)
                    .filter(|b| now < b.until)
                    .and_then(|b| lobby.skills.as_ref().and_then(|c| c.spells.get(&b.skill)))
                    .and_then(|spell| {
                        (5..=7)
                            .contains(&(spell.skill_group % 10))
                            .then_some((spell.skill_group % 10 - 4) as u8)
                    })
            } else {
                None
            };
            if reflected.is_some() {
                next.buffs.remove(&25);
            }
            if next.hp == 0 {
                crate::travel::clear_zone_effects(&mut next, lobby.skills.as_ref());
                experience = crate::death::on_death(&tx, lobby, account, s, &mut next, killer)?;
            }
            // Known 1453 behavior: monster melee hits wear the victim's armour
            // by the calculated damage, before absorption and the remaining-HP
            // clamp, so a killing hit wears as much as any other.
            if spell.is_none()
                && strike.amount > 0
                && let Some(catalog) = lobby.combat.as_ref()
            {
                armor_wear = crate::durability::defence_in(
                    &tx,
                    account,
                    s.character.slot,
                    catalog,
                    strike.amount,
                )
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
            }
            skills::save_in(&tx, account, s.character.slot, &next)?;
            tx.commit()?;
            Ok((next, amount, reflected, stealth_broken))
        })();
        let Ok((next, amount, reflected, stealth_broken)) = result else {
            tracing::error!(%peer,"NPC damage persistence failed");
            continue;
        };
        if spell_outcome.heal_monster > 0 {
            world.heal(strike.npc, s.position.zone, spell_outcome.heal_monster);
            if let Some(health) = world.health(strike.npc, s.position.zone) {
                super::send_response(sock, peer, &None, &health, "NPC_SPELL_DRAIN_HP").await;
            }
        }
        if let Some(key) = spell_outcome.periodic {
            // A monster DoT has no player source; drop any stale attribution for this key.
            lobby
                .social
                .lock()
                .unwrap()
                .periodic_sources
                .remove(&(s.player_id, key));
        }
        let old_mana = s.skills.mana;
        let level_changed = experience
            .as_ref()
            .is_some_and(|next| next.progress.level != s.progress.level);
        if let Some(changed) = &experience {
            crate::death::adopt(s, changed);
        }
        s.skills = next;
        if let Some(worn) = armor_wear.take() {
            crate::durability::apply_wear(sock, peer, lobby, s, worn).await;
        }
        if stealth_broken {
            crate::magic::visibility(lobby, s, false);
            super::send_response(
                sock,
                peer,
                &None,
                &[0x31, 5, 91],
                "STEALTH_BROKEN_ON_NPC_HIT",
            )
            .await;
        }
        if let Some(element) = reflected {
            let _ = world.reflect(strike.npc, s.position, amount, element, &s.character.name);
            super::send_response(sock, peer, &None, &[0x31, 5, 25], "MAGE_ARMOR_CONSUMED").await;
        }
        // Equipment mirror reflects only onto players (owner decision), never monsters.
        let mut attack = vec![
            0x08,
            1,
            if s.skills.hp == 0 {
                2
            } else if amount > 0 {
                1
            } else {
                0
            },
        ];
        attack.extend(strike.npc.to_le_bytes());
        attack.extend(s.player_id.to_le_bytes());
        if amount > 0 {
            super::send_response(
                sock,
                peer,
                &None,
                &s.skills.hp_packet_from(strike.npc),
                "NPC_DAMAGE",
            )
            .await;
            s.sitting = false;
        }
        if old_mana != s.skills.mana {
            super::send_response(
                sock,
                peer,
                &None,
                &s.skills.mana_packet(),
                "NPC_DAMAGE_MANA",
            )
            .await;
        }
        if spell.is_none() {
            super::send_response(sock, peer, &None, &attack, "NPC_ATTACK").await;
        } else {
            for (packet, name) in spell_outcome.packets() {
                super::send_response(sock, peer, &None, &packet, name).await;
            }
            if spell_outcome.stunned {
                let mut stop = vec![0x06];
                stop.extend(s.player_id.to_le_bytes());
                stop.extend(s.position.x.to_le_bytes());
                stop.extend(s.position.z.to_le_bytes());
                stop.extend(s.position.y.to_le_bytes());
                stop.extend(0u16.to_le_bytes());
                stop.push(0);
                lobby
                    .social
                    .lock()
                    .unwrap()
                    .broadcast_visual(s.player_id, None, None, &stop);
            }
        }
        refresh(s, lobby.skills.as_ref(), lobby.combat.as_ref());
        if s.skills.hp == 0 {
            s.pending_cast = None;
            s.merchant = None;
            s.anvil = None;
            s.npc_dialog = None;
            let mut dead = vec![0x11];
            dead.extend(s.player_id.to_le_bytes());
            super::send_response(sock, peer, &None, &dead, "PLAYER_DEAD").await;
            if experience.is_some() {
                let packet = crate::death::packet(level_changed, s);
                super::send_response(sock, peer, &None, &packet, "DEATH_EXPERIENCE").await;
            }
            // Bystanders, trades, merchants and challenges learn of the death too.
            lobby.social.lock().unwrap().announce_death(s.player_id);
        }
        world.observe(s, now);
        tracing::info!(%peer,npc=strike.npc,amount,hp=s.skills.hp,"monster attack applied");
    }
}

/// Effects of one monster spell on its victim, decided inside the save transaction.
#[derive(Default)]
struct SpellOutcome {
    periodic: Option<u32>,
    debuff: Option<npc_magic::Debuff>,
    stunned: bool,
    heal_monster: u32,
}

impl SpellOutcome {
    fn packets(&self) -> Vec<(Vec<u8>, &'static str)> {
        let mut out = Vec::new();
        if let Some(key) = self.periodic {
            out.push((
                vec![0x5e, 2, skills::damage_status(key), 1],
                "NPC_SPELL_DOT",
            ));
        }
        if let Some(debuff) = self.debuff {
            if debuff.category == 20 {
                out.push((vec![0x5e, 2, 4, 1], "NPC_SPELL_BLIND"));
            }
            if matches!(debuff.category, 6 | 40 | 47) {
                out.push((vec![0x5e, 2, 3, 1], "NPC_SPELL_SLOW"));
            }
        }
        if self.stunned {
            out.push((vec![0x5e, 2, 3, 1], "NPC_SPELL_STUN"));
        }
        out
    }
}

/// Applies a monster spell's mana change, damage-over-time, debuff and stun.
/// Death clears nothing here; the caller clears temporary effects afterwards.
fn apply_monster_spell(
    next: &mut skills::State,
    hit: &npc_magic::Hit,
    amount: u16,
    now: u64,
    catalog: Option<&skills::Catalog>,
) -> SpellOutcome {
    let mut out = SpellOutcome::default();
    if hit.absorb || hit.drain_percent > 0 {
        out.heal_monster = u32::from(amount);
    }
    if hit.mana != 0 {
        next.mana =
            (i32::from(next.mana) + i32::from(hit.mana)).clamp(0, i32::from(next.max_mana)) as u16;
    }
    if next.hp == 0 {
        return out;
    }
    if let Some((per_tick, duration_ms, element)) = hit.dot {
        out.periodic = next.track_periodic_damage(
            element,
            skills::Periodic {
                amount: per_tick,
                next: now + 2000,
                until: now + duration_ms,
            },
        );
    }
    let blocked = next.buffs.get(&29).is_some_and(|b| now < b.until)
        || next.buffs.get(&30).is_some_and(|b| now < b.until);
    if let Some(debuff) = hit.debuff
        && !blocked
        && debuff.duration_ms > 0
    {
        crate::travel::suspend_scroll_for_debuff(next, debuff.category, now, catalog);
        next.buffs.insert(
            debuff.category,
            skills::Buff {
                skill: hit.skill,
                until: now + debuff.duration_ms,
            },
        );
        out.debuff = Some(debuff);
    }
    if hit.stun_ms > 0 && !blocked && !next.buffs.get(&47).is_some_and(|b| now < b.until) {
        next.buffs.insert(
            47,
            skills::Buff {
                skill: hit.skill,
                until: now + hit.stun_ms,
            },
        );
        out.stunned = true;
    }
    out
}

pub(crate) fn absorb_damage_public(
    state: &mut skills::State,
    amount: u16,
    catalog: Option<&skills::Catalog>,
) -> u16 {
    absorb_damage(state, amount, catalog)
}

fn absorb_damage(state: &mut skills::State, amount: u16, catalog: Option<&skills::Catalog>) -> u16 {
    let Some(row) = state
        .buffs
        .get(&31)
        .filter(|b| skills::now_ms() < b.until)
        .and_then(|b| catalog.and_then(|c| c.effects.get(&(4, b.skill))))
    else {
        return amount;
    };
    let percent = combat::integer(row, 25).clamp(0, 100) as u32;
    let cost = if percent == 15 { 4 } else { 1 };
    let absorbed = (u32::from(amount) * percent / 100).min(u32::from(state.mana) / cost);
    let mana = absorbed * cost;
    state.mana = state.mana.saturating_sub(mana.min(65535) as u16);
    amount.saturating_sub(absorbed as u16)
}

pub(crate) async fn training_command(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    text: &[u8],
) -> bool {
    if !crate::admin::is_admin(&lobby.db.lock().unwrap(), account, session.character.slot)
        .unwrap_or(false)
    {
        return false;
    }
    let Some(amount) = std::str::from_utf8(text)
        .ok()
        .map(str::trim)
        .and_then(|text| {
            text.strip_prefix("hurt ")
                .or_else(|| text.strip_prefix("/hurt "))
        })
        .map(str::trim)
        .and_then(|text| text.parse::<u16>().ok())
    else {
        return false;
    };
    let result = {
        let db = lobby.db.lock().unwrap();
        skills::load(&db, account, session.character.slot).and_then(|mut next| {
            let amount = damage_received(
                absorb_damage(&mut next, amount, lobby.skills.as_ref()),
                session,
            );
            let delta = amount.min(next.hp.saturating_sub(1));
            next.hp -= delta;
            skills::save(&db, account, session.character.slot, &next)?;
            Ok((next, delta))
        })
    };
    if let Ok((next, delta)) = result {
        session.skills = next;
        super::send_response(
            sock,
            peer,
            &None,
            &session.skills.mana_packet(),
            "TRAINING_DAMAGE_MANA",
        )
        .await;
        refresh(session, lobby.skills.as_ref(), lobby.combat.as_ref());
        super::send_response(
            sock,
            peer,
            &None,
            &session.skills.hp_packet(-(delta as i16)),
            "TRAINING_DAMAGE",
        )
        .await;
        super::send_response(
            sock,
            peer,
            &None,
            &inventory::attributes(&session.combat, 2),
            "TRAINING_ATTRIBUTES",
        )
        .await;
        tracing::info!(account, amount, "training damage applied");
        let notice = format!(
            "Training damage: {delta}. HP: {}/{}.",
            session.skills.hp, session.skills.max_hp
        );
        let packet = crate::chat::packet(
            7,
            session.character.nation(),
            u16::MAX,
            "",
            notice.as_bytes(),
        );
        super::send_response(sock, peer, &None, &packet, "TRAINING_NOTICE").await;
    }
    true
}

/// 1453 MagicInstance.cpp:1426: Rogue Critical Point (category 19) has a 50%
/// chance to double Minor Healing.
pub(crate) fn critical_point(session: &Session, skill: u32, now: u64) -> bool {
    matches!(skill, 108705 | 208705)
        && session.skills.buffs.get(&19).is_some_and(|b| now < b.until)
        && now.wrapping_mul(6364136223846793005).is_multiple_of(2)
}

pub(crate) fn apply_friendly(
    lobby: &Lobby,
    session: &Session,
    spell: &skills::Spell,
    state: &mut skills::State,
) -> Result<Vec<u8>, &'static str> {
    let catalog = lobby.skills.as_ref().ok_or("Skill data unavailable.")?;
    let row = catalog
        .effects
        .get(&(spell.types[0], spell.id))
        .ok_or("Effect data unavailable.")?;
    let heal = spell.types == [3, 0];
    let category = (spell.types == [4, 0]).then(|| combat::integer(row, 1) as u8);
    let cure = (spell.types == [5, 0]).then(|| combat::integer(row, 1));
    let now = skills::now_ms();
    let mut removed = Vec::new();

    if cure == Some(1) {
        state.periodic.retain(|_, effect| effect.amount >= 0);
    } else if cure == Some(2) {
        state.buffs.retain(|category, buff| {
            let debuff = *category < crate::travel::SUSPENDED_SCROLL_OFFSET
                && catalog
                    .spells
                    .get(&buff.skill)
                    .is_some_and(|s| s.types.contains(&4) && matches!(s.moral, 7 | 10 | 12));
            if debuff {
                removed.push(*category);
            }
            !debuff
        });
        for category in &removed {
            crate::travel::restore_suspended_scroll(state, *category, now);
        }
    } else if heal {
        let mut amount = combat::integer(row, 3) as u16;
        if critical_point(session, spell.id, now) {
            amount = amount.saturating_mul(2);
        }
        recover(
            state,
            if combat::integer(row, 2) == 14 {
                1
            } else {
                combat::integer(row, 2)
            },
            amount,
        );
        let duration = combat::integer(row, 5).max(0) as u64;
        if duration >= 2 {
            let amount = if combat::integer(row, 2) == 14 {
                let level = f64::from(session.progress.level);
                (level * (1.0 + level / 30.0)) as i16 + 3
            } else {
                (combat::integer(row, 4) / (duration as i32 / 2)).clamp(0, 32767) as i16
            };
            if state.periodic.contains_key(&spell.id) {
                return Err("This recovery effect is already active.");
            }
            state.periodic.insert(
                spell.id,
                skills::Periodic {
                    amount,
                    next: now + 2000,
                    until: now + duration * 1000,
                },
            );
        }
    } else {
        let kind = category.unwrap();
        if state.buffs.get(&kind).is_some_and(|buff| now < buff.until) {
            return Err("A buff of this category is already active.");
        }
        state.buffs.insert(
            kind,
            skills::Buff {
                skill: spell.id,
                until: now + combat::integer(row, 3).max(0) as u64 * 1000,
            },
        );
        if matches!(kind, 1 | 7) {
            let stats = effective(session, state, Some(catalog), lobby.combat.as_ref());
            let previous = (state.hp, state.max_hp);
            state.set_limits(stats.hp, stats.mp);
            if kind == 1 {
                state.hp = previous
                    .0
                    .saturating_add(stats.hp.saturating_sub(previous.1))
                    .min(stats.hp);
            }
        }
    }
    Ok(removed)
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    spell: &skills::Spell,
    target: u16,
) -> Option<Result<(), &'static str>> {
    let catalog = lobby.skills.as_ref()?;
    let row = catalog.effects.get(&(spell.types[0], spell.id));
    let heal = spell.types == [3, 0]
        && row.is_some_and(|row| {
            matches!(combat::integer(row, 2), 1 | 2 | 14)
                && combat::integer(row, 3) >= 0
                && (combat::integer(row, 3) > 0 || combat::integer(row, 4) > 0)
        });
    let category = if spell.types == [4, 0] {
        row.map(|row| combat::integer(row, 1) as u8)
    } else {
        None
    };
    let cure = if spell.types == [5, 0] {
        row.map(|row| combat::integer(row, 1))
            .filter(|kind| matches!(kind, 1 | 2))
    } else {
        None
    };
    let supported = heal
        || cure.is_some()
        || category.is_some_and(|kind| {
            matches!(
                kind,
                1 | 2 | 4 | 5 | 7 | 8 | 9 | 10 | 18 | 19 | 23 | 28 | 30 | 31
            ) || matches!(kind, 6 | 11 | 13 | 14 | 15 | 16) && spell.skill_group == 0
                || kind == 25
                    && matches!(session.character.class % 100, 3 | 9 | 10)
                    && (5..=7).contains(&(spell.skill_group % 10))
        });
    if !supported {
        return None;
    }
    let form = crate::transformation::appearance(session);
    if spell.skill_group == 0
        && spell.types == [4, 0]
        && form != 1
        && !crate::transformation::npc_form(form)
    {
        return Some(Err(
            "Buff scrolls cannot be used in a monster transformation.",
        ));
    }
    if target != session.player_id
        && !(target == u16::MAX && (spell.moral == 6 || spell.skill_group == 0 && spell.moral == 4))
    {
        return Some(Err(
            "Friendly effects on other players are not implemented yet.",
        ));
    }
    if !matches!(spell.moral, 1 | 2 | 4 | 6) {
        return Some(Err("This utility's target rules are unavailable."));
    }
    let mut removed = Vec::new();
    let result = resources::commit(lobby, account, session.character.slot, spell, 1, |state| {
        removed = apply_friendly(lobby, session, spell, state)?;
        Ok(())
    });
    match result {
        Ok(paid) => {
            resources::sync(sock, peer, lobby, account, session, paid).await;
            let now = skills::now_ms();
            for category in removed {
                if category == 32 {
                    let mut hub = lobby.social.lock().unwrap();
                    for slot in [6usize, 8usize] {
                        let item = session.equipment[slot];
                        if item.id != 0 {
                            let pkt = crate::pvp::user_look_change(
                                session.player_id,
                                slot as u8,
                                item.id,
                                item.durability,
                            );
                            hub.broadcast_visual(
                                session.player_id,
                                None,
                                Some(session.player_id),
                                &pkt,
                            );
                            hub.send(session.player_id, pkt);
                        }
                    }
                }
                super::send_response(sock, peer, &None, &[0x31, 5, category], "CURSE_REMOVED")
                    .await;
                if let Some(scroll) = session.skills.buffs.get(&category).copied()
                    && now < scroll.until
                {
                    let pkt = buff_restore_packet(session.player_id, scroll, now);
                    super::send_response(sock, peer, &None, &pkt, "SCROLL_REINSTATED").await;
                }
            }
            if cure == Some(1) {
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &skills::DAMAGE_DURATION_EXPIRED,
                    "DISEASE_REMOVED",
                )
                .await;
            }
            let cleared_statuses: &[u8] = match cure {
                Some(1) => &[1, 2],
                Some(2) => &[3, 4],
                _ => &[],
            };
            for &status in cleared_statuses {
                super::send_response(sock, peer, &None, &[0x5e, 2, status, 0], "STATUS_REMOVED")
                    .await;
            }
            refresh(session, Some(catalog), lobby.combat.as_ref());
            super::send_response(
                sock,
                peer,
                &None,
                &inventory::attributes(&session.combat, 2),
                "UTILITY_ATTRIBUTES",
            )
            .await;
            super::send_response(
                sock,
                peer,
                &None,
                &skills::effect(spell.id, session.player_id),
                "UTILITY_EFFECT",
            )
            .await;
            tracing::info!(%peer,id=spell.id,heal,category,"rogue utility applied");
            Some(Ok(()))
        }
        Err(reason) => Some(Err(reason)),
    }
}

fn recover(state: &mut skills::State, kind: i32, amount: u16) {
    match kind {
        1 => state.hp = state.hp.saturating_add(amount).min(state.max_hp),
        2 => state.mana = state.mana.saturating_add(amount).min(state.max_mana),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mana_shield_never_absorbs_more_than_the_available_mp_can_pay() {
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_4.tbl").exists() {
            return;
        }
        let catalog = skills::Catalog::load(&game).unwrap();
        for skill in [110815, 210815] {
            for (mana, damage, remaining_mana) in [
                (1000, 850, 400),
                (603, 850, 3),
                (12, 997, 0),
                (3, 1000, 3),
                (0, 1000, 0),
            ] {
                let mut state = skills::State {
                    mana,
                    ..Default::default()
                };
                state.buffs.insert(
                    31,
                    skills::Buff {
                        skill,
                        until: skills::now_ms() + 40000,
                    },
                );
                assert_eq!(absorb_damage(&mut state, 1000, Some(&catalog)), damage);
                assert_eq!(state.mana, remaining_mana);
                state.buffs.get_mut(&31).unwrap().until = 0;
                assert_eq!(absorb_damage(&mut state, 1000, Some(&catalog)), 1000);
            }
        }
    }
}

#[cfg(test)]
mod monster_spell_tests {
    use super::*;

    #[test]
    fn monster_spell_applies_dot_debuff_stun_mana_and_respects_immunity_and_death() {
        let now = 1_000_000;
        let hit = npc_magic::Hit {
            skill: 300135,
            mana: -30,
            dot: Some((-50, 20_000, 6)),
            debuff: Some(npc_magic::Debuff {
                category: 5,
                duration_ms: 300_000,
                speed: 0,
            }),
            stun_ms: 2000,
            ..Default::default()
        };
        let mut state = skills::State::default();
        let out = apply_monster_spell(&mut state, &hit, 0, now, None);
        assert_eq!(state.mana, 70);
        assert!(out.periodic.is_some());
        assert_eq!(state.periodic.values().next().unwrap().amount, -50);
        assert_eq!(state.buffs[&5].skill, 300135);
        assert_eq!(state.buffs[&5].until, now + 300_000);
        assert!(out.stunned && state.buffs[&47].until == now + 2000);
        assert_eq!(out.packets().len(), 2, "DoT status and stun status");

        // Immunity buffs 29/30 block debuffs and stuns, not damage over time.
        let mut immune = skills::State::default();
        immune.buffs.insert(
            29,
            skills::Buff {
                skill: 1,
                until: now + 5000,
            },
        );
        let out = apply_monster_spell(&mut immune, &hit, 0, now, None);
        assert!(out.periodic.is_some() && out.debuff.is_none() && !out.stunned);
        assert!(!immune.buffs.contains_key(&5) && !immune.buffs.contains_key(&47));

        // A killed victim gets no lingering effects; drains heal the monster.
        let mut dead = skills::State {
            hp: 0,
            ..Default::default()
        };
        let drain = npc_magic::Hit {
            drain_percent: 20,
            ..hit.clone()
        };
        let out = apply_monster_spell(&mut dead, &drain, 40, now, None);
        assert_eq!(out.heal_monster, 40);
        assert!(dead.periodic.is_empty() && dead.buffs.is_empty());
    }
}
