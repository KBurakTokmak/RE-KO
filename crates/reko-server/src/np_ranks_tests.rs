//! NP rank symbols, monthly reset and knight stipend rules.
use crate::np_ranks::*;
use rusqlite::{Connection, params};

fn entry(name: &str, nation: u8, loyalty: u32, monthly: u32) -> Entry {
    Entry {
        account: name.to_lowercase(),
        slot: 0,
        name: name.into(),
        nation,
        loyalty,
        monthly,
    }
}

fn db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    crate::database::initialize(&db).unwrap();
    db
}

fn character(db: &Connection, account: &str, race: u8, loyalty: u32, monthly: u32) {
    crate::characters::ensure_account(db, account).unwrap();
    db.execute(
        "INSERT INTO lobby_characters VALUES (?1,0,?1,?2,101,0,0,?3)",
        params![account, race, [60u8, 60, 60, 60, 60].as_slice()],
    )
    .unwrap();
    db.execute(
        "UPDATE character_quest_rewards SET loyalty=?2,monthly=?3 WHERE account=?1",
        params![account, loyalty, monthly],
    )
    .unwrap();
}

#[test]
fn ranks_split_nations_order_ties_by_name_and_cut_at_one_hundred() {
    let mut all = vec![
        entry("Bravo", 1, 500, 0),
        entry("alpha", 1, 500, 7),
        entry("Elmo", 2, 10, 20),
        entry("Zero", 1, 0, 0),
    ];
    for i in 0..120 {
        all.push(entry(&format!("K{i:03}"), 1, 400 - i, 0));
    }
    let r = rank(&all);
    assert_eq!(r[&("alpha".into(), 0)], (Some(1), Some(1)));
    assert_eq!(r[&("bravo".into(), 0)], (Some(2), None));
    assert_eq!(r[&("elmo".into(), 0)], (Some(1), Some(1)));
    assert_eq!(r[&("k000".into(), 0)], (Some(3), None));
    assert_eq!(r[&("k097".into(), 0)], (Some(100), None));
    assert!(!r.contains_key(&("k098".into(), 0)));
    assert!(!r.contains_key(&("zero".into(), 0)));
}

#[test]
fn total_rank_hides_monthly_and_unranked_is_minus_one() {
    assert_eq!(symbol_bytes((Some(3), Some(1))), [3, UNRANKED]);
    assert_eq!(symbol_bytes((None, Some(42))), [UNRANKED, 42]);
    assert_eq!(symbol_bytes((None, None)), [UNRANKED, UNRANKED]);
}

#[test]
fn refresh_excludes_admins_and_replaces_stale_rows() {
    let db = db();
    character(&db, "karus", 1, 900, 50);
    character(&db, "elmo", 12, 100, 0);
    character(&db, "staff", 1, 99999, 9999);
    db.execute("INSERT INTO character_privileges VALUES ('staff',0,1)", [])
        .unwrap();
    refresh(&db).unwrap();
    assert_eq!(load(&db, "KARUS", 0).unwrap(), (Some(1), Some(1)));
    assert_eq!(load(&db, "elmo", 0).unwrap(), (Some(1), None));
    assert_eq!(load(&db, "staff", 0).unwrap(), (None, None));
    db.execute("UPDATE character_quest_rewards SET monthly=0", [])
        .unwrap();
    refresh(&db).unwrap();
    assert_eq!(load(&db, "karus", 0).unwrap(), (Some(1), None));
}

