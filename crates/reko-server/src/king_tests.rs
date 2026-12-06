use crate::{king, movement::Position, population::Spawn, shops, social::tests};

fn npc(id: u16, kind: u8, nation: u8, position: Position) -> shops::Merchant {
    shops::merchant(Spawn {
        id,
        monster: false,
        position,
        prototype: 14404,
        appearance: 100,
        name: "npc".into(),
        kind,
        group: 0,
        nation,
        level: 50,
        size: 100,
        weapons: [0; 2],
        direction: 0,
        bounds: [0; 4],
        hp: 1,
        armor: 0,
        resistance: [0; 6],
        respawn_ms: 0,
        regen_type: 0,
        move_type: 0,
        route: None,
    })
}

fn setup() -> crate::lobby::Lobby {
    let mut lobby = tests::lobby();
    let position = Position {
        zone: 1,
        x: 3000,
        z: 3000,
        y: 0,
    };
    lobby.merchants.push(npc(14001, 79, 1, position));
    lobby.merchants.push(npc(14002, 80, 1, position));
    lobby
}

fn at_npc(s: &mut crate::world_entry::Session) {
    s.position = Position {
        zone: 1,
        x: 3000,
        z: 3000,
        y: 0,
    };
}

fn name(n: &str) -> Vec<u8> {
    let mut v = vec![n.len() as u8];
    v.extend(n.as_bytes());
    v
}

fn req(path: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut v = vec![0x78];
    v.extend(path);
    v.extend(rest);
    v
}

fn code(reply: &[Vec<u8>]) -> i16 {
    let p = &reply[0];
    i16::from_le_bytes([p[p.len() - 2], p[p.len() - 1]])
}

