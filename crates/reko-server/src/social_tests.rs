use super::*;
use crate::{
    characters, clans,
    lobby::Lobby,
    party,
    world_entry::{Bootstrap, Session},
};
use rusqlite::Connection;

#[test]
fn cross_zone_travel_removes_members_and_promotes_departing_leaders_but_same_zone_keeps_party() {
    for leader_leaves in [false, true] {
        let lobby = lobby();
        let a = player(&lobby, "TravelChief", 1, 80);
        let b = player(&lobby, "TravelMember", 1, 80);
        let c = player(&lobby, "TravelThird", 1, 80);
        {
            let mut hub = lobby.social.lock().unwrap();
            invite(&mut hub, a.player_id, b.player_id);
            party::process(&mut hub, b.player_id, &[0x2f, 2, 1]);
            invite(&mut hub, a.player_id, c.player_id);
            party::process(&mut hub, c.player_id, &[0x2f, 2, 1]);
            hub.loot_rotation.insert(a.player_id, 2);
        }
        let mut traveller = if leader_leaves { a.clone() } else { b.clone() };
        let mut within = traveller.position;
        within.x += 10;
        crate::travel::begin(&lobby, &mut traveller, within);
        assert_eq!(
            lobby
                .social
                .lock()
                .unwrap()
                .group(traveller.player_id)
                .len(),
            3
        );
        let destination = Position {
            zone: 1,
            x: 3540,
            z: 16100,
            y: 0,
        };
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.queues.clear();
            hub.party_invites
                .insert(traveller.player_id, (c.player_id, u64::MAX));
            hub.transfers.insert(traveller.player_id, within);
        }
        crate::travel::begin(&lobby, &mut traveller, destination);
        {
            let hub = lobby.social.lock().unwrap();
            assert!(hub.party(traveller.player_id).is_none());
            let expected_leader = if leader_leaves {
                b.player_id
            } else {
                a.player_id
            };
            assert_eq!(hub.party(c.player_id), Some(expected_leader));
            assert_eq!(hub.group(c.player_id).len(), 2);
            assert_eq!(
                hub.parties[&expected_leader][*hub.loot_rotation.get(&expected_leader).unwrap()],
                c.player_id
            );
            assert!(!hub.party_invites.contains_key(&traveller.player_id));
            assert!(!hub.transfers.contains_key(&traveller.player_id));
            assert!(
                hub.queues[&traveller.player_id]
                    .iter()
                    .any(|p| p.starts_with(&[0x2f, 4]) || p.starts_with(&[0x2f, 5]))
            );
        }
        let home = within;
        crate::travel::begin(&lobby, &mut traveller, home);
        traveller.entered = true;
        traveller.zone_loading = false;
        let mut hub = lobby.social.lock().unwrap();
        hub.synchronize(&traveller.character.name, &traveller);
        assert_eq!(
            hub.group(traveller.player_id),
            vec![traveller.player_id],
            "returning does not silently rejoin"
        );
        let contributor = if leader_leaves { &b } else { &a };
        let damage = std::collections::HashMap::from([(contributor.character.name.clone(), 100)]);
        let (credits, kills) = hub.death(100, 80, home, &damage, 0);
        assert!(
            !credits
                .iter()
                .any(|(name, _)| name == &traveller.character.name)
        );
        assert!(!kills.contains(&traveller.character.name));
    }
}

#[tokio::test]
async fn committed_skill_and_level_visuals_reach_nearby_observers_without_gm_or_zone_leaks() {
    let mut lobby = lobby();
    let game = reko_common::game_dir();
    if !game.join("Data/Skill_Magic_Main_us.tbl").is_file() {
        return;
    }
    lobby.skills = Some(crate::skills::Catalog::load(&game).unwrap());
    let mut caster = player(&lobby, "VisualCaster", 1, 80);
    caster.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    crate::skills::save(&lobby.db.lock().unwrap(), "VisualCaster", 0, &caster.skills).unwrap();
    let observer = player(&lobby, "VisualObserver", 1, 80);
    let mut distant = player(&lobby, "VisualDistant", 1, 80);
    distant.position.zone = 1;
    synchronize(&lobby, "VisualDistant", &mut distant);
    lobby.social.lock().unwrap().queues.clear();
    let wake = lobby.social.lock().unwrap().notifier(observer.player_id);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let id = caster.player_id;
    let request = crate::skills::effect(108725, id);
    let mana = caster.skills.mana;
    let account = Some("VisualCaster");
    let mut session = Some(caster);
    crate::handle_game_payload(&mut socket, peer, &request, &lobby, account, &mut session).await;
    let s = session.as_mut().unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), wake.notified())
            .await
            .is_ok(),
        "remote action delivery must wake without waiting for the character tick"
    );
    assert!(
        s.skills.mana < mana,
        "real skill must commit its resource payment"
    );
    {
        let mut hub = lobby.social.lock().unwrap();
        assert_eq!(
            hub.queues[&observer.player_id]
                .iter()
                .filter(|p| p.first() == Some(&0x31) && p.len() == 22 && p[1] == 3)
                .count(),
            1
        );
        assert!(
            !hub.queues
                .get(&distant.player_id)
                .is_some_and(|q| q.iter().any(|p| p.first() == Some(&0x31)))
        );
        hub.queues.clear();
    }
    let packet = crate::quest_rewards::level_packet(s);
    crate::visuals::publish(&lobby, s, vec![packet.clone()]);
    assert!(lobby.social.lock().unwrap().queues[&observer.player_id].contains(&packet));
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.players
            .get_mut(&observer.player_id)
            .unwrap()
            .s
            .visible_entities
            .insert(10000);
        hub.queues.clear();
    }
    let mut attack = vec![8, 1, 1];
    attack.extend(id.to_le_bytes());
    attack.extend(10000u16.to_le_bytes());
    let mut effect = crate::skills::effect(108655, id);
    effect[8..10].copy_from_slice(&10000u16.to_le_bytes());
    crate::visuals::publish(&lobby, s, vec![attack.clone(), effect.clone()]);
    {
        let hub = lobby.social.lock().unwrap();
        assert!(hub.queues[&observer.player_id].contains(&attack));
        assert!(hub.queues[&observer.player_id].contains(&effect));
    }
    s.is_admin = true;
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.synchronize("VisualCaster", s);
        hub.queues.clear();
    }
    crate::visuals::publish(&lobby, s, vec![request]);
    assert!(
        !lobby
            .social
            .lock()
            .unwrap()
            .queues
            .get(&observer.player_id)
            .is_some_and(|q| q.iter().any(|p| p.first() == Some(&0x31)))
    );
}

#[tokio::test]
async fn same_region_summon_refreshes_both_players_and_target_bars_follow_health() {
    use tokio::io::AsyncReadExt;
    let lobby = lobby();
    let a = player(&lobby, "SummonMage", 1, 80);
    let mut b = player(&lobby, "SummonFriend", 1, 80);
    let packet = crate::target_hp::query(&lobby, &a, b.player_id).unwrap();
    assert_eq!((packet.len(), packet[3]), (14, 1));
    assert_eq!(u32::from_le_bytes(packet[4..8].try_into().unwrap()), 500);
    assert_eq!(u32::from_le_bytes(packet[8..12].try_into().unwrap()), 500);
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.queues.clear();
        hub.watch_target(a.player_id, b.player_id);
        b.skills.hp = 123;
        hub.synchronize("SummonFriend", &b);
        assert!(
            hub.queues[&a.player_id]
                .iter()
                .any(|p| p.first() == Some(&0x22)
                    && u32::from_le_bytes(p[8..12].try_into().unwrap()) == 123)
        );
        hub.queues.clear();
        hub.transfers.insert(b.player_id, a.position);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    crate::clan_promotion::transfer(&mut socket, peer, &lobby, &mut b).await;
    let mut warp = [0; 13];
    client.read_exact(&mut warp).await.unwrap();
    assert_eq!(warp[4], 0x1e);
    let hub = lobby.social.lock().unwrap();
    for (viewer, other) in [(a.player_id, b.player_id), (b.player_id, a.player_id)] {
        assert!(
            hub.queues[&viewer].iter().any(|p| p.len() > 4
                && p[..2] == [7, 1]
                && u16::from_le_bytes([p[2], p[3]]) == other),
            "both sides need fresh native USER_IN records after same-region warp"
        );
    }
}

