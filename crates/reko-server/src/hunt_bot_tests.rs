//! Hunting bots: World-level and hub-level regression tests.
use super::guard_tests::{GUARD, MONSTER, POST, fixture, fixture_act, place};
use super::*;
use crate::{
    bots::{HUNTER_FIRST, HUNTER_MAX},
    characters::CreationRules,
    combat::Stats,
    hunt_bot::{self, Config, Squad},
    lobby::Lobby,
    world_service_tests,
};
use rusqlite::Connection;
use serde_json::Value;

const BOT: u16 = HUNTER_FIRST;
const RULES: &str = include_str!("../../../data/hunt-bots.json");

fn strike(amount: u32) -> BotStrike {
    BotStrike {
        bot: BOT,
        target: MONSTER,
        amount,
        reach: 3.0,
        from: POST,
    }
}

fn view(offset: i32) -> ai::BotView {
    ai::BotView {
        nation: 1,
        position: Position {
            x: (i32::from(POST.x) + 150 + offset) as u16,
            ..POST
        },
        hp: 500,
        stats: Stats::default(),
    }
}

fn player_attack(position: Position) -> Attack {
    Attack {
        position,
        range: 5.0,
        attack: 0,
        percent: 0,
        extra: 1,
        skill: true,
        drain_percent: 0,
        arrow: false,
        penetrate: false,
        hit: None,
        magic: None,
    }
}

fn drain(rx: &mut tokio::sync::broadcast::Receiver<Event>) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    while let Ok(event) = rx.try_recv() {
        packets.push(event.packet);
    }
    packets
}

// ---- World: strikes, rewards, monsters fighting back ---------------------

#[test]
fn bot_only_kill_gives_no_loot_experience_or_quest_credit_and_arms_the_respawn() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    let mut rx = world.events.subscribe();
    place(&world, MONSTER, 0, 50);
    let now = skills::now_ms();
    assert!(world.hunt_view(&[21]).iter().any(|m| m.id == MONSTER));
    let outcomes = world.bot_strikes(&[strike(500)], now);
    assert!(outcomes[0].dead && !outcomes[0].refused);
    assert_eq!(
        outcomes[0].damage, 50,
        "the damage is capped at the HP left"
    );
    let packets = drain(&mut rx);
    assert!(packets.iter().any(|p| p[0] == 0x11), "the death is shown");
    assert!(packets.iter().all(|p| p[0] != 0x23), "no loot or coins");
    assert!(world.take_experience(&format!("#{BOT}")).is_empty());
    assert!(world.take_quest_kills(&format!("#{BOT}")).is_empty());
    let inner = world.inner.lock().unwrap();
    assert!(
        inner.mobs[&MONSTER].respawn > now,
        "the respawn timer is set"
    );
    assert!(inner.mobs[&MONSTER].reward_damage().is_empty());
}

#[test]
fn mixed_kill_credits_only_the_player() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    place(&world, MONSTER, 0, 5000);
    let target = world.inner.lock().unwrap().mobs[&MONSTER].position;
    world
        .hit_owned(MONSTER, player_attack(target), Some("Tagger"), || Ok(()))
        .unwrap();
    let hp = world.inner.lock().unwrap().mobs[&MONSTER].hp;
    let outcomes = world.bot_strikes(&[strike(hp + 100)], skills::now_ms());
    assert!(outcomes[0].dead);
    let inner = world.inner.lock().unwrap();
    let rewarded = inner.mobs[&MONSTER].reward_damage();
    assert_eq!(rewarded.len(), 1);
    assert!(rewarded.contains_key("Tagger"));
    drop(inner);
    assert!(!world.take_experience("Tagger").is_empty());
    assert!(world.take_experience(&format!("#{BOT}")).is_empty());
}

