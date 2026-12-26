//! Applies the scheduled-event controller to the live world: notices, zone
//! eviction, temple waves, war NPCs, the siege artifact, and persisted rewards.
//!
//! Rewards are written to `character_event_rewards` in one transaction and then
//! delivered by each player's own session tick. A full bag or weight limit keeps
//! the reward queued (also across relogs and restarts) until space is free.
use crate::{
    events::{self, Action, Controller, Exit, Gates},
    lobby::Lobby,
    monsters::{EventTag, Restriction},
    movement::Position,
    starter,
    world_entry::Session,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Keepers and warders whose deaths decide a nation war in zones 61-63.
pub(crate) const WAR_NPCS: [u16; 6] = [11041, 21041, 11042, 21042, 11047, 21045];
/// Nereid monuments of zone 64.
const MONUMENTS: [u16; 3] = [24527, 24528, 24529];
const ARTIFACT: u16 = 541;
/// Fame value of a war captain (known 1453 `COMMAND_CAPTAIN`, native client
/// fame 100: a 0x58 authority change makes it show the captain rank).
pub(crate) const COMMAND_CAPTAIN: u8 = 100;
const CAPTAINS_PER_NATION: usize = 5;
const REWARD_RETRY: Duration = Duration::from_secs(5);
const FULL_RETRY: Duration = Duration::from_secs(60);
/// Delay between Border Defence War entries of clients on one host.
const BDW_SAME_HOST_STAGGER: Duration = Duration::from_secs(3);

/// Event state shared through the social hub (no extra lock order).
#[derive(Default)]
pub(crate) struct Shared {
    pub gates: Gates,
    /// Player deaths in the active war zone (Karus, El Morad).
    pub deaths: [u32; 2],
    /// Lowercase character names with queued rewards.
    pub pending: HashSet<String>,
    next_attempt: HashMap<String, Instant>,
    /// Names already told that their event Noah waits at the wallet cap.
    capped_told: HashSet<String>,
    /// Event repositioning per lowercase name, applied by the session tick
    /// while the player is still in that zone.
    moves: HashMap<String, Position>,
    /// Lowercase names marked by a one-time zone kick (known 1453
    /// `KickOutZoneUsers`, administrators included), consumed by the session tick.
    pub(crate) kicks: HashSet<String>,
    /// Border Defence War room per lowercase name; the session tick moves a
    /// newly assigned player into zone 84 and out again once released.
    pub bdw_rooms: HashMap<String, u16>,
    /// Earliest Border Defence War entry per lowercase name. Clients started
    /// from one PC share one client folder, and the native client opens map
    /// files without sharing, so their simultaneous zone-84 loads collide
    /// ("Invalid Map Files"); each further client of one host waits a little.
    pub bdw_entry_at: HashMap<String, Instant>,
    /// Opposite-nation kills inside a room.
    pub bdw_kills: Vec<events::BdwKill>,
    /// Natural bots signed up for or fighting in the Border Defence War
    /// (lowercase names), kept by `hunt_war`.
    pub bdw_bots: HashSet<String>,
    /// What a room paid to bots, by lowercase name: item and count.
    pub bot_rewards: Vec<(String, Vec<(u32, u32)>)>,
    /// Hits of players on fighting bots the squad has not applied yet.
    pub bot_blows: Vec<crate::pvp::BotBlow>,
    /// Assigned players who disconnected or relogged (out of the match).
    pub bdw_left: Vec<String>,
    /// Lowercase names of the current war captains. Known 1453 behavior keeps
    /// the rank only in the online session: it is gone after a relog.
    pub captains: HashSet<String>,
}

#[cfg(test)]
impl Shared {
    /// Makes every queued reward due on the next session tick.
    pub(crate) fn retry_now(&mut self) {
        self.next_attempt.clear();
    }
}

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_event_rewards (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
        item_id INTEGER NOT NULL, count INTEGER NOT NULL CHECK(count > 0),
        source TEXT NOT NULL, created TEXT NOT NULL,
        FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);
        CREATE INDEX IF NOT EXISTS character_event_rewards_owner ON character_event_rewards(account,slot);
        CREATE TABLE IF NOT EXISTS castle_siege_owner (
        castle INTEGER PRIMARY KEY CHECK(castle = 1),
        clan_id INTEGER NOT NULL, updated TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS war_last_result (
        id INTEGER PRIMARY KEY CHECK(id = 1),
        nation INTEGER NOT NULL CHECK(nation IN (1,2)),
        killer TEXT NOT NULL, updated TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS server_switches (
        name TEXT PRIMARY KEY, is_on INTEGER NOT NULL CHECK(is_on IN (0,1)));",
    )
}

/// Loads schedule, waves and the Delos owner. Running events never resume.
pub(crate) fn load(db: &Connection) -> anyhow::Result<Controller> {
    let mut controller = Controller::default();
    let mut q = db.prepare(
        "SELECT rule_id,data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' ORDER BY rule_id",
    )?;
    for row in q.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))? {
        let (id, data) = row?;
        match events::parse_entry(id, &data) {
            Ok(Some(entry)) => controller.schedule.push(entry),
            Ok(None) => {}
            Err(error) => tracing::error!(id, %error, "invalid event schedule row ignored"),
        }
    }
    let mut q = db.prepare(
        "SELECT rule_id,data FROM world_reference_rules WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST'",
    )?;
    let rows = q
        .query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    controller.waves = events::waves_from_rows(
        rows.into_iter()
            .filter_map(|(id, data)| serde_json::from_str(&data).ok().map(|v| (id, v))),
    );
    controller.bot_pvp_off = db
        .query_row(
            "SELECT is_on FROM server_switches WHERE name='bot_pvp'",
            [],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .is_some_and(|on| !on);
    controller.castle_owner = castle_owner(db)?;
    controller.last_winner = db
        .query_row("SELECT nation FROM war_last_result WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0);
    let rule: Option<String> = db
        .query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(rule) = rule {
        let brackets = db
            .prepare("SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' ORDER BY rule_id")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        match events::parse_bdw_rule(&rule, brackets.iter().map(String::as_str)) {
            Ok(rule) => controller.bdw_rule = Some(rule),
            Err(error) => tracing::error!(%error, "invalid Border Defence War rules ignored"),
        }
    }
    tracing::info!(
        scheduled = controller.schedule.len(),
        temple_brackets = controller.waves.len(),
        castle_owner = ?controller.castle_owner,
        bdw = controller.bdw_rule.is_some(),
        bot_pvp = !controller.bot_pvp_off,
        "event controller loaded"
    );
    Ok(controller)
}

pub(crate) fn castle_owner(db: &Connection) -> rusqlite::Result<Option<(u16, String)>> {
    db.query_row(
        "SELECT c.id,c.name FROM castle_siege_owner o JOIN clans c ON c.id=o.clan_id WHERE o.castle=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

pub(crate) fn pending_names(db: &Connection) -> rusqlite::Result<HashSet<String>> {
    db.prepare(
        "SELECT DISTINCT lower(c.name) FROM character_event_rewards r
         JOIN lobby_characters c ON c.account=r.account AND c.slot=r.slot",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

pub(crate) async fn run(lobby: std::sync::Arc<Lobby>) {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        tick(&lobby, chrono::Local::now().naive_local());
        // Not an event duty, but the same once-a-second server pass.
        crate::quest_rewards::settle_offline(&lobby);
        crate::clan_war::tick(&lobby);
    }
}

/// Feeds world input to the controller and applies its actions.
pub(crate) fn tick(lobby: &Lobby, now: chrono::NaiveDateTime) {
    // The controller lock is held from input to applied actions, so an operator
    // command never interleaves with a tick (order: events, then the monster
    // world, database and social hub).
    let mut c = lobby.events.lock().unwrap();
    let (deaths, alive) = lobby.monsters.as_ref().map_or((Vec::new(), 0), |w| {
        (w.take_event_deaths(), w.event_alive(EventTag::Temple))
    });
    let (pvp_deaths, killers, presence, bdw_kills, bdw_left) = {
        let mut hub = lobby.social.lock().unwrap();
        let presence: Vec<events::Presence> = hub
            .players
            .values()
            .map(|p| events::Presence {
                key: p.s.character.name.to_ascii_lowercase(),
                zone: p.s.position.zone,
                room: p.s.event_room,
                level: p.s.progress.level,
                ready: p.s.entered && !p.s.zone_loading && p.s.skills.hp > 0,
            })
            .chain(war_bots(&hub).map(|s| events::Presence {
                key: s.character.name.to_ascii_lowercase(),
                zone: s.position.zone,
                room: s.event_room,
                level: s.progress.level,
                ready: s.skills.hp > 0,
            }))
            .collect();
        let killers: Vec<_> = deaths
            .iter()
            .map(|d| {
                d.killer
                    .as_deref()
                    .and_then(|name| hub.named(name))
                    .map(|id| &hub.players[&id].s)
                    .map(|s| (s.character.name.clone(), s.clan.id, s.clan.name.clone()))
            })
            .collect();
        (
            std::mem::take(&mut hub.events.deaths),
            killers,
            presence,
            std::mem::take(&mut hub.events.bdw_kills),
            std::mem::take(&mut hub.events.bdw_left),
        )
    };
    // Killers who went offline keep their credit through the attacker's clan.
    let killers: Vec<(String, u16, String)> = deaths
        .iter()
        .zip(killers)
        .map(|(death, killer)| match killer {
            Some(killer) if killer.1 != 0 => killer,
            killer => {
                let name = killer
                    .map(|k| k.0)
                    .or_else(|| death.killer.clone())
                    .unwrap_or_default();
                let clan = death.attacker.map_or(0, |(_, clan)| clan);
                let clan_name = if clan == 0 {
                    String::new()
                } else {
                    lobby
                        .db
                        .lock()
                        .unwrap()
                        .query_row("SELECT name FROM clans WHERE id=?1", [clan], |r| r.get(0))
                        .unwrap_or_default()
                };
                (name, clan, clan_name)
            }
        })
        .collect();
    let (actions, gates, log) = {
        c.set_temple_alive(alive);
        c.add_deaths(pvp_deaths[0], pvp_deaths[1]);
        c.bdw_observe(&presence, &bdw_left);
        for kill in bdw_kills {
            c.bdw_kill(kill);
        }
        for (death, (name, clan_id, clan)) in deaths.iter().zip(killers) {
            match death.tag {
                EventTag::War => match death.captured_by {
                    Some(nation) => c.monument_captured(death.id, nation, "a Nereid Monument"),
                    None => c.war_npc_killed(death.nation, death.prototype, &name, &clan, now),
                },
                EventTag::Siege if death.prototype == ARTIFACT => {
                    c.artifact_destroyed(clan_id, &clan, now)
                }
                EventTag::Bdw => c.bdw_monument_destroyed(death.id, now),
                _ => {}
            }
        }
        let mut actions = c.take_actions();
        actions.extend(c.tick(now));
        (actions, c.gates(), c.take_log())
    };
    for line in log {
        tracing::warn!("{line}");
    }
    publish(lobby, gates);
    apply(lobby, &mut c, actions);
    crate::war_gates::sync(lobby, &c, now);
}

/// The natural bots signed up for or fighting in the Border Defence War.
fn war_bots(hub: &crate::social::Hub) -> impl Iterator<Item = &Session> {
    let named = &hub.events.bdw_bots;
    hub.hunters.values().map(|h| &h.session).filter(move |s| {
        !named.is_empty() && named.contains(&s.character.name.to_ascii_lowercase())
    })
}

/// Runs an operator command and applies its actions immediately.
pub(crate) fn command(lobby: &Lobby, text: &str) -> Vec<String> {
    let now = chrono::Local::now().naive_local();
    let mut c = lobby.events.lock().unwrap();
    let lines = c.command(text, now);
    let actions = c.take_actions();
    publish(lobby, c.gates());
    apply(lobby, &mut c, actions);
    crate::war_gates::sync(lobby, &c, now);
    lines
}

/// `op pvp [on|off]`: shows or sets whether bots take part in PvP; players are
/// not affected. It is saved first, so it holds after a restart, and a failed
/// write changes nothing.
pub(crate) fn pvp_command(lobby: &Lobby, text: &str) -> String {
    let mut c = lobby.events.lock().unwrap();
    let on = match text.trim().to_ascii_lowercase().as_str() {
        "" | "status" => {
            let state = if c.bot_pvp_off { "off" } else { "on" };
            return format!("Bot PvP is {state}. Use op pvp on or op pvp off.");
        }
        "on" => true,
        "off" => false,
        _ => return "Use op pvp, op pvp on or op pvp off.".into(),
    };
    if c.bot_pvp_off != on {
        return format!("Bot PvP is already {}.", if on { "on" } else { "off" });
    }
    let saved = lobby.db.lock().unwrap().execute(
        "INSERT INTO server_switches(name,is_on) VALUES('bot_pvp',?1)
         ON CONFLICT(name) DO UPDATE SET is_on=excluded.is_on",
        [on],
    );
    if let Err(error) = saved {
        tracing::error!(%error, "PvP switch not saved");
        return "The PvP switch could not be saved; nothing changed.".into();
    }
    c.set_bot_pvp(on);
    publish(lobby, c.gates());
    if on {
        "Bot PvP switched on. Bots set out for Ardream and Ronark Land now, or within minutes of a Border Defence War, and join wars again.".into()
    } else {
        "Bot PvP switched off. Bots leave the PvP zones and join no new war; players are not affected.".into()
    }
}

/// Publishes zone policy under the database lock, so a temple sign-up (gate
/// check and fee in one database transaction) is ordered entirely before or
/// after the published stop.
fn publish(lobby: &Lobby, gates: Gates) {
    let _db = lobby.db.lock().unwrap();
    lobby.social.lock().unwrap().events.gates = gates;
}

/// Applies controller actions; the caller holds the controller lock.
pub(crate) fn apply(lobby: &Lobby, c: &mut Controller, actions: Vec<Action>) {
    for action in actions {
        let result = match action.clone() {
            Action::Announce(text) => {
                let packet = crate::operator_chat::announcement(&latin(&text));
                send_where(lobby, &packet, |_| true);
                Ok(())
            }
            Action::AnnounceTo { zone, nation, text } => {
                let packet = crate::operator_chat::announcement(&latin(&text));
                send_where(lobby, &packet, |s| scoped(s, zone, nation));
                Ok(())
            }
            Action::AnnounceLog { zone, text } => {
                let packet = crate::operator_chat::announcement_log(&latin(&text));
                send_where(lobby, &packet, |s| scoped(s, zone, None));
                Ok(())
            }
            Action::Notice { zone, nation, text } => {
                notice(lobby, zone, nation, &text);
                Ok(())
            }
            Action::SpawnWave(wave) => spawn_wave(lobby, wave),
            Action::Despawn(tag) => {
                if let Some(world) = &lobby.monsters {
                    world.despawn_event(tag);
                }
                Ok(())
            }
            Action::KickZone { zone } => {
                kick_zone(lobby, zone);
                Ok(())
            }
            Action::RewardZone {
                zone,
                items,
                source,
            } => reward(lobby, &items, source, |s| {
                s.position.zone == zone && s.skills.hp > 0
            }),
            Action::RewardNation {
                nation,
                zones,
                items,
                source,
            } => reward(lobby, &items, source, |s| {
                s.character.nation() == nation && zones.contains(&s.position.zone)
            }),
            Action::ArmWar { zone } => arm_war(lobby, c, zone),
            Action::SelectCaptains { zone } => select_captains(lobby, zone),
            Action::ClearCaptains => {
                clear_captains(lobby);
                Ok(())
            }
            Action::RecordWinner { winner, killer } => lobby
                .db
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO war_last_result(id,nation,killer,updated) VALUES(1,?1,?2,?3)
                     ON CONFLICT(id) DO UPDATE SET nation=?1,killer=?2,updated=?3",
                    rusqlite::params![
                        winner,
                        killer.unwrap_or_default(),
                        chrono::Local::now().to_rfc3339()
                    ],
                )
                .map(|_| ())
                .map_err(Into::into),
            Action::SpawnArtifact { owner } => spawn_artifact(lobby, owner),
            Action::CastleOwner { clan } => set_castle_owner(lobby, clan),
            Action::Invasion { zone, open } => {
                set_invasion(lobby, zone, open);
                Ok(())
            }
            Action::DelosReposition { owner } => delos_reposition(lobby, owner),
            Action::DelosAbility { battle } => {
                delos_ability(lobby, battle);
                if !battle {
                    // The siege is over: the next one needs fresh applications.
                    crate::siege_registration::reset(&lobby.db.lock().unwrap());
                    if let Some(world) = lobby.monsters.as_ref() {
                        world.set_siege_registered(None);
                    }
                }
                Ok(())
            }
            Action::Operator(text) => {
                operator_notice(lobby, &text);
                Ok(())
            }
            Action::BdwAssign { room, names } => {
                let mut hub = lobby.social.lock().unwrap();
                // The first client of each host enters at once; further
                // clients of the same host (one shared client folder) wait
                // so their native map loads do not collide (at most 15 s, well
                // inside the 30 s preparation).
                let now = Instant::now();
                let mut hosts: HashMap<std::net::IpAddr, u32> = HashMap::new();
                for name in names {
                    hub.events.bdw_entry_at.remove(&name);
                    if let Some(ip) = hub.named(&name).and_then(|id| hub.peer_ip(id)) {
                        let earlier = hosts.entry(ip).or_insert(0);
                        if *earlier > 0 {
                            hub.events.bdw_entry_at.insert(
                                name.clone(),
                                now + BDW_SAME_HOST_STAGGER * (*earlier).min(5),
                            );
                        }
                        *earlier += 1;
                    }
                    hub.events.bdw_rooms.insert(name, room);
                }
                Ok(())
            }
            Action::BdwRelease { names } => {
                let mut hub = lobby.social.lock().unwrap();
                for name in &names {
                    hub.events.bdw_rooms.remove(name);
                    hub.events.bdw_entry_at.remove(name);
                }
                Ok(())
            }
            Action::BdwTell { names, text } => {
                send_where(lobby, &crate::operator_chat::notice(&latin(&text)), |s| {
                    names.contains(&s.character.name.to_ascii_lowercase())
                });
                Ok(())
            }
            Action::BdwRoomNotice { room, text } => {
                send_where(lobby, &crate::operator_chat::notice(&latin(&text)), |s| {
                    s.event_room == room
                });
                Ok(())
            }
            Action::BdwSpawn {
                room,
                hp,
                armor,
                resistance,
                level,
                karus,
                elmorad,
            } => spawn_monuments(
                lobby,
                c,
                room,
                (hp, armor, resistance, level),
                [karus, elmorad],
            ),
            Action::BdwDefence { room, percent } => {
                if let Some(world) = &lobby.monsters {
                    let changed = world.set_room_defence(EventTag::Bdw, room, percent);
                    tracing::info!(
                        room,
                        percent,
                        changed,
                        "Border Defence War monument defence"
                    );
                }
                Ok(())
            }
            Action::BdwDespawnRoom { room } => {
                if let Some(world) = &lobby.monsters {
                    world.despawn_room(EventTag::Bdw, room);
                }
                Ok(())
            }
            Action::BdwTimer {
                room,
                seconds,
                native,
            } => {
                if native {
                    send_where(lobby, &bdw_timer(seconds), |s| s.event_room == room);
                }
                Ok(())
            }
            Action::BdwResult {
                room,
                winner,
                native,
            } => {
                if native && let Some(winner) = winner {
                    for nation in [1, 2] {
                        send_where(lobby, &bdw_result(nation == winner, winner), |s| {
                            s.event_room == room && s.character.nation() == nation
                        });
                    }
                }
                Ok(())
            }
            Action::BdwReward { room, names, items } => {
                reward(lobby, &items, events::BDW_SOURCE, |s| {
                    s.event_room == room
                        && s.position.zone == events::BDW_ZONE
                        && names.contains(&s.character.name.to_ascii_lowercase())
                })
            }
        };
        if let Err(error) = result {
            tracing::error!(?action, %error, "event action failed");
        }
    }
}

/// Marks every entered player in `zone` (administrators too) for a one-time
/// move out; the session tick consumes the mark.
fn kick_zone(lobby: &Lobby, zone: u8) {
    let mut hub = lobby.social.lock().unwrap();
    let names: Vec<String> = hub
        .players
        .values()
        .filter(|p| p.s.entered && p.s.position.zone == zone)
        .map(|p| p.s.character.name.to_ascii_lowercase())
        .collect();
    hub.events.kicks.extend(names);
}

fn set_invasion(lobby: &Lobby, zone: u8, open: bool) {
    tracing::info!(zone, open, "homeland invasion state");
    if let Some(world) = &lobby.monsters {
        world.set_guard_invaded(zone, open);
    }
    invade_homeland(lobby, zone, open);
}

/// Native zone ability of Delos: siege type 1 (members of different clans are
/// hostile) during the battle, siege-disabled otherwise.
pub(crate) fn delos_hostility(battle: bool) -> u8 {
    if battle { 3 } else { 6 }
}

/// The native zone ability packet for the session's zone and event state.
pub(crate) fn zone_ability(lobby: &Lobby, s: &Session) -> [u8; 7] {
    // Native tariff: 10 is neutral; Moradon and Delos use the castle rates.
    let tariff = crate::castle_tax::zone_tariff(&lobby.db.lock().unwrap(), s.position.zone);
    let battle = lobby.social.lock().unwrap().events.gates.siege_battle();
    let mut packet = s.zone_ability(battle);
    packet[5] = tariff as u8;
    packet
}

fn delos_ability(lobby: &Lobby, battle: bool) {
    let tariff = crate::castle_tax::zone_tariff(&lobby.db.lock().unwrap(), events::DELOS) as u8;
    let packet = crate::zone_rules::rule(events::DELOS)
        .ability_packet(Some(delos_hostility(battle)), tariff)
        .to_vec();
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && p.s.position.zone == events::DELOS)
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, &packet);
}

/// Sends a notice to online operators; the controller log records it.
fn operator_notice(lobby: &Lobby, text: &str) {
    let bytes: Vec<u8> = text.chars().take(240).map(|c| c as u8).collect();
    let packet = crate::operator_chat::notice(&bytes);
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && p.s.is_admin)
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, &packet);
}

