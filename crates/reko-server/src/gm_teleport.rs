//! Admin same-zone warps, using displayed map coordinates.
use crate::{admin, chat, lobby::Lobby, movement::Position, town, world_entry::Session};
use std::net::SocketAddr;
use tokio::net::TcpStream;

fn parse(text: &str) -> Option<&str> {
    let text = text.trim();
    let (command, args) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let command = command.trim_start_matches(['/', '+']);
    matches!(command.to_ascii_lowercase().as_str(), "teleport" | "tp").then_some(args.trim())
}

fn destination(lobby: &Lobby, account: &str, s: &Session, args: &str) -> anyhow::Result<Position> {
    anyhow::ensure!(
        admin::is_admin(&lobby.db.lock().unwrap(), account, s.character.slot)?,
        "Teleport requires an admin character."
    );
    anyhow::ensure!(
        s.entered && !s.zone_loading && s.skills.hp > 0,
        "Enter the world alive before teleporting."
    );
    let coordinates = args
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    anyhow::ensure!(
        coordinates.len() == 2,
        "Usage: teleport <x> <y> (current zone)."
    );
    let coordinate = |text: &str| -> anyhow::Result<u16> {
        let value: f64 = text.parse()?;
        anyhow::ensure!(
            value.is_finite() && (0.0..=6553.5).contains(&value),
            "Coordinates must be between 0 and 6553.5."
        );
        Ok((value * 10.0).round() as u16)
    };
    Ok(Position {
        zone: s.position.zone,
        x: coordinate(coordinates[0])?,
        z: coordinate(coordinates[1])?,
        y: 0,
    })
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    text: &[u8],
) -> bool {
    let text: String = text.iter().map(|b| char::from(*b)).collect();
    let Some(args) = parse(&text) else {
        return false;
    };
    let result = match destination(lobby, account, s, args) {
        Ok(position) => town::relocate(sock, peer, lobby, account, s, position)
            .await
            .map_err(anyhow::Error::from),
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        let message = format!("Teleport: {error}");
        let packet = chat::packet(7, s.character.nation(), u16::MAX, "", message.as_bytes());
        super::send_response(sock, peer, &None, &packet, "ADMIN_TELEPORT_REFUSED").await;
    }
    true
}

/// `goto <name>` (admin to player) and `summon <name>` (player to admin).
#[derive(Debug, PartialEq, Eq)]
enum PlayerWarp<'a> {
    Goto(&'a str),
    Summon(&'a str),
}

fn parse_player(text: &str) -> Option<PlayerWarp<'_>> {
    let text = text.trim();
    let (command, args) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let name = args.trim();
    match command
        .trim_start_matches(['/', '+'])
        .to_ascii_lowercase()
        .as_str()
    {
        "goto" | "tpto" => Some(PlayerWarp::Goto(name)),
        "summon" | "tphere" => Some(PlayerWarp::Summon(name)),
        _ => None,
    }
}

/// Moves `s` to `position`: a same-zone warp or a zone change.
pub(crate) async fn move_to(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    position: Position,
) -> anyhow::Result<()> {
    if position.zone == s.position.zone {
        return Ok(town::relocate(sock, peer, lobby, account, s, position).await?);
    }
    crate::travel::save_destination(
        &lobby.db.lock().unwrap(),
        account,
        s.character.slot,
        s.position.zone,
        position,
        lobby.skills.as_ref(),
    )?;
    let packet = crate::travel::begin(lobby, s, position);
    super::send_response(sock, peer, &None, &packet, "ADMIN_PLAYER_ZONE_CHANGE").await;
    crate::social::refresh_region(lobby, account, s);
    if s.entered {
        crate::population::refresh(sock, peer, lobby, s).await;
    }
    Ok(())
}

