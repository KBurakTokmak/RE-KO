//! Source-based Mage transport and bounded player resource/control effects.
use crate::{
    combat, lobby::Lobby, movement::Position, resources, skills, social, world_entry::Session,
};
use std::net::SocketAddr;
use tokio::net::TcpStream;

fn active(s: &Session, category: u8) -> bool {
    s.skills
        .buffs
        .get(&category)
        .is_some_and(|b| skills::now_ms() < b.until)
}

fn effect(
    spell: &skills::Spell,
    caster: u16,
    target: u16,
    row: Option<&[reko_assets::CellValue]>,
) -> Vec<u8> {
    let mut packet = skills::effect(spell.id, caster);
    packet[8..10].copy_from_slice(&target.to_le_bytes());
    packet[12..14].copy_from_slice(&1u16.to_le_bytes());
    if let Some(row) = row {
        packet[16..18]
            .copy_from_slice(&(combat::integer(row, 3).clamp(0, 32767) as u16).to_le_bytes());
        packet[20..22]
            .copy_from_slice(&(combat::integer(row, 5).clamp(0, 200) as u16).to_le_bytes());
    }
    packet
}

fn notify(
    lobby: &Lobby,
    hub: &mut social::Hub,
    player: &social::Player,
    state: &skills::State,
    packet: Vec<u8>,
    drain: bool,
) {
    let id = player.s.player_id;
    hub.skill_refresh.insert(id);
    let stats = crate::utility::effective(
        &player.s,
        state,
        lobby.skills.as_ref(),
        lobby.combat.as_ref(),
    );
    if let Some(p) = hub.players.get_mut(&id) {
        p.s.skills = state.clone();
        p.s.combat = stats;
    }
    hub.send(id, packet);
    if drain {
        hub.send(id, state.mana_packet());
    } else {
        hub.send(id, crate::inventory::attributes(&stats, 2));
    }
}

struct GtdTerrain {
    size: usize,
    data: Vec<u8>,
}

impl GtdTerrain {
    fn load(source: &str) -> Option<Self> {
        let bytes = std::fs::read(reko_common::game_dir().join(source)).ok()?;
        let name_len =
            usize::try_from(u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?)).ok()?;
        let hdr = 4usize.checked_add(name_len)?;
        let version = u32::from_le_bytes(bytes.get(hdr..hdr.checked_add(4)?)?.try_into().ok()?);
        let size = usize::try_from(u32::from_le_bytes(
            bytes
                .get(hdr.checked_add(4)?..hdr.checked_add(8)?)?
                .try_into()
                .ok()?,
        ))
        .ok()?;
        let data_offset = hdr.checked_add(8)?;
        let data_len = size.checked_mul(size)?.checked_mul(8)?;
        if version != 0 || size < 2 || bytes.len() < data_offset.checked_add(data_len)? {
            return None;
        }
        Some(Self {
            size,
            data: bytes[data_offset..data_offset + data_len].to_vec(),
        })
    }

    fn sample(&self, x: u16, z: u16) -> Option<f32> {
        let fx = (f32::from(x) / 40.0).clamp(0.0, (self.size - 1) as f32);
        let fz = (f32::from(z) / 40.0).clamp(0.0, (self.size - 1) as f32);
        let ix = (fx.floor() as usize).min(self.size - 2);
        let iz = (fz.floor() as usize).min(self.size - 2);
        let tx = fx - ix as f32;
        let tz = fz - iz as f32;
        let h = |gx: usize, gz: usize| -> Option<f32> {
            let off = (gx * self.size + gz) * 8;
            let v = f32::from_le_bytes(self.data.get(off..off + 4)?.try_into().ok()?);
            v.is_finite().then_some(v)
        };
        let h00 = h(ix, iz)?;
        let h10 = h(ix + 1, iz)?;
        let h01 = h(ix, iz + 1)?;
        let h11 = h(ix + 1, iz + 1)?;
        let h0 = h00 + (h01 - h00) * tz;
        let h1 = h10 + (h11 - h10) * tz;
        Some(h0 + (h1 - h0) * tx)
    }
}

fn arena_interior_contains(pos: Position) -> bool {
    (1020..=1540).contains(&pos.x) && (980..=1540).contains(&pos.z)
}

fn blink_destination(
    s: &Session,
    origin: Position,
    radius: u16,
    extent: u64,
    source: Option<&str>,
) -> Result<Position, &'static str> {
    let max_steps = radius.max(1);
    let mut has_heading = false;
    let mut best = None;
    let terrain = source.and_then(GtdTerrain::load);
    let origin_h = terrain.as_ref().and_then(|t| t.sample(origin.x, origin.z));
    let mut prev_h = origin_h;
    let arena_inside = origin.zone == 48 && arena_interior_contains(origin);

    for step in 1..=max_steps {
        let Some(mut candidate) = s.movement.forward(origin, step) else {
            break;
        };
        has_heading = true;
        if u64::from(candidate.x) >= extent || u64::from(candidate.z) >= extent {
            break;
        }
        if arena_inside && !arena_interior_contains(candidate) {
            break;
        }
        if let (Some(t), Some(base_h), Some(last_h)) = (terrain.as_ref(), origin_h, prev_h) {
            let Some(h) = t.sample(candidate.x, candidate.z) else {
                break;
            };
            if h < -35.0 || (h - last_h).abs() > 1.2 || (h - base_h).abs() > 6.0 {
                break;
            }
            candidate.y = (h * 10.0).round().clamp(-32768.0, 32767.0) as i16;
            prev_h = Some(h);
        }
        best = Some(candidate);
    }

    if !has_heading {
        return Err("Move in the desired direction before using Blink.");
    }
    best.ok_or("There is an obstacle in the way.")
}