/// Known 1453 behavior after the artifact falls: every non-admin in Delos is
/// re-placed, members of the new owner clan at the castle (by nation) and
/// everyone else at the Delos start position.
fn delos_reposition(lobby: &Lobby, owner: u16) -> anyhow::Result<()> {
    let start: (u16, u16, u16, u16) = lobby.db.lock().unwrap().query_row(
        "SELECT karus_x,karus_z,elmo_x,elmo_z FROM world_town_starts WHERE zone=?1",
        [events::DELOS],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut seed = crate::skills::now_ms();
    let mut hub = lobby.social.lock().unwrap();
    let players: Vec<(String, u8, u16)> = hub
        .players
        .values()
        .filter(|p| p.s.position.zone == events::DELOS && !p.s.is_admin)
        .map(|p| {
            (
                p.s.character.name.to_ascii_lowercase(),
                p.s.character.nation(),
                p.s.clan.id,
            )
        })
        .collect();
    for (name, nation, clan) in players {
        let (x, z) = if owner != 0 && clan == owner {
            let x = if nation == 1 { 455 } else { 555 };
            (
                x + (random(&mut seed) % 6) as u16,
                790 + (random(&mut seed) % 6) as u16,
            )
        } else if nation == 1 {
            (start.0, start.1)
        } else {
            (start.2, start.3)
        };
        let position = Position {
            zone: events::DELOS,
            x: x.saturating_mul(10),
            z: z.saturating_mul(10),
            y: 0,
        };
        hub.events.moves.insert(name, position);
    }
    Ok(())
}

pub(crate) fn notice(lobby: &Lobby, zone: Option<u8>, nation: Option<u8>, text: &str) {
    let bytes: Vec<u8> = text.chars().take(240).map(|c| c as u8).collect();
    let packet = crate::operator_chat::notice(&bytes);
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && scoped(&p.s, zone, nation))
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, &packet);
}

