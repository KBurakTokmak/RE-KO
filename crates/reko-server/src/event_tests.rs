use super::*;
use chrono::NaiveDate;

fn date(weekday: Weekday) -> NaiveDate {
    let mut day = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
    while day.weekday() != weekday {
        day = day.succ_opt().unwrap();
    }
    day
}

fn at(weekday: Weekday, h: u32, m: u32, s: u32) -> NaiveDateTime {
    date(weekday).and_hms_opt(h, m, s).unwrap()
}

fn owner_schedule() -> Vec<Entry> {
    [
        r#"{"event":"temple","days":"daily","time":"22:15","level_min":60,"level_max":80,"chest":379156000,"waves":3,"fee":100000,"capacity":33}"#,
        r#"{"event":"temple","days":"daily","time":"23:30","level_min":45,"level_max":59,"chest":379155000,"waves":2,"fee":100000,"capacity":33}"#,
        r#"{"event":"lunar","days":["fri"],"time":"20:00","minutes":120,"zones":[61,62,64]}"#,
        r#"{"event":"darklunar","days":["thu"],"time":"20:00","minutes":120,"zones":[63],"level_min":35,"level_max":59,"invasion":false}"#,
        r#"{"event":"siege","days":["sun"],"time":"20:00","countdown_minutes":10,"minutes":60}"#,
    ]
    .iter()
    .enumerate()
    .map(|(i, row)| parse_entry(i as u32 + 1, row).unwrap().unwrap())
    .collect()
}

fn controller() -> Controller {
    let mut c = Controller {
        schedule: owner_schedule(),
        ..Controller::default()
    };
    for level in [2u8, 3] {
        c.waves.insert(
            level,
            (1..=56)
                .map(|stage| Wave {
                    stage,
                    sid: 1000 + u16::from(stage),
                    count: 2,
                    x: 126,
                    z: 126,
                    range: 45,
                })
                .collect(),
        );
    }
    c
}

/// Ticks once per second from `from` (exclusive) to `to` (inclusive).
fn run(c: &mut Controller, from: NaiveDateTime, to: NaiveDateTime) -> Vec<Action> {
    let mut actions = Vec::new();
    let mut now = from;
    while now < to {
        now += Duration::seconds(1);
        actions.extend(c.tick(now));
    }
    actions
}

fn texts(actions: &[Action]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Notice { text, .. }
            | Action::Announce(text)
            | Action::AnnounceTo { text, .. }
            | Action::AnnounceLog { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn schedule_rows_parse_owner_data_and_reject_invalid_rows() {
    let schedule = owner_schedule();
    assert_eq!(
        schedule[1].time,
        NaiveTime::from_hms_opt(23, 30, 0).unwrap()
    );
    assert!(
        matches!(&schedule[1].rule, Rule::Temple(r) if r.level_min == 45 && r.chest == 379155000)
    );
    assert_eq!(schedule[2].days, vec![Weekday::Fri]);
    assert!(matches!(&schedule[3].rule, Rule::War(r) if r.level_max == 59 && !r.invasion));
    assert!(
        matches!(&schedule[2].rule, Rule::War(r) if r.invasion && r.np_kill == 64 && r.nation_cap == 150)
    );
    assert!(
        parse_entry(9, r#"{"event":"siege","time":"20:00","enabled":false}"#)
            .unwrap()
            .is_none()
    );
    for bad in [
        r#"{"event":"snowwar","time":"20:00"}"#,
        r#"{"event":"lunar","time":"20:00","zones":[71]}"#,
        r#"{"event":"temple","time":"25:00"}"#,
        r#"{"event":"temple","time":"20:00","days":["someday"]}"#,
        r#"{"event":"temple","time":"20:00","level_min":70,"level_max":60}"#,
    ] {
        assert!(parse_entry(9, bad).is_err(), "{bad}");
    }
}

#[test]
fn waves_keep_the_first_row_of_each_stage_up_to_56() {
    let rows = (0..170u32).map(|i| {
        (
            i,
            serde_json::json!({"bLevel":3,"bStage":i / 3 + 1,"sSid":2000 + i,"sCount":1,"sPosX":126,"sPosZ":126,"bRange":45}),
        )
    });
    let waves = waves_from_rows(rows.rev());
    let list = &waves[&3];
    assert_eq!(list.len(), 56);
    assert_eq!((list[0].stage, list[0].sid), (1, 2000));
    assert_eq!((list[1].stage, list[1].sid), (2, 2003));
}

#[test]
fn scheduler_fires_on_local_time_without_replaying_startup_or_clock_jumps() {
    let mut c = controller();
    // The first tick only records the clock.
    assert!(c.tick(at(Weekday::Tue, 22, 15, 0)).is_empty());
    assert!(!c.running(Kind::Temple));
    let mut c = controller();
    c.tick(at(Weekday::Tue, 22, 9, 0));
    let actions = run(
        &mut c,
        at(Weekday::Tue, 22, 9, 0),
        at(Weekday::Tue, 22, 15, 0),
    );
    let notices = texts(&actions);
    assert_eq!(
        notices
            .iter()
            .filter(|t| t.contains("level 60~80 will start at 22:15"))
            .count(),
        3,
        "5 and 1 minute before, then 20 s: {notices:?}"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Announce(t) if t.ends_with("22:15 (in 1 minute).")))
    );
    assert!(c.running(Kind::Temple));
    assert_eq!(c.gates().temple.unwrap().level_min, 60);
    // A clock jump past the next start does not replay it.
    let mut c = controller();
    c.tick(at(Weekday::Tue, 23, 0, 0));
    assert!(c.tick(at(Weekday::Tue, 23, 40, 0)).is_empty());
    assert!(!c.running(Kind::Temple));
}

#[test]
fn weekly_wars_and_siege_start_only_on_their_days() {
    let mut c = controller();
    c.tick(at(Weekday::Wed, 19, 59, 0));
    run(
        &mut c,
        at(Weekday::Wed, 19, 59, 0),
        at(Weekday::Wed, 20, 1, 0),
    );
    assert!(c.gates().war.is_none() && c.gates().siege.is_none());
    let mut c = controller();
    c.tick(at(Weekday::Thu, 19, 54, 0));
    let actions = run(
        &mut c,
        at(Weekday::Thu, 19, 54, 0),
        at(Weekday::Thu, 20, 0, 0),
    );
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t == "The Dark Lunar War commences in 5 minutes.")
    );
    assert!(c.running(Kind::DarkLunar));
    assert_eq!(c.gates().war.unwrap().zone, 63);
    assert!(actions.contains(&Action::ArmWar { zone: 63 }));
    let mut c = controller();
    c.tick(at(Weekday::Fri, 19, 59, 59));
    c.tick(at(Weekday::Fri, 20, 0, 0));
    assert!(c.running(Kind::Lunar));
    let zone = c.gates().war.unwrap().zone;
    assert!([61, 62, 64].contains(&zone));
    let mut c = controller();
    c.tick(at(Weekday::Sun, 19, 59, 59));
    c.tick(at(Weekday::Sun, 20, 0, 0));
    assert_eq!(
        c.gates().siege,
        Some(SiegeGate {
            battle: false,
            owner: 0
        })
    );
}

#[test]
fn temple_signup_waves_clear_and_chest_follow_1453_timing() {
    let mut c = controller();
    let start = at(Weekday::Mon, 22, 15, 0);
    c.tick(start - Duration::seconds(1));
    c.tick(start);
    let gates = c.gates();
    assert!(gates.temple.as_ref().unwrap().entry_open);
    assert_eq!(gates.exit(TEMPLE_ZONE, 1, false), None);
    let actions = run(&mut c, start, start + Duration::seconds(300));
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t.contains("Monsters are appearing"))
    );
    assert!(
        !c.gates().temple.unwrap().entry_open,
        "sign-up closes with the first notice"
    );
    c.set_temple_alive(5);
    let actions = run(
        &mut c,
        start + Duration::seconds(300),
        start + Duration::seconds(374),
    );
    assert!(!actions.iter().any(|a| matches!(a, Action::SpawnWave(_))));
    let actions = run(
        &mut c,
        start + Duration::seconds(374),
        start + Duration::seconds(375 + 45 * 55),
    );
    let waves: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            Action::SpawnWave(w) => Some(w.stage),
            _ => None,
        })
        .collect();
    assert_eq!(waves, (1..=56).collect::<Vec<_>>());
    // Monsters still alive: no victory yet; the last stage needs 45 more seconds.
    let last = start + Duration::seconds(375 + 45 * 55);
    let actions = run(&mut c, last, last + Duration::seconds(60));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardZone { .. }))
    );
    c.set_temple_alive(0);
    let actions = run(
        &mut c,
        last + Duration::seconds(60),
        last + Duration::seconds(61),
    );
    assert!(actions.contains(&Action::RewardZone {
        zone: TEMPLE_ZONE,
        items: vec![(379156000, 1)],
        source: "forgotten-temple",
    }));
    let end = last + Duration::seconds(61);
    let actions = run(&mut c, end, end + Duration::seconds(30));
    assert!(actions.contains(&Action::Despawn(EventTag::Temple)));
    assert_eq!(c.gates().exit(TEMPLE_ZONE, 2, false), Some(Exit::Moradon));
    assert_eq!(c.gates().exit(TEMPLE_ZONE, 2, true), None, "admins stay");
}

/// Applies `actions` and ticks an administrator standing in `zone`; true when
/// the session moved out of the zone.
fn admin_moved_by(actions: Vec<Action>, zone: u8, name: &str) -> bool {
    let lobby = crate::social::tests::lobby();
    town_starts(&lobby);
    let mut s = crate::social::tests::player(&lobby, name, 1, 70);
    s.is_admin = true;
    s.skills.hp = 100;
    s.position = crate::movement::Position {
        zone,
        x: 1500,
        z: 1500,
        y: 0,
    };
    crate::social::synchronize(&lobby, name, &mut s);
    // The standing policy leaves administrators alone.
    assert!(
        crate::event_runtime::session_tick(&lobby, name, &mut s)
            .unwrap()
            .is_empty()
    );
    let mut c = controller();
    crate::event_runtime::apply(&lobby, &mut c, actions);
    let packets = crate::event_runtime::session_tick(&lobby, name, &mut s).unwrap();
    if packets.is_empty() {
        return false;
    }
    assert_eq!(packets[0][..3], [0x27, 3, 21], "to Moradon");
    // The kick is one-time: nothing marked remains.
    assert!(lobby.social.lock().unwrap().events.kicks.is_empty());
    true
}

#[test]
fn temple_end_and_stop_move_administrators_out_but_only_from_the_temple() {
    let start = at(Weekday::Mon, 23, 30, 0);
    // Failed run (killers never finish): the kick comes with the despawn.
    let mut c = controller();
    c.tick(start - Duration::seconds(1));
    c.tick(start);
    c.set_temple_alive(3);
    let failed = run(&mut c, start, start + Duration::seconds(3230));
    assert!(failed.contains(&Action::KickZone { zone: TEMPLE_ZONE }));
    assert!(admin_moved_by(failed.clone(), TEMPLE_ZONE, "failedadmin"));
    assert!(!admin_moved_by(failed, 21, "moradonadmin"));
    // Cleared run.
    let mut c = controller();
    let start = at(Weekday::Mon, 22, 15, 0);
    c.tick(start - Duration::seconds(1));
    c.tick(start);
    c.set_temple_alive(5);
    let last = start + Duration::seconds(375 + 45 * 55);
    run(&mut c, start, last + Duration::seconds(60));
    c.set_temple_alive(0);
    let end = last + Duration::seconds(60);
    let cleared = run(&mut c, end, end + Duration::seconds(32));
    assert!(cleared.contains(&Action::Despawn(EventTag::Temple)));
    assert!(admin_moved_by(cleared, TEMPLE_ZONE, "clearedadmin"));
    // Operator stop.
    let mut c = controller();
    let now = at(Weekday::Mon, 10, 0, 0);
    c.command("start temple 70", now);
    c.take_actions();
    c.command("stop temple", now);
    let stop = c.take_actions();
    assert!(stop.contains(&Action::KickZone { zone: TEMPLE_ZONE }));
    assert!(admin_moved_by(stop, TEMPLE_ZONE, "stopadmin"));
}