/// Gate / Escape (MAGIC_TYPE8 warp type 1): known 1453 behavior sends each
/// recipient to their own saved bind point in the current zone, else to the
/// zone's town start.
fn gate_destination(
    db: &rusqlite::Connection,
    account: &str,
    s: &Session,
) -> Result<Position, &'static str> {
    match crate::bind::respawn_point(db, account, s) {
        Ok(Some(position)) => Ok(position),
        Ok(None) => crate::town::start_position(db, s),
        Err(_) => Err("Bind point could not be loaded."),
    }
}

/// Bifrost zone, the only place the Chamber transport scrolls work.
const BIFROST_ZONE: u8 = 31;

/// Owner decision: no reference data names a destination for the Chamber of
/// Sin transport scrolls (client skills 490301-490307), so each warps inside
/// Bifrost to a point in the matching boss's spawn area (spawn rectangle
/// centers of the Ego, Glutton, Wratch, Sloth, Lust, Envy and Greed bosses;
/// spawn coordinates share the player coordinate units).
pub(crate) const BIFROST_CHAMBERS: [(u32, u16, u16); 7] = [
    (490301, 2270, 7685),
    (490302, 7975, 7885),
    (490303, 6435, 3670),
    (490304, 4530, 4625),
    (490305, 1605, 1620),
    (490306, 5025, 1465),
    (490307, 7880, 1795),
];

fn chamber_transport(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    spell: &skills::Spell,
    target: u16,
    (x, z): (u16, u16),
) -> Result<(resources::Paid, Option<Position>), &'static str> {
    if s.position.zone != BIFROST_ZONE {
        return Err("This scroll only works inside Bifrost.");
    }
    if active(s, 22) {
        return Err("Teleport is unavailable in this state or zone.");
    }
    if target != s.player_id {
        return Err("Invalid teleport target.");
    }
    let db = lobby.db.lock().unwrap();
    let source: Option<String> = db
        .query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='MAP_BOUNDS' AND rule_id=?1",
            [BIFROST_ZONE],
            |r| r.get(0),
        )
        .ok()
        .and_then(|d: String| serde_json::from_str::<serde_json::Value>(&d).ok())
        .and_then(|v| v["source"].as_str().map(str::to_owned));
    let y = source
        .as_deref()
        .and_then(GtdTerrain::load)
        .and_then(|t| t.sample(x, z))
        .map_or(0, |h| (h * 10.0).round().clamp(-32768.0, 32767.0) as i16);
    let destination = Position {
        zone: BIFROST_ZONE,
        x,
        z,
        y,
    };
    let tx = db
        .unchecked_transaction()
        .map_err(|_| "Unable to start teleport transaction.")?;
    let paid = resources::commit_in(
        &tx,
        account,
        s.character.slot,
        spell,
        1,
        lobby.combat.as_ref(),
        |_| Ok(()),
    )?;
    crate::movement::save(&tx, account, s.character.slot, destination)
        .map_err(|_| "Unable to save teleport destination.")?;
    tx.commit().map_err(|_| "Unable to commit teleport.")?;
    Ok((paid, Some(destination)))
}