/// Zone and nation filter shared by the scoped announcements.
fn scoped(s: &Session, zone: Option<u8>, nation: Option<u8>) -> bool {
    zone.is_none_or(|z| s.position.zone == z) && nation.is_none_or(|n| s.character.nation() == n)
}

fn latin(text: &str) -> Vec<u8> {
    text.chars().take(240).map(|c| c as u8).collect()
}

/// Sends a packet to every entered player matching `filter`.
pub(crate) fn send_where(lobby: &Lobby, packet: &[u8], filter: impl Fn(&Session) -> bool) {
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && filter(&p.s))
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, packet);
}

/// Native event timer (`WIZ_BIFROST` 0x7B, monster-squad type 5, seconds).
pub(crate) fn bdw_timer(seconds: u16) -> Vec<u8> {
    let mut p = vec![0x7b, 5];
    p.extend(seconds.to_le_bytes());
    p
}

/// Native temple-event result (`WIZ_EVENT` 0x5F, finish 10): win 1 or lose
/// 2, then the winning side (1 Karus, 2 El Morad).
pub(crate) fn bdw_result(won: bool, winner: u8) -> Vec<u8> {
    let mut p = vec![0x5f, 10, if won { 1 } else { 2 }, 0, winner, 20];
    p.extend(0u32.to_le_bytes());
    p
}