#[test]
fn uncleared_temple_fails_without_chests_and_clears_the_zone() {
    let mut c = controller();
    let start = at(Weekday::Mon, 23, 30, 0);
    c.tick(start - Duration::seconds(1));
    c.tick(start);
    assert_eq!(c.gates().temple.unwrap().level_min, 45);
    c.set_temple_alive(3);
    let actions = run(&mut c, start, start + Duration::seconds(3000));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardZone { .. }))
    );
    assert!(c.running(Kind::Temple));
    let actions = run(
        &mut c,
        start + Duration::seconds(3000),
        start + Duration::seconds(3030),
    );
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t.contains("Forgotten Temple is now over"))
    );
    let actions = run(
        &mut c,
        start + Duration::seconds(3030),
        start + Duration::seconds(3230),
    );
    assert!(actions.contains(&Action::Despawn(EventTag::Temple)));
    assert!(!c.running(Kind::Temple));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardZone { .. }))
    );
}

#[test]
fn three_keeper_kills_win_the_war_open_invasion_and_banish_losers() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let rule = match &c.schedule[2].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::Lunar, rule.clone(), 61, start).unwrap();
    assert!(
        c.start_war(Kind::Lunar, rule, 62, start).is_err(),
        "one war at a time"
    );
    c.take_actions();
    let gates = c.gates();
    assert_eq!(gates.exit(61, 1, false), None);
    assert_eq!(gates.exit(62, 1, false), Some(Exit::Home));
    assert_eq!(
        gates.exit(72, 1, false),
        Some(Exit::Home),
        "Ardream closes in war"
    );
    for zone in [31, 71, 73, 75] {
        assert_eq!(gates.exit(zone, 2, false), Some(Exit::Home), "zone {zone}");
    }
    assert_eq!(gates.exit(1, 2, false), Some(Exit::Home), "no invasion yet");
    assert_eq!(gates.war_np(61), Some((64, 50)));
    // Two El Morad NPCs and one Karus NPC are not decisive.
    c.war_npc_killed(2, 11042, "Kar", "Clan", start);
    c.war_npc_killed(1, 21042, "Elmo", "Other", start);
    c.war_npc_killed(2, 11047, "Kar", "Clan", start);
    assert!(c.gates().war.unwrap().loser.is_none());
    c.war_npc_killed(2, 11041, "Kar", "Clan", start);
    let actions = c.take_actions();
    let notices = texts(&actions);
    assert!(
        notices
            .iter()
            .any(|t| t.contains("gatekeeper is [Clan][Kar]"))
    );
    assert!(notices.iter().any(|t| t.starts_with("Karus is victorious")));
    assert!(actions.contains(&Action::Invasion {
        zone: 2,
        open: true
    }));
    // Known 1453 behavior: a keeper victory pays winners in their own homeland.
    assert!(actions.contains(&Action::RewardNation {
        nation: 1,
        zones: vec![1],
        items: vec![(NOAH, 100000), (EXPERIENCE, 5000)],
        source: "war-victory",
    }));
    let gates = c.gates();
    assert_eq!(gates.exit(61, 2, false), Some(Exit::Home), "losers leave");
    assert_eq!(gates.exit(61, 1, false), None);
    assert_eq!(gates.exit(2, 1, false), None, "winners may invade");
    assert_eq!(gates.invasion, Some(2));
    assert!(gates.war_entry(61, 2, 60, 0).is_err());
    // The war still closes on time, then clears all zones after the banish delay.
    let end = start + Duration::seconds(7200);
    let actions = run(&mut c, start, end);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Invasion { open: false, .. }))
    );
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t == "Lunar Gate is closing.")
    );
    assert_eq!(
        c.gates().exit(2, 1, false),
        None,
        "invaders leave after the banish delay"
    );
    assert_eq!(c.gates().exit(61, 1, false), None, "banish delay");
    assert!(
        c.gates().war_entry(61, 1, 60, 0).is_err(),
        "no entry while closing"
    );
    let actions = run(&mut c, end, end + Duration::seconds(60));
    assert!(actions.contains(&Action::Invasion {
        zone: 2,
        open: false
    }));
    assert!(actions.contains(&Action::Despawn(EventTag::War)));
    assert!(actions.contains(&Action::ClearCaptains));
    assert_eq!(
        c.gates(),
        Gates {
            last_victory: 1,
            ..Gates::default()
        },
        "only the last winner outlives the war"
    );
    assert_eq!(Gates::default().exit(61, 1, false), Some(Exit::Home));
}

#[test]
fn half_time_decides_by_kills_or_draws_and_dark_lunar_closes_on_result() {
    let mut c = controller();
    let start = at(Weekday::Thu, 20, 0, 0);
    let rule = match &c.schedule[3].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::DarkLunar, rule.clone(), 63, start)
        .unwrap();
    let gates = c.gates();
    assert_eq!(gates.war.as_ref().unwrap().lockout, vec![72]);
    assert_eq!(
        gates.war_entry(63, 1, 60, 0),
        Err("Your level does not qualify for this war.")
    );
    assert!(gates.war_entry(63, 1, 50, 149).is_ok());
    assert_eq!(
        gates.war_entry(63, 1, 50, 150),
        Err("Your nation's war zone is full.")
    );
    c.add_deaths(3, 5);
    let actions = run(&mut c, start, start + Duration::seconds(3600));
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t.starts_with("Karus is victorious"))
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardNation { .. })),
        "a half-time decision pays no victory bonus"
    );
    assert!(
        !actions.iter().any(|a| matches!(a, Action::Invasion { .. })),
        "no invasion"
    );
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t == "Lunar Gate is closing.")
    );
    assert_eq!(c.gates().invasion, None);
    // A tie on keepers and deaths is a draw that closes the war.
    let mut c = controller();
    c.start_war(Kind::DarkLunar, rule, 63, start).unwrap();
    let actions = run(&mut c, start, start + Duration::seconds(3600));
    assert!(!texts(&actions).iter().any(|t| t.contains("victorious")));
    assert!(!c.gates().war.unwrap().entry_open);
}

#[test]
fn nereid_monuments_score_and_win_early_with_seven() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let rule = match &c.schedule[2].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::Lunar, rule, 64, start).unwrap();
    let monuments: Vec<(u16, u8)> = (0..7)
        .map(|i| (14156 + i, [2, 2, 2, 4, 1, 1, 1][i as usize]))
        .collect();
    c.set_monuments(&monuments);
    for id in [14156, 14157, 14158, 14159] {
        c.monument_captured(id, 1, "a Nereid Monument");
    }
    let actions = c.take_actions();
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t == "You have occupied a Nereid Monument.")
    );
    let actions = run(&mut c, start, start + Duration::seconds(900));
    assert!(
        texts(&actions)
            .iter()
            .any(|t| t.starts_with("Karus is victorious"))
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardNation { .. })),
        "only a keeper victory pays the bonus"
    );
    assert_eq!(c.gates().invasion, Some(2));
}

#[test]
fn dark_lunar_keeper_victory_pays_homeland_winners_and_draws_pay_nothing() {
    let mut c = controller();
    let start = at(Weekday::Thu, 20, 0, 0);
    let rule = match &c.schedule[3].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::DarkLunar, rule.clone(), 63, start)
        .unwrap();
    c.take_actions();
    for prototype in [21042, 21045, 21041] {
        c.war_npc_killed(1, prototype, "Elmo", "Clan", start);
    }
    assert!(c.take_actions().contains(&Action::RewardNation {
        nation: 2,
        zones: vec![2],
        items: vec![(NOAH, 100000), (EXPERIENCE, 5000)],
        source: "war-victory",
    }));
    let mut c = controller();
    c.start_war(Kind::DarkLunar, rule, 63, start).unwrap();
    assert_eq!(c.command("result draw", start)[0], "War result applied.");
    let actions = run(&mut c, start, start + Duration::seconds(120));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::RewardNation { .. }))
    );
}

#[test]
fn login_inside_event_zones_rechecks_entry_rules() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    // The temple always returns to the homeland on login, even while it runs.
    assert_eq!(
        c.gates().login_exit(TEMPLE_ZONE, 2, 70, false, 0),
        Some(Exit::Home)
    );
    c.command("start temple 70", start);
    let gates = c.gates();
    assert_eq!(
        gates.login_exit(TEMPLE_ZONE, 1, 70, false, 0),
        Some(Exit::Home)
    );
    assert_eq!(gates.login_exit(TEMPLE_ZONE, 1, 70, true, 0), None, "GM");
    // War zones: closed zones, wrong level and a full nation all relocate.
    assert_eq!(gates.login_exit(63, 1, 50, false, 0), Some(Exit::Home));
    let rule = match &c.schedule[3].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::DarkLunar, rule, 63, start).unwrap();
    let gates = c.gates();
    assert_eq!(gates.login_exit(63, 1, 50, false, 149), None);
    assert_eq!(gates.login_exit(63, 1, 60, false, 0), Some(Exit::Home));
    assert_eq!(gates.login_exit(63, 1, 50, false, 150), Some(Exit::Home));
    assert_eq!(gates.login_exit(62, 1, 50, false, 0), Some(Exit::Home));
    assert_eq!(gates.login_exit(72, 1, 50, false, 0), Some(Exit::Home));
    // Ordinary zones keep the saved position.
    for zone in [1, 21, 30, 71] {
        assert_eq!(gates.login_exit(zone, 1, 50, false, 0), None, "zone {zone}");
    }
    assert_eq!(gates.login_exit(2, 1, 50, false, 0), Some(Exit::Home));
}

#[test]
fn scheduler_respects_manual_runs_and_reports_skipped_starts() {
    let mut c = controller();
    let before = at(Weekday::Mon, 22, 5, 0);
    c.command("start temple 70", before);
    c.take_actions();
    // The 22:15 notices and start must not fire into the manual run.
    c.tick(before);
    let actions = run(&mut c, before, at(Weekday::Mon, 22, 15, 0));
    assert!(
        !texts(&actions).iter().any(|t| t.contains("will start at")),
        "no pre-start notice during a manual run"
    );
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::Operator(text) if text.contains("Forgotten Temple #1") && text.contains("skipped")
    )));
    let mut c = controller();
    let before = at(Weekday::Fri, 19, 50, 0);
    c.command("start darklunar", before);
    c.tick(before);
    let actions = run(&mut c, before, at(Weekday::Fri, 20, 0, 0));
    assert!(
        !texts(&actions).iter().any(|t| t.contains("commences in")),
        "no war pre-start notice while a war runs"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Operator(text) if text.contains("Lunar War #3")))
    );
    // A wrong zone is refused instead of starting the rotation zone.
    let mut c = controller();
    assert!(c.command("start lunar 63", before)[0].contains("not a Lunar War zone"));
    assert!(!c.running(Kind::Lunar));
    assert!(c.command("start lunar abc", before)[0].contains("must be a number"));
    assert!(!c.running(Kind::Lunar));
    assert!(c.command("start darklunar 61", before)[0].contains("not a Dark Lunar War zone"));
}

