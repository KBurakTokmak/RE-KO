use super::*;
use crate::social::tests::{lobby, player};

fn text(out: &mut Vec<u8>, s: &str) {
    out.push(s.len() as u8);
    out.extend(s.as_bytes());
}

fn mail(to: &str, subject: &str, body: &str, attach: Option<(u32, u8, u32)>) -> Vec<u8> {
    let mut p = vec![0x6a, 6, SEND];
    text(&mut p, to);
    text(&mut p, subject);
    match attach {
        None => p.push(1),
        Some((item, slot, coins)) => {
            p.push(2);
            p.extend(item.to_le_bytes());
            p.push(slot);
            p.extend(coins.to_le_bytes());
        }
    }
    text(&mut p, body);
    p
}

fn code(replies: &[Vec<u8>], sub: u8) -> u8 {
    let r = replies
        .iter()
        .find(|r| r[..3] == [0x6a, 6, sub])
        .expect("reply");
    r[3]
}

fn first_id(db: &Connection) -> u32 {
    db.query_row("SELECT min(id) FROM character_letters", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn text_letters_follow_native_layouts_and_rules() {
    let lobby = lobby();
    let mut a = player(&lobby, "MailA", 1, 60);
    let mut b = player(&lobby, "MailB", 1, 60);
    let (ida, idb) = (a.player_id, b.player_id);
    let _ = ida;
    // Category 5 duplicates are ignored.
    assert!(process(&lobby, "MailA", &mut a, &[0x6a, 5, UNREAD]).is_empty());
    assert_eq!(
        process(&lobby, "MailB", &mut b, &[0x6a, 6, UNREAD]),
        vec![vec![0x6a, 6, 1, 0]]
    );
    // Failures: self, unknown, empty and oversized fields, postage.
    let go = |s: &mut Session, p: Vec<u8>| process(&lobby, "MailA", s, &p);
    assert_eq!(code(&go(&mut a, mail("mailA", "s", "t", None)), SEND), SELF);
    assert_eq!(
        code(&go(&mut a, mail("Nobody", "s", "t", None)), SEND),
        FAILED
    );
    assert_eq!(
        code(&go(&mut a, mail("MailB", "", "t", None)), SEND),
        FAILED
    );
    assert_eq!(
        code(&go(&mut a, mail("MailB", &"s".repeat(32), "t", None)), SEND),
        FAILED
    );
    assert_eq!(
        code(
            &go(&mut a, mail("MailB", "s", &"t".repeat(129), None)),
            SEND
        ),
        FAILED
    );
    assert_eq!(
        code(&go(&mut a, mail("MailB", "s", "t", Some((0, 0, 0)))), SEND),
        FAILED
    );
    a.coins = 4999;
    assert_eq!(
        code(&go(&mut a, mail("MailB", "s", "t", None)), SEND),
        NO_POSTAGE
    );
    a.coins = 1_000_000;
    assert_eq!(
        code(
            &go(&mut a, mail("MailB", "s", "t", Some((0, 0, 100_000_001)))),
            SEND
        ),
        COIN_LIMIT
    );
    assert_eq!(
        code(
            &go(&mut a, mail("MailB", "s", "t", Some((0, 0, 999_999)))),
            SEND
        ),
        NO_COINS
    );
    // Case-insensitive recipient; postage charged; recipient alerted live.
    let sent = go(&mut a, mail("mailb", "Hello", "Body text", None));
    assert_eq!(code(&sent, SEND), 1);
    assert_eq!(a.coins, 1_000_000 - POSTAGE);
    assert_eq!(
        lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT coins FROM character_wallets WHERE account='MailA'",
                [],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
        1_000_000 - POSTAGE
    );
    let queued = lobby.social.lock().unwrap().take_queue(idb);
    assert!(queued.contains(&vec![0x6a, 6, 1, 1]));
    // Unread count, list, read, history.
    assert_eq!(
        process(&lobby, "MailB", &mut b, &[0x6a, 6, UNREAD])[0],
        vec![0x6a, 6, 1, 1]
    );
    let listed = process(&lobby, "MailB", &mut b, &[0x6a, 6, LIST]).remove(0);
    let id = first_id(&lobby.db.lock().unwrap());
    let mut expected = vec![0x6a, 6, LIST, 1, 1];
    expected.extend(id.to_le_bytes());
    expected.push(1);
    text(&mut expected, "Hello");
    text(&mut expected, "MailA");
    expected.push(1);
    assert_eq!(listed[..expected.len()], expected[..]);
    let tail = &listed[expected.len()..];
    assert_eq!(tail.len(), 5);
    assert_eq!(tail[4], 7);
    let mut ask = vec![0x6a, 6, READ];
    ask.extend(id.to_le_bytes());
    let read = process(&lobby, "MailB", &mut b, &ask).remove(0);
    let mut want = vec![0x6a, 6, READ, 1];
    want.extend(id.to_le_bytes());
    text(&mut want, "Body text");
    assert_eq!(read, want);
    // Someone else's letter cannot be read or deleted.
    assert_eq!(
        process(&lobby, "MailA", &mut a, &ask),
        vec![vec![0x6a, 6, READ, 0]]
    );
    let mut del = vec![0x6a, 6, DELETE, 1];
    del.extend(id.to_le_bytes());
    process(&lobby, "MailA", &mut a, &del);
    assert_eq!(
        process(&lobby, "MailB", &mut b, &[0x6a, 6, UNREAD])[0][3],
        0
    );
    let old = process(&lobby, "MailB", &mut b, &[0x6a, 6, HISTORY]).remove(0);
    assert_eq!(old[3..5], [1, 1]);
    assert_eq!(
        process(&lobby, "MailB", &mut b, &del),
        vec![{
            let mut r = vec![0x6a, 6, DELETE, 1];
            r.extend(id.to_le_bytes());
            r
        }]
    );
    let old = process(&lobby, "MailB", &mut b, &[0x6a, 6, HISTORY]).remove(0);
    assert_eq!(old[4], 0);
    // More than five deletions is refused.
    assert_eq!(
        process(&lobby, "MailB", &mut b, &[0x6a, 6, DELETE, 6]),
        vec![vec![0x6a, 6, DELETE, 0xfd]]
    );
}

#[test]
fn mailbox_is_limited_and_follows_character_deletion_and_rename() {
    let lobby = lobby();
    let mut a = player(&lobby, "BoxA", 1, 60);
    let _b = player(&lobby, "BoxB", 1, 60);
    for i in 0..MAILBOX_LIMIT {
        let r = process(
            &lobby,
            "BoxA",
            &mut a,
            &mail("BoxB", "s", &format!("{i}"), None),
        );
        assert_eq!(code(&r, SEND), 1);
    }
    let r = process(&lobby, "BoxA", &mut a, &mail("BoxB", "s", "x", None));
    assert_eq!(code(&r, SEND), BOX_FULL);
    assert_eq!(a.coins, 1_000_000 - 10 * POSTAGE);
    let db = lobby.db.lock().unwrap();
    // Sender deletion keeps the letters but drops the return address.
    crate::characters::delete(&db, "BoxA", 0, "BoxA").unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*),count(sender_account) FROM character_letters",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        )
        .unwrap(),
        (10, 0)
    );
    // Recipient deletion removes the letters.
    crate::characters::delete(&db, "BoxB", 0, "BoxB").unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM character_letters", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn unread_letters_return_to_the_sender_then_disappear() {
    let lobby = lobby();
    let mut a = player(&lobby, "RetA", 1, 60);
    let mut b = player(&lobby, "RetB", 1, 60);
    process(
        &lobby,
        "RetA",
        &mut a,
        &mail("RetB", "s", "t", Some((0, 0, 700))),
    );
    assert_eq!(a.coins, 1_000_000 - POSTAGE - 700);
    {
        let db = lobby.db.lock().unwrap();
        db.execute("UPDATE character_letters SET sent_at=sent_at-?1", [8 * DAY])
            .unwrap();
    }
    assert_eq!(process(&lobby, "RetB", &mut b, &[0x6a, 6, UNREAD])[0][3], 0);
    let back = process(&lobby, "RetA", &mut a, &[0x6a, 6, LIST]).remove(0);
    assert_eq!(back[4], 1);
    let id = first_id(&lobby.db.lock().unwrap());
    let mut take = vec![0x6a, 6, GET_ITEM];
    take.extend(id.to_le_bytes());
    // The sender can take the returned coins once.
    assert_eq!(code(&process(&lobby, "RetA", &mut a, &take), GET_ITEM), 1);
    assert_eq!(a.coins, 1_000_000 - POSTAGE);
    assert_eq!(
        code(&process(&lobby, "RetA", &mut a, &take), GET_ITEM),
        FAILED
    );
    assert_eq!(a.coins, 1_000_000 - POSTAGE);
    // A returned letter left unread another week is gone.
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_letters SET status=1,claimed=0,sent_at=sent_at-?1",
            [8 * DAY],
        )
        .unwrap();
    assert_eq!(process(&lobby, "RetA", &mut a, &[0x6a, 6, UNREAD])[0][3], 0);
    assert_eq!(
        lobby
            .db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM character_letters", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

fn catalog_items(lobby: &Lobby) -> (u32, u32, u32) {
    // (stackable, non-stackable tradable, untradable) item ids.
    let c = lobby.combat.as_ref().unwrap();
    let (mut stack, mut single, mut bound) = (0, 0, 0);
    for id in c.item_ids() {
        match trade::tradable(c, id) {
            Ok(true) if stack == 0 && trade::stack_limit(c, id) == 9999 => stack = id,
            Ok(false) if single == 0 => single = id,
            Err(_) if bound == 0 && id < ITEM_GOLD => bound = id,
            _ => {}
        }
        if stack != 0 && single != 0 && bound != 0 {
            break;
        }
    }
    (stack, single, bound)
}

#[test]
fn attachments_move_in_one_transaction_and_are_claimed_once() {
    let Some((lobby, mut a)) = crate::world_service_tests::setup() else {
        return;
    };
    let mut b = a.clone();
    b.player_id += 1;
    b.character.name = "MailPeer".into();
    {
        let mut db = lobby.db.lock().unwrap();
        crate::characters::ensure_account(&db, "peer").unwrap();
        crate::characters::set_nation(&db, "peer", 1).unwrap();
        crate::characters::create(&mut db, "peer", &b.character).unwrap();
        db.execute(
            "INSERT INTO character_wallets VALUES ('peer',0,1000000)",
            [],
        )
        .unwrap();
    }
    lobby.social.lock().unwrap().synchronize("peer", &b);
    let (stack, single, bound) = catalog_items(&lobby);
    assert!(stack != 0 && single != 0 && bound != 0);
    let put = |account: &str, slot: usize, id: u32, count: u16| {
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES (?1,0,?2,?3,100,?4)",
                params![account, slot, id, count],
            )
            .unwrap();
    };
    put("test", 3, stack, 7);
    put("test", 4, bound, 1);
    a.inventory[3] = starter::Item {
        flag: 0,
        id: stack,
        durability: 100,
        count: 7,
    };
    a.inventory[4] = starter::Item {
        flag: 0,
        id: bound,
        durability: 100,
        count: 1,
    };
    let go = |s: &mut Session, account: &str, p: Vec<u8>| process(&lobby, account, s, &p);
    // Wrong slot, untradeable item and short postage change nothing.
    assert_eq!(
        code(
            &go(
                &mut a,
                "test",
                mail("MailPeer", "s", "t", Some((stack, 9, 0)))
            ),
            SEND
        ),
        FAILED
    );
    assert_eq!(
        code(
            &go(
                &mut a,
                "test",
                mail("MailPeer", "s", "t", Some((bound, 4, 0)))
            ),
            SEND
        ),
        UNTRADEABLE
    );
    assert_eq!(a.coins, 1_000_000);
    // A sealed item cannot be mailed; unsealing it makes the same mail work.
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_inventory SET flag=4 WHERE account='test' AND inventory_slot=3",
            [],
        )
        .unwrap();
    a.inventory[3].flag = starter::FLAG_SEALED;
    assert_eq!(
        code(
            &go(
                &mut a,
                "test",
                mail("MailPeer", "s", "t", Some((stack, 3, 0)))
            ),
            SEND
        ),
        UNTRADEABLE
    );
    assert_eq!(a.coins, 1_000_000);
    assert_eq!(a.inventory[3].id, stack);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_inventory SET flag=0 WHERE account='test' AND inventory_slot=3",
            [],
        )
        .unwrap();
    a.inventory[3].flag = 0;
    // Item plus coins: whole stack leaves the bag, postage 10000.
    let sent = go(
        &mut a,
        "test",
        mail("MailPeer", "gift", "t", Some((stack, 3, 250))),
    );
    assert_eq!(code(&sent, SEND), 1);
    assert_eq!(a.coins, 1_000_000 - ITEM_POSTAGE - 250);
    assert_eq!(a.inventory[3], starter::Item::default());
    assert!(sent.iter().any(|p| p[0] == 0x3d) && sent.iter().any(|p| p[0] == 0x4a));
    {
        let db = lobby.db.lock().unwrap();
        assert_eq!(
            starter::inventory(&db, "test", 0).unwrap()[3],
            starter::Item::default()
        );
        assert_eq!(starter::coins(&db, "test", 0).unwrap(), a.coins);
    }
    // The list shows the attachment; reading keeps the letter new.
    let id = first_id(&lobby.db.lock().unwrap());
    let listed = go(&mut b, "peer", vec![0x6a, 6, LIST]).remove(0);
    let mut item = vec![2];
    item.extend(stack.to_le_bytes());
    item.extend(7u16.to_le_bytes());
    item.extend(250u32.to_le_bytes());
    assert!(listed.windows(item.len()).any(|w| w == item.as_slice()));
    let mut ask = vec![0x6a, 6, READ];
    ask.extend(id.to_le_bytes());
    go(&mut b, "peer", ask);
    assert_eq!(go(&mut b, "peer", vec![0x6a, 6, UNREAD])[0][3], 1);
    // Full bag: nothing is claimed and the letter stays claimable.
    for slot in 0..28 {
        put("peer", slot, single, 1);
        b.inventory[slot] = starter::Item {
            flag: 0,
            id: single,
            durability: 100,
            count: 1,
        };
    }
    b.combat.max_weight = u16::MAX;
    let mut take = vec![0x6a, 6, GET_ITEM];
    take.extend(id.to_le_bytes());
    assert_eq!(code(&go(&mut b, "peer", take.clone()), GET_ITEM), FAILED);
    assert_eq!(b.coins, 1_000_000);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM character_inventory WHERE account='peer' AND inventory_slot=5",
            [],
        )
        .unwrap();
    b.inventory[5] = starter::Item::default();
    b.combat.max_weight = 0;
    assert_eq!(code(&go(&mut b, "peer", take.clone()), GET_ITEM), FAILED);
    assert_eq!(b.inventory[5], starter::Item::default());
    b.combat.max_weight = u16::MAX;
    let claimed = go(&mut b, "peer", take.clone());
    assert_eq!(code(&claimed, GET_ITEM), 1);
    assert_eq!(
        b.inventory[5],
        starter::Item {
            flag: 0,
            id: stack,
            durability: 100,
            count: 7
        }
    );
    assert_eq!(b.coins, 1_000_000 + 250);
    // Replays grant nothing more, and the letter is now an ordinary old letter.
    assert_eq!(code(&go(&mut b, "peer", take), GET_ITEM), FAILED);
    assert_eq!(b.inventory[5].count, 7);
    assert_eq!(b.coins, 1_000_250);
    let old = go(&mut b, "peer", vec![0x6a, 6, HISTORY]).remove(0);
    assert_eq!(old[3..5], [1, 1]);
    assert_eq!(
        starter::coins(&lobby.db.lock().unwrap(), "peer", 0).unwrap(),
        1_000_250
    );
}

