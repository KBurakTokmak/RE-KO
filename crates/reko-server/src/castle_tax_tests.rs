use crate::{castle_tax, events, movement::Position, population::Spawn, shops, social::tests};

fn keeper(position: Position) -> shops::Merchant {
    shops::merchant(Spawn {
        id: 18820,
        monster: false,
        position,
        prototype: 522,
        appearance: 100,
        name: "[Maintain]Captain Hugor".into(),
        kind: 27,
        group: 252000,
        nation: 3,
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

#[test]
fn adjust_matches_the_native_price_formula() {
    assert_eq!(castle_tax::adjust(1000, 10), (1000, 0));
    assert_eq!(castle_tax::adjust(1000, 20), (1100, 100));
    assert_eq!(castle_tax::adjust(999, 15), (1048, 49));
    // Below neutral the client shows a discount; nothing reaches the treasury.
    assert_eq!(castle_tax::adjust(1000, 5), (950, 0));
}

fn setup() -> (crate::lobby::Lobby, crate::world_entry::Session, Position) {
    let mut lobby = tests::lobby();
    let mut chief = tests::player(&lobby, "Chief", 1, 80);
    let position = Position {
        zone: events::DELOS,
        x: 5100,
        z: 7820,
        y: 0,
    };
    chief.position = position;
    lobby.merchants.push(keeper(position));
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO clans VALUES(4,'Keepers',1);
         INSERT INTO clan_members VALUES('Chief',0,4,1);
         INSERT INTO castle_siege_owner VALUES(1,4,'t');",
        )
        .unwrap();
    (lobby, chief, position)
}

#[test]
fn only_the_owner_chief_opens_sets_and_collects() {
    let (lobby, mut chief, _) = setup();
    let open = castle_tax::open(&lobby, "Chief", &mut chief, 18820).unwrap();
    assert_eq!(open[..3], [0x6d, 4, 1]);
    assert_eq!(chief.merchant, Some(18820));
    // A member who is not the chief, or an outsider, gets nothing.
    let mut other = tests::player(&lobby, "Member", 1, 80);
    other.position = chief.position;
    assert!(castle_tax::open(&lobby, "Member", &mut other, 18820).is_none());
    other.merchant = Some(18820);
    let denied = castle_tax::process(&lobby, "Member", &mut other, &[0x6d, 4, 4, 15, 0]);
    assert_eq!(denied, [vec![0x6d, 4, 4, 0xfd, 0xff]]);
    // Rates: 0-20 accepted, above refused, replayed value is idempotent.
    assert_eq!(
        castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 3]),
        [vec![0x6d, 4, 3, 1, 0, 10, 0, 10, 0, 0, 0, 0, 0]]
    );
    let refused = castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 4, 21, 0]);
    assert_eq!(refused, [vec![0x6d, 4, 4, 0xfb, 0xff]]);
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 4, 20, 0]).is_empty());
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 5, 3, 0]).is_empty());
    let queued = lobby.social.lock().unwrap().take_queue(chief.player_id);
    assert!(queued.contains(&vec![0x6d, 4, 4, 1, 0, 20, 0, 21]));
    assert!(queued.contains(&vec![0x6d, 4, 5, 1, 0, 3, 0, 30]));
    {
        let db = lobby.db.lock().unwrap();
        assert_eq!(castle_tax::zone_tariff(&db, events::MORADON), 20);
        assert_eq!(castle_tax::zone_tariff(&db, events::DELOS), 3);
        assert_eq!(castle_tax::zone_tariff(&db, 1), 10);
        // Malformed or forged length is ignored.
        drop(db);
    }
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 4, 5]).is_empty());
    // Collect: wallet and treasury change together; a repeat finds nothing.
    {
        let db = lobby.db.lock().unwrap();
        castle_tax::credit(&db, events::MORADON, 700).unwrap();
        castle_tax::credit(&db, events::DELOS, 300).unwrap();
    }
    let before = chief.coins;
    let reply = castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 2]);
    let mut expected = vec![0x6d, 4, 2, 1, 0];
    expected.extend((before + 1000).to_le_bytes());
    expected.extend(1000u32.to_le_bytes());
    assert_eq!(reply, [expected]);
    assert_eq!(chief.coins, before + 1000);
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        crate::starter::coins(&db, "Chief", 0).unwrap(),
        before + 1000
    );
    drop(db);
    let again = castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 2]);
    assert_eq!(again[0][5..9], (before + 1000).to_le_bytes());
    assert_eq!(again[0][9..13], [0; 4]);
    // The Noah cap refuses without losing the treasury.
    {
        let db = lobby.db.lock().unwrap();
        castle_tax::credit(&db, events::DELOS, 5000).unwrap();
        db.execute("UPDATE character_wallets SET coins=?1", [i32::MAX - 100])
            .unwrap();
    }
    let full = castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 2]);
    assert_eq!(full, [vec![0x6d, 4, 2, 0xfb, 0xff]]);
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        db.query_row("SELECT delos_tax FROM castle_treasury", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        5000
    );
}

#[test]
fn keeper_requests_need_the_opened_nearby_keeper() {
    let (lobby, mut chief, position) = setup();
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 3]).is_empty());
    chief.merchant = Some(18820);
    chief.position.x += 2000;
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 3]).is_empty());
    chief.position = position;
    chief.skills.hp = 0;
    assert!(castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 3]).is_empty());
    chief.skills.hp = 100;
    // Losing the castle revokes authority at once.
    lobby
        .db
        .lock()
        .unwrap()
        .execute("UPDATE castle_siege_owner SET clan_id=9", [])
        .unwrap();
    assert_eq!(
        castle_tax::process(&lobby, "Chief", &mut chief, &[0x6d, 4, 3]),
        [vec![0x6d, 4, 3, 0xfd, 0xff]]
    );
}

#[test]
fn zone_ability_carries_the_castle_tariff() {
    let (lobby, mut chief, _) = setup();
    lobby
        .db
        .lock()
        .unwrap()
        .execute("UPDATE castle_treasury SET delos_tariff=17", [])
        .unwrap();
    assert_eq!(crate::event_runtime::zone_ability(&lobby, &chief)[5], 17);
    chief.position.zone = 1;
    assert_eq!(crate::event_runtime::zone_ability(&lobby, &chief)[5], 10);
}
