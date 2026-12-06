use super::*;
use crate::{movement::Position, progress, quest_rewards};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
};

#[test]
fn loss_rules_follow_known_1453_killers_and_zones() {
    let monster = Killer::Monster { patrol: false };
    let patrol = Killer::Monster { patrol: true };
    // Monsters take 5%, patrol guards and the enemy homeland 1%.
    assert_eq!(amount(30, 2000, 21, 1, monster), 100);
    assert_eq!(amount(30, 2000, 21, 1, patrol), 20);
    assert_eq!(amount(30, 2000, 2, 1, monster), 20);
    assert_eq!(amount(30, 2000, 1, 1, monster), 100);
    // Players take only 1% in the enemy homeland.
    assert_eq!(amount(30, 2000, 2, 1, Killer::Player), 20);
    assert_eq!(amount(30, 2000, 1, 1, Killer::Player), 0);
    assert_eq!(amount(30, 2000, 71, 1, Killer::Player), 0);
    // Level 5 and below, war, event, arena, temple and Delos lose nothing.
    assert_eq!(amount(5, 2000, 21, 1, monster), 0);
    assert_eq!(amount(6, 2000, 21, 1, monster), 100);
    for zone in [30, 31, 48, 55, 61, 66, 69, 75, 84, 85, 87, 93, 94] {
        assert_eq!(amount(60, 2000, zone, 1, monster), 0, "zone {zone}");
    }
    assert_eq!(monster_kind_patrol(), patrol);
}

fn monster_kind_patrol() -> Killer {
    super::monster(Some(12))
}

fn dead_at(lobby: &Lobby, s: &mut Session, level: u8, experience: u32) -> skills::State {
    s.progress.level = level;
    s.max_exp = quest_rewards::maximum(level).unwrap();
    s.position = Position {
        zone: 21,
        x: 2800,
        z: 3500,
        y: 0,
    };
    crate::durability::refresh(s, lobby.combat.as_ref().unwrap(), None);
    s.skills.set_limits(s.combat.hp, s.combat.mp);
    s.rewards.experience = experience;
    let db = lobby.db.lock().unwrap();
    progress::save(&db, "test", 0, &s.progress).unwrap();
    db.execute(
        "INSERT INTO character_quest_rewards VALUES('test',0,?1,300,0) ON CONFLICT(account,slot) DO UPDATE SET experience=excluded.experience",
        [experience],
    )
    .unwrap();
    let mut state = s.skills.clone();
    state.hp = 0;
    skills::save(&db, "test", 0, &state).unwrap();
    state
}

fn die(lobby: &Lobby, s: &Session, state: &mut skills::State, killer: Killer) -> Option<Session> {
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction().unwrap();
    let next = on_death(&tx, lobby, "test", s, state, killer).unwrap();
    skills::save_in(&tx, "test", 0, state).unwrap();
    tx.commit().unwrap();
    next
}

#[test]
fn monster_death_delevels_persists_and_resurrection_refunds_once() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    let mut state = dead_at(&lobby, &mut s, 30, 10);
    let points = s.stat_points;
    let max_hp = state.max_hp;
    let loss = s.max_exp / 20;
    let next = die(&lobby, &s, &mut state, Killer::Monster { patrol: false }).unwrap();
    let max29 = quest_rewards::maximum(29).unwrap();
    assert_eq!(next.progress.level, 29);
    assert_eq!(next.max_exp, max29);
    assert_eq!(next.rewards.experience, max29 + 10 - loss);
    assert_eq!(next.stat_points, points, "delevel keeps stat points");
    assert_eq!(state.hp, 0, "the victim stays dead");
    assert!(state.max_hp < max_hp, "lower level lowers the HP limit");
    assert_eq!(packet(true, &next)[0], 0x1b);
    // Relog: the save holds the new level, experience and refundable loss.
    {
        let db = lobby.db.lock().unwrap();
        assert_eq!(progress::load(&db, "test", 0).unwrap().level, 29);
        assert_eq!(
            quest_rewards::load(&db, "test", 0).unwrap().experience,
            next.rewards.experience
        );
        assert_eq!(pending(&db, "test", 0).unwrap(), loss);
        assert_eq!(skills::load(&db, "test", 0).unwrap().max_hp, state.max_hp);
    }
    let mut relogged = s.clone();
    adopt(&mut relogged, &next);
    let refund_once = |s: &Session, state: &mut skills::State| {
        let db = lobby.db.lock().unwrap();
        let tx = db.unchecked_transaction().unwrap();
        let next = refund(&tx, &lobby, "test", s, state, 60).unwrap();
        tx.commit().unwrap();
        next
    };
    let restored = refund_once(&relogged, &mut state).unwrap();
    assert_eq!(
        restored.rewards.experience,
        next.rewards.experience + loss * 60 / 100
    );
    assert_eq!(restored.progress.level, 29);
    let db_pending = pending(&lobby.db.lock().unwrap(), "test", 0).unwrap();
    assert_eq!(db_pending, 0);
    // A second resurrection finds nothing to refund.
    adopt(&mut relogged, &restored);
    assert!(refund_once(&relogged, &mut state).is_none());
    assert_eq!(
        quest_rewards::load(&lobby.db.lock().unwrap(), "test", 0)
            .unwrap()
            .experience,
        restored.rewards.experience
    );
}