#[test]
fn validated_movement_relays_speed_direction_and_unchanged_position_stop() {
    let lobby = lobby();
    let mut a = player(&lobby, "MoveActor", 1, 80);
    let b = player(&lobby, "MoveObserver", 1, 80);
    lobby.social.lock().unwrap().queues.clear();
    let mut packet = vec![6];
    packet.extend((a.position.x + 10).to_le_bytes());
    packet.extend(a.position.z.to_le_bytes());
    packet.extend(a.position.y.to_le_bytes());
    packet.extend(90i16.to_le_bytes());
    packet.push(3);
    a.position.x += 10;
    movement(&lobby, "MoveActor", &a, &packet);
    packet[7..9].copy_from_slice(&0i16.to_le_bytes());
    packet[9] = 0;
    movement(&lobby, "MoveActor", &a, &packet);
    let hub = lobby.social.lock().unwrap();
    let updates: Vec<_> = hub.queues[&b.player_id]
        .iter()
        .filter(|p| p.first() == Some(&6))
        .collect();
    assert_eq!(updates.len(), 2);
    assert_eq!(i16::from_le_bytes([updates[0][9], updates[0][10]]), 90);
    assert_eq!(&updates[1][9..], &[0, 0, 0]);
}

#[test]
fn rotation_relays_to_observers_validates_and_throttles() {
    let lobby = lobby();
    let mut a = player(&lobby, "TurnActor", 1, 80);
    let b = player(&lobby, "TurnObserver", 1, 80);
    lobby.social.lock().unwrap().queues.clear();
    let yaw = |v: i16| [&[9u8][..], &v.to_le_bytes()].concat();
    let t0 = std::time::Instant::now();
    assert!(rotation(&lobby, &mut a, &yaw(157), t0));
    // Too soon: heading is kept, nothing relayed.
    assert!(!rotation(
        &lobby,
        &mut a,
        &yaw(200),
        t0 + std::time::Duration::from_millis(10)
    ));
    assert_eq!(a.heading, 200);
    // Malformed or out of range payloads are ignored.
    assert!(!rotation(
        &lobby,
        &mut a,
        &[9, 1],
        t0 + std::time::Duration::from_secs(1)
    ));
    assert!(!rotation(
        &lobby,
        &mut a,
        &yaw(5000),
        t0 + std::time::Duration::from_secs(1)
    ));
    assert_eq!(a.heading, 200);
    assert!(rotation(
        &lobby,
        &mut a,
        &yaw(-314),
        t0 + std::time::Duration::from_secs(2)
    ));
    a.skills.hp = 0;
    assert!(!rotation(
        &lobby,
        &mut a,
        &yaw(10),
        t0 + std::time::Duration::from_secs(3)
    ));
    let mut hub = lobby.social.lock().unwrap();
    assert_eq!(hub.players[&a.player_id].s.heading, -314);
    let q = hub.take_queue(b.player_id);
    let turns: Vec<_> = q.iter().filter(|p| p.first() == Some(&9)).collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(
        turns[0][..],
        [
            &[9u8][..],
            &a.player_id.to_le_bytes(),
            &157i16.to_le_bytes()
        ]
        .concat()[..]
    );
    assert!(
        hub.take_queue(a.player_id)
            .iter()
            .all(|p| p.first() != Some(&9))
    );
}

#[test]
fn durability_changes_do_not_reemit_user_in_out() {
    let lobby = lobby();
    let mut a = player(&lobby, "WearActor", 1, 80);
    let b = player(&lobby, "WearObserver", 1, 80);
    a.equipment[6] = crate::starter::Item {
        flag: 0,
        id: 189101308,
        durability: 1000,
        count: 1,
    };
    synchronize(&lobby, "WearActor", &mut a);
    lobby.social.lock().unwrap().queues.clear();

    a.equipment[6].durability = 999;
    synchronize(&lobby, "WearActor", &mut a);
    let q = lobby.social.lock().unwrap().take_queue(b.player_id);
    assert!(
        !q.iter()
            .any(|p| p.starts_with(&[7, 1]) || p.starts_with(&[7, 2])),
        "durability wear must not emit USER_OUT/USER_IN"
    );

    a.equipment[6].id = 189111275;
    synchronize(&lobby, "WearActor", &mut a);
    let q = lobby.social.lock().unwrap().take_queue(b.player_id);
    assert!(q.iter().any(|p| p.starts_with(&[7, 2])));
    assert!(q.iter().any(|p| p.starts_with(&[7, 1])));
}
pub(crate) fn lobby() -> Lobby {
    Lobby::new(
        Connection::open_in_memory().unwrap(),
        characters::CreationRules::fixture(),
        Bootstrap { next_level_exp: 50 },
    )
    .unwrap()
}
pub(crate) fn player(lobby: &Lobby, account: &str, nation: u8, level: u8) -> Session {
    let c = characters::Character {
        slot: 0,
        name: account.into(),
        race: if nation == 1 { 2 } else { 12 },
        class: if nation == 1 { 108 } else { 208 },
        face: 0,
        hair: 0,
        stats: [60, 150, 255, 50, 50],
    };
    let mut s = Session::new(c.clone()).unwrap();
    s.entered = true;
    s.progress.level = level;
    s.skills.set_limits(500, 300);
    s.coins = 1000000;
    {
        let mut db = lobby.db.lock().unwrap();
        characters::ensure_account(&db, account).unwrap();
        characters::set_nation(&db, account, nation).unwrap();
        characters::create(&mut db, account, &c).unwrap();
        db.execute(
            "INSERT INTO character_wallets VALUES (?1,0,1000000)",
            [account],
        )
        .unwrap();
        crate::progress::save(&db, account, 0, &s.progress).unwrap();
    }
    synchronize(lobby, account, &mut s);
    s
}
fn command(sub: u8, text: &str) -> Vec<u8> {
    let mut p = vec![0x3c, sub];
    string(&mut p, text);
    p
}
fn invite(h: &mut Hub, a: u16, b: u16) {
    let name = h.players[&b].s.character.name.clone();
    let mut p = vec![0x2f, if h.party(a).is_some() { 3 } else { 1 }];
    string(&mut p, &name);
    party::process(h, a, &p);
}

