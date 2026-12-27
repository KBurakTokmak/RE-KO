//! Game server library. Hosted in-process (singleplayer) or by `reko-serverd` (LAN).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::Instrument;

mod abyss;
mod accessory;
mod admin;
pub mod admin_api;
mod archery;
mod auth;
mod bans;
mod bifrost;
mod bind;
mod bosses;
mod bot_points;
mod bots;
mod castle_tax;
#[cfg(test)]
mod castle_tax_tests;
mod challenge;
mod chaotic;
mod characters;
mod chat;
mod chests;
mod clan_alliance;
mod clan_fund;
mod clan_marks;
mod clan_promotion;
mod clan_ranking;
mod clan_war;
mod clans;
mod combat;
#[cfg(test)]
mod combat_zone_tests;
mod costumes;
pub mod crypto;
pub mod database;
mod death;
pub mod drop_api;
mod durability;
mod environment;
mod event_runtime;
mod events;
mod framing;
mod friendly;
mod friends;
mod gm_spawn;
mod gm_teleport;
mod gm_zone;
mod hemes;
mod hotkeys;
mod hunt_bot;
mod inventory;
#[cfg(test)]
mod inventory_service_tests;
mod item_drain;
mod item_log;
#[cfg(test)]
mod item_scroll_tests;
mod item_skills;
mod king;
#[cfg(test)]
mod king_tests;
mod letters;
mod lobby;
mod logos;
mod loot;
mod loot_generation;
mod mage;
mod mage_special;
#[cfg(test)]
mod mage_tests;
mod magic;
mod merchant;
mod merchant_bot;
mod model_radius;
mod monsters;
mod movement;
mod np_ranks;
#[cfg(test)]
mod np_ranks_tests;
mod npc_magic;
mod npc_scripts;
mod object_events;
mod online;
mod operator_chat;
mod party;
mod party_board;
mod patrol;
mod population;
mod priest;
#[cfg(test)]
mod priest_tests;
mod progress;
mod pvp;
mod quest_journal;
mod quest_rewards;
mod quests;
mod rates;
mod rename;
mod resources;
#[cfg(test)]
mod rogue_tests;
mod seal;
mod shops;
mod siege_registration;
mod skills;
mod social;
mod starter;
mod stat_points;
mod storage;
mod suppression;
mod target_hp;
mod terrain;
mod town;
mod trade;
mod transformation;
mod travel;
mod unique_notice;
mod upgrading;
mod utility;
mod visuals;
mod wallet;
mod war_gates;
#[cfg(test)]
mod warrior_tests;
mod world_entry;
#[cfg(test)]
mod world_service_tests;
mod zone_rules;

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

use crypto::{JvCrypt, KO_PUBLIC_KEY};

/// Login port the client dials.
pub const DEFAULT_LOGIN_PORT: u16 = 15100;

/// Game server port where the client connects after server selection.
pub const DEFAULT_GAME_PORT: u16 = 15001;

pub const MAX_PLAYERS: usize = 20;

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub advertised_ip: Option<std::net::Ipv4Addr>,
    pub db_path: PathBuf,
    pub game_dir: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_LOGIN_PORT)),
            advertised_ip: None,
            db_path: PathBuf::from("reko.db"),
            game_dir: reko_common::game_dir(),
        }
    }
}

/// Opens/creates the save DB.
pub fn open_db(cfg: &Config) -> rusqlite::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open(&cfg.db_path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "foreign_keys", "ON")?;
    // Everybody waits while a save is written. With the write-ahead log this level
    // cannot damage the file and a stopped server loses nothing; only a power cut
    // may lose the last moments.
    db.pragma_update(None, "synchronous", "NORMAL")?;
    // (64 MB: the save is larger than the default 2 MB by far.)
    db.pragma_update(None, "cache_size", -65_536)?;
    Ok(db)
}

/// Formats a byte slice as a hex dump string.
pub fn format_hex(bytes: &[u8]) -> String {
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
    let ascii: String = bytes
        .iter()
        .map(|&b| {
            if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    format!("{} | {}", hex.join(" "), ascii)
}

// Wraps payload bytes in KO framing: 0xAA 0x55 [len: u16] [payload] 0x55 0xAA
pub fn frame_packet(payload: &[u8]) -> Vec<u8> {
    let len = payload.len() as u16;
    let mut out = Vec::with_capacity(payload.len() + 6);
    out.extend_from_slice(&[0xAA, 0x55]);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&[0x55, 0xAA]);
    out
}

/// Keep user-info responses below the signed frame length used by older clients.
fn send_region_details(records: Vec<Vec<u8>>, mut send: impl FnMut(Vec<u8>)) {
    const MAX_LENGTH: usize = i16::MAX as usize;
    let mut response = vec![0x16, 0, 0];
    let mut count = 0u16;
    for record in records {
        if response.len() + record.len() > MAX_LENGTH {
            response[1..3].copy_from_slice(&count.to_le_bytes());
            send(response);
            response = vec![0x16, 0, 0];
            count = 0;
        }
        response.extend(record);
        count += 1;
    }
    response[1..3].copy_from_slice(&count.to_le_bytes());
    send(response);
}

#[cfg(test)]
#[test]
fn crowded_region_details_fit_in_signed_frames_without_dropping_records() {
    let records = vec![vec![42; 140]; 1_000];
    let mut responses = Vec::new();
    send_region_details(records.clone(), |response| responses.push(response));
    assert!(responses.len() > 1);
    let mut decoded = Vec::new();
    for packet in responses {
        assert_eq!(packet[0], 0x16);
        assert!(packet.len() <= i16::MAX as usize);
        let count = usize::from(u16::from_le_bytes([packet[1], packet[2]]));
        assert_eq!(packet.len(), 3 + 140 * count);
        decoded.extend(
            packet[3..]
                .as_chunks::<140>()
                .0
                .iter()
                .map(|row| row.to_vec()),
        );
    }
    assert_eq!(decoded, records);
}

// Encodes a length-prefixed string (u16 little-endian length + bytes).
fn put_short_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

// Builds a KO server list payload containing 1 server and 1 channel.
fn build_server_list_payload(opcode: u8, advertised_ip: std::net::Ipv4Addr) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(opcode);
    payload.push(1); // 1 server

    // Server IP
    put_short_str(&mut payload, &advertised_ip.to_string());
    // Server name and channel (delimited by pipe)
    put_short_str(&mut payload, "RE-KO|Channel 1");
    // Stats: player count, free limit, premium limit
    payload.extend_from_slice(&0u16.to_le_bytes());
    payload.extend_from_slice(&3000u16.to_le_bytes());
    payload.extend_from_slice(&3000u16.to_le_bytes());
    // King 1 (El Morad) and notice
    put_short_str(&mut payload, "");
    put_short_str(&mut payload, "");
    // King 2 (Karus) and notice
    put_short_str(&mut payload, "");
    put_short_str(&mut payload, "");

    payload
}

// Helper to send a response payload, encrypting if crypto is active.
async fn send_response(
    sock: &mut TcpStream,
    peer: SocketAddr,
    crypt: &Option<JvCrypt>,
    payload: &[u8],
    name: &str,
) {
    visuals::record(payload);
    let body = if let Some(c) = crypt {
        c.encrypt_server_packet(payload)
    } else {
        payload.to_vec()
    };
    let packet = frame_packet(&body);
    if payload.starts_with(&[0x10, 2]) {
        tracing::info!(%peer, name, bytes = packet.len(), "sending private chat packet");
    } else {
        tracing::info!(%peer, name, dump = %format_hex(&packet), "sending response packet");
    }
    if let Err(e) = sock.write_all(&packet).await {
        tracing::error!(%peer, error = %e, "failed to send response packet");
    }
}