/// Places a room's monuments (client boundary stones) near each side's start.
fn spawn_monuments(
    lobby: &Lobby,
    c: &mut Controller,
    room: u16,
    (hp, armor, resistance, level): (u32, u16, u16, u8),
    places: [[u16; 2]; 2],
) -> anyhow::Result<()> {
    let world = lobby
        .monsters
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("monster world unavailable"))?;
    let reserved = crate::gm_spawn::reserved_ids(&lobby.db.lock().unwrap())?;
    let mut placed = Vec::new();
    for (index, [x, z]) in places.into_iter().enumerate() {
        let nation = index as u8 + 1;
        let position = Position {
            zone: events::BDW_ZONE,
            x: x.saturating_mul(10),
            z: z.saturating_mul(10),
            y: 0,
        };
        let spawn = crate::population::Spawn {
            id: 0,
            monster: true,
            position,
            prototype: events::MONUMENT_PROTOTYPES[index],
            appearance: events::MONUMENT_LOOKS[index],
            name: if nation == 1 {
                "Karus Monument"
            } else {
                "El Morad Monument"
            }
            .into(),
            kind: 0,
            group: 0,
            nation,
            level,
            size: 100,
            weapons: [0; 2],
            direction: 0,
            bounds: [position.x, position.z, position.x, position.z],
            hp,
            armor,
            resistance: [resistance; 6],
            respawn_ms: 1000,
            regen_type: 1,
            move_type: 0,
            route: None,
        };
        // The crystal look exists in NPC_Looks; its model radius is not
        // imported, so the model check is skipped like map objects.
        let id = world.summon_in_room(
            spawn,
            &reserved,
            Some(EventTag::Bdw),
            Some(Restriction::Room { nation, room }),
            false,
            room,
        )?;
        placed.push((id, nation));
    }
    tracing::info!(room, ?placed, "Border Defence War monuments placed");
    c.bdw_set_monuments(room, &placed);
    Ok(())
}

/// A random point of the side's zone-84 start area.
pub(crate) fn bdw_start(db: &Connection, nation: u8) -> anyhow::Result<Position> {
    let (kx, kz, ex, ez, rx, rz): (u16, u16, u16, u16, u16, u16) = db.query_row(
        "SELECT karus_x,karus_z,elmo_x,elmo_z,range_x,range_z FROM world_town_starts WHERE zone=?1",
        [events::BDW_ZONE],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    let (x, z) = if nation == 1 { (kx, kz) } else { (ex, ez) };
    let mut seed = crate::skills::now_ms();
    let x = u64::from(x) + random(&mut seed) % (u64::from(rx) + 1);
    let z = u64::from(z) + random(&mut seed) % (u64::from(rz) + 1);
    Ok(Position {
        zone: events::BDW_ZONE,
        x: u16::try_from(x * 10)?,
        z: u16::try_from(z * 10)?,
        y: 0,
    })
}

/// Player chat command `bdw` (also `+bdw`): join or leave the sign-up queue.
pub(crate) fn bdw_chat(lobby: &Lobby, s: &Session, text: &[u8]) -> Option<Vec<u8>> {
    let word = text.trim_ascii();
    if !["bdw", "+bdw", "/bdw"]
        .iter()
        .any(|w| word.eq_ignore_ascii_case(w.as_bytes()))
    {
        return None;
    }
    // Outside the sign-up window (no event, or rooms already fighting) the
    // word is ordinary chat; the queue exists only while sign-up is open.
    let signup = lobby
        .social
        .lock()
        .unwrap()
        .events
        .gates
        .bdw
        .as_ref()?
        .signup;
    if !signup {
        return None;
    }
    let mut events = lobby.events.lock().unwrap();
    let reply = events.bdw_toggle(
        &s.character.name.to_ascii_lowercase(),
        &s.character.name,
        s.character.nation(),
        s.progress.level,
        s.is_admin,
        s.position.zone,
        s.skills.hp > 0,
    );
    if matches!(s.character.class % 100, 4 | 11 | 12) {
        events.bdw_mark_priest(&s.character.name.to_ascii_lowercase());
    }
    drop(events);
    Some(crate::operator_chat::notice(&latin(&reply)))
}

fn random(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed >> 33
}

/// Whether a monster of the temple can be reached from its middle: the summon
/// radius goes beyond the arena's walls, and one monster behind them would keep
/// the temple from ever being cleared. Without the zone's map: everywhere.
pub(crate) fn temple_floor(x: u16, z: u16) -> bool {
    static MAP: std::sync::LazyLock<crate::terrain::Terrain> = std::sync::LazyLock::new(|| {
        crate::terrain::Terrain::load(&reko_common::game_dir(), &[events::TEMPLE_ZONE])
    });
    let at = (f32::from(x) / 10.0, f32::from(z) / 10.0);
    !MAP.has_zone(events::TEMPLE_ZONE)
        || MAP.walkable(events::TEMPLE_ZONE, at.0, at.1)
            && MAP.connected(events::TEMPLE_ZONE, TEMPLE_MIDDLE, at)
}

/// The middle of the temple's arena (metres).
const TEMPLE_MIDDLE: (f32, f32) = (126.0, 126.0);

/// Scatters a temple wave within its radius of the summon point, on ground the
/// fighters can reach.
fn spawn_wave(lobby: &Lobby, wave: events::Wave) -> anyhow::Result<()> {
    let world = lobby
        .monsters
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("monster world unavailable"))?;
    let center = Position {
        zone: events::TEMPLE_ZONE,
        x: wave.x.saturating_mul(10),
        z: wave.z.saturating_mul(10),
        y: 0,
    };
    let (template, reserved) = {
        let db = lobby.db.lock().unwrap();
        (
            crate::gm_spawn::template_spawn(&db, wave.sid, center)?,
            crate::gm_spawn::reserved_ids(&db)?,
        )
    };
    let mut seed = crate::skills::now_ms() ^ u64::from(wave.sid) << 20;
    let radius = i64::from(wave.range) * 10;
    let mut spawned = 0;
    for _ in 0..wave.count {
        let mut s = template.clone();
        for _ in 0..64 {
            let dx = (random(&mut seed) % (2 * radius as u64 + 1)) as i64 - radius;
            let dz = (random(&mut seed) % (2 * radius as u64 + 1)) as i64 - radius;
            s.position.x = (i64::from(center.x) + dx).clamp(0, 65535) as u16;
            s.position.z = (i64::from(center.z) + dz).clamp(0, 65535) as u16;
            if temple_floor(s.position.x, s.position.z) {
                break;
            }
        }
        s.bounds = [s.position.x, s.position.z, s.position.x, s.position.z];
        world.summon_with(s, &reserved, Some(EventTag::Temple), None, true)?;
        spawned += 1;
    }
    tracing::info!(
        stage = wave.stage,
        prototype = wave.sid,
        spawned,
        "temple wave spawned"
    );
    Ok(())
}