#[tokio::test]
async fn gm_visibility_filters_regions_details_and_revoked_commands() {
    use tokio::{io::AsyncReadExt, net::TcpListener};
    let lobby = lobby();
    let mut gm = player(&lobby, "HiddenGM", 1, 80);
    let mut observer = player(&lobby, "ObserverGM", 1, 80);
    let normal = player(&lobby, "NormalUser", 1, 80);
    for s in [&mut gm, &mut observer] {
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO character_privileges VALUES(?1,0,1)",
                [&s.character.name],
            )
            .unwrap();
        s.is_admin = true;
        synchronize(&lobby, &s.character.name.clone(), s);
    }
    {
        let hub = lobby.social.lock().unwrap();
        assert!(hub.visible[&observer.player_id].contains(&gm.player_id));
        assert!(!hub.visible[&normal.player_id].contains(&gm.player_id));
        assert!(hub.visible[&gm.player_id].contains(&normal.player_id));
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut sock, peer) = listener.accept().await.unwrap();
    async fn read(c: &mut TcpStream) -> Vec<u8> {
        let mut h = [0; 4];
        c.read_exact(&mut h).await.unwrap();
        let n = u16::from_le_bytes([h[2], h[3]]) as usize;
        let mut p = vec![0; n + 2];
        c.read_exact(&mut p).await.unwrap();
        p.truncate(n);
        p
    }
    let account = Some("NormalUser");
    let mut world = Some(normal.clone());
    let mut details = vec![0x16, 1, 0];
    details.extend(gm.player_id.to_le_bytes());
    lobby.social.lock().unwrap().queues.clear();
    crate::handle_game_payload(&mut sock, peer, &details, &lobby, account, &mut world).await;
    assert_eq!(read(&mut client).await, [0x16, 0, 0]);
    assert!(
        visibility_command(
            &mut sock,
            peer,
            &lobby,
            "NormalUser",
            world.as_mut().unwrap(),
            b"gmvisible on"
        )
        .await
    );
    assert!(
        read(&mut client)
            .await
            .ends_with(b"requires an admin character.")
    );
    assert!(
        !lobby
            .social
            .lock()
            .unwrap()
            .gm_public
            .contains(&normal.player_id)
    );
    for (command, visible) in [
        ("gmvisible on", true),
        ("gmvisible invalid", true),
        ("gmvisible off", false),
    ] {
        visibility_command(
            &mut sock,
            peer,
            &lobby,
            "HiddenGM",
            &mut gm,
            command.as_bytes(),
        )
        .await;
        assert_eq!(&read(&mut client).await[..2], &[0x10, 7]);
        let mut hub = lobby.social.lock().unwrap();
        assert_eq!(
            hub.visible[&normal.player_id].contains(&gm.player_id),
            visible
        );
        assert!(hub.visible[&observer.player_id].contains(&gm.player_id));
        if command == "gmvisible on" {
            assert!(
                hub.queues[&normal.player_id]
                    .iter()
                    .any(|p| p.starts_with(&[7, 1]))
            );
        }
        if command == "gmvisible off" {
            assert!(
                hub.queues[&normal.player_id]
                    .iter()
                    .any(|p| p.starts_with(&[7, 2]))
            );
        }
        hub.queues.clear();
    }
    crate::handle_game_payload(&mut sock, peer, &details, &lobby, account, &mut world).await;
    assert_eq!(read(&mut client).await, [0x16, 0, 0]);
    visibility_command(
        &mut sock,
        peer,
        &lobby,
        "HiddenGM",
        &mut gm,
        b"gmvisible on",
    )
    .await;
    read(&mut client).await;
    lobby.social.lock().unwrap().queues.clear();
    crate::handle_game_payload(&mut sock, peer, &details, &lobby, account, &mut world).await;
    assert_eq!(&read(&mut client).await[..3], &[0x16, 1, 0]);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_privileges SET is_admin=0 WHERE account='HiddenGM'",
            [],
        )
        .unwrap();
    visibility_command(
        &mut sock,
        peer,
        &lobby,
        "HiddenGM",
        &mut gm,
        b"gmvisible off",
    )
    .await;
    assert!(
        read(&mut client)
            .await
            .ends_with(b"requires an admin character.")
    );
    synchronize(&lobby, "HiddenGM", &mut gm);
    let mut hub = lobby.social.lock().unwrap();
    assert!(!hub.gm_public.contains(&gm.player_id));
    assert!(!gm.is_admin);
    hub.gm_public.insert(observer.player_id);
    hub.disconnect(observer.player_id);
    hub.synchronize("ObserverGM", &observer);
    assert!(!hub.gm_public.contains(&observer.player_id));
    assert!(!hub.visible[&normal.player_id].contains(&observer.player_id));
}

#[test]
fn administrators_keep_local_gm_privileges_but_have_visible_remote_authority() {
    let lobby = lobby();
    let mut a = player(&lobby, "VisibleAdmin", 1, 80);
    let mut b = player(&lobby, "OtherAdmin", 1, 80);
    for s in [&mut a, &mut b] {
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO character_privileges VALUES(?1,0,1)",
                [&s.character.name],
            )
            .unwrap();
        s.is_admin = true;
        synchronize(&lobby, &s.character.name.clone(), s);
    }
    let hub = lobby.social.lock().unwrap();
    for s in [&a, &b] {
        let packet = hub.user_in(s.player_id);
        let mut cursor = 4;
        cursor += 1 + usize::from(packet[cursor]);
        cursor += 1 + 2 + 1 + 2;
        cursor += 1 + usize::from(packet[cursor]);
        cursor += 1 + 1 + 2 + 2 + 1 + 1 + 2 + 6 + 3 + 4 + 1;
        assert_eq!(
            packet[cursor], 1,
            "Native remote GM authority0 hides an otherwise normal appearance"
        );
        let local = s.my_info(&lobby.bootstrap);
        let mut ordinary = s.clone();
        ordinary.is_admin = false;
        let normal = ordinary.my_info(&lobby.bootstrap);
        let differences: Vec<_> = local
            .iter()
            .zip(normal)
            .filter(|(a, b)| **a != *b)
            .map(|(a, b)| (*a, b))
            .collect();
        assert_eq!(
            differences,
            [(0, 1)],
            "Local GM authority/collision capability remains intact"
        );
        assert!(crate::admin::is_admin(&lobby.db.lock().unwrap(), &s.character.name, 0).unwrap());
        assert!(hub.players[&s.player_id].s.is_admin);
    }
}

#[test]
fn party_loot_rotation_follows_the_next_member_across_promotion_removal_and_disband() {
    let lobby = lobby();
    let a = player(&lobby, "RotationA", 1, 80);
    let b = player(&lobby, "RotationB", 1, 80);
    let c = player(&lobby, "RotationC", 1, 80);
    let mut h = lobby.social.lock().unwrap();
    h.parties
        .insert(a.player_id, vec![a.player_id, b.player_id, c.player_id]);
    h.loot_rotation.insert(a.player_id, 1);
    let mut promote = vec![0x2f, 0x1c];
    promote.extend(c.player_id.to_le_bytes());
    party::process(&mut h, a.player_id, &promote);
    assert!(!h.loot_rotation.contains_key(&a.player_id));
    assert_eq!(
        h.parties[&c.player_id][h.loot_rotation[&c.player_id]],
        b.player_id
    );
    party::leave(&mut h, c.player_id, b.player_id);
    assert_eq!(
        h.parties[&c.player_id][h.loot_rotation[&c.player_id]],
        a.player_id
    );
    party::leave(&mut h, c.player_id, c.player_id);
    assert!(!h.loot_rotation.contains_key(&c.player_id));
    invite(&mut h, c.player_id, a.player_id);
    assert_eq!(*h.loot_rotation.get(&c.player_id).unwrap_or(&0), 0);
}

#[test]
fn own_myinfo_carries_the_king_mark_in_the_rank_byte_after_hair() {
    let lobby = lobby();
    let king = player(&lobby, "TheKing", 1, 80);
    let other = player(&lobby, "NotKing", 1, 80);
    lobby.social.lock().unwrap().kings[0] = "theking".to_string();
    let h = lobby.social.lock().unwrap();
    // id, name, x/z/y, nation, race, class, face, hair, then rank, title, level.
    let rank_at = |s: &Session| 1 + 2 + 1 + s.character.name.len() + 6 + 2 + 2 + 2;
    for (s, expected) in [(&king, 1), (&other, 0)] {
        let packet = s.my_info_ranked(&lobby.bootstrap, h.is_king(s));
        assert_eq!(packet[rank_at(s)], expected);
        assert_eq!(packet[rank_at(s) + 2], s.progress.level);
    }
}

#[test]
fn declined_party_invite_such_as_the_clients_block_party_auto_refusal_notifies_the_inviter() {
    // The native client has no server packet for Block/Allow party requests:
    // while blocked it answers an invite with the ordinary `2F 02 00` refusal.
    let lobby = lobby();
    let a = player(&lobby, "BlockInviter", 1, 80);
    let b = player(&lobby, "BlockTarget", 1, 80);
    let mut h = lobby.social.lock().unwrap();
    h.queues.clear();
    invite(&mut h, a.player_id, b.player_id);
    assert_eq!(&h.queues[&b.player_id][0][..2], &[0x2f, 2]);
    party::process(&mut h, b.player_id, &[0x2f, 2, 0]);
    assert!(
        h.queues[&a.player_id]
            .iter()
            .any(|p| p[..] == [0x2f, 3, 0xff, 0xff])
    );
    assert!(h.party(a.player_id).is_none());
    assert!(h.party(b.player_id).is_none());
    assert!(!h.party_invites.contains_key(&b.player_id));
    // A second reply is a replayed packet and changes nothing.
    let before = h.queues[&a.player_id].len();
    party::process(&mut h, b.player_id, &[0x2f, 2, 1]);
    assert_eq!(h.queues[&a.player_id].len(), before);
    assert!(h.party(b.player_id).is_none());
}