#[test]
fn election_runs_from_nomination_to_a_crowned_king() {
    let lobby = setup();
    let mut chief = tests::player(&lobby, "Chief", 1, 80);
    let mut voter = tests::player(&lobby, "Voter", 1, 30);
    let mut kid = tests::player(&lobby, "Kid", 1, 10);
    for s in [&mut chief, &mut voter, &mut kid] {
        at_npc(s);
    }
    {
        let db = lobby.db.lock().unwrap();
        db.execute_batch(
            "INSERT INTO clans VALUES(4,'Top',1);
             INSERT INTO clan_members VALUES('Chief',0,4,1);
             INSERT INTO clan_ranks VALUES(4,1,1,500);",
        )
        .unwrap();
    }
    // No election yet: nominating and voting are refused.
    let r = king::process(&lobby, "Chief", &mut chief, &req(&[1, 2], &name("Voter")));
    assert_eq!(code(&r), -2);
    assert_eq!(king::command(&lobby, "start karus").len(), 1);
    // Only a senator may nominate; each senator once; nominee rules.
    let r = king::process(&lobby, "Voter", &mut voter, &req(&[1, 2], &name("Voter")));
    assert_eq!(code(&r), -3);
    let r = king::process(&lobby, "Chief", &mut chief, &req(&[1, 2], &name("Nobody")));
    assert_eq!(code(&r), -1);
    let r = king::process(&lobby, "Chief", &mut chief, &req(&[1, 2], &name("Voter")));
    assert_eq!(code(&r), 1);
    let r = king::process(&lobby, "Chief", &mut chief, &req(&[1, 2], &name("Kid")));
    assert_eq!(code(&r), -3);
    // Candidate writes a plan; others read it.
    let mut write = vec![1];
    write.extend(5u16.to_le_bytes());
    write.extend(b"hello");
    assert_eq!(
        code(&king::process(
            &lobby,
            "Voter",
            &mut voter,
            &req(&[1, 3], &write)
        )),
        1
    );
    assert_eq!(
        code(&king::process(
            &lobby,
            "Kid",
            &mut kid,
            &req(&[1, 3], &write)
        )),
        -3
    );
    let r = king::process(&lobby, "Kid", &mut kid, &req(&[1, 3, 2, 2], &name("Voter")));
    assert_eq!(r[0][5..], [1, 0, 5, 0, b'h', b'e', b'l', b'l', b'o']);
    // Voting waits for the election phase.
    let r = king::process(&lobby, "Kid", &mut kid, &req(&[1, 4, 2], &name("Voter")));
    assert_eq!(code(&r), -1);
    king::command(&lobby, "advance karus");
    king::command(&lobby, "advance karus");
    let r = king::process(&lobby, "Kid", &mut kid, &req(&[1, 4, 2], &name("Voter")));
    assert_eq!(code(&r), -4);
    assert_eq!(
        code(&king::process(
            &lobby,
            "Chief",
            &mut chief,
            &req(&[1, 4, 2], &name("Ghost"))
        )),
        -2
    );
    assert_eq!(
        code(&king::process(
            &lobby,
            "Chief",
            &mut chief,
            &req(&[1, 4, 2], &name("Voter"))
        )),
        1
    );
    assert_eq!(
        code(&king::process(
            &lobby,
            "Chief",
            &mut chief,
            &req(&[1, 4, 2], &name("Voter"))
        )),
        -3
    );
    king::command(&lobby, "advance karus");
    assert_eq!(
        king::homeland_tariff(&lobby.db.lock().unwrap(), 1),
        Some(10)
    );
    assert_eq!(lobby.social.lock().unwrap().kings[0], "Voter");
    // King-only tax and event requests; others are refused.
    assert_eq!(
        code(&king::process(
            &lobby,
            "Chief",
            &mut chief,
            &req(&[3, 4], &[5])
        )),
        -1
    );
    assert_eq!(
        king::process(&lobby, "Voter", &mut voter, &req(&[3, 4], &[5])),
        [vec![0x78, 3, 4, 1, 0, 5, 1]]
    );
    assert_eq!(
        king::homeland_tariff(&lobby.db.lock().unwrap(), 1),
        Some(15)
    );
    assert_eq!(
        code(&king::process(
            &lobby,
            "Voter",
            &mut voter,
            &req(&[3, 4], &[11])
        )),
        -2
    );
    // A purchase surcharge fills pool and treasury; collecting empties both.
    crate::castle_tax::credit(&lobby.db.lock().unwrap(), 1, 700).unwrap();
    let before = voter.coins;
    let r = king::process(&lobby, "Voter", &mut voter, &req(&[3, 2], &[]));
    assert_eq!(r[0][3..5], [1, 0]);
    assert_eq!(voter.coins, before + 700);
    let r = king::process(&lobby, "Voter", &mut voter, &req(&[3, 2], &[]));
    assert_eq!(r[0][9..], [0, 0, 0, 0]);
    // Tax already spent from the treasury cannot be withdrawn a second time.
    crate::castle_tax::credit(&lobby.db.lock().unwrap(), 1, 900).unwrap();
    lobby
        .db
        .lock()
        .unwrap()
        .execute("UPDATE king_nations SET treasury=300 WHERE nation=1", [])
        .unwrap();
    let before = voter.coins;
    king::process(&lobby, "Voter", &mut voter, &req(&[3, 2], &[]));
    assert_eq!(voter.coins, before + 300);
    let pools: (i64, i64) = lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT territory_tax,treasury FROM king_nations WHERE nation=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(pools, (0, 0));
    // Events cost treasury coins; no funds, no event.
    assert_eq!(
        code(&king::process(
            &lobby,
            "Voter",
            &mut voter,
            &req(&[4, 1], &[2])
        )),
        -3
    );
    king::command(&lobby, "fund karus 200000000");
    assert!(king::process(&lobby, "Voter", &mut voter, &req(&[4, 1], &[2])).is_empty());
    assert_eq!(lobby.king.lock().unwrap().noah(1), 2);
    assert_eq!(lobby.king.lock().unwrap().noah(2), 0);
    assert!(king::process(&lobby, "Voter", &mut voter, &req(&[4, 2], &[20])).is_empty());
    assert_eq!(lobby.king.lock().unwrap().exp(1), 0);
    // Prize to a same-nation player updates wallet and the online copy.
    king::command(&lobby, "fund karus 1000");
    let mut prize = 500u32.to_le_bytes().to_vec();
    prize.extend(name("Kid"));
    assert!(king::process(&lobby, "Voter", &mut voter, &req(&[4, 3], &prize)).is_empty());
    let hub = lobby.social.lock().unwrap();
    assert_eq!(hub.players[&kid.player_id].s.coins, 1_000_500);
    drop(hub);
    // Invalid prize requests are always answered: amount 0, unknown name, short packet,
    // treasury shortage.
    let mut zero = 0u32.to_le_bytes().to_vec();
    zero.extend(name("5"));
    let go = |s: &mut crate::world_entry::Session, rest: &[u8]| {
        code(&king::process(&lobby, "Voter", s, &req(&[4, 3], rest)))
    };
    assert_eq!(go(&mut voter, &zero), -2);
    let mut ghost = 10u32.to_le_bytes().to_vec();
    ghost.extend(name("Ghost"));
    assert_eq!(go(&mut voter, &ghost), -2);
    assert_eq!(go(&mut voter, &[1, 2]), -2);
    let mut rich = 900_000_000u32.to_le_bytes().to_vec();
    rich.extend(name("Kid"));
    assert_eq!(go(&mut voter, &rich), -4);
}