/// Queues rewards for every matching online player in one transaction.
fn reward(
    lobby: &Lobby,
    items: &[(u32, u32)],
    source: &str,
    eligible: impl Fn(&Session) -> bool,
) -> anyhow::Result<()> {
    let recipients: Vec<(String, u8, String)> = {
        let mut hub = lobby.social.lock().unwrap();
        // (Bots have no account: their squad hands them their share.)
        let temple = hub
            .hunters
            .values()
            .map(|h| &h.session)
            .filter(|s| s.position.zone == events::TEMPLE_ZONE);
        let bots: Vec<String> = war_bots(&hub)
            .chain(temple)
            .filter(|s| eligible(s))
            .map(|s| s.character.name.to_ascii_lowercase())
            .collect();
        hub.events
            .bot_rewards
            .extend(bots.into_iter().map(|name| (name, items.to_vec())));
        hub.players
            .values()
            .filter(|p| eligible(&p.s))
            .map(|p| {
                (
                    p.account.clone(),
                    p.s.character.slot,
                    p.s.character.name.clone(),
                )
            })
            .collect()
    };
    if recipients.is_empty() {
        return Ok(());
    }
    {
        let db = lobby.db.lock().unwrap();
        queue_rewards(&db, &recipients, items, source)?;
    }
    let mut hub = lobby.social.lock().unwrap();
    for (_, _, name) in &recipients {
        let name = name.to_ascii_lowercase();
        hub.events.next_attempt.remove(&name);
        hub.events.capped_told.remove(&name);
        hub.events.pending.insert(name);
    }
    tracing::info!(
        source,
        recipients = recipients.len(),
        ?items,
        "event rewards queued"
    );
    Ok(())
}

pub(crate) fn queue_rewards(
    db: &Connection,
    recipients: &[(String, u8, String)],
    items: &[(u32, u32)],
    source: &str,
) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    let created = chrono::Local::now().to_rfc3339();
    for (account, slot, _) in recipients {
        for (item, count) in items {
            tx.execute(
                "INSERT INTO character_event_rewards(account,slot,item_id,count,source,created) VALUES(?1,?2,?3,?4,?5,?6)",
                params![account, slot, item, count, source, created],
            )?;
        }
    }
    tx.commit()
}

