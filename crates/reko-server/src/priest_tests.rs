use crate::{
    combat, lobby::Lobby, magic, monsters, skills, starter, utility, world_entry::Session,
};
use rusqlite::Connection;
use std::{path::Path, sync::Arc};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn priest_healing_buffs_cures_attacks_and_npc_curses() {
    let game = reko_common::game_dir();
    let rules = Path::new("../../logs/reference-coefficients.csv");
    if !game.join("Data/Skill_Magic_Main_us.tbl").exists() || !rules.exists() {
        return;
    }
    let mut lobby = Lobby::new(
        Connection::open_in_memory().unwrap(),
        crate::characters::CreationRules::load(&game).unwrap(),
        crate::world_entry::Bootstrap { next_level_exp: 50 },
    )
    .unwrap();
    lobby.skills = Some(skills::Catalog::load(&game).unwrap());
    lobby.combat = Some(combat::Catalog::load(&game, rules).unwrap());
    lobby.monsters = Some(Arc::new(monsters::World::load(&game).unwrap()));
    let c = crate::characters::Character {
        slot: 0,
        name: "PriestTest".into(),
        race: 4,
        class: 112,
        face: 0,
        hair: 0,
        stats: [150, 150, 60, 200, 50],
    };
    {
        let db = lobby.db.lock().unwrap();
        crate::characters::ensure_account(&db, "priest").unwrap();
        crate::characters::set_nation(&db, "priest", 1).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES ('priest',0,'PriestTest',4,112,0,0,?1)",
            [c.stats.as_slice()],
        )
        .unwrap();
        db.execute("INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('priest',0,6,190250001,5000),('priest',0,8,170150001,5000)",[]).unwrap();
        db.execute("INSERT INTO character_privileges VALUES ('priest',0,1)", [])
            .unwrap();
        db.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('priest',0,0,379066000,1,1),('priest',0,1,379062000,1,5)",[]).unwrap();
        for q in [54, 518, 519, 520, 521, 522, 523] {
            db.execute("INSERT INTO character_quests VALUES ('priest',0,?1,2)", [q])
                .unwrap();
        }
    }
    let mut s = Session::new(c).unwrap();
    s.entered = true;
    s.position.x = 3250;
    s.position.z = 4000;
    s.progress.level = 80;
    s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    s.equipment = starter::equipment(&lobby.db.lock().unwrap(), "priest", 0).unwrap();
    crate::durability::refresh(
        &mut s,
        lobby.combat.as_ref().unwrap(),
        lobby.skills.as_ref(),
    );
    s.skills.set_limits(s.combat.hp, s.combat.mp);
    skills::save(&lobby.db.lock().unwrap(), "priest", 0, &s.skills).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut sock, peer) = listener.accept().await.unwrap();
    let player = s.player_id;
    let packet = |id, target, phase| {
        let mut p = skills::effect(id, player);
        p[1] = phase;
        p[8..10].copy_from_slice(&u16::to_le_bytes(target));
        if target == u16::MAX {
            p[10..12].copy_from_slice(&326u16.to_le_bytes());
            p[14..16].copy_from_slice(&402u16.to_le_bytes());
        }
        p
    };
    utility::training_command(&mut sock, peer, &lobby, "priest", &mut s, b"hurt 1000").await;
    let hp = s.skills.hp;
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112518, player, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(s.skills.hp, hp + 360);
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112539, player, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(s.skills.periodic[&112539].amount, 100);
    let hp = s.skills.hp;
    s.next_regen = u64::MAX;
    super::tick_character(
        &mut sock,
        peer,
        &lobby,
        "priest",
        &mut s,
        skills::now_ms() + 2001,
    )
    .await;
    assert_eq!(s.skills.hp, hp + 100);
    let maximum = s.skills.max_hp;
    let current = s.skills.hp;
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112657, player, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(s.skills.max_hp, maximum + 1500);
    assert_eq!(s.skills.hp, current + 1500);
    magic::handle(
        &mut sock,
        peer,
        &packet(112657, player, 6),
        &lobby,
        Some("priest"),
        Some(&mut s),
    )
    .await;
    assert_eq!(s.skills.max_hp, maximum);
    let defence = s.combat.defence;
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112660, player, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(s.combat.defence, defence + 300);
    let world = lobby.monsters.as_ref().unwrap();
    assert_eq!(world.target_attributes(10002).1, 500);
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112703, 10002, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(world.target_attributes(10002).1, 375);
    // Confusion, Slow and Massive become expiring NPC modifiers.
    for id in [112715, 112724, 112760] {
        for stage in [1, 3] {
            magic::handle(
                &mut sock,
                peer,
                &packet(id, 10002, stage),
                &lobby,
                Some("priest"),
                Some(&mut s),
            )
            .await;
        }
    }
    assert_eq!(
        world.curse_state(10002),
        vec![(2, 75), (4, 80), (5, 70), (7, 100)]
    );
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112757, u16::MAX, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(world.target_attributes(10001).1, 168);
    assert_eq!(world.target_attributes(10002).1, 350);
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112745, 10002, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(world.target_attributes(10002).0, 20000);
    world.tick(skills::now_ms() + 150001);
    assert_eq!(world.target_attributes(10002), (25000, 500));
    magic::handle(
        &mut sock,
        peer,
        &packet(112802, 10000, 3),
        &lobby,
        Some("priest"),
        Some(&mut s),
    )
    .await;
    let bag = starter::inventory(&lobby.db.lock().unwrap(), "priest", 0).unwrap();
    assert_eq!((bag[0].id, bag[1].count), (379066000, 4));
    let health = || {
        let p = world.health(10000, 21).unwrap();
        u32::from_le_bytes(p[8..12].try_into().unwrap())
    };
    let hp = health();
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112002, 10000, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert!(health() < hp);
    s.skills.periodic.insert(
        999,
        skills::Periodic {
            amount: -25,
            next: skills::now_ms() + 2000,
            until: skills::now_ms() + 20000,
        },
    );
    skills::save(&lobby.db.lock().unwrap(), "priest", 0, &s.skills).unwrap();
    for stage in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(112535, player, stage),
            &lobby,
            Some("priest"),
            Some(&mut s),
        )
        .await;
    }
    assert!(!s.skills.periodic.contains_key(&999));
    assert!(s.skills.periodic.contains_key(&112539));
}