/// Resolves the online target and where to go (goto) or queues the summon.
/// Returns the admin's own destination for `goto`, `None` for `summon`.
fn player_warp(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    warp: &PlayerWarp<'_>,
) -> anyhow::Result<(Option<Position>, String)> {
    anyhow::ensure!(
        admin::is_admin(&lobby.db.lock().unwrap(), account, s.character.slot)?,
        "This requires an admin character."
    );
    anyhow::ensure!(
        s.entered && !s.zone_loading && s.skills.hp > 0,
        "Enter the world alive first."
    );
    let (PlayerWarp::Goto(name) | PlayerWarp::Summon(name)) = *warp;
    anyhow::ensure!(!name.is_empty(), "Usage: goto <name> or summon <name>.");
    let mut hub = lobby.social.lock().unwrap();
    if !hub
        .players
        .values()
        .any(|p| p.s.character.name.eq_ignore_ascii_case(name))
    {
        return bot_warp(lobby, &mut hub, s, warp, name);
    }
    let target = hub
        .players
        .values()
        .find(|p| p.s.character.name.eq_ignore_ascii_case(name))
        .map(|p| &p.s)
        .ok_or_else(|| anyhow::anyhow!("{name} is not online."))?;
    anyhow::ensure!(target.player_id != s.player_id, "That is you.");
    anyhow::ensure!(
        target.entered && !target.zone_loading,
        "{} is changing zones; try again.",
        target.character.name
    );
    anyhow::ensure!(target.skills.hp > 0, "{} is dead.", target.character.name);
    let found = target.character.name.clone();
    match warp {
        PlayerWarp::Goto(_) => Ok((Some(target.position), format!("Moved to {found}."))),
        PlayerWarp::Summon(_) => {
            hub.summons.insert(found.to_ascii_lowercase(), s.position);
            Ok((None, format!("Summoning {found}.")))
        }
    }
}

/// `goto` / `summon` of a server-only bot: a hunting bot (seeded or
/// natural) or a stall merchant. A summoned hunter is moved by its squad on
/// the next tick and then picks a spot where it stands; merchants keep their
/// stall.
fn hunting_zone(lobby: &Lobby, zone: u8) -> bool {
    lobby
        .hunt_bots
        .as_ref()
        .is_some_and(|c| c.areas.iter().any(|a| a.zone == zone))
}

fn bot_warp(
    lobby: &Lobby,
    hub: &mut crate::social::Hub,
    s: &Session,
    warp: &PlayerWarp<'_>,
    name: &str,
) -> anyhow::Result<(Option<Position>, String)> {
    let hunter = hub
        .hunters
        .iter()
        .find(|(_, h)| h.session.character.name.eq_ignore_ascii_case(name))
        .map(|(&id, h)| (id, &h.session));
    let merchant = hub
        .bots
        .values()
        .find(|b| b.session.character.name.eq_ignore_ascii_case(name))
        .map(|b| &b.session);
    let (id, target) = match (hunter, merchant) {
        (Some((id, session)), _) => (Some(id), session),
        (None, Some(session)) => (None, session),
        (None, None) => anyhow::bail!("{name} is not online."),
    };
    let found = target.character.name.clone();
    match (warp, id) {
        (PlayerWarp::Goto(_), _) => Ok((Some(target.position), format!("Moved to {found}."))),
        (PlayerWarp::Summon(_), None) => {
            anyhow::bail!("{found} is a merchant and keeps its stall; use goto.")
        }
        (PlayerWarp::Summon(_), Some(id)) => {
            anyhow::ensure!(target.skills.hp > 0, "{found} is dead.");
            anyhow::ensure!(
                hunting_zone(lobby, s.position.zone),
                "{found} cannot hunt in this zone."
            );
            hub.admin_bot_summons.retain(|(bot, _)| *bot != id);
            hub.admin_bot_summons.push((id, s.position));
            Ok((None, format!("Summoning {found}.")))
        }
    }
}

pub(crate) async fn handle_player(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    text: &[u8],
) -> bool {
    let text: String = text.iter().map(|b| char::from(*b)).collect();
    let Some(warp) = parse_player(&text) else {
        return false;
    };
    let message = match player_warp(lobby, account, s, &warp) {
        Ok((Some(position), done)) => {
            let same_zone = position.zone == s.position.zone;
            match move_to(sock, peer, lobby, account, s, position).await {
                Ok(()) => {
                    tracing::info!(account, ?warp, zone = position.zone, "admin goto committed");
                    if !same_zone {
                        // The zone change shows the loading screen; no chat notice.
                        return true;
                    }
                    done
                }
                Err(error) => format!("Goto: {error}"),
            }
        }
        Ok((None, queued)) => {
            tracing::info!(account, ?warp, "admin summon queued");
            queued
        }
        Err(error) => format!("Teleport: {error}"),
    };
    let packet = chat::packet(7, s.character.nation(), u16::MAX, "", message.as_bytes());
    super::send_response(sock, peer, &None, &packet, "ADMIN_PLAYER_WARP").await;
    true
}