/// Loads the stored spawn rows of static NPCs at their listed positions.
/// Rows whose prototype is in `objectives` are flagged as objective monsters.
fn spawn_rows(
    lobby: &Lobby,
    positions: &HashMap<u16, Position>,
    objectives: &[u16],
) -> anyhow::Result<Vec<crate::population::Spawn>> {
    let db = lobby.db.lock().unwrap();
    let mut q = db.prepare("SELECT id,prototype,appearance,name,kind,selling_group,nation,level,size,weapon1,weapon2,direction,hp,armor,fire_r,cold_r,lightning_r,magic_r,disease_r,poison_r,respawn_ms,regen_type,move_type FROM world_spawns WHERE id=?1")?;
    let mut spawns = Vec::new();
    for (&id, &position) in positions {
        let row = q.query_row([id], |r| {
            Ok(crate::population::Spawn {
                id: r.get(0)?,
                monster: objectives.contains(&r.get::<_, u16>(1)?),
                position,
                prototype: r.get(1)?,
                appearance: r.get(2)?,
                name: r.get(3)?,
                kind: r.get(4)?,
                group: r.get(5)?,
                nation: r.get(6)?,
                level: r.get(7)?,
                size: r.get(8)?,
                weapons: [r.get(9)?, r.get(10)?],
                direction: r.get(11)?,
                bounds: [position.x, position.z, position.x, position.z],
                hp: r.get(12)?,
                armor: r.get(13)?,
                resistance: [
                    r.get(14)?,
                    r.get(15)?,
                    r.get(16)?,
                    r.get(17)?,
                    r.get(18)?,
                    r.get(19)?,
                ],
                respawn_ms: r.get(20)?,
                regen_type: r.get(21)?,
                move_type: r.get(22)?,
                route: None,
            })
        });
        // Objects and hand-placed merchants have no spawn row and are skipped.
        match row {
            Ok(spawn) => spawns.push(spawn),
            Err(rusqlite::Error::QueryReturnedNoRows) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(spawns)
}

/// Known 1453 behavior: a non-monster NPC is hostile to the other nation, and
/// its death pays the prototype's `iExp`/`iLoyalty`. Arms the static nation
/// NPCs of `zone` whose K_NPC `iLoyalty` is above zero (sundries, inn hosts,
/// smiths; not gates, levers, monuments or spies) as passive entities that only
/// enemy-nation players can damage. They keep their respawn rule and revert to
/// static NPCs when `tag` is despawned. `scaled` applies the war's guard
/// scaling (half HP, a fifth of armor, half resistance). Returns the count.
pub(crate) fn arm_service_npcs(
    lobby: &Lobby,
    zone: u8,
    tag: EventTag,
    scaled: bool,
) -> anyhow::Result<usize> {
    let world = lobby
        .monsters
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("monster world unavailable"))?;
    let armed = world.armed_ids();
    let positions: HashMap<u16, Position> = lobby
        .merchants
        .iter()
        .filter(|m| {
            m.position.zone == zone
                && m.kind != 11
                && !WAR_NPCS.contains(&m.prototype)
                && !MONUMENTS.contains(&m.prototype)
                && !armed.contains(&m.id)
        })
        .map(|m| (m.id, m.position))
        .collect();
    let mut spawns = spawn_rows(lobby, &positions, &[])?;
    {
        let db = lobby.db.lock().unwrap();
        let mut q = db.prepare(
            "SELECT CAST(json_extract(data,'$.iLoyalty') AS INTEGER),CAST(json_extract(data,'$.iHpPoint') AS INTEGER),CAST(json_extract(data,'$.sAc') AS INTEGER) FROM world_reference_rules WHERE table_name='OBJECT_NPC' AND rule_id=?1",
        )?;
        let mut kept = Vec::new();
        for mut s in spawns {
            if !matches!(s.nation, 1 | 2) || s.kind == 11 {
                continue;
            }
            let row: Option<(Option<i64>, Option<i64>, Option<i64>)> = q
                .query_row([s.prototype], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            let Some((loyalty, hp, armor)) = row else {
                continue;
            };
            if loyalty.unwrap_or(0) <= 0 {
                continue;
            }
            if let Some(hp) = hp.filter(|hp| *hp > 0) {
                s.hp = hp.min(i64::from(u32::MAX)) as u32;
            }
            if let Some(armor) = armor.filter(|a| *a >= 0) {
                s.armor = armor.min(i64::from(u16::MAX)) as u16;
            }
            if scaled {
                s.hp = (s.hp / 2).max(1);
                s.armor /= 5;
                s.resistance.iter_mut().for_each(|r| *r /= 2);
            }
            s.monster = false;
            kept.push(s);
        }
        spawns = kept;
    }
    let count = spawns.len();
    world.arm_passive(spawns, tag);
    Ok(count)
}

/// Arms or releases a homeland's service NPCs for an invasion.
pub(crate) fn invade_homeland(lobby: &Lobby, zone: u8, invaded: bool) {
    if !matches!(zone, 1 | 2) {
        return;
    }
    let Some(world) = &lobby.monsters else {
        return;
    };
    if invaded {
        match arm_service_npcs(lobby, zone, EventTag::Invasion, false) {
            Ok(armed) => tracing::info!(zone, armed, "homeland service NPCs armed"),
            Err(error) => tracing::error!(zone, %error, "homeland NPC arming failed"),
        }
    } else {
        world.despawn_zone(EventTag::Invasion, zone);
    }
}

/// Builds the combat entities of the war zone from its static NPCs.
fn arm_war(lobby: &Lobby, c: &mut Controller, zone: u8) -> anyhow::Result<()> {
    let world = lobby
        .monsters
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("monster world unavailable"))?;
    let monuments = zone == 64;
    let wanted: &[u16] = if monuments { &MONUMENTS } else { &WAR_NPCS };
    let positions: HashMap<u16, Position> = lobby
        .merchants
        .iter()
        .filter(|m| m.position.zone == zone && (wanted.contains(&m.prototype) || m.kind == 11))
        .map(|m| (m.id, m.position))
        .collect();
    let mut spawns = spawn_rows(lobby, &positions, wanted)?;
    {
        // Known 1453 battle scaling; keep existing monument/objective rules.
        for s in spawns.iter_mut().filter(|s| !monuments || s.kind == 11) {
            s.hp = (s.hp / 2).max(1);
            s.armor /= 5;
            if !wanted.contains(&s.prototype) {
                s.resistance.iter_mut().for_each(|r| *r /= 2);
            }
        }
    }
    let (objectives, guards): (Vec<_>, Vec<_>) = spawns
        .into_iter()
        .partition(|s| wanted.contains(&s.prototype));
    world.arm_guards(guards);
    let armed = world.arm(objectives, EventTag::War, monuments);
    if monuments {
        c.set_monuments(&armed);
    }
    // Service NPCs are optional: a failure never breaks war or monument setup.
    let services =
        arm_service_npcs(lobby, zone, EventTag::War, !monuments).unwrap_or_else(|error| {
            tracing::error!(zone, %error, "war service NPC arming failed");
            0
        });
    tracing::info!(zone, armed = armed.len(), services, "war entities armed");
    Ok(())
}

/// Known 1453 behavior (`CKnightsRankSet`): going down the clan ranking, a
/// clan's chief standing in the war zone becomes a captain (fame 100), up to
/// five per nation. Both nations hear the list, and the rank is announced to
/// the chief's client and to everyone who sees them.
fn select_captains(lobby: &Lobby, zone: u8) -> anyhow::Result<()> {
    let mut chiefs: [Vec<(u16, String)>; 2] = [Vec::new(), Vec::new()];
    {
        let db = lobby.db.lock().unwrap();
        let mut q = db.prepare(
            "SELECT c.id,lc.name FROM clans c
             LEFT JOIN clan_ranks r ON r.clan_id=c.id
             JOIN clan_members m ON m.clan_id=c.id AND m.fame=1
             JOIN lobby_characters lc ON lc.account=m.account AND lc.slot=m.slot
             WHERE c.nation=?1 ORDER BY COALESCE(r.points,0) DESC,c.id",
        )?;
        for nation in [1u8, 2] {
            chiefs[usize::from(nation - 1)] = q
                .query_map([nation], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
    }
    let mut hub = lobby.social.lock().unwrap();
    for nation in [1u8, 2] {
        let mut names = Vec::new();
        let mut elected = Vec::new();
        for (clan, chief) in &chiefs[usize::from(nation - 1)] {
            if elected.len() == CAPTAINS_PER_NATION {
                break;
            }
            let Some(id) = hub.named(chief) else {
                continue;
            };
            let s = &hub.players[&id].s;
            if !s.entered || s.position.zone != zone || s.clan.id != *clan {
                continue;
            }
            names.push(format!("[{}][{}]", s.clan.name, s.character.name));
            elected.push(id);
        }
        for id in elected {
            let name = hub.players[&id].s.character.name.to_ascii_lowercase();
            hub.events.captains.insert(name);
            hub.show_fame(id, COMMAND_CAPTAIN);
        }
        if !names.is_empty() {
            let text = format!(
                "The captain(s) for {} is(are) {}",
                if nation == 1 { "Karus" } else { "El Morad" },
                names.join(", ")
            );
            let packet = crate::chat::packet(8, 1, u16::MAX, "", &latin(&text));
            let ids: Vec<u16> = hub
                .players
                .iter()
                .filter(|(_, p)| p.s.entered && p.s.character.nation() == nation)
                .map(|(&id, _)| id)
                .collect();
            hub.send_many(&ids, &packet);
        }
    }
    Ok(())
}

/// The war is over: every captain returns to the clan rank and tells everyone.
fn clear_captains(lobby: &Lobby) {
    let mut hub = lobby.social.lock().unwrap();
    let names: Vec<String> = hub.events.captains.drain().collect();
    for name in names {
        if let Some(id) = hub.named(&name) {
            let fame = hub.players[&id].s.clan.fame;
            hub.show_fame(id, fame);
        }
    }
}

/// Places the Center Artifact on its original Delos object position.
fn spawn_artifact(lobby: &Lobby, owner: u16) -> anyhow::Result<()> {
    let world = lobby
        .monsters
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("monster world unavailable"))?;
    let (npc, object, reserved) = {
        let db = lobby.db.lock().unwrap();
        let npc: String = db.query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='OBJECT_NPC' AND rule_id=?1",
            [ARTIFACT],
            |r| r.get(0),
        )?;
        let object: String = db.query_row(
            "SELECT data FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id=?1",
            [u32::from(events::DELOS) * 100000 + u32::from(ARTIFACT)],
            |r| r.get(0),
        )?;
        (
            serde_json::from_str::<serde_json::Value>(&npc)?,
            serde_json::from_str::<serde_json::Value>(&object)?,
            crate::gm_spawn::reserved_ids(&db)?,
        )
    };
    let n = |v: &serde_json::Value, key: &str| -> f64 {
        v[key]
            .as_str()
            .and_then(|s| s.trim().parse().ok())
            .or_else(|| v[key].as_f64())
            .unwrap_or(0.0)
    };
    let position = Position {
        zone: events::DELOS,
        x: (n(&object, "PosX") * 10.0) as u16,
        z: (n(&object, "PosZ") * 10.0) as u16,
        y: (n(&object, "PosY") * 10.0) as i16,
    };
    let resistance = [
        "sFireR",
        "sColdR",
        "sLightningR",
        "sMagicR",
        "sDiseaseR",
        "sPoisonR",
    ]
    .map(|k| n(&npc, k).clamp(0.0, 65535.0) as u16);
    let spawn = crate::population::Spawn {
        id: 0,
        monster: false,
        position,
        prototype: ARTIFACT,
        appearance: n(&npc, "sPid") as u16,
        name: npc["strName"]
            .as_str()
            .unwrap_or("Center Artifact")
            .trim()
            .to_owned(),
        kind: n(&npc, "byType") as u8,
        group: 0,
        nation: 3,
        level: n(&npc, "sLevel") as u8,
        size: (n(&npc, "sSize") as u16).max(1),
        weapons: [0; 2],
        direction: 0,
        bounds: [position.x, position.z, position.x, position.z],
        hp: (n(&npc, "iHpPoint") as u32).max(1),
        armor: n(&npc, "sAc").clamp(0.0, 65535.0) as u16,
        resistance,
        respawn_ms: 1000,
        regen_type: 1,
        move_type: 0,
        route: None,
    };
    // Only registered clans (and nobody from the owner clan) may damage it.
    world.set_siege_registered(Some(crate::siege_registration::registered(
        &lobby.db.lock().unwrap(),
    )));
    // The artifact is a Delos map object; NPC_Looks has no model for it.
    let id = world.summon_with(
        spawn,
        &reserved,
        Some(EventTag::Siege),
        Some(Restriction::Clan { owner }),
        false,
    )?;
    tracing::info!(id, owner, "center artifact placed");
    Ok(())
}

fn set_castle_owner(lobby: &Lobby, clan: u16) -> anyhow::Result<()> {
    lobby.db.lock().unwrap().execute(
        "INSERT INTO castle_siege_owner VALUES(1,?1,?2) ON CONFLICT(castle) DO UPDATE SET clan_id=excluded.clan_id,updated=excluded.updated",
        params![clan, chrono::Local::now().to_rfc3339()],
    )?;
    // Native WIZ_SIEGE owner update (clan ID and mark version) for Delos.
    let mut packet = vec![0x6d, 2];
    packet.extend(clan.to_le_bytes());
    packet.extend(0u16.to_le_bytes());
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && p.s.position.zone == events::DELOS)
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, &packet);
    tracing::info!(clan, "Delos castle owner saved");
    Ok(())
}