#[test]
fn party_consent_capacity_leadership_chat_status_region_and_disconnect() {
    let lobby = lobby();
    let a = player(&lobby, "PartyLeader", 1, 80);
    let b = player(&lobby, "PartySecond", 2, 80);
    let outsider = player(&lobby, "Outsider", 1, 10);
    let mut h = lobby.social.lock().unwrap();
    h.queues.clear();
    invite(&mut h, a.player_id, b.player_id);
    assert_eq!(h.group(a.player_id), [a.player_id]);
    assert_eq!(&h.queues[&b.player_id][0][..2], &[0x2f, 2]);
    party::process(&mut h, outsider.player_id, &[0x2f, 2, 1]);
    assert!(h.party(outsider.player_id).is_none());
    party::process(&mut h, b.player_id, &[0x2f, 2, 1]);
    assert_eq!(h.group(a.player_id), [a.player_id, b.player_id]);
    invite(&mut h, a.player_id, outsider.player_id);
    assert_eq!(
        &h.queues[&a.player_id].last().unwrap()[..],
        &[0x2f, 3, 0xfe, 0xff]
    );
    assert!(h.chat(a.player_id, 3, b"party only"));
    assert!(
        !h.queues
            .get(&outsider.player_id)
            .is_some_and(|q| q.iter().any(|p| p.windows(10).any(|w| w == b"party only")))
    );
    let mut changed = b.clone();
    changed.skills.hp = 123;
    changed.skills.mana = 99;
    h.synchronize("PartySecond", &changed);
    assert!(h.queues[&a.player_id].iter().any(|p| p[..2] == [0x2f, 6]));
    drop(h);
    let mut others = Vec::new();
    for i in 0..7 {
        others.push(player(&lobby, &format!("Member{i}"), 1, 80));
    }
    let mut h = lobby.social.lock().unwrap();
    for p in others.iter().take(6) {
        invite(&mut h, a.player_id, p.player_id);
        party::process(&mut h, p.player_id, &[0x2f, 2, 1]);
    }
    assert_eq!(h.group(a.player_id).len(), 8);
    invite(&mut h, a.player_id, others[6].player_id);
    assert!(h.party(others[6].player_id).is_none());
    let mut promote = vec![0x2f, 0x1c];
    promote.extend(b.player_id.to_le_bytes());
    party::process(&mut h, a.player_id, &promote);
    assert_eq!(h.party(a.player_id), Some(b.player_id));
    party::leave(&mut h, a.player_id, others[0].player_id);
    assert_eq!(h.group(a.player_id).len(), 8, "non-leader cannot kick");
    h.disconnect(b.player_id);
    assert!(h.party(a.player_id).is_none());
    assert!(h.party_invites.is_empty());
    assert!(!h.players.contains_key(&b.player_id));
    let mut moved = a.clone();
    moved.position.x += 5000;
    h.synchronize("PartyLeader", &moved);
    assert!(!h.visible[&a.player_id].contains(&others[0].player_id));
}

#[test]
fn clan_creation_fee_rollback_nations_invites_roles_roster_relogin_and_disband() {
    let lobby = lobby();
    let mut a = player(&lobby, "ClanChief", 1, 80);
    let mut b = player(&lobby, "ClanJoiner", 1, 80);
    let mut enemy = player(&lobby, "EnemyChief", 2, 80);
    a.position.zone = 1;
    b.position.zone = 1;
    enemy.position.zone = 2;
    synchronize(&lobby, "ClanChief", &mut a);
    synchronize(&lobby, "ClanJoiner", &mut b);
    synchronize(&lobby, "EnemyChief", &mut enemy);
    let create = command(1, "TestClan");
    {
        let db = lobby.db.lock().unwrap();
        db.execute_batch("CREATE TRIGGER fail_clan_fee BEFORE UPDATE ON character_wallets BEGIN SELECT RAISE(ABORT,'test');END;").unwrap();
    }
    clans::process(&lobby, "ClanChief", &mut a, &create);
    assert_eq!(
        clans::load(&lobby.db.lock().unwrap(), "ClanChief", 0)
            .unwrap()
            .id,
        0
    );
    assert_eq!(a.coins, 1000000);
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_clan_fee;")
        .unwrap();
    clans::process(&lobby, "ClanChief", &mut a, &create);
    assert_eq!(a.coins, 500000);
    assert_eq!(a.clan.fame, 1);
    assert!((1..15000).contains(&a.clan.id));
    synchronize(&lobby, "ClanChief", &mut a);
    clans::process(&lobby, "ClanJoiner", &mut b, &command(1, "testclan"));
    assert_eq!(b.clan.id, 0);
    assert_eq!(b.coins, 1000000);
    let mut p = vec![0x3c, 2];
    p.extend(enemy.player_id.to_le_bytes());
    clans::process(&lobby, "ClanChief", &mut a, &p);
    assert!(
        !lobby
            .social
            .lock()
            .unwrap()
            .clan_invites
            .contains_key(&enemy.player_id)
    );
    p[2..4].copy_from_slice(&b.player_id.to_le_bytes());
    clans::process(&lobby, "ClanChief", &mut a, &p);
    assert_eq!(b.clan.id, 0);
    let mut consent = vec![0x3c, 0x11, 1];
    consent.extend(a.player_id.to_le_bytes());
    consent.extend(a.clan.id.to_le_bytes());
    clans::process(&lobby, "ClanJoiner", &mut b, &consent);
    assert_eq!(b.clan.id, a.clan.id);
    assert_eq!(b.clan.fame, 4);
    synchronize(&lobby, "ClanJoiner", &mut b);
    clans::process(&lobby, "ClanJoiner", &mut b, &consent);
    assert_eq!(
        clans::load(&lobby.db.lock().unwrap(), "ClanJoiner", 0).unwrap(),
        b.clan
    );
    clans::process(&lobby, "ClanJoiner", &mut b, &command(10, "ClanChief"));
    assert_eq!(
        clans::load(&lobby.db.lock().unwrap(), "ClanChief", 0)
            .unwrap()
            .fame,
        1
    );
    clans::process(&lobby, "ClanChief", &mut a, &command(10, "ClanJoiner"));
    synchronize(&lobby, "ClanJoiner", &mut b);
    assert_eq!(b.clan.fame, 2);
    clans::process(&lobby, "ClanChief", &mut a, &[0x3c, 0x0d]);
    {
        let h = lobby.social.lock().unwrap();
        assert!(
            h.queues[&a.player_id]
                .iter()
                .any(|p| p.starts_with(&[0x3c, 0x0d, 1])
                    && p.windows(10).any(|w| w == b"ClanJoiner"))
        );
        assert!(
            h.players[&a.player_id]
                .s
                .my_info(&Bootstrap { next_level_exp: 50 })
                .windows(8)
                .any(|w| w == b"TestClan")
        );
    }
    clans::process(&lobby, "EnemyChief", &mut enemy, &command(1, "EnemyClan"));
    assert!(enemy.clan.id > 15000);
    {
        let db = lobby.db.lock().unwrap();
        assert!(
            db.execute(
                "INSERT INTO clan_members VALUES ('EnemyChief',0,?1,4)",
                [a.clan.id]
            )
            .is_err()
        );
    }
    clans::process(&lobby, "ClanJoiner", &mut b, &[0x3c, 5]);
    assert_ne!(
        clans::load(&lobby.db.lock().unwrap(), "ClanChief", 0)
            .unwrap()
            .id,
        0
    );
    clans::process(&lobby, "ClanChief", &mut a, &[0x3c, 5]);
    assert_eq!(
        clans::load(&lobby.db.lock().unwrap(), "ClanJoiner", 0)
            .unwrap()
            .id,
        0
    );
    assert_ne!(
        clans::load(&lobby.db.lock().unwrap(), "EnemyChief", 0)
            .unwrap()
            .id,
        0
    );
    assert_eq!(
        crate::starter::coins(&lobby.db.lock().unwrap(), "ClanChief", 0).unwrap(),
        500000
    );
    assert!(
        lobby
            .db
            .lock()
            .unwrap()
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query([])
            .unwrap()
            .next()
            .unwrap()
            .is_none()
    );
}