#[test]
fn artifact_destruction_repositions_delos_and_siege_sets_zone_ability() {
    let mut c = controller();
    let now = at(Weekday::Sun, 19, 50, 0);
    c.command("start siege", now);
    c.command("advance siege", now);
    let actions = c.tick(now + Duration::seconds(1));
    assert!(actions.contains(&Action::DelosAbility { battle: true }));
    c.artifact_destroyed(7, "Knights", now);
    let actions = c.take_actions();
    assert!(actions.contains(&Action::DelosReposition { owner: 7 }));
    assert!(actions.contains(&Action::CastleOwner { clan: 7 }));
    c.stop(Kind::Siege).unwrap();
    assert!(
        c.take_actions()
            .contains(&Action::DelosAbility { battle: false })
    );
    assert_eq!(crate::event_runtime::delos_hostility(true), 3);
    assert_eq!(crate::event_runtime::delos_hostility(false), 6);
}

#[test]
fn siege_countdown_battle_artifact_owner_and_end() {
    let mut c = controller();
    c.castle_owner = Some((7, "Old".into()));
    let start = at(Weekday::Sun, 20, 0, 0);
    c.start_siege(
        SiegeRule {
            countdown_s: 600,
            duration_s: 3600,
        },
        start,
    )
    .unwrap();
    assert_eq!(c.gates().exit(DELOS, 1, false), Some(Exit::Moradon));
    let actions = run(&mut c, start, start + Duration::seconds(599));
    assert_eq!(
        texts(&actions)
            .iter()
            .filter(|t| t.contains("minutes remaining in the Castle Siege"))
            .count(),
        4,
        "10, 3, 2 and 1 minutes"
    );
    c.artifact_destroyed(9, "Early", start);
    assert!(c.take_actions().is_empty(), "no capture before the battle");
    let actions = run(
        &mut c,
        start + Duration::seconds(599),
        start + Duration::seconds(600),
    );
    assert!(actions.contains(&Action::SpawnArtifact { owner: 7 }));
    assert!(c.gates().siege_battle());
    assert_eq!(c.gates().exit(DELOS, 1, false), None);
    let captured = start + Duration::seconds(600);
    c.artifact_destroyed(9, "Winners", captured);
    let actions = c.take_actions();
    assert!(actions.contains(&Action::CastleOwner { clan: 9 }));
    assert_eq!(
        announcements(
            &actions,
            "The base of the Knights Winners has been destroyed."
        ),
        vec![(None, None)]
    );
    assert!(announcements(&actions, "Center Artifact").is_empty());
    let actions = run(
        &mut c,
        start + Duration::seconds(600),
        start + Duration::seconds(4200),
    );
    assert_eq!(
        announcements(&actions, "The Castle Siege War has ended!").len(),
        1
    );
    assert_eq!(
        announcements(&actions, "The Knights Winners is victorious"),
        vec![(None, None)]
    );
    assert!(actions.contains(&Action::Despawn(EventTag::Siege)));
    assert_eq!(c.castle_owner, Some((9, "Winners".into())));
}

#[test]
fn artifact_respawns_for_recapture_until_the_battle_ends() {
    let mut c = controller();
    c.castle_owner = Some((7, "Old".into()));
    let start = at(Weekday::Sun, 20, 0, 0);
    c.start_siege(
        SiegeRule {
            countdown_s: 0,
            duration_s: 3600,
        },
        start,
    )
    .unwrap();
    run(&mut c, start, start + Duration::seconds(2));
    let t1 = start + Duration::seconds(100);
    c.artifact_destroyed(9, "First", t1);
    c.take_actions();
    let before = run(&mut c, t1, t1 + Duration::seconds(9));
    assert!(!before.contains(&Action::SpawnArtifact { owner: 9 }));
    let after = run(
        &mut c,
        t1 + Duration::seconds(9),
        t1 + Duration::seconds(12),
    );
    assert_eq!(
        after
            .iter()
            .filter(|a| matches!(a, Action::SpawnArtifact { .. }))
            .count(),
        1,
        "one respawn"
    );
    assert!(after.contains(&Action::SpawnArtifact { owner: 9 }));
    let t2 = t1 + Duration::seconds(300);
    c.artifact_destroyed(11, "Second", t2);
    let actions = c.take_actions();
    assert!(actions.contains(&Action::CastleOwner { clan: 11 }));
    assert_eq!(c.castle_owner, Some((11, "Second".into())));
    let respawn = run(&mut c, t2, t2 + Duration::seconds(11));
    assert!(respawn.contains(&Action::SpawnArtifact { owner: 11 }));
    // A capture right before the end does not respawn the artifact.
    let t3 = start + Duration::seconds(3595);
    c.artifact_destroyed(13, "Last", t3);
    let end = run(
        &mut c,
        t2 + Duration::seconds(11),
        t3 + Duration::seconds(30),
    );
    assert!(
        !end.iter()
            .any(|a| matches!(a, Action::SpawnArtifact { owner: 13 }))
    );
    assert!(
        texts(&end)
            .iter()
            .any(|t| t == "The Knights Last is victorious")
    );
    assert!(end.contains(&Action::Despawn(EventTag::Siege)));
}

#[test]
fn operator_commands_start_stop_advance_and_report() {
    let mut c = controller();
    let now = at(Weekday::Mon, 10, 0, 0);
    assert!(c.command("start temple 50", now)[0].contains("levels 45-59"));
    assert!(c.command("start temple", now)[0].contains("already running"));
    assert!(c.command("advance temple", now)[0].contains("Sign-up closed"));
    c.tick(now);
    c.tick(now + Duration::seconds(1));
    assert!(!c.gates().temple.unwrap().entry_open);
    assert!(c.command("status", now)[0].starts_with("Temple 45-59"));
    assert!(c.command("stop temple", now)[0].contains("stopped"));
    assert!(
        c.take_actions()
            .contains(&Action::Despawn(EventTag::Temple))
    );
    assert!(c.command("start lunar 62", now)[0].contains("zone 62"));
    assert!(c.command("start darklunar", now)[0].contains("already running"));
    assert_eq!(c.command("result karus", now)[0], "War result applied.");
    assert!(c.take_actions().contains(&Action::Invasion {
        zone: 2,
        open: true
    }));
    assert!(c.command("stop lunar", now)[0].contains("stopped"));
    assert!(c.take_actions().contains(&Action::Invasion {
        zone: 2,
        open: false
    }));
    assert!(c.command("start siege", now)[0].contains("countdown"));
    c.command("advance siege", now);
    c.tick(now + Duration::seconds(1));
    assert!(c.gates().siege_battle());
    assert!(c.command("start bdw", now)[0].contains("not imported"));
    assert_eq!(c.command("list", now).len(), 5);
    assert!(c.command("dance", now)[0].starts_with("Use op event"));
}

#[test]
fn temple_entry_checks_window_capacity_and_fee() {
    let gate = TempleGate {
        level_min: 45,
        level_max: 59,
        fee: 100000,
        capacity: 33,
        entry_open: true,
    };
    use crate::event_runtime::temple_entry;
    assert_eq!(temple_entry(None, 0, 1_000_000), (1, 0));
    assert_eq!(temple_entry(Some(&gate), 33, 1_000_000), (2, 0));
    assert_eq!(temple_entry(Some(&gate), 32, 99_999), (3, 0));
    assert_eq!(temple_entry(Some(&gate), 32, 100_000), (0, 100_000));
    let lobby = crate::social::tests::lobby();
    let s = crate::social::tests::player(&lobby, "templelow", 1, 44);
    lobby.social.lock().unwrap().events.gates.temple = Some(gate.clone());
    assert!(
        crate::event_runtime::temple_window(&lobby, &s).0.is_none(),
        "level 44 is outside 45-59"
    );
    let mut s = crate::social::tests::player(&lobby, "templeok", 2, 45);
    assert_eq!(
        crate::event_runtime::temple_window(&lobby, &s).0,
        Some(gate)
    );
    s.position.zone = TEMPLE_ZONE;
    crate::social::synchronize(&lobby, "templeok", &mut s);
    let other = crate::social::tests::player(&lobby, "templetwo", 2, 50);
    assert_eq!(crate::event_runtime::temple_window(&lobby, &other).1, 1);
}

/// The summon radius reaches behind the arena's walls; a monster there could
/// never be killed and the temple never be cleared.
#[test]
fn temple_monsters_appear_only_where_they_can_be_reached() {
    if !reko_common::game_dir().join("Data/Zones.tbl").exists() {
        return;
    }
    assert!(crate::event_runtime::temple_floor(1260, 1260));
    // Corners of the summon square, behind the walls.
    assert!(!crate::event_runtime::temple_floor(820, 1700));
    assert!(!crate::event_runtime::temple_floor(1700, 820));
}

/// Owner: real players must always get in. The bots inside take no seat, and
/// a player pays the fee, whatever the bots do.
#[test]
fn bots_in_the_temple_never_keep_a_player_out() {
    let gate = TempleGate {
        level_min: 45,
        level_max: 59,
        fee: 100000,
        capacity: 33,
        entry_open: true,
    };
    let lobby = crate::social::tests::lobby();
    let s = crate::social::tests::player(&lobby, "templeguest", 1, 50);
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.events.gates.temple = Some(gate);
        for id in 0..40u16 {
            let mut session = s.clone();
            session.player_id = crate::bots::HUNTER_FIRST + id;
            session.position.zone = TEMPLE_ZONE;
            hub.hunters
                .insert(session.player_id, crate::hunt_bot::Hunter { session });
        }
    }
    let (open, inside) = crate::event_runtime::temple_window(&lobby, &s);
    assert_eq!(inside, 0);
    assert_eq!(
        crate::event_runtime::temple_entry(open.as_ref(), inside, 150_000),
        (0, 100_000)
    );
}

#[test]
fn operator_event_commands_require_an_admin_character() {
    let lobby = crate::social::tests::lobby();
    *lobby.events.lock().unwrap() = controller();
    let s = crate::social::tests::player(&lobby, "eventop", 1, 80);
    let reply =
        crate::operator_chat::command(&lobby, "eventop", &s, b"op event start temple 70").unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("administrator"));
    assert!(lobby.social.lock().unwrap().events.gates.temple.is_none());
    lobby
        .db
        .lock()
        .unwrap()
        .execute("INSERT INTO character_privileges VALUES('eventop',0,1)", [])
        .unwrap();
    let reply =
        crate::operator_chat::command(&lobby, "eventop", &s, b"op event start temple 70").unwrap();
    assert!(String::from_utf8_lossy(&reply).contains("levels 60-80"));
    assert_eq!(
        lobby
            .social
            .lock()
            .unwrap()
            .events
            .gates
            .temple
            .as_ref()
            .unwrap()
            .level_min,
        60
    );
}