#[test]
fn scepter_is_given_once_to_the_king_and_needs_room() {
    let Some((mut lobby, mut king_s)) = crate::world_service_tests::setup() else {
        return;
    };
    let position = Position {
        zone: 1,
        x: 3000,
        z: 3000,
        y: 0,
    };
    lobby.merchants.push(npc(14002, 80, 1, position));
    king_s.position = position;
    let slot = king_s.character.slot;
    let go =
        |s: &mut crate::world_entry::Session| king::process(&lobby, "test", s, &req(&[3, 7], &[]));
    // Not the king: refused.
    assert_eq!(code(&go(&mut king_s)), -1);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE king_nations SET king_account='test',king_slot=?1 WHERE nation=1",
            [slot],
        )
        .unwrap();
    king_s.combat.max_weight = u16::MAX;
    // The catalog resolves the item and one scepter is given and persisted.
    assert!(lobby.combat.as_ref().unwrap().item(910_074_311).is_some());
    let r = go(&mut king_s);
    assert_eq!(code(&r[r.len() - 1..]), 1);
    let owned = |s: &crate::world_entry::Session| {
        crate::starter::inventory(&lobby.db.lock().unwrap(), "test", slot)
            .unwrap()
            .iter()
            .filter(|i| i.id == 910_074_311)
            .map(|i| i.count)
            .collect::<Vec<_>>()
            .len()
            + s.inventory.iter().filter(|i| i.id == 910_074_311).count()
    };
    assert_eq!(owned(&king_s), 2);
    // A second request does not duplicate it.
    assert_eq!(code(&go(&mut king_s)), -1);
    assert_eq!(owned(&king_s), 2);
    // Without a scepter and without a free slot: -2.
    {
        let db = lobby.db.lock().unwrap();
        db.execute("DELETE FROM character_inventory WHERE account='test'", [])
            .unwrap();
        for i in 0..28 {
            db.execute(
                "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',?1,?2,110110001,100,1)",
                rusqlite::params![slot, i],
            )
            .unwrap();
        }
    }
    assert_eq!(code(&go(&mut king_s)), -2);
}

#[test]
fn schedule_math_and_disabled_cycle() {
    let lobby = setup();
    {
        let db = lobby.db.lock().unwrap();
        db.execute("UPDATE king_schedule SET enabled=0", [])
            .unwrap();
    }
    super::king::tick_once(&lobby);
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        super::king::step(&db, 1, i64::MAX / 4, false).unwrap(),
        vec![]
    );
    let phase: i64 = db
        .query_row("SELECT phase FROM king_nations WHERE nation=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(phase, 0);
}

#[test]
fn both_homelands_have_an_election_official_and_a_grand_chamberlain() {
    let text = std::fs::read_to_string("../../data/world-template.json").unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let table = &v["payload"]["tables"]["world_spawns"];
    let col = |name: &str| {
        table["columns"]
            .as_array()
            .unwrap()
            .iter()
            .position(|c| c == name)
            .unwrap()
    };
    let (kind, nation, zone) = (col("kind"), col("nation"), col("zone"));
    for homeland in [1u64, 2] {
        for npc in [79u64, 80] {
            assert!(
                table["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| { r[kind] == npc && r[nation] == homeland && r[zone] == homeland }),
                "missing NPC type {npc} for nation {homeland}"
            );
        }
    }
}
