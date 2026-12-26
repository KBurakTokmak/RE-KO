use super::*;
use crate::events::{Action, Controller, Gates, parse_entry};
use crate::movement::Position;
use chrono::NaiveDate;

fn at(seconds: i64) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 11, 23)
        .unwrap()
        .and_hms_opt(20, 0, 0)
        .unwrap()
        + Duration::seconds(seconds)
}

fn rule() -> BdwRule {
    parse_rule(
        r#"{"signup_minutes":5,"prepare_seconds":30,"fight_minutes":20,"result_seconds":20,"room_size":8,"win_np":200,"participation_np":50}"#,
        [
            r#"{"level_min":50,"level_max":59,"monument_hp":100000,"monument_armor":300,"monument_resistance":100}"#,
            r#"{"level_min":60,"level_max":69,"monument_hp":160000,"monument_armor":400,"monument_resistance":100}"#,
            r#"{"level_min":70,"level_max":80,"monument_hp":240000,"monument_armor":500,"monument_resistance":100}"#,
        ],
    )
    .unwrap()
}

fn controller() -> Controller {
    Controller {
        bdw_rule: Some(rule()),
        ..Controller::default()
    }
}

fn join(c: &mut Controller, name: &str, nation: u8, level: u8) -> String {
    c.bdw_toggle(name, name, nation, level, false, 21, true)
}

/// Ticks once per second from `from` (exclusive) to `to` (inclusive).
fn run(c: &mut Controller, from: i64, to: i64) -> Vec<Action> {
    (from + 1..=to).flat_map(|t| c.tick(at(t))).collect()
}

fn rooms(actions: &[Action]) -> Vec<(u16, Vec<String>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::BdwAssign { room, names } => Some((*room, names.clone())),
            _ => None,
        })
        .collect()
}

fn presence(names: &[(&str, u16)]) -> Vec<Presence> {
    names
        .iter()
        .map(|(key, room)| Presence {
            key: (*key).into(),
            zone: if *room == 0 { 21 } else { BDW_ZONE },
            room: *room,
            level: 75,
            ready: true,
        })
        .collect()
}

/// Presence at each queued player's bracket (others at level 75).
fn queued(c: &Controller, names: &[(&str, u16)]) -> Vec<Presence> {
    let mut online = presence(names);
    if let Some(bdw) = &c.bdw {
        for p in &mut online {
            if let Some(s) = bdw.queue.iter().find(|s| s.key == p.key) {
                p.level = bdw.rule.brackets[s.bracket].level_min;
            }
        }
    }
    online
}

fn room_notices(actions: &[Action], room: u16) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::BdwRoomNotice { room: r, text } if *r == room => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// NP rewards (names, NP); winners' chests are checked separately.
fn rewards(actions: &[Action]) -> Vec<(Vec<String>, u32)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::BdwReward { names, items, .. } => {
                let np = items.iter().find(|(id, _)| *id == NATIONAL_POINTS)?;
                Some((names.clone(), np.1))
            }
            _ => None,
        })
        .collect()
}

/// One 2v2 room (levels 70-80) whose four players arrived; fight running.
fn fighting() -> (Controller, u16) {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    for (name, nation) in [("k1", 1), ("k2", 1), ("e1", 2), ("e2", 2)] {
        join(&mut c, name, nation, 75);
    }
    let all = ["k1", "k2", "e1", "e2"];
    c.bdw_observe(&queued(&c, &all.map(|n| (n, 0))), &[]);
    let formed = run(&mut c, 0, 300);
    let room = rooms(&formed)[0].0;
    c.bdw_observe(&queued(&c, &all.map(|n| (n, room))), &[]);
    let started = run(&mut c, 300, 330);
    assert!(
        !started.iter().any(|a| matches!(a, Action::BdwSpawn { .. })),
        "monuments spawn once, when the room forms"
    );
    assert!(formed.contains(&Action::BdwSpawn {
        room,
        hp: 240000,
        armor: 500,
        resistance: 100,
        level: 80,
        karus: [44, 128],
        elmorad: [212, 136],
    }));
    c.bdw_set_monuments(room, &[(30001, 1), (30002, 2)]);
    assert!(c.gates().bdw_fighting(room));
    (c, room)
}