#[test]
fn sessions_leave_closed_event_zones_and_war_invasion_changes_hostility() {
    let lobby = crate::social::tests::lobby();
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO world_town_starts VALUES(21,306,352,310,354,0,0,'test');
             INSERT INTO world_town_starts VALUES(1,441,1625,441,1625,0,0,'test');
             INSERT INTO world_town_starts VALUES(2,219,1859,219,1859,0,0,'test');",
        )
        .unwrap();
    // Logging in inside the temple without a running event moves to Moradon.
    let mut s = crate::social::tests::player(&lobby, "templeleft", 1, 60);
    s.skills.hp = 100;
    s.position = crate::movement::Position {
        zone: TEMPLE_ZONE,
        x: 1500,
        z: 1500,
        y: 0,
    };
    let packets = crate::event_runtime::session_tick(&lobby, "templeleft", &mut s).unwrap();
    assert_eq!(packets[0][..3], [0x27, 3, 21]);
    assert_eq!(
        crate::movement::load(&lobby.db.lock().unwrap(), "templeleft", 0)
            .unwrap()
            .zone,
        21
    );
    // Invasion: El Morad may fight Karus inside Luferson only while it is open.
    let mut karus = crate::social::tests::player(&lobby, "defender", 1, 60);
    let mut elmo = crate::social::tests::player(&lobby, "invader", 2, 60);
    for (name, p) in [("defender", &mut karus), ("invader", &mut elmo)] {
        p.skills.hp = 100;
        p.position = crate::movement::Position {
            zone: 1,
            x: 5000,
            z: 5000,
            y: 0,
        };
        crate::social::synchronize(&lobby, name, p);
    }
    let hub = || lobby.social.lock().unwrap();
    assert!(!crate::pvp::is_hostile(&hub(), &elmo, &karus));
    assert_eq!(
        crate::event_runtime::session_tick(&lobby, "invader", &mut elmo.clone()).unwrap()[0][..3],
        [0x27, 3, 2],
        "uninvited invaders go home"
    );
    hub().events.gates.invasion = Some(1);
    assert!(crate::pvp::is_hostile(&hub(), &elmo, &karus));
    assert!(
        crate::event_runtime::session_tick(&lobby, "invader", &mut elmo)
            .unwrap()
            .is_empty()
    );
    // Castle Siege battle: different clans fight in Delos.
    for p in [&mut karus, &mut elmo] {
        p.position = crate::movement::Position {
            zone: DELOS,
            x: 5000,
            z: 6000,
            y: 0,
        };
    }
    karus.clan.id = 3;
    elmo.clan.id = 4;
    assert!(!crate::pvp::is_hostile(&hub(), &elmo, &karus));
    hub().events.gates.siege = Some(SiegeGate {
        battle: true,
        owner: 0,
    });
    assert!(crate::pvp::is_hostile(&hub(), &elmo, &karus));
    elmo.clan.id = 3;
    assert!(!crate::pvp::is_hostile(&hub(), &elmo, &karus));
}

#[test]
fn full_bag_chest_waits_in_the_save_and_arrives_after_relog_when_space_frees() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    let filler = 110110001u32;
    let blue = 379156000u32;
    let catalog = lobby.combat.as_ref().unwrap();
    if catalog.item(blue).is_none() || catalog.item(filler).is_none() {
        return;
    }
    {
        let db = lobby.db.lock().unwrap();
        for slot in 0..28 {
            db.execute(
                "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,?1,?2,1,1)",
                rusqlite::params![slot, filler],
            )
            .unwrap();
        }
        s.inventory = crate::starter::inventory(&db, "test", 0).unwrap();
        crate::event_runtime::queue_rewards(
            &db,
            &[("test".into(), 0, s.character.name.clone())],
            &[(blue, 1), (NOAH, 5000)],
            "forgotten-temple",
        )
        .unwrap();
    }
    let coins = s.coins;
    let crate::event_runtime::Delivery {
        packets,
        remaining,
        blocked,
        ..
    } = crate::event_runtime::deliver(&lobby, "test", &mut s).unwrap();
    assert!(remaining && blocked);
    assert!(String::from_utf8_lossy(packets.last().unwrap()).contains("stays reserved"));
    assert!(!s.inventory.iter().any(|i| i.id == blue));
    assert_eq!(
        s.coins, coins,
        "later rewards wait behind the blocked chest"
    );
    // Relog: the pending reward is still in the save.
    let pending = crate::event_runtime::pending_names(&lobby.db.lock().unwrap()).unwrap();
    assert!(pending.contains(&s.character.name.to_ascii_lowercase()));
    {
        let db = lobby.db.lock().unwrap();
        db.execute(
            "DELETE FROM character_inventory WHERE account='test' AND slot=0 AND inventory_slot=5",
            [],
        )
        .unwrap();
        s.inventory = crate::starter::inventory(&db, "test", 0).unwrap();
    }
    let crate::event_runtime::Delivery {
        packets,
        remaining,
        blocked,
        ..
    } = crate::event_runtime::deliver(&lobby, "test", &mut s).unwrap();
    assert!(!remaining && !blocked);
    assert_eq!(s.inventory[5].id, blue);
    assert_eq!(s.coins, coins + 5000);
    assert!(
        packets
            .iter()
            .any(|p| String::from_utf8_lossy(p).contains("treasure chest was delivered"))
    );
    let db = lobby.db.lock().unwrap();
    assert_eq!(
        crate::starter::inventory(&db, "test", 0).unwrap()[5].id,
        blue
    );
    assert_eq!(crate::starter::coins(&db, "test", 0).unwrap(), coins + 5000);
    assert!(crate::event_runtime::pending_names(&db).unwrap().is_empty());
}

/// BDW and temple chests are non-countable in the 1453 client table (column 23
/// is 0, duration 1): each reward takes its own slot as count 1 with the table
/// durability, exactly as an exchange or drop stores the same item, so the
/// native bag shows no count for them. NP arrives as loyalty, not a bag item.
#[test]
fn event_chests_arrive_as_single_non_countable_items_and_np_as_loyalty() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    let catalog = lobby.combat.as_ref().unwrap();
    let [red, green, blue] = [379154000u32, 379155000, 379156000];
    for id in [red, green, blue] {
        let Some((row, Some(ext))) = catalog.item(id) else {
            return;
        };
        assert_eq!(crate::combat::integer(row, 23), 0, "{id} is not countable");
        assert_eq!(
            crate::combat::integer(row, 19) + crate::combat::integer(ext, 12),
            1
        );
    }
    let loyalty = crate::quest_rewards::load(&lobby.db.lock().unwrap(), "test", 0)
        .unwrap()
        .loyalty;
    {
        let db = lobby.db.lock().unwrap();
        let me = [("test".to_string(), 0, s.character.name.clone())];
        for _ in 0..2 {
            crate::event_runtime::queue_rewards(
                &db,
                &me,
                &[(red, 1), (bdw::NATIONAL_POINTS, 400)],
                BDW_SOURCE,
            )
            .unwrap();
        }
        crate::event_runtime::queue_rewards(&db, &me, &[(blue, 1)], "forgotten-temple").unwrap();
    }
    let delivery = crate::event_runtime::deliver(&lobby, "test", &mut s).unwrap();
    assert!(!delivery.remaining);
    let bag = crate::starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap();
    assert_eq!(bag, s.inventory);
    let chests: Vec<_> = bag.iter().filter(|i| i.id != 0).copied().collect();
    let one = |id| crate::starter::Item {
        flag: 0,
        id,
        durability: 1,
        count: 1,
    };
    assert_eq!(chests, [one(red), one(red), one(blue)]);
    assert_eq!(s.rewards.loyalty, loyalty + 800);
    // The native bag update carries count 1 for each new chest.
    let update = &delivery.packets[0];
    assert_eq!(update[..3], [0x3d, 3, 0], "three changed slots");
    for entry in 0..3 {
        let at = 3 + entry * 21;
        assert_eq!(update[at + 6..at + 10], 1u32.to_le_bytes());
        assert_eq!(update[at + 11..at + 13], 1u16.to_le_bytes());
    }
}

fn world_fixture(lobby: &crate::lobby::Lobby) -> Option<crate::monsters::World> {
    let game = reko_common::game_dir();
    if !game.join("Data/NPC_Looks.tbl").exists() {
        return None;
    }
    let mut world = crate::monsters::World::load(&game).unwrap();
    world.social = Some(lobby.social.clone());
    Some(world)
}

fn spawn(id: u16, nation: u8, zone: u8) -> crate::population::Spawn {
    let position = crate::movement::Position {
        zone,
        x: 3000,
        z: 3000,
        y: 0,
    };
    crate::population::Spawn {
        id,
        monster: true,
        position,
        prototype: 100,
        appearance: 100,
        name: "Event Target".into(),
        kind: 11,
        group: 0,
        nation,
        level: 80,
        size: 100,
        weapons: [0; 2],
        direction: 0,
        bounds: [3000, 3000, 3000, 3000],
        hp: 100,
        armor: 0,
        resistance: [0; 6],
        respawn_ms: 1000,
        regen_type: 1,
        move_type: 0,
        route: None,
    }
}

fn strike() -> crate::monsters::Attack {
    crate::monsters::Attack {
        position: crate::movement::Position {
            zone: 64,
            x: 3000,
            z: 3000,
            y: 0,
        },
        range: 5.0,
        attack: 0,
        percent: 100,
        extra: 1000,
        skill: true,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: None,
    }
}

#[test]
fn temporary_ids_are_reused_after_death_and_event_despawn() {
    let lobby = crate::social::tests::lobby();
    let Some(world) = world_fixture(&lobby) else {
        return;
    };
    let reserved = Default::default();
    let first = world
        .summon_with(
            spawn(0, 0, 64),
            &reserved,
            Some(EventTag::Temple),
            None,
            true,
        )
        .unwrap();
    assert_eq!(world.event_alive(EventTag::Temple), 1);
    assert!(
        world
            .hit_owned(first, strike(), Some("Nobody"), || Ok(()))
            .unwrap()
            .dead
    );
    assert_eq!(world.event_alive(EventTag::Temple), 0);
    let second = world
        .summon_with(
            spawn(0, 0, 64),
            &reserved,
            Some(EventTag::Temple),
            None,
            true,
        )
        .unwrap();
    assert_ne!(first, second, "a fresh corpse keeps its ID");
    world.tick(crate::skills::now_ms() + 11_000);
    let third = world
        .summon_with(
            spawn(0, 0, 64),
            &reserved,
            Some(EventTag::Temple),
            None,
            true,
        )
        .unwrap();
    assert_eq!(third, first, "the ID returns to the pool after the delay");
    assert_eq!(world.despawn_event(EventTag::Temple), 2);
    assert_eq!(world.event_alive(EventTag::Temple), 0);
    let mut events = world.events.subscribe();
    let fourth = world
        .summon_with(spawn(0, 0, 64), &reserved, None, None, true)
        .unwrap();
    assert_eq!(fourth, first);
    assert_eq!(events.try_recv().unwrap().packet[..2], [0x0a, 1]);
}