#[test]
fn monthly_reset_runs_once_per_month_and_never_on_first_start() {
    let db = db();
    character(&db, "karus", 1, 900, 50);
    let monthly = |db: &Connection| -> u32 {
        db.query_row("SELECT monthly FROM character_quest_rewards", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert!(!reset_monthly_if_due(&db, "2026-11").unwrap());
    assert_eq!(monthly(&db), 50);
    assert!(!reset_monthly_if_due(&db, "2026-11").unwrap());
    assert!(reset_monthly_if_due(&db, "2026-12").unwrap());
    assert_eq!(monthly(&db), 0);
    db.execute("UPDATE character_quest_rewards SET monthly=5", [])
        .unwrap();
    // A restart in the same month keeps the new month's points.
    assert!(!reset_monthly_if_due(&db, "2026-12").unwrap());
    assert_eq!(monthly(&db), 5);
    let local = chrono::NaiveDate::from_ymd_opt(2027, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    assert_eq!(month_key(local), "2027-01");
}

#[test]
fn stipend_tiers_follow_1453_and_pay_once_per_day_per_kind() {
    assert_eq!(
        [1, 2, 4, 5, 10, 11, 40, 41, 100, 101].map(stipend),
        [
            1_000_000, 700_000, 700_000, 500_000, 500_000, 300_000, 300_000, 200_000, 200_000, 0
        ]
    );
    let db = db();
    character(&db, "karus", 1, 900, 0);
    refresh(&db).unwrap();
    let now = 1_800_000_000;
    assert_eq!(claim(&db, "karus", 0, true, now).unwrap(), Claim::NoRank);
    assert_eq!(
        claim(&db, "karus", 0, false, now).unwrap(),
        Claim::Granted(1_000_000)
    );
    assert_eq!(
        claim(&db, "karus", 0, false, now + 1440 * 60).unwrap(),
        Claim::AlreadyTaken
    );
    assert_eq!(
        claim(&db, "karus", 0, false, now + 1441 * 60).unwrap(),
        Claim::Granted(1_000_000)
    );
    assert_eq!(Claim::AlreadyTaken.code(), 2);
}

#[test]
fn reset_tick_updates_online_copies_and_sends_loyalty() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    {
        let db = lobby.db.lock().unwrap();
        db.execute(
            "UPDATE character_quest_rewards SET loyalty=700,monthly=40",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO world_np_monthly_reset VALUES (1,'2026-10')",
            [],
        )
        .unwrap();
    }
    s.rewards.monthly = 40;
    lobby.social.lock().unwrap().synchronize("test", &s);
    let now = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
        .unwrap()
        .and_hms_opt(0, 1, 0)
        .unwrap();
    assert!(tick(&lobby, now, false).unwrap());
    assert!(!tick(&lobby, now, true).unwrap());
    let mut hub = lobby.social.lock().unwrap();
    assert_eq!(hub.players[&s.player_id].s.rewards.monthly, 0);
    assert!(hub.progress_refresh.contains(&s.player_id));
    let mut expected = vec![0x2a, 1];
    expected.extend(700u32.to_le_bytes());
    expected.extend(0u32.to_le_bytes());
    assert!(hub.take_queue(s.player_id).contains(&expected));
    drop(hub);
    let db = lobby.db.lock().unwrap();
    assert_eq!(load(&db, "test", 0).unwrap(), (Some(1), None));
}

#[test]
fn login_and_region_packets_carry_the_rank_bytes() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    let unranked = s.my_info(&lobby.bootstrap);
    s.np_rank = symbol_bytes((None, Some(7)));
    let ranked = s.my_info(&lobby.bootstrap);
    let changes: Vec<_> = unranked
        .iter()
        .zip(&ranked)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, (a, b))| (i, *a, *b))
        .collect();
    assert_eq!(changes.len(), 1);
    assert_eq!((changes[0].1, changes[0].2), (UNRANKED, 7));
    // Total rank sits right after the authority byte, monthly after it.
    assert_eq!(ranked[changes[0].0 - 1], UNRANKED);
    let mut hub = lobby.social.lock().unwrap();
    s.np_rank = [5, UNRANKED];
    hub.synchronize("test", &s);
    let p = hub.user_in(s.player_id);
    let tail = 1 + 8 * 7 + 2 * 7;
    assert_eq!(&p[p.len() - tail - 4..p.len() - tail], &[0, 0, 5, UNRANKED]);
}

#[test]
fn bots_are_ranked_with_the_players_once_they_have_won_points() {
    let db = db();
    character(&db, "karus", 1, 500, 50);
    character(&db, "fresh", 1, 300, 0);
    for (name, total, monthly) in [("Aaa", 300, 0), ("Best", 900, 40), ("Loser", 200, 60)] {
        db.execute(
            "INSERT INTO natural_bots(name,nation,race,class,job,face,hair,level,zone,x,z)
             VALUES(?1,1,1,101,1,0,0,60,1,0,0)",
            [name],
        )
        .unwrap();
        db.execute(
            "INSERT INTO natural_bot_points(name,total,monthly) VALUES(?1,?2,?3)",
            params![name, total, monthly],
        )
        .unwrap();
    }
    refresh(&db).unwrap();
    let ranks = |name: &str| -> Ranks {
        db.query_row(
            "SELECT overall_rank,monthly_rank FROM natural_bot_points WHERE name=?1",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(ranks("best"), (Some(1), Some(3)));
    assert_eq!(load(&db, "karus", 0).unwrap(), (Some(2), Some(2)));
    assert_eq!(load(&db, "fresh", 0).unwrap(), (Some(3), None));
    assert_eq!(ranks("Aaa"), (None, None));
    assert_eq!(ranks("Loser"), (None, Some(1)));

    // The clerk pays both kinds, each once a day.
    let mut book = crate::bot_points::Book::default();
    book.load(&db).unwrap();
    let now = 1_800_000_000;
    assert_eq!(book.stipend("BEST", now), 1_000_000 + 700_000);
    assert_eq!(book.stipend("Best", now + 1440 * 60), 0);
    assert_eq!(book.stipend("Best", now + 1441 * 60), 1_700_000);
    assert_eq!(book.stipend("Aaa", now), 0);

    reset_monthly_if_due(&db, "2026-11").unwrap();
    reset_monthly_if_due(&db, "2026-12").unwrap();
    refresh(&db).unwrap();
    assert_eq!(ranks("Best"), (Some(1), None));
}