#[test]
fn party_death_credits_group_contributions_once_and_share_nearby_kills() {
    let lobby = lobby();
    let a = player(&lobby, "DamageA", 1, 80);
    let b = player(&lobby, "DamageB", 1, 80);
    let c = player(&lobby, "Solo", 1, 80);
    let mut h = lobby.social.lock().unwrap();
    invite(&mut h, a.player_id, b.player_id);
    party::process(&mut h, b.player_id, &[0x2f, 2, 1]);
    let damage = HashMap::from([
        ("DamageA".into(), 70),
        ("DamageB".into(), 20),
        ("Solo".into(), 10),
    ]);
    let (credits, kills) = h.death(100, 6, a.position, &damage, 0);
    // A party counts as one loot candidate; a hunter's damage only adds to the
    // total of every share.
    assert_eq!(h.top_candidate_damage(&damage), 90);
    let (with_hunter, _) = h.death(100, 6, a.position, &damage, 100);
    assert!(with_hunter.iter().all(|(_, c)| c.total_damage == 200));
    assert_eq!(credits.len(), 3);
    assert_eq!(kills.len(), 2);
    assert!(
        credits
            .iter()
            .filter(|(_, c)| c.party.is_some())
            .all(|(_, c)| c.damage == 90 && c.total_damage == 100 && c.party == Some((2, 160)))
    );
    assert_eq!(
        credits
            .iter()
            .find(|(name, _)| name == "Solo")
            .unwrap()
            .1
            .damage,
        10
    );
    let mut far = b;
    far.position.x += 1000;
    h.synchronize("DamageB", &far);
    let (credits, kills) = h.death(100, 6, a.position, &damage, 0);
    assert_eq!(kills, ["DamageA"]);
    assert_eq!(credits.len(), 2);
    assert_eq!(h.group(c.player_id), [c.player_id]);
}

#[tokio::test]
async fn three_loaded_clients_receive_complete_regions_and_can_request_each_others_native_records()
{
    use tokio::{io::AsyncReadExt, net::TcpListener};
    let lobby = lobby();
    let mut a = player(&lobby, "FirstClient", 1, 80);
    let mut b = player(&lobby, "SecondClient", 1, 80);
    b.equipment[12] = crate::starter::Item {
        flag: 0,
        id: 245004290,
        durability: 100,
        count: 1,
    };
    b.equipment[13] = crate::starter::Item {
        flag: 0,
        id: 243005282,
        durability: 200,
        count: 1,
    };
    synchronize(&lobby, "SecondClient", &mut b);
    let c = player(&lobby, "ThirdClient", 2, 80);
    let mut distant = player(&lobby, "DistantClient", 1, 80);
    distant.position.zone = 1;
    synchronize(&lobby, "DistantClient", &mut distant);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut server, peer) = listener.accept().await.unwrap();
    async fn read(client: &mut TcpStream) -> Vec<u8> {
        let mut head = [0; 4];
        client.read_exact(&mut head).await.unwrap();
        let length = u16::from_le_bytes([head[2], head[3]]) as usize;
        let mut data = vec![0; length + 2];
        client.read_exact(&mut data).await.unwrap();
        data.truncate(length);
        data
    }
    let mut start = vec![0x0d, 2, a.character.name.len() as u8];
    start.extend(a.character.name.as_bytes());
    let account = Some("FirstClient");
    let mut world = Some(a.clone());
    lobby.social.lock().unwrap().queues.clear();
    crate::handle_game_payload(&mut server, peer, &start, &lobby, account, &mut world).await;
    assert!(
        lobby.social.lock().unwrap().queues.is_empty(),
        "Stage2 cannot complete before the snapshot"
    );
    a.snapshot_sent = true;
    world = Some(a.clone());
    crate::handle_game_payload(&mut server, peer, &start, &lobby, account, &mut world).await;
    let region = read(&mut client).await;
    assert_eq!(&region[..3], &[0x15, 3, 0]);
    let ids: Vec<_> = region[3..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| u16::from_le_bytes([v[0], v[1]]))
        .collect();
    let mut expected = vec![a.player_id, b.player_id, c.player_id];
    expected.sort_unstable();
    assert_eq!(ids, expected);
    {
        let hub = lobby.social.lock().unwrap();
        for id in [b.player_id, c.player_id] {
            assert!(hub.queues[&id].iter().any(|packet| packet == &region));
        }
        assert!(!hub.queues.contains_key(&distant.player_id));
    }
    let mut request = vec![0x16, 2, 0];
    request.extend(b.player_id.to_le_bytes());
    request.extend(c.player_id.to_le_bytes());
    crate::handle_game_payload(&mut server, peer, &request, &lobby, account, &mut world).await;
    let records = read(&mut client).await;
    assert_eq!(&records[..3], &[0x16, 2, 0]);
    let mut cursor = 3;
    for other in [&b, &c] {
        assert_eq!(
            u16::from_le_bytes(records[cursor..cursor + 2].try_into().unwrap()),
            other.player_id
        );
        cursor += 2;
        let length = usize::from(records[cursor]);
        cursor += 1;
        assert_eq!(
            &records[cursor..cursor + length],
            other.character.name.as_bytes()
        );
        cursor += length;
        assert_eq!(records[cursor], other.character.nation());
        cursor += 1 + 2 + 1 + 2;
        let clan_length = usize::from(records[cursor]);
        cursor += 1 + clan_length;
        cursor += 1 + 1 + 2 + 2;
        assert_eq!(&records[cursor..cursor + 2], &[80, other.character.race]);
        cursor += 2 + 2 + 6 + 3 + 4 + 5 + 2 + 4;
        for (appearance_slot, inventory_slot) in [(3, 12), (4, 13)] {
            let at = cursor + appearance_slot * 7;
            let item = other.equipment[inventory_slot];
            assert_eq!(&records[at..at + 4], &item.id.to_le_bytes());
            assert_eq!(&records[at + 4..at + 6], &item.durability.to_le_bytes());
        }
        cursor += 10 * 7;
        assert_eq!(records[cursor], other.position.zone);
        cursor += 1;
    }
    assert_eq!(
        cursor,
        records.len(),
        "Native1453 consumes all records without padding or shifted zone bytes"
    );
    let before = world.as_ref().unwrap().clone();
    crate::handle_game_payload(&mut server, peer, &start, &lobby, account, &mut world).await;
    assert_eq!(
        read(&mut client).await,
        region,
        "Stage2 replay refreshes presence without replaying inventory/vitals"
    );
    assert_eq!(world.as_ref().unwrap().inventory, before.inventory);
    assert_eq!(world.as_ref().unwrap().coins, before.coins);
    let mut forged = vec![0x16, 1, 0];
    forged.extend(distant.player_id.to_le_bytes());
    crate::handle_game_payload(&mut server, peer, &forged, &lobby, account, &mut world).await;
    assert_eq!(read(&mut client).await, [0x16, 0, 0]);
}

#[tokio::test]
async fn native_two_client_party_invitation_roster_chat_and_clan_creation_use_the_game_dispatcher()
{
    use tokio::{
        io::AsyncReadExt,
        net::{TcpListener, TcpStream},
    };
    async fn pair() -> (TcpStream, TcpStream, std::net::SocketAddr) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let (server, peer) = l.accept().await.unwrap();
        (client, server, peer)
    }
    async fn receive(client: &mut TcpStream, prefix: &[u8]) -> Vec<u8> {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let mut head = [0; 4];
                client.read_exact(&mut head).await.unwrap();
                let len = u16::from_le_bytes([head[2], head[3]]) as usize;
                let mut p = vec![0; len + 2];
                client.read_exact(&mut p).await.unwrap();
                if p.starts_with(prefix) {
                    return p[..len].to_vec();
                }
            }
        })
        .await
        .unwrap()
    }
    let lobby = lobby();
    let mut a = player(&lobby, "SocketLeader", 1, 80);
    let mut b = player(&lobby, "SocketMember", 1, 80);
    a.position.zone = 1;
    b.position.zone = 1;
    synchronize(&lobby, "SocketLeader", &mut a);
    synchronize(&lobby, "SocketMember", &mut b);
    lobby.social.lock().unwrap().queues.clear();
    let (mut ca, mut sa, pa) = pair().await;
    let (mut cb, mut sb, pb) = pair().await;
    let aa = Some("SocketLeader");
    let ab = Some("SocketMember");
    let mut wa = Some(a);
    let mut wb = Some(b);
    let mut invite = vec![0x2f, 1];
    string(&mut invite, "SocketMember");
    crate::handle_game_payload(&mut sa, pa, &invite, &lobby, aa, &mut wa).await;
    flush(&mut sb, pb, &lobby, wb.as_ref().unwrap()).await;
    let p = receive(&mut cb, &[0x2f, 2]).await;
    assert_eq!(
        u16::from_le_bytes([p[2], p[3]]),
        wa.as_ref().unwrap().player_id
    );
    assert_eq!(&p[6..], b"SocketLeader");
    crate::handle_game_payload(&mut sb, pb, &[0x2f, 2, 1], &lobby, ab, &mut wb).await;
    let member = receive(&mut cb, &[0x2f, 3]).await;
    assert_eq!(member[4], 1);
    assert_eq!(u16::from_le_bytes([member[5], member[6]]), 12);
    let mut chat = vec![0x10, 3];
    string(&mut chat, "Hello party");
    crate::handle_game_payload(&mut sa, pa, &chat, &lobby, aa, &mut wa).await;
    flush(&mut sb, pb, &lobby, wb.as_ref().unwrap()).await;
    let p = receive(&mut cb, &[0x10, 3]).await;
    assert!(p.ends_with(b"Hello party"));
    crate::handle_game_payload(&mut sa, pa, &command(1, "SocketClan"), &lobby, aa, &mut wa).await;
    let p = receive(&mut ca, &[0x3c, 1, 1]).await;
    assert_eq!(
        u32::from_le_bytes(p[p.len() - 4..].try_into().unwrap()),
        500000
    );
    assert_eq!(wa.as_ref().unwrap().clan.name, "SocketClan");
}