pub(crate) fn exit_position(db: &Connection, exit: Exit, nation: u8) -> anyhow::Result<Position> {
    match exit {
        Exit::Home => crate::suppression::home(db, nation),
        Exit::Moradon => {
            let (kx, kz, ex, ez): (u16, u16, u16, u16) = db.query_row(
                "SELECT karus_x,karus_z,elmo_x,elmo_z FROM world_town_starts WHERE zone=?1",
                [events::MORADON],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let (x, z) = if nation == 1 { (kx, kz) } else { (ex, ez) };
            Ok(Position {
                zone: events::MORADON,
                x: x.checked_mul(10)
                    .ok_or_else(|| anyhow::anyhow!("Invalid Moradon X."))?,
                z: z.checked_mul(10)
                    .ok_or_else(|| anyhow::anyhow!("Invalid Moradon Z."))?,
                y: 0,
            })
        }
    }
}

/// Moves a player out of the Forgotten Temple to Moradon. A dead player is
/// revived first; temple deaths cost no experience.
pub(crate) fn leave_temple(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
) -> anyhow::Result<Vec<u8>> {
    let db = lobby.db.lock().unwrap();
    let destination = exit_position(&db, Exit::Moradon, s.character.nation())?;
    let tx = db.unchecked_transaction()?;
    let mut next = s.skills.clone();
    if next.hp == 0 {
        crate::travel::clear_zone_effects(&mut next, lobby.skills.as_ref());
        let stats =
            crate::utility::effective(s, &next, lobby.skills.as_ref(), lobby.combat.as_ref());
        next.set_limits(stats.hp, stats.mp);
        next.hp = next.max_hp;
        crate::skills::save_in(&tx, account, s.character.slot, &next)?;
    }
    crate::travel::save_destination(
        &tx,
        account,
        s.character.slot,
        s.position.zone,
        destination,
        lobby.skills.as_ref(),
    )?;
    tx.commit()?;
    drop(db);
    s.skills = next;
    Ok(crate::travel::begin(lobby, s, destination))
}

/// Per-session event duties: leave closed event zones and receive rewards.
pub(crate) fn session_tick(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
) -> anyhow::Result<Vec<Vec<u8>>> {
    if !s.entered || s.zone_loading || s.skills.hp == 0 {
        return Ok(Vec::new());
    }
    let name = s.character.name.to_ascii_lowercase();
    let (exit, moved, deliver_now, assigned) = {
        let mut hub = lobby.social.lock().unwrap();
        let assigned = hub.events.bdw_rooms.get(&name).copied();
        // A staggered Border Defence War entry waits for its turn (see
        // `bdw_entry_at`); nothing else happens meanwhile.
        if assigned.is_some_and(|room| room != s.event_room)
            && hub
                .events
                .bdw_entry_at
                .get(&name)
                .is_some_and(|at| Instant::now() < *at)
        {
            return Ok(Vec::new());
        }
        let mut exit = hub
            .events
            .gates
            .exit(s.position.zone, s.character.nation(), s.is_admin);
        // Zone 84 is only for players of a running Border Defence War room.
        if s.position.zone == events::BDW_ZONE && !s.is_admin && assigned.is_none() {
            exit = Some(Exit::Home);
        }
        // A one-time temple kick also moves administrators. The mark is spent
        // here (a dead player keeps it until respawn); outside the temple it
        // is just dropped.
        if hub.events.kicks.remove(&name) && s.position.zone == events::TEMPLE_ZONE {
            exit = Some(Exit::Moradon);
        }
        let moved = hub
            .events
            .moves
            .remove(&name)
            .filter(|p| p.zone == s.position.zone);
        let now = Instant::now();
        let due = hub.events.pending.contains(&name)
            && hub
                .events
                .next_attempt
                .get(&name)
                .is_none_or(|at| now >= *at);
        if due {
            hub.events
                .next_attempt
                .insert(name.clone(), now + REWARD_RETRY);
        }
        (exit, moved, due, assigned)
    };
    if assigned.is_none() {
        s.event_room = 0;
    }
    if let Some(room) = assigned.filter(|room| *room != s.event_room) {
        // A newly formed room: move to the side's start in zone 84.
        let destination = {
            let db = lobby.db.lock().unwrap();
            let destination = bdw_start(&db, s.character.nation())?;
            crate::travel::save_destination(
                &db,
                account,
                s.character.slot,
                s.position.zone,
                destination,
                lobby.skills.as_ref(),
            )?;
            destination
        };
        // Entering a room leaves any party, like a 1453 zone change, so party
        // chat and member lists never join two rooms or a room and outside
        // (travel::begin does this too, but only for a zone change).
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.events.bdw_entry_at.remove(&name);
            crate::party::zone_leave(&mut hub, s.player_id);
        }
        s.event_room = room;
        tracing::info!(character=%s.character.name, room, "Border Defence War entry");
        return Ok(vec![crate::travel::begin(lobby, s, destination)]);
    }
    // An eviction wins over a pending in-zone repositioning.
    let target = match (exit, moved) {
        (Some(exit), _) => Some(Err(exit)),
        (None, Some(position)) => Some(Ok(position)),
        (None, None) => None,
    };
    if let Some(target) = target {
        let destination = {
            let db = lobby.db.lock().unwrap();
            let destination = match target {
                Err(exit) => exit_position(&db, exit, s.character.nation())?,
                Ok(position) => position,
            };
            crate::travel::save_destination(
                &db,
                account,
                s.character.slot,
                s.position.zone,
                destination,
                lobby.skills.as_ref(),
            )?;
            destination
        };
        tracing::info!(character=%s.character.name, from=s.position.zone, to=destination.zone, "event zone eviction");
        return Ok(vec![crate::travel::begin(lobby, s, destination)]);
    }
    if !deliver_now {
        return Ok(Vec::new());
    }
    let Delivery {
        mut packets,
        remaining,
        blocked,
        capped,
    } = deliver(lobby, account, s)?;
    let mut hub = lobby.social.lock().unwrap();
    // The Noah-cap notice is sent once per login or reward change, not on every retry.
    if !capped {
        hub.events.capped_told.remove(&name);
    } else if hub.events.capped_told.insert(name.clone()) {
        packets.push(crate::operator_chat::notice(CAPPED_NOTICE));
    }
    if !remaining {
        hub.events.pending.remove(&name);
        hub.events.next_attempt.remove(&name);
    } else if blocked || capped {
        hub.events
            .next_attempt
            .insert(name, Instant::now() + FULL_RETRY);
    }
    Ok(packets)
}

const CAPPED_NOTICE: &[u8] =
    b"Your Noah is at the limit. Your event Noah stays reserved until you have room.";

/// Character selection: relocates a character saved inside an event zone it
/// may not log into (see [`Gates::login_exit`]) and resets per-login notices.
pub(crate) fn login(lobby: &Lobby, account: &str, s: &mut Session) -> anyhow::Result<()> {
    let name = s.character.name.to_ascii_lowercase();
    let exit = {
        let mut hub = lobby.social.lock().unwrap();
        hub.events.capped_told.remove(&name);
        hub.events.moves.remove(&name);
        hub.summons.remove(&name);
        hub.bot_summons.remove(&name);
        hub.events.captains.remove(&name);
        // Relogging leaves a Border Defence War match (no rejoin).
        if hub.events.bdw_rooms.remove(&name).is_some() {
            hub.events.bdw_left.push(name.clone());
        }
        let nation = s.character.nation();
        let present = hub
            .players
            .values()
            .filter(|p| {
                p.s.position.zone == s.position.zone
                    && p.s.character.nation() == nation
                    && !p.s.character.name.eq_ignore_ascii_case(&s.character.name)
            })
            .count();
        hub.events.gates.login_exit(
            s.position.zone,
            nation,
            s.progress.level,
            s.is_admin,
            present,
        )
    };
    let Some(exit) = exit else {
        return Ok(());
    };
    let db = lobby.db.lock().unwrap();
    let destination = exit_position(&db, exit, s.character.nation())?;
    crate::travel::save_destination(
        &db,
        account,
        s.character.slot,
        s.position.zone,
        destination,
        lobby.skills.as_ref(),
    )?;
    if destination.zone != s.position.zone {
        crate::travel::clear_zone_effects(&mut s.skills, lobby.skills.as_ref());
    }
    tracing::info!(character=%s.character.name, from=s.position.zone, to=destination.zone, "event zone login relocation");
    s.position = destination;
    Ok(())
}