#[test]
fn armed_war_npcs_respect_nation_and_monuments_change_hands() {
    let lobby = crate::social::tests::lobby();
    let Some(world) = world_fixture(&lobby) else {
        return;
    };
    let mut karus = crate::social::tests::player(&lobby, "keeperk", 1, 80);
    let mut elmo = crate::social::tests::player(&lobby, "keepere", 2, 80);
    for (name, p) in [("keeperk", &mut karus), ("keepere", &mut elmo)] {
        p.position.zone = 64;
        crate::social::synchronize(&lobby, name, p);
    }
    let armed = world.arm(vec![spawn(12500, 2, 64)], EventTag::War, true);
    assert_eq!(armed, vec![(12500, 2)]);
    assert!(world.armed_ids().contains(&12500));
    assert!(
        world
            .hit_owned(12500, strike(), Some("keepere"), || Ok(()))
            .is_err(),
        "own monument"
    );
    assert!(world.hit_owned(12500, strike(), None, || Ok(())).is_err());
    world
        .hit_owned(12500, strike(), Some("keeperk"), || Ok(()))
        .unwrap();
    let deaths = world.take_event_deaths();
    assert_eq!(deaths[0].captured_by, Some(1));
    assert_eq!(deaths[0].nation, 2);
    assert_eq!(world.event_alive(EventTag::War), 1, "captured, not dead");
    assert!(
        world
            .hit_owned(12500, strike(), Some("keeperk"), || Ok(()))
            .is_err()
    );
    assert!(
        world
            .hit_owned(12500, strike(), Some("keepere"), || Ok(()))
            .is_ok(),
        "recapture"
    );
    // A keeper dies once and reports its killer.
    world.arm(vec![spawn(12501, 1, 64)], EventTag::War, false);
    world.take_event_deaths();
    assert!(
        world
            .hit_owned(12501, strike(), Some("keeperk"), || Ok(()))
            .is_err()
    );
    assert!(
        world
            .hit_owned(12501, strike(), Some("keepere"), || Ok(()))
            .unwrap()
            .dead
    );
    let deaths = world.take_event_deaths();
    assert_eq!((deaths[0].id, deaths[0].nation), (12501, 1));
    assert_eq!(deaths[0].killer.as_deref(), Some("keepere"));
    assert_eq!(world.despawn_event(EventTag::War), 2);
    assert!(world.armed_ids().is_empty());
    // The siege artifact only takes damage from clan members outside the owner.
    let id = world
        .summon_with(
            spawn(0, 3, 64),
            &Default::default(),
            Some(EventTag::Siege),
            Some(crate::monsters::Restriction::Clan { owner: 5 }),
            false,
        )
        .unwrap();
    // Per-viewer nation: 3 only for the owner clan, 0 for everyone else.
    let nation_for = |clan: u16, alliance: u16| {
        let p = world
            .nearby_spawns_for(spawn(0, 3, 64).position, 0, (clan, alliance))
            .into_iter()
            .find(|p| u16::from_le_bytes([p[2], p[3]]) == id)
            .unwrap();
        let mut viewed = p.clone();
        world.personalize_spawn(&mut viewed, (clan, alliance));
        assert_eq!(viewed, p, "broadcast spawns match the per-viewer record");
        p[18 + usize::from(p[17])]
    };
    assert_eq!(
        (nation_for(5, 0), nation_for(6, 0), nation_for(0, 0)),
        (3, 0, 0)
    );
    assert_eq!(nation_for(8, 5), 3, "a clan allied with the owner");
    assert_eq!(nation_for(8, 9), 0, "another alliance");
    assert!(
        world
            .hit_owned(id, strike(), Some("keeperk"), || Ok(()))
            .is_err(),
        "clanless"
    );
    karus.clan.id = 5;
    lobby.social.lock().unwrap().synchronize("keeperk", &karus);
    assert!(
        world
            .hit_owned(id, strike(), Some("keeperk"), || Ok(()))
            .is_err(),
        "owner clan"
    );
    karus.clan.id = 8;
    karus.clan.alliance = 5;
    lobby.social.lock().unwrap().synchronize("keeperk", &karus);
    assert!(
        world
            .hit_owned(id, strike(), Some("keeperk"), || Ok(()))
            .is_err(),
        "owner's alliance"
    );
    world.set_siege_registered(Some(vec![8]));
    assert!(
        world
            .hit_owned(id, strike(), Some("keeperk"), || Ok(()))
            .is_err(),
        "owner's alliance even when listed"
    );
    world.set_siege_registered(None);
    elmo.clan.id = 6;
    lobby.social.lock().unwrap().synchronize("keepere", &elmo);
    // With a registration list only the registered clans may damage it.
    world.set_siege_registered(Some(vec![7]));
    assert!(
        world
            .hit_owned(id, strike(), Some("keepere"), || Ok(()))
            .is_err(),
        "unregistered clan"
    );
    world.set_siege_registered(Some(vec![7, 6]));
    assert!(
        world
            .hit_owned(id, strike(), Some("keepere"), || Ok(()))
            .unwrap()
            .dead
    );
    assert_eq!(world.take_event_deaths()[0].tag, EventTag::Siege);
    // Recapture: the respawned artifact follows the new owner (clan 6).
    world.set_siege_registered(Some(vec![7, 6, 8]));
    let again = world
        .summon_with(
            spawn(0, 3, 64),
            &Default::default(),
            Some(EventTag::Siege),
            Some(crate::monsters::Restriction::Clan { owner: 6 }),
            false,
        )
        .unwrap();
    assert!(
        world
            .hit_owned(again, strike(), Some("keepere"), || Ok(()))
            .is_err(),
        "the new owner clan cannot damage the respawned artifact"
    );
    assert!(
        world
            .hit_owned(again, strike(), Some("keeperk"), || Ok(()))
            .unwrap()
            .dead,
        "another registered clan captures it again"
    );
    let deaths = world.take_event_deaths();
    assert_eq!(deaths[0].attacker.map(|(_, clan)| clan), Some(8));
}