#[tokio::test]
async fn operator_chat_broadcasts_across_zones_and_mutes_before_chat_or_shout_cost() {
    use tokio::net::{TcpListener, TcpStream};
    let lobby = lobby();
    let gm = player(&lobby, "Operator", 1, 80);
    let mut target = player(&lobby, "ChatTarget", 2, 80);
    target.position.zone = 2;
    synchronize(&lobby, "ChatTarget", &mut target);
    let mut loading = player(&lobby, "Loading", 1, 80);
    loading.zone_loading = true;
    synchronize(&lobby, "Loading", &mut loading);
    let mana_start = target.skills.mana;
    {
        let db = lobby.db.lock().unwrap();
        db.execute(
            "INSERT INTO character_privileges VALUES ('Operator',0,1)",
            [],
        )
        .unwrap();
        crate::skills::save(&db, "ChatTarget", 0, &target.skills).unwrap();
    }
    let gm_id = gm.player_id;
    let target_id = target.player_id;
    lobby.social.lock().unwrap().queues.clear();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let mut gm = Some(gm);
    let mut target = Some(target);
    let mut broadcasts = lobby.chat.subscribe();
    let chat = |channel, message: &str| {
        let mut p = vec![0x10, channel];
        string(&mut p, message);
        p
    };

    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op announce First test"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    {
        let mut h = lobby.social.lock().unwrap();
        assert!(
            h.queues
                .remove(&target_id)
                .unwrap()
                .iter()
                .any(|p| p == &crate::operator_chat::announcement(b"First test"))
        );
        assert!(
            !h.queues
                .get(&loading.player_id)
                .is_some_and(|q| q.iter().any(|p| p.ends_with(b"First test")))
        );
    }

    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op announce Unauthorized"),
        &lobby,
        Some("ChatTarget"),
        &mut target,
    )
    .await;
    assert!(!lobby.social.lock().unwrap().queues.contains_key(&gm_id));
    let ordinary = broadcasts.try_recv().unwrap();
    assert_eq!(ordinary.channel, 1);
    assert!(ordinary.packet.ends_with(b"op announce Unauthorized"));

    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op mute chattarget 61"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    assert!(lobby.social.lock().unwrap().chat_mutes.is_empty());
    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op mute chattarget 5"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    for channel in [1, 2, 3, 5, 6, 15] {
        crate::handle_game_payload(
            &mut socket,
            peer,
            &chat(channel, "Blocked text"),
            &lobby,
            Some("ChatTarget"),
            &mut target,
        )
        .await;
    }
    let muted_notice = crate::operator_chat::notice(b"Your chat is muted.");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let mut refusals = 0;
        while refusals < 6 {
            if crate::tests::receive(&mut client).await == muted_notice {
                refusals += 1;
            }
        }
    })
    .await
    .expect("normal, private, party, shout, clan and alliance must each return a mute notice");
    assert!(broadcasts.try_recv().is_err());
    assert_eq!(
        crate::skills::load(&lobby.db.lock().unwrap(), "ChatTarget", 0)
            .unwrap()
            .mana,
        mana_start
    );
    {
        let mut h = lobby.social.lock().unwrap();
        h.disconnect(target_id);
        assert!(crate::operator_chat::is_muted(&mut h, "CHATTARGET"));
    }
    synchronize(&lobby, "ChatTarget", target.as_mut().unwrap());
    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op unmute ChatTarget"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(5, "Unmuted shout"),
        &lobby,
        Some("ChatTarget"),
        &mut target,
    )
    .await;
    assert!(
        broadcasts
            .try_recv()
            .unwrap()
            .packet
            .ends_with(b"Unmuted shout")
    );
    assert!(target.as_ref().unwrap().skills.mana < mana_start);

    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op mute ChatTarget 1"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    lobby
        .social
        .lock()
        .unwrap()
        .chat_mutes
        .insert("chattarget".into(), std::time::Instant::now());
    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "Expired mute"),
        &lobby,
        Some("ChatTarget"),
        &mut target,
    )
    .await;
    assert!(
        broadcasts
            .try_recv()
            .unwrap()
            .packet
            .ends_with(b"Expired mute")
    );

    lobby
        .db
        .lock()
        .unwrap()
        .execute("UPDATE character_privileges SET is_admin=0", [])
        .unwrap();
    crate::handle_game_payload(
        &mut socket,
        peer,
        &chat(1, "op mute ChatTarget 1"),
        &lobby,
        Some("Operator"),
        &mut gm,
    )
    .await;
    assert!(lobby.social.lock().unwrap().chat_mutes.is_empty());
}

#[tokio::test]
async fn regular_player_admin_words_stay_in_all_chat_even_with_stale_admin_flag() {
    use tokio::net::{TcpListener, TcpStream};
    let lobby = lobby();
    let mut speaker = player(&lobby, "Speaker", 1, 80);
    let nearby = player(&lobby, "Listener", 1, 80);
    speaker.is_admin = true;
    let start = speaker.position;
    let hp = speaker.skills.hp;
    let mut world = Some(speaker);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let mut receiver = lobby.chat.subscribe();
    for text in [
        "tp",
        "TP 445 555",
        "zonechange",
        "spawn 803",
        "gmvisible on",
        "hurt 10",
        "op announce hello",
    ] {
        let mut packet = vec![0x10, 1];
        string(&mut packet, text);
        crate::handle_game_payload(
            &mut socket,
            peer,
            &packet,
            &lobby,
            Some("Speaker"),
            &mut world,
        )
        .await;
        let message = receiver.try_recv().unwrap();
        assert_eq!(message.channel, 1);
        assert!(message.visible_to(&nearby));
        assert!(message.packet.ends_with(text.as_bytes()));
    }
    let speaker = world.unwrap();
    assert_eq!(speaker.position, start);
    assert_eq!(speaker.skills.hp, hp);
}

