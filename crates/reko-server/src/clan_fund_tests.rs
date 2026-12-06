//! Clan NP fund: contribution, donation, refunds and grade.
use super::{
    string, synchronize,
    tests::{lobby, player},
};
use crate::{
    clan_fund::{self, Refusal, Rule},
    clan_ranking, clans,
    lobby::Lobby,
    quest_rewards::{self, State},
    world_entry::Session,
};

fn knights_clan(lobby: &Lobby, account: &str, name: &str) -> Session {
    let mut s = player(lobby, account, 1, 80);
    s.position.zone = 1;
    synchronize(lobby, account, &mut s);
    let mut p = vec![0x3c, 1];
    string(&mut p, name);
    clans::process(lobby, account, &mut s, &p);
    assert_ne!(s.clan.id, 0);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO clan_progress VALUES(?1,2,0) ON CONFLICT(clan_id) DO UPDATE SET rank=2",
            [s.clan.id],
        )
        .unwrap();
    synchronize(lobby, account, &mut s);
    s
}

fn join(lobby: &Lobby, account: &str, clan: u16) -> Session {
    let mut s = player(lobby, account, 1, 80);
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO clan_members VALUES(?1,0,?2,4)",
            rusqlite::params![account, clan],
        )
        .unwrap();
    synchronize(lobby, account, &mut s);
    s
}

fn set_np(lobby: &Lobby, account: &str, np: u32) {
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO character_quest_rewards VALUES(?1,0,0,?2,0) ON CONFLICT(account,slot) DO UPDATE SET loyalty=excluded.loyalty",
            rusqlite::params![account, np],
        )
        .unwrap();
}

fn totals(lobby: &Lobby, account: &str) -> quest_rewards::Totals {
    quest_rewards::load(&lobby.db.lock().unwrap(), account, 0).unwrap()
}

fn fund(lobby: &Lobby, clan: u16) -> u32 {
    clan_fund::balance(&lobby.db.lock().unwrap(), clan).unwrap()
}

fn donated(lobby: &Lobby, account: &str) -> Option<u32> {
    lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT donated FROM clan_donations WHERE account=?1",
            [account],
            |r| r.get(0),
        )
        .ok()
}

#[test]
fn contribution_amounts_follow_member_count_and_never_exceed_the_gain() {
    let by_count: Vec<u32> = [1, 5, 6, 10, 11, 15, 16, 20, 21, 25, 26, 30, 31, 36]
        .iter()
        .map(|n| clan_fund::per_gain(*n))
        .collect();
    assert_eq!(by_count, [1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7]);
    let rule = Rule {
        clan: 1,
        per_gain: 7,
    };
    assert_eq!(
        (rule.take(0), rule.take(1), rule.take(3), rule.take(100)),
        (0, 1, 3, 7)
    );
}

#[test]
fn gains_of_knights_clan_members_feed_the_fund_but_not_monthly_np() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "FundChief", "FundClan");
    let member = join(&lobby, "FundMember", chief.clan.id);
    let db = lobby.db.lock().unwrap();
    let mut state = State::new(&db, "FundMember", &member).unwrap();
    state.gain(900002000, 50).unwrap();
    state.gain(900002000, 1).unwrap();
    assert_eq!((state.totals.loyalty, state.totals.monthly), (349, 51));
    state.save(&db, "FundMember", 0).unwrap();
    drop(db);
    assert_eq!(fund(&lobby, chief.clan.id), 2);
    assert_eq!(donated(&lobby, "FundMember"), Some(2));
    assert_eq!(totals(&lobby, "FundMember").monthly, 51);
}

#[test]
fn large_clans_pay_more_and_the_cap_is_the_gain() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "BigChief", "BigClan");
    for i in 0..30 {
        join(&lobby, &format!("Big{i}"), chief.clan.id);
    }
    let db = lobby.db.lock().unwrap();
    assert_eq!(clan_fund::contribute(&db, "Big0", 0, 100).unwrap(), 7);
    assert_eq!(clan_fund::contribute(&db, "Big0", 0, 3).unwrap(), 3);
    assert_eq!(clan_fund::contribute(&db, "Big0", 0, 0).unwrap(), 0);
    drop(db);
    assert_eq!(fund(&lobby, chief.clan.id), 10);
}