#[test]
fn rule_rows_parse_and_reject_invalid_data() {
    let rule = rule();
    assert_eq!(rule.brackets.len(), 3);
    assert_eq!(rule.brackets[1].monument_hp, 160000);
    assert_eq!(rule.karus_monument, [44, 128]);
    assert_eq!(rule.elmorad_monument, [212, 136]);
    assert!(
        parse_rule("{}", [] as [&str; 0]).is_err(),
        "brackets required"
    );
    for bad in [
        r#"{"level_min":60,"level_max":50,"monument_hp":1}"#,
        r#"{"level_min":50,"level_max":59,"monument_hp":0}"#,
    ] {
        assert!(parse_rule("{}", [bad]).is_err(), "{bad}");
    }
    let overlap = [
        r#"{"level_min":50,"level_max":60,"monument_hp":1}"#,
        r#"{"level_min":60,"level_max":69,"monument_hp":1}"#,
    ];
    assert!(parse_rule("{}", overlap).is_err());
    assert!(parse_rule(r#"{"room_size":9}"#, [overlap[0]]).is_err());
    assert_eq!(
        rule.monument_decay,
        vec![[10, 75], [5, 50]],
        "owner default"
    );
    let single = [r#"{"level_min":50,"level_max":59,"monument_hp":1}"#];
    assert!(parse_rule(r#"{"monument_decay":[[10,0]]}"#, single).is_err());
    assert!(parse_rule(r#"{"monument_decay":[[10,101]]}"#, single).is_err());
    assert!(
        parse_rule(r#"{"monument_decay":[]}"#, single).is_ok(),
        "empty: no weakening"
    );
    // The schedule is empty by default; an owner row only opens sign-up.
    let entry = parse_entry(6, r#"{"event":"bdw","days":["sat"],"time":"21:00"}"#)
        .unwrap()
        .unwrap();
    assert_eq!(entry.kind, crate::events::Kind::Bdw);
}

#[test]
fn rooms_take_first_queued_per_side_up_to_the_room_size() {
    let karus: Vec<u32> = (0..14).collect();
    let elmorad: Vec<u32> = (100..115).collect();
    let (rooms, left) = form_rooms(&karus, &elmorad, 8);
    assert_eq!(rooms.len(), 2);
    assert_eq!((rooms[0].0.len(), rooms[0].1.len()), (8, 8));
    assert_eq!((rooms[1].0.len(), rooms[1].1.len()), (6, 6));
    assert_eq!(rooms[0].0[0], 0);
    assert_eq!(rooms[1].1[0], 108);
    assert_eq!(left, vec![114]);
    let (rooms, left) = form_rooms(&[1, 2], &[] as &[u32], 8);
    assert!(rooms.is_empty());
    assert_eq!(left, vec![1, 2]);
}

#[test]
fn bracket_queues_form_rooms_and_tell_the_unmatched() {
    let mut c = controller();
    assert!(join(&mut c, "early", 1, 75).contains("not open"));
    c.start_bdw(at(0)).unwrap();
    assert!(c.start_bdw(at(0)).unwrap_err().contains("already running"));
    assert!(c.gates().bdw.unwrap().signup);
    assert!(join(&mut c, "low", 1, 45).contains("levels 50-59, 60-69, 70-80"));
    assert!(
        c.bdw_toggle("gm", "gm", 1, 75, true, 21, true)
            .contains("Administrators")
    );
    assert!(
        c.bdw_toggle("dead", "dead", 1, 75, false, 21, false)
            .contains("right now")
    );
    let mut names = Vec::new();
    for i in 0..15 {
        if i < 14 {
            names.push(format!("k{i}"));
            join(&mut c, &format!("k{i}"), 1, 70 + (i % 10) as u8);
        }
        names.push(format!("e{i}"));
        let reply = join(&mut c, &format!("e{i}"), 2, 80);
        assert!(reply.contains("levels 70-80"), "{reply}");
    }
    // 50-59: one pair and a Karus leftover; 60-69: El Morad only.
    for (name, nation, level) in [
        ("lowk", 1, 55),
        ("lowk2", 1, 50),
        ("lowe", 2, 59),
        ("mid1", 2, 60),
        ("mid2", 2, 69),
        ("quitter", 1, 65),
    ] {
        names.push(name.into());
        join(&mut c, name, nation, level);
    }
    assert!(join(&mut c, "quitter", 1, 65).contains("left the"));
    // Queued players who go offline are dropped.
    names.push("gone".into());
    join(&mut c, "gone", 1, 55);
    names.retain(|n| n != "gone");
    let online: Vec<(&str, u16)> = names.iter().map(|n| (n.as_str(), 0)).collect();
    c.bdw_observe(&queued(&c, &online), &[]);
    let status = c.command("status", at(10));
    assert!(status[0].contains("70-80 K14/E15"), "{status:?}");
    assert!(status[0].contains("50-59 K2/E1"), "{status:?}");
    let actions = run(&mut c, 0, 299);
    assert!(rooms(&actions).is_empty(), "sign-up lasts five minutes");
    let actions = run(&mut c, 299, 300);
    let formed = rooms(&actions);
    assert_eq!(formed.len(), 3);
    let sizes: Vec<usize> = formed.iter().map(|(_, n)| n.len()).collect();
    assert_eq!(sizes, [2, 16, 12]);
    assert_eq!(formed[0].1, ["lowk", "lowe"]);
    assert!(formed[1].1.contains(&"k0".to_string()) && formed[1].1.contains(&"e7".to_string()));
    assert!(formed[2].1.contains(&"k13".to_string()) && formed[2].1.contains(&"e13".to_string()));
    let unmatched: Vec<Vec<String>> = actions
        .iter()
        .filter_map(|a| match a {
            Action::BdwTell { names, text } if text.contains("No Border Defence War opponent") => {
                Some(names.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        unmatched,
        vec![
            vec!["lowk2".to_string()],
            vec!["mid1".into(), "mid2".into()],
            vec!["e14".into()]
        ]
    );
    assert!(!c.gates().bdw.unwrap().signup);
    assert!(join(&mut c, "late", 1, 75).contains("not open"));
}

fn kill(room: u16, nation: u8) -> BdwKill {
    BdwKill {
        room,
        nation,
        killer: "Ann".into(),
        victim: "Bob".into(),
    }
}

#[test]
fn the_room_reads_each_kill_and_the_score_once_a_minute() {
    let (mut c, room) = fighting();
    c.take_actions();
    c.bdw_kill(kill(room, 2));
    c.bdw_kill(kill(room, 2));
    let notices = room_notices(&run(&mut c, 330, 330 + 125), room);
    assert_eq!(
        notices,
        [
            "Ann killed Bob.",
            "Ann killed Bob.",
            "Border Defence War score: (Karus) 0 : 2 (El Morad), 19 minute(s) left.",
            "Border Defence War score: (Karus) 0 : 2 (El Morad), 18 minute(s) left.",
        ]
    );
}

#[test]
fn nobody_matched_cancels_the_run() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    join(&mut c, "alone", 1, 75);
    c.bdw_observe(&queued(&c, &[("alone", 0)]), &[]);
    let actions = run(&mut c, 0, 301);
    assert!(rooms(&actions).is_empty());
    assert!(actions.contains(&Action::Despawn(EventTag::Bdw)));
    assert!(!c.running(crate::events::Kind::Bdw));
}

#[test]
fn destroying_the_enemy_monument_wins_and_rewards_the_room() {
    let (mut c, room) = fighting();
    c.bdw_kill(kill(room, 1));
    // Unknown entities and the wrong room are ignored.
    c.bdw_monument_destroyed(31000, at(340));
    c.bdw_kill(kill(room + 1, 2));
    let mut actions = c.take_actions();
    assert_eq!(room_notices(&actions, room), ["Ann killed Bob."]);
    c.bdw_monument_destroyed(30002, at(341));
    actions.extend(c.take_actions());
    let notices = room_notices(&actions, room);
    assert!(
        notices.iter().any(|n| n.starts_with(
            "Karus wins the Border Defence War: Karus destroyed the El Morad monument"
        )),
        "{notices:?}"
    );
    assert!(actions.contains(&Action::BdwResult {
        room,
        winner: Some(1),
        native: true
    }));
    assert!(actions.contains(&Action::BdwDespawnRoom { room }));
    assert_eq!(
        rewards(&actions),
        vec![
            (vec!["k1".into(), "k2".into()], 200),
            (vec!["e1".into(), "e2".into()], 50)
        ],
        "winners get the victory NP, losers who stayed the participation NP"
    );
    assert!(!c.gates().bdw_fighting(room), "PvP ends with the result");
    // Released after the result countdown, then the run closes.
    let all = ["k1", "k2", "e1", "e2"];
    c.bdw_observe(&queued(&c, &all.map(|n| (n, room))), &[]);
    let later = run(&mut c, 341, 362);
    assert!(later.contains(&Action::BdwRelease {
        names: all.map(String::from).to_vec()
    }));
    assert!(later.contains(&Action::Despawn(EventTag::Bdw)));
    assert!(!c.running(crate::events::Kind::Bdw));
}

#[test]
fn time_out_decides_by_kills_or_draws() {
    let (mut c, room) = fighting();
    c.bdw_kill(kill(room, 2));
    c.bdw_kill(kill(room, 2));
    c.bdw_kill(kill(room, 1));
    c.take_actions();
    let actions = run(&mut c, 330, 330 + 1199);
    assert!(rewards(&actions).is_empty(), "the fight lasts 20 minutes");
    let actions = run(&mut c, 330 + 1199, 330 + 1200);
    assert!(actions.contains(&Action::BdwResult {
        room,
        winner: Some(2),
        native: true
    }));
    assert!(room_notices(&actions, room)[0].contains("El Morad wins"));
    assert_eq!(rewards(&actions)[0].0, ["e1", "e2"]);

    let (mut c, room) = fighting();
    c.bdw_kill(kill(room, 2));
    c.bdw_kill(kill(room, 1));
    let actions = run(&mut c, 330, 330 + 1200);
    assert!(actions.contains(&Action::BdwResult {
        room,
        winner: None,
        native: true
    }));
    assert!(
        room_notices(&actions, room)
            .iter()
            .any(|n| n.contains("draw"))
    );
    assert_eq!(
        rewards(&actions),
        vec![(vec!["k1".into(), "k2".into(), "e1".into(), "e2".into()], 50)]
    );
}

#[test]
fn leavers_are_out_and_an_empty_side_loses() {
    let (mut c, room) = fighting();
    // A disconnect is out for good, even if the name comes back online.
    c.bdw_observe(
        &queued(
            &c,
            &[("k1", room), ("k2", room), ("e1", room), ("e2", room)],
        ),
        &["e1".into()],
    );
    let actions = c.take_actions();
    assert!(actions.contains(&Action::BdwRelease {
        names: vec!["e1".into()]
    }));
    // Leaving zone 84 after arriving is out as well; the team plays short.
    c.bdw_observe(&queued(&c, &[("k1", room), ("k2", 0), ("e2", room)]), &[]);
    assert!(c.take_actions().contains(&Action::BdwRelease {
        names: vec!["k2".into()]
    }));
    assert!(c.gates().bdw_fighting(room));
    c.bdw_observe(&queued(&c, &[("k1", room)]), &[]);
    let actions = run(&mut c, 330, 331);
    assert!(actions.contains(&Action::BdwResult {
        room,
        winner: Some(1),
        native: true
    }));
    assert_eq!(
        rewards(&actions),
        vec![(vec!["k1".into()], 200)],
        "leavers get nothing"
    );
}

#[test]
fn players_who_never_arrive_are_out_at_the_fight_start() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    for (name, nation) in [("k1", 1), ("e1", 2), ("e2", 2), ("k2", 1)] {
        join(&mut c, name, nation, 55);
    }
    c.bdw_observe(
        &queued(&c, &[("k1", 0), ("e1", 0), ("e2", 0), ("k2", 0)]),
        &[],
    );
    let formed = run(&mut c, 0, 300);
    let room = rooms(&formed)[0].0;
    assert!(
        formed
            .iter()
            .any(|a| matches!(a, Action::BdwSpawn { hp: 100000, .. }))
    );
    // e2 is still elsewhere at the fight start; k2 never arrives either.
    c.bdw_observe(
        &queued(&c, &[("k1", room), ("e1", room), ("e2", 0), ("k2", 0)]),
        &[],
    );
    let actions = run(&mut c, 300, 330);
    assert!(actions.contains(&Action::BdwRelease {
        names: vec!["k2".into(), "e2".into()]
    }));
    assert!(c.gates().bdw_fighting(room));
}

#[test]
fn operator_start_advance_result_status_and_stop() {
    let mut c = Controller::default();
    assert!(c.command("start bdw", at(0))[0].contains("not imported"));
    let mut c = controller();
    assert_eq!(
        c.command("start bdw", at(0))[0],
        "Border Defence War sign-up opened."
    );
    for (name, nation) in [("k1", 1), ("e1", 2), ("k2", 1), ("e2", 2)] {
        join(&mut c, name, nation, 65);
    }
    c.bdw_observe(
        &queued(&c, &[("k1", 0), ("e1", 0), ("k2", 0), ("e2", 0)]),
        &[],
    );
    assert!(c.command("advance bdw", at(5))[0].contains("rooms form"));
    let room = rooms(&c.tick(at(6)))[0].0;
    c.bdw_observe(
        &queued(
            &c,
            &[("k1", room), ("e1", room), ("k2", room), ("e2", room)],
        ),
        &[],
    );
    assert!(c.command("advance bdw", at(7))[0].contains("start on the next tick"));
    c.tick(at(8));
    assert!(c.gates().bdw_fighting(room));
    let status = c.command("status", at(9));
    assert!(
        status
            .iter()
            .any(|l| l.starts_with(&format!("BDW room {room} (60-69): fight")))
    );
    assert!(c.command("result bdw 99 karus", at(9))[0].contains("not running"));
    assert!(c.command("result bdw x", at(9))[0].starts_with("Use op event result bdw"));
    assert!(c.command("result bdw", at(9))[0].starts_with("Use op event result bdw"));
    assert_eq!(
        c.command(&format!("result bdw {room} elmorad"), at(9))[0],
        format!("Border Defence War room {room} result applied.")
    );
    assert!(c.take_actions().contains(&Action::BdwResult {
        room,
        winner: Some(2),
        native: true
    }));
    assert!(c.command("advance bdw", at(10))[0].contains("already finished"));
    assert!(c.command("stop bdw", at(10))[0].contains("stopped"));
    let actions = c.take_actions();
    assert!(actions.contains(&Action::BdwRelease {
        names: vec!["k1".into(), "k2".into(), "e1".into(), "e2".into()]
    }));
    assert!(actions.contains(&Action::Despawn(EventTag::Bdw)));
    assert!(rewards(&actions).is_empty(), "a stop pays nothing");
    assert!(c.gates().bdw.is_none());
    assert!(c.command("stop bdw", at(11))[0].contains("not running"));
}

#[test]
fn switching_bot_pvp_off_keeps_only_the_bots_out_of_the_war() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    let queue = |c: &Controller| c.bdw.as_ref().unwrap().queue.len();
    c.bdw_set_bots(&bots("b", 1, 75, 4, 1));
    c.bdw_toggle("k", "k", 1, 75, false, 21, true);
    assert_eq!(queue(&c), 5);
    c.set_bot_pvp(false);
    assert_eq!(queue(&c), 1, "the player stays signed up");
    assert!(c.bdw_wanted().is_none());
    c.bdw_set_bots(&bots("b", 1, 75, 4, 1));
    assert_eq!(queue(&c), 1);
    // The war and the open zones are there for players as ever.
    let gates = c.gates();
    assert!(gates.bdw.as_ref().unwrap().signup && gates.bot_pvp_off);
    assert!([71, 72].iter().all(|&z| gates.exit(z, 1, false).is_none()));
    c.set_bot_pvp(true);
    c.bdw_set_bots(&bots("b", 1, 75, 4, 1));
    assert_eq!(queue(&c), 5);
}

#[test]
fn a_scheduled_row_opens_sign_up() {
    let mut c = controller();
    c.schedule.push(
        parse_entry(6, r#"{"event":"bdw","time":"20:10"}"#)
            .unwrap()
            .unwrap(),
    );
    c.tick(at(0));
    let actions = run(&mut c, 0, 600);
    assert!(
        actions.iter().any(
            |a| matches!(a, Action::Announce(text) if text == "Border Defence War sign-up opens in 5 minutes.")
        )
    );
    assert!(c.gates().bdw.unwrap().signup);
}

#[test]
fn gates_send_relogged_players_home_and_no_room_means_no_change_elsewhere() {
    let gates = Gates::default();
    assert_eq!(
        gates.login_exit(BDW_ZONE, 1, 75, false, 0),
        Some(crate::events::Exit::Home)
    );
    assert_eq!(gates.login_exit(BDW_ZONE, 1, 75, true, 0), None);
    assert!(!gates.bdw_fighting(0));
    assert!(room_visible(0, 3) && room_visible(3, 0) && room_visible(3, 3));
    assert!(!room_visible(3, 4));
}

#[test]
fn event_zones_cannot_sign_up_and_unready_players_are_not_matched() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    for zone in [55, 48, 61, 64] {
        assert!(
            c.bdw_toggle("busy", "busy", 1, 75, false, zone, true)
                .contains("right now"),
            "{zone}"
        );
    }
    for (name, nation) in [("k1", 1), ("e1", 2), ("e2", 2)] {
        join(&mut c, name, nation, 75);
    }
    // e1 is loading at the close: e2 takes the slot and e1 leaves the queue.
    let mut online = presence(&[("k1", 0), ("e1", 0), ("e2", 0)]);
    online[1].ready = false;
    c.bdw_observe(&online, &[]);
    let actions = run(&mut c, 0, 300);
    assert_eq!(rooms(&actions)[0].1, ["k1", "e2"]);
    assert!(actions.contains(&Action::BdwTell {
        names: vec!["e1".into()],
        text: "You could not enter the Border Defence War (busy in another activity, dead or loading) and left the queue."
            .into()
    }));
}

#[test]
fn players_busy_in_protected_zones_are_dropped_not_pulled_out() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    for zone in [55, 48, 61, 64, 69, 81, 82, 83, 85, BDW_ZONE] {
        assert!(
            c.bdw_toggle("busy", "busy", 1, 75, false, zone, true)
                .contains("right now"),
            "{zone}"
        );
    }
    // Delos is ordinary until a Castle Siege runs.
    assert!(
        c.bdw_toggle("delos", "delos", 1, 75, false, 30, true)
            .contains("joined")
    );
    c.start_siege(
        crate::events::SiegeRule {
            countdown_s: 600,
            duration_s: 3600,
        },
        at(0),
    )
    .unwrap();
    assert!(
        c.bdw_toggle("delos", "delos", 1, 75, false, 30, true)
            .contains("left")
    );
    assert!(
        c.bdw_toggle("delos", "delos", 1, 75, false, 30, true)
            .contains("right now")
    );
    // Queued in Moradon, then entered the Chaos Dungeon, MSS or Delos (siege).
    let signups = [
        ("k1", 1),
        ("k2", 1),
        ("k3", 1),
        ("e1", 2),
        ("e2", 2),
        ("e3", 2),
    ];
    for (name, nation) in signups {
        join(&mut c, name, nation, 75);
    }
    let mut online = presence(&signups.map(|(n, _)| (n, 0)));
    online[0].zone = 85;
    online[1].zone = 81;
    online[3].zone = 30;
    c.bdw_observe(&online, &[]);
    let actions = run(&mut c, 0, 300);
    assert_eq!(rooms(&actions), vec![(1, vec!["k3".into(), "e2".into()])]);
    assert!(actions.contains(&Action::BdwTell {
        names: vec!["k1".into(), "k2".into(), "e1".into()],
        text: "You could not enter the Border Defence War (busy in another activity, dead or loading) and left the queue."
            .into()
    }));
    let assigned: Vec<String> = rooms(&actions).into_iter().flat_map(|r| r.1).collect();
    assert!(
        !assigned
            .iter()
            .any(|n| ["k1", "k2", "e1"].contains(&n.as_str()))
    );
}

#[test]
fn level_changes_move_the_queue_bracket_until_sign_up_closes() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    join(&mut c, "k59", 1, 59);
    join(&mut c, "e65", 2, 65);
    join(&mut c, "k80", 1, 80);
    join(&mut c, "e80", 2, 80);
    let mut online = presence(&[("k59", 0), ("e65", 0), ("k80", 0), ("e80", 0)]);
    online[0].level = 60;
    online[1].level = 65;
    online[2].level = 81;
    online[3].level = 80;
    c.bdw_observe(&online, &[]);
    let told = c.take_actions();
    assert!(told.contains(&Action::BdwTell {
        names: vec!["k59".into()],
        text: "Your level changed: you are now queued for levels 60-69.".into()
    }));
    assert!(told.iter().any(|a| matches!(a,
        Action::BdwTell { names, text } if names == &["k80"] && text.contains("no longer qualifies"))));
    let actions = run(&mut c, 0, 300);
    // k59 (now 60) meets e65 in 60-69; k80 left, so e80 is unmatched.
    assert_eq!(rooms(&actions), vec![(1, vec!["k59".into(), "e65".into()])]);
    assert!(actions.contains(&Action::BdwTell {
        names: vec!["e80".into()],
        text: "No Border Defence War opponent was available for you this time. Nothing was charged."
            .into()
    }));
}

#[test]
fn a_side_that_never_arrived_cancels_the_room() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    join(&mut c, "k1", 1, 75);
    join(&mut c, "e1", 2, 75);
    c.bdw_observe(&queued(&c, &[("k1", 0), ("e1", 0)]), &[]);
    let room = rooms(&run(&mut c, 0, 300))[0].0;
    c.bdw_observe(&queued(&c, &[("k1", room), ("e1", 0)]), &[]);
    let actions = run(&mut c, 300, 330);
    // The room is cancelled: no winner, no result screen and no rewards.
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::BdwResult { .. }))
    );
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::BdwRoomNotice { text, .. } if text.contains("cancelled")
    )));
    assert!(rewards(&actions).is_empty());
}