#[test]
fn boss_event_summoned_dead_and_far_targets_are_refused() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    let now = skills::now_ms();
    place(&world, MONSTER, 0, 1000);
    let refused = |strike: BotStrike| world.bot_strikes(&[strike], now)[0].refused;
    assert!(!refused(strike(1)), "an ordinary monster takes the hit");
    assert!(refused(BotStrike {
        from: Position {
            x: POST.x + 500,
            ..POST
        },
        ..strike(1)
    }));
    assert!(refused(BotStrike {
        target: GUARD,
        ..strike(1)
    }));
    for edit in 0..4 {
        {
            let mut inner = world.inner.lock().unwrap();
            let mob = inner.mobs.get_mut(&MONSTER).unwrap();
            match edit {
                0 => mob.definition.as_mut().unwrap().kind = 12,
                1 => mob.event.summoned = true,
                2 => mob.event.tag = Some(EventTag::War),
                _ => mob.hp = 0,
            }
        }
        assert!(refused(strike(1)), "edit {edit}");
        let mut inner = world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.definition.as_mut().unwrap().kind = 0;
        mob.event.summoned = false;
        mob.event.tag = None;
        mob.hp = 1000;
    }
    assert!(!refused(strike(1)));
}

fn queued_strikes(world: &World, now: &mut u64, ticks: u32) -> Vec<ai::Strike> {
    let mut found = Vec::new();
    for _ in 0..ticks {
        *now += 250;
        world.tick(*now);
        for (_, hits) in world.observe_bots(&[(BOT, view(10))], *now) {
            found.extend(hits);
        }
        if !found.is_empty() {
            break;
        }
    }
    found
}

#[test]
fn aggressive_monster_targets_an_observed_bot_and_queues_strikes() {
    let Some((world, _db)) = fixture_act(5) else {
        return;
    };
    let mut now = skills::now_ms();
    place(&world, MONSTER, 150, 5000);
    let hits = queued_strikes(&world, &mut now, 80);
    assert!(!hits.is_empty(), "the monster attacks the bot");
    assert!(hits.iter().all(|h| h.npc == MONSTER && h.zone == 21));
    assert_eq!(world.observed_bots(), 1);
}

#[test]
fn passive_monster_fights_back_after_a_bot_hits_it() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    let mut now = skills::now_ms();
    place(&world, MONSTER, 150, 5000);
    assert!(
        queued_strikes(&world, &mut now, 20).is_empty(),
        "passive until hit"
    );
    let from = world.inner.lock().unwrap().mobs[&MONSTER].position;
    assert!(!world.bot_strikes(&[BotStrike { from, ..strike(1) }], now)[0].refused);
    assert!(!queued_strikes(&world, &mut now, 80).is_empty());
}

#[test]
fn guards_ignore_bots() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    world.set_guard_invaded(21, true);
    let mut now = skills::now_ms();
    for nation in [1, 2] {
        let mut bot = view(0);
        bot.nation = nation;
        for _ in 0..40 {
            now += 250;
            world.tick(now);
            let struck = world.observe_bots(&[(BOT, bot.clone())], now);
            assert!(
                struck
                    .iter()
                    .all(|(_, hits)| hits.iter().all(|h| h.npc != GUARD)),
                "a guard struck a bot of nation {nation}"
            );
        }
    }
}

// ---- Hub: config, spawning, visibility, fights ---------------------------

struct Env {
    world: World,
    lobby: Lobby,
    creation: CreationRules,
    config: Config,
    player: u16,
    session: crate::world_entry::Session,
}

fn install(db: &Connection, edit: impl Fn(&mut Vec<Value>)) {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS world_reference_rules (table_name TEXT NOT NULL, rule_id INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(table_name,rule_id));",
    )
    .unwrap();
    let mut rules: Value = serde_json::from_str(RULES).unwrap();
    let rules = rules["rules"].as_array_mut().unwrap();
    edit(rules);
    for (index, rule) in rules.iter().enumerate() {
        db.execute(
            "INSERT INTO world_reference_rules VALUES('HUNT_BOT',?1,?2)",
            rusqlite::params![index, rule.to_string()],
        )
        .unwrap();
    }
}

fn load(lobby: &Lobby, creation: &CreationRules) -> anyhow::Result<Option<Config>> {
    let spells = skills::Catalog::load(&reko_common::game_dir())?;
    Config::load(
        &lobby.db.lock().unwrap(),
        lobby.combat.as_ref().unwrap(),
        creation,
        &spells,
    )
}

/// The shipped rules next to the fixture world.
fn shipped(act: u8) -> Option<Env> {
    env_with(act, |_| {})
}

