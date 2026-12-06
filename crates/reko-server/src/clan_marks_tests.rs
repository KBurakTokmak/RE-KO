use super::*;
use crate::{lobby::Lobby, social};

fn image(version: u8, fill: u8) -> Vec<u8> {
    let mut p = 0u32.to_le_bytes().to_vec();
    p.extend(b"NTF");
    p.push(version);
    for n in [32u32, 32, 25, 0] {
        p.extend(n.to_le_bytes());
    }
    if version == 4 {
        p.extend([0; 8]);
    }
    p.extend([fill; 2048]);
    p
}
fn upload(image: &[u8]) -> Vec<u8> {
    let mut p = vec![0x3c, 0x1a];
    p.extend((image.len() as u16).to_le_bytes());
    p.extend(image);
    p
}
fn chief(l: &Lobby, account: &str, nation: u8) -> Session {
    let mut s = social::tests::player(l, account, nation, 80);
    s.position.zone = nation;
    social::synchronize(l, account, &mut s);
    let mut p = vec![0x3c, 1];
    social::string(&mut p, &format!("Clan{account}"));
    clans::process(l, account, &mut s, &p);
    assert_ne!(s.clan.id, 0);
    let db = l.db.lock().unwrap();
    db.execute(
        "INSERT INTO clan_progress(clan_id,rank,cape) VALUES(?1,2,0)",
        [s.clan.id],
    )
    .unwrap();
    db.execute(
        "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
        params![account, s.character.slot, COST * 3],
    )
    .unwrap();
    drop(db);
    s.coins = COST * 3;
    social::synchronize(l, account, &mut s);
    clear(l);
    s
}
fn clear(l: &Lobby) {
    let mut hub = l.social.lock().unwrap();
    let ids = hub.players.keys().copied().collect::<Vec<_>>();
    for id in ids {
        hub.take_queue(id);
    }
}
fn sent(l: &Lobby, id: u16, sub: u8) -> Vec<Vec<u8>> {
    let mut hub = l.social.lock().unwrap();
    let packets = hub.take_queue(id);
    let found = packets
        .iter()
        .filter(|p| p.starts_with(&[0x3c, sub]))
        .cloned()
        .collect();
    for p in packets {
        hub.send(id, p);
    }
    found
}
fn coins(l: &Lobby, account: &str, s: &Session) -> u32 {
    crate::starter::coins(&l.db.lock().unwrap(), account, s.character.slot).unwrap()
}

#[test]
fn native_registration_payment_cache_versions_replay_and_reload() {
    for nation in [1, 2] {
        let l = social::tests::lobby();
        let mut s = chief(&l, "Chief", nation);
        clans::process(&l, "Chief", &mut s, &[0x3c, 0x19]);
        assert_eq!(sent(&l, s.player_id, 0x19), vec![reply(0x19, 1, Some(0))]);
        let data = image(4, 5);
        let request = upload(&data);
        clans::process(&l, "Chief", &mut s, &request);
        assert_eq!(
            sent(&l, s.player_id, 0x1a).last(),
            Some(&reply(0x1a, 1, Some(1)))
        );
        assert_eq!(coins(&l, "Chief", &s), COST * 2);
        let expected = {
            let mut p = reply(0x23, 1, None);
            for n in [nation as u16, s.clan.id, 1, data.len() as u16] {
                p.extend(n.to_le_bytes());
            }
            p.extend(&data);
            p
        };
        assert_eq!(sent(&l, s.player_id, 0x23).last(), Some(&expected));
        clans::process(&l, "Chief", &mut s, &request);
        assert_eq!(coins(&l, "Chief", &s), COST * 2);
        assert_eq!(s.clan.mark_version, 1);
        let mut fetch = vec![0x3c, 0x23];
        fetch.extend(s.clan.id.to_le_bytes());
        clans::process(&l, "Chief", &mut s, &fetch);
        assert_eq!(sent(&l, s.player_id, 0x23).last(), Some(&expected));
        clans::process(&l, "Chief", &mut s, &upload(&image(3, 7)));
        assert_eq!(coins(&l, "Chief", &s), COST);
        assert_eq!(s.clan.mark_version, 2);
        assert_eq!(
            clans::load(&l.db.lock().unwrap(), "Chief", s.character.slot)
                .unwrap()
                .mark_version,
            2
        );
        social::synchronize(&l, "Chief", &mut s);
        let presence = l.social.lock().unwrap().user_in(s.player_id);
        // Native user-in: clan fields follow the variable-length player name.
        let at = 4 + s.character.name.len() + 2 + 2 + 1 + 2 + 1 + s.clan.name.len() + 2;
        assert_eq!(&presence[at..at + 2], &2u16.to_le_bytes());
    }
}