#[tokio::test]
async fn whisper_routes_only_to_selected_visible_session_and_never_reuses_failed_selection() {
    use tokio::net::{TcpListener, TcpStream};
    let lobby = lobby();
    let sender = player(&lobby, "WhisperSender", 1, 80);
    let mut recipient = player(&lobby, "WhisperPeer", 1, 80);
    recipient.position.zone = 2;
    synchronize(&lobby, "WhisperPeer", &mut recipient);
    let bystander = player(&lobby, "WhisperBystander", 1, 80);
    let mut hidden = player(&lobby, "WhisperHidden", 1, 80);
    hidden.is_admin = true;
    synchronize(&lobby, "WhisperHidden", &mut hidden);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let mut sender = Some(sender);
    let mut broadcasts = lobby.chat.subscribe();
    lobby.social.lock().unwrap().queues.clear();
    let selection = |name: &str| {
        let mut packet = vec![0x35, 1];
        string(&mut packet, name);
        packet
    };
    let mut message = vec![0x10, 2];
    string(&mut message, "secret");
    crate::handle_game_payload(
        &mut socket,
        peer,
        &selection("whisperpeer"),
        &lobby,
        Some("WhisperSender"),
        &mut sender,
    )
    .await;
    let mut expected = vec![0x35, 1, 1, 0];
    string(&mut expected, "WhisperPeer");
    assert_eq!(crate::tests::receive(&mut client).await, expected);
    crate::handle_game_payload(
        &mut socket,
        peer,
        &message,
        &lobby,
        Some("WhisperSender"),
        &mut sender,
    )
    .await;
    let id = sender.as_ref().unwrap().player_id;
    let private = crate::chat::packet(2, 1, id, "WhisperSender", b"secret");
    {
        let mut hub = lobby.social.lock().unwrap();
        assert_eq!(
            hub.queues.remove(&recipient.player_id),
            Some(vec![private.clone()])
        );
        assert!(
            !hub.queues
                .get(&bystander.player_id)
                .is_some_and(|q| q.contains(&private))
        );
    }
    let target_id = recipient.player_id;
    let mut recipient = Some(recipient);
    crate::handle_game_payload(
        &mut socket,
        peer,
        &[0x35, 2, 1],
        &lobby,
        Some("WhisperPeer"),
        &mut recipient,
    )
    .await;
    assert!(
        lobby
            .social
            .lock()
            .unwrap()
            .whisper_blocked
            .contains(&target_id)
    );
    // A peer opting out after selection must block subsequent private messages.
    crate::handle_game_payload(
        &mut socket,
        peer,
        &message,
        &lobby,
        Some("WhisperSender"),
        &mut sender,
    )
    .await;
    assert!(
        crate::tests::receive(&mut client)
            .await
            .ends_with(b"recipient is unavailable.")
    );
    for (name, status) in [
        ("WhisperPeer", -1i16),
        ("WhisperHidden", 0),
        ("WhisperSender", 0),
        ("Missing", 0),
    ] {
        // Establish a different valid target before attempting a failed selection.
        crate::handle_game_payload(
            &mut socket,
            peer,
            &selection("WhisperBystander"),
            &lobby,
            Some("WhisperSender"),
            &mut sender,
        )
        .await;
        assert_eq!(
            &crate::tests::receive(&mut client).await[..4],
            &[0x35, 1, 1, 0]
        );
        crate::handle_game_payload(
            &mut socket,
            peer,
            &selection(name),
            &lobby,
            Some("WhisperSender"),
            &mut sender,
        )
        .await;
        let response = crate::tests::receive(&mut client).await;
        assert_eq!(&response[2..4], &status.to_le_bytes());
        if status == 0 {
            assert_eq!(&response[4..], &[0, 0]);
        }
        crate::handle_game_payload(
            &mut socket,
            peer,
            &message,
            &lobby,
            Some("WhisperSender"),
            &mut sender,
        )
        .await;
        assert!(
            crate::tests::receive(&mut client)
                .await
                .ends_with(b"recipient is unavailable.")
        );
    }
    crate::handle_game_payload(
        &mut socket,
        peer,
        &[0x35, 2, 0],
        &lobby,
        Some("WhisperPeer"),
        &mut recipient,
    )
    .await;
    {
        let mut hub = lobby.social.lock().unwrap();
        assert!(!hub.whisper_blocked.contains(&target_id));
        assert!(
            !hub.queues
                .get(&bystander.player_id)
                .is_some_and(|q| q.contains(&private))
        );
        assert_eq!(
            &hub.select_whisper(id, Some("WhisperPeer"))[..4],
            &[0x35, 1, 1, 0]
        );
    }
    let mut recipient = recipient.unwrap();
    let mut destination = recipient.position;
    destination.zone = 21;
    crate::travel::begin(&lobby, &mut recipient, destination);
    assert!(!lobby.social.lock().unwrap().whisper(id, b"during loading"));
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.disconnect(recipient.player_id);
        assert!(!hub.whisper_targets.contains_key(&id));
        assert!(!hub.whisper_blocked.contains(&recipient.player_id));
    }
    assert!(broadcasts.try_recv().is_err());
}

fn board_list(h: &mut Hub, viewer: u16, filter: [u8; 3]) -> Vec<String> {
    h.queues.remove(&viewer);
    let mut p = vec![0x4f, 0x0b, 0, 0];
    p.extend(filter);
    crate::party_board::process(h, viewer, &p);
    let reply = h.queues[&viewer].last().unwrap().clone();
    assert_eq!(&reply[..3], &[0x4f, 0x0b, 1]);
    let mut at = 3;
    let mut names = Vec::new();
    for _ in 0..12 {
        let len = u16::from_le_bytes([reply[at], reply[at + 1]]) as usize;
        at += 2;
        names.push(String::from_utf8(reply[at..at + len].to_vec()).unwrap());
        at += len + 4 + 2;
        let text = reply[at] as usize;
        at += 1 + text + 3;
    }
    assert_eq!(at + 4, reply.len(), "twelve records then page and total");
    names.retain(|n| !n.is_empty());
    names
}

#[test]
fn party_board_registers_lists_and_clears_on_party_zone_and_disconnect() {
    let lobby = lobby();
    let a = player(&lobby, "BoardSeeker", 1, 80);
    let b = player(&lobby, "BoardViewer", 1, 80);
    let far = player(&lobby, "BoardLow", 1, 20);
    let enemy = player(&lobby, "BoardEnemy", 2, 80);
    let mut h = lobby.social.lock().unwrap();
    let mut reg = vec![0x4f, 1, 5];
    reg.extend(b"hello");
    crate::party_board::process(&mut h, a.player_id, &reg);
    assert_eq!(h.queues[&a.player_id].last().unwrap()[..], [0x4f, 1, 1]);
    let mut seeking = vec![0x29];
    seeking.extend(a.player_id.to_le_bytes());
    seeking.extend([2, 2, 0, 0, 0]);
    assert!(h.queues[&b.player_id].contains(&seeking));
    crate::party_board::process(&mut h, a.player_id, &reg);
    assert_eq!(h.queues[&a.player_id].last().unwrap()[..], [0x4f, 1, 0]);
    for id in [far.player_id, enemy.player_id] {
        crate::party_board::process(&mut h, id, &reg);
    }
    assert_eq!(
        board_list(&mut h, b.player_id, [0, 0, 0]),
        ["BoardSeeker".to_string(), "BoardEnemy".to_string()],
        "test players share Moradon, where the nations may mix; the level-20 player is out of range"
    );
    assert!(board_list(&mut h, b.player_id, [3, 0, 0]).is_empty());
    assert!(board_list(&mut h, b.player_id, [0, 1, 0]).is_empty());
    assert!(board_list(&mut h, b.player_id, [0, 0, 1]).is_empty());
    assert_eq!(board_list(&mut h, b.player_id, [2, 0, 8]).len(), 2);
    crate::party_board::process(&mut h, a.player_id, &[0x4f, 2]);
    assert_eq!(
        board_list(&mut h, b.player_id, [0, 0, 0]),
        ["BoardEnemy".to_string()]
    );
    crate::party_board::process(&mut h, a.player_id, &reg);
    invite(&mut h, b.player_id, a.player_id);
    party::process(&mut h, a.player_id, &[0x2f, 2, 1]);
    assert!(!h.party_board.contains(a.player_id));
    crate::party_board::process(&mut h, a.player_id, &reg);
    assert_eq!(h.queues[&a.player_id].last().unwrap()[..], [0x4f, 1, 0]);
    let mut post = vec![0x4f, 4, 0, 0, 0, 0, 2, 0];
    post.extend(b"go");
    crate::party_board::process(&mut h, a.player_id, &post);
    assert_eq!(h.queues[&a.player_id].last().unwrap()[..], [0x4f, 4, 0]);
    crate::party_board::process(&mut h, b.player_id, &post);
    assert_eq!(h.queues[&b.player_id].last().unwrap()[..], [0x4f, 4, 1]);
    assert_eq!(
        board_list(&mut h, a.player_id, [3, 0, 0]),
        ["BoardViewer".to_string()]
    );
    let mut promote = vec![0x2f, 0x1c];
    promote.extend(a.player_id.to_le_bytes());
    party::process(&mut h, b.player_id, &promote);
    assert!(h.party_board.contains(a.player_id) && !h.party_board.contains(b.player_id));
    party::zone_leave(&mut h, a.player_id);
    assert!(!h.party_board.contains(a.player_id));
    crate::party_board::process(&mut h, far.player_id, &reg);
    h.disconnect(far.player_id);
    assert!(!h.party_board.contains(far.player_id));
}