/// One test area around the fixture monster with four Karus hunters that start
/// next to it; `tune` edits the settings row.
fn small(act: u8, tune: impl Fn(&mut Value)) -> Option<Env> {
    let level = {
        let (world, _db) = fixture_act(act)?;
        world
            .hunt_view(&[21])
            .iter()
            .find(|m| m.id == MONSTER)?
            .level
    };
    let prototype = {
        let (world, _db) = fixture_act(act)?;
        world
            .hunt_view(&[21])
            .iter()
            .find(|m| m.id == MONSTER)?
            .prototype
    };
    env_with(act, move |rules| {
        rules.retain(|r| r["kind"] != "area");
        rules.push(serde_json::json!({
            "kind": "area", "name": "Test", "zone": 21, "nation": 1,
            "x": f32::from(POST.x + 150) / 10.0, "z": f32::from(POST.z) / 10.0, "radius": 40.0,
            "level": [level, level], "hunters": [4, 0], "protos": [prototype]
        }));
        for rule in rules.iter_mut() {
            if rule["kind"] == "route" && rule["zone"] == 21 && rule["nation"] == 1 {
                rule["start"] =
                    serde_json::json!([f32::from(POST.x + 150) / 10.0, f32::from(POST.z) / 10.0]);
                rule["spread_m"] = serde_json::json!(3.0);
            }
            if rule["kind"] == "settings" {
                tune(rule);
            }
        }
    })
}

fn env_with(act: u8, edit: impl Fn(&mut Vec<Value>)) -> Option<Env> {
    let (world, _db) = fixture_act(act)?;
    let (lobby, mut session) = world_service_tests::setup()?;
    let creation = CreationRules::load(&reko_common::game_dir()).ok()?;
    {
        let db = lobby.db.lock().unwrap();
        db.execute_batch("CREATE TABLE IF NOT EXISTS lobby_characters (name TEXT);")
            .ok();
    }
    install(&lobby.db.lock().unwrap(), edit);
    let config = load(&lobby, &creation).unwrap()?;
    session.position = Position {
        x: POST.x + 30,
        ..POST
    };
    lobby.social.lock().unwrap().synchronize("test", &session);
    let player = session.player_id;
    Some(Env {
        world,
        lobby,
        creation,
        config,
        player,
        session,
    })
}

impl Env {
    fn spawn(&self) -> Squad {
        hunt_bot::spawn(
            &mut self.lobby.social.lock().unwrap(),
            &self.lobby.db.lock().unwrap(),
            &self.config,
            self.lobby.combat.as_ref().unwrap(),
            &self.creation,
            skills::now_ms(),
            7,
        )
        .unwrap()
    }
    fn step(&self, squad: &mut Squad, now: u64) -> hunt_bot::Stepped {
        hunt_bot::step(&self.world, &self.lobby.social, &self.config, squad, now)
    }
    fn queue(&self) -> Vec<Vec<u8>> {
        self.lobby.social.lock().unwrap().take_queue(self.player)
    }
    fn move_player(&mut self, position: Position) {
        self.session.position = position;
        self.lobby
            .social
            .lock()
            .unwrap()
            .synchronize("test", &self.session);
    }
}

#[test]
fn shipped_rules_load_with_the_owner_head_counts() {
    let Some(env) = shipped(1) else {
        return;
    };
    assert_eq!(
        env.config.head_counts(),
        std::collections::BTreeMap::from([(1, [80, 0]), (2, [0, 80]), (21, [45, 45])])
    );
    assert_eq!(env.config.areas.len(), 24);
}

#[test]
fn shipped_squad_has_250_unique_dressed_hunters_in_the_owner_split() {
    let Some(env) = shipped(1) else {
        return;
    };
    let squad = env.spawn();
    assert_eq!(squad.len(), 250);
    assert_eq!(squad.len(), HUNTER_MAX);
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(hub.hunters.len(), 250);
    assert!(!hub.players.contains_key(&HUNTER_FIRST));
    let mut names = std::collections::HashSet::new();
    let mut zones = std::collections::BTreeMap::new();
    for (id, hunter) in &hub.hunters {
        let s = &hunter.session;
        assert!(names.insert(s.character.name.to_ascii_lowercase()));
        assert!(crate::bots::name_reserved(&s.character.name));
        assert!((HUNTER_FIRST..HUNTER_FIRST + 250).contains(id));
        *zones
            .entry((s.position.zone, s.character.nation()))
            .or_insert(0) += 1;
        for slot in [4, 10, 1, 12, 13] {
            assert_ne!(
                s.equipment[slot].id, 0,
                "{} lacks slot {slot}",
                s.character.name
            );
        }
        if s.progress.level >= 12 {
            assert_ne!(s.equipment[6].id, 0, "{} has no weapon", s.character.name);
        }
        assert!(s.skills.max_hp > 0 && s.skills.hp == s.skills.max_hp);
    }
    assert_eq!(
        zones,
        std::collections::BTreeMap::from([
            ((1, 1), 80),
            ((2, 2), 80),
            ((21, 1), 45),
            ((21, 2), 45)
        ])
    );
}