/// Handles an incoming login client connection, managing crypto state and protocol responses.
async fn handle_client(mut sock: TcpStream, peer: SocketAddr, lobby: Arc<lobby::Lobby>) {
    tracing::info!(%peer, "client connected to login server");
    let mut crypt: Option<JvCrypt> = None;
    let mut buf = [0u8; 4096];
    let mut decoder = framing::Decoder::default();
    loop {
        match sock.read(&mut buf).await {
            Ok(0) => {
                tracing::info!(%peer, "client disconnected (EOF)");
                break;
            }
            Ok(n) => {
                let data = &buf[..n];
                tracing::info!(%peer, bytes = n, "received login wire bytes");

                decoder.push(data);
                loop {
                    match decoder.next() {
                        Ok(Some(wire_payload)) => {
                            let mut dec_buf = wire_payload.to_vec();
                            let (dispatch_payload, is_decrypted) = if let Some(c) = &crypt {
                                if let Some(dec) = c.decrypt_client_packet(&mut dec_buf) {
                                    (dec.to_vec(), true)
                                } else {
                                    (wire_payload.clone(), false)
                                }
                            } else {
                                (wire_payload.clone(), false)
                            };

                            if is_decrypted && dispatch_payload.first() != Some(&0xF3) {
                                tracing::info!(%peer, dump = %format_hex(&dispatch_payload), "decrypted login packet");
                            }
                            handle_payload(&mut sock, peer, &mut crypt, &dispatch_payload, &lobby)
                                .await;
                        }
                        Ok(None) => break,
                        Err(error) => {
                            tracing::error!(%peer, error, pending_bytes = decoder.pending(), "invalid login frame; closing connection");
                            return;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::error!(%peer, error = %e, "read error");
                break;
            }
        }
    }
}

// Builds a KO news payload (Title and Body strings).
fn build_news_payload() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0xF6); // opcode
    put_short_str(&mut payload, "Welcome to RE-KO");
    put_short_str(&mut payload, "Singleplayer and LAN server running.");
    payload
}

// Responds to known login server opcodes.
async fn handle_payload(
    sock: &mut TcpStream,
    peer: SocketAddr,
    crypt: &mut Option<JvCrypt>,
    payload: &[u8],
    lobby: &Arc<lobby::Lobby>,
) {
    if payload.is_empty() {
        return;
    }
    let opcode = payload[0];
    match opcode {
        // Opcode 0x01: LS_VERSION_CHECK
        0x01 => {
            let client_ver = if payload.len() >= 3 {
                u16::from_le_bytes([payload[1], payload[2]])
            } else {
                1453
            };
            tracing::info!(%peer, client_ver, "handling LS_VERSION_CHECK request");
            let response_payload = [0x01, (client_ver & 0xFF) as u8, (client_ver >> 8) as u8];
            send_response(sock, peer, &None, &response_payload, "LS_VERSION_CHECK").await;
        }
        // Opcode 0xF2: LS_CRYPTO / Key Exchange
        0xF2 => {
            tracing::info!(%peer, "handling LS_CRYPTO (0xF2) key exchange request");
            // Enable JvCryption for subsequent packets on this session
            *crypt = Some(JvCrypt::new(KO_PUBLIC_KEY));
            let mut response_payload = Vec::with_capacity(9);
            response_payload.push(0xF2);
            response_payload.extend_from_slice(&KO_PUBLIC_KEY.to_le_bytes());
            // Handshake response 0xF2 is sent unencrypted
            let packet = frame_packet(&response_payload);
            tracing::info!(%peer, dump = %format_hex(&packet), "sending LS_CRYPTO (0xF2) response");
            if let Err(e) = sock.write_all(&packet).await {
                tracing::error!(%peer, error = %e, "failed to send 0xF2 response");
            }
        }
        // Opcode 0xF3: LS_LOGIN
        0xF3 => {
            let (result, account) = auth::login_account(lobby.clone(), peer.ip(), payload).await;
            tracing::info!(%peer, result, "login authentication result");
            let response = if result == 1
                && let Some(account) = account
            {
                // Premium hours: -1 is the known 1453 login server's value
                // for an account without premium (owner rule: no premium).
                let mut p = vec![0xF3, 1];
                p.extend((-1i16).to_le_bytes());
                p.extend((account.len() as u16).to_le_bytes());
                p.extend(account.as_bytes());
                p
            } else {
                vec![0xF3, result]
            };
            send_response(sock, peer, crypt, &response, "LS_LOGIN (0xF3)").await;
        }
        // Opcode 0xF4: LS_MGAME_LOGIN
        0xF4 => {
            tracing::info!(%peer, "handling LS_MGAME_LOGIN (0xF4) request");
            let response_payload = [0xF4, 0x01, 0xFF, 0xFF, 0x01, 0x00];
            send_response(
                sock,
                peer,
                crypt,
                &response_payload,
                "LS_MGAME_LOGIN (0xF4)",
            )
            .await;
        }
        // Opcode 0x05 or 0xF5: LS_SERVERLIST
        0x05 | 0xF5 => {
            tracing::info!(%peer, opcode = %format!("0x{opcode:02X}"), "handling LS_SERVERLIST request");
            let advertised_ip = match lobby.advertised_ip {
                Some(ip) => ip,
                None => match sock.local_addr().map(|a| a.ip()) {
                    Ok(std::net::IpAddr::V4(ip)) => ip,
                    other => {
                        tracing::error!(
                            ?other,
                            "Cannot determine IPv4 game address from login connection"
                        );
                        return;
                    }
                },
            };
            let response_payload = build_server_list_payload(opcode, advertised_ip);
            send_response(sock, peer, crypt, &response_payload, "LS_SERVERLIST").await;
        }
        // Opcode 0xF6: LS_NEWS
        0xF6 => {
            tracing::info!(%peer, "handling LS_NEWS (0xF6) request");
            let response_payload = build_news_payload();
            send_response(sock, peer, crypt, &response_payload, "LS_NEWS (0xF6)").await;
        }
        _ => {
            tracing::warn!(%peer, opcode = %format!("0x{opcode:02X}"), dump = %format_hex(payload), "unhandled opcode");
        }
    }
}

/// Responds to incoming game server opcodes.
async fn handle_game_payload(
    sock: &mut TcpStream,
    peer: SocketAddr,
    payload: &[u8],
    lobby: &lobby::Lobby,
    account: Option<&str>,
    world: &mut Option<world_entry::Session>,
) {
    if let (Some(account), Some(s)) = (account, world.as_mut()) {
        clan_promotion::transfer(sock, peer, lobby, s).await;
        social::synchronize(lobby, account, s);
        social::flush(sock, peer, lobby, s).await;
    }
    let packets = visuals::capture(handle_game_payload_inner(
        sock, peer, payload, lobby, account, world,
    ))
    .await;
    if let (Some(account), Some(s)) = (account, world.as_mut()) {
        social::synchronize(lobby, account, s);
        visuals::publish(lobby, s, packets);
        social::flush(sock, peer, lobby, s).await;
    }
}
async fn handle_game_payload_inner(
    sock: &mut TcpStream,
    peer: SocketAddr,
    payload: &[u8],
    lobby: &lobby::Lobby,
    account: Option<&str>,
    world: &mut Option<world_entry::Session>,
) {
    if payload.is_empty() {
        return;
    }
    let opcode = payload[0];
    if let Some(s) = world.as_mut().filter(|s| s.entered)
        && matches!(opcode, 0x08 | 0x10 | 0x24 | 0x26 | 0x31)
    {
        // Only real actions count (attack, chat, opening a box, picking up
        // loot, magic and potions): the client sends view, rotation and
        // keep-alive requests on its own.
        s.last_action = skills::now_ms();
    }
    if let Some(s) = world.as_ref() {
        let mut hub = lobby.social.lock().unwrap();
        trade::before_action(&mut hub, s.player_id, opcode);
        merchant::before_action(&mut hub, s.player_id, opcode);
    }
    if let Some(s) = world.as_ref().filter(|s| s.entered) {
        let frozen = s
            .skills
            .buffs
            .get(&22)
            .is_some_and(|b| skills::now_ms() < b.until);
        let blinded = s
            .skills
            .buffs
            .get(&20)
            .is_some_and(|b| skills::now_ms() < b.until && !matches!(b.skill, 108780 | 208780));
        if frozen && opcode == 6 {
            let mut correction = vec![0x1e];
            correction.extend(s.position.x.to_le_bytes());
            correction.extend(s.position.z.to_le_bytes());
            send_response(sock, peer, &None, &correction, "FROZEN_POSITION").await;
            // The warp clears the client's nearby monsters; let them be sent again.
            if let Some(s) = world.as_mut() {
                s.visible_entities.clear();
                s.entity_region = None;
                population::refresh(sock, peer, lobby, s).await;
            }
            return;
        }
        if blinded
            && opcode == 0x31
            && payload.len() == 22
            && payload[1] != 4
            && ![s.player_id, u16::MAX].contains(&u16::from_le_bytes([payload[8], payload[9]]))
        {
            magic::refused(
                sock,
                peer,
                s,
                u32::from_le_bytes(payload[2..6].try_into().unwrap()),
                "You cannot select an attack target while blinded.",
            )
            .await;
            return;
        }
    }
    match opcode {
        0x16 => {
            if let Some(s) = world.as_ref().filter(|s| s.entered)
                && payload.len() >= 3
            {
                let count = usize::from(u16::from_le_bytes([payload[1], payload[2]]));
                // Bots share the region list with the players.
                if count <= MAX_PLAYERS + bots::MAX_BOTS && payload.len() == 3 + 2 * count {
                    let mut h = lobby.social.lock().unwrap();
                    let mut seen = std::collections::HashSet::new();
                    let mut records = Vec::new();
                    for bytes in payload[3..].as_chunks::<2>().0 {
                        let id = u16::from_le_bytes(*bytes);
                        if id != s.player_id
                            && h.can_see(s.player_id, id)
                            && seen.insert(id)
                            && h.presence(id).is_some_and(|(loading, position)| {
                                !loading && population::same_region_view(position, s.position)
                            })
                        {
                            records.push(h.user_in(id)[2..].to_vec());
                        }
                    }
                    send_region_details(records, |response| h.send(s.player_id, response));
                }
            }
        }
        0x30 => {
            if let Some(s) = world.as_ref().filter(|s| s.entered && !s.zone_loading) {
                if matches!(payload, [0x30, 1, _, _] | [0x30, 1, _, _, 1]) {
                    // Give the sender time to release the shared trade dialog asset.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                trade::process(lobby, s.player_id, payload);
            }
        }
        0x68 => {
            if let Some(s) = world.as_ref().filter(|s| s.entered && !s.zone_loading) {
                merchant::process(lobby, s.player_id, payload);
            }
        }
        0x2f => {
            if let Some(s) = world.as_ref().filter(|s| s.entered) {
                party::process(&mut lobby.social.lock().unwrap(), s.player_id, payload);
            }
        }
        0x4f => {
            if let Some(s) = world.as_ref().filter(|s| s.entered) {
                party_board::process(&mut lobby.social.lock().unwrap(), s.player_id, payload);
            }
        }
        0x3c => {
            if let (Some(account), Some(s)) = (account, world.as_mut().filter(|s| s.entered)) {
                clans::process(lobby, account, s, payload);
            }
        }
        0x75 => {
            if let (Some(account), Some(s)) = (
                account,
                world.as_mut().filter(|s| s.entered && !s.zone_loading),
            ) {
                if let Some(destination) = challenge::process(lobby, account, s, payload) {
                    let packet = travel::begin(lobby, s, destination);
                    send_response(sock, peer, &None, &packet, "ARENA_ZONE_CHANGE").await;
                } else if matches!(payload, [0x75, 1 | 6, _, ..]) {
                    // Give the recipient's dialog time to load before flushing the sender's dialog.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
        }
        // Opcode 0x2B: WIZ_VERSION_CHECK
        0x2B => {
            tracing::info!(%peer, dump = %format_hex(payload), "handling game server WIZ_VERSION_CHECK (0x2B)");
            // Native client (0x0075EE10):
            // byte 0: 0x2B opcode
            // byte 1..2: u16 version (1453 = 0x05AD)
            // byte 3..10: 8-byte public key (8 zeros -> crypto disabled for game session)
            // byte 11: u8 subcode / result (0 = success)
            // byte 12: u8 string length (0 = empty message)
            let mut response = Vec::with_capacity(13);
            response.push(0x2B);
            response.extend_from_slice(&1453u16.to_le_bytes());
            response.extend_from_slice(&[0u8; 8]);
            response.push(0x00);
            response.push(0x00);

            let packet = frame_packet(&response);
            tracing::info!(%peer, dump = %format_hex(&packet), "sending plaintext WIZ_VERSION_CHECK response");
            if let Err(e) = sock.write_all(&packet).await {
                tracing::error!(%peer, error = %e, "failed to send WIZ_VERSION_CHECK response");
            }
        }
        // Creation success is zero; the client then requests the character list.
        0x02 => {
            let result = match (account, characters::Character::parse(payload)) {
                (Some(account), Ok(character)) => {
                    if let Err(status) = lobby.rules.validate(&character) {
                        send_response(sock, peer, &None, &[0x02, status], "WIZ_NEW_CHAR").await;
                        return;
                    }
                    let result =
                        characters::create(&mut lobby.db.lock().unwrap(), account, &character);
                    match result {
                        Ok(status) => {
                            if status == 0
                                && let Some(catalog) = &lobby.starters
                            {
                                let grant_result =
                                    starter::grant_missing(&mut lobby.db.lock().unwrap(), catalog);
                                if let Err(error) = grant_result {
                                    tracing::error!(%peer, %error, "starter grant failed");
                                    send_response(sock, peer, &None, &[0x02, 4], "WIZ_NEW_CHAR")
                                        .await;
                                    return;
                                }
                            }
                            tracing::info!(%peer, account, name = %character.name, slot = character.slot, race = character.race, class = character.class, ?character.stats, status, "character creation result");
                            status
                        }
                        Err(error) => {
                            tracing::error!(%peer, %error, "character creation database error");
                            4
                        }
                    }
                }
                (_, Err(status)) => status,
                (None, _) => {
                    tracing::warn!(%peer, "creation refused: no unambiguous recent login; reconnect through login server");
                    11
                }
            };
            send_response(sock, peer, &None, &[0x02, result], "WIZ_NEW_CHAR").await;
        }
        // WIZ_DEL_CHAR at the select screen: [result, slot], 1 removes the slot.
        0x03 => {
            let reply = characters::delete_request(lobby, account, world.as_ref(), payload);
            send_response(sock, peer, &None, &reply, "WIZ_DEL_CHAR").await;
        }
        0x05 => {
            let result = if payload.len() == 2 {
                account.map(|account| {
                    characters::set_nation(&lobby.db.lock().unwrap(), account, payload[1])
                })
            } else {
                None
            };
            let selected = match result {
                Some(Ok(true)) => payload[1],
                Some(Err(error)) => {
                    tracing::error!(%peer, %error, "nation selection database error");
                    0
                }
                _ => 0,
            };
            send_response(sock, peer, &None, &[0x05, selected], "WIZ_NATION_SELECT").await;
        }
        0x04 => {
            let character = match (account, world_entry::selected_name(payload)) {
                (Some(account), Some(name)) => {
                    match characters::find(&lobby.db.lock().unwrap(), account, name) {
                        Ok(character) => character,
                        Err(error) => {
                            tracing::error!(%peer, %error, "character selection database error");
                            None
                        }
                    }
                }
                _ => None,
            };
            // Known 1453 server behavior refuses character selection for an
            // account banned while it waited on the selection screen.
            let character = character.filter(|_| {
                account.is_some_and(|a| !bans::is_banned(&lobby.db.lock().unwrap(), a))
            });
            let character = character.filter(|_| {
                !lobby.social.lock().unwrap().players.values().any(|p| {
                    account.is_some_and(|a| p.account.eq_ignore_ascii_case(a))
                        && world
                            .as_ref()
                            .is_none_or(|current| current.player_id != p.s.player_id)
                })
            });
            *world = character.and_then(world_entry::Session::new);
            // Mark the character online before anything is loaded, so an
            // offline admin edit cannot slip in between loading and the mark.
            if let (Some(session), Some(account)) = (world.as_ref(), account)
                && let Err(error) =
                    online::enter(&lobby.db.lock().unwrap(), account, session.character.slot)
            {
                tracing::error!(%peer, %error, "could not record the online character; selection refused");
                *world = None;
            }
            if let (Some(session), Some(registry)) = (world.as_ref(), lobby.monsters.as_ref()) {
                registry.take_experience(&session.character.name);
            }
            if let (Some(session), Some(book)) = (
                world.as_ref(),
                lobby.monsters.as_ref().and_then(|w| w.loot.as_ref()),
            ) {
                book.register_owner(&session.character.name, session.character.nation());
            }
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                session.clan =
                    clans::load(&lobby.db.lock().unwrap(), account, session.character.slot)
                        .unwrap_or_default();
                session.is_admin =
                    admin::is_admin(&lobby.db.lock().unwrap(), account, session.character.slot)
                        .unwrap_or(false);
                session.np_rank = np_ranks::symbol_bytes(
                    np_ranks::load(&lobby.db.lock().unwrap(), account, session.character.slot)
                        .unwrap_or_default(),
                );
                let position =
                    movement::load(&lobby.db.lock().unwrap(), account, session.character.slot);
                match position {
                    Ok(position) => session.position = position,
                    Err(error) => {
                        tracing::error!(%peer, %error, "failed to load saved position");
                        *world = None;
                    }
                }
            }
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                let loaded = {
                    let db = lobby.db.lock().unwrap();
                    skills::resume_scroll_buffs(
                        &db,
                        account,
                        session.character.slot,
                        lobby.skills.as_ref(),
                        skills::now_ms(),
                    )
                    .and_then(|()| {
                        skills::load(&db, account, session.character.slot).and_then(|state| {
                            progress::load(&db, account, session.character.slot)
                                .map(|progress| (state, progress))
                        })
                    })
                };
                match loaded {
                    Ok((state, progress)) => {
                        session.stat_points = stat_points::load(
                            &lobby.db.lock().unwrap(),
                            account,
                            session.character.slot,
                        )
                        .unwrap_or(0);
                        session.skills = state;
                        session.progress = progress;
                        let db = lobby.db.lock().unwrap();
                        session.rewards = quest_rewards::load(&db, account, session.character.slot)
                            .unwrap_or_default();
                        session.max_exp = quest_rewards::maximum(session.progress.level)
                            .unwrap_or(lobby.bootstrap.next_level_exp);
                    }
                    Err(error) => {
                        tracing::error!(%peer, %error, "failed to load mana/buff state");
                        *world = None;
                    }
                }
            }
            // On failure the session-tick eviction still applies after entry.
            if let (Some(session), Some(account)) = (world.as_mut(), account)
                && let Err(error) = event_runtime::login(lobby, account, session)
            {
                tracing::error!(%peer, %error, "event zone login relocation failed");
            }
            let mut inventory_failed = false;
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                let items = {
                    let db = lobby.db.lock().unwrap();
                    starter::equipment(&db, account, session.character.slot).and_then(|equipment| {
                        starter::coins(&db, account, session.character.slot).and_then(|coins| {
                            costumes::load(&db, account, session.character.slot)
                                .map(|costumes| (equipment, coins, costumes))
                        })
                    })
                };
                match items {
                    Ok((equipment, coins, costumes)) => {
                        session.costumes = costumes;
                        session.equipment = equipment;
                        match starter::inventory(
                            &lobby.db.lock().unwrap(),
                            account,
                            session.character.slot,
                        ) {
                            Ok(items) => {
                                session.inventory = items;
                                session.coins = coins;
                            }
                            Err(error) => {
                                tracing::error!(%peer,%error,"inventory load failed");
                                inventory_failed = true;
                            }
                        }
                    }
                    Err(error) => {
                        tracing::error!(%peer, %error, "failed to load character equipment/wallet");
                        *world = None;
                    }
                }
            }
            if inventory_failed {
                *world = None;
            }
            if let (Some(session), Some(account), Some(catalog)) =
                (world.as_mut(), account, lobby.combat.as_ref())
            {
                match catalog.calculate(&session.character, &session.progress, &session.equipment) {
                    Ok(mut stats) => {
                        stats.weight = stats
                            .weight
                            .saturating_add(catalog.bag_weight(&session.inventory));
                        tracing::info!(%peer,attack=stats.attack,defence=stats.defence,hp=stats.hp,mp=stats.mp,hit_rate=stats.hit_rate,evasion=stats.evasion,"combat attributes calculated");
                        session.combat = stats;
                        session.base_combat = stats;
                        utility::refresh(session, lobby.skills.as_ref(), lobby.combat.as_ref());
                        session
                            .skills
                            .set_limits(session.combat.hp, session.combat.mp);
                        if let Err(error) = skills::save(
                            &lobby.db.lock().unwrap(),
                            account,
                            session.character.slot,
                            &session.skills,
                        ) {
                            tracing::error!(%peer,%error,"combat vitals save failed");
                            *world = None;
                        }
                    }
                    Err(error) => {
                        tracing::error!(%peer,%error,"combat attributes failed");
                        *world = None;
                    }
                }
            }
            if world.is_none()
                && let Some(account) = account
                && let Err(error) = online::leave(&lobby.db.lock().unwrap(), account)
            {
                tracing::warn!(%peer, %error, "could not clear the online character");
            }
            let response = if let Some(session) = world {
                tracing::info!(%peer, name = %session.character.name, player_id = session.player_id, "owned character selected; waiting for client map load");
                session.select_response(lobby.social.lock().unwrap().events.gates.last_victory)
            } else {
                tracing::warn!(%peer, "character selection refused: malformed request or character not owned");
                vec![4, 0]
            };
            send_response(sock, peer, &None, &response, "WIZ_SEL_CHAR").await;
        }
        0x0D => {
            let Some(session) = world.as_mut() else {
                tracing::warn!(%peer, "world start refused: select an owned character first");
                return;
            };
            if !world_entry::start_matches(payload, session) {
                tracing::warn!(%peer, "world start refused: character name or stage mismatch");
                return;
            }
            if payload[1] == 2 {
                if session.snapshot_sent && session.entered && !session.zone_loading {
                    social::refresh_region(lobby, account.unwrap(), session);
                    if session.skills.hp == 0 {
                        let packet = social::death_packet(session.player_id);
                        send_response(sock, peer, &None, &packet, "PLAYER_DEAD_ON_ENTRY").await;
                    }
                    for (index, active) in
                        session.skills.periodic_statuses().into_iter().enumerate()
                    {
                        if active {
                            send_response(
                                sock,
                                peer,
                                &None,
                                &[0x5e, 2, index as u8 + 1, 1],
                                "PERIODIC_STATUS_ON_ENTRY",
                            )
                            .await;
                        }
                    }
                    tracing::info!(%peer,name=%session.character.name,"client world load completed; player regions refreshed");
                }
                return;
            }
            if !session.snapshot_sent {
                let king = lobby.social.lock().unwrap().is_king(session);
                let packet = session.my_info_ranked(&lobby.bootstrap, king);
                tracing::info!(%peer, name = %session.character.name, player_id = session.player_id, bytes = packet.len(), "sending initial character data after map load");
                send_response(sock, peer, &None, &packet, "WIZ_MYINFO").await;
                session.snapshot_sent = true;
            }
            send_response(sock, peer, &None, &[0x0D], "WIZ_GAMESTART").await;
            let first_entry = !session.entered;
            session.entered = true;
            if first_entry {
                session.next_regen = skills::now_ms() + 6000;
                if let Some(account) = account {
                    send_response(
                        sock,
                        peer,
                        &None,
                        &event_runtime::zone_ability(lobby, session),
                        "ZONE_ABILITY",
                    )
                    .await;
                    let packet = quests::snapshot(
                        &lobby.db.lock().unwrap(),
                        account,
                        session.character.slot,
                    );
                    match packet {
                        Ok(packet) => {
                            send_response(sock, peer, &None, &packet, "QUEST_SNAPSHOT").await
                        }
                        Err(error) => tracing::error!(%peer,%error,"quest snapshot failed"),
                    }
                    let counts = quests::monster_snapshot(
                        &lobby.db.lock().unwrap(),
                        account,
                        session.character.slot,
                    );
                    if let Ok(counts) = counts {
                        send_response(sock, peer, &None, &counts, "QUEST_MONSTER_SNAPSHOT").await;
                    }
                }
            }
            let now = skills::now_ms();
            for packet in utility::buff_restore_packets(session, now) {
                send_response(sock, peer, &None, &packet, "SPRINT_RESTORE").await;
            }
            if session
                .skills
                .buffs
                .get(&91)
                .is_some_and(|buff| now < buff.until)
            {
                magic::visibility(lobby, session, true);
            }
            if first_entry {
                send_response(
                    sock,
                    peer,
                    &None,
                    &magic::detection_packet(lobby, session, now),
                    "STEALTH_DETECT_ON_ENTRY",
                )
                .await;
                environment::sync(sock, peer, lobby, session, true, chrono::Local::now).await;
                population::refresh(sock, peer, lobby, session).await;
            }
            tracing::info!(%peer, name = %session.character.name, "world bootstrap acknowledged; awaiting client follow-up");
        }
        0x6B => {
            // A zero count skips the optional entries in the client parser.
            send_response(sock, peer, &None, &[0x6B, 0, 0], "WIZ_OPTIONAL_LIST").await;
        }
        0x06 => {
            let (Some(session), Some(account)) = (world.as_mut(), account) else {
                return;
            };
            if !session.entered || session.skills.hp == 0 {
                return;
            }
            let now_instant = std::time::Instant::now();
            // The 1453 client decides a lightning stun itself (its own roll on
            // the 0x31/3 effect) and then blocks movement; the server cannot
            // force or end that freeze. A moving packet (speed above 0) during
            // the server's stun means the client did not freeze, so the
            // server's stun ends instead of warping the player back.
            let now_ms = skills::now_ms();
            if session.skills.stunned(now_ms)
                && payload.len() == 10
                && i16::from_le_bytes([payload[7], payload[8]]) != 0
                && let Some(stun) = session.skills.buffs.get_mut(&47)
            {
                // Saved too: the expiry tick reloads skills from the save, then
                // removes the stun and tells the client (31 05 2F, slow end).
                stun.until = now_ms;
                let db = lobby.db.lock().unwrap();
                let released =
                    skills::load(&db, account, session.character.slot).and_then(|mut saved| {
                        if let Some(stun) = saved.buffs.get_mut(&47) {
                            stun.until = stun.until.min(now_ms);
                        }
                        skills::save(&db, account, session.character.slot, &saved)
                    });
                if let Err(error) = released {
                    tracing::error!(%error, "stun release could not be saved");
                }
                tracing::info!(%peer, name = %session.character.name, "client did not freeze for the stun; server stun ended");
            }
            let Some(position) = session.movement.validate(
                payload,
                session.position,
                now_instant,
                session
                    .skills
                    .speed(lobby.skills.as_ref(), skills::now_ms()),
            ) else {
                tracing::warn!(%peer, "movement refused: malformed packet, speed, or distance limit");
                return;
            };
            let previous = session.position;
            session.position = position;
            if travel::movement_event(sock, peer, lobby, account, session, previous).await {
                return;
            }
            social::movement(lobby, account, session, payload);
            population::refresh(sock, peer, lobby, session).await;
            let moving = i16::from_le_bytes([payload[7], payload[8]]) != 0;
            if moving {
                session.sitting = false;
                // Forecast movement can arrive after casting starts; phase4 cancels casts.
                match magic::remove_stealth(lobby, account, session, true) {
                    Ok(true) => {
                        send_response(sock, peer, &None, &[0x31, 5, 91], "HIDE_BROKEN_ON_MOVE")
                            .await
                    }
                    Err(error) => tracing::error!(%peer,%error,"hide break failed"),
                    _ => {}
                }
            }
            let should_persist = !moving
                || payload[9] == 0
                || session.last_position_save.is_none_or(|saved_at| {
                    now_instant.saturating_duration_since(saved_at) >= Duration::from_secs(1)
                });
            if should_persist {
                match movement::save(
                    &lobby.db.lock().unwrap(),
                    account,
                    session.character.slot,
                    position,
                ) {
                    Ok(()) => {
                        session.last_position_save = Some(now_instant);
                        tracing::debug!(%peer, ?position, "movement position committed");
                    }
                    Err(error) => {
                        tracing::error!(%peer, %error, "failed to save movement position")
                    }
                }
            }
        }
        0x09 => {
            if let Some(session) = world.as_mut() {
                social::rotation(lobby, session, payload, std::time::Instant::now());
            }
        }
        0x08 => {
            let Some(session) = world.as_mut().filter(|s| s.entered && s.skills.hp > 0) else {
                return;
            };
            if payload.len() != 9 || payload[1] != 1 {
                return;
            }
            let target = u16::from_le_bytes([payload[3], payload[4]]);
            let now = skills::now_ms();
            session.is_admin = account.is_some_and(|account| {
                admin::is_admin(&lobby.db.lock().unwrap(), account, session.character.slot)
                    .unwrap_or(false)
            });
            let reported_delay = u16::from_le_bytes([payload[5], payload[6]]);
            // Known 1453 behavior drops basic attacks whose reported interval is
            // below the unbuffed right-hand weapon delay + 10 (empty-handed: 100);
            // mages are exempt. The native client reports exactly that table value,
            // so speed buffs and curses never change it. The reported distance is
            // not enforced: it is a surface distance (see the R attack notes).
            let minimum = match session.combat.right_delay {
                0 => 100,
                delay => delay.saturating_add(10),
            };
            if !mage::is_mage(session.character.class) && reported_delay < minimum {
                tracing::info!(%peer, reported_delay, "attack interval below weapon delay");
                return;
            }
            let mut result = 0;
            if now >= session.next_attack
                && !session.skills.buffs.get(&20).is_some_and(|b| {
                    now < b.until
                        && (!matches!(b.skill, 108780 | 208780) || pvp::is_player_id(target))
                })
                && !session.skills.buffs.get(&32).is_some_and(|b| now < b.until)
                && !session.skills.stunned(now)
                && (session.is_admin || !matches!(session.combat.weapon_kind / 10, 7 | 8 | 10))
            {
                let attack = monsters::Attack {
                    position: session.position,
                    range: session.combat.range,
                    attack: if session.is_admin && !pvp::is_player_id(target) {
                        0
                    } else {
                        session.combat.attack
                    },
                    percent: 100,
                    extra: if session.is_admin && !pvp::is_player_id(target) {
                        admin::BASIC_ATTACK_DAMAGE
                    } else {
                        0
                    },
                    skill: false,
                    drain_percent: 0,
                    arrow: false,
                    penetrate: false,
                    hit: None,
                    magic: None,
                };
                // Known 1453 `CUser::Attack` drops stealth on every processed attack,
                // hit or miss, before the target is resolved.
                if let Some(account) = account {
                    match magic::remove_stealth(lobby, account, session, false) {
                        Ok(true) => {
                            send_response(
                                sock,
                                peer,
                                &None,
                                &[0x31, 5, 91],
                                "STEALTH_BROKEN_ON_ATTACK",
                            )
                            .await
                        }
                        Err(error) => tracing::error!(%peer,%error,"stealth break failed"),
                        _ => {}
                    }
                }
                let hit_outcome = if pvp::is_player_id(target) {
                    if let Some(account) = account {
                        pvp::hit_player(lobby, account, session, target, attack, true, None, || {
                            Ok(())
                        })
                        .map(|h| (h.damage, h.dead, h.wear))
                    } else {
                        Err("Unauthenticated attacker.")
                    }
                } else if let Some(monsters) = lobby.monsters.as_ref() {
                    monsters
                        .hit_session_owned(target, attack, session, true, || Ok(()))
                        .map(|h| (h.damage, h.dead, h.wear))
                } else {
                    Err("Combat targets unavailable.")
                };
                match hit_outcome {
                    Ok((damage, dead, wear)) => {
                        // Known 1453: a missed hit (no damage) reports ATTACK_FAIL.
                        result = if dead {
                            2
                        } else if damage > 0 {
                            1
                        } else {
                            0
                        };
                        session.next_attack = now + session.combat.delay_ms;
                        // Known 1453 behavior: wear by the calculated damage, so
                        // a killing blow wears fully. Admin one-shot damage keeps
                        // wearing only by the HP it removed.
                        let wear = if session.is_admin && !pvp::is_player_id(target) {
                            damage
                        } else {
                            wear
                        };
                        if let Some(account) = account {
                            durability::attack(
                                sock,
                                peer,
                                lobby,
                                account,
                                session,
                                wear.min(32767) as u16,
                            )
                            .await;
                            item_drain::apply(
                                sock,
                                peer,
                                lobby,
                                account,
                                session,
                                &[(target, damage)],
                            )
                            .await;
                        }
                        tracing::info!(%peer,target,damage,"normal attack applied");
                    }
                    Err(reason) => tracing::info!(%peer,target,reason,"normal attack refused"),
                }
            }
            let mut response = vec![0x08, 1, result];
            response.extend(session.player_id.to_le_bytes());
            response.extend(target.to_le_bytes());
            send_response(sock, peer, &None, &response, "WIZ_ATTACK").await;
        }
        0x1d => {
            if let Some(session) = world.as_mut() {
                population::request(sock, peer, lobby, session, payload).await;
            }
        }
        0x6e => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                rename::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x45 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                storage::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x33 | 0x5b => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                if payload.first() == Some(&0x33) && travel::is_gate(lobby, session, payload) {
                    travel::handle(sock, peer, lobby, account, session, payload).await;
                } else {
                    upgrading::handle(sock, peer, lobby, account, session, payload).await;
                }
            }
        }
        0x27 | 0x4b => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                travel::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x24 | 0x26 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                loot::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x22 => {
            let Some(session) = world.as_ref().filter(|s| s.entered) else {
                return;
            };
            if payload.len() != 4 {
                return;
            }
            let target = u16::from_le_bytes([payload[1], payload[2]]);
            if let Some(packet) = target_hp::query(lobby, session, target) {
                lobby
                    .social
                    .lock()
                    .unwrap()
                    .watch_target(session.player_id, target);
                send_response(sock, peer, &None, &packet, "TARGET_HP").await;
            }
        }
        0x31 => {
            if magic::handle(sock, peer, payload, lobby, account, world.as_mut()).await {
                return;
            }
            let (Some(session), Some(account)) = (world.as_mut().filter(|s| s.entered), account)
            else {
                return;
            };
            if payload.len() != 22 || payload[1] != 3 {
                tracing::warn!(%peer, "unsupported skill stage or malformed request");
                return;
            }
            let id = u32::from_le_bytes(payload[2..6].try_into().unwrap());
            let caster = u16::from_le_bytes(payload[6..8].try_into().unwrap());
            let target = u16::from_le_bytes(payload[8..10].try_into().unwrap());
            let definition = lobby
                .skills
                .as_ref()
                .and_then(|c| c.speeds.get(&id))
                .copied();
            let result = {
                let db = lobby.db.lock().unwrap();
                skills::load(&db, account, session.character.slot).and_then(|mut next| {
                    let cast = if caster != session.player_id
                        || target != session.player_id
                        || definition.is_some_and(|skill| {
                            !skill.learned_by(
                                session.character.class,
                                session.progress.level,
                                &session.progress.points,
                            )
                        }) {
                        Err("This skill's class or learning requirements are not met.")
                    } else if let Some(sprint) = definition {
                        let now = skills::now_ms();
                        if next.slowed(lobby.skills.as_ref(), now) {
                            Err("You cannot use speed skills while slowed.")
                        } else {
                            next.cast(id, sprint, now)
                        }
                    } else {
                        Err("This skill is not implemented yet.")
                    };
                    match cast {
                        Err(reason) => Ok(Err(reason)),
                        Ok(()) => {
                            skills::save(&db, account, session.character.slot, &next)?;
                            Ok(Ok(next))
                        }
                    }
                })
            };
            let next = match result {
                Err(error) => {
                    tracing::error!(%peer, %error, "skill state commit failed");
                    return;
                }
                Ok(Ok(next)) => next,
                Ok(Err(reason)) => {
                    tracing::info!(%peer, id, reason, "skill refused");
                    let mut failure = skills::effect(id, session.player_id);
                    failure[1] = 4;
                    failure[10..].fill(0);
                    send_response(sock, peer, &None, &failure, "SKILL_FAILED").await;
                    let notice = chat::packet(
                        7,
                        session.character.nation(),
                        u16::MAX,
                        "",
                        reason.as_bytes(),
                    );
                    send_response(sock, peer, &None, &notice, "SKILL_NOTICE").await;
                    return;
                }
            };
            session.skills = next;
            send_response(
                sock,
                peer,
                &None,
                &session.skills.mana_packet(),
                "WIZ_MSP_CHANGE",
            )
            .await;
            send_response(
                sock,
                peer,
                &None,
                &skills::effect(id, session.player_id),
                "SPRINT_EFFECT",
            )
            .await;
            tracing::info!(%peer, id, mana=session.skills.mana, until=session.skills.buffs.get(&6).map(|buff|buff.until), "Sprint committed");
        }
        0x29 => {
            let Some(session) = world.as_mut().filter(|s| s.entered) else {
                return;
            };
            if payload.len() == 4 && payload[1] == 4 {
                social::emote(lobby, session, payload, std::time::Instant::now());
                return;
            }
            if payload.len() == 4 && payload[1] == 1 {
                match u16::from_le_bytes([payload[2], payload[3]]) {
                    1 => session.sitting = false,
                    2 => session.sitting = true,
                    _ => return,
                }
                tracing::info!(%peer, sitting=session.sitting, "recovery posture updated");
            }
        }
        0x20 | 0x21 | 0x3b => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                shops::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x78 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                king::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x6d => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                castle_tax::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x28 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                stat_points::handle(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x34 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                stat_points::reset(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x32 => {
            let (Some(session), Some(account)) = (world.as_mut().filter(|s| s.entered), account)
            else {
                return;
            };
            if payload.len() != 2 {
                return;
            }
            let branch = payload[1];
            let result = progress::allocate(
                &lobby.db.lock().unwrap(),
                account,
                session.character.slot,
                session.character.class,
                branch,
            );
            match result {
                Ok((progress, accepted)) => {
                    session.progress = progress;
                    if !accepted
                        && let Some(points) = session.progress.points.get(usize::from(branch))
                    {
                        send_response(
                            sock,
                            peer,
                            &None,
                            &[0x32, branch, *points],
                            "SKILL_POINTS_REFUSED",
                        )
                        .await;
                    }
                    tracing::info!(%peer,branch,accepted,free=session.progress.points[0],"skill points allocation");
                }
                Err(error) => tracing::error!(%peer,%error,"skill allocation save failed"),
            }
        }
        0x48 => {
            if matches!(payload, [0x48] | [0x48, 0])
                && let (Some(session), Some(account)) = (world.as_mut(), account)
            {
                town::handle(sock, peer, lobby, account, session).await;
            }
        }
        0x49 => {
            if let (Some(session), Some(account)) = (world.as_ref(), account) {
                for reply in friends::process(lobby, account, session, payload) {
                    send_response(sock, peer, &None, &reply, "FRIEND_PROCESS").await;
                }
            }
        }
        0x6A => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                for reply in letters::process(lobby, account, session, payload) {
                    send_response(sock, peer, &None, &reply, "LETTER_SYSTEM").await;
                }
            }
        }
        0x7D => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                for reply in logos::process(lobby, account, session, payload) {
                    send_response(sock, peer, &None, &reply, "LOGOS_SHOUT").await;
                }
            }
        }
        0x35 => {
            if let Some(session) = world.as_ref().filter(|s| s.entered && !s.zone_loading)
                && account.is_some()
            {
                match payload {
                    [0x35, 1, rest @ ..] => {
                        let recipient = social::name(rest);
                        let reply = lobby
                            .social
                            .lock()
                            .unwrap()
                            .select_whisper(session.player_id, recipient);
                        send_response(sock, peer, &None, &reply, "CHAT_TARGET").await;
                    }
                    [0x35, 2, blocked @ (0 | 1)] => {
                        lobby
                            .social
                            .lock()
                            .unwrap()
                            .set_whisper_block(session.player_id, *blocked == 1);
                    }
                    _ => {}
                }
            }
        }
        0x10 => {
            let Some(session) = world.as_mut().filter(|session| session.entered) else {
                return;
            };
            let Some((channel, text)) = chat::parse(payload) else {
                tracing::warn!(%peer, "invalid or unsupported chat request");
                return;
            };
            if channel == 1
                && let Some(account) = account
            {
                let can_use_admin_chat =
                    admin::is_admin(&lobby.db.lock().unwrap(), account, session.character.slot)
                        .unwrap_or(false);
                if can_use_admin_chat {
                    if let Some(reply) = operator_chat::command(lobby, account, session, text) {
                        send_response(sock, peer, &None, &reply, "OPERATOR_CHAT").await;
                        return;
                    }
                    if social::visibility_command(sock, peer, lobby, account, session, text).await
                        || gm_teleport::handle(sock, peer, lobby, account, session, text).await
                        || gm_teleport::handle_player(sock, peer, lobby, account, session, text)
                            .await
                        || gm_zone::handle(sock, peer, lobby, account, session, text).await
                        || gm_spawn::handle(sock, peer, lobby, account, session, text).await
                        || utility::training_command(sock, peer, lobby, account, session, text)
                            .await
                    {
                        return;
                    }
                }
            }
            if channel == 1
                && let Some((command, prefixed)) = chat::player_command(text)
            {
                if let Some(packet) = loot::command(session, command) {
                    send_response(sock, peer, &None, &packet, "AUTOLOOT_COMMAND").await;
                    return;
                }
                if let Some(account) = account
                    && let Some(packets) = clan_fund::command(lobby, account, session, command)
                {
                    for packet in packets {
                        send_response(sock, peer, &None, &packet, "CLAN_FUND").await;
                    }
                    return;
                }
                if let Some(account) = account
                    && quest_journal::handle(sock, peer, lobby, account, session, command).await
                {
                    return;
                }
                if let Some(packet) = event_runtime::bdw_chat(lobby, session, command) {
                    send_response(sock, peer, &None, &packet, "BDW_COMMAND").await;
                    return;
                }
                if command.eq_ignore_ascii_case(b"/rename")
                    || command.eq_ignore_ascii_case(b"rename")
                {
                    if let Some(account) = account {
                        rename::command(sock, peer, lobby, account, session).await;
                    }
                    return;
                }
                // `/town` is the native client's own command; `cmd town` is the same.
                if command.eq_ignore_ascii_case(b"/town") || command.eq_ignore_ascii_case(b"town") {
                    if let Some(account) = account {
                        town::handle(sock, peer, lobby, account, session).await;
                    }
                    return;
                }
                if prefixed {
                    let help = if command.eq_ignore_ascii_case(b"bdw")
                        || command.eq_ignore_ascii_case(b"+bdw")
                    {
                        b"Border Defence War sign-up is not open.".as_slice()
                    } else {
                        chat::PLAYER_HELP.as_bytes()
                    };
                    let packet = operator_chat::notice(help);
                    send_response(sock, peer, &None, &packet, "PLAYER_HELP").await;
                    return;
                }
            }
            if let Some(account) = account
                && operator_chat::is_muted(&mut lobby.social.lock().unwrap(), account)
            {
                let packet = operator_chat::notice(b"Your chat is muted.");
                send_response(sock, peer, &None, &packet, "CHAT_MUTED").await;
                return;
            }
            if channel == chat::MERCHANT_CHANNEL {
                merchant::announce(&mut lobby.social.lock().unwrap(), session.player_id, text);
                return;
            }
            if channel == 2 {
                let sent = account.is_some()
                    && lobby
                        .social
                        .lock()
                        .unwrap()
                        .whisper(session.player_id, text);
                if !sent {
                    let reply = operator_chat::notice(b"Whisper recipient is unavailable.");
                    send_response(sock, peer, &None, &reply, "CHAT_NOTICE").await;
                }
                return;
            }
            if matches!(channel, 3 | 6 | 15 | chat::COMMAND_CHANNEL)
                && lobby
                    .social
                    .lock()
                    .unwrap()
                    .chat(session.player_id, channel, text)
            {
                return;
            }
            if channel == chat::COMMAND_CHANNEL {
                // Non-captains are ignored, as in the known 1453 server.
                return;
            }
            if matches!(channel, 3 | 6 | 15) {
                let text = match channel {
                    3 => b"You are not in a party.".as_slice(),
                    6 => b"You are not in a clan.".as_slice(),
                    _ => b"You are not in an alliance.".as_slice(),
                };
                let packet = chat::packet(7, session.character.nation(), u16::MAX, "", text);
                send_response(sock, peer, &None, &packet, "CHAT_NOTICE").await;
            } else {
                if channel == 5 {
                    // Known 1453 server behavior: a shout needs current MP of at
                    // least max MP / 5 and spends exactly that (integer division, so
                    // a tiny pool shouts free). Its coin requirement for low levels is
                    // commented out, and there is no other eligibility rule. The text
                    // reaches the sender's region only.
                    let Some(account) = account else {
                        return;
                    };
                    let result = {
                        let db = lobby.db.lock().unwrap();
                        skills::load(&db, account, session.character.slot).and_then(|mut next| {
                            let cost = next.max_mana / 5;
                            if next.mana < cost {
                                return Ok(None);
                            }
                            next.mana -= cost;
                            skills::save(&db, account, session.character.slot, &next)?;
                            Ok(Some(next))
                        })
                    };
                    match result {
                        Ok(Some(next)) => {
                            session.skills = next;
                            send_response(
                                sock,
                                peer,
                                &None,
                                &session.skills.mana_packet(),
                                "SHOUT_MANA",
                            )
                            .await;
                        }
                        Ok(None) => {
                            let notice = chat::packet(
                                7,
                                session.character.nation(),
                                u16::MAX,
                                "",
                                b"Not enough mana to shout.",
                            );
                            send_response(sock, peer, &None, &notice, "CHAT_NOTICE").await;
                            return;
                        }
                        Err(error) => {
                            tracing::error!(%peer, %error, "shout mana commit failed");
                            return;
                        }
                    }
                }
                let message = chat::Message {
                    channel,
                    position: session.position,
                    packet: chat::packet(
                        channel,
                        session.character.nation(),
                        session.player_id,
                        &session.character.name,
                        text,
                    ),
                };
                let _ = lobby.chat.send(message);
                if channel == 1 {
                    // After the normal broadcast: the bots may react to a few
                    // phrases (`hunt_humans.rs`); the chat itself is untouched.
                    lobby
                        .social
                        .lock()
                        .unwrap()
                        .bot_link
                        .ask(session.player_id, 1, text);
                }
            }
        }
        // Opcode 0x0C: WIZ_ALLCHAR_INFO_REQ
        0x0C => {
            tracing::info!(%peer, dump = %format_hex(payload), "handling game server WIZ_ALLCHAR_INFO_REQ (0x0C)");
            let result = characters::list_payload(&lobby.db.lock().unwrap(), account);
            let response = match result {
                Ok(response) => response,
                Err(error) => {
                    tracing::error!(%peer, %error, "character list database error");
                    vec![0x0C, 0]
                }
            };
            let packet = frame_packet(&response);
            tracing::info!(%peer, dump = %format_hex(&packet), "sending WIZ_ALLCHAR_INFO_REQ (0x0C) response");
            if let Err(e) = sock.write_all(&packet).await {
                tracing::error!(%peer, error = %e, "failed to send WIZ_ALLCHAR_INFO_REQ response");
            }
        }
        // Opcode 0x41: WIZ_SPEEDHACK_CHECK / Heartbeat
        0x55 | 0x64 => {
            if let (Some(account), Some(s)) = (account, world.as_mut()) {
                npc_scripts::handle(sock, peer, lobby, account, s, payload).await;
            }
        }
        0x12 => {
            if let (Some(account), Some(s)) = (account, world.as_mut()) {
                town::respawn(sock, peer, lobby, account, s, payload).await;
            }
        }
        0x1F => {
            let response = inventory::handle(lobby, account, world.as_mut(), payload);
            let costume_changed =
                response.get(1) == Some(&1) && payload.get(1).is_some_and(|d| matches!(d, 7 | 8));
            send_response(sock, peer, &None, &response, "ITEM_MOVE").await;
            if costume_changed && let Some(s) = world.as_ref() {
                let mut weight = vec![0x54];
                weight.extend(s.combat.weight.to_le_bytes());
                for packet in [
                    weight,
                    s.skills.hp_packet_from(0xffff),
                    s.skills.mana_packet(),
                ] {
                    send_response(sock, peer, &None, &packet, "COSTUME_ATTRIBUTES").await;
                }
            }
        }
        0x3F => {
            for response in inventory::remove(lobby, account, world.as_mut(), payload) {
                send_response(sock, peer, &None, &response, "ITEM_REMOVE").await;
            }
        }
        0x79 => {
            if let (Some(account), Some(s)) = (account, world.as_ref().filter(|s| s.entered)) {
                let result = hotkeys::process(
                    &lobby.db.lock().unwrap(),
                    account,
                    s.character.slot,
                    payload,
                );
                match result {
                    Ok(Some(packet)) => {
                        send_response(sock, peer, &None, &packet, "SKILLBAR_LOAD").await
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%peer,%error,"skillbar request refused"),
                }
            }
        }
        0x70 => {
            if let (Some(session), Some(account)) = (world.as_mut(), account) {
                clan_promotion::cape(sock, peer, lobby, account, session, payload).await;
            }
        }
        0x41 => {
            tracing::debug!(%peer, dump = %format_hex(payload), "handling game server WIZ_SPEEDHACK_CHECK (0x41)");
            // Known 1453 server behavior: this periodic client check sends no reply.
            // The server only compares the position with the last checked one and
            // warps the player back when the squared distance / 100 reaches the
            // class speed limit (45 default, 67 warrior/mage/priest, 90 rogue/captain,
            // plus 10 tolerance), else it records the position. RE-KO validates
            // movement per packet instead (see movement), so nothing is answered.
        }
        _ => {
            tracing::warn!(%peer, opcode = %format!("0x{opcode:02X}"), dump = %format_hex(payload), "unhandled game server opcode; no response implemented; client may wait indefinitely");
        }
    }
}