#[test]
fn eligibility_payload_failures_and_database_failure_never_charge() {
    let l = social::tests::lobby();
    let mut s = chief(&l, "Checks", 1);
    let original = coins(&l, "Checks", &s);
    s.position.zone = 21;
    clans::process(&l, "Checks", &mut s, &[0x3c, 0x19]);
    assert_eq!(
        sent(&l, s.player_id, 0x19).last(),
        Some(&reply(0x19, 12, None))
    );
    clans::process(&l, "Checks", &mut s, &upload(&image(4, 1)));
    assert_eq!(
        sent(&l, s.player_id, 0x1a).last(),
        Some(&reply(0x1a, 12, Some(0)))
    );
    s.position.zone = 1;
    l.db.lock()
        .unwrap()
        .execute(
            "UPDATE clan_members SET fame=2 WHERE clan_id=?1",
            [s.clan.id],
        )
        .unwrap();
    clans::process(&l, "Checks", &mut s, &upload(&image(4, 1)));
    assert_eq!(
        sent(&l, s.player_id, 0x1a).last(),
        Some(&reply(0x1a, 11, Some(0)))
    );
    l.db.lock()
        .unwrap()
        .execute(
            "UPDATE clan_members SET fame=1 WHERE clan_id=?1",
            [s.clan.id],
        )
        .unwrap();
    l.db.lock()
        .unwrap()
        .execute(
            "UPDATE clan_progress SET rank=1 WHERE clan_id=?1",
            [s.clan.id],
        )
        .unwrap();
    clans::process(&l, "Checks", &mut s, &upload(&image(4, 1)));
    assert_eq!(
        sent(&l, s.player_id, 0x1a).last(),
        Some(&reply(0x1a, 11, Some(0)))
    );
    l.db.lock()
        .unwrap()
        .execute(
            "UPDATE clan_progress SET rank=2 WHERE clan_id=?1",
            [s.clan.id],
        )
        .unwrap();
    let mut malformed = image(4, 1);
    malformed[8] = 64;
    for p in [
        vec![0x3c, 0x1a],
        upload(&[]),
        upload(&malformed),
        upload(&vec![1; 2401]),
        vec![0x3c, 0x1a, 1, 0, 0, 0],
    ] {
        clans::process(&l, "Checks", &mut s, &p);
        assert_eq!(
            sent(&l, s.player_id, 0x1a).last(),
            Some(&reply(0x1a, 13, Some(0)))
        );
    }
    assert_eq!(coins(&l, "Checks", &s), original);
    l.db.lock().unwrap().execute_batch("CREATE TRIGGER refuse_mark BEFORE INSERT ON clan_marks BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    clans::process(&l, "Checks", &mut s, &upload(&image(4, 1)));
    assert_eq!(
        sent(&l, s.player_id, 0x1a).last(),
        Some(&reply(0x1a, 0, Some(0)))
    );
    assert_eq!(coins(&l, "Checks", &s), original);
    assert_eq!(s.coins, original);
    assert_eq!(s.clan.mark_version, 0);
    l.db.lock()
        .unwrap()
        .execute_batch("DROP TRIGGER refuse_mark;")
        .unwrap();
    l.db.lock()
        .unwrap()
        .execute(
            "UPDATE character_wallets SET coins=1 WHERE account=?1",
            ["Checks"],
        )
        .unwrap();
    clans::process(&l, "Checks", &mut s, &upload(&image(4, 1)));
    assert_eq!(
        sent(&l, s.player_id, 0x1a).last(),
        Some(&reply(0x1a, 14, Some(0)))
    );
    assert_eq!(
        l.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM clan_marks", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        0
    );
}

#[test]
fn registration_updates_remote_members_viewers_and_relay_checks_native_byte_length() {
    let l = social::tests::lobby();
    let mut s = chief(&l, "Relay", 1);
    let mut member = social::tests::player(&l, "Member", 1, 80);
    member.position = s.position;
    member.position.x = 9000;
    l.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO clan_members VALUES(?1,?2,?3,3)",
            params!["Member", member.character.slot, s.clan.id],
        )
        .unwrap();
    social::synchronize(&l, "Member", &mut member);
    let mut viewer = social::tests::player(&l, "Viewer", 1, 80);
    viewer.position = member.position;
    social::synchronize(&l, "Viewer", &mut viewer);
    let mut outside = social::tests::player(&l, "Outside", 1, 80);
    outside.position.zone = 21;
    social::synchronize(&l, "Outside", &mut outside);
    clear(&l);
    clans::process(&l, "Relay", &mut s, &upload(&image(4, 2)));
    assert_eq!(
        sent(&l, viewer.player_id, 0x23).len(),
        1,
        "viewer sees distant member, not registering chief"
    );
    assert_eq!(
        l.social.lock().unwrap().players[&member.player_id]
            .s
            .clan
            .mark_version,
        1
    );
    assert!(sent(&l, outside.player_id, 0x23).is_empty());
    // Move the observer near the uploader, then relay the byte-sized two-id list.
    viewer.position = s.position;
    social::synchronize(&l, "Viewer", &mut viewer);
    clear(&l);
    let mut relay = vec![0x3c, 0x25, 4, 0];
    relay.extend(viewer.player_id.to_le_bytes());
    relay.extend(outside.player_id.to_le_bytes());
    clans::process(&l, "Relay", &mut s, &relay);
    assert_eq!(sent(&l, viewer.player_id, 0x23).len(), 1);
    assert!(sent(&l, outside.player_id, 0x23).is_empty());
    clans::process(&l, "Relay", &mut s, &relay);
    assert_eq!(sent(&l, viewer.player_id, 0x23).len(), 1, "throttled");
    s.last_clan_mark_relay = None;
    relay[2] = 2;
    clans::process(&l, "Relay", &mut s, &relay);
    assert_eq!(
        sent(&l, viewer.player_id, 0x23).len(),
        1,
        "count-style header is not a valid byte length"
    );
}