#[test]
fn bad_rows_disable_the_hunters_instead_of_loading() {
    let Some(env) = shipped(1) else {
        return;
    };
    let bad = |edit: &dyn Fn(&mut Vec<Value>)| {
        let (lobby, _s) = world_service_tests::setup().unwrap();
        install(&lobby.db.lock().unwrap(), edit);
        load(&lobby, &env.creation).is_err()
    };
    assert!(bad(&|rules| rules.retain(|r| r["kind"] != "settings")));
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "skill") {
            rule["n"] = serde_json::json!(999);
        }
    }));
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "gear") {
            rule["items"]["6"] = serde_json::json!(110110000);
            rule["items"]["4"] = serde_json::json!(1);
        }
    }));
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "area") {
            rule["hunters"] = serde_json::json!([200, 200]);
        }
    }));
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "settings") {
            rule["level_below"] = serde_json::json!(200);
        }
    }));
    assert!(bad(
        &|rules| rules.push(serde_json::json!({"kind": "bogus"}))
    ));
}

#[test]
fn areas_hold_only_eligible_prototypes_within_the_band() {
    let text = std::fs::read_to_string("../../data/world-template.json").unwrap();
    let template: Value = serde_json::from_str(&text).unwrap();
    let table = &template["payload"]["tables"]["world_spawns"];
    let columns: Vec<&str> = table["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let col = |name: &str| columns.iter().position(|c| *c == name).unwrap();
    let rows = table["rows"].as_array().unwrap();
    let number = |row: &Value, name: &str| row[col(name)].as_i64().unwrap();
    let rules: Value = serde_json::from_str(RULES).unwrap();
    let mut areas = 0;
    for rule in rules["rules"].as_array().unwrap() {
        if rule["kind"] != "area" {
            continue;
        }
        areas += 1;
        let zone = rule["zone"].as_i64().unwrap();
        let (cx, cz, radius) = (
            rule["x"].as_f64().unwrap(),
            rule["z"].as_f64().unwrap(),
            rule["radius"].as_f64().unwrap(),
        );
        let (lo, hi) = (
            rule["level"][0].as_i64().unwrap(),
            rule["level"][1].as_i64().unwrap(),
        );
        let protos: Vec<i64> = rule["protos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_i64().unwrap())
            .collect();
        let mut inside = 0;
        for row in rows.iter().filter(|r| number(r, "zone") == zone) {
            let prototype = number(row, "prototype");
            let level = number(row, "level");
            if !protos.contains(&prototype) {
                continue;
            }
            let x = (number(row, "x0") + number(row, "x1")) as f64 / 20.0;
            let z = (number(row, "z0") + number(row, "z1")) as f64 / 20.0;
            if (x - cx).hypot(z - cz) > radius {
                continue;
            }
            if number(row, "respawn_ms") > 120_000 {
                // Rarer monsters are skipped at run time (`max_respawn_seconds`).
                continue;
            }
            inside += 1;
            assert_eq!(number(row, "monster"), 1, "area {rule}");
            assert_eq!(number(row, "kind"), 0, "area {rule}");
            assert_eq!(number(row, "regen_type"), 0, "area {rule}");
            assert!((lo - 5..=hi + 4).contains(&level), "{prototype} in {rule}");
        }
        assert!(inside >= 10, "area {rule} holds only {inside} monsters");
    }
    assert_eq!(areas, 24);
}

#[test]
fn region_crossing_shows_the_hunter_in_out_and_updates_the_region_list() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    let _squad = env.spawn();
    env.queue();
    let id = HUNTER_FIRST;
    let near = Position {
        x: POST.x + 50,
        ..POST
    };
    let far = Position {
        x: POST.x + 4000,
        ..POST
    };
    let mut hub = env.lobby.social.lock().unwrap();
    hub.place_hunter(id, far, false);
    hub.take_queue(env.player);
    hub.place_hunter(id, near, false);
    let seen = hub.take_queue(env.player);
    assert!(
        seen.iter()
            .any(|p| p[..4] == [7, 1, id as u8, (id >> 8) as u8]),
        "user-in"
    );
    assert!(seen.iter().any(|p| p[0] == 0x15), "region list");
    hub.place_hunter(id, far, false);
    let gone = hub.take_queue(env.player);
    assert!(
        gone.contains(&vec![7, 2, id as u8, (id >> 8) as u8]),
        "user-out"
    );
    assert!(gone.iter().any(|p| p[0] == 0x15), "region list");
    // Moving inside the view sends nothing.
    hub.place_hunter(id, near, false);
    hub.take_queue(env.player);
    hub.place_hunter(
        id,
        Position {
            x: near.x + 10,
            ..near
        },
        false,
    );
    assert!(hub.take_queue(env.player).is_empty());
}

#[test]
fn players_cannot_attack_party_trade_or_whisper_a_hunter() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    let _squad = env.spawn();
    let id = HUNTER_FIRST;
    let name = env.lobby.social.lock().unwrap().hunters[&id]
        .session
        .character
        .name
        .clone();
    let hit = crate::pvp::hit_player(
        &env.lobby,
        "test",
        &env.session,
        id,
        player_attack(env.session.position),
        false,
        None,
        || Ok(()),
    );
    assert!(hit.is_err());
    let mut hub = env.lobby.social.lock().unwrap();
    assert!(hub.named(&name).is_none());
    crate::party::invite(&mut hub, env.player, id, 1, skills::now_ms(), false);
    assert!(hub.party(env.player).is_none());
    assert!(hub.party(id).is_none());
    drop(hub);
    let mut packet = vec![0x30, 1];
    packet.extend(id.to_le_bytes());
    crate::trade::process(&env.lobby, env.player, &packet);
    assert!(!crate::trade::busy(
        &env.lobby.social.lock().unwrap(),
        env.player
    ));
    // The target bar still works for a hunter that is in view.
    let mut hub = env.lobby.social.lock().unwrap();
    hub.place_hunter(
        id,
        Position {
            x: POST.x + 50,
            ..POST
        },
        false,
    );
    assert!(crate::target_hp::packet(id, 100, 50).len() > 2);
}