pub(crate) fn transport(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    spell: &skills::Spell,
    target: u16,
) -> Result<(resources::Paid, Option<Position>), &'static str> {
    if let Some(&(_, x, z)) = BIFROST_CHAMBERS.iter().find(|c| c.0 == spell.id) {
        return chamber_transport(lobby, account, s, spell, target, (x, z));
    }
    let mut db = lobby.db.lock().unwrap();
    let (kind, radius) = match db.query_row(
        "SELECT data FROM world_reference_rules WHERE table_name='MAGIC_TYPE8' AND rule_id=?1",
        [spell.id],
        |r| r.get::<_, String>(0),
    ) {
        Ok(data) => {
            let rule: serde_json::Value =
                serde_json::from_str(&data).map_err(|_| "Invalid transport rule.")?;
            let value = |key: &str| {
                rule[key]
                    .as_str()
                    .and_then(|v| v.parse::<u16>().ok())
                    .or_else(|| rule[key].as_u64().and_then(|v| v.try_into().ok()))
                    .unwrap_or(0)
            };
            (value("WarpType"), value("Radius"))
        }
        Err(_) => match spell.id {
            // 1453 MAGIC_TYPE8.csv fallback for Priest Gate, Warrior Descent, Rogue Wild Advent.
            111700 | 112700 | 211700 | 212700 => (1, 100),
            105650 | 106650 | 205650 | 206650 => (25, 30),
            107770 | 108770 | 207770 | 208770 => (25, 40),
            // Known 1453 MAGIC_TYPE8 rows of the Call Party / Call Clan Members,
            // Bind and Teleport Friend scrolls (500106 has no row in the known data; it is the second Teleport
            // Friend item, enabled as a local owner-side inference).
            490042 | 490050 => (12, 10000),
            500022 => (1, 10000),
            500038 | 500106 => (25, 10000),
            _ => return Err("Original 1453 transport rules have not been imported."),
        },
    };
    if !matches!(kind, 1 | 12 | 20 | 25) || radius == 0 {
        return Err("Unsupported transport rule.");
    }
    if active(s, 22)
        || s.position.zone == 55
        || matches!(spell.moral, 6 | 15) && s.position.zone > 31
        || spell.id > 500000 && kind == 25 && s.position.zone > 21
    {
        return Err("Teleport is unavailable in this state or zone.");
    }
    // Lock order: the monster world before the database and the social hub
    // (see AGENTS.md), so the database lock is released for the target check.
    let monster = if kind == 25
        && !matches!(spell.moral, 3 | 4)
        && !crate::pvp::is_player_id(target)
    {
        drop(db);
        let world = lobby
            .monsters
            .as_ref()
            .ok_or("Combat targets unavailable.")?;
        let position =
            world.position_if_valid(target, s.position, f32::from(radius), s.character.nation())?;
        db = lobby.db.lock().unwrap();
        Some(position)
    } else {
        None
    };
    let mut hub = lobby.social.lock().unwrap();
    let group = hub.group(s.player_id);
    let mut recipients = Vec::new();
    if kind == 25 {
        // 1453 MagicInstance.cpp:2461-2476: Warrior Descent (moral=4, party member) & Rogue Wild Advent (moral=7, enemy).
        let destination = if spell.moral == 3 {
            // Scroll of Teleport Friend: any friendly player in this zone.
            let player = hub
                .players
                .get(&target)
                .filter(|_| target != s.player_id)
                .ok_or("Select a friendly player in this zone.")?;
            if !player.s.entered
                || player.s.zone_loading
                || player.s.skills.hp == 0
                || player.s.position.zone != s.position.zone
                || crate::pvp::is_hostile(&hub, s, &player.s)
                || !social::near(s.position, player.s.position, radius)
            {
                return Err("The selected friend cannot be reached.");
            }
            player.s.position
        } else if spell.moral == 4 {
            if target == s.player_id || !group.contains(&target) {
                return Err("Select a living party member in this zone.");
            }
            let player = hub
                .players
                .get(&target)
                .ok_or("The selected party member is offline.")?;
            if !player.s.entered
                || player.s.zone_loading
                || player.s.skills.hp == 0
                || player.s.position.zone != s.position.zone
                || !social::near(s.position, player.s.position, radius)
            {
                return Err("The selected party member is out of range.");
            }
            player.s.position
        } else if crate::pvp::is_player_id(target) {
            let enemy =
                crate::pvp::opponent(&hub, target).ok_or("The selected target is offline.")?;
            let seen = if hub.players.contains_key(&target) {
                hub.can_see_stealthed(s.player_id, target)
            } else {
                hub.can_see(s.player_id, target)
            };
            if !crate::pvp::is_hostile(&hub, s, enemy)
                || !seen
                || !social::near(s.position, enemy.position, radius)
            {
                return Err("The selected enemy is out of range or cannot be targeted.");
            }
            enemy.position
        } else {
            monster.ok_or("Combat targets unavailable.")?
        };
        recipients.push((
            social::Player {
                account: account.into(),
                s: s.clone(),
            },
            destination,
        ));
    } else if kind == 12 && target == u16::MAX && matches!(spell.moral, 6 | 15) {
        // Call Party / Call Clan Members: every living member of this zone.
        let members: Vec<u16> = if spell.moral == 15 {
            if s.clan.id == 0 {
                return Err("You do not belong to a clan.");
            }
            hub.players
                .values()
                .filter(|p| p.s.clan.id == s.clan.id)
                .map(|p| p.s.player_id)
                .collect()
        } else {
            group.clone()
        };
        let destination = s
            .movement
            .current_position(s.position, std::time::Instant::now());
        for id in members {
            if id == s.player_id || hub.transfers.contains_key(&id) {
                continue;
            }
            let Some(player) = hub.players.get(&id) else {
                continue;
            };
            if player.s.entered
                && !player.s.zone_loading
                && player.s.skills.hp > 0
                && !active(&player.s, 22)
                && player.s.position.zone == s.position.zone
                && player.s.position.zone != 55
            {
                recipients.push((player.clone(), destination));
            }
        }
        if recipients.is_empty() {
            return Err("No member can be summoned; the scroll was not used.");
        }
    } else if kind == 12 {
        if target == s.player_id || !group.contains(&target) {
            return Err("Select a living party member in this zone.");
        }
        let player = hub
            .players
            .get(&target)
            .ok_or("The selected party member is offline.")?
            .clone();
        if !player.s.entered
            || player.s.zone_loading
            || player.s.skills.hp == 0
            || active(&player.s, 22)
            || !social::near(s.position, player.s.position, radius)
            || hub.transfers.contains_key(&target)
        {
            return Err("The selected party member cannot be summoned.");
        }
        recipients.push((
            player,
            s.movement
                .current_position(s.position, std::time::Instant::now()),
        ));
    } else {
        if target != s.player_id && !(target == u16::MAX && spell.moral == 6) {
            return Err("Invalid teleport target.");
        }
        let destination = if kind == 20 {
            let origin = s
                .movement
                .current_position(s.position, std::time::Instant::now());
            let bounds: String = db.query_row("SELECT data FROM world_reference_rules WHERE table_name='MAP_BOUNDS' AND rule_id=?1",[s.position.zone],|r|r.get(0))
                .map_err(|_| "Original map bounds have not been imported.")?;
            let bounds: serde_json::Value =
                serde_json::from_str(&bounds).map_err(|_| "Invalid map bounds.")?;
            let extent = bounds["extent"]
                .as_u64()
                .filter(|v| *v > 0 && *v <= 65535)
                .ok_or("Invalid map bounds.")?;
            blink_destination(s, origin, radius, extent, bounds["source"].as_str())?
        } else {
            gate_destination(&db, account, s)?
        };
        recipients.push((
            social::Player {
                account: account.into(),
                s: s.clone(),
            },
            destination,
        ));
        if spell.moral == 6 {
            for id in group {
                if id == s.player_id || hub.transfers.contains_key(&id) {
                    continue;
                }
                let Some(player) = hub.players.get(&id) else {
                    continue;
                };
                if player.s.entered
                    && !player.s.zone_loading
                    && player.s.skills.hp > 0
                    && !active(&player.s, 22)
                    && social::near(s.position, player.s.position, radius)
                {
                    recipients.push((
                        player.clone(),
                        gate_destination(&db, &player.account, &player.s)?,
                    ));
                }
            }
        }
    }
    let tx = db
        .unchecked_transaction()
        .map_err(|_| "Unable to start teleport transaction.")?;
    let paid = resources::commit_in(
        &tx,
        account,
        s.character.slot,
        spell,
        1,
        lobby.combat.as_ref(),
        |_| Ok(()),
    )?;
    for (player, destination) in &recipients {
        crate::movement::save(&tx, &player.account, player.s.character.slot, *destination)
            .map_err(|_| "Unable to save teleport destination.")?;
    }
    tx.commit().map_err(|_| "Unable to commit teleport.")?;
    let mut own = None;
    for (player, destination) in recipients {
        if player.s.player_id == s.player_id {
            own = Some(destination)
        } else {
            hub.set_transfer(player.s.player_id, destination);
            hub.send(
                player.s.player_id,
                effect(spell, s.player_id, player.s.player_id, None),
            );
        }
    }
    Ok((paid, own))
}

