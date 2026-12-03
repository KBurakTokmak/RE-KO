use super::*;
use crate::social::tests::{lobby, player};

fn name(n: &str) -> Vec<u8> {
    let mut p = Vec::new();
    social::string(&mut p, n);
    p
}
fn req(sub: u8, n: &str) -> Vec<u8> {
    let mut p = vec![0x49, sub];
    p.extend(name(n));
    p
}
fn entry_bytes(n: &str, sid: i16, st: u8) -> Vec<u8> {
    let mut p = name(n);
    p.extend(sid.to_le_bytes());
    p.push(st);
    p
}

#[test]
fn add_report_remove_follow_native_layouts_and_presence() {
    let lobby = lobby();
    let a = player(&lobby, "FriendA", 1, 60);
    let b = player(&lobby, "FriendB", 2, 60);
    // The test helper names each account after its character.
    let go = |p: &[u8]| process(&lobby, "FriendA", &a, p);
    assert_eq!(go(&[0x49, 1]), vec![vec![0x49, 2, 0, 0]]);
    let mut ok = vec![0x49, 3, 0];
    ok.extend(entry_bytes("FriendB", b.player_id as i16, 1));
    assert_eq!(go(&req(3, "friendb")), vec![ok]);
    for bad in ["FriendB", "FriendA", "Nobody"] {
        assert_eq!(go(&req(3, bad))[0][2], 1, "{bad}");
    }
    assert!(go(&[0x49, 3, 5, 0, b'a']).is_empty());
    assert!(go(&req(3, "bad name!")).is_empty());
    let mut list = vec![0x49, 2, 1, 0];
    list.extend(entry_bytes("FriendB", b.player_id as i16, 1));
    assert_eq!(go(&[0x49, 1]), vec![list.clone()]);
    let mut report = vec![0x49, 2, 2, 0];
    report.extend(entry_bytes("FriendB", b.player_id as i16, 1));
    report.extend(entry_bytes("Ghost", -1, 0));
    let mut ask = vec![0x49, 2, 2, 0];
    ask.extend(name("FriendB"));
    ask.extend(name("Ghost"));
    assert_eq!(go(&ask), vec![report]);
    // Party membership sets bit 1; logout reports offline.
    lobby
        .social
        .lock()
        .unwrap()
        .parties
        .insert(b.player_id, vec![b.player_id]);
    assert_eq!(*go(&[0x49, 1])[0].last().unwrap(), 3);
    lobby.social.lock().unwrap().disconnect(b.player_id);
    let mut off = vec![0x49, 2, 1, 0];
    off.extend(entry_bytes("FriendB", -1, 0));
    assert_eq!(go(&[0x49, 1]), vec![off]);
    let mut gone = vec![0x49, 4, 0];
    gone.extend(entry_bytes("FriendB", -1, 0));
    assert_eq!(go(&req(4, "FriendB")), vec![gone]);
    assert_eq!(go(&req(4, "FriendB"))[0][2], 2);
    let mut big = vec![0x49, 2, 25, 0];
    big.extend(name("x"));
    assert!(go(&big).is_empty());
}

#[test]
fn list_is_capped_and_deleted_with_the_character() {
    let lobby = lobby();
    let a = player(&lobby, "CapOwner", 1, 60);
    let go = |p: &[u8]| process(&lobby, "CapOwner", &a, p);
    for i in 0..MAX_FRIENDS {
        let n = format!("Cap{i}");
        player(&lobby, &n, 1, 60);
        assert_eq!(go(&req(3, &n))[0][2], 0);
    }
    player(&lobby, "CapExtra", 1, 60);
    assert_eq!(go(&req(3, "CapExtra"))[0][2], 2);
    let db = lobby.db.lock().unwrap();
    assert_eq!(list(&db, "CapOwner", 0).unwrap().len(), MAX_FRIENDS);
    // Deleting a friend's character drops it from other lists too.
    crate::characters::delete(&db, "Cap0", 0, "Cap0").unwrap();
    assert_eq!(list(&db, "CapOwner", 0).unwrap().len(), MAX_FRIENDS - 1);
    crate::characters::delete(&db, "CapOwner", 0, "CapOwner").unwrap();
    assert!(list(&db, "CapOwner", 0).unwrap().is_empty());
}