#[test]
fn player_and_exempt_deaths_keep_no_refund_and_low_levels_lose_nothing() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    let mut state = dead_at(&lobby, &mut s, 40, 50_000);
    // An earlier monster loss is forfeited by a later player death.
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_death_experience VALUES('test',0,77)",
            [],
        )
        .unwrap();
    assert!(die(&lobby, &s, &mut state, Killer::Player).is_none());
    assert_eq!(pending(&lobby.db.lock().unwrap(), "test", 0).unwrap(), 0);
    // Enemy homeland player kill: 1%, but nothing refundable.
    s.position.zone = 2;
    let next = die(&lobby, &s, &mut state, Killer::Player).unwrap();
    assert_eq!(next.rewards.experience, 50_000 - s.max_exp / 100);
    assert_eq!(pending(&lobby.db.lock().unwrap(), "test", 0).unwrap(), 0);
    // War zone monster death and level 5 lose nothing.
    s.position.zone = 61;
    assert!(die(&lobby, &s, &mut state, Killer::Monster { patrol: false }).is_none());
    let mut state = dead_at(&lobby, &mut s, 5, 30);
    assert!(die(&lobby, &s, &mut state, Killer::Monster { patrol: false }).is_none());
    assert_eq!(
        quest_rewards::load(&lobby.db.lock().unwrap(), "test", 0)
            .unwrap()
            .experience,
        30
    );
}

fn objects(lobby: &Lobby) {
    let db = lobby.db.lock().unwrap();
    for (id, belong, life, x, z) in [
        (100101, 1, 1, "474.505951", "1644.27539"),
        (100102, 1, 0, "414.381", "686.789"),
        (100201, 2, 1, "1606.11462", "436.0141"),
    ] {
        let data = serde_json::json!({"ZoneID":"1","Belong":belong.to_string(),"sIndex":(id % 100000).to_string(),"Type":"0","ControlNpcID":"0","Status":"1","PosX":x,"PosY":"0","PosZ":z,"byLife":life.to_string()});
        db.execute(
            "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',?1,?2)",
            rusqlite::params![id, data.to_string()],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO world_town_starts VALUES(1,437,1617,437,1617,0,0,'test')",
        [],
    )
    .unwrap();
}

async fn respawned(lobby: &Lobby, s: &mut Session) -> Position {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut socket, peer) = listener.accept().await.unwrap();
    s.skills.hp = 0;
    skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
    crate::town::respawn(&mut socket, peer, lobby, "test", s, &[0x12, 1]).await;
    let mut reply = [0u8; 13];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[4], 0x12);
    s.position
}

#[tokio::test]
async fn bind_points_follow_nation_drive_respawn_and_clear_on_zone_change() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    objects(&lobby);
    s.position = Position {
        zone: 1,
        x: 4745,
        z: 16443,
        y: 0,
    };
    let touch =
        |s: &Session, index| crate::bind::touch(&lobby.db.lock().unwrap(), "test", s, index);
    // An enemy-nation bind point is refused, the own one is saved.
    assert_eq!(touch(&s, 201), [0x33, 0, 0]);
    assert_eq!(touch(&s, 999), [0x33, 0, 0]);
    assert!(
        crate::bind::respawn_point(&lobby.db.lock().unwrap(), "test", &s)
            .unwrap()
            .is_none()
    );
    assert_eq!(touch(&s, 101), [0x33, 0, 1]);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_death_experience VALUES('test',0,500)",
            [],
        )
        .unwrap();
    s.position.x = 9000;
    let at = respawned(&lobby, &mut s).await;
    assert_eq!((at.zone, at.x, at.z), (1, 4745, 16443));
    assert_eq!(
        crate::movement::load(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
        at
    );
    // Respawning forfeits the resurrection refund.
    assert_eq!(pending(&lobby.db.lock().unwrap(), "test", 0).unwrap(), 0);
    // A dead (byLife 0) bind object falls back to the town start.
    assert_eq!(touch(&s, 102), [0x33, 0, 1]);
    let at = respawned(&lobby, &mut s).await;
    assert_eq!((at.x, at.z), (4370, 16170));
    // Leaving the zone clears the bind; a later return uses the town.
    assert_eq!(touch(&s, 101), [0x33, 0, 1]);
    crate::travel::save_destination(
        &lobby.db.lock().unwrap(),
        "test",
        0,
        1,
        Position {
            zone: 21,
            x: 2800,
            z: 3500,
            y: 0,
        },
        None,
    )
    .unwrap();
    let saved: i64 = lobby
        .db
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM character_binds", [], |r| r.get(0))
        .unwrap();
    assert_eq!(saved, 0);
}

