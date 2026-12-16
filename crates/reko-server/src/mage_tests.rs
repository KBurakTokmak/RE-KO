use crate::{combat, lobby::Lobby, magic, monsters, skills, starter, world_entry::Session};
use rusqlite::Connection;
use std::{path::Path, sync::Arc};
use tokio::net::{TcpListener, TcpStream};

#[tokio::test]
async fn mage_projectiles_areas_dots_staff_buffs_and_payment_are_authoritative() {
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
    let character = crate::characters::Character {
        slot: 0,
        name: "MageTest".into(),
        race: 3,
        class: 110,
        face: 0,
        hair: 0,
        stats: [50, 60, 60, 70, 255],
    };
    {
        let db = lobby.db.lock().unwrap();
        crate::characters::ensure_account(&db, "mage").unwrap();
        crate::characters::set_nation(&db, "mage", 1).unwrap();
        db.execute(
            "INSERT INTO lobby_characters VALUES ('mage',0,'MageTest',3,110,0,0,?1)",
            [character.stats.as_slice()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('mage',0,6,180110001,4000)",
            [],
        )
        .unwrap();
    }
    let mut session = Session::new(character).unwrap();
    session.entered = true;
    session.position.x = 3250;
    session.position.z = 4000;
    session.progress.level = 80;
    session.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    session.equipment = starter::equipment(&lobby.db.lock().unwrap(), "mage", 0).unwrap();
    crate::durability::refresh(
        &mut session,
        lobby.combat.as_ref().unwrap(),
        lobby.skills.as_ref(),
    );
    session.skills.set_limits(5000, 10000);
    skills::save(&lobby.db.lock().unwrap(), "mage", 0, &session.skills).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut sock, peer) = listener.accept().await.unwrap();
    let player = session.player_id;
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
    let hp = |id| {
        let p = lobby.monsters.as_ref().unwrap().health(id, 21).unwrap();
        u32::from_le_bytes(p[8..12].try_into().unwrap())
    };
    for phase in [1, 2] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110515, 10000, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    assert_eq!(session.skills.mana, 9950);
    assert_eq!(hp(10000), 25000);
    session.position.x = 5000;
    session.pending_cast = None;
    magic::handle(
        &mut sock,
        peer,
        &packet(110515, 10000, 3),
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert!(hp(10000) < 25000);
    assert_eq!(session.skills.mana, 9950);
    let after = hp(10000);
    // Owner rule: a staff skill wears the staff once per cast.
    let wear = |damage: u32| (f64::from(damage) / 10.0).sqrt() as u16;
    let worn = 4000 - wear(25000 - after);
    assert!(worn < 4000);
    assert_eq!(session.equipment[6].durability, worn);
    magic::handle(
        &mut sock,
        peer,
        &packet(110515, 10000, 3),
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert_eq!(hp(10000), after);
    assert_eq!(session.equipment[6].durability, worn);
    session.position.x = 3250;
    for phase in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110545, u16::MAX, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    assert_eq!(session.skills.mana, 9750);
    assert!(hp(10001) < 25000 && hp(10002) < 25000);
    // The nova hits several monsters but wears the staff once, by its
    // strongest hit.
    let hits = [after - hp(10000), 25000 - hp(10001), 25000 - hp(10002)];
    let strongest = hits.into_iter().max().unwrap();
    assert_eq!(session.equipment[6].durability, worn - wear(strongest));
    for phase in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110509, 10000, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    let before_tick = hp(10000);
    lobby
        .monsters
        .as_ref()
        .unwrap()
        .tick(skills::now_ms() + 2001);
    assert!(hp(10000) < before_tick);
    magic::handle(
        &mut sock,
        peer,
        &packet(110542, 10000, 3),
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    // Fire Blade (a physical staff skill) wears the staff too.
    assert!(session.equipment[6].durability < worn - wear(strongest));
    assert_eq!(
        starter::equipment(&lobby.db.lock().unwrap(), "mage", 0).unwrap(),
        session.equipment
    );
    for phase in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110548, player, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    assert_eq!(
        session.combat.resistance[0],
        session.base_combat.resistance[0] + 80
    );
    magic::handle(
        &mut sock,
        peer,
        &packet(110820, player, 3),
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert!(session.skills.buffs.contains_key(&23));
    magic::handle(
        &mut sock,
        peer,
        &packet(110001, 10000, 2),
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert!(!session.skills.buffs.contains_key(&23));
    assert!(session.magic_projectiles.contains_key(&110001));
    let mana = session.skills.mana;
    for phase in [1, 3] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110535, 10000, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    assert_eq!(
        session.skills.mana, mana,
        "missing reagent must roll back mana and cooldown"
    );
    assert!(!session.skills.cooldowns.contains_key(&110535));
    assert_eq!(
        skills::load(&lobby.db.lock().unwrap(), "mage", 0)
            .unwrap()
            .mana,
        mana
    );
    let mut invalid = packet(110533, u16::MAX, 1);
    invalid[10..12].copy_from_slice(&1000u16.to_le_bytes());
    magic::handle(
        &mut sock,
        peer,
        &invalid,
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    invalid[1] = 3;
    magic::handle(
        &mut sock,
        peer,
        &invalid,
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert_eq!(
        session.skills.mana, mana,
        "distant area must not charge mana"
    );
    for phase in [1, 2] {
        magic::handle(
            &mut sock,
            peer,
            &packet(110533, u16::MAX, phase),
            &lobby,
            Some("mage"),
            Some(&mut session),
        )
        .await;
    }
    let before = hp(10001);
    session.position.x = 5000;
    let mut impact = packet(110533, u16::MAX, 3);
    impact[10..12].copy_from_slice(&1000u16.to_le_bytes());
    magic::handle(
        &mut sock,
        peer,
        &impact,
        &lobby,
        Some("mage"),
        Some(&mut session),
    )
    .await;
    assert!(
        hp(10001) < before,
        "paid area projectile uses its original ground target after movement"
    );
    assert_eq!(session.skills.mana, mana - 150);

    // Native casts can precede a queued movement forecast and its stop correction.
    session.position.x = 3225;
    session.position.z = 3946;
    session.skills.mana = 1000;
    session.skills.hp = 1000;
    {
        let db = lobby.db.lock().unwrap();
        skills::save(&db, "mage", 0, &session.skills).unwrap();
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('mage',0,20,389020000,1,2)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('mage',0,21,389014000,1,1)",
            [],
        )
        .unwrap();
        session.inventory = starter::inventory(&db, "mage", 0).unwrap();
    }
    let mut world = Some(session);
    let account = Some("mage");
    for (id, expected_mana, expected_hp) in [(490020, 2920, 1000), (490014, 2920, 1720)] {
        super::handle_game_payload(
            &mut sock,
            peer,
            &packet(id, player, 3),
            &lobby,
            account,
            &mut world,
        )
        .await;
        let s = world.as_ref().unwrap();
        assert_eq!((s.skills.mana, s.skills.hp), (expected_mana, expected_hp));
    }
    assert_eq!(world.as_ref().unwrap().inventory[20].count, 1);
    assert_eq!(world.as_ref().unwrap().inventory[21].id, 0);
    super::handle_game_payload(
        &mut sock,
        peer,
        &packet(110560, u16::MAX, 1),
        &lobby,
        account,
        &mut world,
    )
    .await;
    for movement in [
        [0x06, 0xa4, 0x0c, 0xac, 0x0f, 0x86, 0, 0x2d, 0, 3],
        [0x06, 0x99, 0x0c, 0x6a, 0x0f, 0x86, 0, 0, 0, 0],
    ] {
        super::handle_game_payload(&mut sock, peer, &movement, &lobby, account, &mut world).await;
    }
    assert!(world.as_ref().unwrap().pending_cast.is_some());
    let before = hp(10001);
    super::handle_game_payload(
        &mut sock,
        peer,
        &packet(110560, u16::MAX, 3),
        &lobby,
        account,
        &mut world,
    )
    .await;
    assert_eq!(world.as_ref().unwrap().skills.mana, 2520);
    assert!(hp(10001) < before);
    for phase in [1, 4, 3] {
        super::handle_game_payload(
            &mut sock,
            peer,
            &packet(110545, if phase == 4 { player } else { u16::MAX }, phase),
            &lobby,
            account,
            &mut world,
        )
        .await;
    }
    assert_eq!(
        world.as_ref().unwrap().skills.mana,
        2520,
        "explicit cast cancellation still blocks completion"
    );
}

#[tokio::test]
async fn fire_spear_and_ignition_overlap_in_either_impact_order_without_shared_damage_lock() {
    for spear_first in [true, false] {
        let Some((mut lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let game = reko_common::game_dir();
        lobby.skills = Some(skills::Catalog::load(&game).unwrap());
        lobby.monsters = Some(Arc::new(monsters::World::load(&game).unwrap()));
        s.character.class = 110;
        s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
        s.skills.set_limits(5000, 10000);
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        let player = s.player_id;
        let packet = |id, phase| {
            let mut p = skills::effect(id, player);
            p[1] = phase;
            p[8..10].copy_from_slice(&10000u16.to_le_bytes());
            p
        };
        let hp = || {
            let p = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
            u32::from_le_bytes(p[8..12].try_into().unwrap())
        };
        let spells = &lobby.skills.as_ref().unwrap().spells;
        assert!(spells[&110527].name.eq_ignore_ascii_case("Fire Spear"));
        assert_eq!(spells[&110518].name, "Ignition");
        let mana = 10000 - spells[&110527].mana - spells[&110518].mana;
        for phase in [1, 2] {
            magic::handle(
                &mut socket,
                peer,
                &packet(110527, phase),
                &lobby,
                Some("test"),
                Some(&mut s),
            )
            .await;
        }
        assert!(s.magic_projectiles.contains_key(&110527));
        let launch_mana = s.skills.mana;
        magic::handle(
            &mut socket,
            peer,
            &packet(110518, 1),
            &lobby,
            Some("test"),
            Some(&mut s),
        )
        .await;
        let initial_hp = hp();
        if spear_first {
            for phase in [3, 4] {
                magic::handle(
                    &mut socket,
                    peer,
                    &packet(110527, phase),
                    &lobby,
                    Some("test"),
                    Some(&mut s),
                )
                .await;
            }
            assert!(hp() < initial_hp);
            assert_eq!(
                s.skills.mana, launch_mana,
                "paid projectile impact cannot charge again"
            );
            assert!(
                s.pending_cast
                    .as_ref()
                    .is_some_and(|c| c.matches(110518, 10000, skills::now_ms())),
                "older impact/cleanup must preserve Ignition cast"
            );
        }
        let before = hp();
        magic::handle(
            &mut socket,
            peer,
            &packet(110518, 3),
            &lobby,
            Some("test"),
            Some(&mut s),
        )
        .await;
        assert!(
            hp() < before,
            "Ignition deals damage even with Fire Spear still travelling"
        );
        assert_eq!(s.skills.mana, mana);
        assert!(s.pending_cast.is_none());
        if !spear_first {
            assert!(
                s.magic_projectiles.contains_key(&110527),
                "Ignition must not consume the other projectile"
            );
            let before = hp();
            magic::handle(
                &mut socket,
                peer,
                &packet(110527, 3),
                &lobby,
                Some("test"),
                Some(&mut s),
            )
            .await;
            assert!(hp() < before);
            assert_eq!(s.skills.mana, mana);
        }
        assert!(!s.magic_projectiles.contains_key(&110527));
        let before = hp();
        for id in [110527, 110518] {
            magic::handle(
                &mut socket,
                peer,
                &packet(id, 3),
                &lobby,
                Some("test"),
                Some(&mut s),
            )
            .await;
        }
        assert_eq!(hp(), before, "duplicate impact packets cannot damage again");
        assert_eq!(s.skills.mana, mana);
        let persisted = skills::load(&lobby.db.lock().unwrap(), "test", 0).unwrap();
        assert_eq!(persisted.mana, mana);
        assert!(
            persisted.cooldowns.contains_key(&110527) && persisted.cooldowns.contains_key(&110518)
        );
    }
}

/// Fire Burst stage packet at the ground `at` (the caster stands next to the
/// fixture monster 10000), with the native launch counter (offset 16, or 18
/// after the `-101` code of the end stage).
fn burst(player: u16, phase: u8, at: (u16, u16), counter: u16) -> Vec<u8> {
    let mut p = skills::effect(110533, player);
    p[1] = phase;
    p[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    p[10..12].copy_from_slice(&((at.0 / 10) as i16).to_le_bytes());
    p[12..14].copy_from_slice(&0i16.to_le_bytes());
    p[14..16].copy_from_slice(&((at.1 / 10) as i16).to_le_bytes());
    if phase == 4 {
        p[16..18].copy_from_slice(&(-101i16).to_le_bytes());
        p[18..20].copy_from_slice(&counter.to_le_bytes());
    } else if phase != 1 {
        p[16..18].copy_from_slice(&counter.to_le_bytes());
    }
    p
}

async fn burst_world() -> Option<(Lobby, Session, (u16, u16))> {
    let (mut lobby, mut s) = crate::world_service_tests::setup()?;
    let game = reko_common::game_dir();
    lobby.skills = Some(skills::Catalog::load(&game).ok()?);
    lobby.monsters = Some(Arc::new(monsters::World::load(&game).ok()?));
    let spell = &lobby.skills.as_ref()?.spells[&110533];
    assert!(spell.name.eq_ignore_ascii_case("Fire Burst"));
    assert_eq!(spell.cooldown_ms, 0, "1453 Burst has no recast time");
    s.character.class = 110;
    s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    s.skills.set_limits(5000, 10000);
    skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
    let at = (s.position.x, s.position.z);
    Some((lobby, s, at))
}

#[tokio::test]
async fn a_burst_chain_lands_every_cast_when_the_last_end_stage_arrives_after_the_next_cast() {
    let Some((lobby, mut s, at)) = burst_world().await else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let player = s.player_id;
    let hp = || {
        let p = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
        u32::from_le_bytes(p[8..12].try_into().unwrap())
    };
    let cost = lobby.skills.as_ref().unwrap().spells[&110533].mana;
    let start_mana = s.skills.mana;
    // The captured order: cast 1 launches, cast 2 starts, cast 1 lands and
    // ends, then cast 2 launches and lands.
    for (phase, counter) in [(1, 0), (2, 0), (1, 0), (3, 0), (4, 0), (2, 1)] {
        let before = hp();
        magic::handle(
            &mut socket,
            peer,
            &burst(player, phase, at, counter),
            &lobby,
            Some("test"),
            Some(&mut s),
        )
        .await;
        if phase == 3 {
            assert!(hp() < before, "the first Burst hits");
        }
    }
    assert!(
        s.magic_projectiles.contains_key(&110533),
        "the second Burst launched although the first one's end stage came after its cast"
    );
    let before = hp();
    magic::handle(
        &mut socket,
        peer,
        &burst(player, 3, at, 1),
        &lobby,
        Some("test"),
        Some(&mut s),
    )
    .await;
    assert!(hp() < before, "the second Burst hits");
    assert_eq!(
        s.skills.mana,
        start_mana - 2 * cost,
        "each launch is paid once"
    );
    let before = hp();
    magic::handle(
        &mut socket,
        peer,
        &burst(player, 3, at, 1),
        &lobby,
        Some("test"),
        Some(&mut s),
    )
    .await;
    assert_eq!(hp(), before, "a replayed impact cannot hit again");
}

#[tokio::test]
async fn two_bursts_can_fly_at_once_and_each_lands_once() {
    let Some((lobby, mut s, at)) = burst_world().await else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    let player = s.player_id;
    let hp = || {
        let p = lobby.monsters.as_ref().unwrap().health(10000, 21).unwrap();
        u32::from_le_bytes(p[8..12].try_into().unwrap())
    };
    for (phase, counter) in [(1, 0), (2, 0), (1, 0), (2, 1)] {
        magic::handle(
            &mut socket,
            peer,
            &burst(player, phase, at, counter),
            &lobby,
            Some("test"),
            Some(&mut s),
        )
        .await;
    }
    assert_eq!(
        s.magic_projectiles[&110533].len(),
        2,
        "both Bursts are in flight"
    );
    let mut hits = 0;
    for counter in [0, 1, 1] {
        let before = hp();
        magic::handle(
            &mut socket,
            peer,
            &burst(player, 3, at, counter),
            &lobby,
            Some("test"),
            Some(&mut s),
        )
        .await;
        hits += usize::from(hp() < before);
    }
    assert_eq!(
        hits, 2,
        "two launches land twice, a third impact does nothing"
    );
    assert!(!s.magic_projectiles.contains_key(&110533));
    // A late end stage of an older launch (-101) keeps the next cast; a
    // cancellation (-100) ends it.
    magic::handle(
        &mut socket,
        peer,
        &burst(player, 1, at, 0),
        &lobby,
        Some("test"),
        Some(&mut s),
    )
    .await;
    for (code, pending) in [(-101i16, true), (-100, false)] {
        let mut end = burst(player, 4, at, 0);
        end[16..18].copy_from_slice(&code.to_le_bytes());
        magic::handle(&mut socket, peer, &end, &lobby, Some("test"), Some(&mut s)).await;
        assert_eq!(s.pending_cast.is_some(), pending, "end code {code}");
    }
}