#[test]
fn controller_loads_migrated_schedule_waves_and_castle_owner() {
    let lobby = crate::social::tests::lobby();
    let db = lobby.db.lock().unwrap();
    for (id, row) in [
        (
            1,
            r#"{"capacity": 33, "chest": 379156000, "days": "daily", "enabled": true, "event": "temple", "fee": 100000, "level_max": 80, "level_min": 60, "time": "22:15", "waves": 3}"#,
        ),
        (
            3,
            r#"{"days": ["fri"], "enabled": true, "event": "lunar", "invasion": true, "level_max": 83, "level_min": 35, "minutes": 120, "nation_cap": 150, "np_death": 50, "np_kill": 64, "time": "20:00", "victory_exp": 5000, "victory_noah": 100000, "zones": [61, 62, 64]}"#,
        ),
        (
            5,
            r#"{"countdown_minutes": 10, "days": ["sun"], "enabled": true, "event": "siege", "minutes": 60, "time": "20:00"}"#,
        ),
        (6, r#"{"event": "nonsense", "time": "20:00"}"#),
    ] {
        db.execute(
            "INSERT INTO world_reference_rules VALUES('EVENT_SCHEDULE',?1,?2)",
            rusqlite::params![id, row],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO world_reference_rules VALUES('MONSTER_CHALLENGE_SUMMON_LIST',0,?1)",
        [r#"{"bLevel": 3, "bRange": 45, "bStage": 1, "bStageLevel": 1, "sCount": 30, "sIndex": 0, "sPosX": 126, "sPosZ": 126, "sSid": 2903, "sTime": 310}"#],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO clans VALUES(4,'Keepers',1); INSERT INTO castle_siege_owner VALUES(1,4,'test');",
    )
    .unwrap();
    assert!(crate::event_runtime::load(&db).unwrap().bdw_rule.is_none());
    // The exact rows shipped by migration 015-border-defence-war.
    db.execute_batch(
        r#"INSERT INTO world_reference_rules VALUES('BDW_RULE',1,'{"elmorad_monument": [205, 200], "fight_minutes": 20, "karus_monument": [60, 75], "native_ui": true, "participation_np": 50, "prepare_seconds": 30, "result_seconds": 20, "room_size": 8, "signup_minutes": 5, "win_np": 200}');
           INSERT INTO world_reference_rules VALUES('BDW_BRACKET',3,'{"level_max": 80, "level_min": 70, "monument_armor": 500, "monument_hp": 120000, "monument_resistance": 100}');
           INSERT INTO world_reference_rules VALUES('BDW_BRACKET',1,'{"level_max": 59, "level_min": 50, "monument_armor": 300, "monument_hp": 50000, "monument_resistance": 100}');
           INSERT INTO world_reference_rules VALUES('BDW_BRACKET',2,'{"level_max": 69, "level_min": 60, "monument_armor": 400, "monument_hp": 80000, "monument_resistance": 100}');"#,
    )
    .unwrap();
    let c = crate::event_runtime::load(&db).unwrap();
    let bdw = c.bdw_rule.as_ref().unwrap();
    assert_eq!(
        bdw.brackets
            .iter()
            .map(|b| (b.level_min, b.monument_hp))
            .collect::<Vec<_>>(),
        [(50, 50000), (60, 80000), (70, 120000)]
    );
    assert_eq!((bdw.fight_minutes, bdw.room_size), (20, 8));
    assert_eq!(c.schedule.len(), 3, "invalid rows are skipped");
    assert_eq!(c.waves[&3][0].sid, 2903);
    assert_eq!(c.castle_owner, Some((4, "Keepers".into())));
    // The rows as updated and added by migration 016-border-defence-owner-rules.
    db.execute_batch(
        r#"UPDATE world_reference_rules SET data='{"elmorad_monument": [205, 200], "fight_minutes": 20, "karus_monument": [60, 75], "native_ui": true, "participation_np": 75, "prepare_seconds": 30, "result_seconds": 20, "room_size": 8, "signup_minutes": 10, "signup_reminder_minutes": 5, "win_item": 379154000, "win_np": 0}' WHERE table_name='BDW_RULE';
           UPDATE world_reference_rules SET data='{"level_max": 80, "level_min": 70, "monument_armor": 500, "monument_hp": 120000, "monument_resistance": 100, "win_np": 400}' WHERE table_name='BDW_BRACKET' AND rule_id=3;
           DELETE FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' AND rule_id=6;
           INSERT INTO world_reference_rules VALUES('EVENT_SCHEDULE',6,'{"days": "daily", "enabled": true, "event": "bdw", "time": "12:00"}');
           INSERT INTO world_reference_rules VALUES('EVENT_SCHEDULE',7,'{"days": "daily", "enabled": true, "event": "bdw", "time": "19:30"}');"#,
    )
    .unwrap();
    let c = crate::event_runtime::load(&db).unwrap();
    let bdw = c.bdw_rule.as_ref().unwrap();
    assert_eq!(
        (
            bdw.signup_minutes,
            bdw.signup_reminder_minutes,
            bdw.win_item,
            bdw.participation_np
        ),
        (10, 5, 379154000, 75)
    );
    assert_eq!(bdw.brackets[2].win_np, Some(400));
    assert_eq!(bdw.brackets[0].win_np, None);
    let bdw_rows: Vec<NaiveTime> = c
        .schedule
        .iter()
        .filter(|e| e.kind == Kind::Bdw && e.days.is_empty())
        .map(|e| e.time)
        .collect();
    assert_eq!(
        bdw_rows,
        [
            NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
            NaiveTime::from_hms_opt(19, 30, 0).unwrap()
        ]
    );
}

#[test]
fn monuments_never_die_when_the_top_damager_went_offline() {
    let lobby = crate::social::tests::lobby();
    let Some(world) = world_fixture(&lobby) else {
        return;
    };
    let mut karus = crate::social::tests::player(&lobby, "leaverk", 1, 80);
    let mut elmo = crate::social::tests::player(&lobby, "finishe", 2, 80);
    for (name, p) in [("leaverk", &mut karus), ("finishe", &mut elmo)] {
        p.position.zone = 64;
        lobby.social.lock().unwrap().synchronize(name, p);
    }
    // Neutral monument (nation 4): anyone may attack it.
    world.arm(vec![spawn(12600, 4, 64)], EventTag::War, true);
    let partial = |extra| crate::monsters::Attack { extra, ..strike() };
    world
        .hit_owned(12600, partial(90), Some("leaverk"), || Ok(()))
        .unwrap();
    lobby.social.lock().unwrap().disconnect(karus.player_id);
    world
        .hit_owned(12600, partial(50), Some("finishe"), || Ok(()))
        .unwrap();
    let deaths = world.take_event_deaths();
    assert_eq!(
        deaths[0].captured_by,
        Some(2),
        "falls back to the last attacker"
    );
    assert_eq!(world.event_alive(EventTag::War), 1);
    assert!(
        world
            .hit_owned(12600, partial(50), Some("finishe"), || Ok(()))
            .is_err(),
        "now El Morad's"
    );
}

fn town_starts(lobby: &crate::lobby::Lobby) {
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO world_town_starts VALUES(21,306,352,310,354,0,0,'test');
             INSERT INTO world_town_starts VALUES(1,441,1625,441,1625,0,0,'test');
             INSERT INTO world_town_starts VALUES(2,219,1859,219,1859,0,0,'test');
             INSERT INTO world_town_starts VALUES(30,505,250,500,250,0,0,'test');",
        )
        .unwrap();
}

#[test]
fn relogging_into_a_running_temple_or_war_zone_relocates_before_entry() {
    let lobby = crate::social::tests::lobby();
    town_starts(&lobby);
    lobby.social.lock().unwrap().events.gates = {
        let mut c = controller();
        c.command("start temple 70", at(Weekday::Mon, 22, 15, 0));
        c.gates()
    };
    let mut s = crate::social::tests::player(&lobby, "relogtemple", 1, 70);
    s.position = crate::movement::Position {
        zone: TEMPLE_ZONE,
        x: 1500,
        z: 1500,
        y: 0,
    };
    crate::event_runtime::login(&lobby, "relogtemple", &mut s).unwrap();
    assert_eq!((s.position.zone, s.position.x), (1, 4410));
    let saved = crate::movement::load(&lobby.db.lock().unwrap(), "relogtemple", 0).unwrap();
    assert_eq!(saved.zone, 1, "the relocation is saved before entry");
    // A normal login elsewhere keeps the saved position.
    let mut other = crate::social::tests::player(&lobby, "relogmoradon", 2, 70);
    other.position = crate::movement::Position {
        zone: 21,
        x: 3000,
        z: 3000,
        y: 0,
    };
    crate::event_runtime::login(&lobby, "relogmoradon", &mut other).unwrap();
    assert_eq!((other.position.zone, other.position.x), (21, 3000));
    // An over-level character cannot log back into the Dark Lunar zone.
    lobby.social.lock().unwrap().events.gates = {
        let mut c = controller();
        c.command("start darklunar", at(Weekday::Thu, 20, 0, 0));
        c.gates()
    };
    let mut high = crate::social::tests::player(&lobby, "relogwar", 2, 70);
    high.position = crate::movement::Position {
        zone: 63,
        x: 1000,
        z: 1000,
        y: 0,
    };
    crate::event_runtime::login(&lobby, "relogwar", &mut high).unwrap();
    assert_eq!(high.position.zone, 2);
    let mut fit = crate::social::tests::player(&lobby, "relogfit", 2, 50);
    fit.position = crate::movement::Position {
        zone: 63,
        x: 1000,
        z: 1000,
        y: 0,
    };
    crate::event_runtime::login(&lobby, "relogfit", &mut fit).unwrap();
    assert_eq!(fit.position.zone, 63, "eligible characters may stay");
}

#[test]
fn operator_stop_waits_for_the_tick_and_temple_fee_checks() {
    let lobby = crate::social::tests::lobby();
    *lobby.events.lock().unwrap() = controller();
    crate::event_runtime::command(&lobby, "start temple 70");
    assert!(lobby.social.lock().unwrap().events.gates.temple.is_some());
    std::thread::scope(|scope| {
        // A tick holding the controller lock finishes before a stop applies.
        let tick = lobby.events.lock().unwrap();
        let stop = scope.spawn(|| crate::event_runtime::command(&lobby, "stop temple"));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(lobby.social.lock().unwrap().events.gates.temple.is_some());
        // A temple sign-up holds the database while it checks and charges.
        let iris = lobby.db.lock().unwrap();
        drop(tick);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            lobby.social.lock().unwrap().events.gates.temple.is_some(),
            "the stop is published only after the sign-up transaction"
        );
        drop(iris);
        assert!(stop.join().unwrap()[0].contains("stopped"));
    });
    assert!(lobby.social.lock().unwrap().events.gates.temple.is_none());
}

#[test]
fn capped_noah_notice_is_sent_once_per_login() {
    let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    s.skills.hp = 100;
    s.position.zone = 21;
    let cap = 2_100_000_000u32;
    {
        let db = lobby.db.lock().unwrap();
        db.execute(
            "UPDATE character_wallets SET coins=?1 WHERE account='test' AND slot=0",
            [cap - 1000],
        )
        .unwrap();
        crate::event_runtime::queue_rewards(
            &db,
            &[("test".into(), 0, s.character.name.clone())],
            &[(NOAH, 5000)],
            "war-victory",
        )
        .unwrap();
    }
    s.coins = cap - 1000;
    let name = s.character.name.to_ascii_lowercase();
    lobby
        .social
        .lock()
        .unwrap()
        .events
        .pending
        .insert(name.clone());
    let notices = |packets: Vec<Vec<u8>>| {
        packets
            .iter()
            .filter(|p| String::from_utf8_lossy(p).contains("Noah is at the limit"))
            .count()
    };
    let tick = |s: &mut crate::world_entry::Session| {
        lobby.social.lock().unwrap().events.retry_now();
        crate::event_runtime::session_tick(&lobby, "test", s).unwrap()
    };
    assert_eq!(notices(tick(&mut s)), 1);
    for _ in 0..3 {
        assert_eq!(notices(tick(&mut s)), 0, "no repeat on retries");
    }
    assert!(lobby.social.lock().unwrap().events.pending.contains(&name));
    crate::event_runtime::login(&lobby, "test", &mut s).unwrap();
    assert_eq!(notices(tick(&mut s)), 1, "told again after a relog");
    assert_eq!(s.coins, cap - 1000, "the Noah stays reserved");
}

#[test]
fn artifact_capture_moves_delos_players_by_clan_on_their_next_tick() {
    let lobby = crate::social::tests::lobby();
    town_starts(&lobby);
    let mut winner = crate::social::tests::player(&lobby, "delosowner", 1, 70);
    let mut loser = crate::social::tests::player(&lobby, "delosloser", 1, 70);
    for (name, p, clan) in [
        ("delosowner", &mut winner, 7),
        ("delosloser", &mut loser, 8),
    ] {
        p.skills.hp = 100;
        p.clan.id = clan;
        p.position = crate::movement::Position {
            zone: DELOS,
            x: 5000,
            z: 6000,
            y: 0,
        };
        lobby.social.lock().unwrap().synchronize(name, p);
    }
    lobby.social.lock().unwrap().events.gates.siege = Some(SiegeGate {
        battle: true,
        owner: 7,
    });
    crate::event_runtime::apply(
        &lobby,
        &mut controller(),
        vec![Action::DelosReposition { owner: 7 }],
    );
    assert!(
        !crate::event_runtime::session_tick(&lobby, "delosowner", &mut winner)
            .unwrap()
            .is_empty()
    );
    assert_eq!(winner.position.zone, DELOS);
    assert!((4550..=4600).contains(&winner.position.x));
    assert!((7900..=7950).contains(&winner.position.z));
    crate::event_runtime::session_tick(&lobby, "delosloser", &mut loser).unwrap();
    assert_eq!(
        (loser.position.zone, loser.position.x, loser.position.z),
        (DELOS, 5050, 2500)
    );
    // Each move applies once.
    assert!(
        crate::event_runtime::session_tick(&lobby, "delosloser", &mut loser)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn war_prison_doors_follow_cycle_and_open_on_stop() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let Rule::War(rule) = c.schedule[2].rule.clone() else {
        panic!("war rule");
    };
    c.start_war(Kind::Lunar, rule, 61, start).unwrap();
    for (seconds, open) in [
        (0, true),
        (29, true),
        (30, false),
        (209, false),
        (210, true),
        (239, true),
        (240, false),
        (630, true),
    ] {
        assert_eq!(
            c.prison_open(61, start + Duration::seconds(seconds)),
            open,
            "at {seconds}"
        );
        assert!(
            c.prison_open(62, start + Duration::seconds(seconds)),
            "inactive map"
        );
    }
    c.close_war(start + Duration::seconds(50));
    assert!(
        c.prison_open(61, start + Duration::seconds(51)),
        "release while closing"
    );
}

#[test]
fn war_recons_reject_friendly_damage_without_deciding_war() {
    let lobby = crate::social::tests::lobby();
    let Some(world) = world_fixture(&lobby) else {
        return;
    };
    for (name, nation) in [("reconk", 1), ("recone", 2)] {
        let mut player = crate::social::tests::player(&lobby, name, nation, 80);
        player.position.zone = 61;
        crate::social::synchronize(&lobby, name, &mut player);
    }
    let mut recon = spawn(12550, 2, 61);
    recon.monster = false;
    recon.prototype = 11044;
    recon.regen_type = 0;
    world.arm_guards(vec![recon]);
    let hit = || {
        let mut attack = strike();
        attack.position.zone = 61;
        attack
    };
    assert!(
        world
            .hit_owned(12550, hit(), Some("recone"), || Ok(()))
            .is_err()
    );
    assert!(
        world
            .hit_owned(12550, hit(), Some("reconk"), || Ok(()))
            .unwrap()
            .dead
    );
    let deaths = world.take_event_deaths();
    assert_eq!(deaths.len(), 1);
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let Rule::War(rule) = c.schedule[2].rule.clone() else {
        panic!("war rule");
    };
    c.start_war(Kind::Lunar, rule, 61, start).unwrap();
    for death in deaths {
        c.war_npc_killed(death.nation, death.prototype, "reconk", "", start);
    }
    assert_eq!(c.war.as_ref().unwrap().killed, [0, 0]);
    assert!(c.gates().invasion.is_none());
    assert_eq!(world.despawn_event(EventTag::War), 1);
    assert!(!world.armed_ids().contains(&12550));
}

fn war_controller(kind: Kind, zone: u8, start: NaiveDateTime) -> Controller {
    let mut c = controller();
    let Rule::War(rule) = c.schedule[2].rule.clone() else {
        panic!("war rule");
    };
    c.start_war(kind, rule, zone, start).unwrap();
    c.take_actions();
    c
}

#[test]
fn captains_are_chosen_once_at_one_twenty_fourth_and_cleared_when_the_war_ends() {
    let start = at(Weekday::Fri, 20, 0, 0);
    let mut c = war_controller(Kind::Lunar, 61, start);
    let early = run(&mut c, start, start + Duration::seconds(299));
    assert!(
        !early
            .iter()
            .any(|a| matches!(a, Action::SelectCaptains { .. }))
    );
    // An undecided war closes at half time (a draw) and clears after the banish delay.
    let picked = run(
        &mut c,
        start + Duration::seconds(299),
        start + Duration::seconds(3600),
    );
    assert_eq!(
        picked
            .iter()
            .filter(|a| matches!(a, Action::SelectCaptains { zone: 61 }))
            .count(),
        1,
        "chosen once, not on every status tick"
    );
    assert!(
        !picked.contains(&Action::ClearCaptains),
        "still ranked while closing"
    );
    let cleared = run(
        &mut c,
        start + Duration::seconds(3600),
        start + Duration::seconds(3700),
    );
    assert!(cleared.contains(&Action::ClearCaptains));
    // A war decided before the selection time never picks captains.
    let mut c = war_controller(Kind::Lunar, 61, start);
    for (nation, id) in [(2, 11042), (2, 11047), (2, 11041)] {
        c.war_npc_killed(nation, id, "Kar", "Clan", start);
    }
    assert!(
        !run(&mut c, start, start + Duration::seconds(400))
            .iter()
            .any(|a| matches!(a, Action::SelectCaptains { .. }))
    );
    // An operator stop also returns the rank.
    let mut c = war_controller(Kind::DarkLunar, 63, start);
    c.stop(Kind::DarkLunar).unwrap();
    assert!(c.take_actions().contains(&Action::ClearCaptains));
}

#[test]
fn decisive_results_record_the_last_winner_for_the_loading_screen() {
    let start = at(Weekday::Fri, 20, 0, 0);
    let mut c = war_controller(Kind::Lunar, 61, start);
    assert_eq!(c.gates().last_victory, 0);
    for id in [11042, 11047, 11041] {
        c.war_npc_killed(2, id, "Kar", "Clan", start);
    }
    assert!(c.take_actions().contains(&Action::RecordWinner {
        winner: 1,
        killer: Some("Kar".into())
    }));
    assert_eq!(c.gates().last_victory, 1);
    // A draw changes nothing.
    let mut c = war_controller(Kind::Lunar, 62, start);
    c.last_winner = 2;
    run(&mut c, start, start + Duration::seconds(3600));
    assert_eq!(c.gates().last_victory, 2);
    // An operator result records no killer.
    let mut c = war_controller(Kind::Lunar, 62, start);
    c.command("result karus", start);
    assert!(c.take_actions().contains(&Action::RecordWinner {
        winner: 1,
        killer: None
    }));
}

fn captain_fixture() -> (crate::lobby::Lobby, Vec<crate::world_entry::Session>) {
    let lobby = crate::social::tests::lobby();
    // (name, nation, zone)
    let who = [
        ("KChief1", 1u8, 61u8),
        ("KChief2", 1, 61),
        ("KFar", 1, 21),
        ("KMember", 1, 61),
        ("EChief", 2, 61),
    ];
    let mut sessions: Vec<_> = who
        .iter()
        .map(|(name, nation, _)| crate::social::tests::player(&lobby, name, *nation, 60))
        .collect();
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO clans VALUES(1,'Clan1',1),(2,'Clan2',1),(3,'Clan3',1),(4,'Clan4',2);
             INSERT INTO clan_members VALUES('KChief1',0,1,1),('KChief2',0,2,1),('KFar',0,3,1),
              ('KMember',0,1,5),('EChief',0,4,1);
             INSERT INTO clan_ranks VALUES(1,2,1,100),(2,1,1,500),(3,3,1,900),(4,1,1,10);",
        )
        .unwrap();
    for (s, (name, _, zone)) in sessions.iter_mut().zip(who) {
        s.position.zone = zone;
        s.skills.hp = 100;
        // Reloads the clan rank from the database.
        crate::social::synchronize(&lobby, name, s);
    }
    (lobby, sessions)
}

fn chat_texts(packets: &[Vec<u8>]) -> Vec<String> {
    packets
        .iter()
        .filter(|p| p.starts_with(&[0x10, 8]))
        .map(|p| String::from_utf8_lossy(&p[8..]).to_string())
        .collect()
}

#[test]
fn captains_follow_clan_rank_show_fame_100_chat_and_are_announced() {
    let (lobby, sessions) = captain_fixture();
    let mut c = controller();
    crate::event_runtime::apply(&lobby, &mut c, vec![Action::SelectCaptains { zone: 61 }]);
    let id = |name: &str| {
        sessions
            .iter()
            .find(|s| s.character.name == name)
            .unwrap()
            .player_id
    };
    let mut hub = lobby.social.lock().unwrap();
    let mut captains: Vec<_> = hub.events.captains.iter().cloned().collect();
    captains.sort();
    assert_eq!(
        captains,
        ["echief", "kchief1", "kchief2"],
        "chiefs in the war zone only; the far chief and plain members are skipped"
    );
    assert_eq!(hub.display_fame(id("KChief1")), 100);
    assert_eq!(hub.display_fame(id("KMember")), 5);
    // Others see fame 100 in the player-in packet (after nation and clan id).
    let user_in = hub.user_in(id("KChief1"));
    let at = 2 + 2 + 1 + "KChief1".len() + 1 + 2;
    assert_eq!(user_in[at], 100);
    // The chief is told through the native authority change.
    let mut authority = vec![0x58, 1];
    authority.extend(id("KChief1").to_le_bytes());
    authority.push(100);
    let own = hub.take_queue(id("KChief1"));
    assert!(own.contains(&authority));
    // Karus hears the list best clan first; El Morad hears only its own.
    assert!(chat_texts(&own).iter().any(|t| {
        t.contains("The captain(s) for Karus is(are) [Clan2][KChief2], [Clan1][KChief1]")
    }));
    let member = hub.take_queue(id("KMember"));
    assert!(chat_texts(&member).iter().all(|t| !t.contains("El Morad")));
    let elmo = hub.take_queue(id("EChief"));
    assert!(
        chat_texts(&elmo)
            .iter()
            .any(|t| t.contains("captain(s) for El Morad is(are) [Clan4][EChief]"))
    );
    // Commander chat: captains only, to the whole nation including themselves.
    assert!(!hub.chat(id("KMember"), 13, b"hold"));
    assert!(hub.chat(id("KChief1"), 13, b"attack"));
    for name in ["KChief1", "KChief2", "KMember", "KFar"] {
        assert!(
            hub.take_queue(id(name))
                .iter()
                .any(|p| p.starts_with(&[0x10, 13, 1]) && p.ends_with(b"attack")),
            "{name}"
        );
    }
    assert!(
        hub.take_queue(id("EChief"))
            .iter()
            .all(|p| !p.starts_with(&[0x10, 13]))
    );
    // A fallen captain is announced to the nation but keeps the rank.
    hub.announce_death(id("KChief2"));
    assert!(
        chat_texts(&hub.take_queue(id("KMember")))
            .iter()
            .any(|t| t.contains("[Clan2][KChief2], the captain for Karus has been killed"))
    );
    assert_eq!(hub.display_fame(id("KChief2")), 100);
    // Disconnecting (relog) drops the rank; the war end restores the others.
    hub.disconnect(id("KChief2"));
    assert!(!hub.events.captains.contains("kchief2"));
    drop(hub);
    crate::event_runtime::apply(&lobby, &mut c, vec![Action::ClearCaptains]);
    let mut hub = lobby.social.lock().unwrap();
    assert!(hub.events.captains.is_empty());
    assert_eq!(hub.display_fame(id("KChief1")), 1);
    let mut restore = vec![0x58, 1];
    restore.extend(id("KChief1").to_le_bytes());
    restore.push(1);
    assert!(hub.take_queue(id("KChief1")).contains(&restore));
}

#[test]
fn the_last_winner_is_stored_and_sent_after_the_position_on_entry_and_zone_change() {
    let lobby = crate::social::tests::lobby();
    let mut c = controller();
    crate::event_runtime::apply(
        &lobby,
        &mut c,
        vec![Action::RecordWinner {
            winner: 2,
            killer: Some("Kar".into()),
        }],
    );
    crate::event_runtime::apply(
        &lobby,
        &mut c,
        vec![Action::RecordWinner {
            winner: 1,
            killer: None,
        }],
    );
    let (nation, killer): (u8, String) = lobby
        .db
        .lock()
        .unwrap()
        .query_row("SELECT nation,killer FROM war_last_result", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((nation, killer.as_str()), (1, ""), "one row, latest war");
    let mut s = crate::social::tests::player(&lobby, "Victor", 1, 60);
    assert_eq!(*s.select_response(0).last().unwrap(), 0);
    assert_eq!(*s.select_response(2).last().unwrap(), 2);
    lobby.social.lock().unwrap().events.gates.last_victory = 2;
    let destination = crate::movement::Position {
        zone: 1,
        x: 3540,
        z: 1610,
        y: 0,
    };
    let packet = crate::travel::begin(&lobby, &mut s, destination);
    assert_eq!(packet[..4], [0x27, 3, 1, 0]);
    assert_eq!(*packet.last().unwrap(), 2);
}

/// A lobby with a world and three static NPCs in `zone`: a Karus sundry paying
/// NP (K_NPC `iLoyalty` 300), a Karus NPC with no NP, and an El Morad sundry.
fn service_lobby(zone: u8) -> Option<crate::lobby::Lobby> {
    let mut lobby = crate::social::tests::lobby();
    let mut world = world_fixture(&lobby)?;
    world.social = Some(lobby.social.clone());
    {
        let db = lobby.db.lock().unwrap();
        crate::population::initialize(&db).unwrap();
        db.execute_batch("CREATE TABLE IF NOT EXISTS world_reference_rules (table_name TEXT NOT NULL, rule_id INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(table_name,rule_id));").unwrap();
        for (id, prototype, nation, kind) in [
            (12100u16, 15001u16, 1u8, 21u8),
            (12101, 15002, 1, 21),
            (12102, 15003, 2, 21),
        ] {
            db.execute(
                "INSERT INTO world_spawns VALUES (?1,'t',?1,0,0,?2,?3,100,'Sundries',?4,0,?5,50,100,0,0,0,3000,3000,3000,3000,20,20,10,10,10,10,10,10,5000,0,0,'')",
                rusqlite::params![id, zone, prototype, kind, nation],
            )
            .unwrap();
            let loyalty = if prototype == 15002 { 0 } else { 300 };
            db.execute(
                "INSERT INTO world_reference_rules VALUES('OBJECT_NPC',?1,?2)",
                rusqlite::params![
                    prototype,
                    format!(
                        r#"{{"iLoyalty":"{loyalty}","iExp":"100","iHpPoint":"800","sAc":"500"}}"#
                    )
                ],
            )
            .unwrap();
        }
    }
    let merchants = crate::population::load(&lobby.db.lock().unwrap(), &reko_common::game_dir());
    lobby.merchants = merchants
        .map(|rows| rows.into_iter().map(crate::shops::merchant).collect())
        .unwrap_or_default();
    lobby.monsters = Some(std::sync::Arc::new(world));
    Some(lobby)
}

fn enter_zone(lobby: &crate::lobby::Lobby, name: &str, nation: u8, zone: u8) {
    let mut player = crate::social::tests::player(lobby, name, nation, 80);
    player.position.zone = zone;
    crate::social::synchronize(lobby, name, &mut player);
}

fn hit_in(zone: u8) -> crate::monsters::Attack {
    let mut attack = strike();
    attack.position.zone = zone;
    attack
}

#[test]
fn war_arms_enemy_sundries_with_np_only_and_releases_them() {
    let Some(lobby) = service_lobby(61) else {
        return;
    };
    assert_eq!(lobby.merchants.len(), 3, "fixture merchants must load");
    enter_zone(&lobby, "svck", 1, 61);
    enter_zone(&lobby, "svce", 2, 61);
    let world = lobby.monsters.clone().unwrap();
    let count = crate::event_runtime::arm_service_npcs(&lobby, 61, EventTag::War, true).unwrap();
    assert_eq!(count, 2, "the 0-NP NPC stays static");
    let armed = world.armed_ids();
    assert!(armed.contains(&12100) && armed.contains(&12102) && !armed.contains(&12101));
    // K_NPC HP/armor with the war scaling: half HP, a fifth of armor.
    assert_eq!(world.target_attributes(12100), (400, 100));
    assert!(
        world
            .hit_owned(12100, hit_in(61), Some("svck"), || Ok(()))
            .is_err(),
        "same nation cannot damage"
    );
    assert!(
        world
            .hit_owned(12101, hit_in(61), Some("svce"), || Ok(()))
            .is_err(),
        "static NPCs are not combat entities"
    );
    assert!(
        world
            .hit_owned(12100, hit_in(61), Some("svce"), || Ok(()))
            .unwrap()
            .dead
    );
    // Kill credit pays the prototype's XP/NP later; the war count ignores it.
    let credits = world.take_experience("svce");
    assert_eq!(credits.len(), 1);
    assert_eq!(credits[0].prototype, 15001);
    assert!(credits[0].npc);
    assert!(world.take_quest_kills("svce").is_empty());
    // A keeper killed beside the service NPC still counts toward victory.
    let mut keeper = spawn(12500, 2, 61);
    keeper.prototype = 11041;
    assert_eq!(world.arm(vec![keeper], EventTag::War, false).len(), 1);
    world
        .hit_owned(12500, hit_in(61), Some("svck"), || Ok(()))
        .unwrap();
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let Rule::War(rule) = c.schedule[2].rule.clone() else {
        panic!("war rule");
    };
    c.start_war(Kind::Lunar, rule, 61, start).unwrap();
    for death in world.take_event_deaths() {
        c.war_npc_killed(death.nation, death.prototype, "svce", "", start);
    }
    assert_eq!(
        c.war.as_ref().unwrap().killed,
        [0, 1],
        "only the keeper counts"
    );
    // It respawns with its imported timer while the war runs.
    let (respawn, _) = world.respawn_and_position_for_test(12100);
    assert!(respawn > 0 && respawn < u64::MAX);
    world.tick(respawn + 1);
    assert_eq!(world.target_attributes(12100), (400, 100));
    assert!(
        world
            .hit_owned(12100, hit_in(61), Some("svce"), || Ok(()))
            .is_ok()
    );
    assert_eq!(world.despawn_event(EventTag::War), 3);
    assert!(world.armed_ids().is_empty());
}

#[test]
fn invasion_arms_homeland_service_npcs_passively_and_releases_them() {
    let Some(lobby) = service_lobby(1) else {
        return;
    };
    assert_eq!(lobby.merchants.len(), 3, "fixture merchants must load");
    enter_zone(&lobby, "invk", 1, 1);
    enter_zone(&lobby, "inve", 2, 1);
    let world = lobby.monsters.clone().unwrap();
    // Not invaded: nothing is armed and enemies cannot touch static NPCs.
    crate::event_runtime::invade_homeland(&lobby, 1, false);
    assert!(world.armed_ids().is_empty());
    crate::event_runtime::invade_homeland(&lobby, 2, true);
    assert!(world.armed_ids().is_empty(), "only the invaded homeland");
    world.set_guard_invaded(1, true);
    crate::event_runtime::invade_homeland(&lobby, 1, true);
    let armed = world.armed_ids();
    assert!(armed.contains(&12100) && armed.contains(&12102) && !armed.contains(&12101));
    // Unscaled K_NPC values; only the enemy nation can damage them.
    assert_eq!(world.target_attributes(12100), (800, 500));
    assert!(
        world
            .hit_owned(12100, hit_in(1), Some("invk"), || Ok(()))
            .is_err()
    );
    // They never attack or move.
    let (_, before) = world.respawn_and_position_for_test(12100);
    let mut now = crate::skills::now_ms();
    for _ in 0..40 {
        now += 250;
        assert!(world.tick(now).iter().all(|e| e.packet[0] != 0x08));
    }
    assert_eq!(world.respawn_and_position_for_test(12100).1, before);
    assert!(
        world
            .hit_owned(12100, hit_in(1), Some("inve"), || Ok(()))
            .unwrap()
            .dead
    );
    assert_eq!(world.take_experience("inve").len(), 1);
    // Entities of other tags or zones are not released with the invasion.
    world.arm_guards(vec![spawn(12600, 1, 1)]);
    world.arm_passive(vec![spawn(12601, 2, 2)], EventTag::Invasion);
    // The end of the invasion returns them to static NPCs; the killed one is
    // cleared and shown again.
    let mut events = world.events.subscribe();
    world.set_guard_invaded(1, false);
    crate::event_runtime::invade_homeland(&lobby, 1, false);
    let armed = world.armed_ids();
    assert!(armed.contains(&12600) && armed.contains(&12601));
    assert!(!armed.contains(&12100) && !armed.contains(&12102));
    let mut packets = Vec::new();
    while let Ok(e) = events.try_recv() {
        packets.push(e.packet);
    }
    let out = [&[0x0a, 2][..], &12100u16.to_le_bytes()].concat();
    let at = packets
        .iter()
        .position(|p| *p == out)
        .expect("corpse cleared");
    assert_eq!(packets[at + 1][..4], [0x0a, 1, 0x44, 0x2f]);
    assert_eq!(
        packets.iter().filter(|p| p[..2] == [0x0a, 2]).count(),
        1,
        "living released NPCs need no packets"
    );
    assert!(
        world
            .hit_owned(12100, hit_in(1), Some("inve"), || Ok(()))
            .is_err()
    );
}

/// Scope of every announcement containing `text` (so duplicates show up).
fn announcements(actions: &[Action], text: &str) -> Vec<(Option<u8>, Option<u8>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Announce(t) if t.contains(text) => Some((None, None)),
            Action::AnnounceTo {
                zone,
                nation,
                text: t,
            } if t.contains(text) => Some((*zone, *nation)),
            _ => None,
        })
        .collect()
}

