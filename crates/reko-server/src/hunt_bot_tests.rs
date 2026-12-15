//! Hunting bots: World-level and hub-level regression tests.
use super::guard_tests::{GUARD, MONSTER, POST, fixture, fixture_act, place};
use super::*;
use crate::{
    bots::{HUNTER_FIRST, HUNTER_MAX},
    characters::CreationRules,
    combat::Stats,
    hunt_bot::{self, Config, Squad},
    lobby::Lobby,
    terrain::Terrain,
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

/// Sets the damage table of the test monster and runs the death bookkeeping.
/// Returns (player credits as (damage, total), quest kills, hunter won loot).
fn settle(world: &World, damage: &[(&str, u32)]) -> (Vec<(u32, u64)>, Vec<u16>, bool) {
    let mob = {
        let mut inner = world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.damage_by = damage.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect();
        mob.clone()
    };
    world.quest_death(&mob, skills::now_ms(), true);
    let credits = world
        .take_experience("Tagger")
        .into_iter()
        .map(|c| (c.damage, c.total_damage))
        .collect();
    let kills = world.take_quest_kills("Tagger");
    let won = world.hunter_won_loot(&mob, &mob.reward_damage());
    // No hunter key is ever credited.
    for key in ["#7", "#8"] {
        assert!(world.take_experience(key).is_empty());
        assert!(world.take_quest_kills(key).is_empty());
    }
    (credits, kills, won)
}

#[test]
fn hunters_take_part_in_experience_shares_and_loot_ownership() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    place(&world, MONSTER, 0, 5000);
    // Player 30 percent, hunter 70 percent: 30 percent of the experience, and
    // the hunter takes the loot. The quest credit stays with the player.
    let (credits, kills, won) = settle(&world, &[("Tagger", 30), ("#7", 70)]);
    assert_eq!(credits, [(30, 100)]);
    assert!(won);
    assert_eq!(kills, [100]);
    // Player 70 percent: 70 percent of the experience and the loot.
    let (credits, kills, won) = settle(&world, &[("Tagger", 70), ("#7", 30)]);
    assert_eq!(credits, [(70, 100)]);
    assert!(!won);
    assert_eq!(kills, [100]);
    // Two hunters below the player: the player wins the loot (no pooling).
    let (credits, _, won) = settle(&world, &[("Tagger", 40), ("#7", 30), ("#8", 30)]);
    assert_eq!(credits, [(40, 100)]);
    assert!(!won);
    // A tie goes to the player.
    assert!(!settle(&world, &[("Tagger", 50), ("#7", 50)]).2);
    // Hunters only: nobody is credited and no loot box is made for a player.
    let (credits, kills, _) = settle(&world, &[("#7", 100)]);
    assert!(credits.is_empty() && kills.is_empty());
    // No hunters: exactly the old rule, the whole share.
    let (credits, kills, won) = settle(&world, &[("Tagger", 40)]);
    assert_eq!(credits, [(40, 40)]);
    assert!(!won);
    assert_eq!(kills, [100]);
    let inner = world.inner.lock().unwrap();
    assert_eq!(inner.mobs[&MONSTER].total_damage_with_hunters(), 40);
}

#[test]
fn a_hunter_that_wins_the_loot_leaves_no_drop_box() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    place(&world, MONSTER, 0, 5000);
    let drop_for = |damage: &[(&str, u32)]| {
        let mut inner = world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.damage_by = damage.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect();
        let mob = mob.clone();
        drop(inner);
        world.drop(&mob)
    };
    assert!(drop_for(&[("Tagger", 30), ("#7", 70)]).is_none());
    assert!(drop_for(&[("#7", 70)]).is_none());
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
    // The hunter's damage lowers the player's share but is never credited.
    let credits = world.take_experience("Tagger");
    assert!(!credits.is_empty());
    assert!(credits.iter().all(|c| c.total_damage > u64::from(c.damage)));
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
    let mut env = env_with(act, move |rules| {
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
    })?;
    // The fixture world is not Moradon: its monsters stand anywhere.
    env.config.terrain = Terrain::empty();
    Some(env)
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
        std::collections::BTreeMap::from([(1, [105, 0]), (2, [0, 105]), (21, [20, 20])])
    );
    assert_eq!(env.config.areas.len(), 34);
    for area in &env.config.areas {
        assert!(
            area.hunters.iter().sum::<usize>() <= 10,
            "{} is crowded",
            area.name
        );
    }
}