#[test]
fn owner_rewards_schedule_and_registration_announcements() {
    let mut rule = parse_rule(
        r#"{"signup_minutes":10,"signup_reminder_minutes":5,"prepare_seconds":30,"fight_minutes":20,"result_seconds":20,"room_size":8,"win_np":0,"win_item":379154000,"participation_np":75}"#,
        [
            r#"{"level_min":50,"level_max":59,"monument_hp":50000,"win_np":250}"#,
            r#"{"level_min":60,"level_max":69,"monument_hp":80000,"win_np":300}"#,
            r#"{"level_min":70,"level_max":80,"monument_hp":120000,"win_np":400}"#,
        ],
    )
    .unwrap();
    assert!(
        parse_rule(
            r#"{"signup_minutes":5,"signup_reminder_minutes":5}"#,
            [r#"{"level_min":50,"level_max":59,"monument_hp":1}"#]
        )
        .is_err(),
        "the reminder falls inside sign-up"
    );
    rule.native_ui = false;
    let mut c = Controller {
        bdw_rule: Some(rule),
        ..Controller::default()
    };
    for time in ["12:00", "19:30"] {
        c.schedule.push(
            parse_entry(
                6,
                &format!(r#"{{"event":"bdw","days":"daily","time":"{time}"}}"#),
            )
            .unwrap()
            .unwrap(),
        );
    }
    let start = at(0) - Duration::hours(8) - Duration::minutes(15); // 11:45
    c.tick(start);
    let mut actions = Vec::new();
    for s in 1..=(15 * 60 + 6 * 60) {
        actions.extend(c.tick(start + Duration::seconds(s)));
        if s == 15 * 60 + 60 {
            for (name, nation, level) in [("k", 1, 55), ("e", 2, 55), ("k2", 1, 75), ("e2", 2, 79)]
            {
                assert!(join(&mut c, name, nation, level).contains("joined"));
            }
        }
    }
    let announced: Vec<String> = actions
        .iter()
        .filter_map(|a| match a {
            Action::Announce(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        announced,
        [
            "Border Defence War sign-up opens in 10 minutes.",
            "Border Defence War sign-up opens in 5 minutes.",
            "Border Defence War sign-up opens in 1 minute.",
            "Border Defence War sign-up is open for 10 minutes (levels 50-59, 60-69, 70-80). Type cmd bdw to join or leave.",
            "Border Defence War sign-up closes in 5 minutes (levels 50-59, 60-69, 70-80). Type cmd bdw to join.",
        ]
    );
    assert!(
        c.gates().bdw.unwrap().signup,
        "registration lasts 10 minutes"
    );
    let names = [("k", 0), ("e", 0), ("k2", 0), ("e2", 0)];
    c.bdw_observe(&queued(&c, &names), &[]);
    let close = start + Duration::minutes(25);
    let formed = rooms(
        &(1..=5)
            .flat_map(|s| c.tick(close + Duration::seconds(s - 5)))
            .collect::<Vec<_>>(),
    );
    assert_eq!(formed.len(), 2);
    let (low, high) = (formed[0].0, formed[1].0);
    let placed: Vec<(&str, u16)> = vec![("k", low), ("e", low), ("k2", high), ("e2", high)];
    c.bdw_observe(&queued(&c, &placed), &[]);
    c.tick(close + Duration::seconds(31));
    c.bdw_set_monuments(low, &[(30001, 1), (30002, 2)]);
    c.bdw_set_monuments(high, &[(30003, 1), (30004, 2)]);
    c.bdw_monument_destroyed(30002, close + Duration::seconds(32));
    c.command(
        &format!("result bdw {high} draw"),
        close + Duration::seconds(32),
    );
    type Reward = (Vec<String>, Vec<(u32, u32)>);
    let rewarded: Vec<Reward> = c
        .take_actions()
        .into_iter()
        .filter_map(|a| match a {
            Action::BdwReward { names, items, .. } => Some((names, items)),
            _ => None,
        })
        .collect();
    assert_eq!(
        rewarded,
        vec![
            (
                vec!["k".into()],
                vec![(379154000, 1), (NATIONAL_POINTS, 250)]
            ),
            (vec!["e".into()], vec![(NATIONAL_POINTS, 75)]),
            (vec!["k2".into(), "e2".into()], vec![(NATIONAL_POINTS, 75)]),
        ],
        "winners: Red Treasure Chest and bracket NP; losers and draws: 75 NP"
    );
}

// ------------------------------------------------------------- runtime

/// Opens sign-up and publishes the gates like an operator start.
fn open(lobby: &crate::lobby::Lobby) {
    let gates = {
        let mut c = lobby.events.lock().unwrap();
        c.start_bdw(at(0)).unwrap();
        c.take_actions();
        c.gates()
    };
    lobby.social.lock().unwrap().events.gates = gates;
}

fn place(s: &mut crate::world_entry::Session, zone: u8, room: u16) {
    s.skills.hp = 100;
    s.event_room = room;
    s.position = Position {
        zone,
        x: 1280,
        z: 1280,
        y: 0,
    };
}

/// Bots `name0..` of a nation, the first `priests` of them priests.
fn bots(name: &str, nation: u8, level: u8, count: usize, priests: usize) -> Vec<BotSignup> {
    (0..count)
        .map(|i| BotSignup {
            name: format!("{name}{i}"),
            nation,
            level,
            priest: i < priests,
        })
        .collect()
}

#[test]
fn bots_fill_the_rooms_behind_the_players_with_a_priest_in_each() {
    let mut c = controller();
    assert!(c.bdw_wanted().is_none(), "no sign-up, no bots");
    c.bdw_set_bots(&bots("x", 1, 75, 4, 1));
    c.start_bdw(at(0)).unwrap();
    join(&mut c, "human", 1, 75);
    let (size, wanted) = c.bdw_wanted().unwrap();
    assert_eq!(size, 8);
    assert_eq!(
        wanted
            .iter()
            .map(|w| (w.level, w.players))
            .collect::<Vec<_>>(),
        [([50, 59], [0, 0]), ([60, 69], [0, 0]), ([70, 80], [1, 0])]
    );
    let mut all = bots("k", 1, 75, 15, 2);
    all.extend(bots("e", 2, 72, 16, 4));
    // Another bracket, and one that fits none.
    all.extend(bots("low", 1, 55, 4, 1));
    all.extend(bots("low_e", 2, 55, 4, 1));
    all.extend(bots("tiny", 1, 30, 2, 1));
    c.bdw_set_bots(&all);
    // Signing up again replaces the bots, never the players.
    c.bdw_set_bots(&all);
    assert_eq!(c.bdw_wanted().unwrap().1[2].players, [1, 0]);
    let names: Vec<String> = all
        .iter()
        .map(|b| b.name.clone())
        .chain(["human".to_owned()])
        .collect();
    let present: Vec<(&str, u16)> = names.iter().map(|n| (n.as_str(), 0)).collect();
    c.bdw_observe(&queued(&c, &present), &[]);
    let formed = rooms(&run(&mut c, 0, 600));
    assert_eq!(
        formed.iter().map(|r| r.1.len()).collect::<Vec<_>>(),
        [8, 16, 16]
    );
    let priest = |n: &String| all.iter().any(|b| b.name == *n && b.priest);
    for (_, names) in &formed {
        for side in ['k', 'e'] {
            let of = |n: &&String| match n.as_str() {
                "human" => side == 'k',
                n if n.starts_with("low_e") => side == 'e',
                n if n.starts_with("low") => side == 'k',
                n => n.starts_with(side),
            };
            let healers = names.iter().filter(of).filter(|n| priest(n)).count();
            assert!(healers >= 1, "{side} {names:?}");
            assert!(healers <= 2, "{side} {names:?}");
        }
        assert!(names.iter().all(|n| !n.starts_with("tiny")));
    }
    assert!(formed[1].1.contains(&"human".to_owned()), "players first");
    assert!(c.bdw_wanted().is_none(), "closed");
}

#[test]
fn a_players_priest_leads_a_room_and_a_side_of_players_keeps_its_order() {
    let mut c = controller();
    c.start_bdw(at(0)).unwrap();
    for i in 0..9 {
        join(&mut c, &format!("k{i}"), 1, 75);
    }
    c.bdw_mark_priest("k8");
    let side = |c: &Controller| -> Vec<Signup> {
        let queue = &c.bdw.as_ref().unwrap().queue;
        queue.iter().filter(|s| s.nation == 1).cloned().collect()
    };
    let names = |v: Vec<Signup>| v.into_iter().map(|s| s.name).collect::<Vec<_>>();
    assert_eq!(names(seat(side(&c), 8)), names(side(&c)));
    c.bdw_set_bots(&bots("b", 1, 75, 1, 1));
    let seated = names(seat(side(&c), 8));
    assert_eq!(seated.len(), 10);
    assert_eq!((seated[0].as_str(), seated[8].as_str()), ("k8", "b0"));
}

#[test]
fn rooms_isolate_visibility_hostility_and_area_targets() {
    let lobby = crate::social::tests::lobby();
    let mut karus = crate::social::tests::player(&lobby, "roomk", 1, 75);
    let mut elmo = crate::social::tests::player(&lobby, "roome", 2, 75);
    let mut other = crate::social::tests::player(&lobby, "othere", 2, 75);
    for (name, s, room) in [
        ("roomk", &mut karus, 1),
        ("roome", &mut elmo, 1),
        ("othere", &mut other, 2),
    ] {
        place(s, BDW_ZONE, room);
        crate::social::synchronize(&lobby, name, s);
    }
    let hub = || lobby.social.lock().unwrap();
    assert!(hub().can_see(karus.player_id, elmo.player_id));
    assert!(!hub().can_see(karus.player_id, other.player_id));
    assert!(!hub().can_see(other.player_id, elmo.player_id));
    assert!(
        !crate::pvp::is_hostile(&hub(), &karus, &elmo),
        "no PvP before the fight"
    );
    hub().events.gates.bdw = Some(BdwGate {
        signup: false,
        fighting: vec![1, 2],
    });
    assert!(crate::pvp::is_hostile(&hub(), &karus, &elmo));
    assert!(!crate::pvp::is_hostile(&hub(), &karus, &other));
    assert!(
        crate::pvp::validate_target(&lobby, &karus, other.player_id, karus.position, 50.0).is_err()
    );
    let center = karus.position;
    assert_eq!(
        crate::pvp::area_targets(&lobby, &karus, center, 20.0),
        vec![elmo.player_id]
    );
    // Same nation, same room: allies but never hostile.
    other.event_room = 1;
    crate::social::synchronize(&lobby, "othere", &mut other);
    assert!(hub().can_see(karus.player_id, other.player_id));
    assert!(!crate::pvp::is_hostile(&hub(), &elmo, &other));
    // Outside zone 84 a stale room never changes visibility or hostility.
    for (name, s, room) in [("roomk", &mut karus, 1), ("othere", &mut other, 2)] {
        place(s, 21, room);
        crate::social::synchronize(&lobby, name, s);
    }
    assert!(hub().can_see(karus.player_id, other.player_id));
    assert!(!crate::pvp::is_hostile(&hub(), &karus, &other));
    // Whispers still reach other rooms.
    assert_eq!(
        hub().select_whisper(elmo.player_id, Some("othere"))[2..4],
        1i16.to_le_bytes()
    );
}

#[test]
fn monuments_are_per_room_and_immune_to_their_own_side() {
    let lobby = crate::social::tests::lobby();
    let game = reko_common::game_dir();
    if !game.join("Data/NPC_Looks.tbl").exists() {
        return;
    }
    let mut world = crate::monsters::World::load(&game).unwrap();
    world.social = Some(lobby.social.clone());
    let mut karus = crate::social::tests::player(&lobby, "monk", 1, 75);
    let mut elmo = crate::social::tests::player(&lobby, "mone", 2, 75);
    let mut rival = crate::social::tests::player(&lobby, "monrival", 1, 75);
    for (name, s, room) in [
        ("monk", &mut karus, 1),
        ("mone", &mut elmo, 1),
        ("monrival", &mut rival, 2),
    ] {
        place(s, BDW_ZONE, room);
        crate::social::synchronize(&lobby, name, s);
    }
    let reserved = Default::default();
    let monument = |nation: u8, room: u16| {
        let position = karus.position;
        let spawn = crate::population::Spawn {
            id: 0,
            monster: true,
            position,
            prototype: MONUMENT_PROTOTYPES[usize::from(nation - 1)],
            appearance: MONUMENT_LOOKS[usize::from(nation - 1)],
            name: "Monument".into(),
            kind: 0,
            group: 0,
            nation,
            level: 80,
            size: 100,
            weapons: [0; 2],
            direction: 0,
            bounds: [position.x, position.z, position.x, position.z],
            hp: 100,
            armor: 0,
            resistance: [0; 6],
            respawn_ms: 1000,
            regen_type: 1,
            move_type: 0,
            route: None,
        };
        world
            .summon_in_room(
                spawn,
                &reserved,
                Some(EventTag::Bdw),
                Some(crate::monsters::Restriction::Room { nation, room }),
                false,
                room,
            )
            .unwrap()
    };
    let elmo_1 = monument(2, 1);
    let karus_1 = monument(1, 1);
    let elmo_2 = monument(2, 2);
    let ids = |room: u16| -> Vec<u16> {
        world
            .nearby_spawns(karus.position, room)
            .iter()
            .map(|p| u16::from_le_bytes([p[2], p[3]]))
            .filter(|id| [elmo_1, karus_1, elmo_2].contains(id))
            .collect()
    };
    let mut room_1 = ids(1);
    room_1.sort_unstable();
    let mut expected = vec![elmo_1, karus_1];
    expected.sort_unstable();
    assert_eq!(room_1, expected);
    assert_eq!(ids(2), vec![elmo_2]);
    // Late-fight weakening reaches only that room's monuments.
    assert_eq!(world.set_room_defence(EventTag::Bdw, 1, 100), 2);
    let area = |nation: u8, room: u16| -> Vec<u16> {
        world
            .area_targets(karus.position, 20.0, nation, room)
            .into_iter()
            .filter(|id| [elmo_1, karus_1, elmo_2].contains(id))
            .collect()
    };
    assert_eq!(area(1, 1), expected, "area skills see only the own room");
    assert_eq!(area(1, 2), vec![elmo_2]);
    assert!(!world.visible_from(elmo_2, karus.position, 1));
    assert!(
        world.visible_from(elmo_2, karus.position, 0),
        "operators see every room"
    );
    let strike = || crate::monsters::Attack {
        position: karus.position,
        range: 5.0,
        attack: 0,
        percent: 100,
        extra: 30,
        skill: true,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: None,
    };
    // Monuments stand from the room's start but take no damage before the fight.
    assert!(
        world
            .hit_owned(elmo_1, strike(), Some("monk"), || Ok(()))
            .is_err(),
        "no monument damage during the preparation"
    );
    lobby.social.lock().unwrap().events.gates.bdw = Some(BdwGate {
        signup: false,
        fighting: vec![1, 2],
    });
    assert!(
        world
            .hit_owned(elmo_2, strike(), Some("monk"), || Ok(()))
            .is_err()
    );
    assert!(
        world
            .hit_owned(karus_1, strike(), Some("monk"), || Ok(()))
            .is_err()
    );
    assert!(
        world
            .hit_owned(elmo_1, strike(), Some("monrival"), || Ok(()))
            .is_err()
    );
    let hit = world
        .hit_owned(elmo_1, strike(), Some("monk"), || Ok(()))
        .unwrap();
    assert_eq!(hit.damage, 30);
    // Owner rule: allies of the same room heal their own monument.
    let near = (elmo.position, 20);
    assert_eq!(world.heal_monument(elmo_1, near, 2, 1, 10), Some(80));
    assert_eq!(
        world.heal_monument(elmo_1, near, 2, 1, 500),
        Some(100),
        "capped at max HP"
    );
    assert_eq!(
        world.heal_monument(elmo_1, near, 1, 1, 10),
        None,
        "enemies cannot heal it"
    );
    assert_eq!(
        world.heal_monument(elmo_2, near, 2, 1, 10),
        None,
        "other rooms cannot heal it"
    );
    let far = crate::movement::Position {
        x: elmo.position.x + 2000,
        ..elmo.position
    };
    assert_eq!(
        world.heal_monument(elmo_1, (far, 20), 2, 1, 10),
        None,
        "out of range"
    );
    world
        .hit_owned(elmo_1, strike(), Some("monk"), || Ok(()))
        .unwrap();
    assert!(
        world
            .hit_owned(elmo_2, strike(), Some("mone"), || Ok(()))
            .is_err()
    );
    for _ in 0..3 {
        world
            .hit_owned(elmo_1, strike(), Some("monk"), || Ok(()))
            .unwrap();
    }
    let deaths = world.take_event_deaths();
    assert_eq!(deaths.len(), 1);
    assert_eq!((deaths[0].tag, deaths[0].id), (EventTag::Bdw, elmo_1));
    assert_eq!(world.despawn_room(EventTag::Bdw, 2), 1);
    assert_eq!(
        world.event_alive(EventTag::Bdw),
        1,
        "room 1's Karus monument stays"
    );
}

#[test]
fn live_flow_joins_teleports_respawns_in_room_rewards_and_evicts() {
    let mut lobby = crate::social::tests::lobby();
    let game = reko_common::game_dir();
    let assets = game.join("Data/NPC_Looks.tbl").exists();
    if assets {
        let mut world = crate::monsters::World::load(&game).unwrap();
        world.social = Some(lobby.social.clone());
        lobby.monsters = Some(std::sync::Arc::new(world));
    }
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO world_town_starts VALUES(1,441,1625,441,1625,0,0,'test');
             INSERT INTO world_town_starts VALUES(2,219,1859,219,1859,0,0,'test');
             INSERT INTO world_town_starts VALUES(84,41,53,218,195,10,30,'test');",
        )
        .unwrap();
    let mut test_rule = rule();
    test_rule.brackets[2].monument_hp = 90;
    test_rule.brackets[2].monument_armor = 0;
    *lobby.events.lock().unwrap() = Controller {
        bdw_rule: Some(test_rule),
        ..Controller::default()
    };
    let mut k = crate::social::tests::player(&lobby, "livek", 1, 75);
    let mut e = crate::social::tests::player(&lobby, "livee", 2, 75);
    let mut spare = crate::social::tests::player(&lobby, "livespare", 2, 75);
    for (name, s) in [
        ("livek", &mut k),
        ("livee", &mut e),
        ("livespare", &mut spare),
    ] {
        place(s, 21, 0);
        crate::social::synchronize(&lobby, name, s);
    }
    let reply = |s: &crate::world_entry::Session| {
        let packet = crate::event_runtime::bdw_chat(&lobby, s, b"bdw").unwrap();
        String::from_utf8_lossy(&packet).into_owned()
    };
    assert!(
        crate::event_runtime::bdw_chat(&lobby, &k, b"bdw").is_none(),
        "without a running event the word is ordinary chat"
    );
    assert!(crate::event_runtime::bdw_chat(&lobby, &k, b"bdwx").is_none());
    // A Karus party member who stays outside.
    let mut mate = crate::social::tests::player(&lobby, "livemate", 1, 75);
    place(&mut mate, 21, 0);
    crate::social::synchronize(&lobby, "livemate", &mut mate);
    {
        let mut hub = lobby.social.lock().unwrap();
        hub.parties
            .insert(k.player_id, vec![k.player_id, mate.player_id]);
    }
    open(&lobby);
    assert!(reply(&k).contains("joined"));
    assert!(reply(&e).contains("joined"));
    assert!(reply(&spare).contains("joined"));
    crate::event_runtime::tick(&lobby, at(0));
    crate::event_runtime::tick(&lobby, at(300));
    // Assigned players move to their side's start in zone 84; the spare stays.
    for (name, s, x) in [("livek", &mut k, 41..=51), ("livee", &mut e, 218..=228)] {
        let packets = crate::event_runtime::session_tick(&lobby, name, s).unwrap();
        assert_eq!(packets[0][..3], [0x27, 3, BDW_ZONE]);
        assert!(x.contains(&(s.position.x / 10)), "{}", s.position.x);
        assert_eq!(s.event_room, 1);
        s.zone_loading = false;
        s.entered = true;
        crate::social::synchronize(&lobby, name, s);
    }
    assert!(
        crate::event_runtime::session_tick(&lobby, "livespare", &mut spare)
            .unwrap()
            .is_empty()
    );
    {
        let hub = lobby.social.lock().unwrap();
        assert!(
            hub.party(k.player_id).is_none(),
            "room entry leaves the party"
        );
        assert!(hub.party(mate.player_id).is_none());
    }
    crate::event_runtime::tick(&lobby, at(301));
    crate::event_runtime::tick(&lobby, at(330));
    assert!(lobby.social.lock().unwrap().events.gates.bdw_fighting(1));
    assert!(
        crate::event_runtime::bdw_chat(&lobby, &spare, b"bdw").is_none(),
        "after sign-up closes the word is ordinary chat"
    );
    {
        let hub = lobby.social.lock().unwrap();
        assert!(crate::pvp::is_hostile(&hub, &k, &e));
        // Who just came back neither attacks nor is attacked, and blinks.
        let now = crate::skills::now_ms();
        let mut back = k.clone();
        back.blink_until = now + crate::pvp::BLINK_MS;
        assert!(!crate::pvp::is_hostile(&hub, &back, &e));
        assert!(!crate::pvp::is_hostile(&hub, &e, &back));
        assert_eq!(crate::transformation::shown(&back), 4);
        back.blink_until = now - 1;
        assert!(crate::pvp::is_hostile(&hub, &e, &back));
        assert_eq!(crate::transformation::shown(&back), 1);
        // Ardream, Ronark Land and Bifrost know no such time.
        assert!([31, 71, 72].iter().all(|&z| !crate::pvp::blinks_in(z)));
    }
    // A death respawns at the own side's start inside the same room.
    let mut dead = k.clone();
    dead.skills.hp = 0;
    let respawn = crate::town::start_position(&lobby.db.lock().unwrap(), &dead).unwrap();
    assert_eq!(respawn.zone, BDW_ZONE);
    assert!((41..=51).contains(&(respawn.x / 10)));
    assert_eq!(dead.event_room, 1);
    // A PvP kill scores for the killer's side.
    lobby
        .social
        .lock()
        .unwrap()
        .events
        .bdw_kills
        .push(kill(1, 1));
    crate::event_runtime::tick(&lobby, at(331));
    if let Some(world) = &lobby.monsters {
        let enemy = world
            .nearby_spawns(
                Position {
                    zone: BDW_ZONE,
                    x: 2120,
                    z: 1360,
                    y: 0,
                },
                1,
            )
            .iter()
            .map(|p| u16::from_le_bytes([p[2], p[3]]))
            .find(|id| *id >= 30000)
            .expect("El Morad monument");
        let strike = || crate::monsters::Attack {
            position: Position {
                zone: BDW_ZONE,
                x: 2120,
                z: 1360,
                y: 0,
            },
            range: 5.0,
            attack: 0,
            percent: 100,
            extra: 100,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let blink = |until: u64| {
            let mut hub = lobby.social.lock().unwrap();
            hub.players.get_mut(&k.player_id).unwrap().s.blink_until = until;
        };
        blink(u64::MAX);
        assert!(
            world
                .hit_owned(enemy, strike(), Some("livek"), || Ok(()))
                .is_err()
        );
        blink(0);
        assert!(
            world
                .hit_owned(enemy, strike(), Some("livek"), || Ok(()))
                .unwrap()
                .dead
        );
    } else {
        lobby
            .events
            .lock()
            .unwrap()
            .command("result bdw 1 karus", at(331));
    }
    crate::event_runtime::tick(&lobby, at(332));
    assert!(!lobby.social.lock().unwrap().events.gates.bdw_fighting(1));
    let queued: Vec<(String, u32)> = lobby
        .db
        .lock()
        .unwrap()
        .prepare("SELECT account,count FROM character_event_rewards WHERE source='border-defence' AND item_id=900002000 ORDER BY account,count")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(queued, vec![("livee".into(), 50), ("livek".into(), 200)]);
    // After the result countdown both leave zone 84 for their homeland.
    crate::event_runtime::tick(&lobby, at(353));
    for (name, s, home) in [("livek", &mut k, 1), ("livee", &mut e, 2)] {
        let packets = crate::event_runtime::session_tick(&lobby, name, s).unwrap();
        assert_eq!(packets[0][..3], [0x27, 3, home]);
        assert_eq!(s.event_room, 0);
    }
}

#[test]
fn disconnect_and_relog_leave_the_match_for_good() {
    let lobby = crate::social::tests::lobby();
    lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "INSERT INTO world_town_starts VALUES(1,441,1625,441,1625,0,0,'test');
             INSERT INTO world_town_starts VALUES(2,219,1859,219,1859,0,0,'test');
             INSERT INTO world_town_starts VALUES(84,41,53,218,195,10,30,'test');",
        )
        .unwrap();
    *lobby.events.lock().unwrap() = controller();
    let mut k = crate::social::tests::player(&lobby, "dropk", 1, 55);
    let mut e = crate::social::tests::player(&lobby, "drope", 2, 55);
    for (name, s) in [("dropk", &mut k), ("drope", &mut e)] {
        place(s, 21, 0);
        crate::social::synchronize(&lobby, name, s);
    }
    open(&lobby);
    crate::event_runtime::bdw_chat(&lobby, &k, b"+bdw").unwrap();
    crate::event_runtime::bdw_chat(&lobby, &e, b"BDW").unwrap();
    crate::event_runtime::tick(&lobby, at(300));
    for (name, s) in [("dropk", &mut k), ("drope", &mut e)] {
        crate::event_runtime::session_tick(&lobby, name, s).unwrap();
        s.zone_loading = false;
        s.entered = true;
        crate::social::synchronize(&lobby, name, s);
    }
    crate::event_runtime::tick(&lobby, at(301));
    crate::event_runtime::tick(&lobby, at(330));
    // The El Morad player disconnects: El Morad is empty and Karus wins.
    lobby.social.lock().unwrap().disconnect(e.player_id);
    crate::event_runtime::tick(&lobby, at(331));
    let status = lobby.events.lock().unwrap().command("status", at(331));
    assert!(status.iter().any(|l| l.contains("finished")), "{status:?}");
    // Relogging inside zone 84 starts at home, with no way back in.
    let mut relog = crate::social::tests::player(&lobby, "drope2", 2, 55);
    relog.character.name = "drope".into();
    relog.position = e.position;
    crate::event_runtime::login(&lobby, "drope2", &mut relog).unwrap();
    assert_eq!(relog.position.zone, 2);
    assert!(
        !lobby
            .social
            .lock()
            .unwrap()
            .events
            .bdw_rooms
            .contains_key("drope")
    );
    let queued: i64 = lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM character_event_rewards WHERE account='drope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(queued, 0, "leavers are not rewarded");
}

#[test]
fn monuments_weaken_to_75_then_50_percent_in_the_last_ten_and_five_minutes() {
    // Fight runs from 330 s to 1530 s (20 minutes).
    let (mut c, room) = fighting();
    let defence = |actions: &[Action]| -> Vec<u16> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::BdwDefence { room: r, percent } if *r == room => Some(*percent),
                _ => None,
            })
            .collect()
    };
    assert!(
        defence(&run(&mut c, 330, 929)).is_empty(),
        "full defence first"
    );
    let ten = run(&mut c, 929, 930);
    assert_eq!(defence(&ten), vec![75]);
    assert!(
        room_notices(&ten, room)
            .iter()
            .any(|t| t.contains("75%") && t.contains("10 minute"))
    );
    assert!(
        defence(&run(&mut c, 930, 1229)).is_empty(),
        "announced once"
    );
    assert_eq!(defence(&run(&mut c, 1229, 1230)), vec![50]);
    assert!(defence(&run(&mut c, 1230, 1600)).is_empty());
}