async fn tick_character(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &lobby::Lobby,
    account: &str,
    session: &mut world_entry::Session,
    now: u64,
) {
    match suppression::tick(lobby, account, session, now) {
        Ok(packets) => {
            for p in packets {
                send_response(sock, peer, &None, &p, "SUPPRESSION_COMPLETION").await;
            }
        }
        Err(error) => tracing::error!(%error,"suppression return could not be saved"),
    }
    gm_teleport::summoned(sock, peer, lobby, account, session).await;
    match event_runtime::session_tick(lobby, account, session) {
        Ok(packets) => {
            for p in packets {
                send_response(sock, peer, &None, &p, "EVENT_SESSION").await;
            }
        }
        Err(error) => tracing::error!(%error,"event zone or reward update failed"),
    }
    if !session.entered {
        return;
    }
    let exchanging = trade::busy(&lobby.social.lock().unwrap(), session.player_id);
    if !exchanging {
        loot::auto_tick(sock, peer, lobby, account, session, now).await;
    }
    transformation::refresh(sock, peer, lobby, account, session).await;
    utility::npc_strikes(sock, peer, lobby, account, session, now).await;
    if let Some(world) = &lobby.monsters {
        for credit in world.take_experience(&session.character.name) {
            quest_rewards::monster(sock, peer, lobby, account, session, &credit).await;
        }
        for packet in quest_rewards::quest_kills(lobby, account, session) {
            send_response(sock, peer, &None, &packet, "QUEST_MONSTER_PROGRESS").await;
        }
    }
    let recovery_due = now >= session.next_regen;
    let expiry_due = session.skills.buffs.values().any(|buff| now >= buff.until);
    let periodic_due = session
        .skills
        .periodic
        .values()
        .any(|effect| now >= effect.next || now >= effect.until);
    if !recovery_due && !expiry_due && !periodic_due {
        return;
    }
    let result = {
        let db = lobby.db.lock().unwrap();
        skills::load(&db, account, session.character.slot).and_then(|mut next| {
            let before = next.hp;
            let previous_status = next.periodic_statuses();
            let damage_effects = next
                .periodic
                .values()
                .filter(|effect| effect.amount < 0)
                .count();
            let periodic_damage = next.tick_periodic(now);
            let died = before > 0 && next.hp == 0;
            if died {
                travel::clear_zone_effects(&mut next, lobby.skills.as_ref());
            }
            let (_, mp) = if recovery_due {
                next.regenerate(
                    session.progress.level,
                    session.character.class,
                    session.sitting,
                )
            } else {
                (0, 0)
            };
            let expired = next.expire(now);
            let mut restored_scrolls = Vec::new();
            for &cat in &expired {
                if let Some(scroll) = travel::restore_suspended_scroll(&mut next, cat, now) {
                    restored_scrolls.push((cat, scroll));
                }
            }
            if expired.iter().any(|c| matches!(c, 1 | 7))
                || restored_scrolls.iter().any(|(c, _)| matches!(c, 1 | 7))
            {
                let stats = utility::effective(
                    session,
                    &next,
                    lobby.skills.as_ref(),
                    lobby.combat.as_ref(),
                );
                next.set_limits(stats.hp, stats.mp);
            }
            let hp = (i32::from(next.hp) - i32::from(before)) as i16;
            let ended_damage_effects = damage_effects
                - next
                    .periodic
                    .values()
                    .filter(|effect| effect.amount < 0)
                    .count();
            if hp != 0 || mp != 0 || !expired.is_empty() || periodic_due || ended_damage_effects > 0
            {
                skills::save(&db, account, session.character.slot, &next)?;
            }
            Ok((
                next,
                hp,
                mp,
                expired,
                restored_scrolls,
                died,
                periodic_damage,
                previous_status,
                ended_damage_effects,
            ))
        })
    };
    if recovery_due {
        session.next_regen = now + 6000;
    }
    match result {
        Ok((
            next,
            hp,
            mp,
            expired,
            restored_scrolls,
            died,
            periodic_damage,
            previous_status,
            ended_damage_effects,
        )) => {
            let was_slowed =
                session.skills.slowed(lobby.skills.as_ref(), 0) || session.skills.stunned(0);
            session.skills = next;
            let previous = (
                session.combat.attack,
                session.combat.defence,
                session.combat.resistance,
            );
            utility::refresh(session, lobby.skills.as_ref(), lobby.combat.as_ref());
            if expired.iter().any(|c| matches!(c, 1 | 7))
                || restored_scrolls.iter().any(|(c, _)| matches!(c, 1 | 7))
            {
                send_response(
                    sock,
                    peer,
                    &None,
                    &session.skills.hp_packet(0),
                    "STAT_BUFF_HEALTH_LIMIT",
                )
                .await;
                send_response(
                    sock,
                    peer,
                    &None,
                    &session.skills.mana_packet(),
                    "STAT_BUFF_MANA_LIMIT",
                )
                .await;
            }
            if previous
                != (
                    session.combat.attack,
                    session.combat.defence,
                    session.combat.resistance,
                )
            {
                send_response(
                    sock,
                    peer,
                    &None,
                    &inventory::attributes(&session.combat, 2),
                    "BUFF_ATTRIBUTES",
                )
                .await;
            }
            let mut last_source = None;
            let mut player_dot = false;
            {
                let mut hub = lobby.social.lock().unwrap();
                for (key, damage, current) in periodic_damage {
                    let source = hub.periodic_sources.get(&(session.player_id, key)).copied();
                    player_dot |= source.is_some();
                    if let Some(source) = source.filter(|id| {
                        hub.players.get(id).is_some_and(|player| {
                            player.s.entered
                                && !player.s.zone_loading
                                && player.s.position.zone == session.position.zone
                        })
                    }) {
                        last_source = Some(source);
                        let mut packet = target_hp::packet(
                            session.player_id,
                            u32::from(session.skills.max_hp),
                            u32::from(current),
                        );
                        packet[12..14]
                            .copy_from_slice(&(-(damage.min(32767) as i16)).to_le_bytes());
                        hub.send(source, packet);
                    }
                }
            }
            if let Some(source) = last_source {
                send_response(
                    sock,
                    peer,
                    &None,
                    &session.skills.hp_packet_from(source),
                    "PERIODIC_DAMAGE",
                )
                .await;
            } else if hp != 0 {
                send_response(
                    sock,
                    peer,
                    &None,
                    &session.skills.hp_packet(if hp < 0 { -1 } else { hp }),
                    "HP_REGEN",
                )
                .await;
            }
            let current_status = session.skills.periodic_statuses();
            for _ in 0..ended_damage_effects {
                send_response(
                    sock,
                    peer,
                    &None,
                    &skills::DAMAGE_DURATION_EXPIRED,
                    "PERIODIC_EFFECT_END",
                )
                .await;
            }
            for (index, (was_active, active)) in
                previous_status.into_iter().zip(current_status).enumerate()
            {
                if was_active && !active {
                    send_response(
                        sock,
                        peer,
                        &None,
                        &[0x5e, 2, index as u8 + 1, 0],
                        "PERIODIC_STATUS_END",
                    )
                    .await;
                }
            }
            if was_slowed
                && !session.skills.slowed(lobby.skills.as_ref(), now)
                && !session.skills.stunned(now)
            {
                send_response(sock, peer, &None, &[0x5e, 2, 3, 0], "SLOW_STATUS_END").await;
            }
            if died {
                if let Some(source) = last_source {
                    pvp::credit_periodic_kill(lobby, source, account, session);
                }
                // A monster damage-over-time death takes experience like a hit.
                let killer = if player_dot {
                    death::Killer::Player
                } else {
                    death::Killer::Monster { patrol: false }
                };
                if let Some(packet) = death::after_death(lobby, account, session, killer) {
                    send_response(sock, peer, &None, &packet, "DEATH_EXPERIENCE").await;
                }
                session.pending_cast = None;
                // A dead mage's paid projectiles no longer land.
                session.magic_projectiles.clear();
                session.merchant = None;
                session.anvil = None;
                session.npc_dialog = None;
                lobby.social.lock().unwrap().player_died(session.player_id);
            }
            if mp != 0 {
                send_response(sock, peer, &None, &session.skills.mana_packet(), "MP_REGEN").await;
            }
            for category in expired {
                if category == transformation::CATEGORY
                    || category >= travel::SUSPENDED_SCROLL_OFFSET
                {
                    continue;
                }
                if category == 91 {
                    magic::visibility(lobby, session, false);
                }
                if category == 92 {
                    send_response(sock, peer, &None, &[0x42, 0, 0, 0], "STEALTH_DETECT_END").await;
                }
                if category == 20 {
                    send_response(sock, peer, &None, &[0x5e, 2, 4, 0], "BLIND_STATUS_END").await;
                    if !current_status[1] {
                        send_response(sock, peer, &None, &[0x5e, 2, 2, 0], "BLIND_VISUAL_END")
                            .await;
                    }
                }
                if category == 32 {
                    let mut hub = lobby.social.lock().unwrap();
                    for slot in [6usize, 8usize] {
                        let item = session.equipment[slot];
                        if item.id != 0 {
                            let pkt = pvp::user_look_change(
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
                send_response(sock, peer, &None, &[0x31, 5, category], "BUFF_EXPIRED").await;
            }
            for (_category, scroll) in restored_scrolls {
                let pkt = utility::buff_restore_packet(session.player_id, scroll, now);
                send_response(sock, peer, &None, &pkt, "SCROLL_REINSTATED").await;
            }
        }
        Err(error) => tracing::error!(%peer,%error,"recovery/buff state commit failed"),
    }
}

fn enable_game_keepalive(sock: &TcpStream) -> std::io::Result<()> {
    // A VPN drop may leave TCP half open. Let the transport probe idle clients
    // so a dead peer cannot hold its account lease until server shutdown.
    let keepalive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(60));
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    let keepalive = keepalive
        .with_interval(Duration::from_secs(10))
        .with_retries(5);
    socket2::SockRef::from(sock).set_tcp_keepalive(&keepalive)
}

/// Handles incoming game client connection on port 15001.
async fn handle_game_client(mut sock: TcpStream, peer: SocketAddr, lobby: Arc<lobby::Lobby>) {
    tracing::info!(%peer, "game client connected to game server (15001)");
    let _ = sock.set_nodelay(true);
    if let Err(error) = enable_game_keepalive(&sock) {
        tracing::warn!(%peer, %error, "could not configure game TCP keepalive");
    }
    let mut disconnect_socket = None;
    let mut buf = [0u8; 4096];
    let mut decoder = framing::Decoder::default();
    let mut packet_count = 0u64;
    let mut last_opcode = None;
    let mut idle_reported = false;
    let mut lease: Option<lobby::AccountLease<'_>> = None;
    let mut world: Option<world_entry::Session> = None;
    let mut social_guard = social::Guard {
        lobby: lobby.clone(),
        id: None,
    };
    let mut chat_receiver = lobby.chat.subscribe();
    let mut npc_receiver = lobby.monsters.as_ref().map(|w| w.events.subscribe());
    let mut skill_tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_received = tokio::time::Instant::now();
    let mut social_notify: Option<Arc<tokio::sync::Notify>> = None;
    let kicked = 'connection: loop {
        if social_guard.disconnect_requested()
            || lease.as_ref().is_some_and(|l| l.signal().requested())
        {
            break true;
        }
        let kick_signal = lease.as_ref().map(|l| l.signal().clone());
        let read = tokio::select! {
            _=async {kick_signal.as_ref().unwrap().notify.notified().await}, if kick_signal.is_some()=> {
                continue;
            }
            _=async {social_notify.as_ref().unwrap().notified().await}, if social_notify.is_some()=> {
                if social_guard.disconnect_requested() {
                    break true;
                }
                if let (Some(session),Some(account))=(world.as_mut(),lease.as_ref().map(lobby::AccountLease::name)) {
                    clan_promotion::transfer(&mut sock,peer,&lobby,session).await;
                    social::synchronize(&lobby,account,session);
                    social::flush(&mut sock,peer,&lobby,session).await;
                }
                continue;
            }
            event=async {npc_receiver.as_mut().unwrap().recv().await}, if npc_receiver.is_some()=> {
                match event {
                    Ok(event)=> {if let Some(packet)=world.as_mut().and_then(|s|population::event_packet(&event,&lobby,s)) {send_response(&mut sock,peer,&None,&packet,"COMBAT_WORLD").await;} }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count))=>tracing::warn!(%peer,count,"combat subscriber lagged"),
                    Err(tokio::sync::broadcast::error::RecvError::Closed)=>return,
                }
                continue;
            }
            _ = skill_tick.tick() => {
                if let (Some(session), Some(account)) = (world.as_mut().filter(|s| s.entered), lease.as_ref().map(lobby::AccountLease::name)) {
                    clan_promotion::transfer(&mut sock,peer,&lobby,session).await;
                    if !session.entered { continue; }
                    environment::sync(&mut sock,peer,&lobby,session,false, chrono::Local::now).await;
                    let packets=visuals::capture(tick_character(&mut sock,peer,&lobby,account,session,skills::now_ms())).await;
                    social::synchronize(&lobby,account,session);
                    visuals::publish(&lobby,session,packets);
                    social::flush(&mut sock,peer,&lobby,session).await;
                }
                continue;
            }
            event = chat_receiver.recv() => {
                match event {
                    Ok(message) => {
                        if world.as_ref().is_some_and(|session| message.visible_to(session)) {
                            send_response(&mut sock, peer, &None, &message.packet, "WIZ_CHAT").await;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => tracing::warn!(%peer, count, "chat subscriber lagged"),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
                continue;
            }
            _ = tokio::time::sleep_until(last_received + Duration::from_secs(15)), if !idle_reported => {
                    tracing::warn!(%peer, packet_count, ?last_opcode, pending_bytes = decoder.pending(), "game connection idle for 15 seconds; watcher active, connection kept open");
                    idle_reported = true;
                    continue;
            },
            read = sock.read(&mut buf) => read,
        };
        match read {
            Ok(0) => {
                tracing::info!(%peer, packet_count, pending_bytes = decoder.pending(), "game client disconnected (EOF)");
                break false;
            }
            Ok(n) => {
                let data = &buf[..n];
                idle_reported = false;
                last_received = tokio::time::Instant::now();
                tracing::info!(%peer, bytes = n, "received game server bytes");

                decoder.push(data);
                loop {
                    match decoder.next() {
                        Ok(Some(payload)) => {
                            if social_guard.disconnect_requested() {
                                break 'connection true;
                            }
                            if payload.starts_with(&[0x10, 2]) {
                                tracing::info!(%peer, bytes = payload.len(), "received private chat packet");
                            } else if payload.first() != Some(&1) {
                                tracing::info!(%peer,dump=%format_hex(&payload),"received game request");
                            }
                            packet_count += 1;
                            last_opcode = payload.first().map(|opcode| format!("0x{opcode:02X}"));
                            let span = tracing::info_span!("request", packet = packet_count, opcode = %last_opcode.as_deref().unwrap_or("empty"));
                            if payload.first() == Some(&1) {
                                if lease.is_none() {
                                    lease = if payload.len() == 1 {
                                        // Bare request (no credentials): unambiguous
                                        // one-time IP association only.
                                        lobby.claim_game_login(peer.ip())
                                    } else if let Some(account) =
                                        auth::game_login(lobby.clone(), &payload).await
                                    {
                                        lobby.lease_account(peer.ip(), &account)
                                    } else {
                                        // Credentials were sent and failed: no fallback.
                                        None
                                    };
                                }
                                let nation = lease
                                    .as_ref()
                                    .and_then(|lease| {
                                        characters::nation(&lobby.db.lock().unwrap(), lease.name())
                                            .ok()
                                    })
                                    .unwrap_or(0xff);
                                send_response(&mut sock, peer, &None, &[1, nation], "WIZ_LOGIN")
                                    .instrument(span)
                                    .await;
                                continue;
                            }
                            handle_game_payload(
                                &mut sock,
                                peer,
                                &payload,
                                &lobby,
                                lease.as_ref().map(lobby::AccountLease::name),
                                &mut world,
                            )
                            .instrument(span)
                            .await;
                            let current = world
                                .as_ref()
                                .filter(|s| s.entered || s.zone_loading)
                                .map(|s| s.player_id);
                            if social_guard.id != current {
                                if current.is_some() && disconnect_socket.is_none() {
                                    disconnect_socket = match socket2::SockRef::from(&sock)
                                        .try_clone()
                                    {
                                        Ok(socket) => Some(Arc::new(socket)),
                                        Err(error) => {
                                            tracing::warn!(%peer, %error, "could not clone socket for operator disconnect");
                                            None
                                        }
                                    };
                                }
                                match social_guard.track(current, disconnect_socket.clone()) {
                                    Ok(notify) => social_notify = notify,
                                    Err(()) => break 'connection true,
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            tracing::error!(%peer, error, pending_bytes = decoder.pending(), "invalid game frame; closing connection");
                            break 'connection false;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::error!(%peer, error = %e, "game client read error");
                break false;
            }
        }
    };
    if kicked {
        tracing::info!(%peer, "closing game connection at operator request");
    }
    if let (Some(session), Some(account)) = (
        world.as_mut(),
        lease.as_ref().map(lobby::AccountLease::name),
    ) {
        // Pending kill credit is saved before the final flush.
        quest_rewards::settle_logout(&lobby, account, session);
    }
    if let (Some(session), Some(account)) = (
        world.as_ref().filter(|s| s.entered),
        lease.as_ref().map(lobby::AccountLease::name),
    ) {
        let db = lobby.db.lock().unwrap();
        if let Err(error) = movement::save(&db, account, session.character.slot, session.position) {
            tracing::warn!(%peer, %error, "failed to flush final movement position on disconnect");
        }
        if let Err(error) = skills::pause_scroll_buffs(
            &db,
            account,
            session.character.slot,
            lobby.skills.as_ref(),
            skills::now_ms(),
        ) {
            tracing::warn!(%peer, %error, "failed to pause scroll buffs on disconnect");
        }
    }
    // The online mark is cleared by the account lease when it drops (also on a
    // panic), whether or not a character is still selected.
    if let (Some(world), Some(registry)) = (world.as_ref(), lobby.monsters.as_ref()) {
        registry.take_experience(&world.character.name);
        registry.forget(world.player_id);
    }
}

/// Accept loops for Login Server (15100) and Game Server (15001).
pub async fn run(cfg: Config) -> anyhow::Result<()> {
    let rules = characters::CreationRules::load(&cfg.game_dir)?;
    let bootstrap = world_entry::Bootstrap::load(&cfg.game_dir)?;
    let catalog = starter::Catalog::load(&cfg.game_dir)?;
    let mut lobby = lobby::Lobby::new(open_db(&cfg)?, rules, bootstrap)?;
    lobby.advertised_ip = cfg.advertised_ip;
    tracing::info!(advertised_ip=?cfg.advertised_ip, "game address override; None uses each login connection local address");
    quest_rewards::verify_thresholds(&lobby.db.lock().unwrap())?;
    // Nobody is connected right after a start; drop marks a crash left behind.
    online::clear(&lobby.db.lock().unwrap())?;
    starter::grant_missing(&mut lobby.db.lock().unwrap(), &catalog)?;
    lobby.starters = Some(catalog);
    let mut skill_catalog = skills::Catalog::load(&cfg.game_dir)?;
    skill_catalog.load_type1_add_damage(&lobby.db.lock().unwrap())?;
    lobby.skills = Some(skill_catalog);
    lobby.merchants = shops::load(&lobby.db.lock().unwrap(), &cfg.game_dir)?;
    lobby.merchants.extend(shops::load_population(
        &lobby.db.lock().unwrap(),
        &cfg.game_dir,
    )?);
    lobby
        .merchants
        .extend(shops::load_objects(&lobby.db.lock().unwrap())?);
    let coefficients = PathBuf::from("logs/reference-coefficients.csv");
    if coefficients.exists() {
        lobby.combat = Some(combat::Catalog::load(&cfg.game_dir, &coefficients)?);
        lobby
            .combat
            .as_mut()
            .unwrap()
            .load_level_bounds(&lobby.db.lock().unwrap())?;
        lobby
            .combat
            .as_mut()
            .unwrap()
            .load_item_economy(&lobby.db.lock().unwrap())?;
        lobby
            .combat
            .as_mut()
            .unwrap()
            .load_set_items(&lobby.db.lock().unwrap())?;
    }
    if let Some(catalog) = lobby.combat.as_ref() {
        // A bad MERCHANT_BOT row only disables the bots; the server still starts.
        lobby.merchant_bots = merchant_bot::Market::load(&lobby.db.lock().unwrap(), catalog)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "merchant bots disabled: invalid MERCHANT_BOT rules");
                None
            });
    }
    if let (Some(catalog), Some(spells)) = (lobby.combat.as_ref(), lobby.skills.as_ref()) {
        // A bad HUNT_BOT row only disables the hunters; the server still starts.
        lobby.hunt_bots =
            hunt_bot::Config::load(&lobby.db.lock().unwrap(), catalog, &lobby.rules, spells)
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "hunting bots disabled: invalid HUNT_BOT rules");
                    None
                });
        if let Some(config) = lobby.hunt_bots.as_ref() {
            // The administrator's head count (`op bots hunter`); 0 on a new save.
            let wanted = bots::load_count(&lobby.db.lock().unwrap(), bots::Kind::Hunter)
                .unwrap_or_else(|error| {
                    tracing::error!(%error, "hunting bot count could not be read");
                    0
                });
            config.set_wanted(wanted);
            let natural = bots::load_count(&lobby.db.lock().unwrap(), bots::Kind::Natural)
                .unwrap_or_else(|error| {
                    tracing::error!(%error, "natural bot count could not be read");
                    0
                });
            config.set_natural_wanted(natural);
        }
    }
    let mut target_world = monsters::World::load(&cfg.game_dir)?;
    target_world.social = Some(lobby.social.clone());
    if let Some(catalog) = lobby.combat.as_ref() {
        let mut book = loot::Book::load(&lobby.db.lock().unwrap(), catalog)?;
        book.social = Some(lobby.social.clone());
        target_world.loot = Some(Arc::new(book));
    }
    let targets = Arc::new(target_world);
    targets.load_population(&lobby.db.lock().unwrap(), &cfg.game_dir)?;
    targets.load_ai(&lobby.db.lock().unwrap(), lobby.skills.as_ref())?;
    tokio::spawn(targets.clone().run());
    lobby.monsters = Some(targets);
    // The event controller lock comes before the database lock.
    let (controller, pending) = {
        let db = lobby.db.lock().unwrap();
        (
            event_runtime::load(&db)?,
            event_runtime::pending_names(&db)?,
        )
    };
    *lobby.events.lock().unwrap() = controller;
    lobby.social.lock().unwrap().events.pending = pending;
    let lobby = Arc::new(lobby);
    tokio::spawn(event_runtime::run(lobby.clone()));
    tokio::spawn(np_ranks::run(lobby.clone()));
    tokio::spawn(king::run(lobby.clone()));
    merchant_bot::start(&lobby);
    tokio::spawn(merchant_bot::run(lobby.clone()));
    tokio::spawn(hunt_bot::run(lobby.clone()));
    let login_listener = TcpListener::bind(cfg.bind).await?;
    tracing::info!(addr = %cfg.bind, "listening for login client connections");

    let game_bind = SocketAddr::from(([0, 0, 0, 0], DEFAULT_GAME_PORT));
    let game_listener = TcpListener::bind(game_bind).await?;
    tracing::info!(addr = %game_bind, "listening for game server connections");

    let login_loop = async {
        loop {
            let (sock, peer) = login_listener.accept().await?;
            let _ = sock.set_nodelay(true);
            let connection = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(handle_client(sock, peer, lobby.clone()).instrument(
                tracing::info_span!("connection", connection, service = "login", %peer),
            ));
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };

    let game_loop = async {
        loop {
            let (sock, peer) = game_listener.accept().await?;
            let _ = sock.set_nodelay(true);
            let connection = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(handle_game_client(sock, peer, lobby.clone()).instrument(
                tracing::info_span!("connection", connection, service = "game", %peer),
            ));
        }
        #[allow(unreachable_code)]
        Ok::<(), anyhow::Error>(())
    };

    tokio::try_join!(login_loop, game_loop)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn login_server_lists_use_local_endpoint_or_explicit_override_and_preserve_tail() {
        assert_eq!(Config::default().advertised_ip, None);
        for local in ["127.0.0.1", "127.0.0.2"] {
            for configured in [
                None,
                Some("192.168.1.50".parse::<std::net::Ipv4Addr>().unwrap()),
            ] {
                let mut lobby = lobby::Lobby::new(
                    rusqlite::Connection::open_in_memory().unwrap(),
                    characters::CreationRules::fixture(),
                    world_entry::Bootstrap { next_level_exp: 50 },
                )
                .unwrap();
                lobby.advertised_ip = configured;
                let lobby = Arc::new(lobby);
                for opcode in [0x05, 0xf5] {
                    let listener = TcpListener::bind(format!("{local}:0")).await.unwrap();
                    let mut client = TcpStream::connect(listener.local_addr().unwrap())
                        .await
                        .unwrap();
                    let (mut socket, actual_peer) = listener.accept().await.unwrap();
                    // A distinct source IP must never be echoed as the server address.
                    let peer = SocketAddr::from(([192, 168, 1, 60], actual_peer.port()));
                    handle_payload(&mut socket, peer, &mut None, &[opcode], &lobby).await;
                    let mut header = [0; 4];
                    client.read_exact(&mut header).await.unwrap();
                    let size = usize::from(u16::from_le_bytes([header[2], header[3]]));
                    let mut body = vec![0; size + 2];
                    client.read_exact(&mut body).await.unwrap();
                    assert_eq!(&body[..2], &[opcode, 1]);
                    let len = usize::from(u16::from_le_bytes([body[2], body[3]]));
                    let expected = configured
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| local.to_owned());
                    assert_eq!(&body[4..4 + len], expected.as_bytes());
                    let base = build_server_list_payload(opcode, std::net::Ipv4Addr::LOCALHOST);
                    let oldlen = usize::from(u16::from_le_bytes([base[2], base[3]]));
                    assert_eq!(&body[4 + len..size], &base[4 + oldlen..]);
                    assert_eq!(&body[size..], &[0x55, 0xaa]);
                }
            }
        }
    }

    #[tokio::test]
    async fn admin_basic_hits_are_fixed_bounded_and_revocable_without_affecting_normal_attacks() {
        let Some((mut lobby, mut s)) = world_service_tests::setup() else {
            return;
        };
        let monsters = Arc::new(monsters::World::load(&reko_common::game_dir()).unwrap());
        lobby.monsters = Some(monsters.clone());
        lobby
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO character_privileges VALUES ('test',0,1)", [])
            .unwrap();
        s.position.x = 3250;
        s.position.z = 4060;
        s.combat.range = 2.0;
        s.combat.weapon_kind = 100;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        {
            let db = lobby.db.lock().unwrap();
            population::tests::seed(&db);
            db.execute("UPDATE world_spawns SET hp=75000,armor=60000,x0=3250,x1=3250,z0=4060,z1=4060 WHERE id=12000",[]).unwrap();
            monsters
                .load_population(&db, &reko_common::game_dir())
                .unwrap();
        }
        let account = Some("test");
        let mut world = Some(s);
        let hp = |id| {
            let p = monsters.health(id, 21).unwrap();
            u32::from_le_bytes(p[8..12].try_into().unwrap())
        };
        let request = [8, 1, 0, 0xe0, 0x2e, 110, 0, 0, 0];
        handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut world).await;
        assert_eq!(hp(12000), 45000);
        handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut world).await;
        assert_eq!(hp(12000), 45000, "normal attack delay remains enforced");
        world.as_mut().unwrap().next_attack = 0;
        world.as_mut().unwrap().position.x = 5000;
        handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut world).await;
        assert_eq!(hp(12000), 45000, "remote admin targets remain out of range");
        world.as_mut().unwrap().position.x = 3250;
        handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut world).await;
        assert_eq!(hp(12000), 15000);
        world.as_mut().unwrap().next_attack = 0;
        handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut world).await;
        assert_eq!(hp(12000), 0, "last hit clamps to remaining HP");
        lobby
            .db
            .lock()
            .unwrap()
            .execute("UPDATE character_privileges SET is_admin=0", [])
            .unwrap();
        let s = world.as_mut().unwrap();
        s.next_attack = 0;
        s.position.z = 4000;
        s.combat.weapon_kind = 0;
        s.combat.attack = 1000;
        s.position.x = 3130;
        handle_game_payload(
            &mut socket,
            peer,
            &[8, 1, 0, 0x10, 0x27, 110, 0, 0, 0],
            &lobby,
            account,
            &mut world,
        )
        .await;
        assert_eq!(
            hp(10000),
            25000,
            "ordinary model-based reach remains bounded"
        );
        world.as_mut().unwrap().position.x = 3250;
        handle_game_payload(
            &mut socket,
            peer,
            &[8, 1, 0, 0x10, 0x27, 110, 0, 0, 0],
            &lobby,
            account,
            &mut world,
        )
        .await;
        assert!(!world.as_ref().unwrap().is_admin);
        assert!(
            (15001..25000).contains(&hp(10000)),
            "revocation restores ordinary damage immediately"
        );
    }

    async fn exchange(client: &mut TcpStream, payload: &[u8]) -> Vec<u8> {
        client.write_all(&frame_packet(payload)).await.unwrap();
        receive(client).await
    }

    pub(super) async fn receive(client: &mut TcpStream) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut header = [0; 4];
            client.read_exact(&mut header).await.unwrap();
            assert_eq!(&header[..2], &[0xAA, 0x55]);
            let len = u16::from_le_bytes([header[2], header[3]]) as usize;
            let mut body = vec![0; len + 2];
            client.read_exact(&mut body).await.unwrap();
            assert_eq!(&body[len..], &[0x55, 0xAA]);
            body.truncate(len);
            body
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn timer_recovery_obeys_posture_and_expiry_without_extra_requests() {
        let lobby = lobby::Lobby::new(
            rusqlite::Connection::open_in_memory().unwrap(),
            characters::CreationRules::fixture(),
            world_entry::Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        let character = characters::Character {
            slot: 0,
            name: "Recovery".into(),
            race: 2,
            class: 102,
            face: 0,
            hair: 0,
            stats: [60, 60, 80, 50, 50],
        };
        {
            let mut db = lobby.db.lock().unwrap();
            characters::ensure_account(&db, "recovery").unwrap();
            characters::set_nation(&db, "recovery", 1).unwrap();
            characters::create(&mut db, "recovery", &character).unwrap();
            let state = skills::State {
                periodic: std::collections::HashMap::new(),
                hp: 90,
                mana: 40,
                buffs: [(
                    6,
                    skills::Buff {
                        skill: 102001,
                        until: 6000,
                    },
                )]
                .into_iter()
                .collect(),
                ..skills::State::default()
            };
            skills::save(&db, "recovery", 0, &state).unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        let mut session = world_entry::Session::new(character).unwrap();
        session.entered = true;
        tick_character(&mut socket, peer, &lobby, "recovery", &mut session, 0).await;
        assert_eq!(receive(&mut client).await, [0x18, 100, 0, 43, 0]);
        let mut world = Some(session);
        let account = Some("recovery");
        handle_game_payload(
            &mut socket,
            peer,
            &[0x29, 1, 2, 0],
            &lobby,
            account,
            &mut world,
        )
        .await;
        let session = world.as_mut().unwrap();
        assert!(session.sitting);
        tick_character(&mut socket, peer, &lobby, "recovery", session, 5999).await;
        assert_eq!(session.skills.mana, 43);
        tick_character(&mut socket, peer, &lobby, "recovery", session, 6000).await;
        assert_eq!(receive(&mut client).await, [0x17, 100, 0, 94, 0, 4, 0]);
        assert_eq!(receive(&mut client).await, [0x18, 100, 0, 62, 0]);
        assert_eq!(receive(&mut client).await, [0x31, 5, 6]);
        assert_eq!(
            skills::load(&lobby.db.lock().unwrap(), "recovery", 0)
                .unwrap()
                .mana,
            62
        );
        handle_game_payload(
            &mut socket,
            peer,
            &[0x29, 1, 1, 0],
            &lobby,
            account,
            &mut world,
        )
        .await;
        let session = world.as_mut().unwrap();
        assert!(!session.sitting);
        tick_character(&mut socket, peer, &lobby, "recovery", session, 12000).await;
        assert_eq!(receive(&mut client).await, [0x18, 100, 0, 65, 0]);
        assert_eq!(session.skills.hp, 94);
    }

    #[tokio::test]
    async fn periodic_expiry_and_death_notify_the_player_and_observer() {
        let lobby = lobby::Lobby::new(
            rusqlite::Connection::open_in_memory().unwrap(),
            characters::CreationRules::fixture(),
            world_entry::Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        let mut session = world_entry::Session::new(characters::Character {
            slot: 0,
            name: "Bleeding".into(),
            race: 2,
            class: 102,
            face: 0,
            hair: 0,
            stats: [60, 60, 80, 50, 50],
        })
        .unwrap();
        session.player_id = 1;
        session.entered = true;
        session.snapshot_sent = true;
        session.next_regen = 6000;
        session.skills.hp = 20;
        session.skills.periodic.insert(
            900_006,
            skills::Periodic {
                amount: -5,
                next: 2000,
                until: 2000,
            },
        );
        session.skills.periodic.insert(
            900_004,
            skills::Periodic {
                amount: -50,
                next: 4000,
                until: 6000,
            },
        );
        {
            let mut db = lobby.db.lock().unwrap();
            characters::ensure_account(&db, "bleeding").unwrap();
            characters::set_nation(&db, "bleeding", 1).unwrap();
            characters::create(&mut db, "bleeding", &session.character).unwrap();
            skills::save(&db, "bleeding", 0, &session.skills).unwrap();
        }
        let mut observer = session.clone();
        observer.player_id = 2;
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.synchronize("bleeding", &session);
            hub.synchronize("observer", &observer);
            hub.periodic_sources.insert((1, 900_006), 2);
            hub.periodic_sources.insert((1, 900_004), 2);
            hub.take_queue(1);
            hub.take_queue(2);
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        tick_character(&mut socket, peer, &lobby, "bleeding", &mut session, 2000).await;
        let hp = receive(&mut client).await;
        assert_eq!((hp[0], &hp[5..]), (0x17, [2, 0].as_slice()));
        assert_eq!(receive(&mut client).await, [0x31, 5, 200]);
        assert_eq!(receive(&mut client).await, [0x5e, 2, 2, 0]);
        assert_eq!(session.skills.hp, 15);
        tick_character(&mut socket, peer, &lobby, "bleeding", &mut session, 4000).await;
        assert_eq!(receive(&mut client).await, [0x17, 100, 0, 0, 0, 2, 0]);
        assert_eq!(receive(&mut client).await, [0x31, 5, 200]);
        assert_eq!(receive(&mut client).await, [0x5e, 2, 1, 0]);
        assert_eq!(session.skills.hp, 0);
        {
            let mut hub = lobby.social.lock().unwrap();
            assert_eq!(hub.take_queue(1), [vec![0x11, 1, 0]]);
            let observer = hub.take_queue(2);
            assert_eq!(observer[0][0], 0x22);
            assert_eq!(&observer[0][12..], &(-5i16).to_le_bytes());
            assert_eq!(&observer[1][12..], &(-15i16).to_le_bytes());
            assert_eq!(observer[2], [0x11, 1, 0]);
        }
        session.player_id = 3;
        session.skills = skills::load(&lobby.db.lock().unwrap(), "bleeding", 0).unwrap();
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.disconnect(1);
            hub.synchronize("bleeding", &session);
            hub.take_queue(3);
        }
        let mut world = Some(session);
        handle_game_payload(
            &mut socket,
            peer,
            b"\x0d\x02\x08Bleeding",
            &lobby,
            Some("bleeding"),
            &mut world,
        )
        .await;
        assert_eq!(receive(&mut client).await, [0x11, 3, 0]);
    }

    #[tokio::test]
    async fn selected_character_data_precedes_world_acknowledgement() {
        let mut lobby = lobby::Lobby::new(
            rusqlite::Connection::open_in_memory().unwrap(),
            characters::CreationRules::fixture(),
            world_entry::Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        lobby.skills = Some(skills::Catalog::fixture(std::collections::HashMap::from([
            (
                102001,
                skills::SpeedSkill {
                    mana: 5,
                    duration_ms: 500,
                    cooldown_ms: 6000,
                    speed_percent: 150,
                    skill_group: 1020,
                    required_points: 1,
                },
            ),
        ])));
        let lobby = Arc::new(lobby);
        let character = characters::Character {
            slot: 0,
            name: "AdminSiken".into(),
            race: 2,
            class: 102,
            face: 0,
            hair: 0,
            stats: [60, 60, 80, 50, 50],
        };
        lobby
            .record_login("127.0.0.1".parse().unwrap(), "admin")
            .unwrap();
        characters::set_nation(&lobby.db.lock().unwrap(), "admin", 1).unwrap();
        assert_eq!(
            characters::create(&mut lobby.db.lock().unwrap(), "admin", &character).unwrap(),
            0
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        let server = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
        assert_eq!(exchange(&mut client, &[1]).await, [1, 1]);
        let mut select = vec![4, 0, 0, 10, 0];
        select.extend_from_slice(b"OtherNameX");
        select.extend_from_slice(&[1, 21]);
        assert_eq!(exchange(&mut client, &select).await, [4, 0]);
        select[5..15].copy_from_slice(b"AdminSiken");
        assert_eq!(
            exchange(&mut client, &select).await,
            [4, 1, 21, 0x80, 0x0C, 0xA0, 0x0F, 0, 0, 0]
        );
        let mut start = vec![0x0D, 1, 10];
        start.extend_from_slice(b"AdminSiken");
        let snapshot = exchange(&mut client, &start).await;
        assert_eq!(snapshot[0], 0x0E);
        assert_eq!(&snapshot[4..14], b"AdminSiken");
        assert_eq!(&snapshot[20..24], &[1, 2, 102, 0]);
        assert!(snapshot.len() > 900);
        assert_eq!(receive(&mut client).await, [0x0D]);
        assert_eq!(receive(&mut client).await, [0x5e, 1, 1, 0, 1, 10, 0]);
        assert_eq!(receive(&mut client).await, [0x64, 1, 1, 0, 0xf4, 1, 2]);
        assert_eq!(receive(&mut client).await, [0x64, 9, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(receive(&mut client).await, [0x42, 0, 0, 0]);
        let time = receive(&mut client).await;
        assert_eq!((time[0], time.len()), (0x13, 11));
        let weather = receive(&mut client).await;
        assert_eq!((weather[0], weather.len()), (0x14, 4));
        assert_eq!(exchange(&mut client, &start).await, [0x0D]);
        assert_eq!(exchange(&mut client, &[0x6B]).await, [0x6B, 0, 0]);
        let normal = exchange(&mut client, b"\x10\x01\x04\x00test").await;
        assert_eq!(&normal[..3], &[0x10, 1, 1]);
        assert_eq!(&normal[5..], b"\x0aAdminSiken\x04\x00test");
        assert_eq!(
            exchange(&mut client, b"\x10\x05\x04\x00test").await,
            [0x18, 100, 0, 80, 0]
        );
        let shout = receive(&mut client).await;
        assert_eq!(shout[1], 5);
        let party = exchange(&mut client, b"\x10\x03\x04\x00test").await;
        assert_eq!(party[1], 7);
        assert!(party.ends_with(b"You are not in a party."));
        for (channel, message) in [
            (6, b"You are not in a clan.".as_slice()),
            (15, b"You are not in an alliance.".as_slice()),
        ] {
            let notice = exchange(&mut client, &[0x10, channel, 1, 0, b'x']).await;
            assert_eq!(notice[1], 7);
            assert!(notice.ends_with(message));
        }
        let player_id = u16::from_le_bytes([snapshot[1], snapshot[2]]);
        let mut cast = skills::effect(102001, player_id);
        cast[10..].fill(0);
        assert_eq!(exchange(&mut client, &cast).await, [0x18, 100, 0, 75, 0]);
        assert_eq!(
            receive(&mut client).await,
            skills::effect(102001, player_id)
        );
        let failure = exchange(&mut client, &cast).await;
        assert_eq!(&failure[..2], &[0x31, 4]);
        assert!(
            receive(&mut client)
                .await
                .ends_with(b"This skill is still cooling down.")
        );
        assert_eq!(receive(&mut client).await, [0x31, 5, 6]);
        let skill_state = skills::load(&lobby.db.lock().unwrap(), "admin", 0).unwrap();
        assert_eq!(skill_state.mana, 75);
        assert!(skill_state.buffs.is_empty());
        let movement = [6, 0x82, 0x0C, 0x9E, 0x0F, 87, 0, 45, 0, 3];
        client.write_all(&frame_packet(&movement)).await.unwrap();
        assert_eq!(exchange(&mut client, &[0x6B]).await, [0x6B, 0, 0]);
        let saved = movement::load(&lobby.db.lock().unwrap(), "admin", 0).unwrap();
        assert_eq!(saved.x, 3202);
        assert_eq!(saved.z, 3998);
        assert_eq!(saved.y, 87);
        drop(client);
        server.await.unwrap();
        lobby.record_login(peer.ip(), "admin").unwrap();
        let mut reconnect = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        let server = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
        assert_eq!(exchange(&mut reconnect, &[1]).await, [1, 1]);
        assert_eq!(
            exchange(&mut reconnect, &select).await,
            [4, 1, 21, 0x82, 0x0C, 0x9E, 0x0F, 87, 0, 0]
        );
        let restored = exchange(&mut reconnect, &start).await;
        assert_eq!(&restored[67..69], &75u16.to_le_bytes());
        assert_eq!(receive(&mut reconnect).await, [0x0D]);
        drop(reconnect);
        server.await.unwrap();
        assert!(
            characters::find(&lobby.db.lock().unwrap(), "other", "AdminSiken")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn encrypted_login_creation_reload_and_failure_replies() {
        let lobby = Arc::new(
            lobby::Lobby::new(
                rusqlite::Connection::open_in_memory().unwrap(),
                characters::CreationRules::fixture(),
                world_entry::Bootstrap { next_level_exp: 50 },
            )
            .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut login = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        let login_task = tokio::spawn(handle_client(socket, peer, lobby.clone()));
        let key = exchange(&mut login, &[0xF2]).await;
        assert_eq!(
            key,
            [vec![0xF2], KO_PUBLIC_KEY.to_le_bytes().to_vec()].concat()
        );
        let crypt = JvCrypt::new(KO_PUBLIC_KEY);
        let mut credentials = vec![1, 0, 0, 0, 0xF3, 5, 0];
        credentials.extend_from_slice(b"admin");
        credentials.extend_from_slice(&[4, 0]);
        credentials.extend_from_slice(b"pass");
        credentials.extend_from_slice(&[0; 4]);
        crypt.transform(&mut credentials);
        assert_eq!(
            exchange(&mut login, &credentials).await,
            crypt.encrypt_server_packet(b"\xF3\x01\xFF\xFF\x05\x00admin")
        );
        let mut wrong = vec![1, 0, 0, 0, 0xf3, 5, 0];
        wrong.extend_from_slice(b"admin");
        wrong.extend_from_slice(&[5, 0]);
        wrong.extend_from_slice(b"wrong");
        wrong.extend_from_slice(&[0; 4]);
        crypt.transform(&mut wrong);
        assert_eq!(
            exchange(&mut login, &wrong).await,
            crypt.encrypt_server_packet(&[0xf3, 3])
        );
        assert!(
            lobby
                .claim_login(listener.local_addr().unwrap().ip())
                .is_none()
        );
        assert_eq!(
            exchange(&mut login, &credentials).await,
            crypt.encrypt_server_packet(b"\xF3\x01\xFF\xFF\x05\x00admin")
        );
        drop(login);
        login_task.await.unwrap();
        let mut game = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        let game_task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
        assert_eq!(exchange(&mut game, &[0x01]).await, vec![1, 0]);
        assert_eq!(exchange(&mut game, &[0x05, 1]).await, vec![5, 1]);
        assert_eq!(exchange(&mut game, &[0x05, 2]).await, vec![5, 0]);
        assert_eq!(exchange(&mut game, &[0x0C]).await.len(), 173);
        let mut creation = vec![2, 0, 10, 0];
        creation.extend_from_slice(b"AdminSiken");
        creation.extend_from_slice(&[2, 102, 0, 0, 0, 60, 60, 80, 50, 50]);
        assert_eq!(exchange(&mut game, &creation).await, vec![2, 0]);
        let list = exchange(&mut game, &[0x0C]).await;
        assert_eq!(list.len(), 183);
        assert_eq!(&list[4..14], b"AdminSiken");
        assert_eq!(exchange(&mut game, &creation).await, vec![2, 1]);
        creation[1] = 1;
        assert_eq!(exchange(&mut game, &creation).await, vec![2, 3]);
        assert_eq!(exchange(&mut game, &[2]).await, vec![2, 11]);
        drop(game);
        game_task.await.unwrap();
        lobby.record_login(peer.ip(), "admin").unwrap();
        let mut reconnect = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        let reconnect_task = tokio::spawn(handle_game_client(socket, peer, lobby));
        assert_eq!(exchange(&mut reconnect, &[1]).await, vec![1, 1]);
        assert_eq!(exchange(&mut reconnect, &[0x0C]).await, list);
        drop(reconnect);
        reconnect_task.await.unwrap();
    }

    #[tokio::test]
    async fn account_lease_rejects_second_game_socket_until_first_disconnects() {
        let lobby = Arc::new(social::tests::lobby());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = async |account| {
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, peer) = listener.accept().await.unwrap();
            lobby.record_login(peer.ip(), account).unwrap();
            let task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
            let result = exchange(&mut client, &[1]).await;
            (client, task, result)
        };
        let (mut original, original_task, result) = open("Tester").await;
        assert_eq!(result, [1, 0]);
        let (mut duplicate, duplicate_task, result) = open("TESTER").await;
        assert_eq!(result, [1, 0xff]);
        assert_eq!(exchange(&mut duplicate, &[5, 2]).await, [5, 0]);
        assert_eq!(exchange(&mut original, &[5, 1]).await, [5, 1]);
        assert_eq!(exchange(&mut original, &[1]).await, [1, 1]);
        let (different, different_task, result) = open("Other").await;
        assert_eq!(result, [1, 0]);

        // Rejecting or closing a duplicate must leave the original lease held.
        drop(duplicate);
        duplicate_task.await.unwrap();
        let (duplicate, duplicate_task, result) = open("tester").await;
        assert_eq!(result, [1, 0xff]);
        drop(duplicate);
        duplicate_task.await.unwrap();

        drop(original);
        original_task.await.unwrap();
        let (reconnected, reconnect_task, result) = open("tester").await;
        assert_eq!(result, [1, 1]);
        reconnect_task.abort();
        assert!(reconnect_task.await.unwrap_err().is_cancelled());
        let (retried, retried_task, result) = open("tester").await;
        assert_eq!(result, [1, 1]);
        drop(reconnected);
        drop(retried);
        drop(different);
        retried_task.await.unwrap();
        different_task.await.unwrap();
    }

    fn wiz_login(account: &str, password: &str) -> Vec<u8> {
        let mut p = vec![0x01];
        p.extend((account.len() as u16).to_le_bytes());
        p.extend(account.as_bytes());
        p.extend((password.len() as u16).to_le_bytes());
        p.extend(password.as_bytes());
        p
    }

    #[tokio::test]
    async fn same_ip_clients_bind_by_credentials_and_duplicate_login_takes_the_account_over() {
        let lobby = Arc::new(social::tests::lobby());
        let ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let ls = |account: &str, password: &str| {
            let mut p = vec![0xf3];
            p.extend((account.len() as u16).to_le_bytes());
            p.extend(account.as_bytes());
            p.extend((password.len() as u16).to_le_bytes());
            p.extend(password.as_bytes());
            p
        };
        // Two clients on one PC log in at once.
        assert_eq!(auth::login(lobby.clone(), ip, &ls("Alpha", "pw1")).await, 1);
        assert_eq!(auth::login(lobby.clone(), ip, &ls("Beta", "pw2")).await, 1);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = async |login: Vec<u8>| {
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, peer) = listener.accept().await.unwrap();
            let task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
            let reply = exchange(&mut client, &login).await;
            (client, task, reply)
        };
        let (_a, a_task, reply) = open(wiz_login("alpha", "pw1")).await;
        assert_eq!(reply[0], 1);
        assert_ne!(reply[1], 0xff);
        let (_b, b_task, reply) = open(wiz_login("beta", "pw2")).await;
        assert_ne!(reply[1], 0xff);
        // Wrong password never falls back to the IP association.
        let (_w, w_task, reply) = open(wiz_login("gamma", "bad")).await;
        assert_eq!(reply, [1, 0xff]);
        drop(_w);
        w_task.await.unwrap();
        assert!(lobby.is_in_game("alpha"));
        // A duplicate login with a wrong password never disturbs the session.
        let (result, none) = auth::login_account(lobby.clone(), ip, &ls("ALPHA", "no")).await;
        assert_eq!(result, 3);
        assert!(none.is_none() && lobby.is_in_game("alpha"));
        // The native client clears its stored password on `F3 05`, so a
        // verified duplicate login takes the account over with a normal
        // success: the old session closes first and the new game login binds.
        let (result, account) = auth::login_account(lobby.clone(), ip, &ls("ALPHA", "pw1")).await;
        assert_eq!(result, 1);
        assert_eq!(account.as_deref(), Some("alpha"));
        a_task.await.unwrap();
        assert!(!lobby.is_in_game("alpha"));
        assert!(lobby.is_in_game("beta"));
        let (_a2, a2_task, reply) = open(wiz_login("alpha", "pw1")).await;
        assert_eq!(reply[0], 1);
        assert_ne!(reply[1], 0xff);
        assert!(lobby.is_in_game("alpha"));
        drop(_a2);
        a2_task.await.unwrap();
        drop(_b);
        b_task.await.unwrap();
    }

    #[tokio::test]
    async fn operator_roster_and_kick_use_real_game_connections_and_release_the_account() {
        async fn matching(client: &mut TcpStream, prefix: &[u8], suffix: &[u8]) -> Vec<u8> {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let packet = receive(client).await;
                    if packet.starts_with(prefix) && packet.ends_with(suffix) {
                        return packet;
                    }
                }
            })
            .await
            .unwrap()
        }

        let lobby = Arc::new(social::tests::lobby());
        for name in ["Operator", "KickTarget"] {
            let session = social::tests::player(&lobby, name, 1, 80);
            lobby.social.lock().unwrap().disconnect(session.player_id);
        }
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO character_privileges VALUES ('Operator',0,1)",
                [],
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = async |name: &str| {
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, peer) = listener.accept().await.unwrap();
            lobby.record_login(peer.ip(), name).unwrap();
            let task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
            assert_eq!(exchange(&mut client, &[1]).await, [1, 1]);
            let mut select = vec![4, 0, 0];
            social::string(&mut select, name);
            select.extend([1, 21]);
            assert!(exchange(&mut client, &select).await.starts_with(&[4, 1]));
            let mut start = vec![0x0D, 1, name.len() as u8];
            start.extend(name.as_bytes());
            let snapshot = exchange(&mut client, &start).await;
            assert_eq!(snapshot[0], 0x0E);
            let id = u16::from_le_bytes([snapshot[1], snapshot[2]]);
            start[1] = 2;
            client.write_all(&frame_packet(&start)).await.unwrap();
            client.write_all(&frame_packet(&[0x6B])).await.unwrap();
            matching(&mut client, &[0x6B, 0, 0], &[]).await;
            (client, task, id)
        };
        let chat = |message: &str| {
            let mut packet = vec![0x10, 1];
            social::string(&mut packet, message);
            frame_packet(&packet)
        };

        let (mut operator, operator_task, operator_id) = open("Operator").await;
        let (mut target, target_task, target_id) = open("KickTarget").await;
        target.write_all(&chat("op kick Operator")).await.unwrap();
        matching(&mut target, &[0x10, 1], b"op kick Operator").await;
        assert!(!operator_task.is_finished());
        operator.write_all(&chat("op players")).await.unwrap();
        matching(
            &mut operator,
            &[0x10, 7],
            b"KickTarget [zone 21] | Operator [zone 21]",
        )
        .await;

        operator.write_all(&chat("op kick Operator")).await.unwrap();
        matching(&mut operator, &[0x10, 7], b"log out of your own session.").await;
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.parties
                .insert(operator_id, vec![operator_id, target_id]);
        }
        operator
            .write_all(&chat("op kick kicktarget"))
            .await
            .unwrap();
        matching(
            &mut operator,
            &[0x10, 7],
            b"Disconnect requested for KickTarget.",
        )
        .await;
        tokio::time::timeout(Duration::from_secs(3), target_task)
            .await
            .unwrap()
            .unwrap();
        {
            let hub = lobby.social.lock().unwrap();
            assert!(!hub.players.contains_key(&target_id));
            assert!(hub.party(operator_id).is_none());
        }

        let (reconnected, reconnect_task, new_id) = open("KickTarget").await;
        assert_ne!(target_id, new_id);
        assert!(lobby.social.lock().unwrap().players.contains_key(&new_id));

        // A ban persists and closes the online session through the same path.
        operator
            .write_all(&chat("op ban KickTarget 7d botting"))
            .await
            .unwrap();
        matching(
            &mut operator,
            &[0x10, 7],
            b"Banned account KickTarget for 7d. Disconnect requested.",
        )
        .await;
        tokio::time::timeout(Duration::from_secs(3), reconnect_task)
            .await
            .unwrap()
            .unwrap();
        assert!(!lobby.social.lock().unwrap().players.contains_key(&new_id));
        drop(reconnected);

        // The banned account gets the existing game login failure.
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        lobby.record_login(peer.ip(), "KickTarget").unwrap();
        let task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
        assert_eq!(exchange(&mut client, &[1]).await, [1, 0xFF]);
        drop(client);
        task.await.unwrap();

        // A session already on the selection screen cannot enter after a ban.
        operator
            .write_all(&chat("op unban @kicktarget"))
            .await
            .unwrap();
        matching(&mut operator, &[0x10, 7], b"Unbanned account KickTarget.").await;
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        lobby.record_login(peer.ip(), "KickTarget").unwrap();
        let task = tokio::spawn(handle_game_client(socket, peer, lobby.clone()));
        assert_eq!(exchange(&mut client, &[1]).await, [1, 1]);
        operator
            .write_all(&chat("op ban @KickTarget"))
            .await
            .unwrap();
        matching(
            &mut operator,
            &[0x10, 7],
            b"Banned account KickTarget permanently.",
        )
        .await;
        let mut select = vec![4, 0, 0];
        social::string(&mut select, "KickTarget");
        select.extend([1, 21]);
        assert_eq!(exchange(&mut client, &select).await, [4, 0]);
        drop(client);
        task.await.unwrap();

        drop(operator);
        operator_task.await.unwrap();
    }

    #[tokio::test]
    async fn operator_shutdown_unblocks_a_stalled_tcp_write() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let socket = socket2::SockRef::from(&server).try_clone().unwrap();
        socket.set_send_buffer_size(4096).unwrap();
        let (started, waiting) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let bytes = vec![0; 1024 * 1024];
            let mut write = std::pin::pin!(server.write_all(&bytes));
            let mut started = Some(started);
            std::future::poll_fn(|cx| {
                let status = write.as_mut().poll(cx);
                if status.is_pending()
                    && let Some(ready) = started.take()
                {
                    ready.send(()).unwrap();
                }
                status
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        socket.shutdown(std::net::Shutdown::Both).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn game_transport_enables_tcp_keepalive() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        enable_game_keepalive(&socket).unwrap();
        assert!(socket2::SockRef::from(&socket).keepalive().unwrap());
    }

    #[tokio::test]
    async fn game_socket_handles_split_and_combined_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, peer) = listener.accept().await.unwrap();
        let lobby = Arc::new(
            lobby::Lobby::new(
                rusqlite::Connection::open_in_memory().unwrap(),
                characters::CreationRules::fixture(),
                world_entry::Bootstrap { next_level_exp: 50 },
            )
            .unwrap(),
        );
        let task = tokio::spawn(handle_game_client(server, peer, lobby));
        let version = frame_packet(&[0x2B, 0xAD, 0x05]);
        client.write_all(&version[..3]).await.unwrap();
        let mut probe = [0u8; 1];
        assert!(
            tokio::time::timeout(Duration::from_millis(50), client.read(&mut probe))
                .await
                .is_err()
        );
        let mut rest = version[3..].to_vec();
        rest.extend(frame_packet(&[0x01]));
        rest.extend(frame_packet(&[0x0C]));
        rest.extend(frame_packet(&[0x3f, 2, 13, 0x29, 0x11, 0x38, 0x0c]));
        client.write_all(&rest).await.unwrap();
        let mut expected = frame_packet(&[0x2B, 0xAD, 0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        expected.extend(frame_packet(&[0x01, 0xff]));
        let mut characters = vec![0x0C, 0x01];
        characters.extend([0u8; 171]);
        expected.extend(frame_packet(&characters));
        expected.extend(frame_packet(&[0x3f, 0]));
        let mut received = vec![0; expected.len()];
        tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, expected);
        drop(client);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn select_character_reconnect_authenticates_directly_with_native_wiz_login() {
        let lobby = Arc::new(
            lobby::Lobby::new(
                rusqlite::Connection::open_in_memory().unwrap(),
                characters::CreationRules::fixture(),
                world_entry::Bootstrap { next_level_exp: 50 },
            )
            .unwrap(),
        );
        let ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let mut login_req = vec![0xf3];
        login_req.extend((5u16).to_le_bytes());
        login_req.extend(b"admin");
        login_req.extend((6u16).to_le_bytes());
        login_req.extend(b"secret");
        assert_eq!(auth::login(lobby.clone(), ip, &login_req).await, 1);
        assert!(characters::set_nation(&lobby.db.lock().unwrap(), "admin", 1).unwrap());

        let mut wiz_login = vec![0x01];
        wiz_login.extend((5u16).to_le_bytes());
        wiz_login.extend(b"admin");
        wiz_login.extend((6u16).to_le_bytes());
        wiz_login.extend(b"secret");
        wiz_login.extend((0u16).to_le_bytes());
        wiz_login.push(4);
        wiz_login.extend(b"tok1");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // First game session consumes pending login.
        let mut first = TcpStream::connect(addr).await.unwrap();
        let (server, peer) = listener.accept().await.unwrap();
        let first_task = tokio::spawn(handle_game_client(server, peer, lobby.clone()));
        assert_eq!(exchange(&mut first, &wiz_login).await, vec![0x01, 1]);

        // Duplicate concurrent connection for same account is refused.
        let mut dup = TcpStream::connect(addr).await.unwrap();
        let (dup_server, dup_peer) = listener.accept().await.unwrap();
        let dup_task = tokio::spawn(handle_game_client(dup_server, dup_peer, lobby.clone()));
        assert_eq!(exchange(&mut dup, &wiz_login).await, vec![0x01, 0xff]);
        drop(dup);
        dup_task.await.unwrap();

        // Disconnect first session (simulating Exit -> Select Character).
        drop(first);
        first_task.await.unwrap();

        // Reconnect directly to Game Server without Login Server 0xF3.
        let mut second = TcpStream::connect(addr).await.unwrap();
        let (server2, peer2) = listener.accept().await.unwrap();
        let second_task = tokio::spawn(handle_game_client(server2, peer2, lobby.clone()));
        assert_eq!(exchange(&mut second, &wiz_login).await, vec![0x01, 1]);
        assert_eq!(exchange(&mut second, &[0x0C]).await.len(), 173);
        drop(second);
        second_task.await.unwrap();
    }
}