/// Every hunter and merchant bot wears five armour pieces and a weapon, all
/// real `+n` variants (ids end in 001 or more) its character may wear.
fn assert_worn_variants(env: &Env, s: &crate::world_entry::Session) {
    let catalog = env.lobby.combat.as_ref().unwrap();
    for slot in [4, 10, 1, 12, 13] {
        assert_ne!(
            s.equipment[slot].id, 0,
            "{} lacks slot {slot}",
            s.character.name
        );
    }
    assert!(
        s.equipment[6].id != 0 || s.equipment[8].id != 0,
        "{} has no weapon",
        s.character.name
    );
    for slot in [4, 10, 1, 12, 13, 6, 8] {
        let id = s.equipment[slot].id;
        if id == 0 {
            continue;
        }
        assert_ne!(id % 1000, 0, "{} wears base item {id}", s.character.name);
        assert!(
            crate::bots::upgrade_variant(catalog, id, (id % 1000) as u8) == Some(id),
            "{id} is no upgrade variant"
        );
        catalog
            .eligible(id, &s.character, s.progress.level)
            .unwrap_or_else(|e| panic!("{} cannot wear {id}: {e}", s.character.name));
        assert!(s.equipment[slot].durability > 0);
    }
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
        assert_worn_variants(&env, s);
        assert!(s.skills.max_hp > 0 && s.skills.hp == s.skills.max_hp);
    }
    assert_eq!(
        zones,
        std::collections::BTreeMap::from([
            ((1, 1), 105),
            ((2, 2), 105),
            ((21, 1), 20),
            ((21, 2), 20)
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
    // A skill that is not hostile to monsters or belongs to another class.
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "skill") {
            rule["n"] = serde_json::json!(2);
        }
    }));
    assert!(bad(&|rules| {
        for rule in rules.iter_mut().filter(|r| r["kind"] == "skill") {
            rule["job"] = serde_json::json!(3);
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
    assert_eq!(areas, 34);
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
            // A basic hit (0x08) or a skill cast (31 01), both shown.
            attacks += usize::from(
                (packet[0] == 0x08 && u16::from_le_bytes([packet[3], packet[4]]) >= HUNTER_FIRST)
                    || (packet[..2] == [0x31, 1]
                        && u16::from_le_bytes([packet[6], packet[7]]) >= HUNTER_FIRST),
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
fn hunters_keep_fighting_a_monster_a_player_hits_and_the_player_alone_is_rewarded() {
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
    let (mut fought, mut hit) = (false, false);
    for _ in 0..400 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        fought |= squad.fighting_on(MONSTER) > 0;
        hit |= env.world.inner.lock().unwrap().mobs[&MONSTER].hp < 1_000_000;
        if fought && hit {
            break;
        }
    }
    assert!(fought && hit, "a hunter fights and hits the monster");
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
    // Any hunter on the monster during the window counts: one may be resting
    // or dead at the instant the loop ends.
    let mut stayed = false;
    for _ in 0..120 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        stayed |= squad.fighting_on(MONSTER) > 0;
    }
    assert!(stayed, "hunters stay on the monster");
    assert!(by_hunters() > before, "hunters keep hitting it");
    let inner = env.world.inner.lock().unwrap();
    let rewarded = inner.mobs[&MONSTER].reward_damage();
    assert_eq!(rewarded.keys().collect::<Vec<_>>(), ["Tester"]);
    assert!(rewarded["Tester"] >= 1000);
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
fn timing_probe_250_hunters_for_1200_ticks_against_the_real_world() {
    // PROBE_SEED picks the squad seed (12, 14, 15 and 16 once livelocked).
    let seed: u64 = std::env::var("PROBE_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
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
        seed,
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
    let warmed = std::time::Instant::now();
    config.warm_routes();
    println!("warm_routes took {:?}", warmed.elapsed());
    let mut now = skills::now_ms();
    let mut took = Vec::new();
    let (mut run, mut longest) = (0, 0);
    for _ in 0..1200 {
        now += 500;
        world.tick(now);
        let started = std::time::Instant::now();
        hunt_bot::step(&world, &lobby.social, &config, &mut squad, now);
        took.push(started.elapsed());
        // A tick that used the whole path budget starves the later hunters.
        run = if config.budget_left() == 0 {
            run + 1
        } else {
            0
        };
        longest = longest.max(run);
    }
    took.sort();
    let at = |p: usize| took[(took.len() * p / 100).min(took.len() - 1)];
    println!(
        "seed {seed}: hunter ticks over {}: p50 {:?}, p95 {:?}, p99 {:?}, max {:?}, longest run of exhausted-budget ticks {longest}, fighting at the end {}",
        took.len(),
        at(50),
        at(95),
        at(99),
        took[took.len() - 1],
        squad.fighting()
    );
    assert!(longest <= 3, "{longest} budget-exhausted ticks in a row");
}

/// Runs a fight of four hunters against the fixture monster and returns every
/// packet the viewing player received. `watch` makes the player target the
/// monster first.
fn fight_packets(watch: bool) -> Option<Vec<Vec<u8>>> {
    let env = small(1, |rule| {
        rule["hits_to_kill"] = serde_json::json!([6, 6]);
        rule["miss_percent"] = serde_json::json!(0);
        rule["max_bots_per_mob"] = serde_json::json!(4);
        rule["skill_chance_percent"] = serde_json::json!(100);
        rule["skill_cooldown_ms"] = serde_json::json!(0);
        rule["skill_chance_job"] = serde_json::json!({"1": 100, "2": 100, "3": 100, "4": 100});
    })?;
    place(&env.world, MONSTER, 150, 20_000);
    let mut rx = env.world.events.subscribe();
    let mut squad = env.spawn();
    squad.wake();
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.players
            .get_mut(&env.player)
            .unwrap()
            .s
            .visible_entities
            .insert(MONSTER);
        if watch {
            hub.watch_target(env.player, MONSTER);
        }
    }
    let mut now = skills::now_ms();
    let mut packets = Vec::new();
    let mut deaths = 0;
    for _ in 0..400 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        packets.extend(env.queue());
        deaths += drain(&mut rx).iter().filter(|p| p[0] == 0x11).count();
        if deaths > 0 {
            break;
        }
    }
    assert!(deaths > 0, "the monster died");
    Some(packets)
}

#[test]
fn hunter_skills_show_on_the_monster_in_stages_and_leave_no_damage_log() {
    let Some(packets) = fight_packets(false) else {
        return;
    };
    let effects: Vec<&Vec<u8>> = packets
        .iter()
        .filter(|p| p[0] == 0x31 && p.len() >= 10)
        .collect();
    assert!(!effects.is_empty(), "hunters use skills");
    for p in &effects {
        assert_eq!(p.len(), 22, "{p:?}");
        let (caster, target) = (
            u16::from_le_bytes([p[6], p[7]]),
            u16::from_le_bytes([p[8], p[9]]),
        );
        assert!(caster >= HUNTER_FIRST && target == MONSTER, "{p:?}");
    }
    assert!(
        effects.iter().any(|p| p[1] == 3),
        "an effect stage reaches the monster"
    );
    // A flight stage always follows the cast stage of the same caster.
    let mut cast: std::collections::HashSet<u16> = std::collections::HashSet::new();
    for p in &effects {
        let caster = u16::from_le_bytes([p[6], p[7]]);
        match p[1] {
            1 => {
                cast.insert(caster);
            }
            2 => assert!(cast.contains(&caster), "flight without a cast: {p:?}"),
            _ => {}
        }
    }
    // The viewer does not target the monster: no health bar traffic at all.
    assert!(
        packets.iter().all(|p| p[0] != 0x22),
        "an untargeted monster sends no 0x22"
    );
}

#[test]
fn a_viewer_targeting_the_monster_gets_bar_updates_with_a_zero_delta_only() {
    let Some(packets) = fight_packets(true) else {
        return;
    };
    let bars: Vec<&Vec<u8>> = packets.iter().filter(|p| p[0] == 0x22).collect();
    assert!(!bars.is_empty(), "the targeted monster updates the bar");
    for bar in bars {
        assert_eq!(u16::from_le_bytes([bar[1], bar[2]]), MONSTER);
        assert_eq!(bar[bar.len() - 2..], [0, 0], "no damage delta: {bar:?}");
    }
}

#[test]
fn hunters_walk_with_native_move_flags_and_turn_before_they_fight() {
    let Some(env) = small(1, |rule| {
        rule["hits_to_kill"] = serde_json::json!([6, 6]);
    }) else {
        return;
    };
    // The monster stands 15 m away, so the hunters must walk.
    place(&env.world, MONSTER, 150, 20_000);
    let mut squad = env.spawn();
    squad.wake();
    for i in 0..squad.len() {
        squad.teleport(i, f32::from(POST.x) + 450.0, f32::from(POST.z));
    }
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
    let mut last: std::collections::HashMap<u16, u8> = std::collections::HashMap::new();
    let (mut walked, mut turned) = (0, 0);
    for _ in 0..80 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        for p in env.queue() {
            match p[0] {
                6 if p.len() >= 12 => {
                    let id = u16::from_le_bytes([p[1], p[2]]);
                    if id < HUNTER_FIRST {
                        continue;
                    }
                    let (speed, flag) = (i16::from_le_bytes([p[9], p[10]]), p[11]);
                    let before = last.insert(id, flag);
                    match flag {
                        3 => assert!(
                            matches!(before, None | Some(0)),
                            "a walk starts with flag 3 only after a stop"
                        ),
                        1 => assert!(matches!(before, Some(1 | 3)), "flag 1 continues a walk"),
                        0 => assert_eq!(speed, 0, "a stop has speed 0"),
                        other => panic!("unexpected move flag {other}"),
                    }
                    if flag != 0 {
                        assert!(speed == 45 || speed == 90, "speed {speed}");
                        walked += 1;
                    }
                }
                9 => {
                    let yaw = i16::from_le_bytes([p[3], p[4]]);
                    assert!((-628..=628).contains(&yaw));
                    turned += 1;
                }
                _ => {}
            }
        }
    }
    assert!(walked > 0, "hunters walk to the monster");
    assert!(turned > 0, "hunters face the monster");
}

#[test]
fn the_move_forecast_never_overshoots_the_end_of_a_leg() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    let (_, x, z) = squad.position(0);
    // 1.5 s at speed 45 is 67.5 decimetres.
    let near = squad.forecast(0, &[(x + 30.0, z)], 45);
    assert_eq!(near, (x + 30.0, z), "stops at the leg end");
    let far = squad.forecast(0, &[(x + 1000.0, z)], 45);
    assert!((far.0 - (x + 67.5)).abs() < 0.01 && far.1 == z);
    let corner = squad.forecast(0, &[(x + 20.0, z), (x + 20.0, z + 500.0)], 45);
    assert_eq!(corner, (x + 20.0, z), "a forecast does not cut a corner");
}

#[test]
fn shipped_areas_are_reachable_over_the_client_terrain() {
    let Some(env) = shipped(1) else {
        return;
    };
    if !env.config.terrain.has_zone(1) {
        return;
    }
    for (index, area) in env.config.areas.iter().enumerate() {
        for nation in [1u8, 2] {
            if area.hunters[usize::from(nation) - 1] == 0 {
                continue;
            }
            if let Err(why) = env.config.reachable(index, nation) {
                panic!("{} is not reachable for nation {nation}: {why}", area.name);
            }
        }
    }
}

#[test]
fn no_area_route_leg_crosses_a_collision_face_except_the_trusted_ones() {
    let Some(env) = shipped(1) else {
        return;
    };
    let game = reko_common::game_dir();
    if !env.config.terrain.has_zone(1) {
        return;
    }
    let mut hits = std::collections::HashMap::new();
    for zone in [1u8, 2, 21] {
        hits.insert(
            zone,
            crate::terrain::tests::body_hits(&game, &env.config.terrain, zone),
        );
    }
    let mut checked = 0;
    for (index, area) in env.config.areas.iter().enumerate() {
        for nation in [1u8, 2] {
            if area.hunters[usize::from(nation) - 1] == 0 {
                continue;
            }
            let route = env.config.route_to_area(index, nation);
            let trusted = env.config.trusted_legs(area.zone, nation);
            let blocked = &hits[&area.zone];
            // The searched part, starting at the point the search began from
            // (the town start, or the last trusted waypoint).
            let origin = env.config.search_origin(area.zone, nation).unwrap();
            let mut points = vec![(origin.0, origin.1, None)];
            points.extend(route.iter().skip(trusted).copied());
            for pair in points.windows(2) {
                let ((x0, z0, _), (x1, z1, _)) = (pair[0], pair[1]);
                let length = (x1 - x0).hypot(z1 - z0);
                let steps = (length / 0.25).ceil().max(1.0) as usize;
                for step in 0..=steps {
                    let f = step as f32 / steps as f32;
                    let (x, z) = (x0 + (x1 - x0) * f, z0 + (z1 - z0) * f);
                    assert!(
                        !blocked.contains(&((x * 2.0).floor() as i32, (z * 2.0).floor() as i32)),
                        "{} nation {nation}: the leg ({x0},{z0}) -> ({x1},{z1}) crosses a wall at ({x:.1},{z:.1})",
                        area.name
                    );
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 50, "{checked} legs checked");
}

#[test]
fn a_target_no_search_reaches_is_dropped_at_once_and_does_not_starve_the_others() {
    let Some(env) = small(1, |rule| {
        rule["hits_to_kill"] = serde_json::json!([3, 3]);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 600);
    env.config
        .too_far
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    // A hunter picks the monster, fails once (a pause of up to 4 s follows a
    // pick) and then leaves it alone for 20 s.
    for tick in 0..18 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        let left = env.config.budget_left();
        assert!(left > 0, "tick {tick}: the budget is used up ({left} left)");
        if tick >= 12 {
            assert_eq!(squad.fighting(), 0, "tick {tick}: the claim is released");
        }
    }
}

#[test]
fn only_skills_with_a_flying_effect_or_archery_fly() {
    let Some(env) = shipped(1) else {
        return;
    };
    let rules: Value = serde_json::from_str(RULES).unwrap();
    let mut seen = 0;
    for rule in rules["rules"].as_array().unwrap() {
        if rule["kind"] != "skill" || rule["job"] != 3 {
            continue;
        }
        let n = rule["n"].as_u64().unwrap() as u32;
        for class in [103u32, 109, 110, 203, 209, 210] {
            if let Some((flies, _)) = env.config.skill_info(class * 1000 + n) {
                seen += 1;
                assert_eq!(
                    flies,
                    matches!(n, 515 | 527 | 615 | 627 | 751),
                    "skill {}",
                    class * 1000 + n
                );
            }
        }
    }
    assert!(seen > 10);
}