fn player_effect(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    spell: &skills::Spell,
    payload: &[u8],
    category: u8,
) -> Result<resources::Paid, &'static str> {
    let target = u16::from_le_bytes([payload[8], payload[9]]);
    let catalog = lobby.skills.as_ref().ok_or("Skill data unavailable.")?;
    let drain = spell.types == [3, 0];
    let row = &catalog.effects[&(if drain { 3 } else { 4 }, spell.id)];
    let friendly = matches!(category, 2 | 8);
    let center = if spell.moral == 10 {
        if target != u16::MAX {
            return Err("Invalid area target.");
        }
        let x = i16::from_le_bytes([payload[10], payload[11]]);
        let z = i16::from_le_bytes([payload[14], payload[15]]);
        let center = Position {
            x: u16::try_from(i32::from(x) * 10).map_err(|_| "Invalid area coordinates.")?,
            z: u16::try_from(i32::from(z) * 10).map_err(|_| "Invalid area coordinates.")?,
            ..s.position
        };
        if !social::near(s.position, center, spell.range) {
            return Err("The ground target is too far away.");
        }
        center
    } else {
        s.position
    };
    let db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    let radius = if spell.moral == 10 {
        combat::integer(row, 2).clamp(0, 10000) as u16
    } else {
        spell.range
    };
    let players: Vec<_> = hub
        .players
        .values()
        .filter(|p| {
            (spell.moral == 10 || p.s.player_id == target)
                && social::near(center, p.s.position, radius)
                && if friendly {
                    p.s.player_id != s.player_id
                        && p.s.entered
                        && !p.s.zone_loading
                        && p.s.skills.hp > 0
                        && p.s.character.nation() == s.character.nation()
                        && crate::events::same_room(s, &p.s)
                        && hub.can_see(s.player_id, p.s.player_id)
                        && (spell.moral != 4
                            || hub.party(s.player_id).is_some()
                                && hub.party(s.player_id) == hub.party(p.s.player_id))
                } else {
                    crate::pvp::is_hostile(&hub, s, &p.s) && hub.can_see(s.player_id, p.s.player_id)
                }
        })
        .cloned()
        .collect();
    if players.is_empty() {
        return Err(if friendly {
            "Select a living friendly player within range."
        } else {
            "This spell requires an enemy player in a combat zone; it does not affect monsters."
        });
    }
    let tx = db
        .unchecked_transaction()
        .map_err(|_| "Unable to start player skill transaction.")?;
    let mut paid = resources::commit_in(
        &tx,
        account,
        s.character.slot,
        spell,
        1,
        lobby.combat.as_ref(),
        |_| Ok(()),
    )?;
    let mut changes = Vec::new();
    for player in players {
        let mut state = skills::load(&tx, &player.account, player.s.character.slot)
            .map_err(|_| "Unable to load target resources.")?;
        if state.hp == 0 {
            return Err("The target is dead.");
        }
        if !friendly
            && !drain
            && state
                .buffs
                .get(&29)
                .is_some_and(|b| skills::now_ms() < b.until)
        {
            if spell.moral == 10 {
                continue;
            }
            return Err("The target is protected against curses.");
        }
        if drain {
            let amount = combat::integer(row, 3).min(0).unsigned_abs().min(32767) as u16;
            state.mana = state.mana.saturating_sub(amount);
            paid.state.hp = paid
                .state
                .hp
                .saturating_add(amount / 2)
                .min(paid.state.max_hp);
        } else {
            let now = skills::now_ms();
            if friendly && state.buffs.get(&category).is_some_and(|b| now < b.until) {
                return Err("An effect of this category is already active.");
            }
            if !friendly {
                crate::travel::suspend_scroll_for_debuff(
                    &mut state,
                    category,
                    now,
                    lobby.skills.as_ref(),
                );
            }
            state.buffs.insert(
                category,
                skills::Buff {
                    skill: spell.id,
                    until: now + combat::integer(row, 3).max(0) as u64 * 1000,
                },
            );
        }
        skills::save_in(&tx, &player.account, player.s.character.slot, &state)
            .map_err(|_| "Unable to save target effect.")?;
        changes.push((player, state));
    }
    skills::save_in(&tx, account, s.character.slot, &paid.state)
        .map_err(|_| "Unable to save caster resources.")?;
    tx.commit().map_err(|_| "Unable to commit player skill.")?;
    for (player, state) in changes {
        let packet = effect(
            spell,
            s.player_id,
            player.s.player_id,
            (!drain).then_some(row.as_slice()),
        );
        let mut packet = packet;
        packet[10..12].copy_from_slice(&payload[10..12]);
        packet[14..16].copy_from_slice(&payload[14..16]);
        notify(lobby, &mut hub, &player, &state, packet, drain);
    }
    Ok(paid)
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    spell: &skills::Spell,
    payload: &[u8],
) -> Option<Result<(), &'static str>> {
    let catalog = lobby.skills.as_ref()?;
    let target = u16::from_le_bytes([payload[8], payload[9]]);
    if spell.types == [8, 0] {
        return Some(match transport(lobby, account, s, spell, target) {
            Err(reason) => Err(reason),
            Ok((paid, destination)) => {
                resources::sync(sock, peer, lobby, account, s, paid).await;
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &effect(spell, s.player_id, target, None),
                    "MAGE_TRANSPORT_EFFECT",
                )
                .await;
                if let Some(position) = destination {
                    let packet = crate::travel::begin(lobby, s, position);
                    super::send_response(sock, peer, &None, &packet, "MAGE_TRANSPORT").await;
                    crate::population::refresh(sock, peer, lobby, s).await;
                }
                Ok(())
            }
        });
    }
    if !matches!(s.character.class % 100, 3 | 9 | 10) {
        return None;
    }
    let category = catalog
        .effects
        .get(&(4, spell.id))
        .map_or(0, |row| combat::integer(row, 1) as u8);
    let drain = spell.types == [3, 0]
        && catalog
            .effects
            .get(&(3, spell.id))
            .is_some_and(|r| combat::integer(r, 2) == 16);
    if !drain
        && !(spell.types == [4, 0]
            && (matches!(category, 20 | 22 | 24)
                || matches!(category, 2 | 8) && target != s.player_id))
    {
        return None;
    }
    Some(
        match player_effect(lobby, account, s, spell, payload, category) {
            Err(reason) => Err(reason),
            Ok(paid) => {
                resources::sync(sock, peer, lobby, account, s, paid).await;
                let mut packet = payload.to_vec();
                packet[12..14].copy_from_slice(&1u16.to_le_bytes());
                super::send_response(sock, peer, &None, &packet, "MAGE_PLAYER_EFFECT").await;
                Ok(())
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn player_control_blocks_movement_and_targeted_attacks_until_expiry() {
        let Some((mut lobby, mut s)) = setup(1) else {
            return;
        };
        lobby.monsters = Some(std::sync::Arc::new(
            crate::monsters::World::load(&reko_common::game_dir()).unwrap(),
        ));
        s.base_combat.attack = 1000;
        s.base_combat.range = 3.0;
        s.base_combat.weapon_kind = 110;
        s.combat = s.base_combat;
        for (category, skill) in [(20, 110762), (22, 110674)] {
            s.skills.buffs.insert(
                category,
                skills::Buff {
                    skill,
                    until: skills::now_ms() + 15000,
                },
            );
        }
        skills::save(&lobby.db.lock().unwrap(), "MageFixture", 0, &s.skills).unwrap();
        let position = s.position;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut sock, peer) = listener.accept().await.unwrap();
        let mut world = Some(s);
        let account = Some("MageFixture");
        let mut movement = vec![6];
        movement.extend((position.x + 40).to_le_bytes());
        movement.extend(position.z.to_le_bytes());
        movement.extend(0i16.to_le_bytes());
        movement.extend(45i16.to_le_bytes());
        movement.push(0);
        crate::handle_game_payload(&mut sock, peer, &movement, &lobby, account, &mut world).await;
        assert_eq!(world.as_ref().unwrap().position, position);
        let hp = || {
            let p = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
            u32::from_le_bytes(p[8..12].try_into().unwrap())
        };
        let before = hp();
        let mut attack = vec![8, 1, 0];
        attack.extend(10000u16.to_le_bytes());
        attack.extend([110, 0, 0, 0]);
        crate::handle_game_payload(&mut sock, peer, &attack, &lobby, account, &mut world).await;
        assert_eq!(hp(), before);
        assert_eq!(world.as_ref().unwrap().next_attack, 0);
        let p = packet(world.as_ref().unwrap(), 110515, 10000, 1);
        crate::handle_game_payload(&mut sock, peer, &p, &lobby, account, &mut world).await;
        assert!(world.as_ref().unwrap().pending_cast.is_none());
        let s = world.as_ref().unwrap();
        let cancel = packet(s, 110674, s.player_id, 6);
        crate::handle_game_payload(&mut sock, peer, &cancel, &lobby, account, &mut world).await;
        assert!(world.as_ref().unwrap().skills.buffs.contains_key(&22));
        let s = world.as_mut().unwrap();
        assert_eq!(s.skills.mana, 10000);
        s.skills.expire(skills::now_ms() + 20000);
        skills::save(&lobby.db.lock().unwrap(), "MageFixture", 0, &s.skills).unwrap();
        crate::handle_game_payload(&mut sock, peer, &attack, &lobby, account, &mut world).await;
        assert!(hp() < before);
        crate::handle_game_payload(&mut sock, peer, &movement, &lobby, account, &mut world).await;
        assert_eq!(world.as_ref().unwrap().position.x, position.x + 40);
    }

    #[tokio::test]
    async fn blink_uses_only_validated_movement_heading_and_ignores_client_destination() {
        for nation in [1, 2] {
            let Some((lobby, mut s)) = setup(nation) else {
                return;
            };
            let id = u32::from(s.character.class) * 1000 + 774;
            let spell = &lobby.skills.as_ref().unwrap().spells[&id];
            assert!(transport(&lobby, "MageFixture", &s, spell, s.player_id).is_err());
            let now = std::time::Instant::now();
            let mut move_packet = vec![6];
            move_packet.extend(65000u16.to_le_bytes());
            move_packet.extend(s.position.z.to_le_bytes());
            move_packet.extend(0i16.to_le_bytes());
            move_packet.extend(45i16.to_le_bytes());
            move_packet.push(1);
            assert!(
                s.movement
                    .validate(&move_packet, s.position, now, 45)
                    .is_none()
            );
            assert!(s.movement.forward(s.position, 20).is_none());
            move_packet[1..3].copy_from_slice(&(s.position.x + 45).to_le_bytes());
            s.position = s
                .movement
                .validate(&move_packet, s.position, now, 45)
                .unwrap();
            let mut boundary = s.clone();
            boundary.position.x = 5110;
            assert!(
                transport(&lobby, "MageFixture", &boundary, spell, boundary.player_id).is_err()
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (mut sock, peer) = listener.accept().await.unwrap();
            for phase in [1, 3] {
                let mut p = packet(&s, id, s.player_id, phase);
                p[10..12].copy_from_slice(&6000u16.to_le_bytes());
                p[14..16].copy_from_slice(&6000u16.to_le_bytes());
                crate::magic::handle(
                    &mut sock,
                    peer,
                    &p,
                    &lobby,
                    Some("MageFixture"),
                    Some(&mut s),
                )
                .await;
            }
            assert!((3450..=3495).contains(&s.position.x));
            assert_eq!(s.position.z, 4000);
            assert_eq!(s.skills.mana, 10000 - spell.mana);
            assert_eq!(
                crate::movement::load(&lobby.db.lock().unwrap(), "MageFixture", 0).unwrap(),
                s.position
            );
            assert!(s.entered && !s.zone_loading);
        }
    }

    fn setup(nation: u8) -> Option<(Lobby, Session)> {
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
            return None;
        }
        let mut lobby = social::tests::lobby();
        lobby.skills = Some(skills::Catalog::load(&game).unwrap());
        let mut s = social::tests::player(&lobby, "MageFixture", nation, 80);
        s.character.class = if nation == 1 { 110 } else { 210 };
        s.position = Position {
            zone: 21,
            x: 3250,
            z: 4000,
            y: 0,
        };
        s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
        s.skills.set_limits(5000, 10000);
        let db = lobby.db.lock().unwrap();
        db.execute(
            "UPDATE lobby_characters SET class=?1 WHERE account='MageFixture'",
            [s.character.class],
        )
        .unwrap();
        skills::save(&db, "MageFixture", 0, &s.skills).unwrap();
        for quest in [53, 515, 516, 517] {
            db.execute(
                "INSERT INTO character_quests VALUES('MageFixture',0,?1,2)",
                [quest],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('MageFixture',0,20,379061000,1,20)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO world_town_starts VALUES(21,306,352,306,352,0,0,'fixture')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO world_reference_rules VALUES('MAP_BOUNDS',21,'{\"extent\":5120}')",
            [],
        )
        .unwrap();
        for (suffix, kind, radius) in [
            (4, 12, 10000),
            (15, 1, 10000),
            (35, 1, 10000),
            (774, 20, 20),
        ] {
            let id = u32::from(s.character.class) * 1000 + suffix;
            let row = serde_json::json!({"WarpType":kind,"Radius":radius});
            db.execute(
                "INSERT INTO world_reference_rules VALUES('MAGIC_TYPE8',?1,?2)",
                rusqlite::params![id, row.to_string()],
            )
            .unwrap();
        }
        drop(db);
        social::synchronize(&lobby, "MageFixture", &mut s);
        Some((lobby, s))
    }

    fn packet(s: &Session, id: u32, target: u16, phase: u8) -> Vec<u8> {
        let mut p = skills::effect(id, s.player_id);
        p[1] = phase;
        p[8..10].copy_from_slice(&target.to_le_bytes());
        if target == u16::MAX {
            p[10..12].copy_from_slice(&(s.position.x / 10).to_le_bytes());
            p[14..16].copy_from_slice(&(s.position.z / 10).to_le_bytes());
        }
        p
    }

    #[test]
    fn mage_transport_saves_party_positions_and_payment_atomically_and_rejects_bad_targets() {
        for nation in [1, 2] {
            let Some((lobby, mut s)) = setup(nation) else {
                return;
            };
            let mut member = social::tests::player(&lobby, "MageParty", nation, 50);
            member.position = s.position;
            member.skills.set_limits(1000, 1000);
            skills::save(&lobby.db.lock().unwrap(), "MageParty", 0, &member.skills).unwrap();
            social::synchronize(&lobby, "MageParty", &mut member);
            let prefix = u32::from(s.character.class) * 1000;
            let catalog = lobby.skills.as_ref().unwrap();
            let summon = &catalog.spells[&(prefix + 4)];
            assert!(transport(&lobby, "MageFixture", &s, summon, member.player_id).is_err());
            assert_eq!(
                skills::load(&lobby.db.lock().unwrap(), "MageFixture", 0)
                    .unwrap()
                    .mana,
                10000
            );
            lobby
                .social
                .lock()
                .unwrap()
                .parties
                .insert(s.player_id, vec![s.player_id, member.player_id]);
            let (paid, own) =
                transport(&lobby, "MageFixture", &s, summon, member.player_id).unwrap();
            assert!(own.is_none());
            assert_eq!(paid.state.mana, 10000 - summon.mana);
            assert_eq!(
                crate::movement::load(&lobby.db.lock().unwrap(), "MageParty", 0).unwrap(),
                s.position
            );
            assert!(transport(&lobby, "MageFixture", &s, summon, member.player_id).is_err());
            assert_eq!(
                lobby
                    .social
                    .lock()
                    .unwrap()
                    .transfers
                    .remove(&member.player_id),
                Some(s.position)
            );
            let escape = &catalog.spells[&(prefix + 35)];
            let (paid, own) = transport(&lobby, "MageFixture", &s, escape, u16::MAX).unwrap();
            let own = own.unwrap();
            assert_eq!((own.x, own.z), (3060, 3520));
            assert_eq!(
                crate::movement::load(&lobby.db.lock().unwrap(), "MageParty", 0).unwrap(),
                own
            );
            assert_eq!(paid.state.mana, 10000 - summon.mana - escape.mana);
            let mut poor = skills::load(&lobby.db.lock().unwrap(), "MageFixture", 0).unwrap();
            poor.mana = 0;
            skills::save(&lobby.db.lock().unwrap(), "MageFixture", 0, &poor).unwrap();
            let before =
                crate::movement::load(&lobby.db.lock().unwrap(), "MageFixture", 0).unwrap();
            assert!(
                transport(
                    &lobby,
                    "MageFixture",
                    &s,
                    &catalog.spells[&(prefix + 15)],
                    s.player_id
                )
                .is_err()
            );
            assert_eq!(
                crate::movement::load(&lobby.db.lock().unwrap(), "MageFixture", 0).unwrap(),
                before
            );
            s.skills.buffs.insert(
                22,
                skills::Buff {
                    skill: prefix + 674,
                    until: skills::now_ms() + 15000,
                },
            );
            assert!(
                transport(
                    &lobby,
                    "MageFixture",
                    &s,
                    &catalog.spells[&(prefix + 774)],
                    s.player_id
                )
                .is_err()
            );
        }
    }

    #[test]
    fn gate_and_escape_use_each_recipients_bind_point_in_the_current_zone() {
        let Some((lobby, s)) = setup(1) else {
            return;
        };
        let mut member = social::tests::player(&lobby, "MageParty", 1, 50);
        member.position = s.position;
        member.skills.set_limits(1000, 1000);
        skills::save(&lobby.db.lock().unwrap(), "MageParty", 0, &member.skills).unwrap();
        social::synchronize(&lobby, "MageParty", &mut member);
        lobby
            .social
            .lock()
            .unwrap()
            .parties
            .insert(s.player_id, vec![s.player_id, member.player_id]);
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',2100005,'{\"Type\":0,\"Belong\":0,\"byLife\":1,\"PosX\":400,\"PosZ\":500}')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO character_binds VALUES('MageFixture',0,21,5)",
                [],
            )
            .unwrap();
            // A bind saved in another zone is ignored.
            db.execute("INSERT INTO character_binds VALUES('MageParty',0,1,5)", [])
                .unwrap();
        }
        let prefix = u32::from(s.character.class) * 1000;
        let catalog = lobby.skills.as_ref().unwrap();
        let gate = &catalog.spells[&(prefix + 15)];
        let (_, own) = transport(&lobby, "MageFixture", &s, gate, s.player_id).unwrap();
        let own = own.unwrap();
        assert_eq!((own.zone, own.x, own.z), (21, 4000, 5000));
        let escape = &catalog.spells[&(prefix + 35)];
        let (_, own) = transport(&lobby, "MageFixture", &s, escape, u16::MAX).unwrap();
        assert_eq!(own.map(|p| (p.x, p.z)), Some((4000, 5000)));
        let moved = crate::movement::load(&lobby.db.lock().unwrap(), "MageParty", 0).unwrap();
        assert_eq!((moved.x, moved.z), (3060, 3520), "no bind here: town start");
    }

    #[test]
    fn player_only_mage_effects_preserve_npc_rules_and_commit_both_players() {
        for nation in [1, 2] {
            let Some((lobby, mut s)) = setup(nation) else {
                return;
            };
            let mut target = social::tests::player(&lobby, "EnemyFixture", 3 - nation, 80);
            s.position.zone = 71;
            target.position = s.position;
            s.skills.hp = 1000;
            target.skills.set_limits(5000, 5000);
            skills::save(&lobby.db.lock().unwrap(), "MageFixture", 0, &s.skills).unwrap();
            skills::save(&lobby.db.lock().unwrap(), "EnemyFixture", 0, &target.skills).unwrap();
            social::synchronize(&lobby, "MageFixture", &mut s);
            social::synchronize(&lobby, "EnemyFixture", &mut target);
            let prefix = u32::from(s.character.class) * 1000;
            let catalog = lobby.skills.as_ref().unwrap();
            let drain = &catalog.spells[&(prefix + 574)];
            assert!(
                player_effect(
                    &lobby,
                    "MageFixture",
                    &s,
                    drain,
                    &packet(&s, drain.id, 10000, 3),
                    0
                )
                .is_err()
            );
            assert_eq!(
                skills::load(&lobby.db.lock().unwrap(), "MageFixture", 0)
                    .unwrap()
                    .mana,
                10000
            );
            let paid = player_effect(
                &lobby,
                "MageFixture",
                &s,
                drain,
                &packet(&s, drain.id, target.player_id, 3),
                0,
            )
            .unwrap();
            assert_eq!(paid.state.hp, 2500);
            assert_eq!(
                skills::load(&lobby.db.lock().unwrap(), "EnemyFixture", 0)
                    .unwrap()
                    .mana,
                2000
            );
            assert!(
                player_effect(
                    &lobby,
                    "MageFixture",
                    &s,
                    drain,
                    &packet(&s, drain.id, target.player_id, 3),
                    0
                )
                .is_err()
            );
            for (suffix, category) in [(674, 22), (762, 20), (825, 24)] {
                let spell = &catalog.spells[&(prefix + suffix)];
                let request = packet(
                    &s,
                    spell.id,
                    if spell.moral == 10 {
                        u16::MAX
                    } else {
                        target.player_id
                    },
                    3,
                );
                player_effect(&lobby, "MageFixture", &s, spell, &request, category).unwrap();
                let mut persisted =
                    skills::load(&lobby.db.lock().unwrap(), "EnemyFixture", 0).unwrap();
                assert_eq!(persisted.buffs[&category].skill, spell.id);
                if category == 22 {
                    assert_eq!(persisted.speed(Some(catalog), skills::now_ms()), 1);
                }
                assert!(
                    persisted
                        .expire(skills::now_ms() + 20000)
                        .contains(&category)
                );
            }
            social::synchronize(&lobby, "EnemyFixture", &mut target);
            assert_eq!(target.skills.mana, 2000);
            assert!(target.skills.buffs.contains_key(&22));
            target.base_combat.resistance = [100; 6];
            let stats = crate::utility::effective(&target, &target.skills, Some(catalog), None);
            assert_eq!(stats.resistance, [80; 6]);
            let mut protected = skills::load(&lobby.db.lock().unwrap(), "EnemyFixture", 0).unwrap();
            protected.buffs.insert(
                29,
                skills::Buff {
                    skill: 112676,
                    until: skills::now_ms() + 10000,
                },
            );
            skills::save(&lobby.db.lock().unwrap(), "EnemyFixture", 0, &protected).unwrap();
            let before = skills::load(&lobby.db.lock().unwrap(), "MageFixture", 0)
                .unwrap()
                .mana;
            let control = &catalog.spells[&(prefix + 674)];
            lobby.db.lock().unwrap().execute(
                "DELETE FROM character_skill_cooldowns WHERE account='MageFixture' AND skill=?1",
                [control.id],
            ).unwrap();
            assert_eq!(
                player_effect(
                    &lobby,
                    "MageFixture",
                    &s,
                    control,
                    &packet(&s, control.id, target.player_id, 3),
                    22
                )
                .err(),
                Some("The target is protected against curses.")
            );
            assert_eq!(
                skills::load(&lobby.db.lock().unwrap(), "MageFixture", 0)
                    .unwrap()
                    .mana,
                before
            );
            let mut safe = s.clone();
            safe.position.zone = 21;
            assert!(
                player_effect(
                    &lobby,
                    "MageFixture",
                    &safe,
                    &catalog.spells[&(prefix + 674)],
                    &packet(&safe, prefix + 674, target.player_id, 3),
                    22
                )
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn original_level80_fire_and_three_armors_execute_through_socket_handler_for_both_nations()
     {
        for nation in [1, 2] {
            let Some((mut lobby, mut s)) = setup(nation) else {
                return;
            };
            lobby.monsters = Some(std::sync::Arc::new(
                crate::monsters::World::load(&reko_common::game_dir()).unwrap(),
            ));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (mut sock, peer) = listener.accept().await.unwrap();
            let prefix = u32::from(s.character.class) * 1000;
            let hp = || {
                let p = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
                u32::from_le_bytes(p[8..12].try_into().unwrap())
            };
            let before = hp();
            for phase in [1, 2, 3] {
                let p = packet(&s, prefix + 575, 10000, phase);
                crate::magic::handle(
                    &mut sock,
                    peer,
                    &p,
                    &lobby,
                    Some("MageFixture"),
                    Some(&mut s),
                )
                .await;
            }
            assert!(hp() < before);
            assert_eq!(
                s.skills.mana,
                10000 - lobby.skills.as_ref().unwrap().spells[&(prefix + 575)].mana
            );
            let after = hp();
            let p = packet(&s, prefix + 575, 10000, 3);
            crate::magic::handle(
                &mut sock,
                peer,
                &p,
                &lobby,
                Some("MageFixture"),
                Some(&mut s),
            )
            .await;
            assert_eq!(hp(), after);
            for suffix in [573, 673, 773] {
                s.skills.buffs.remove(&25);
                skills::save(&lobby.db.lock().unwrap(), "MageFixture", 0, &s.skills).unwrap();
                for phase in [1, 3] {
                    let p = packet(&s, prefix + suffix, s.player_id, phase);
                    crate::magic::handle(
                        &mut sock,
                        peer,
                        &p,
                        &lobby,
                        Some("MageFixture"),
                        Some(&mut s),
                    )
                    .await;
                }
                assert_eq!(s.skills.buffs[&25].skill, prefix + suffix);
            }
            let bag =
                crate::starter::inventory(&lobby.db.lock().unwrap(), "MageFixture", 0).unwrap();
            assert_eq!(bag[20].count, 17);
        }
    }

    #[test]
    fn blink_stops_before_arena_wall_and_steep_gtd_cliffs() {
        let Some((_lobby, mut s)) = setup(1) else {
            return;
        };
        let now = std::time::Instant::now();
        s.position = Position {
            zone: 48,
            x: 1500,
            z: 1200,
            y: 0,
        };
        let mut p = vec![6];
        p.extend(1520u16.to_le_bytes());
        p.extend(1200u16.to_le_bytes());
        p.extend(0i16.to_le_bytes());
        p.extend(45i16.to_le_bytes());
        p.push(1);
        let next = s.movement.validate(&p, s.position, now, 90).unwrap();
        s.position = next;
        let dest = blink_destination(&s, s.position, 20, 2560, None).unwrap();
        assert!(
            dest.x <= 1540 && dest.x >= 1520,
            "Blink must stop at the Arena wall instead of crossing into void: got {}",
            dest.x
        );
        if reko_common::game_dir().join("Zones/Moradon.gtd").exists() {
            let h = GtdTerrain::load("Zones/Moradon.gtd").and_then(|t| t.sample(3200, 4000));
            assert!(h.is_some_and(f32::is_finite));
        }
    }
}