#[test]
fn training_clans_and_the_off_switch_pay_nothing() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "OffChief", "OffClan");
    let db = lobby.db.lock().unwrap();
    assert_eq!(clan_fund::contribute(&db, "OffChief", 0, 20).unwrap(), 1);
    db.execute("UPDATE clan_funds SET auto_contribution=0", [])
        .unwrap();
    assert_eq!(clan_fund::contribute(&db, "OffChief", 0, 20).unwrap(), 0);
    db.execute("UPDATE clan_funds SET auto_contribution=1", [])
        .unwrap();
    db.execute("UPDATE clan_progress SET rank=1", []).unwrap();
    assert_eq!(clan_fund::contribute(&db, "OffChief", 0, 20).unwrap(), 0);
    assert_eq!(clan_fund::contribute(&db, "Nobody", 0, 20).unwrap(), 0);
    let mut state = State::new(&db, "OffChief", &chief).unwrap();
    state.gain(900002000, 20).unwrap();
    assert_eq!(state.totals.loyalty, 320);
    drop(db);
    assert_eq!(fund(&lobby, chief.clan.id), 1);
}

#[test]
fn donation_rules_keep_a_thousand_and_change_nothing_when_refused() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "DonChief", "DonClan");
    let id = chief.clan.id;
    set_np(&lobby, "DonChief", 1500);
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        clan_fund::donate(&db, "DonChief", 0, 0).unwrap(),
        Err(Refusal::Amount)
    );
    assert_eq!(
        clan_fund::donate(&db, "DonChief", 0, 2000).unwrap(),
        Err(Refusal::TooMuch)
    );
    assert_eq!(
        clan_fund::donate(&db, "DonChief", 0, 501).unwrap(),
        Err(Refusal::KeepMinimum)
    );
    let done = clan_fund::donate(&db, "DonChief", 0, 500).unwrap().unwrap();
    assert_eq!((done.totals.loyalty, done.fund), (1000, 500));
    assert_eq!(
        clan_fund::donate(&db, "DonChief", 0, 1).unwrap(),
        Err(Refusal::KeepMinimum)
    );
    db.execute("UPDATE character_quest_rewards SET monthly=77", [])
        .unwrap();
    db.execute("UPDATE character_quest_rewards SET loyalty=5000", [])
        .unwrap();
    clan_fund::donate(&db, "DonChief", 0, 1000)
        .unwrap()
        .unwrap();
    drop(db);
    assert_eq!(totals(&lobby, "DonChief").monthly, 77);
    assert_eq!(
        (fund(&lobby, id), donated(&lobby, "DonChief")),
        (1500, Some(1500))
    );
    // Training clans and clanless characters cannot donate.
    let loner = player(&lobby, "DonLoner", 1, 80);
    set_np(&lobby, "DonLoner", 5000);
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        clan_fund::donate(&db, "DonLoner", 0, 100).unwrap(),
        Err(Refusal::NoClan)
    );
    db.execute("UPDATE clan_progress SET rank=1", []).unwrap();
    assert_eq!(
        clan_fund::donate(&db, "DonChief", 0, 100).unwrap(),
        Err(Refusal::NotKnights)
    );
    drop((db, loner));
    assert_eq!(totals(&lobby, "DonLoner").loyalty, 5000);
}

#[test]
fn donation_is_atomic() {
    let lobby = lobby();
    knights_clan(&lobby, "AtomChief", "AtomClan");
    set_np(&lobby, "AtomChief", 5000);
    let db = lobby.db.lock().unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_donation BEFORE INSERT ON clan_donations BEGIN SELECT RAISE(ABORT,'test failure'); END;",
    )
    .unwrap();
    assert!(clan_fund::donate(&db, "AtomChief", 0, 2000).is_err());
    drop(db);
    assert_eq!(totals(&lobby, "AtomChief").loyalty, 5000);
    assert_eq!(donated(&lobby, "AtomChief"), None);
}