#[test]
fn native_texture_headers_are_bounded_and_clan_deletion_removes_mark() {
    for ver in [3, 4] {
        let mut p = image(ver, 1);
        assert!(valid_image(&p));
        p.push(0);
        assert!(!valid_image(&p));
        p.pop();
        p[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!valid_image(&p));
    }
    let l = social::tests::lobby();
    let mut s = chief(&l, "Delete", 1);
    clans::process(&l, "Delete", &mut s, &upload(&image(3, 1)));
    let db = l.db.lock().unwrap();
    db.execute("DELETE FROM clans WHERE id=?1", [s.clan.id])
        .unwrap();
    assert!(texture(&db, s.clan.id).unwrap().is_none());
    assert_eq!(
        db.query_row("SELECT count(*) FROM clan_marks", [], |r| r
            .get::<_, u32>(0))
            .unwrap(),
        0
    );
}

#[test]
fn recreated_clan_cannot_reuse_a_cached_emblem_version() {
    let l = social::tests::lobby();
    let mut old = chief(&l, "OldMark", 1);
    clans::process(&l, "OldMark", &mut old, &upload(&image(4, 1)));
    let id = old.clan.id;
    l.db.lock()
        .unwrap()
        .execute("DELETE FROM clans WHERE id=?1", [id])
        .unwrap();
    let mut new = chief(&l, "NewMark", 1);
    assert_eq!(new.clan.id, id, "native allocator recycles highest clan id");
    assert_eq!(new.clan.mark_version, 0, "no current emblem");
    clans::process(&l, "NewMark", &mut new, &[0x3c, 0x19]);
    assert_eq!(
        sent(&l, new.player_id, 0x19).last(),
        Some(&reply(0x19, 1, Some(1)))
    );
    clans::process(&l, "NewMark", &mut new, &upload(&image(4, 2)));
    assert_eq!(new.clan.mark_version, 2);
    assert_eq!(coins(&l, "NewMark", &new), COST * 2);
    let db = l.db.lock().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT version FROM clan_mark_versions WHERE clan_id=?1",
            [id],
            |r| r.get::<_, u16>(0)
        )
        .unwrap(),
        2
    );
}