fn spawn_enemy(lobby: &Lobby, name: &str, zone: u8, x: u16, z: u16) -> Session {
    let c = crate::characters::Character {
        slot: 0,
        name: name.into(),
        race: 11,
        class: 206,
        face: 0,
        hair: 0,
        stats: [80, 80, 80, 80, 80],
    };
    {
        let db = lobby.db.lock().unwrap();
        crate::characters::ensure_account(&db, name).unwrap();
        crate::characters::set_nation(&db, name, 2).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES (?1,0,?1,11,206,0,0,?2)",
            rusqlite::params![name, c.stats.as_slice()],
        )
        .unwrap();
    }
    let mut s = Session::new(c).unwrap();
    s.entered = true;
    s.position = crate::movement::Position { zone, x, z, y: 0 };
    s.progress.level = 80;
    s.combat.defence = 400;
    s.combat.attack = 1000;
    s.combat.delay_ms = 1000;
    s.skills.set_limits(5000, 2000);
    s.skills.hp = 5000;
    s.skills.max_hp = 5000;
    skills::save(&lobby.db.lock().unwrap(), name, 0, &s.skills).unwrap();
    crate::social::synchronize(lobby, name, &mut s);
    s
}

#[tokio::test]
async fn priest_curses_hit_enemy_players_and_elysian_web_covers_allies() {
    let game = reko_common::game_dir();
    let rules = Path::new("../../logs/reference-coefficients.csv");
    if !game.join("Data/Skill_Magic_Main_us.tbl").exists() || !rules.exists() {
        return;
    }
    let mut lobby = Lobby::new(
        Connection::open_in_memory().unwrap(),
        crate::characters::CreationRules::load(&game).unwrap(),
        crate::world_entry::Bootstrap { next_level_exp: 50 },
    )
    .unwrap();
    lobby.skills = Some(skills::Catalog::load(&game).unwrap());
    lobby.combat = Some(combat::Catalog::load(&game, rules).unwrap());
    let c = crate::characters::Character {
        slot: 0,
        name: "PriestPvp".into(),
        race: 4,
        class: 112,
        face: 0,
        hair: 0,
        stats: [150, 150, 60, 200, 50],
    };
    {
        let db = lobby.db.lock().unwrap();
        crate::characters::ensure_account(&db, "priest").unwrap();
        crate::characters::set_nation(&db, "priest", 1).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES ('priest',0,'PriestPvp',4,112,0,0,?1)",
            [c.stats.as_slice()],
        )
        .unwrap();
        db.execute("INSERT INTO character_privileges VALUES ('priest',0,1)", [])
            .unwrap();
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('priest',0,0,379062000,1,5)",
            [],
        )
        .unwrap();
        for q in [54, 518, 519, 520, 521, 522, 523] {
            db.execute("INSERT INTO character_quests VALUES ('priest',0,?1,2)", [q])
                .unwrap();
        }
    }
    let mut s = Session::new(c).unwrap();
    s.entered = true;
    s.position = crate::movement::Position {
        zone: 71,
        x: 1000,
        z: 1000,
        y: 0,
    };
    s.progress.level = 80;
    s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    s.skills.set_limits(5000, 20000);
    s.skills.mana = 20000;
    skills::save(&lobby.db.lock().unwrap(), "priest", 0, &s.skills).unwrap();
    crate::social::synchronize(&lobby, "priest", &mut s);
    let victim = spawn_enemy(&lobby, "victim", 71, 1010, 1000);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut sock, peer) = listener.accept().await.unwrap();
    let player = s.player_id;
    let packet = |id, target, phase| {
        let mut p = skills::effect(id, player);
        p[1] = phase;
        p[8..10].copy_from_slice(&u16::to_le_bytes(target));
        p
    };
    let combat_of = |id: u16| lobby.social.lock().unwrap().players[&id].s.clone();
    let base = combat_of(victim.player_id);
    let cast = |id: u32, target: u16| (packet(id, target, 1), packet(id, target, 3));
    macro_rules! cast {
        ($id:expr, $target:expr) => {{
            s.skills.mana = 20000;
            let (a, b) = cast($id, $target);
            for p in [a, b] {
                magic::handle(&mut sock, peer, &p, &lobby, Some("priest"), Some(&mut s)).await;
            }
        }};
    }
    // Malice (AC), Confusion (stat), Slow (attack speed), Massive (attack),
    // Parasite (max HP): each is a real, expiring player debuff.
    cast!(112703, victim.player_id);
    let v = combat_of(victim.player_id);
    assert!(v.skills.buffs.contains_key(&2));
    assert!(v.combat.defence < base.combat.defence);
    cast!(112715, victim.player_id);
    let v = combat_of(victim.player_id);
    assert_eq!(v.skills.buffs[&7].skill, 112715);
    cast!(112724, victim.player_id);
    let v = combat_of(victim.player_id);
    assert!(v.combat.delay_ms > base.combat.delay_ms);
    cast!(112760, victim.player_id);
    let slowed = combat_of(victim.player_id);
    assert!(slowed.combat.attack < base.combat.attack);
    cast!(112745, victim.player_id);
    let parasite = combat_of(victim.player_id);
    assert!(parasite.skills.max_hp < base.skills.max_hp);
    for category in [1u8, 2, 4, 5, 7] {
        let buff = parasite.skills.buffs[&category];
        assert!(buff.until > skills::now_ms());
    }
    // Elysian Web is an area friendly buff: the caster gets the 70% magic share.
    cast!(112825, player);
    assert_eq!(
        utility::magic_received_percent(&s.skills, lobby.skills.as_ref()),
        70
    );
    // Death/respawn style cleanup removes the temporary curses.
    let mut cleared = parasite.skills.clone();
    crate::travel::clear_zone_effects(&mut cleared, lobby.skills.as_ref());
    assert!(
        ![1u8, 2, 4, 5, 7]
            .iter()
            .any(|c| cleared.buffs.contains_key(c))
    );
    // Counter Curse blocks later curses.
    {
        let db = lobby.db.lock().unwrap();
        let mut state = skills::load(&db, "victim", 0).unwrap();
        state.buffs.clear();
        state.buffs.insert(
            29,
            skills::Buff {
                skill: 112676,
                until: skills::now_ms() + 10_000,
            },
        );
        skills::save(&db, "victim", 0, &state).unwrap();
        let mut hub = lobby.social.lock().unwrap();
        hub.players.get_mut(&victim.player_id).unwrap().s.skills = state;
    }
    cast!(112703, victim.player_id);
    assert!(!combat_of(victim.player_id).skills.buffs.contains_key(&2));
    // A same-nation or non-PvP target is refused.
    s.position.zone = 21;
    crate::social::synchronize(&lobby, "priest", &mut s);
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.players.get_mut(&player).unwrap().s.position.zone = 21;
    }
    cast!(112715, victim.player_id);
    assert!(!combat_of(victim.player_id).skills.buffs.contains_key(&7));
}

#[tokio::test]
async fn elysian_web_reduces_magic_damage_received() {
    let game = reko_common::game_dir();
    if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
        return;
    }
    let catalog = skills::Catalog::load(&game).unwrap();
    let mut state = skills::State::default();
    assert_eq!(utility::magic_received_percent(&state, Some(&catalog)), 100);
    state.buffs.insert(
        27,
        skills::Buff {
            skill: 112825,
            until: skills::now_ms() + 20_000,
        },
    );
    assert_eq!(utility::magic_received_percent(&state, Some(&catalog)), 70);
    state.buffs.get_mut(&27).unwrap().until = 1;
    assert_eq!(utility::magic_received_percent(&state, Some(&catalog)), 100);
}