#[test]
fn heavy_stack_is_taken_in_parts_and_the_rest_stays_in_the_letter() {
    let Some((lobby, mut a)) = crate::world_service_tests::setup() else {
        return;
    };
    let c = lobby.combat.as_ref().unwrap();
    // A light stackable item: unit weight 1..=5.
    let (stack, unit) = c
        .item_ids()
        .filter(|id| *id < ITEM_GOLD && matches!(trade::tradable(c, *id), Ok(true)))
        .filter(|id| trade::stack_limit(c, *id) == 9999)
        .map(|id| {
            (
                id,
                i64::from(crate::combat::integer(c.item(id).unwrap().0, 18)),
            )
        })
        .find(|(_, w)| (1..=5).contains(w))
        .unwrap();
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_letters(account,slot,sender,subject,body,item_id,item_count,item_durability,coins,sent_at)
             VALUES ('test',0,'Peer',x'73',x'74',?1,100,100,50,?2)",
            params![stack, now()],
        )
        .unwrap();
    let id = first_id(&lobby.db.lock().unwrap());
    let mut take = vec![0x6a, 6, GET_ITEM];
    take.extend(id.to_le_bytes());
    let go = |s: &mut Session| process(&lobby, "test", s, &take);
    let remaining = || -> (u16, u32, bool) {
        lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT item_count,coins,claimed FROM character_letters WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    let carried = |s: &Session| -> u32 {
        s.inventory
            .iter()
            .filter(|i| i.id == stack)
            .map(|i| u32::from(i.count))
            .sum()
    };
    // Room for three units and a fraction: three are given, the rest stays.
    a.combat.max_weight = 0;
    let base = excess_weight(&lobby, &a, &a.inventory).unwrap();
    a.combat.max_weight = (base + 3 * unit + unit / 2) as u16;
    let coins = a.coins;
    let out = go(&mut a);
    assert_eq!(code(&out, GET_ITEM), 1);
    assert_eq!(carried(&a), 3);
    assert!(!overweight(&lobby, &a, &a.inventory).unwrap());
    assert_eq!(remaining(), (97, 0, false));
    assert_eq!(a.coins, coins + 50);
    // The view is refreshed with the remaining count, after the take reply.
    let at = out.iter().position(|r| r[..3] == [0x6a, 6, LIST]).unwrap();
    let reply_at = out
        .iter()
        .position(|r| r[..3] == [0x6a, 6, GET_ITEM])
        .unwrap();
    assert!(reply_at < at, "the list follows the take reply");
    let list = &out[at];
    assert!(list.windows(2).any(|w| w == 97u16.to_le_bytes()));
    // Not even one more unit fits: refused and unchanged.
    a.combat.max_weight = (base + 3 * unit + unit / 2) as u16;
    assert_eq!(code(&go(&mut a), GET_ITEM), FAILED);
    assert_eq!(carried(&a), 3);
    assert_eq!(remaining(), (97, 0, false));
    // With room for everything the rest is taken, the letter is claimed, and the
    // Noah is not paid twice.
    a.combat.max_weight = u16::MAX;
    assert_eq!(code(&go(&mut a), GET_ITEM), 1);
    assert_eq!(carried(&a), 100);
    assert_eq!(remaining(), (0, 0, true));
    assert_eq!(a.coins, coins + 50);
    assert_eq!(code(&go(&mut a), GET_ITEM), FAILED);
    assert_eq!(carried(&a), 100);
    let saved: u32 = lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT sum(count) FROM character_inventory WHERE account='test' AND item_id=?1",
            [stack],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(saved, 100);
}