fn position(actions: &[Action], text: &str) -> usize {
    actions
        .iter()
        .position(|a| match a {
            Action::Announce(t) | Action::AnnounceTo { text: t, .. } => t.contains(text),
            _ => false,
        })
        .unwrap_or_else(|| panic!("{text} not announced"))
}

fn logged(actions: &[Action], text: &str) -> Vec<Option<u8>> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::AnnounceLog { zone, text: t } if t.contains(text) => Some(*zone),
            _ => None,
        })
        .collect()
}

#[test]
fn temple_notices_are_top_screen_announcements_with_1453_scope() {
    let everyone = vec![(None, None)];
    let zone = vec![(Some(TEMPLE_ZONE), None)];
    let mut c = controller();
    let start = at(Weekday::Mon, 22, 15, 0);
    c.tick(start - Duration::seconds(1));
    let mut actions = c.tick(start);
    actions.extend(run(&mut c, start, start + Duration::seconds(300)));
    c.set_temple_alive(0);
    let end = start + Duration::seconds(375 + 45 * 56 + 5);
    actions.extend(run(&mut c, start + Duration::seconds(300), end));
    assert_eq!(
        announcements(&actions, "gate to the Forgotten Temple"),
        everyone
    );
    assert_eq!(announcements(&actions, "Monsters are appearing"), zone);
    assert_eq!(announcements(&actions, "eliminated all the monsters"), zone);
    assert!(!actions.iter().any(|a| matches!(a, Action::Notice { .. })));

    // A failed run closes with notice 202 to everyone, once.
    let mut c = controller();
    c.tick(start - Duration::seconds(1));
    c.tick(start);
    c.set_temple_alive(5);
    let actions = run(&mut c, start, start + Duration::seconds(3000 + 31));
    assert_eq!(
        announcements(&actions, "Forgotten Temple is now over"),
        everyone
    );
    assert!(announcements(&actions, "eliminated all the monsters").is_empty());
}