fn give(
    bag: &mut [starter::Item; 28],
    catalog: &crate::combat::Catalog,
    id: u32,
    mut quantity: u32,
) -> bool {
    let Some((row, Some(ext))) = catalog.item(id) else {
        return false;
    };
    let stack = if crate::combat::integer(row, 23) != 0 {
        9999
    } else {
        1
    };
    let durability =
        (crate::combat::integer(row, 19) + crate::combat::integer(ext, 12)).clamp(0, 65535) as u16;
    for item in bag.iter_mut() {
        if item.id != 0 && (stack == 1 || item.id != id || item.sealed()) {
            continue;
        }
        let n = quantity.min(stack - u32::from(item.count));
        if n == 0 {
            continue;
        }
        item.id = id;
        item.durability = durability;
        item.count += n as u16;
        quantity -= n;
        if quantity == 0 {
            return true;
        }
    }
    false
}

/// Outcome of one reward delivery attempt.
pub(crate) struct Delivery {
    pub packets: Vec<Vec<u8>>,
    /// Rewards remain queued (bag full or Noah capped).
    pub remaining: bool,
    /// An item did not fit in the bag or weight limit.
    pub blocked: bool,
    /// Noah waits at the wallet cap; the caller sends that notice once.
    pub capped: bool,
}

/// Delivers queued rewards in order until one does not fit.
/// Capped Noah stays queued while later rewards continue.
pub(crate) fn deliver(lobby: &Lobby, account: &str, s: &mut Session) -> anyhow::Result<Delivery> {
    let catalog = lobby
        .combat
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("item catalog unavailable"))?;
    let slot = s.character.slot;
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction()?;
    let rows = tx
        .prepare("SELECT id,item_id,count,source FROM character_event_rewards WHERE account=?1 AND slot=?2 ORDER BY id")?
        .query_map(params![account, slot], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, r.get::<_, u32>(2)?, r.get::<_, String>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(Delivery {
            packets: Vec::new(),
            remaining: false,
            blocked: false,
            capped: false,
        });
    }
    let before = starter::inventory(&tx, account, slot)?;
    let mut bag = before;
    let coins_before = starter::coins(&tx, account, slot)?;
    let mut coins = coins_before;
    let mut state = crate::quest_rewards::State::new(&tx, account, s)?;
    let state_before = state.clone();
    let gear = catalog
        .calculate(&s.character, &s.progress, &s.equipment)?
        .weight;
    let mut delivered = Vec::new();
    let mut chests = 0;
    let mut blocked = false;
    let mut capped = false;
    for (id, item, count, source) in &rows {
        if *item != events::NOAH
            && !state.handles(*item)
            && !matches!(catalog.item(*item), Some((_, Some(_))))
        {
            // A wrong owner-configured item must not block later rewards; it
            // stays in the save for repair and is retried after a restart.
            tracing::error!(
                item,
                source,
                "event reward item is absent from the client tables"
            );
            continue;
        }
        let ok = if *item == events::NOAH {
            match coins.checked_add(*count).filter(|c| *c <= 2_100_000_000) {
                Some(total) => {
                    coins = total;
                    true
                }
                None => {
                    // Kept queued until the wallet has room; later rewards continue.
                    capped = true;
                    continue;
                }
            }
        } else if state.gain(*item, *count)? {
            true
        } else {
            let mut trial = bag;
            if give(&mut trial, catalog, *item, *count)
                && u32::from(gear) + u32::from(catalog.bag_weight(&trial))
                    <= u32::from(s.combat.max_weight)
            {
                bag = trial;
                if source == "forgotten-temple" {
                    chests += 1;
                }
                true
            } else {
                false
            }
        };
        if !ok {
            blocked = true;
            break;
        }
        delivered.push(*id);
    }
    for id in &delivered {
        tx.execute("DELETE FROM character_event_rewards WHERE id=?1", [id])?;
    }
    for (index, item) in bag.iter().enumerate() {
        if *item == before[index] {
            continue;
        }
        tx.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(account,slot,inventory_slot) DO UPDATE SET item_id=excluded.item_id,durability=excluded.durability,count=excluded.count", params![account, slot, index, item.id, item.durability, item.count])?;
    }
    if coins != coins_before {
        tx.execute(
            "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
            params![account, slot, coins],
        )?;
    }
    let mut next = s.clone();
    if state != state_before {
        state.save(&tx, account, slot)?;
        next.rewards = state.totals;
        next.progress = state.progress.clone();
        next.max_exp = state.max_exp;
        next.stat_points = state.stat_points;
    }
    next.inventory = bag;
    next.coins = coins;
    let level = next.progress.level != s.progress.level;
    if level || bag != before {
        crate::durability::refresh(&mut next, catalog, lobby.skills.as_ref());
    }
    if level {
        next.skills.set_limits(next.combat.hp, next.combat.mp);
        next.skills.hp = next.skills.max_hp;
        next.skills.mana = next.skills.max_mana;
        crate::skills::save_in(&tx, account, slot, &next.skills)?;
    }
    tx.commit()?;
    drop(db);
    let mut packets = Vec::new();
    if let Some(update) = crate::inventory::reward_packet(&before, &bag) {
        packets.push(update);
        let mut weight = vec![0x54];
        weight.extend(next.combat.weight.to_le_bytes());
        packets.push(weight);
    }
    if coins != coins_before {
        packets.push(crate::wallet::change(coins_before, coins));
    }
    if level {
        packets.push(crate::quest_rewards::level_packet(&next));
        packets.push(crate::inventory::attributes(&next.combat, 2));
    } else if next.rewards.experience != s.rewards.experience {
        packets.push(crate::quest_rewards::experience_packet(&next));
    }
    if next.rewards.loyalty != s.rewards.loyalty || next.rewards.monthly != s.rewards.monthly {
        packets.push(crate::quest_rewards::loyalty_packet(&next));
    }
    if chests > 0 {
        packets.push(crate::operator_chat::notice(
            b"Your Forgotten Temple treasure chest was delivered.",
        ));
    }
    if blocked {
        packets.push(crate::operator_chat::notice(
            b"Your bag is full or too heavy. Your event reward stays reserved and is delivered when space is free.",
        ));
    }
    tracing::info!(character=%s.character.name, delivered=delivered.len(), blocked, capped, "event rewards delivered");
    *s = next;
    // Unknown items alone do not keep the player pending; they retry after a restart.
    Ok(Delivery {
        packets,
        remaining: blocked || capped,
        blocked,
        capped,
    })
}

/// 1453-adapted Iris menu. The supplied later script compares clock hours;
/// here the server decides the open window, bracket, fee and capacity.
pub(crate) fn iris_script(file: &str) -> Option<Vec<u8>> {
    (file == "13015_Iris.lua").then(|| {
        b"local NPC=13015
if EVENT==165 then
  local level=CheckLevel(UID)
  local ready=4134
  local closed=4138
  if level<60 then ready=4133 closed=4140 end
  if CheckMonsterChallengeTime(UID)>0 then
    SelectMsg(UID,2,-1,ready,NPC,4075,181,4076,169)
  else
    SelectMsg(UID,2,-1,closed,NPC,10,169)
  end
end
if EVENT==181 then
  local result=EnterForgottenTemple(UID)
  if result==1 then SelectMsg(UID,2,-1,4135,NPC,10,169)
  elseif result==2 then SelectMsg(UID,2,-1,4137,NPC,10,169)
  elseif result==3 then SelectMsg(UID,2,-1,4136,NPC,10,169) end
end
"
        .to_vec()
    })
}

/// Temple sign-up state for one player: bracket open, players inside.
pub(crate) fn temple_window(lobby: &Lobby, s: &Session) -> (Option<events::TempleGate>, usize) {
    let hub = lobby.social.lock().unwrap();
    let gate = hub
        .events
        .gates
        .temple
        .clone()
        .filter(|t| t.entry_open && (t.level_min..=t.level_max).contains(&s.progress.level));
    let inside = hub
        .players
        .values()
        .filter(|p| p.s.position.zone == events::TEMPLE_ZONE && p.s.player_id != s.player_id)
        .count();
    (gate, inside)
}

/// Temple entry outcome: 0 enter, 1 closed or wrong level, 2 full, 3 Noah.
pub(crate) fn temple_entry(
    gate: Option<&events::TempleGate>,
    inside: usize,
    coins: u32,
) -> (u8, u32) {
    let Some(gate) = gate else {
        return (1, 0);
    };
    if inside >= usize::from(gate.capacity) {
        return (2, 0);
    }
    if coins < gate.fee {
        return (3, 0);
    }
    (0, gate.fee)
}
