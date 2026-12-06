use super::*;
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, SaltString, rand_core::OsRng},
};

fn character(slot: u8, name: &str) -> Character {
    Character {
        slot,
        name: name.into(),
        race: 2,
        class: 108,
        face: 0,
        hair: 0,
        stats: [60, 150, 255, 50, 50],
    }
}

fn account(lobby: &crate::lobby::Lobby, name: &str, password: &str, slots: &[(u8, &str)]) {
    let mut db = lobby.db.lock().unwrap();
    ensure_account(&db, name).unwrap();
    set_nation(&db, name, 1).unwrap();
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .unwrap()
        .to_string();
    db.execute(
        "INSERT INTO account_passwords VALUES(?1,?2)",
        params![name, hash],
    )
    .unwrap();
    for (slot, character_name) in slots {
        assert_eq!(
            create(&mut db, name, &character(*slot, character_name)).unwrap(),
            0
        );
        for sql in [
            "INSERT INTO character_wallets VALUES(?1,?2,500)",
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES(?1,?2,0,379006000,1,10)",
            "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES(?1,?2,6,110110001,100)",
            "INSERT INTO character_death_experience VALUES(?1,?2,10)",
            "INSERT INTO character_binds VALUES(?1,?2,1,101)",
        ] {
            db.execute(sql, params![name, slot]).unwrap();
        }
        crate::progress::save(&db, name, *slot, &crate::progress::Progress::default()).unwrap();
        crate::skills::save(&db, name, *slot, &crate::skills::State::default()).unwrap();
    }
}

fn request(slot: u8, name: &str, key: &str) -> Vec<u8> {
    let mut p = vec![0x03, slot];
    p.extend((name.len() as u16).to_le_bytes());
    p.extend(name.as_bytes());
    p.extend((key.len() as u16).to_le_bytes());
    p.extend(key.as_bytes());
    p
}

/// Rows of every table keyed by (account, slot).
fn rows(lobby: &crate::lobby::Lobby, account: &str, slot: u8) -> i64 {
    let db = lobby.db.lock().unwrap();
    let tables: Vec<String> = db
        .prepare(
            "SELECT m.name FROM sqlite_master m WHERE m.type='table'
            AND EXISTS(SELECT 1 FROM pragma_table_info(m.name) WHERE name='account')
            AND EXISTS(SELECT 1 FROM pragma_table_info(m.name) WHERE name='slot')",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    tables
        .iter()
        .map(|t| {
            db.query_row(
                &format!("SELECT count(*) FROM \"{t}\" WHERE account=?1 AND slot=?2"),
                params![account, slot],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        })
        .sum()
}

#[test]
fn native_request_layout_is_parsed_strictly() {
    let packet = request(1, "Doomed", "secret");
    assert_eq!(
        Deletion::parse(&packet),
        Some(Deletion {
            slot: 1,
            name: "Doomed".into(),
            key: b"secret".to_vec()
        })
    );
    for end in 0..packet.len() {
        assert!(Deletion::parse(&packet[..end]).is_none());
    }
    let mut extra = packet.clone();
    extra.push(0);
    assert!(Deletion::parse(&extra).is_none());
    assert!(Deletion::parse(&request(3, "Doomed", "secret")).is_none());
    assert!(Deletion::parse(&request(1, "Doomed", "")).is_none());
}

#[test]
fn deletion_confirms_owner_refuses_chiefs_and_online_and_cascades_once() {
    let lobby = crate::social::tests::lobby();
    account(&lobby, "owner", "secret", &[(0, "Keeper"), (1, "Doomed")]);
    account(&lobby, "thief", "other", &[]);
    let kept = rows(&lobby, "owner", 0);
    let refused = vec![0x03, 0, 0xff];
    let delete = |account: &str, packet: &[u8]| delete_request(&lobby, Some(account), None, packet);
    // Wrong password, wrong name for the slot, another account, no login.
    assert_eq!(delete("owner", &request(1, "Doomed", "wrong")), refused);
    assert_eq!(delete("owner", &request(1, "Keeper", "secret")), refused);
    assert_eq!(delete("thief", &request(1, "Doomed", "other")), refused);
    assert_eq!(
        delete_request(&lobby, None, None, &request(1, "Doomed", "secret")),
        refused
    );
    // A clan chief must disband first; a member just leaves.
    {
        let db = lobby.db.lock().unwrap();
        db.execute("INSERT INTO clans(id,name,nation) VALUES(7,'Order',1)", [])
            .unwrap();
        db.execute("INSERT INTO clan_members VALUES('owner',1,7,1)", [])
            .unwrap();
    }
    assert_eq!(delete("owner", &request(1, "Doomed", "secret")), refused);
    lobby
        .db
        .lock()
        .unwrap()
        .execute("UPDATE clan_members SET fame=2", [])
        .unwrap();
    // An online character, or one selected on this connection, is refused.
    let mut online = crate::world_entry::Session::new(character(1, "Doomed")).unwrap();
    online.entered = true;
    lobby.social.lock().unwrap().synchronize("owner", &online);
    assert_eq!(delete("owner", &request(1, "Doomed", "secret")), refused);
    lobby
        .social
        .lock()
        .unwrap()
        .players
        .remove(&online.player_id);
    assert_eq!(
        delete_request(
            &lobby,
            Some("owner"),
            Some(&online),
            &request(1, "Doomed", "secret")
        ),
        refused
    );
    assert!(rows(&lobby, "owner", 1) > 0);
    // Success removes every per-character row and nothing of the other slot.
    assert_eq!(
        delete("owner", &request(1, "Doomed", "secret")),
        [0x03, 1, 1]
    );
    assert_eq!(rows(&lobby, "owner", 1), 0);
    assert_eq!(rows(&lobby, "owner", 0), kept);
    {
        let db = lobby.db.lock().unwrap();
        let clans: i64 = db
            .query_row("SELECT count(*) FROM clans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(clans, 1);
        let list = list_payload(&db, Some("owner")).unwrap();
        assert_eq!(&list[2..4], &6u16.to_le_bytes());
        assert_eq!(list.len(), 2 + 63 + 57 + 57);
        assert!(list[65..122].iter().all(|b| *b == 0), "slot 1 is empty");
    }
    // A replay finds nothing to delete.
    assert_eq!(delete("owner", &request(1, "Doomed", "secret")), refused);
}