#[test]
fn war_notices_follow_1453_chat_type_and_nation_scope() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let rule = match &c.schedule[2].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::Lunar, rule, 61, start).unwrap();
    let actions = c.take_actions();
    assert_eq!(
        announcements(&actions, "Lunar Gate is open"),
        vec![(None, None)]
    );
    for (nation, prototype) in [(2, 11042), (2, 11047), (2, 11041)] {
        c.war_npc_killed(nation, prototype, "Kar", "Clan", start);
    }
    let actions = c.take_actions();
    // Keeper kills: announcement plus a wrapped chat-log copy, once, everywhere.
    assert_eq!(
        announcements(&actions, "gatekeeper is [Clan][Kar]"),
        vec![(None, None)]
    );
    assert_eq!(logged(&actions, "gatekeeper"), vec![None]);
    // Winner text only to the winner, loser text only to the loser, both
    // before the kill text (the 1453 result runs first).
    assert_eq!(
        announcements(&actions, "Karus is victorious"),
        vec![(None, Some(1))]
    );
    assert!(announcements(&actions, "Karus have lost").is_empty());
    assert_eq!(
        announcements(&actions, "El Morad have lost"),
        vec![(None, Some(2))]
    );
    let kill = position(&actions, "gatekeeper");
    assert!(position(&actions, "Karus is victorious") < kill);
    assert!(position(&actions, "El Morad have lost") < kill);
    // The invasion lines are RE-KO additions: plain chat notices.
    assert!(announcements(&actions, "can invade").is_empty());
    assert!(texts(&actions).iter().any(|t| t.contains("can invade")));
    // The banish text after the close is always the 132 one.
    let banish = "enemy's territory will be teleported";
    assert!(announcements(&actions, banish).is_empty());
    let end = run(&mut c, start, start + Duration::seconds(7200 + 21));
    assert_eq!(announcements(&end, banish), vec![(None, None)]);
    assert!(announcements(&end, "defeated nation").is_empty());
}

#[test]
fn nereid_status_is_announced_and_logged_to_zone_64() {
    let mut c = controller();
    let start = at(Weekday::Fri, 20, 0, 0);
    let rule = match &c.schedule[2].rule {
        Rule::War(r) => r.clone(),
        _ => unreachable!(),
    };
    c.start_war(Kind::Lunar, rule, 64, start).unwrap();
    c.take_actions();
    let actions = run(&mut c, start, start + Duration::seconds(151));
    assert_eq!(announcements(&actions, "Points"), vec![(None, None)]);
    assert_eq!(logged(&actions, "Points"), vec![Some(64)]);
}

#[test]
fn siege_notices_are_announcements() {
    let mut c = controller();
    let rule = match &c.schedule[4].rule {
        Rule::Siege(r) => r.clone(),
        _ => unreachable!(),
    };
    let start = at(Weekday::Sun, 19, 50, 0);
    c.start_siege(rule, start).unwrap();
    let actions = c.take_actions();
    let text = "There are 10 minutes remaining in the Castle Siege War.";
    assert_eq!(announcements(&actions, text), vec![(None, None)]);
    assert!(announcements(&actions, "about to begin").is_empty());
    assert!(!actions.iter().any(|a| matches!(a, Action::Notice { .. })));
}