#[test]
fn party_board_invitation_prompts_the_listed_player_and_forms_the_party_on_accept() {
    let lobby = lobby();
    let a = player(&lobby, "InviterBoard", 1, 80);
    let b = player(&lobby, "InviteeBoard", 1, 80);
    let mut h = lobby.social.lock().unwrap();
    let mut invite = vec![0x4f, 8];
    string(&mut invite, "InviteeBoard");
    crate::party_board::process(&mut h, a.player_id, &invite);
    let prompt = h.queues[&b.player_id]
        .iter()
        .find(|p| p[0] == 0x4f)
        .unwrap()
        .clone();
    assert_eq!(&prompt[..3], &[0x4f, 8, 1]);
    assert_eq!(prompt.len(), 3 + 2 + 12 + 1 + 2);
    let mut accept = vec![0x4f, 0x0a];
    string(&mut accept, "InviterBoard");
    crate::party_board::process(&mut h, b.player_id, &accept);
    assert_eq!(h.group(a.player_id), [a.player_id, b.player_id]);
}

#[test]
fn party_members_see_poison_and_curse_status_changes() {
    let lobby = lobby();
    let a = player(&lobby, "StatusLeader", 1, 80);
    let b = player(&lobby, "StatusMember", 1, 80);
    let mut h = lobby.social.lock().unwrap();
    invite(&mut h, a.player_id, b.player_id);
    party::process(&mut h, b.player_id, &[0x2f, 2, 1]);
    h.queues.clear();
    let mut poisoned = b.clone();
    assert!(
        poisoned
            .skills
            .track_periodic_damage(
                2,
                crate::skills::Periodic {
                    amount: -5,
                    next: u64::MAX,
                    until: u64::MAX,
                },
            )
            .is_some()
    );
    h.synchronize("StatusMember", &poisoned);
    let mut expected = vec![0x2f, 9];
    expected.extend(b.player_id.to_le_bytes());
    expected.extend([1, 1]);
    assert!(h.queues[&a.player_id].contains(&expected));
}

#[test]
fn range_check_is_two_dimensional_like_1453_and_never_crosses_zones() {
    let a = Position {
        zone: 21,
        x: 1000,
        z: 1000,
        y: 0,
    };
    // 10 m in x (decimetre units), huge height difference: height is ignored.
    let high = Position {
        x: 1100,
        y: 3000,
        ..a
    };
    assert!(near(a, high, 10));
    assert!(!near(a, high, 9));
    let other_zone = Position { zone: 22, ..a };
    assert!(!near(a, other_zone, 100));
}

#[test]
fn standing_emotes_reach_sender_and_visible_observers_only() {
    let lobby = lobby();
    let mut a = player(&lobby, "EmoteActor", 1, 80);
    let b = player(&lobby, "EmoteObserver", 1, 80);
    let mut other_zone = player(&lobby, "EmoteZone", 1, 80);
    other_zone.position.zone = 2;
    synchronize(&lobby, "EmoteZone", &mut other_zone);
    let mut far = player(&lobby, "EmoteFar", 1, 80);
    far.position.x += 5000;
    synchronize(&lobby, "EmoteFar", &mut far);
    let mut gm = player(&lobby, "EmoteGM", 1, 80);
    gm.is_admin = true;
    synchronize(&lobby, "EmoteGM", &mut gm);
    let request = |state: u16| [&[0x29u8, 4][..], &state.to_le_bytes()].concat();
    let expected = |id: u16, state: u32| {
        [&[0x29u8][..], &id.to_le_bytes(), &[4], &state.to_le_bytes()].concat()
    };
    let t0 = std::time::Instant::now();
    let gap = std::time::Duration::from_millis(600);
    lobby.social.lock().unwrap().queues.clear();
    for (i, state) in [1u16, 2, 3, 11, 12, 13, 14, 15].into_iter().enumerate() {
        assert!(emote(&lobby, &mut a, &request(state), t0 + gap * i as u32));
        let mut hub = lobby.social.lock().unwrap();
        let want = expected(a.player_id, state.into());
        for id in [a.player_id, b.player_id] {
            let q = hub.take_queue(id);
            assert_eq!(q.iter().filter(|p| **p == want).count(), 1, "state {state}");
        }
        for id in [other_zone.player_id, far.player_id] {
            assert!(hub.take_queue(id).iter().all(|p| p.first() != Some(&0x29)));
        }
    }
    // A hidden GM's emote reaches only the GM; a normal observer sees nothing.
    lobby.social.lock().unwrap().queues.clear();
    assert!(emote(&lobby, &mut gm, &request(1), t0));
    let mut hub = lobby.social.lock().unwrap();
    assert_eq!(
        hub.take_queue(gm.player_id)
            .iter()
            .filter(|p| p.first() == Some(&0x29))
            .count(),
        1
    );
    assert!(hub.take_queue(b.player_id).is_empty());
}

#[test]
fn standing_emotes_are_validated_and_throttled() {
    let lobby = lobby();
    let mut a = player(&lobby, "EmoteGate", 1, 80);
    let b = player(&lobby, "EmoteGateView", 1, 80);
    let request = |state: u16| [&[0x29u8, 4][..], &state.to_le_bytes()].concat();
    let t0 = std::time::Instant::now();
    let later = |n: u64| t0 + std::time::Duration::from_secs(n);
    lobby.social.lock().unwrap().queues.clear();
    let mut n = 0;
    let mut tries = |a: &mut Session, payload: &[u8]| {
        n += 1;
        emote(&lobby, a, payload, later(n))
    };
    for bad in [0u16, 4, 5, 10, 16, 0x0101, 0x0B0B, 0x8001] {
        assert!(!tries(&mut a, &request(bad)), "state {bad}");
    }
    assert!(!tries(&mut a, &[0x29, 4, 1]));
    assert!(!tries(&mut a, &[0x29, 4, 1, 0, 0]));
    for ty in [0u8, 1, 2, 3, 5, 7] {
        assert!(!tries(&mut a, &[0x29, ty, 1, 0]));
    }
    a.sitting = true;
    assert!(!tries(&mut a, &request(1)));
    a.sitting = false;
    a.zone_loading = true;
    assert!(!tries(&mut a, &request(1)));
    a.zone_loading = false;
    a.entered = false;
    assert!(!tries(&mut a, &request(1)));
    a.entered = true;
    a.skills.hp = 0;
    assert!(!tries(&mut a, &request(1)));
    a.skills.hp = 100;
    assert!(
        lobby
            .social
            .lock()
            .unwrap()
            .take_queue(b.player_id)
            .is_empty()
    );
    assert!(tries(&mut a, &request(2)));
    // Within 500 ms the extra emote is dropped; afterwards it relays again.
    assert!(!emote(
        &lobby,
        &mut a,
        &request(3),
        later(n) + std::time::Duration::from_millis(100)
    ));
    assert!(emote(&lobby, &mut a, &request(3), later(n + 1)));
    let q = lobby.social.lock().unwrap().take_queue(b.player_id);
    assert_eq!(q.len(), 2);
}

#[tokio::test]
async fn emote_packet_leaves_sit_and_stand_working() {
    let lobby = lobby();
    let a = player(&lobby, "EmoteSit", 1, 80);
    let b = player(&lobby, "EmoteSitView", 1, 80);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let id = a.player_id;
    let mut session = Some(a);
    lobby.social.lock().unwrap().queues.clear();
    let send = |p: &[u8]| p.to_vec();
    for (payload, sitting) in [
        (send(&[0x29, 1, 2, 0]), true),
        (send(&[0x29, 4, 1, 0]), true),
        (send(&[0x29, 1, 1, 0]), false),
        (send(&[0x29, 4, 11, 0]), false),
    ] {
        crate::handle_game_payload(
            &mut socket,
            peer,
            &payload,
            &lobby,
            Some("EmoteSit"),
            &mut session,
        )
        .await;
        assert_eq!(session.as_ref().unwrap().sitting, sitting);
    }
    let mut hub = lobby.social.lock().unwrap();
    // Only the standing emote relays; the one while sitting is refused.
    let want = [&[0x29u8][..], &id.to_le_bytes(), &[4, 11, 0, 0, 0]].concat();
    let relayed: Vec<_> = hub
        .take_queue(b.player_id)
        .into_iter()
        .filter(|p| p.first() == Some(&0x29))
        .collect();
    assert_eq!(relayed, vec![want]);
}