fn duelist(lobby: &Lobby, account: &str, nation: u8, level: u8, hp: u16) -> Session {
    let mut s = crate::social::tests::player(lobby, account, nation, level);
    s.position = Position {
        zone: 2,
        x: 10000,
        z: 10000,
        y: 0,
    };
    s.max_exp = quest_rewards::maximum(level).unwrap();
    crate::durability::refresh(&mut s, lobby.combat.as_ref().unwrap(), None);
    s.skills.set_limits(s.combat.hp, s.combat.mp);
    s.skills.hp = hp.min(s.skills.max_hp);
    s.combat.hit_rate = 1000.0;
    s.combat.evasion = 1.0;
    s.combat.attack = 3000;
    let db = lobby.db.lock().unwrap();
    skills::save(&db, account, 0, &s.skills).unwrap();
    db.execute(
        "INSERT INTO character_quest_rewards VALUES(?1,0,50000,300,0) ON CONFLICT(account,slot) DO UPDATE SET experience=50000",
        [account],
    )
    .unwrap();
    s
}

#[test]
fn enemy_homeland_pvp_death_takes_one_percent_once_and_basic_hits_wear_armour() {
    let Some((lobby, _)) = crate::world_service_tests::setup() else {
        return;
    };
    lobby.social.lock().unwrap().events.gates.invasion = Some(2);
    let mut killer = duelist(&lobby, "killer", 2, 60, 5000);
    let mut victim = duelist(&lobby, "victim", 1, 40, 5000);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES('victim',0,4,201001001,4000)",
            [],
        )
        .unwrap();
    victim.equipment[4] = crate::starter::Item {
        flag: 0,
        id: 201001001,
        durability: 4000,
        count: 1,
    };
    crate::social::synchronize(&lobby, "victim", &mut victim);
    crate::social::synchronize(&lobby, "killer", &mut killer);
    let attack = || crate::monsters::Attack {
        position: killer.position,
        range: 2.0,
        attack: 3000,
        percent: 100,
        extra: 0,
        skill: false,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: None,
    };
    let mut dead = false;
    for _ in 0..200 {
        if let Ok(hit) = crate::pvp::hit_player(
            &lobby,
            "killer",
            &killer,
            victim.player_id,
            attack(),
            false,
            None,
            || Ok(()),
        ) {
            dead = hit.dead;
            if dead {
                break;
            }
        }
    }
    assert!(dead, "the victim must die from basic hits");
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        quest_rewards::load(&db, "victim", 0).unwrap().experience,
        50000 - victim.max_exp / 100
    );
    assert_eq!(
        pending(&db, "victim", 0).unwrap(),
        0,
        "player kills refund nothing"
    );
    let worn = crate::starter::equipment(&db, "victim", 0).unwrap()[4].durability;
    assert!(worn < 4000, "basic PvP hits wear the victim's armour");
    assert_eq!(
        quest_rewards::load(&db, "killer", 0).unwrap().experience,
        50000,
        "the killer loses nothing"
    );
    drop(db);
    let hub = lobby.social.lock().unwrap();
    assert!(hub.progress_refresh.contains(&victim.player_id));
    assert_eq!(
        hub.players[&victim.player_id].s.rewards.experience,
        50000 - victim.max_exp / 100
    );
}

#[test]
fn arena_duel_kill_moves_no_np_experience_or_quest_credit() {
    let Some((lobby, _)) = crate::world_service_tests::setup() else {
        return;
    };
    let mut killer = duelist(&lobby, "killer", 2, 60, 5000);
    let mut victim = duelist(&lobby, "victim", 1, 40, 5000);
    for s in [&mut killer, &mut victim] {
        s.position = Position {
            zone: crate::challenge::ZONE_ARENA,
            x: 300,
            z: 300,
            y: 0,
        };
    }
    crate::social::synchronize(&lobby, "victim", &mut victim);
    crate::social::synchronize(&lobby, "killer", &mut killer);
    let attack = || crate::monsters::Attack {
        position: killer.position,
        range: 2.0,
        attack: 3000,
        percent: 100,
        extra: 0,
        skill: false,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: None,
    };
    let mut dead = false;
    for _ in 0..200 {
        if let Ok(hit) = crate::pvp::hit_player(
            &lobby,
            "killer",
            &killer,
            victim.player_id,
            attack(),
            false,
            None,
            || Ok(()),
        ) {
            dead = hit.dead;
            if dead {
                break;
            }
        }
    }
    assert!(dead, "the duel victim must die");
    let db = lobby.db.lock().unwrap();
    for account in ["killer", "victim"] {
        let totals = quest_rewards::load(&db, account, 0).unwrap();
        assert_eq!(totals.experience, 50000, "{account} keeps experience");
        assert_eq!(totals.loyalty, 300, "{account} keeps NP");
        assert_eq!(totals.monthly, 0, "{account} monthly NP unchanged");
    }
}