#[test]
fn abstract_mode_makes_no_world_calls_and_resumes_when_a_player_arrives() {
    let Some(mut env) = small(5, |_| {}) else {
        return;
    };
    place(&env.world, MONSTER, 150, 5000);
    let mut squad = env.spawn();
    squad.wake();
    env.move_player(Position {
        zone: 1,
        x: 4000,
        z: 16000,
        y: 0,
    });
    env.queue();
    let mut now = skills::now_ms();
    for _ in 0..400 {
        now += 500;
        env.world.tick(now);
        let stepped = env.step(&mut squad, now);
        assert_eq!(stepped.active, 0);
    }
    assert_eq!(env.world.observed_bots(), 0, "monsters never saw a hunter");
    assert_eq!(env.world.inner.lock().unwrap().mobs[&MONSTER].hp, 5000);
    assert!(env.queue().is_empty(), "no broadcasts");
    assert_eq!(squad.fighting(), 0);
    env.move_player(Position {
        x: POST.x + 30,
        ..POST
    });
    now += 500;
    let stepped = env.step(&mut squad, now);
    assert_eq!(stepped.active, 4, "full simulation resumes");
    assert!(env.world.observed_bots() > 0);
}

#[test]
fn hunters_fight_a_monster_without_players_getting_credit_and_are_shown_attacking() {
    let Some(env) = small(1, |rule| {
        rule["hits_to_kill"] = serde_json::json!([3, 3]);
        rule["miss_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 600);
    let mut rx = env.world.events.subscribe();
    let mut squad = env.spawn();
    squad.wake();
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .visible_entities
        .insert(MONSTER);
    let mut now = skills::now_ms();
    let (mut attacks, mut shown, mut deaths) = (0, false, 0);
    for _ in 0..300 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        for packet in env.queue() {
            shown |= packet[..2] == [7, 1];
            attacks += usize::from(
                packet[0] == 0x08 && u16::from_le_bytes([packet[3], packet[4]]) >= HUNTER_FIRST,
            );
        }
        deaths += drain(&mut rx).iter().filter(|p| p[0] == 0x11).count();
        if deaths > 0 {
            break;
        }
    }
    assert!(shown, "players see the hunters");
    assert!(attacks > 0, "attacks are broadcast");
    assert!(deaths > 0, "the monster died");
    assert!(env.world.take_experience("#9710").is_empty());
}

#[test]
fn monsters_can_kill_a_hunter_who_is_shown_dead_and_respawns_after_the_delay() {
    let Some(env) = small(5, |rule| {
        rule["hits_to_kill"] = serde_json::json!([9000, 9000]);
        rule["damage_taken_percent"] = serde_json::json!(1000);
        rule["corpse_seconds"] = serde_json::json!([5, 5]);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    env.queue();
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .visible_entities
        .insert(MONSTER);
    let mut now = skills::now_ms();
    let death = vec![0x11, HUNTER_FIRST as u8, (HUNTER_FIRST >> 8) as u8];
    let mut died_at = None;
    let mut died = std::collections::BTreeSet::new();
    let mut seen = Vec::new();
    for _ in 0..800 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        seen.extend(env.queue());
        for i in (0..4).filter(|&i| squad.dead(i)) {
            died.insert(i);
            died_at.get_or_insert(now);
        }
        if died_at.is_some_and(|at| now > at + 8_000) {
            break;
        }
    }
    assert!(died_at.is_some(), "a monster killed a hunter");
    assert!(seen.iter().any(|p| p[0] == 0x11), "death is broadcast");
    assert!(
        seen.iter().any(|p| p[0] == 0x08
            && u16::from_le_bytes([p[3], p[4]]) == MONSTER
            && (HUNTER_FIRST..HUNTER_FIRST + 250).contains(&u16::from_le_bytes([p[5], p[6]]))),
        "monster swings at hunters are shown"
    );
    let _ = death;
    let back: Vec<_> = died.iter().filter(|&&i| !squad.dead(i)).collect();
    assert!(
        !back.is_empty(),
        "a dead hunter is back after the corpse delay"
    );
    let start = f32::from(POST.x + 150);
    for &&i in &back {
        let (zone, x, _) = squad.position(i);
        assert_eq!(zone, 21);
        assert!((x - start).abs() < 200.0);
    }
}

#[test]
fn hub_mirror_follows_drifting_hunters_so_a_player_entering_sees_them_in_place() {
    let Some(mut env) = small(5, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    // Far outside the area, in a zone without players: they walk back.
    let (cx, cz) = (f32::from(POST.x + 150), f32::from(POST.z));
    for i in 0..squad.len() {
        squad.teleport(i, cx + 700.0, cz + i as f32 * 10.0);
    }
    env.move_player(Position {
        zone: 1,
        x: 4000,
        z: 16000,
        y: 0,
    });
    env.queue();
    let mut now = skills::now_ms();
    for _ in 0..8 {
        now += 500;
        env.world.tick(now);
        assert_eq!(env.step(&mut squad, now).active, 0);
    }
    let mut moved = 0;
    {
        let hub = env.lobby.social.lock().unwrap();
        for i in 0..squad.len() {
            let (zone, x, z) = squad.position(i);
            let mirror = hub.hunters[&(HUNTER_FIRST + i as u16)].session.position;
            assert_eq!(
                (mirror.zone, mirror.x, mirror.z),
                (zone, x as u16, z as u16),
                "hunter {i}"
            );
            moved += usize::from((x - (cx + 700.0)).abs() > 1.0);
        }
    }
    assert!(moved > 0, "some hunters walked while nobody watched");
    // Entering the zone shows each hunter where its brain stands; later
    // steps move them with walk packets, not a second user-in.
    let before: Vec<_> = (0..squad.len()).map(|i| squad.position(i)).collect();
    env.move_player(Position {
        x: POST.x + 30,
        ..POST
    });
    now += 500;
    env.step(&mut squad, now);
    let seen = env.queue();
    let mut shown = 0;
    for (i, &(_, x, z)) in before.iter().enumerate() {
        let id = HUNTER_FIRST + i as u16;
        let mut want = (x as u16).to_le_bytes().to_vec();
        want.extend((z as u16).to_le_bytes());
        // The last record wins on the client.
        if let Some(packet) = seen
            .iter()
            .rfind(|p| p[..4] == [7, 1, id as u8, (id >> 8) as u8])
        {
            assert!(
                packet.windows(4).any(|w| w == want.as_slice()),
                "hunter {i} drawn away from its brain"
            );
            shown += 1;
        }
    }
    assert!(shown > 0, "the hunters are shown");
}

#[test]
fn hunters_leave_a_monster_a_player_starts_fighting() {
    let Some(env) = small(1, |rule| {
        rule["hits_to_kill"] = serde_json::json!([9000, 9000]);
        rule["miss_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let mut engaged = false;
    for _ in 0..200 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        if squad.fighting_on(MONSTER) > 0
            && env.world.inner.lock().unwrap().mobs[&MONSTER].hp < 1_000_000
        {
            engaged = true;
            break;
        }
    }
    assert!(engaged, "a hunter fights the monster");
    let position = env.world.inner.lock().unwrap().mobs[&MONSTER].position;
    let mut attack = player_attack(position);
    attack.percent = 100;
    attack.extra = 1000;
    env.world
        .hit_owned(MONSTER, attack, Some("Tester"), || Ok(()))
        .unwrap();
    let by_hunters = || -> u32 {
        env.world.inner.lock().unwrap().mobs[&MONSTER]
            .damage_by
            .iter()
            .filter(|(owner, _)| owner.starts_with('#'))
            .map(|(_, damage)| *damage)
            .sum()
    };
    let before = by_hunters();
    for _ in 0..60 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        assert_eq!(squad.fighting_on(MONSTER), 0, "hunters left the monster");
        assert_eq!(by_hunters(), before, "no hunter damage after the player");
    }
}

#[test]
fn boss_pool_members_are_not_hunted() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    assert!(env.world.hunt_view(&[21]).iter().any(|m| m.id == MONSTER));
    *env.world.bosses.lock().unwrap() = Some(crate::bosses::Scheduler::with_member(MONSTER));
    assert!(env.world.hunt_view(&[21]).iter().all(|m| m.id != MONSTER));
    let outcomes = env.world.bot_strikes(&[strike(1)], skills::now_ms());
    assert!(outcomes[0].refused, "strikes at boss members are refused");
}

#[test]
#[ignore = "timing probe: run with --ignored --nocapture"]
fn timing_probe_250_hunters_for_200_ticks_against_the_real_world() {
    let game = reko_common::game_dir();
    let Some((lobby, session)) = world_service_tests::setup() else {
        return;
    };
    let Ok(save) =
        Connection::open_with_flags("../../reko.db", rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return;
    };
    let world = World::load(&game).unwrap();
    world.load_population(&save, &game).unwrap();
    world.load_ai(&save, None).unwrap();
    let creation = CreationRules::load(&game).unwrap();
    install(&lobby.db.lock().unwrap(), |_| {});
    let config = load(&lobby, &creation).unwrap().unwrap();
    let mut squad = hunt_bot::spawn(
        &mut lobby.social.lock().unwrap(),
        &lobby.db.lock().unwrap(),
        &config,
        lobby.combat.as_ref().unwrap(),
        &creation,
        skills::now_ms(),
        3,
    )
    .unwrap();
    squad.wake();
    let mut session = session;
    for (n, (zone, x, z)) in [(21u8, 3000u16, 2000u16), (1, 5000, 16000), (2, 15000, 4000)]
        .into_iter()
        .enumerate()
    {
        session.player_id = 9000 + n as u16;
        session.position = Position { zone, x, z, y: 0 };
        lobby
            .social
            .lock()
            .unwrap()
            .synchronize(&format!("probe{n}"), &session);
    }
    let mut now = skills::now_ms();
    let (mut total, mut worst) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for _ in 0..200 {
        now += 500;
        world.tick(now);
        let started = std::time::Instant::now();
        hunt_bot::step(&world, &lobby.social, &config, &mut squad, now);
        let took = started.elapsed();
        total += took;
        worst = worst.max(took);
    }
    println!(
        "hunter ticks: mean {:?}, max {:?}, fighting at the end {}",
        total / 200,
        worst,
        squad.fighting()
    );
}