/// The summoned player's own task applies a queued admin `summon` once the
/// player is in the world and alive (a dead player keeps it until revived).
pub(crate) async fn summoned(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
) {
    if !s.entered || s.zone_loading {
        return;
    }
    let name = s.character.name.to_ascii_lowercase();
    if s.skills.hp == 0 {
        // Dying before the summon applied cancels it.
        let mut hub = lobby.social.lock().unwrap();
        hub.summons.remove(&name);
        hub.bot_summons.remove(&name);
        return;
    }
    let (position, by) = {
        let mut hub = lobby.social.lock().unwrap();
        if let Some((position, by)) = hub.bot_summons.remove(&name) {
            // Only inside the zone and while the player is still in the party.
            if position.zone != s.position.zone || !hub.bot_link.in_party(s.player_id) {
                return;
            }
            (position, Some(by))
        } else if let Some(position) = hub.summons.remove(&name) {
            (position, None)
        } else {
            return;
        }
    };
    let same_zone = position.zone == s.position.zone;
    let message: String = match move_to(sock, peer, lobby, account, s, position).await {
        // A zone change shows the loading screen; no chat notice meanwhile.
        Ok(()) if !same_zone => {
            tracing::info!(account, character = %s.character.name, zone = position.zone, "admin summon committed");
            return;
        }
        Ok(()) => {
            tracing::info!(account, character = %s.character.name, zone = position.zone, "admin summon committed");
            by.map_or_else(
                || "An administrator summoned you.".into(),
                |by| format!("{by} summoned you."),
            )
        }
        Err(error) => {
            tracing::error!(%error, "admin summon failed");
            "The summon failed.".into()
        }
    };
    let packet = chat::packet(7, s.character.nation(), u16::MAX, "", message.as_bytes());
    super::send_response(sock, peer, &None, &packet, "ADMIN_SUMMONED").await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};

    #[tokio::test]
    async fn admin_chat_warp_is_persisted_refreshes_region_and_rejects_invalid_or_unprivileged_moves()
     {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let start = s.position;
        assert!(destination(&lobby, "test", &s, "445 555").is_err());
        lobby
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO character_privileges VALUES ('test',0,1)", [])
            .unwrap();
        for input in [
            "445",
            "445 555 666",
            "NaN 555",
            "inf 555",
            "-1 555",
            "6554 555",
            "no 555",
        ] {
            assert!(destination(&lobby, "test", &s, input).is_err(), "{input}");
        }
        for input in ["teleport 445 555", "/teleport 445 555", "+tp 445 555"] {
            assert_eq!(parse(input), Some("445 555"));
        }
        assert_eq!(parse("ordinary chat"), None);
        s.zone_loading = true;
        assert!(destination(&lobby, "test", &s, "445 555").is_err());
        s.zone_loading = false;
        s.skills.hp = 0;
        assert!(destination(&lobby, "test", &s, "445 555").is_err());
        s.skills.hp = s.skills.max_hp;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        let target = destination(&lobby, "test", &s, "445 555").unwrap();
        lobby.db.lock().unwrap().execute_batch("CREATE TRIGGER fail_teleport BEFORE INSERT ON character_positions BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
        assert!(
            town::relocate(&mut socket, peer, &lobby, "test", &mut s, target)
                .await
                .is_err()
        );
        assert_eq!(s.position, start, "failed save cannot move the character");
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_teleport;")
            .unwrap();
        // Exercise the actual All-chat dispatcher and displayed-coordinate conversion.
        let text = b"teleport 445.5,555";
        let mut packet = vec![0x10, 1];
        packet.extend((text.len() as u16).to_le_bytes());
        packet.extend(text);
        s.sitting = true;
        let account = Some("test");
        let mut session = Some(s);
        crate::handle_game_payload(&mut socket, peer, &packet, &lobby, account, &mut session).await;
        let s = session.as_mut().unwrap();
        assert_eq!(
            s.position,
            Position {
                zone: start.zone,
                x: 4455,
                z: 5550,
                y: 0
            }
        );
        assert!(!s.sitting);
        assert!(s.entity_region.is_some());
        let mut header = [0u8; 4];
        client.read_exact(&mut header).await.unwrap();
        assert_eq!(u16::from_le_bytes([header[2], header[3]]), 5);
        let mut payload = [0u8; 5];
        client.read_exact(&mut payload).await.unwrap();
        assert_eq!(payload, [0x1e, 0x67, 0x11, 0xae, 0x15]);
        let db = lobby.db.lock().unwrap();
        assert_eq!(crate::movement::load(&db, "test", 0).unwrap(), s.position);
        db.execute("UPDATE character_privileges SET is_admin=0", [])
            .unwrap();
        drop(db);
        assert!(destination(&lobby, "test", s, "320 400").is_err());
    }

    async fn pair() -> (TcpStream, TcpStream, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, peer) = listener.accept().await.unwrap();
        (client, socket, peer)
    }

    fn sees(lobby: &Lobby, viewer: u16, other: u16) -> bool {
        lobby
            .social
            .lock()
            .unwrap()
            .take_queue(viewer)
            .iter()
            .any(|p| p.len() > 4 && p[..2] == [7, 1] && u16::from_le_bytes([p[2], p[3]]) == other)
    }

    #[test]
    fn player_warp_commands_parse_with_aliases_and_prefixes() {
        assert_eq!(parse_player("goto Elmo"), Some(PlayerWarp::Goto("Elmo")));
        assert_eq!(parse_player("/TPTO  Elmo "), Some(PlayerWarp::Goto("Elmo")));
        assert_eq!(
            parse_player("summon Elmo"),
            Some(PlayerWarp::Summon("Elmo"))
        );
        assert_eq!(
            parse_player("+tphere Elmo"),
            Some(PlayerWarp::Summon("Elmo"))
        );
        assert_eq!(parse_player("summon"), Some(PlayerWarp::Summon("")));
        assert_eq!(parse_player("summoning stone"), None);
        assert_eq!(parse_player("tp 445 555"), None);
    }

    #[tokio::test]
    async fn admin_goto_and_summon_move_to_online_players_and_refuse_bad_targets() {
        let lobby = crate::social::tests::lobby();
        let mut admin = crate::social::tests::player(&lobby, "WarpAdmin", 1, 80);
        let mut target = crate::social::tests::player(&lobby, "WarpTarget", 2, 60);
        admin.position = Position {
            zone: 21,
            x: 4000,
            z: 4000,
            y: 0,
        };
        target.position = Position {
            zone: 21,
            x: 9000,
            z: 9000,
            y: 0,
        };
        for (account, s) in [("WarpAdmin", &admin), ("WarpTarget", &target)] {
            lobby.social.lock().unwrap().synchronize(account, s);
        }
        let goto = PlayerWarp::Goto("warptarget");
        let summon = PlayerWarp::Summon("WARPTARGET");
        assert!(
            player_warp(&lobby, "WarpAdmin", &admin, &goto).is_err(),
            "not an admin"
        );
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO character_privileges VALUES ('WarpAdmin',0,1)",
                [],
            )
            .unwrap();
        for bad in [
            PlayerWarp::Goto("Nobody"),
            PlayerWarp::Goto("WarpAdmin"),
            PlayerWarp::Summon(""),
        ] {
            assert!(
                player_warp(&lobby, "WarpAdmin", &admin, &bad).is_err(),
                "{bad:?}"
            );
        }
        target.skills.hp = 0;
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("WarpTarget", &target);
        assert!(
            player_warp(&lobby, "WarpAdmin", &admin, &summon).is_err(),
            "dead target"
        );
        target.skills.hp = target.skills.max_hp;
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("WarpTarget", &target);

        // goto: the admin lands on the player and both see each other.
        let (_client, mut socket, peer) = pair().await;
        let (destination, _) = player_warp(&lobby, "WarpAdmin", &admin, &goto).unwrap();
        assert_eq!(destination, Some(target.position));
        move_to(
            &mut socket,
            peer,
            &lobby,
            "WarpAdmin",
            &mut admin,
            destination.unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(admin.position, target.position);
        assert_eq!(
            crate::movement::load(&lobby.db.lock().unwrap(), "WarpAdmin", 0).unwrap(),
            target.position
        );
        assert!(sees(&lobby, admin.player_id, target.player_id));

        // summon: queued for the player's own task, applied there, then gone.
        admin.position = Position {
            zone: 21,
            x: 1200,
            z: 1300,
            y: 0,
        };
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("WarpAdmin", &admin);
        let (destination, _) = player_warp(&lobby, "WarpAdmin", &admin, &summon).unwrap();
        assert_eq!(destination, None);
        let (_client2, mut socket2, peer2) = pair().await;
        summoned(&mut socket2, peer2, &lobby, "WarpTarget", &mut target).await;
        assert_eq!(target.position, admin.position);
        assert_eq!(
            crate::movement::load(&lobby.db.lock().unwrap(), "WarpTarget", 0).unwrap(),
            admin.position
        );
        assert!(lobby.social.lock().unwrap().summons.is_empty());
        assert!(sees(&lobby, target.player_id, admin.player_id));

        // A summon queued for a player who relogs is dropped at login.
        player_warp(&lobby, "WarpAdmin", &admin, &summon).unwrap();
        crate::event_runtime::login(&lobby, "WarpTarget", &mut target).unwrap();
        assert!(lobby.social.lock().unwrap().summons.is_empty());

        // Dying before it applies cancels it (no pull after respawn).
        player_warp(&lobby, "WarpAdmin", &admin, &summon).unwrap();
        target.skills.hp = 0;
        summoned(&mut socket2, peer2, &lobby, "WarpTarget", &mut target).await;
        assert!(lobby.social.lock().unwrap().summons.is_empty());
        target.skills.hp = target.skills.max_hp;
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("WarpTarget", &target);

        // Across zones: the target starts the zone change, saved first.
        admin.position = Position {
            zone: 1,
            x: 4400,
            z: 4500,
            y: 0,
        };
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("WarpAdmin", &admin);
        player_warp(&lobby, "WarpAdmin", &admin, &summon).unwrap();
        summoned(&mut socket2, peer2, &lobby, "WarpTarget", &mut target).await;
        assert!(target.zone_loading && !target.entered);
        assert_eq!(target.position.zone, 1);
        assert_eq!(
            crate::movement::load(&lobby.db.lock().unwrap(), "WarpTarget", 0).unwrap(),
            admin.position
        );
    }

    #[tokio::test]
    async fn a_stunned_client_that_still_walks_ends_the_server_stun_instead_of_being_warped() {
        let lobby = crate::social::tests::lobby();
        let mut victim = crate::social::tests::player(&lobby, "StunVictim", 1, 60);
        victim.position = Position {
            zone: 21,
            x: 4000,
            z: 4000,
            y: 0,
        };
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize("StunVictim", &victim);
        victim.skills.buffs.insert(
            47,
            crate::skills::Buff {
                skill: 206820,
                until: crate::skills::now_ms() + 10_000,
            },
        );
        crate::skills::save(&lobby.db.lock().unwrap(), "StunVictim", 0, &victim.skills).unwrap();
        let (mut client, mut socket, peer) = pair().await;
        let movement = |x: u16, speed: u16| {
            let mut packet = vec![0x06];
            for value in [x, 4000, 0, speed] {
                packet.extend(value.to_le_bytes());
            }
            packet.push(if speed == 0 { 0 } else { 3 });
            packet
        };
        let mut session = Some(victim);
        // A frozen client only reports its stop; the stun stays.
        crate::handle_game_payload(
            &mut socket,
            peer,
            &movement(4000, 0),
            &lobby,
            Some("StunVictim"),
            &mut session,
        )
        .await;
        assert!(
            session
                .as_ref()
                .unwrap()
                .skills
                .stunned(crate::skills::now_ms())
        );
        // A client that lost its stun roll walks: the server stun ends and the move counts.
        crate::handle_game_payload(
            &mut socket,
            peer,
            &movement(4010, 45),
            &lobby,
            Some("StunVictim"),
            &mut session,
        )
        .await;
        let mut victim = session.unwrap();
        assert!(!victim.skills.stunned(crate::skills::now_ms()));
        assert_eq!(victim.position.x, 4010);
        // The expiry tick reloads the save: the stun stays ended and is removed.
        let now = crate::skills::now_ms();
        crate::tick_character(&mut socket, peer, &lobby, "StunVictim", &mut victim, now).await;
        assert!(
            !victim.skills.buffs.contains_key(&47),
            "the stun does not come back"
        );
        let saved = crate::skills::load(&lobby.db.lock().unwrap(), "StunVictim", 0).unwrap();
        assert!(!saved.stunned(now));
        drop(socket);
        let mut received = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            client.read_to_end(&mut received),
        )
        .await;
        assert!(
            !received.windows(5).any(|w| w == [0xAA, 0x55, 5, 0, 0x1e]),
            "a stunned player is never warped back"
        );
        assert!(
            received.windows(3).any(|w| w == [0x31, 5, 47])
                && received.windows(4).any(|w| w == [0x5e, 2, 3, 0]),
            "the client is told the stun ended"
        );
    }
}