#[test]
fn chat_commands_donate_list_and_switch_the_method() {
    let lobby = lobby();
    let mut chief = knights_clan(&lobby, "CmdChief", "CmdClan");
    let mut member = join(&lobby, "CmdMember", chief.clan.id);
    set_np(&lobby, "CmdMember", 4000);
    let text = |p: &Vec<Vec<u8>>| {
        p.iter()
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .collect::<Vec<_>>()
            .join("|")
    };
    let out = clan_fund::command(&lobby, "CmdMember", &mut member, b"/donate 2500").unwrap();
    assert_eq!(out[0][..2], [0x2a, 1]);
    assert!(text(&out).contains("clan fund: 2500"), "{}", text(&out));
    assert_eq!(member.rewards.loyalty, 1500);
    let out = clan_fund::command(&lobby, "CmdMember", &mut member, b"donate 600").unwrap();
    assert!(text(&out).contains("keep at least 1000"));
    let out = clan_fund::command(&lobby, "CmdMember", &mut member, b"/donate x").unwrap();
    assert!(text(&out).contains("Usage"));
    let out = clan_fund::command(&lobby, "CmdMember", &mut member, b"donations").unwrap();
    let listing = text(&out);
    assert!(listing.contains("Clan fund: 2500"), "{listing}");
    assert!(listing.find("CmdMember: 2500").unwrap() < listing.find("CmdChief: 0").unwrap());
    // Only the chief changes the point method.
    let out =
        clan_fund::command(&lobby, "CmdMember", &mut member, b"/clancontribution off").unwrap();
    assert!(text(&out).contains("Only the clan chief"));
    let out = clan_fund::command(&lobby, "CmdChief", &mut chief, b"/clancontribution off").unwrap();
    assert!(text(&out).contains("now off"));
    assert_eq!(
        clan_fund::contribute(&lobby.db.lock().unwrap(), "CmdMember", 0, 9).unwrap(),
        0
    );
    assert!(clan_fund::command(&lobby, "CmdMember", &mut member, b"hello").is_none());
    // The handler takes the text after the `cmd` prefix (see chat::player_command).
    let out = clan_fund::command(&lobby, "CmdMember", &mut member, b"donate 5").unwrap();
    assert!(text(&out).contains("Donated 5 NP"), "{}", text(&out));
}

#[test]
fn leaving_refunds_thirty_percent_to_online_and_offline_members() {
    let lobby = lobby();
    let mut chief = knights_clan(&lobby, "RefChief", "RefClan");
    let id = chief.clan.id;
    let mut online = join(&lobby, "RefOnline", id);
    let _offline = join(&lobby, "RefOffline", id);
    let mut leaver = join(&lobby, "RefLeaver", id);
    for account in ["RefOnline", "RefOffline", "RefLeaver"] {
        set_np(&lobby, account, 3000);
        let db = lobby.db.lock().unwrap();
        clan_fund::donate(&db, account, 0, 1000).unwrap().unwrap();
    }
    assert_eq!(fund(&lobby, id), 3000);
    synchronize(&lobby, "RefOnline", &mut online);
    // Withdraw: 30% of 1000 returns, the record and the share of the fund go.
    clans::process(&lobby, "RefLeaver", &mut leaver, &[0x3c, 3]);
    assert_eq!(leaver.clan.id, 0);
    assert_eq!(leaver.rewards.loyalty, 2300);
    assert_eq!(totals(&lobby, "RefLeaver").loyalty, 2300);
    assert_eq!(
        (fund(&lobby, id), donated(&lobby, "RefLeaver")),
        (2700, None)
    );
    // Kick an online member: save, hub copy and a pending reload.
    let mut p = vec![0x3c, 4];
    string(&mut p, "RefOnline");
    clans::process(&lobby, "RefChief", &mut chief, &p);
    assert_eq!(totals(&lobby, "RefOnline").loyalty, 2300);
    {
        let hub = lobby.social.lock().unwrap();
        assert_eq!(hub.players[&online.player_id].s.rewards.loyalty, 2300);
        assert!(hub.progress_refresh.contains(&online.player_id));
    }
    synchronize(&lobby, "RefOnline", &mut online);
    assert_eq!(online.rewards.loyalty, 2300);
    assert_eq!(fund(&lobby, id), 2400);
    // Kick a member who is not connected: the save changes.
    lobby
        .social
        .lock()
        .unwrap()
        .players
        .retain(|_, p| p.account != "RefOffline");
    let mut p = vec![0x3c, 4];
    string(&mut p, "RefOffline");
    clans::process(&lobby, "RefChief", &mut chief, &p);
    assert_eq!(totals(&lobby, "RefOffline").loyalty, 2300);
    assert_eq!(
        (fund(&lobby, id), donated(&lobby, "RefOffline")),
        (2100, None)
    );
}

#[test]
fn a_refund_never_takes_more_from_the_fund_than_the_member_can_hold() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "CapChief", "CapClan");
    let id = chief.clan.id;
    let mut leaver = join(&lobby, "CapLeaver", id);
    set_np(&lobby, "CapLeaver", 3000);
    {
        let db = lobby.db.lock().unwrap();
        clan_fund::donate(&db, "CapLeaver", 0, 1000)
            .unwrap()
            .unwrap();
    }
    // 30% of 1000 is 300, but only 10 NP fit under the cap.
    set_np(&lobby, "CapLeaver", 2_100_000_000 - 10);
    clans::process(&lobby, "CapLeaver", &mut leaver, &[0x3c, 3]);
    assert_eq!(totals(&lobby, "CapLeaver").loyalty, 2_100_000_000);
    assert_eq!(
        (fund(&lobby, id), donated(&lobby, "CapLeaver")),
        (990, None)
    );
}

#[test]
fn disband_refunds_every_member_and_removes_the_fund() {
    let lobby = lobby();
    let mut chief = knights_clan(&lobby, "DisChief", "DisClan");
    let id = chief.clan.id;
    let member = join(&lobby, "DisMember", id);
    let _offline = join(&lobby, "DisOffline", id);
    for account in ["DisChief", "DisMember", "DisOffline"] {
        set_np(&lobby, account, 3000);
        clan_fund::donate(&lobby.db.lock().unwrap(), account, 0, 2000)
            .unwrap()
            .unwrap();
    }
    lobby
        .social
        .lock()
        .unwrap()
        .players
        .retain(|_, p| p.account != "DisOffline");
    clans::process(&lobby, "DisChief", &mut chief, &[0x3c, 5]);
    for account in ["DisChief", "DisMember", "DisOffline"] {
        assert_eq!(totals(&lobby, account).loyalty, 1000 + 600, "{account}");
    }
    assert_eq!(chief.rewards.loyalty, 1600);
    assert_eq!(
        lobby.social.lock().unwrap().players[&member.player_id]
            .s
            .rewards
            .loyalty,
        1600
    );
    let db = lobby.db.lock().unwrap();
    let rows: i64 = db
        .query_row(
            "SELECT (SELECT count(*) FROM clan_funds)+(SELECT count(*) FROM clan_donations)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn clan_grade_and_ranking_include_the_fund() {
    let lobby = lobby();
    let chief = knights_clan(&lobby, "GradeChief", "GradeClan");
    let id = chief.clan.id;
    set_np(&lobby, "GradeChief", 10_000);
    let db = lobby.db.lock().unwrap();
    assert_eq!(clans::load(&db, "GradeChief", 0).unwrap().grade, 5);
    db.execute(
        "INSERT INTO clan_funds(clan_id,balance) VALUES(?1,70000)",
        [id],
    )
    .unwrap();
    assert_eq!(clans::load(&db, "GradeChief", 0).unwrap().grade, 4);
    clan_ranking::refresh(&db).unwrap();
    let (grade, points): (u8, u64) = db
        .query_row(
            "SELECT grade,points FROM clan_ranks WHERE clan_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((grade, points), (4, 80_000));
}
