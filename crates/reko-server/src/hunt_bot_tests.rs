//! Hunting bots: World-level and hub-level regression tests.
use super::guard_tests::{GUARD, MONSTER, POST, fixture, fixture_act, place};
use super::*;
use crate::{
    bots::HUNTER_FIRST,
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
        raid: false,
        area: false,
        slow: None,
        power: None,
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
        disguised: false,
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
        world.drop(&mob, skills::now_ms())
    };
    assert!(drop_for(&[("Tagger", 30), ("#7", 70)]).is_none());
    assert!(drop_for(&[("#7", 70)]).is_none());
}

#[test]
fn a_bot_party_competes_for_the_loot_with_the_damage_of_all_its_bots() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    place(&world, MONSTER, 0, 5000);
    let first = crate::bots::NATURAL_FIRST;
    let key = |n: u16| format!("#{}", first + n);
    // The bot whose party has the kill (for its quests), and whether the bots
    // took the loot. Bots 0-2 are one party, 3-4 another, 5 is alone.
    let kill = |player: u32, bots: &[u32]| {
        let mob = {
            let mut inner = world.inner.lock().unwrap();
            let mob = inner.mobs.get_mut(&MONSTER).unwrap();
            mob.damage_by = std::iter::once(("Tagger".to_owned(), player))
                .chain((0..).zip(bots).map(|(n, &d)| (key(n), d)))
                .filter(|(_, d)| *d > 0)
                .collect();
            mob.clone()
        };
        let now = skills::now_ms();
        world.quest_death(&mob, now, true);
        let won = world.natural_loot(&mob, &mob.reward_damage(), now);
        let top: Vec<u16> = world
            .take_natural()
            .0
            .into_iter()
            .filter(|c| c.top)
            .map(|c| c.bot - first)
            .collect();
        (top, won)
    };
    // Without parties the best bot counts alone.
    assert_eq!(kill(40, &[25, 20, 15]), (vec![], false));
    world.set_bot_parties(
        [(0, 1), (1, 1), (2, 1), (3, 2), (4, 2)]
            .map(|(n, p)| (first + n, p))
            .into(),
    );
    // The party together beats the player who hit harder than each of its bots.
    assert_eq!(kill(40, &[15, 25, 20]), (vec![1], true));
    // The player who beats the whole party wins, also on a tie.
    assert_eq!(kill(61, &[15, 25, 20]), (vec![], false));
    assert_eq!(kill(60, &[15, 25, 20]), (vec![], false));
    // Two parties: the higher total, not the hardest hitter.
    assert_eq!(kill(0, &[20, 20, 25, 50, 5]), (vec![2], true));
    assert_eq!(kill(0, &[20, 20, 10, 50, 5]), (vec![3], true));
    // One bot alone beats a party when it did more than all of it.
    assert_eq!(kill(0, &[20, 20, 10, 0, 0, 51]), (vec![5], true));
    assert_eq!(kill(0, &[20, 20, 10, 0, 0, 49]), (vec![0], true));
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
fn an_ice_area_spell_of_a_bot_slows_the_monster_it_hits_for_its_time() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    let mut now = skills::now_ms();
    place(&world, MONSTER, 150, 5000);
    let from = world.inner.lock().unwrap().mobs[&MONSTER].position;
    let seen = |world: &World| {
        let view = world.hunt_view(&[from.zone]);
        view.into_iter().find(|m| m.id == MONSTER).unwrap()
    };
    let free = seen(&world);
    assert_eq!((free.slowed_until, free.chasing), (0, None));
    let ice = BotStrike {
        from,
        area: true,
        slow: Some((40, 15_000)),
        ..strike(1)
    };
    assert!(!world.bot_strikes(std::slice::from_ref(&ice), now)[0].refused);
    let slowed = seen(&world);
    assert_eq!(slowed.slowed_until, now + 15_000);
    assert!((slowed.speed - free.speed * 0.4).abs() < 0.01);
    now += 15_250;
    world.tick(now);
    let after = seen(&world);
    assert_eq!((after.slowed_until, after.speed), (0, free.speed));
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
    starters: crate::starter::Catalog,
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
    small_with(act, tune, |_| {})
}

/// `small` with an edit of the whole rule list too (`any`).
fn small_with(act: u8, tune: impl Fn(&mut Value), any: impl Fn(&mut Vec<Value>)) -> Option<Env> {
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
                // Parties are tested on purpose; the other tests hunt alone.
                rule["party_percent"] = serde_json::json!(0);
                tune(rule);
            }
        }
        any(rules);
    })?;
    // The fixture world is not Moradon: its monsters stand anywhere.
    env.config.terrain = std::sync::Arc::new(Terrain::empty());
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
        starters: crate::starter::Catalog::fixture(),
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
        let deps = hunt_bot::Deps {
            catalog: self.lobby.combat.as_ref().unwrap(),
            creation: &self.creation,
            exp_percent: 100,
            coin_percent: 100,
            starters: Some(&self.starters),
        };
        hunt_bot::step(
            &self.world,
            &self.lobby.social,
            &self.config,
            &deps,
            squad,
            now,
        )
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
        std::collections::BTreeMap::from([
            // (The owner removed a seeded Luferson spot with eight hunters.)
            (1, [97, 0]),
            (2, [0, 105]),
            // Eslant has natural-only areas and no seeded quota.
            (11, [0, 0]),
            (12, [0, 0]),
            (21, [20, 20])
        ])
    );
    // The owner's spots cut into one spot per spawn group of their monsters
    // (migration 064, mostly five); a spot without a seeded hunter is natural-only.
    // Migration 066 removed the 34 spots of two monsters or fewer; 067 added 3 natural-only.
    // 073 added one beside the Karus Death Knights.
    assert_eq!(env.config.areas.len(), 301);
    assert_eq!(env.config.areas.iter().filter(|a| a.natural).count(), 226);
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
            crate::bots::upgrade_variant(catalog, id, (id % 1000) as u8) == Some(id)
                || (matches!(slot, 6 | 8)
                    && (41..=48).contains(&(id % 1000))
                    && crate::bots::elemental_weapon(catalog, id, (id % 1000 - 40) as u8)
                        .is_some_and(|w| w.id == id)),
            "{id} is no upgrade variant"
        );
        catalog
            .eligible(id, &s.character, s.progress.level)
            .unwrap_or_else(|e| panic!("{} cannot wear {id}: {e}", s.character.name));
        assert!(s.equipment[slot].durability > 0);
    }
}

#[test]
fn shipped_squad_has_242_unique_dressed_hunters_in_the_owner_split() {
    let Some(env) = shipped(1) else {
        return;
    };
    let squad = env.spawn();
    assert_eq!(squad.len(), 242, "250 less the removed seeded spot's eight");
    let mut hub = env.lobby.social.lock().unwrap();
    squad.sample_elemental_eight(&env.config, &mut hub, env.lobby.combat.as_ref().unwrap());
    assert_eq!(hub.hunters.len(), 242);
    assert!(!hub.players.contains_key(&HUNTER_FIRST));
    let catalog = env.lobby.combat.as_ref().unwrap();
    for (base, column) in [(120910000, 21), (110610000, 24)] {
        let item = crate::bots::elemental_weapon(catalog, base, 8).unwrap();
        let (_, Some(ext)) = catalog.item(item.id).unwrap() else {
            panic!("missing +8 extension")
        };
        assert_eq!(crate::combat::integer(ext, column), 80);
    }
    assert!(crate::bots::elemental_weapon(catalog, 170110000, 8).is_none());
    let mut elements = [0; 4];
    let mut glowing = 0;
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
        for slot in [6, 8] {
            let weapon = s.equipment[slot].id;
            if (41..=48).contains(&(weapon % 1000)) {
                let (_, ext) = env.lobby.combat.as_ref().unwrap().item(weapon).unwrap();
                for (count, column) in elements.iter_mut().zip(21..25) {
                    *count += usize::from(crate::combat::integer(ext.unwrap(), column) > 0);
                }
                glowing += usize::from(weapon % 1000 == 48);
                let packet = hub.user_in(*id);
                // Right hand, left hand, two costumes, then the zone byte.
                let offset = packet.len() - if slot == 6 { 29 } else { 22 };
                assert_eq!(&packet[offset..offset + 4], &weapon.to_le_bytes());
            }
        }
        assert!(s.skills.max_hp > 0 && s.skills.hp == s.skills.max_hp);
    }
    assert!(
        elements[0] > 0 && elements[3] > 0 && glowing > 0,
        "elements {elements:?}, +8 {glowing}"
    );
    assert_eq!(
        zones,
        std::collections::BTreeMap::from([
            ((1, 1), 97),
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
        if rule["kind"] != "area" || rule["removed"].as_bool() == Some(true) {
            continue;
        }
        areas += 1;
        let zone = rule["zone"].as_i64().unwrap();
        let (cx, cz, radius) = (
            rule["x"].as_f64().unwrap(),
            rule["z"].as_f64().unwrap(),
            rule["radius"].as_f64().unwrap(),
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
            // (The owner's bands decide who hunts where, whatever the level
            // of the monsters: Eslant's golems stand at 100 to 130.)
        }
        // A spot (migration 064) sits on one spawn group, usually five monsters
        // (spread over all spots: two 34, three 44, four 25, five 201, six to nine 5,
        // ten or more 12); no monster belongs to two spots.
        // (Migration 066 removed every spot of two monsters or fewer.)
        assert!(inside >= 3, "area {rule} holds only {inside} monsters");
        let hunters: i64 = rule["hunters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h.as_i64().unwrap())
            .sum();
        assert!(
            hunters <= inside,
            "area {rule} has {hunters} seeded hunters on {inside} monsters"
        );
    }
    assert_eq!(
        areas, 301,
        "the spots of migrations 064, 066, 067, 070 and 073"
    );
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
    assert!(
        env.world
            .take_experience(&format!("#{}", crate::bots::HUNTER_FIRST))
            .is_empty()
    );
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
fn a_spots_capacity_follows_its_spawns_even_when_most_are_dead() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let alive = env.world.hunt_view(&[21]).len();
    assert!(alive > 0);
    // The spot around the fixture monster.
    let at = env.world.hunt_view(&[21])[0].clone();
    env.config.areas[0].x = f32::from(at.x) / 10.0;
    env.config.areas[0].z = f32::from(at.z) / 10.0;
    let before = Squad::profile_areas(&env.config, &env.world.hunt_view(&[21]));
    assert!(!before.is_empty(), "the area holds the monster");
    // Every monster dead and waiting to respawn: the spawn view still shows
    // each slot, the hunt view none.
    {
        let mut inner = env.world.inner.lock().unwrap();
        for m in inner.mobs.values_mut() {
            m.hp = 0;
        }
    }
    assert!(env.world.hunt_view(&[21]).is_empty());
    let slots = env.world.spawn_view(&[21]);
    assert_eq!(slots.len(), alive, "one slot per spawned monster");
    let profiles = Squad::profile_areas(&env.config, &slots);
    let counted: u32 = profiles
        .values()
        .map(|kinds| kinds.iter().map(|k| k.count).sum::<u32>())
        .sum();
    assert!(counted > 0, "the spots keep their monsters");
    assert!(
        Squad::profile_areas(&env.config, &env.world.hunt_view(&[21])).is_empty(),
        "an alive-only view would empty them"
    );
}

#[test]
fn boss_pool_members_are_not_hunted() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    assert!(env.world.hunt_view(&[21]).iter().any(|m| m.id == MONSTER));
    *env.world.bosses.lock().unwrap() = Some(crate::bosses::Scheduler::with_member(MONSTER));
    // (As the population load does.)
    env.world.ai.lock().unwrap().exempt.insert(MONSTER);
    assert!(env.world.hunt_view(&[21]).iter().all(|m| m.id != MONSTER));
    assert!(env.world.boss_view(&[21]).iter().any(|m| m.id == MONSTER));
    let outcomes = env.world.bot_strikes(&[strike(1)], skills::now_ms());
    assert!(outcomes[0].refused, "strikes at boss members are refused");
    let at = env.world.boss_view(&[21]);
    let at = at.iter().find(|m| m.id == MONSTER).unwrap();
    let from = Position {
        x: at.x,
        z: at.z,
        ..POST
    };
    let near = BotStrike { from, ..strike(1) };
    assert!(
        env.world
            .bot_strikes(std::slice::from_ref(&near), skills::now_ms())[0]
            .refused,
        "nor from close by"
    );
    let raider = BotStrike { raid: true, ..near };
    let outcomes = env.world.bot_strikes(&[raider], skills::now_ms());
    assert!(!outcomes[0].refused, "but for a bot sent against one");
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
    let mut world = World::load(&game).unwrap();
    // Match live loot attribution and delivery of hunter pickup destinations.
    world.social = Some(lobby.social.clone());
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
    let deps = hunt_bot::Deps {
        catalog: lobby.combat.as_ref().unwrap(),
        creation: &creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: None,
    };
    let mut session = session;
    for (n, (zone, x, z)) in [(21u8, 3000u16, 2000u16), (1, 5000, 16000), (2, 15000, 4000)]
        .into_iter()
        .enumerate()
    {
        session.player_id = crate::bots::FIRST_ID - 3 + n as u16;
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
        hunt_bot::step(&world, &lobby.social, &config, &deps, &mut squad, now);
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
        // This fight is about attacks: nobody heals.
        rule["heal_below_percent"] = serde_json::json!(1);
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
    let Some(env) = small_with(
        1,
        |rule| {
            rule["hits_to_kill"] = serde_json::json!([3, 3]);
        },
        |rules| {
            // Warriors only: an archer, mage or priest shoots or casts from
            // where it stands and needs no path to the monster, so it would
            // keep the claim legitimately.
            rules.retain(|r| r["kind"] != "look" || r["job"].as_u64() == Some(1));
        },
    ) else {
        return;
    };
    place(&env.world, MONSTER, 150, 600);
    env.config
        .too_far
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    // A hunter picks the monster, fails once (a ready beat of up to 1 s
    // follows) and then leaves it alone for 20 s.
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
fn a_hunter_ready_for_the_next_monster_waits_half_a_second_to_one() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    let (lo, hi) = squad.ready_pause_range(&env.config);
    let min = 500;
    assert!(lo >= min, "never shorter than the shipped minimum ({lo})");
    assert!(hi > lo + 200, "the waits are jittered ({lo}..{hi})");
    assert!(
        hi <= min + 500,
        "never a long pause with a monster in view ({hi})"
    );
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

/// Runs the hunters against the real world for SIM_HOURS simulated hours
/// (500 ms ticks on an accelerated clock) and reports the population.
#[test]
#[ignore = "long simulation: run with --ignored --nocapture"]
fn long_simulated_run_reports_the_population() {
    let seed: u64 = std::env::var("PROBE_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let hours: f64 = std::env::var("SIM_HOURS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4.0);
    let players = std::env::var("SIM_PLAYERS").map_or(true, |v| v != "0");
    let game = reko_common::game_dir();
    let Some((lobby, session)) = world_service_tests::setup() else {
        return;
    };
    let Ok(save) =
        Connection::open_with_flags("../../reko.db", rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return;
    };
    let mut world = World::load(&game).unwrap();
    // Match live loot attribution and delivery of hunter pickup destinations.
    world.social = Some(lobby.social.clone());
    world.load_population(&save, &game).unwrap();
    world.load_ai(&save, None).unwrap();
    let creation = CreationRules::load(&game).unwrap();
    {
        let db = lobby.db.lock().unwrap();
        install(&db, |_| {});
        // The level table and the monster rewards come from the real save.
        for table in ["LEVEL_UP", "MONSTER_REWARD"] {
            let mut q = save
                .prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name=?1")
                .unwrap();
            let rows: Vec<(i64, String)> = q
                .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            for (id, data) in rows {
                db.execute(
                    "INSERT OR REPLACE INTO world_reference_rules VALUES(?1,?2,?3)",
                    rusqlite::params![table, id, data],
                )
                .unwrap();
            }
        }
    }
    let config = load(&lobby, &creation).unwrap().unwrap();
    let start = skills::now_ms();
    let mut squad = hunt_bot::spawn(
        &mut lobby.social.lock().unwrap(),
        &lobby.db.lock().unwrap(),
        &config,
        lobby.combat.as_ref().unwrap(),
        &creation,
        start,
        seed,
    )
    .unwrap();
    squad.wake();
    let deps = hunt_bot::Deps {
        catalog: lobby.combat.as_ref().unwrap(),
        creation: &creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: None,
    };
    let mut session = session;
    if players {
        for (n, (zone, x, z)) in [(21u8, 3000u16, 2000u16), (1, 5000, 16000), (2, 15000, 4000)]
            .into_iter()
            .enumerate()
        {
            session.player_id = crate::bots::FIRST_ID - 3 + n as u16;
            session.position = Position { zone, x, z, y: 0 };
            lobby
                .social
                .lock()
                .unwrap()
                .synchronize(&format!("probe{n}"), &session);
        }
    }
    config.warm_routes();
    let ticks = (hours * 7200.0) as u64;
    let mut now = start;
    let (mut lowest, mut highest) = (usize::MAX, 0);
    let mut took = Vec::new();
    let mut last_seen: std::collections::HashMap<u16, ((f32, f32), u64, u8, u64)> =
        std::collections::HashMap::new();
    let mut stuck: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
    let mut blocked_runs: std::collections::HashMap<u16, u32> = std::collections::HashMap::new();
    let progress = |level: u8, xp: u64| {
        let need = config
            .thresholds
            .get(usize::from(level))
            .copied()
            .unwrap_or(1)
            .max(1);
        f64::from(level) + xp as f64 / need as f64
    };
    let first_progress: std::collections::HashMap<String, f64> = squad
        .probe()
        .into_iter()
        .map(|p| (p.name, progress(p.level, p.xp)))
        .collect();
    let first_levels: std::collections::HashMap<String, u8> = squad
        .probe()
        .into_iter()
        .map(|p| (p.name, p.level))
        .collect();
    let wall = std::time::Instant::now();
    for tick in 0..ticks {
        now += 500;
        if players {
            world.tick(now);
        }
        let began = std::time::Instant::now();
        hunt_bot::step(&world, &lobby.social, &config, &deps, &mut squad, now);
        took.push(began.elapsed());
        if began.elapsed() > std::time::Duration::from_millis(300) {
            println!(
                "slow tick {tick}: {:?} counters {:?}",
                began.elapsed(),
                squad.counters()
            );
        }
        if tick % 600 == 599 {
            // Every five simulated minutes: head count and stuck check.
            let seen = squad.probe();
            lowest = lowest.min(seen.len());
            highest = highest.max(seen.len());
            for p in &seen {
                // Without players nobody walks: the check is that no hunter
                // stays on ground it cannot leave.
                let blocked = !config.terrain.walkable(p.zone, p.x, p.z);
                let run = blocked_runs.entry(p.id).or_default();
                *run = if blocked { *run + 1 } else { 0 };
                if *run >= 3 {
                    *stuck.entry(p.id).or_default() += 1;
                }
                let entry = last_seen
                    .entry(p.id)
                    .or_insert(((p.x, p.z), now, 0, p.progress));
                let moved = (entry.0.0 - p.x).hypot(entry.0.1 - p.z) > 1.0;
                let busy = p.progress != entry.3;
                if moved || busy || p.plan != "hunt" || entry.2 != p.level {
                    *entry = ((p.x, p.z), now, p.level, p.progress);
                } else if players && now - entry.1 > 15 * 60_000 {
                    println!("stuck: {p:?} since {} s", (now - entry.1) / 1000);
                    *stuck.entry(p.id).or_default() += 1;
                }
            }
        }
        if tick % 3_600 == 3_599 {
            let seen = squad.probe();
            let mut zones = std::collections::BTreeMap::new();
            for p in &seen {
                *zones.entry((p.zone, p.nation)).or_insert(0) += 1;
            }
            println!(
                "[{:?} wall] after {:.1} h: present {} zones {:?} parties {} partied {} counters {:?}",
                wall.elapsed(),
                (tick + 1) as f64 / 7200.0,
                seen.len(),
                zones,
                squad.party_count(),
                squad.partied(),
                squad.counters()
            );
        }
    }
    took.sort();
    let at = |p: usize| took[(took.len() * p / 100).min(took.len() - 1)];
    let seen = squad.probe();
    let mut histogram = std::collections::BTreeMap::new();
    let mut zones = std::collections::BTreeMap::new();
    for p in &seen {
        *histogram.entry(p.level / 10 * 10).or_insert(0) += 1;
        *zones.entry((p.zone, p.nation)).or_insert(0) += 1;
    }
    let gained: i64 = seen
        .iter()
        .filter_map(|p| {
            first_levels
                .get(&p.name)
                .map(|&l| i64::from(p.level) - i64::from(l))
        })
        .sum();
    let kept = seen
        .iter()
        .filter(|p| first_levels.contains_key(&p.name))
        .count();
    println!("seed {seed}, {hours} h, players {players}");
    let mut by_decade: std::collections::BTreeMap<u8, (f64, usize)> = Default::default();
    for p in &seen {
        if let Some(first) = first_progress.get(&p.name) {
            let start = first_levels[&p.name] / 10 * 10;
            let entry = by_decade.entry(start).or_default();
            entry.0 += progress(p.level, p.xp) - first;
            entry.1 += 1;
        }
    }
    for (decade, (sum, count)) in &by_decade {
        println!(
            "levels per hunter-hour for hunters that started at {decade}s: {:.3} ({count} hunters)",
            sum / *count as f64 / hours
        );
    }
    println!(
        "present {} (lowest {lowest}, highest {highest}), zones {zones:?}",
        seen.len()
    );
    println!("level histogram (decade: count) {histogram:?}");
    println!(
        "levels gained by the {kept} hunters present from the start: {gained} = {:.2} per hunter per hour",
        gained as f64 / kept.max(1) as f64 / hours
    );
    println!(
        "parties {} with {} hunters; counters {:?}; bench {}",
        squad.party_count(),
        squad.partied(),
        squad.counters(),
        squad.bench_len()
    );
    println!(
        "ticks: p50 {:?}, p95 {:?}, p99 {:?}, max {:?}",
        at(50),
        at(95),
        at(99),
        took[took.len() - 1]
    );
    println!("stuck hunters (no move for 15+ min while hunting): {stuck:?}");
    assert!(stuck.is_empty(), "stuck hunters: {stuck:?}");
    let by_state = seen
        .iter()
        .fold(std::collections::BTreeMap::new(), |mut m, p| {
            *m.entry((p.plan, p.state)).or_insert(0) += 1;
            m
        });
    println!("plan/state {by_state:?}");
}

// ---- Tier 3: parties, heals, levels, areas, closed zones, the roster -----

fn run(env: &Env, squad: &mut Squad, now: &mut u64, ticks: u32) {
    for _ in 0..ticks {
        *now += 500;
        env.world.tick(*now);
        env.step(squad, *now);
    }
}

fn hub_has_no_hunter_party(env: &Env) {
    let hub = env.lobby.social.lock().unwrap();
    for (leader, members) in &hub.parties {
        assert!(*leader < HUNTER_FIRST || *leader >= HUNTER_FIRST + 250);
        assert!(
            members
                .iter()
                .all(|m| *m < HUNTER_FIRST || *m >= HUNTER_FIRST + 250)
        );
    }
}

#[test]
fn hunters_party_up_focus_one_monster_and_dissolve_when_the_time_ends() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(100);
        r["party_size"] = serde_json::json!([4, 4]);
        r["max_bots_per_mob"] = serde_json::json!(1);
        r["party_bots_per_mob"] = serde_json::json!(3);
        r["hits_to_kill"] = serde_json::json!([400, 400]);
        r["miss_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let mut most = 0;
    for _ in 0..240 {
        run(&env, &mut squad, &mut now, 1);
        most = most.max(squad.fighting_on(MONSTER));
    }
    assert_eq!(squad.party_ids().len(), 1, "four hunters make one party");
    let id = squad.party_ids()[0];
    let (leader, members) = squad.party_of(id).unwrap();
    assert_eq!(members.len(), 4);
    assert!(members.contains(&leader));
    let probe = squad.probe();
    assert!(probe.iter().all(|p| p.party == Some(id)));
    assert!(
        probe.iter().all(|p| p.zone == 21 && p.nation == 1),
        "same zone and nation"
    );
    assert!(
        most == 4,
        "a party puts more hunters on one monster than the solo limit of one ({most})"
    );
    hub_has_no_hunter_party(&env);
    {
        let hub = env.lobby.social.lock().unwrap();
        for &member in &members {
            let packet = hub.user_in(member);
            // Two state bytes, direction, beginner/king/ranks, ten items and zone follow.
            assert_eq!(packet[packet.len() - 80], u8::from(member == leader));
        }
    }
    env.queue();
    // The party's time ends: it dissolves and does not re-form at once.
    squad.expire_party(id);
    run(&env, &mut squad, &mut now, 30);
    assert!(squad.party_ids().is_empty());
    assert!(env.lobby.social.lock().unwrap().hunter_leaders.is_empty());
    assert_eq!(
        env.queue()
            .iter()
            .filter(|p| **p == crate::party::leader_packet(leader, false))
            .count(),
        1
    );
    assert!(squad.probe().iter().all(|p| p.party.is_none()));
}

/// Clones the test monster into `count` more with the same hit points, side by
/// side, and returns all ids (tests of a party's focus).
fn crowd(env: &Env, count: u16, hp: u32) -> Vec<u16> {
    place(&env.world, MONSTER, 150, hp);
    let mut ids = vec![MONSTER];
    let mut inner = env.world.inner.lock().unwrap();
    let first = inner.mobs[&MONSTER].clone();
    for i in 1..count {
        let mut mob = first.clone();
        mob.id = 13_000 + i;
        mob.position.z += i * 30;
        inner.mobs.insert(mob.id, mob);
        ids.push(13_000 + i);
    }
    ids
}

fn party_env(size: u8, per_mob: u8) -> Option<Env> {
    small_with(
        1,
        |r| {
            r["party_percent"] = serde_json::json!(100);
            r["party_size"] = serde_json::json!([size, size]);
            r["max_bots_per_mob"] = serde_json::json!(1);
            r["party_bots_per_mob"] = serde_json::json!(per_mob);
            r["hits_to_kill"] = serde_json::json!([400, 400]);
            r["miss_percent"] = serde_json::json!(0);
        },
        |rules| {
            for r in rules.iter_mut().filter(|r| r["kind"] == "area") {
                r["hunters"] = serde_json::json!([size, 0]);
            }
        },
    )
}

#[test]
fn a_party_of_four_with_three_monsters_in_view_attacks_one_monster() {
    let Some(env) = party_env(4, 2) else { return };
    crowd(&env, 3, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let (mut sampled, mut most) = (0, 0);
    for tick in 0..160 {
        run(&env, &mut squad, &mut now, 1);
        if tick < 60 {
            continue;
        }
        let mut targets = squad.fight_targets();
        most = most.max(targets.len());
        targets.sort_unstable();
        targets.dedup();
        assert!(
            targets.len() <= 1,
            "tick {tick}: the party scatters {targets:?}"
        );
        sampled += 1;
    }
    assert!(sampled > 0);
    assert!(most >= 3, "the party fights together ({most})");
}

#[test]
fn a_party_member_on_another_monster_switches_to_the_focus() {
    let Some(env) = party_env(4, 2) else { return };
    let ids = crowd(&env, 3, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 80);
    let focus = *squad.fight_targets().first().expect("the party fights");
    let other = *ids.iter().find(|&&m| m != focus).unwrap();
    // A follower (the leader's own target is the focus).
    let (leader, _) = squad.party_of(squad.party_ids()[0]).unwrap();
    let member = squad
        .probe()
        .iter()
        .map(|p| p.id)
        .find(|&id| id != leader && squad.fight_targets_of(id) == Some(focus))
        .unwrap();
    squad.set_fight_for_test(&env.config, member, other, now);
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(squad.fight_targets_of(member), Some(focus));
}

#[test]
fn eight_party_members_can_all_attack_one_monster() {
    let Some(env) = party_env(8, 4) else { return };
    crowd(&env, 3, 5_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let mut most = 0;
    for tick in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        let targets = squad.fight_targets();
        most = most.max(targets.len());
        let mut distinct = targets.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if tick >= 100 {
            assert!(
                distinct.len() <= 1,
                "tick {tick}: one monster for all: {targets:?}"
            );
        }
    }
    assert!(
        most >= 7,
        "eight members, more than the cap of four ({most})"
    );
}

#[test]
fn a_party_member_hit_by_another_monster_stays_with_the_focus() {
    let Some(env) = natural_env(0, 4) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 4);
    let ids = squad.natural_ids();
    squad.force_party(&ids);
    let (world, _) = fixture_act(1).unwrap();
    let mut a = world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == MONSTER)
        .unwrap();
    a.x = POST.x + 20;
    a.z = POST.z;
    let b = MobView {
        id: 13_001,
        defence: 100,
        x: a.x + 30,
        ..a.clone()
    };
    let view = [a.clone(), b.clone()];
    assert_eq!(
        squad.fight_back_focus_for_test(
            &env.config,
            ids[1],
            &view,
            b.id,
            Some(a.id),
            now,
            100,
            None,
            false
        ),
        Some(a.id),
        "the focus is within reach: the attacker waits, the focus is taken at once"
    );
    assert_eq!(
        squad.fight_back_focus_for_test(
            &env.config,
            ids[1],
            &view,
            b.id,
            None,
            now,
            100,
            None,
            false
        ),
        Some(b.id),
        "without a focus the attacker becomes it"
    );
    let far = MobView {
        x: a.x + 900,
        ..a.clone()
    };
    let view = [far.clone(), b.clone()];
    assert_eq!(
        squad.fight_back_focus_for_test(
            &env.config,
            ids[1],
            &view,
            b.id,
            Some(far.id),
            now,
            100,
            None,
            false
        ),
        Some(b.id),
        "a focus out of reach does not leave a member undefended"
    );
    let view = [a.clone(), b.clone()];
    assert_eq!(
        squad.fight_back_focus_for_test(
            &env.config,
            ids[1],
            &view,
            b.id,
            Some(a.id),
            now,
            100,
            Some(a.id),
            false
        ),
        Some(b.id),
        "a focus the member avoids does not stop it defending itself"
    );
    assert_eq!(
        squad.fight_back_focus_for_test(
            &env.config,
            ids[1],
            &view,
            b.id,
            Some(a.id),
            now,
            20,
            None,
            true
        ),
        Some(b.id),
        "a hurt resting member fights its attacker instead of standing up and sitting down"
    );
}

#[test]
fn hunter_party_symbol_moves_between_visible_leaders_only_once() {
    let Some(env) = small(1, |_| {}) else { return };
    let mut squad = env.spawn();
    env.queue();
    let mut now = skills::now_ms();
    let a = HUNTER_FIRST;
    let b = a + 1;
    let symbols = || {
        env.queue()
            .into_iter()
            .filter(|p| p.first() == Some(&0x29) && p.get(3) == Some(&6))
            .collect::<Vec<_>>()
    };
    squad.force_party(&[a, b]);
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(symbols(), vec![crate::party::leader_packet(a, true)]);
    squad.force_party(&[b, a]);
    run(&env, &mut squad, &mut now, 2);
    let packets = symbols();
    assert_eq!(packets.len(), 2);
    assert!(packets.contains(&crate::party::leader_packet(a, false)));
    assert!(packets.contains(&crate::party::leader_packet(b, true)));
    hub_has_no_hunter_party(&env);
}

#[test]
fn party_members_walk_with_the_leader_and_wait_for_stragglers() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(100);
        r["party_size"] = serde_json::json!([4, 4]);
    }) else {
        return;
    };
    // The only monster stands far outside the area: the party wanders.
    place(&env.world, MONSTER, 5000, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 20);
    let id = squad.party_ids()[0];
    let (leader, members) = squad.party_of(id).unwrap();
    let follower = *members.iter().find(|&&m| m != leader).unwrap();
    let (_, lx, lz) = squad.position(usize::from(leader - HUNTER_FIRST));
    // A follower 25 m behind catches up with the leader.
    squad.teleport(usize::from(follower - HUNTER_FIRST), lx + 250.0, lz);
    let mut closest = f32::MAX;
    for _ in 0..160 {
        run(&env, &mut squad, &mut now, 1);
        let (_, lx, lz) = squad.position(usize::from(leader - HUNTER_FIRST));
        let (_, fx, fz) = squad.position(usize::from(follower - HUNTER_FIRST));
        closest = closest.min((lx - fx).hypot(lz - fz) / 10.0);
    }
    assert!(closest < 10.0, "the follower came within {closest} m");
    // Followers never stack on one point.
    let points: Vec<(i32, i32)> = squad
        .probe()
        .iter()
        .map(|p| (p.x as i32, p.z as i32))
        .collect();
    let distinct: std::collections::HashSet<_> = points.iter().collect();
    assert!(distinct.len() >= 3, "{points:?}");
}

#[test]
fn a_priest_heals_a_party_mate_with_a_staged_cast_and_never_a_player() {
    let Some(mut env) = shipped(1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let priest = squad
        .probe()
        .into_iter()
        .find(|p| p.job == 4 && p.zone == 21 && p.level >= 10);
    let Some(priest) = priest else {
        panic!("the seeded squad has no Moradon priest");
    };
    let mate = squad
        .probe()
        .into_iter()
        .find(|p| p.zone == 21 && p.nation == priest.nation && p.id != priest.id)
        .unwrap();
    squad.force_party(&[priest.id, mate.id]);
    // Both stand next to the player; the player is hurt too.
    let (px, pz) = (f32::from(POST.x), f32::from(POST.z));
    squad.teleport(usize::from(priest.id - HUNTER_FIRST), px + 60.0, pz);
    squad.teleport(usize::from(mate.id - HUNTER_FIRST), px + 80.0, pz);
    let max = squad
        .probe()
        .iter()
        .find(|p| p.id == mate.id)
        .unwrap()
        .max_hp;
    squad.set_hp(mate.id, max / 4);
    env.move_player(Position { x: POST.x, ..POST });
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.skills.hp = p.s.skills.max_hp / 3;
    }
    let player_hp = env
        .lobby
        .social
        .lock()
        .unwrap()
        .players
        .get(&env.player)
        .unwrap()
        .s
        .skills
        .hp;
    env.queue();
    let mut now = skills::now_ms();
    let (mut casts, mut effects, mut at_player) = (0, 0, 0);
    for _ in 0..120 {
        run(&env, &mut squad, &mut now, 1);
        for p in env.queue() {
            if p[0] == 0x31 && p.len() >= 10 {
                let caster = u16::from_le_bytes([p[6], p[7]]);
                let target = u16::from_le_bytes([p[8], p[9]]);
                if caster == priest.id && target == mate.id {
                    casts += usize::from(p[1] == 1);
                    effects += usize::from(p[1] == 3);
                }
                at_player += usize::from(target == env.player);
            }
        }
        squad.set_hp(mate.id, squad.hp_of(mate.id));
    }
    assert!(casts >= 1, "observers see the cast start");
    assert!(effects >= 1, "observers see the effect");
    assert_eq!(at_player, 0, "nothing is ever aimed at a player");
    assert!(squad.hp_of(mate.id) > max / 4, "the mate recovered");
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(
        hub.players.get(&env.player).unwrap().s.skills.hp,
        player_hp,
        "the player's health never changes"
    );
}

#[test]
fn a_solo_priest_heals_itself_only() {
    let Some(env) = shipped(1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let priest = squad
        .probe()
        .into_iter()
        .find(|p| p.job == 4 && p.zone == 21 && p.level >= 10 && p.party.is_none())
        .expect("a solo Moradon priest");
    let (px, pz) = (f32::from(POST.x), f32::from(POST.z));
    squad.teleport(usize::from(priest.id - HUNTER_FIRST), px + 60.0, pz);
    squad.set_hp(priest.id, priest.max_hp / 4);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 60);
    assert!(squad.hp_of(priest.id) > priest.max_hp / 4);
}

fn give_levels(env: &mut Env, rows: usize) {
    env.config.thresholds = vec![1_000; rows];
}

#[test]
fn a_level_up_recomputes_the_hunter_and_shows_the_level_packet() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    give_levels(&mut env, 100);
    let mut squad = env.spawn();
    squad.wake();
    let id = squad.probe()[0].id;
    let before = squad.probe().into_iter().find(|p| p.id == id).unwrap();
    // Move into the middle of a gear tier first (21 and 22 share one).
    squad.set_level(id, 21);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    env.queue();
    let max_before = squad
        .probe()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap()
        .max_hp;
    squad.give_xp(&env.config, id, 1_000.0);
    assert_eq!(squad.level_of(id), 22);
    run(&env, &mut squad, &mut now, 2);
    let packets = env.queue();
    assert!(
        packets
            .iter()
            .any(|p| p[0] == 0x1b && u16::from_le_bytes([p[1], p[2]]) == id && p[3] == 22),
        "the level-up packet reaches the viewer"
    );
    assert!(
        !packets.iter().any(|p| p[..2] == [7, 2]),
        "the same gear tier does not re-announce the look"
    );
    let after = squad.probe().into_iter().find(|p| p.id == id).unwrap();
    assert!(after.max_hp >= max_before, "{before:?} {after:?}");
    // A new tier (19 to 20) re-announces the hunter.
    squad.set_level(id, 19);
    run(&env, &mut squad, &mut now, 3);
    env.queue();
    squad.give_xp(&env.config, id, 1_000.0);
    assert_eq!(squad.level_of(id), 20);
    run(&env, &mut squad, &mut now, 2);
    let packets = env.queue();
    assert!(packets.iter().any(|p| p[..2] == [7, 2]), "out");
    assert!(packets.iter().any(|p| p[..2] == [7, 1]), "in again");
    // The cap holds.
    squad.give_xp(&env.config, id, 1e12);
    assert_eq!(squad.level_of(id), 60);
    // Nothing of this touches a player's data.
    assert!(
        env.lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM lobby_characters WHERE name LIKE 'Hunter%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .map_or(true, |n| n == 0)
    );
}

#[test]
fn hunters_get_experience_from_kills_and_never_lose_it_on_death() {
    let Some(mut env) = small(1, |r| {
        r["hits_to_kill"] = serde_json::json!([2, 2]);
        r["miss_percent"] = serde_json::json!(0);
        r["party_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    give_levels(&mut env, 100);
    let proto = env
        .world
        .hunt_view(&[21])
        .iter()
        .find(|m| m.id == MONSTER)
        .unwrap()
        .prototype;
    env.config.rewards.insert(proto, 500);
    place(&env.world, MONSTER, 150, 3_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..400 {
        run(&env, &mut squad, &mut now, 1);
        if squad
            .probe()
            .iter()
            .any(|p| p.xp > 0 || p.level > squad.probe()[0].level)
        {
            break;
        }
    }
    let gained: u64 = squad.probe().iter().map(|p| p.xp).sum();
    assert!(gained > 0, "a kill pays experience");
    assert!(
        env.world
            .take_experience(&format!("#{}", crate::bots::HUNTER_FIRST))
            .is_empty(),
        "no player credit"
    );
    let xp_before = squad.probe().iter().map(|p| p.xp).sum::<u64>();
    let victim = squad.probe()[0].id;
    squad.set_hp(victim, 0);
    run(&env, &mut squad, &mut now, 4);
    assert!(squad.probe().iter().map(|p| p.xp).sum::<u64>() >= xp_before);
}

fn duo(act: u8, tune: impl Fn(&mut Value) + 'static) -> Option<Env> {
    let (level, prototype) = {
        let (world, _db) = fixture_act(act)?;
        let view = world.hunt_view(&[21]);
        let m = view.iter().find(|m| m.id == MONSTER)?;
        (m.level, m.prototype)
    };
    let mut env = env_with(act, move |rules| {
        rules.retain(|r| r["kind"] != "area");
        for (name, shift) in [("Alpha", 150.0), ("Beta", 400.0)] {
            rules.push(serde_json::json!({
                "kind": "area", "name": name, "zone": 21, "nation": 1,
                "x": f32::from(POST.x) / 10.0 + shift / 10.0, "z": f32::from(POST.z) / 10.0,
                "radius": 25.0, "level": [level, level], "hunters": [2, 0], "protos": [prototype]
            }));
        }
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
    env.config.terrain = std::sync::Arc::new(Terrain::empty());
    Some(env)
}

#[test]
fn a_hunter_changes_area_on_time_and_walks_there() {
    let Some(env) = duo(1, |r| {
        r["party_percent"] = serde_json::json!(0);
        r["town_visit_percent"] = serde_json::json!(0);
        r["max_per_area"] = serde_json::json!(4);
    }) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let id = squad.probe()[0].id;
    let was = squad.area_of(id);
    squad.expire_area(id);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    assert_ne!(squad.area_of(id), was, "another area was picked");
    assert!(squad.counters().area_changes >= 1);
    assert_eq!(
        squad.probe().into_iter().find(|p| p.id == id).unwrap().plan,
        "hunt"
    );
    let goal = &env.config.areas[squad.area_of(id)];
    let mut reached = false;
    for _ in 0..600 {
        run(&env, &mut squad, &mut now, 1);
        let p = squad.probe().into_iter().find(|p| p.id == id).unwrap();
        reached |= (p.x - goal.x).hypot(p.z - goal.z) <= goal.radius + 5.0;
    }
    assert!(reached, "the hunter arrived in the new area");
}

#[test]
fn a_party_changes_area_together() {
    let Some(env) = duo(1, |r| {
        r["party_percent"] = serde_json::json!(100);
        r["party_size"] = serde_json::json!([2, 2]);
        r["town_visit_percent"] = serde_json::json!(0);
        r["max_per_area"] = serde_json::json!(4);
    }) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 12);
    let id = squad.party_ids()[0];
    let (leader, members) = squad.party_of(id).unwrap();
    let area = squad.area_of(leader);
    assert!(members.iter().all(|&m| squad.area_of(m) == area));
    squad.expire_area(leader);
    run(&env, &mut squad, &mut now, 4);
    let new = squad.area_of(leader);
    assert_ne!(new, area);
    assert!(members.iter().all(|&m| squad.area_of(m) == new));
}

#[test]
fn a_session_ends_in_town_and_a_replacement_keeps_the_head_count() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let leaver = squad.probe()[0].id;
    let name = squad.probe()[0].name.clone();
    squad.expire_session(leaver);
    let mut now = skills::now_ms();
    let mut gone = false;
    for _ in 0..800 {
        run(&env, &mut squad, &mut now, 1);
        gone |= !env
            .lobby
            .social
            .lock()
            .unwrap()
            .hunters
            .contains_key(&leaver)
            || squad.counters().logouts > 0;
        if gone && squad.present() == 4 {
            break;
        }
    }
    assert!(gone, "the hunter logged out");
    assert_eq!(squad.counters().logouts, 1);
    assert_eq!(squad.bench_len(), 1, "a returning hunter is kept");
    assert!(squad.bench_names().contains(&name));
    assert_eq!(squad.present(), 4, "another hunter took its place");
    assert_eq!(
        env.lobby.social.lock().unwrap().hunters.len(),
        squad.present()
    );
    let names: std::collections::HashSet<String> = squad
        .probe()
        .iter()
        .map(|p| p.name.to_ascii_lowercase())
        .collect();
    assert_eq!(names.len(), squad.present(), "names stay unique");
}

#[test]
fn an_out_levelled_moradon_hunter_goes_to_its_homeland_and_moradon_gets_a_new_low_level() {
    let Some(env) = homeland(1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let moradon: Vec<_> = squad.probe().into_iter().filter(|p| p.zone == 21).collect();
    let homeland_before = squad.probe().iter().filter(|p| p.zone == 1).count();
    let id = moradon[0].id;
    squad.set_level(id, 40);
    let mut now = skills::now_ms();
    let mut moved = false;
    for _ in 0..4000 {
        run(&env, &mut squad, &mut now, 1);
        let p = squad.probe();
        moved |= p.iter().any(|p| p.id == id && p.zone == 1);
        if moved
            && squad.counters().transfers >= 1
            && p.iter().filter(|p| p.zone == 1).count() == homeland_before
            && p.iter().filter(|p| p.zone == 21).count() == moradon.len()
        {
            break;
        }
    }
    assert!(moved, "the hunter reached its homeland");
    assert!(squad.counters().transfers >= 1);
    let now_probe = squad.probe();
    let in_moradon = now_probe.iter().filter(|p| p.zone == 21).count();
    assert_eq!(in_moradon, moradon.len(), "Moradon got a replacement");
    assert!(
        now_probe
            .iter()
            .filter(|p| p.zone == 21)
            .all(|p| p.level < 40)
    );
    let homeland = now_probe.iter().filter(|p| p.zone == 1).count();
    assert_eq!(homeland, homeland_before, "the homeland head count is kept");
}

/// Moradon with a low band and a homeland area with a high one.
fn homeland(act: u8) -> Option<Env> {
    let (level, prototype) = {
        let (world, _db) = fixture_act(act)?;
        let view = world.hunt_view(&[21]);
        let m = view.iter().find(|m| m.id == MONSTER)?;
        (m.level, m.prototype)
    };
    let mut env = env_with(act, move |rules| {
        rules.retain(|r| r["kind"] != "area");
        rules.push(serde_json::json!({
            "kind": "area", "name": "Low", "zone": 21, "nation": 1,
            "x": f32::from(POST.x + 150) / 10.0, "z": f32::from(POST.z) / 10.0, "radius": 40.0,
            "level": [level, level], "hunters": [3, 0], "protos": [prototype]
        }));
        rules.push(serde_json::json!({
            "kind": "area", "name": "High", "zone": 1, "nation": 1,
            "x": 150.0, "z": 150.0, "radius": 40.0,
            "level": [30, 62], "hunters": [3, 0], "protos": [prototype]
        }));
        for rule in rules.iter_mut() {
            if rule["kind"] == "route" && rule["zone"] == 21 && rule["nation"] == 1 {
                rule["start"] =
                    serde_json::json!([f32::from(POST.x + 150) / 10.0, f32::from(POST.z) / 10.0]);
                rule["spread_m"] = serde_json::json!(3.0);
                rule["via"] = serde_json::json!([]);
            }
            if rule["kind"] == "settings" {
                rule["party_percent"] = serde_json::json!(0);
            }
        }
    })?;
    env.config.terrain = std::sync::Arc::new(Terrain::empty());
    Some(env)
}

#[test]
fn an_invasion_sends_hunters_to_town_and_they_resume_afterwards() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 20);
    env.world.set_guard_invaded(21, true);
    run(&env, &mut squad, &mut now, 4);
    assert!(squad.probe().iter().all(|p| p.plan == "shelter"));
    run(&env, &mut squad, &mut now, 600);
    // Arrived at the town start and stands there.
    let start = (f32::from(POST.x + 150), f32::from(POST.z));
    for p in squad.probe() {
        assert!(
            (p.x * 10.0 - start.0).hypot(p.z * 10.0 - start.1) < 200.0,
            "{p:?} stands in town"
        );
        assert_ne!(p.state, "fight");
    }
    env.world.set_guard_invaded(21, false);
    run(&env, &mut squad, &mut now, 60);
    assert!(squad.probe().iter().all(|p| p.plan == "hunt"));
}

#[test]
fn the_roster_survives_a_restart_and_skips_bad_and_taken_rows() {
    let Some(mut env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    give_levels(&mut env, 100);
    let mut squad = env.spawn();
    let saved = squad.probe();
    let first = saved[0].clone();
    squad.set_level(first.id, first.level + 1);
    squad.give_xp(&env.config, first.id, 123.0);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    let xp_saved = squad.xp_of(first.id);
    assert!(xp_saved >= 123);
    let written = squad.persist(&env.lobby.db.lock().unwrap(), &env.config);
    assert!(written, "the roster was written");
    let count = |sql: &str| -> i64 {
        env.lobby
            .db
            .lock()
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count("SELECT count(*) FROM hunt_bots"), 4);
    // A second save with nothing changed writes nothing.
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    // Restart: the same hunters come back with their level and experience.
    let restart = |env: &Env| {
        env.lobby.social.lock().unwrap().hunters.clear();
        env.spawn()
    };
    let again = restart(&env);
    let back = again.probe();
    let me = back
        .iter()
        .find(|p| p.name == first.name)
        .expect("it is back");
    assert_eq!(me.level, first.level + 1);
    assert_eq!(back.len(), 4);
    assert_eq!(again.xp_of(me.id), xp_saved);
    // A corrupt row and a name a character took since: both skipped, the
    // squad is filled with new hunters, and the bad rows are removed.
    let (bad, taken) = (saved[1].name.clone(), saved[2].name.clone());
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute("UPDATE hunt_bots SET level=70 WHERE name=?1", [&bad])
            .unwrap();
        db.execute(
            "INSERT INTO lobby_characters(account,slot,name,race,class,face,hair,stats)
             VALUES('test',1,?1,1,101,1,1,x'0102030405')",
            [&taken],
        )
        .unwrap();
    }
    let third = restart(&env);
    let names: Vec<String> = third.probe().into_iter().map(|p| p.name).collect();
    assert_eq!(names.len(), 4, "the head count is kept");
    assert!(!names.contains(&bad) && !names.contains(&taken));
    assert!(names.contains(&first.name));
    let mut third = third;
    assert!(third.persist(&env.lobby.db.lock().unwrap(), &env.config));
    assert_eq!(count("SELECT count(*) FROM hunt_bots WHERE level>60"), 0);
    // Nothing in the player tables changed.
    assert_eq!(
        count(
            "SELECT count(*) FROM lobby_characters WHERE name=(SELECT name FROM hunt_bots LIMIT 1)"
        ),
        0
    );
}

#[test]
fn a_war_lockout_sends_hunters_to_town_and_they_resume_when_it_opens() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(0);
    }) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 20);
    let war = |lockout: Vec<u8>| crate::events::WarGate {
        zone: 61,
        entry_open: false,
        loser: None,
        level_min: 1,
        level_max: 80,
        nation_cap: 10,
        np_kill: 0,
        np_death: 0,
        lockout,
    };
    env.lobby.social.lock().unwrap().events.gates.war = Some(war(vec![21]));
    run(&env, &mut squad, &mut now, 4);
    assert!(squad.probe().iter().all(|p| p.plan == "shelter"));
    run(&env, &mut squad, &mut now, 300);
    assert!(squad.probe().iter().all(|p| p.state != "fight"));
    env.lobby.social.lock().unwrap().events.gates.war = None;
    run(&env, &mut squad, &mut now, 40);
    assert!(squad.probe().iter().all(|p| p.plan == "hunt"));
}

/// A flat Moradon test zone with one blocked square 6 m east of the post;
/// returns its centre in decimetres.
fn block_the_post(env: &mut Env) -> (f32, f32) {
    let (bx, bz) = (f32::from(POST.x) / 10.0 + 60.0, f32::from(POST.z) / 10.0);
    env.config.terrain = std::sync::Arc::new(Terrain::flat(21, 257, &[(bx, bz, 6.0)]));
    (bx * 10.0, bz * 10.0)
}

#[test]
fn a_resting_hunter_that_is_hit_fights_back() {
    let Some(env) = small(5, |rule| {
        rule["hits_to_kill"] = serde_json::json!([9000, 9000]);
        rule["damage_taken_percent"] = serde_json::json!(1);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 150, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    // This fixture deliberately prevents recovery to isolate retaliation.
    squad.do_not_drink();
    let mut resting = std::collections::BTreeSet::new();
    let mut fought_back = false;
    for _ in 0..400 {
        // Held at low health, no hunter can end its rest by recovering.
        for p in squad.probe() {
            squad.set_hp(p.id, p.max_hp / 10);
        }
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        for p in squad.probe() {
            if p.state == "rest" {
                resting.insert(p.id);
            } else if p.state == "fight" && resting.contains(&p.id) {
                fought_back = true;
            }
        }
    }
    assert!(!resting.is_empty(), "weak hunters rest");
    assert!(fought_back, "a hit ends the rest with a fight");
}

#[test]
fn a_long_search_is_not_cut_short_by_the_searches_before_it() {
    let Some(env) = shipped(1) else {
        return;
    };
    if !env.config.terrain.has_zone(1) {
        return;
    }
    let from = env.config.search_origin(1, 1).unwrap();
    let to = env
        .config
        .terrain
        .nearest(1, from.0 + 60.0, from.1, 60.0, 2000)
        .unwrap();
    assert!(!env.config.long_search_waits(1, from, to));
}

#[test]
fn load_counters_follow_ticks_and_searches() {
    let Some(env) = shipped(1) else {
        return;
    };
    if !env.config.terrain.has_zone(1) {
        return;
    }
    let from = env.config.search_origin(1, 1).unwrap();
    let to = env
        .config
        .terrain
        .nearest(1, from.0 + 60.0, from.1, 60.0, 2000)
        .unwrap();
    let before = env.config.search_counts();
    assert!(env.config.probe_search(1, from, to, 80_000, 20_000, 0));
    let after = env.config.search_counts();
    assert_eq!(after[0], before[0] + 1, "one search ran");
    assert!(after[1] > before[1], "its nodes were counted");
    // An empty budget and a quiet period are refusals, not searches.
    assert!(!env.config.probe_search(1, from, to, 4_000, 0, 0));
    assert!(!env.config.probe_search(1, from, to, 80_000, 20_000, 3));
    let refused = env.config.search_counts();
    assert_eq!(refused[0], after[0], "refusals are not searches");
    assert_eq!(refused[2], after[2] + 1, "budget refusal");
    assert_eq!(refused[3], after[3] + 1, "quiet refusal");
}

#[test]
fn load_line_counts_ticks_and_resets_every_minute() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for tick in 1..=10u64 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        squad.time_tick(&env.config, &env.world, now);
        assert_eq!(squad.timed_ticks(), tick, "each tick is counted");
    }
    assert!(squad.load_lines().is_empty(), "no line before a minute");
    // The first minute ends 60 s after the first tick: one line, counters reset.
    for _ in 0..120 {
        now += 500;
        env.world.tick(now);
        env.step(&mut squad, now);
        squad.time_tick(&env.config, &env.world, now);
    }
    assert_eq!(squad.load_lines().len(), 1);
    assert!(
        squad.load_lines()[0].starts_with("ticks 121 "),
        "{:?}",
        squad.load_lines()
    );
    assert!(squad.timed_ticks() == 9, "counters start over");
}

#[test]
fn a_hunter_on_a_blocked_cell_walks_out_while_players_watch() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    let (bx, bz) = block_the_post(&mut env);
    place(&env.world, MONSTER, 5000, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    squad.teleport(0, bx, bz);
    assert!(!env.config.terrain.walkable(21, bx / 10.0, bz / 10.0));
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 80);
    let (_, x, z) = squad.position(0);
    assert!(
        env.config.terrain.walkable(21, x / 10.0, z / 10.0),
        "still on a blocked cell at {x},{z}"
    );
}

#[test]
fn a_hunter_on_a_blocked_cell_walks_out_while_nobody_watches() {
    let Some(mut env) = small(5, |_| {}) else {
        return;
    };
    let (bx, bz) = block_the_post(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    squad.teleport(0, bx, bz);
    env.move_player(Position {
        zone: 1,
        x: 4000,
        z: 16000,
        y: 0,
    });
    let mut now = skills::now_ms();
    for _ in 0..120 {
        now += 500;
        env.world.tick(now);
        assert_eq!(env.step(&mut squad, now).active, 0);
    }
    let (_, x, z) = squad.position(0);
    assert!(
        env.config.terrain.walkable(21, x / 10.0, z / 10.0),
        "still on a blocked cell at {x},{z}"
    );
}

#[test]
fn a_follower_that_died_walks_back_to_its_leader() {
    let Some(env) = small(1, |r| {
        r["party_percent"] = serde_json::json!(100);
        r["party_size"] = serde_json::json!([4, 4]);
        r["corpse_seconds"] = serde_json::json!([1, 1]);
    }) else {
        return;
    };
    place(&env.world, MONSTER, 5000, 1_000_000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 20);
    let id = squad.party_ids()[0];
    let (leader, members) = squad.party_of(id).unwrap();
    let follower = *members.iter().find(|&&m| m != leader).unwrap();
    let slot = usize::from(follower - HUNTER_FIRST);
    let (_, lx, lz) = squad.position(usize::from(leader - HUNTER_FIRST));
    // Far behind and following, then killed on the way.
    squad.teleport(slot, lx + 250.0, lz);
    run(&env, &mut squad, &mut now, 6);
    squad.set_hp(follower, 0);
    run(&env, &mut squad, &mut now, 1);
    assert!(squad.dead(slot));
    for _ in 0..20 {
        run(&env, &mut squad, &mut now, 1);
        if !squad.dead(slot) {
            break;
        }
    }
    assert!(!squad.dead(slot), "the follower respawned");
    let (_, lx, lz) = squad.position(usize::from(leader - HUNTER_FIRST));
    squad.teleport(slot, lx + 250.0, lz);
    let mut closest = f32::MAX;
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        let (_, lx, lz) = squad.position(usize::from(leader - HUNTER_FIRST));
        let (_, fx, fz) = squad.position(slot);
        closest = closest.min((lx - fx).hypot(lz - fz) / 10.0);
    }
    assert!(closest < 10.0, "the follower came within {closest} m");
}

/// A shipped Moradon priest in a party with a hurt mate, both next to the
/// player; runs until the priest's cast has started and returns the ids.
fn priest_casting(env: &mut Env, squad: &mut Squad, now: &mut u64) -> (u16, u16) {
    squad.wake();
    let priest = squad
        .probe()
        .into_iter()
        .find(|p| p.job == 4 && p.zone == 21 && p.level >= 10)
        .expect("the seeded squad has a Moradon priest");
    let mate = squad
        .probe()
        .into_iter()
        .find(|p| p.zone == 21 && p.nation == priest.nation && p.id != priest.id)
        .unwrap();
    squad.force_party(&[priest.id, mate.id]);
    let (px, pz) = (f32::from(POST.x), f32::from(POST.z));
    squad.teleport(usize::from(priest.id - HUNTER_FIRST), px + 60.0, pz);
    squad.teleport(usize::from(mate.id - HUNTER_FIRST), px + 80.0, pz);
    squad.set_hp(mate.id, mate.max_hp / 4);
    env.move_player(Position { x: POST.x, ..POST });
    env.queue();
    for _ in 0..120 {
        run(env, squad, now, 1);
        let started = env.queue().iter().any(|p| {
            p[0] == 0x31
                && p.len() >= 10
                && p[1] == 1
                && u16::from_le_bytes([p[6], p[7]]) == priest.id
                && u16::from_le_bytes([p[8], p[9]]) == mate.id
        });
        if started {
            return (priest.id, mate.id);
        }
        squad.set_hp(mate.id, mate.max_hp / 4);
    }
    panic!("the priest never started a cast");
}

fn heal_effects_after(env: &Env, squad: &mut Squad, now: &mut u64, caster: u16) -> (usize, usize) {
    let (mut effects, mut cancels) = (0, 0);
    for _ in 0..40 {
        run(env, squad, now, 1);
        for p in env.queue() {
            if p[0] == 0x31 && p.len() >= 10 && u16::from_le_bytes([p[6], p[7]]) == caster {
                effects += usize::from(p[1] == 3);
                cancels += usize::from(p[1] == 4);
            }
        }
    }
    (effects, cancels)
}

#[test]
fn a_priest_that_dies_mid_cast_heals_nobody() {
    let Some(mut env) = shipped(1) else {
        return;
    };
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let (priest, _) = priest_casting(&mut env, &mut squad, &mut now);
    squad.set_hp(priest, 0);
    let (effects, _) = heal_effects_after(&env, &mut squad, &mut now, priest);
    assert_eq!(effects, 0, "a dead priest's heal never lands");
}

#[test]
fn a_heal_whose_mate_moved_out_of_range_is_cancelled() {
    let Some(mut env) = shipped(1) else {
        return;
    };
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let (priest, mate) = priest_casting(&mut env, &mut squad, &mut now);
    let (_, x, z) = squad.position(usize::from(mate - HUNTER_FIRST));
    squad.teleport(usize::from(mate - HUNTER_FIRST), x + 300.0, z);
    let (effects, cancels) = heal_effects_after(&env, &mut squad, &mut now, priest);
    assert_eq!(effects, 0, "no effect from 30 m away");
    assert!(cancels >= 1, "observers see the cast cancelled");
}

#[test]
fn a_failed_save_is_queued_again_and_the_next_one_writes_everything() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    give_levels(&mut env, 100);
    let mut squad = env.spawn();
    // The write fails (no table), the rows go back into the queue.
    assert_eq!(squad.fail_a_save(&env.config), 4);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    let saved: i64 = env
        .lobby
        .db
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM hunt_bots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(saved, 4, "nothing was lost");
}

#[test]
fn a_saved_row_with_a_bad_face_or_hair_is_skipped() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    give_levels(&mut env, 100);
    let mut squad = env.spawn();
    let names: Vec<String> = squad.probe().into_iter().map(|p| p.name).collect();
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute("UPDATE hunt_bots SET face=9 WHERE name=?1", [&names[0]])
            .unwrap();
        db.execute("UPDATE hunt_bots SET hair=9 WHERE name=?1", [&names[1]])
            .unwrap();
    }
    env.lobby.social.lock().unwrap().hunters.clear();
    let again = env.spawn();
    let back: Vec<String> = again.probe().into_iter().map(|p| p.name).collect();
    assert!(!back.contains(&names[0]) && !back.contains(&names[1]));
    assert!(back.contains(&names[2]) && back.contains(&names[3]));
}

#[test]
fn new_hunters_never_start_at_the_level_cap_or_above_the_moradon_leave_level() {
    let Some(env) = shipped(1) else {
        return;
    };
    // The shipped settings: level cap 60, Moradon is left at 22.
    let (top, leave) = (60, 22);
    for seed in 0..40 {
        let mut squad = hunt_bot::spawn(
            &mut env.lobby.social.lock().unwrap(),
            &env.lobby.db.lock().unwrap(),
            &env.config,
            env.lobby.combat.as_ref().unwrap(),
            &env.creation,
            skills::now_ms(),
            seed,
        )
        .unwrap();
        env.lobby.social.lock().unwrap().hunters.clear();
        squad.wake();
        for p in squad.probe() {
            assert!(p.level < top, "{} starts at {}", p.name, p.level);
            if p.zone == 21 {
                assert!(p.level < leave, "{} starts at {}", p.name, p.level);
            }
        }
    }
}

#[test]
fn a_moradon_hunter_at_the_leave_level_transfers_to_its_homeland() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    give_levels(&mut env, 100);
    let leave = 22;
    let mut squad = env.spawn();
    squad.wake();
    let id = squad.probe()[0].id;
    squad.set_level(id, leave);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 8);
    let plan = squad
        .probe()
        .into_iter()
        .find(|p| p.id == id)
        .map_or("away", |p| p.plan);
    assert!(
        plan == "transfer" || plan == "away" || squad.counters().transfers > 0,
        "plan {plan}"
    );
}

#[test]
fn hunting_party_buffs_stay_in_range_and_wolf_costs_once() {
    let Some(mut env) = shipped(1) else { return };
    let mut squad = env.spawn();
    let all = squad.probe();
    let find = |job| {
        all.iter()
            .find(|b| b.zone == 1 && b.job == job && b.level >= 30)
            .unwrap()
            .id
    };
    let (rogue, priest, mate, far) = (find(2), find(4), find(1), find(3));
    let at = Position {
        zone: 1,
        x: 7000,
        z: 12500,
        y: 0,
    };
    env.move_player(at);
    squad.wait_together(&[rogue, priest, mate, far], at);
    squad.teleport(usize::from(far - HUNTER_FIRST), 7600.0, 12500.0);
    let before = squad.support_state(mate, &env.config);
    let distant = squad.support_state(far, &env.config);
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.support_state(rogue, &env.config).0, 2970);
    run(&env, &mut squad, &mut now, 4);
    assert_eq!(squad.support_state(mate, &env.config).4, 120);
    assert_eq!(squad.support_state(far, &env.config), distant);
    run(&env, &mut squad, &mut now, 55);
    let after = squad.support_state(mate, &env.config);
    assert!(
        after.1 > before.1 && after.2 > before.2 && after.3 > before.3,
        "{before:?} -> {after:?}"
    );
    assert_eq!(squad.support_state(far, &env.config), distant);
    assert!(
        env.lobby.social.lock().unwrap().players[&env.player]
            .s
            .skills
            .buffs
            .is_empty()
    );
}

#[test]
fn only_the_top_hunter_walks_to_its_won_kill() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    env.world.social = Some(env.lobby.social.clone());
    place(&env.world, MONSTER, 0, 1000);
    let mut mob = env.world.inner.lock().unwrap().mobs[&MONSTER].clone();
    let winner = HUNTER_FIRST;
    let other = winner + 1;
    let mut now = skills::now_ms();
    mob.damage_by = HashMap::from([
        (format!("#{winner}"), 100),
        (format!("#{other}"), 20),
        ("test".to_string(), 100),
    ]);
    env.world.drop(&mob, now);
    assert!(env.lobby.social.lock().unwrap().hunter_pickups.is_empty());
    mob.damage_by.remove("test");
    mob.guarded = true;
    env.world.drop(&mob, now);
    assert!(env.lobby.social.lock().unwrap().hunter_pickups.is_empty());
    mob.guarded = false;
    env.world.drop(&mob, now);
    assert_eq!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .hunter_pickups
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [winner]
    );
    let x = f32::from(mob.position.x);
    let z = f32::from(mob.position.z);
    squad.teleport(0, x + 100.0, z);
    squad.wake();
    run(&env, &mut squad, &mut now, 2);
    let (_, after, _) = squad.position(0);
    assert!(after < x + 100.0 && after > x);
    assert!(env.lobby.social.lock().unwrap().hunter_pickups.is_empty());
}

#[test]
fn hunter_tries_another_flank_and_times_out_only_the_same_live_target() {
    let Some(env) = small(1, |_| {}) else { return };
    place(&env.world, MONSTER, 150, 1000);
    let mut squad = env.spawn();
    let view = env.world.hunt_view(&[21]);
    let mob = view.iter().find(|m| m.id == MONSTER).unwrap();
    squad.check_pursuit(&env.config, mob);
}

#[test]
fn the_admin_head_count_scales_every_zone_and_defaults_to_the_full_roster() {
    let Some(env) = shipped(1) else {
        return;
    };
    let total = |config: &Config| config.targets().values().sum::<usize>();
    assert_eq!(env.config.full_count(), 242);
    assert_eq!(
        total(&env.config),
        242,
        "no count set keeps the roster whole"
    );
    env.config.set_wanted(0);
    assert!(env.config.targets().is_empty());
    env.config.set_wanted(10);
    let scaled = env.config.targets();
    assert_eq!(scaled.values().sum::<usize>(), 10);
    assert!(scaled.contains_key(&(1, 1)) && scaled.contains_key(&(2, 2)));
    env.config.set_wanted(1000);
    assert_eq!(env.config.wanted(), 242);
    assert_eq!(total(&env.config), 242);
}

#[test]
fn lowering_the_head_count_parks_hunters_and_raising_it_brings_them_back() {
    let Some(env) = small(1, |_| {}) else {
        return;
    };
    env.config.set_wanted(1);
    let mut squad = env.spawn();
    squad.wake();
    assert_eq!(squad.present(), 1, "the start fills only the head count");
    let mut now = skills::now_ms();
    env.config.set_wanted(3);
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        if squad.present() == 3 {
            break;
        }
    }
    assert_eq!(squad.present(), 3);
    let names: Vec<String> = squad.probe().iter().map(|p| p.name.clone()).collect();
    env.config.set_wanted(0);
    for _ in 0..2000 {
        run(&env, &mut squad, &mut now, 1);
        if squad.present() == 0 {
            break;
        }
    }
    assert_eq!(squad.present(), 0, "every hunter walked out");
    assert!(env.lobby.social.lock().unwrap().hunters.is_empty());
    assert_eq!(squad.bench_len(), 3, "parked hunters are kept, not retired");
    env.config.set_wanted(3);
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        if squad.present() == 3 {
            break;
        }
    }
    assert_eq!(squad.present(), 3);
    let back: std::collections::HashSet<String> =
        squad.probe().iter().map(|p| p.name.clone()).collect();
    assert!(
        names.iter().all(|name| back.contains(name)),
        "the parked hunters returned at once instead of new ones"
    );
}

#[test]
fn hunters_coordinate_pending_buffs_and_release_cancelled_casts() {
    for job in [2, 4] {
        let Some(env) = small(1, |_| {}) else { return };
        env.spawn().check_shared_support(&env.config, job);
    }
}

#[test]
fn hunters_choose_the_smallest_sufficient_heal_and_share_large_deficits() {
    let Some(env) = small(1, |_| {}) else { return };
    env.spawn().check_shared_heals(&env.config);
}

#[test]
fn master_mages_double_a_spell_and_master_priests_heal_the_party() {
    let Some(env) = natural_env(6, 0) else {
        return;
    };
    let mut target = env.world.hunt_view(&[21]).into_iter().next().unwrap();
    (target.hp, target.max_hp) = (50_000, 50_000);
    env.spawn()
        .check_instant_magic(&env.config, &target, 1_000_000);
    let env = natural_env(6, 0).unwrap();
    env.spawn().check_group_heals(&env.config);
}

#[test]
fn a_mage_party_forms_among_more_equal_mages_than_it_has_places() {
    let Some(mut env) = natural_env_with(0, 10, Some(10)) else {
        return;
    };
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    for _ in 0..40 {
        now += 60_000;
        run(&env, &mut squad, &mut now, 24);
    }
    squad.check_mage_party_of_many_equals(&mut env.config, now);
}

// ---- Natural bots --------------------------------------------------------

/// An area that only natural bots use, around the fixture monster, and
/// `seeded` seeded hunters in a second area next to it.
fn natural_env(seeded: usize, natural: usize) -> Option<Env> {
    natural_env_with(seeded, natural, None)
}

/// `natural_env` with a different limit of natural bots per area.
fn natural_env_with(seeded: usize, natural: usize, per_area: Option<usize>) -> Option<Env> {
    let (level, prototype) = {
        let (world, _db) = fixture_act(1)?;
        let view = world.hunt_view(&[21]);
        let m = view.iter().find(|m| m.id == MONSTER)?;
        (m.level, m.prototype)
    };
    let spot = [f32::from(POST.x + 150) / 10.0, f32::from(POST.z) / 10.0];
    let mut env = env_with(1, move |rules| {
        rules.retain(|r| r["kind"] != "area");
        rules.push(serde_json::json!({
            "kind": "area", "name": "Natural", "zone": 21, "nation": 0,
            "x": spot[0], "z": spot[1], "radius": 40.0, "level": [1, 5],
            "hunters": [0, 0], "protos": [prototype], "natural": true
        }));
        if seeded > 0 {
            rules.push(serde_json::json!({
                "kind": "area", "name": "Seeded", "zone": 21, "nation": 1,
                "x": spot[0], "z": spot[1], "radius": 40.0, "level": [level, level],
                "hunters": [seeded, 0], "protos": [prototype]
            }));
        }
        for rule in rules.iter_mut() {
            if rule["kind"] == "route" && rule["zone"] == 21 {
                rule["start"] = serde_json::json!(spot);
                rule["spread_m"] = serde_json::json!(3.0);
            }
            if rule["kind"] == "settings" {
                rule["party_percent"] = serde_json::json!(0);
                rule["hits_to_kill"] = serde_json::json!([2, 2]);
                rule["miss_percent"] = serde_json::json!(0);
                if let Some(n) = per_area {
                    rule["natural_per_area"] = serde_json::json!(n);
                }
            }
        }
    })?;
    env.config.terrain = std::sync::Arc::new(Terrain::empty());
    env.config.thresholds = vec![1_000_000; 100];
    env.config.rewards.insert(prototype, 500);
    env.config.set_natural_wanted(natural);
    Some(env)
}

/// Runs until `count` natural bots are logged in (their login times are random).
fn log_natural_in(env: &Env, squad: &mut Squad, now: &mut u64, count: usize) {
    run(env, squad, now, 24);
    *now += 11 * 60_000;
    run(env, squad, now, 24);
    assert_eq!(squad.natural_ids().len(), count, "natural bots logged in");
}

#[test]
fn natural_bots_start_at_level_one_with_only_the_starter_kit_and_keep_their_state() {
    let Some(env) = natural_env(0, 3) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    let kit = env.starters.kit(102).unwrap();
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(hub.hunters.len(), 3, "no seeded hunter is made");
    for id in squad.natural_ids() {
        assert!((crate::bots::NATURAL_FIRST..=9999).contains(&id));
        let nat = squad.natural_data(id);
        assert_eq!((squad.level_of(id), squad.xp_of(id)), (1, 0));
        assert_eq!(nat.coins, crate::starter::STARTER_COINS);
        assert!(nat.bag.iter().all(|i| i.id == 0), "an empty bag");
        let worn: Vec<u32> = nat.equip.iter().map(|i| i.id).filter(|&i| i != 0).collect();
        assert!(!worn.is_empty() && worn.len() <= 2);
        for id in &worn {
            assert!(
                [110110000, 120150000, 180110000, 190250000, 170150000]
                    .iter()
                    .any(|base| id / 1000 == base / 1000),
                "{id} is a starter item"
            );
        }
        let session = &hub.hunters[&id].session;
        assert!(crate::bots::name_reserved(&session.character.name));
        assert_eq!(session.coins, crate::starter::STARTER_COINS);
    }
    assert!(!kit.is_empty());
    drop(hub);
    // Everything survives a save and a load (the bots are real characters).
    let db = env.lobby.db.lock().unwrap();
    crate::hunt_bot::initialize_roster(&db).unwrap();
    let mut rows = squad.natural_idents(&env.config);
    rows[0].nat.as_mut().unwrap().coins = 1234;
    hunt_bot::save_for_test(&db, &rows).unwrap();
    let back = hunt_bot::load_for_test(&db, &env.config, &env.creation);
    assert_eq!(back.len(), 3);
    for row in &rows {
        let loaded = back.iter().find(|b| b.name == row.name).expect("saved");
        assert_eq!(
            (
                loaded.level,
                loaded.xp,
                loaded.nation,
                loaded.job,
                &loaded.spec
            ),
            (row.level, row.xp, row.nation, row.job, &row.spec)
        );
        let (a, b) = (row.nat.as_ref().unwrap(), loaded.nat.as_ref().unwrap());
        assert_eq!((a.coins, a.day, a.budget_ms), (b.coins, b.day, b.budget_ms));
        for slot in 0..14 {
            assert_eq!(a.equip[slot].id, b.equip[slot].id);
        }
    }
    // The characters are not in the account tables a player's save uses.
    let accounts: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='natural_bots'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(accounts, 1);
}

#[test]
fn natural_bots_earn_experience_by_the_player_rules_from_kills() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    // A big level table: one kill never makes a level.
    env.config.thresholds = vec![u64::MAX / 4; 100];
    let (proto, mob_level) = {
        let view = env.world.hunt_view(&[21]);
        let m = view.iter().find(|m| m.id == MONSTER).unwrap();
        (m.prototype, m.level)
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 11, 0);
    run(&env, &mut squad, &mut now, 2);
    let expected = {
        let credit = crate::monsters::ExperienceCredit {
            party: None,
            prototype: proto,
            level: mob_level,
            position: crate::movement::Position::default(),
            damage: 1,
            total_damage: 1,
            npc: false,
        };
        u64::from(crate::quest_rewards::amounts(&credit, 11, 500, 0).0)
    };
    assert!(expected > 0);
    // Fairness first: a weak swing (the attack of a starter kit) is no
    // one-hit kill, whatever the monster's health.
    place(&env.world, MONSTER, 0, 3_000);
    let swing = |attack: u16| BotStrike {
        bot: id,
        power: Some(crate::monsters::Power {
            elemental: [0; 4],
            attack,
            accuracy: f32::INFINITY,
            percent: 100,
            arrows: 0,
            extra: 0,
            hit: None,
            magic: None,
        }),
        ..strike(0)
    };
    let hit = env.world.bot_strikes(&[swing(30)], now)[0].clone();
    assert!(!hit.refused && !hit.dead && hit.damage < 100, "{hit:?}");
    // A killing blow queues the credit; the squad pays the player formula.
    place(&env.world, MONSTER, 0, 60);
    let kill = env.world.bot_strikes(&[swing(u16::MAX)], now)[0].clone();
    assert!(kill.dead, "{kill:?}");
    run(&env, &mut squad, &mut now, 2);
    let xp = squad.xp_of(id);
    assert!(xp > 0, "a kill pays experience");
    assert_eq!(xp, expected, "a kill pays the player formula");
    // No player credit and no hunter credit leaked to the player queues.
    assert!(env.world.take_experience(&format!("#{id}")).is_empty());
    // The same kill pays a seeded hunter nothing from this path: the queue is
    // only ever filled for natural bot ids.
    assert!(env.world.take_natural().0.is_empty());
}

#[test]
fn natural_loot_and_coins_enter_the_bag_and_are_refitted() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: None,
    };
    let coins = squad.natural_data(id).coins;
    squad.deliver(
        &env.config,
        &deps,
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: id,
            items: vec![(crate::loot::GOLD, 500), (389010000, 7)],
        }],
    );
    let nat = squad.natural_data(id);
    assert_eq!(nat.coins, coins + 500);
    assert!(
        nat.bag.iter().any(|i| i.id == 389010000 && i.count == 7)
            || nat.bag.iter().all(|i| i.id == 0),
        "a known item stacks, an unknown one is dropped"
    );
    // A seeded id or an unknown bot takes nothing.
    squad.deliver(
        &env.config,
        &deps,
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: crate::bots::HUNTER_FIRST,
            items: vec![(crate::loot::GOLD, 500)],
        }],
    );
}

#[test]
fn natural_items_are_worn_sold_and_stacked_by_the_player_rules() {
    let Some(env) = natural_env(0, 0) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let character = crate::characters::Character {
        slot: 0,
        name: "NaturalTest".into(),
        race: 1,
        class: 101,
        face: 0,
        hair: 0,
        stats: [90, 90, 90, 90, 90],
    };
    let item = |id: u32| crate::starter::Item {
        flag: 0,
        id,
        durability: 4000,
        count: 1,
    };
    // A better weapon of the same kind replaces the worn one; the old one
    // goes to the bag. (Whether the second variant exists and fits decides.)
    let mut nat = hunt_bot::NatData::default();
    nat.equip[6] = item(110110001);
    nat.bag[3] = item(110110002);
    let changed = nat.wear(catalog, &character, 70);
    if changed {
        assert_eq!(nat.equip[6].id, 110110002);
        assert_eq!(nat.bag[3].id, 110110001, "the old weapon stays in the bag");
    } else {
        assert_eq!(nat.equip[6].id, 110110001);
    }
    // A bag item of another kind of weapon never replaces the worn one.
    let mut other = hunt_bot::NatData::default();
    other.equip[6] = item(110110001);
    other.bag[0] = item(180110001);
    other.wear(catalog, &character, 70);
    assert_eq!(other.equip[6].id, 110110001);
    // An empty slot takes what fits (the left hand only a shield).
    let mut bare = hunt_bot::NatData::default();
    bare.bag[0] = item(110110001);
    if catalog.eligible(110110001, &character, 70).is_ok() {
        bare.wear(catalog, &character, 70);
        assert_ne!(
            bare.equip[8].id, 110110001,
            "a sword is never put in the left hand"
        );
    }
    // Selling pays something and empties the slot.
    let mut seller = hunt_bot::NatData::default();
    seller.bag[0] = item(110110002);
    let before = seller.coins;
    seller.sell(catalog, &character, 1);
    assert!(
        seller.bag[0].id == 0 || seller.coins == before,
        "sold or kept for later"
    );
    // A full bag refuses more and says so.
    let mut full = hunt_bot::NatData::default();
    for (index, slot) in full.bag.iter_mut().enumerate() {
        *slot = item(110110001 + index as u32 % 2);
    }
    let (bagged, was_full) = full.take(catalog, (0, u32::MAX), &[(110110001, 1)], 100);
    assert!(!bagged && was_full);
    // Coins follow the server's Noah rate.
    let mut rich = hunt_bot::NatData::default();
    rich.take(catalog, (0, u32::MAX), &[(crate::loot::GOLD, 100)], 200);
    assert_eq!(rich.coins, 200);
}

#[test]
fn natural_play_time_is_a_daily_budget_that_resets_at_the_bots_own_midnight() {
    let day = hunt_bot::DAY_MS;
    let [lo, hi] = hunt_bot::BUDGET_HOURS;
    for seed in 0..50 {
        let (own, budget) = hunt_bot::budget_for_day(3 * day + 5, seed);
        assert_eq!(own, 3);
        assert!(
            (lo * 3_600_000..=hi * 3_600_000).contains(&budget),
            "{budget}"
        );
    }
    // About 16 hours of play a day, leaving room for the rest.
    assert_eq!((lo + hi) / 2, 16);
    let mut nat = hunt_bot::NatData::default();
    let now = 5 * day + 10 * 3_600_000;
    assert!(nat.start_day(now, 1), "the first day starts a budget");
    assert!(!nat.start_day(now + 3_600_000, 2), "the same day keeps it");
    assert!(nat.time_left() >= lo * 3_600_000 - 1);
    assert!(nat.start_day(now + day, 3), "midnight starts a new one");
    // A budget from the old 10 to 12 hours is raised the same day, the hours
    // played kept (and a UTC day number of the old rows counts as today).
    nat.budget_ms = 11 * 3_600_000;
    nat.played_ms = 6 * 3_600_000;
    nat.offset = day / 4;
    nat.day = (now + day) / day;
    assert!(!nat.start_day(now + day + 60_000, 4), "the same day");
    assert!(nat.budget_ms >= lo * 3_600_000);
    assert_eq!(nat.played_ms, 6 * 3_600_000);
    assert_eq!(nat.day, (now + day + 60_000 + day / 4) / day);
}

#[test]
fn every_bot_has_its_own_stable_day_spread_over_the_24_hours() {
    let day = hunt_bot::DAY_MS;
    assert_eq!(hunt_bot::day_offset("Alpha"), hunt_bot::day_offset("alpha"));
    // Fixed hash (not Rust's randomized one): the same in every run.
    assert_eq!(hunt_bot::day_offset("Alpha"), hunt_bot::day_offset("Alpha"));
    assert_ne!(hunt_bot::day_offset("Alpha"), hunt_bot::day_offset("Bravo"));
    let names: Vec<String> = (0..4_800).map(|i| format!("Bot{i}x")).collect();
    let mut hours = [0usize; 24];
    for name in &names {
        let off = hunt_bot::day_offset(name);
        assert!(off < day);
        hours[(off * 24 / day) as usize] += 1;
    }
    for (hour, count) in hours.iter().enumerate() {
        assert!((140..=260).contains(count), "hour {hour}: {count} of 200");
    }
    // The day boundary differs between names: at one instant the day numbers
    // of many bots are not all equal.
    let now = 7 * day + 12 * 3_600_000;
    let days: std::collections::HashSet<u64> = names
        .iter()
        .map(|n| (now + hunt_bot::day_offset(n)) / day)
        .collect();
    assert_eq!(days.len(), 2, "some bots are a day ahead");
    // A bot's own next day starts within 24 h and at its own boundary.
    let mut nat = hunt_bot::NatData {
        offset: hunt_bot::day_offset("Alpha"),
        ..Default::default()
    };
    nat.start_day(now, 1);
    assert_eq!(nat.day, (now + nat.offset) / day);
}

#[test]
fn the_stall_cap_leaves_the_grinders_their_ids() {
    for wanted in [0usize, 1, 500, 1_000, 3_000] {
        let cap = hunt_bot::rest_cap(wanted);
        assert!(wanted + cap <= crate::bots::NATURAL_MAX, "{wanted} {cap}");
    }
    assert_eq!(hunt_bot::rest_cap(3_000), 700);
    // Never more stalls than that in Moradon, however few play.
    assert_eq!(hunt_bot::rest_cap(800), 700);
    // The admin count never exceeds 3,000 whatever the id capacity is.
    assert_eq!(crate::bots::NATURAL_WANTED_MAX, 3_000);
}

#[test]
fn a_natural_bot_that_spent_its_budget_logs_out_and_comes_back_the_next_day() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.natural_names()[0].clone();
    // (Its own day may end within minutes at this hour: then it is the next.)
    let left = hunt_bot::DAY_MS - (now + hunt_bot::day_offset(&name)) % hunt_bot::DAY_MS;
    if left < 2 * 3_600_000 {
        now += left + 60_000;
    }
    squad.natural_same_day_for_test(id, now);
    squad.natural_spend_budget(id);
    squad.clock(now, 1_000);
    // It walks to an exit first; a long walk takes more than one batch.
    // (A new level-1 account may take its id in the same batch: follow the
    // name, not the id.)
    let online = |squad: &Squad| {
        squad.natural_names().contains(&name) && !squad.benched().iter().any(|i| i.name == name)
    };
    for _ in 0..20 {
        run(&env, &mut squad, &mut now, 40);
        if !online(&squad) {
            break;
        }
    }
    assert!(
        !online(&squad),
        "the bot logged out: {}",
        squad.state_dump(&env.config, &env.world, id)
    );
    // (Its place is taken by a new level-1 account: Moradon is short.)
    let ident = squad
        .benched()
        .iter()
        .find(|i| i.name == name)
        .expect("it waits on the bench")
        .clone();
    // Its own next day plus up to 30 minutes.
    let offset = hunt_bot::day_offset(&name);
    let own = ((now + offset) / 86_400_000 + 1) * 86_400_000 - offset;
    assert!(ident.next_login >= own, "not before its next day");
    assert!(
        ident.next_login <= own + hunt_bot::NEXT_DAY_JITTER_MINUTES * 60_000,
        "{} {own}",
        ident.next_login
    );
    assert!(
        !env.lobby
            .social
            .lock()
            .unwrap()
            .hunters
            .values()
            .any(|h| h.session.character.name == name),
        "it left the world"
    );
    // It is still a character: it comes back when the day has changed. (Whoever
    // took its place may still play, or another be quicker: they stop.)
    now = ident.next_login + 1;
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 6);
        if online(&squad) {
            break;
        }
        for id in squad.natural_ids() {
            squad.natural_same_day_for_test(id, now);
            squad.natural_spend_budget(id);
        }
    }
    // (The level-1 account that took its place may be on its way out: its
    // own session can end by the time this one returns.)
    let playing: Vec<u16> = squad
        .natural_ids()
        .into_iter()
        .filter(|&i| !matches!(squad.plan_of(i), "logout" | "stall"))
        .collect();
    assert_eq!(playing.len(), 1, "one place to fill");
    let again = squad
        .natural_idents(&env.config)
        .into_iter()
        .find(|i| i.name == name)
        .unwrap();
    let fresh = again.nat.unwrap();
    assert!(
        fresh.played_ms < 60_000,
        "with a fresh budget: {} of {} ms on day {}, {name} at {now}, playing {:?}, benched {}",
        fresh.played_ms,
        fresh.budget_ms,
        fresh.day,
        squad.natural_names(),
        squad.benched().iter().any(|i| i.name == name)
    );
    assert_eq!(fresh.day, (now + hunt_bot::day_offset(&name)) / 86_400_000);
}

#[test]
fn lowering_the_natural_count_stops_logins_and_never_deletes_a_character() {
    let Some(env) = natural_env(0, 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    env.config.set_natural_wanted(1);
    run(&env, &mut squad, &mut now, 40);
    assert_eq!(squad.natural_ids().len(), 1, "one bot leaves");
    assert_eq!(
        squad.natural_names().len(),
        2,
        "both characters still exist"
    );
    now += 3 * 3_600_000;
    run(&env, &mut squad, &mut now, 10);
    assert_eq!(squad.natural_names().len(), 2);
    env.config.set_natural_wanted(0);
    // Every bot walks to an exit first; one already walking off to log out
    // (its day may have ended at midnight) finishes that walk.
    for _ in 0..20 {
        run(&env, &mut squad, &mut now, 40);
        if squad.natural_ids().is_empty() {
            break;
        }
    }
    assert!(squad.natural_ids().is_empty());
    assert_eq!(squad.natural_names().len(), 2);
}

#[test]
fn the_three_bot_populations_do_not_disturb_each_other() {
    let Some(env) = natural_env(3, 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let seeded: Vec<u16> = squad
        .probe()
        .iter()
        .map(|p| p.id)
        .filter(|&id| id < crate::bots::NATURAL_FIRST)
        .collect();
    assert_eq!(seeded.len(), 3, "the seeded hunters keep their own count");
    assert!(
        seeded
            .iter()
            .all(|&id| (HUNTER_FIRST..crate::bots::NATURAL_FIRST).contains(&id))
    );
    // Natural bots never use the seeded area and seeded hunters never use the
    // natural-only one.
    for p in squad.probe() {
        let area = &env.config.areas[squad.area_of(p.id)];
        assert_eq!(area.natural, p.id >= crate::bots::NATURAL_FIRST, "{p:?}");
    }
    env.config.set_natural_wanted(0);
    run(&env, &mut squad, &mut now, 40);
    let after: Vec<u16> = squad
        .probe()
        .iter()
        .map(|p| p.id)
        .filter(|&id| id < crate::bots::NATURAL_FIRST)
        .collect();
    assert_eq!(
        after, seeded,
        "removing natural bots leaves the seeded ones"
    );
}

#[test]
fn a_natural_death_costs_experience_and_can_lower_the_level() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    // Level 1 loses nothing (the rule starts at level 6).
    squad.natural_dies(&env.config, id);
    assert_eq!((squad.level_of(id), squad.xp_of(id)), (1, 0));
    squad.natural_set_progress(id, 10, 10);
    let lost = u64::from(crate::death::amount(
        10,
        env.config.thresholds[10] as u32,
        21,
        squad.probe().iter().find(|p| p.id == id).unwrap().nation,
        crate::death::Killer::Monster { patrol: false },
    ));
    squad.natural_dies(&env.config, id);
    if lost == 0 {
        assert_eq!((squad.level_of(id), squad.xp_of(id)), (10, 10));
    } else {
        let owed = lost - 10;
        assert_eq!(
            squad.level_of(id),
            9,
            "the level drops when the experience runs out"
        );
        assert_eq!(squad.xp_of(id), env.config.thresholds[9] - owed);
    }
}

#[test]
fn natural_bots_go_where_their_level_belongs() {
    let Some(env) = shipped(1) else {
        return;
    };
    let config = &env.config;
    for nation in [1u8, 2] {
        assert_eq!(config.best_zone_for(nation, 1, 0), Some(21));
        assert_eq!(
            config.best_zone_for(nation, 40, 0),
            Some(nation),
            "the homeland from level 25"
        );
        // Every Eslant spot is party-only (owner bands): the plain level rule
        // for a lone bot never names Eslant; parties go there as a group.
        let eslant = 10 + nation;
        for level in 1..=80 {
            assert_ne!(config.best_zone_for(nation, level, 0), Some(eslant));
        }
        // Spots whose band starts at 40 or later need a party of four (migration 066)
        // and the top ones six: above the lone bands the zone choice names none.
        assert_eq!(config.best_zone_for(nation, 45, 0), Some(nation));
        assert_eq!(config.best_zone_for(nation, 64, 0), None);
        assert_eq!(config.best_zone_for(nation, 80, 0), None);
        assert!(config.party_only_band(nation, 80));
    }
}

/// Natural-only spots (migration 064).
const NATURAL_AREAS: usize = 226;

#[test]
fn natural_only_areas_are_never_used_by_seeded_hunters_and_are_reachable() {
    let Some(env) = shipped(1) else {
        return;
    };
    let squad = env.spawn();
    let naturals: Vec<usize> = env
        .config
        .areas
        .iter()
        .enumerate()
        .filter(|(_, a)| a.natural)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(naturals.len(), NATURAL_AREAS);
    for p in squad.probe() {
        assert!(
            !naturals.contains(&squad.area_of(p.id)),
            "{p:?} hunts in a natural-only area"
        );
    }
    let mut cut_off = Vec::new();
    for &index in &naturals {
        let area = &env.config.areas[index];
        assert_eq!(area.hunters, [0, 0]);
        if !env.config.terrain.has_zone(area.zone) {
            continue;
        }
        for nation in [1u8, 2] {
            if area.open(nation, true)
                && let Err(why) = env.config.reachable(index, nation)
            {
                cut_off.push(format!("{} (nation {nation}): {why}", area.name));
            }
        }
    }
    assert!(cut_off.is_empty(), "not reachable: {cut_off:#?}");
}

#[test]
fn op_bots_sets_the_three_populations_apart_and_shows_all_of_them() {
    let Some(env) = natural_env(2, 0) else {
        return;
    };
    let Env {
        mut lobby,
        config,
        session,
        ..
    } = env;
    lobby.hunt_bots = Some(config);
    let admin = session;
    // Without the starter catalog nothing is promised or saved.
    let missing = String::from_utf8(crate::operator_chat::bot_counts(
        &lobby,
        &admin,
        b"natural 3",
    ))
    .unwrap();
    assert!(missing.contains("starter item catalog"), "{missing}");
    assert_eq!(
        crate::bots::load_count(&lobby.db.lock().unwrap(), crate::bots::Kind::Natural).unwrap(),
        0
    );
    lobby.starters = Some(crate::starter::Catalog::fixture());
    let ask = |args: &[u8]| {
        String::from_utf8(crate::operator_chat::bot_counts(&lobby, &admin, args)).unwrap()
    };
    let shown = ask(b"");
    assert!(
        shown.contains("natural 0 online, set 0 of 3000") && shown.contains("hunter 0 online, set"),
        "{shown}"
    );
    let reply = ask(b"natural 7");
    assert!(reply.starts_with("Natural bots set to 7"), "{reply}");
    let db = lobby.db.lock().unwrap();
    let count = |kind| crate::bots::load_count(&db, kind).unwrap();
    assert_eq!(count(crate::bots::Kind::Natural), 7);
    assert_eq!(count(crate::bots::Kind::Hunter), 0);
    assert_eq!(count(crate::bots::Kind::Merchant), 0);
    drop(db);
    let config = lobby.hunt_bots.as_ref().unwrap();
    assert_eq!(config.natural_wanted(), 7);
    let seeded = config.wanted();
    assert!(ask(b"players 100000").starts_with("Natural bots set to 3000"));
    assert_eq!(lobby.hunt_bots.as_ref().unwrap().natural_wanted(), 3_000);
    assert_eq!(
        lobby.hunt_bots.as_ref().unwrap().wanted(),
        seeded,
        "the seeded count is untouched"
    );
    assert!(ask(b"hunter 1").starts_with("Hunting bots set to 1"));
    assert_eq!(lobby.hunt_bots.as_ref().unwrap().natural_wanted(), 3_000);
    assert!(ask(b"natural 0").starts_with("Natural bots set to 0"));
    assert_eq!(lobby.hunt_bots.as_ref().unwrap().wanted(), 1);
    assert!(!lobby.hunt_bots.as_ref().unwrap().take_natural_reset());
    assert!(ask(b"natural reset").starts_with("Natural bot reset requested"));
    assert!(lobby.hunt_bots.as_ref().unwrap().take_natural_reset());
    assert!(
        !lobby.hunt_bots.as_ref().unwrap().take_natural_reset(),
        "the request is taken once"
    );
    assert!(
        ask(b"mode natural").starts_with("Use op bots"),
        "there is no mode command"
    );
}

fn natural_deps<'a>(env: &'a Env) -> hunt_bot::Deps<'a> {
    hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: None,
    }
}

/// Moves the test player to a zone without monsters, so nobody watches the
/// natural bots in zone 21.
fn look_away(env: &mut Env) {
    env.move_player(Position {
        zone: 1,
        x: 4000,
        z: 16000,
        y: 0,
    });
}

/// Widens the level band of the natural test area to the bots' test levels,
/// or the bots would leave it (and be interrupted) every tick.
fn widen_area(env: &mut Env) {
    for area in env.config.areas.iter_mut().filter(|a| a.natural) {
        area.level = [1, 20];
    }
}

/// The health of a fixture monster as the hunters see it (`None`: not huntable).
fn mob_hp(env: &Env, id: u16) -> Option<u32> {
    env.world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == id)
        .map(|m| m.hp)
}

#[test]
fn a_natural_bot_in_a_zone_without_a_player_fights_the_real_monsters() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    env.config.thresholds = vec![u64::MAX / 4; 100];
    widen_area(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    // The fixture monster is level 10: level 1 may not attack it (five below
    // to four above), level 11 may.
    squad.natural_set_progress(ids[0], 1, 0);
    squad.natural_set_progress(ids[1], 11, 0);
    // Alone: a party hunts at its weakest member's level (a lone-priest party can
    // form depending on the jobs the reserved names give).
    for &id in &ids {
        squad.leave_for_test(id, now);
    }
    look_away(&mut env);
    place(&env.world, MONSTER, 150, 3_000);
    let (mut lowest, mut stepped) = (3_000, 0);
    for _ in 0..1_200 {
        now += 500;
        env.world.tick(now);
        stepped = stepped.max(env.step(&mut squad, now).active);
        lowest = lowest.min(mob_hp(&env, MONSTER).unwrap_or(0));
    }
    assert_eq!(
        stepped, 2,
        "both natural bots are simulated with nobody near"
    );
    assert!(
        lowest < 3_000,
        "the monster really lost health (lowest {lowest})"
    );
    assert_eq!(
        squad.xp_of(ids[0]),
        0,
        "no monster the bot may attack, no kills"
    );
    assert!(
        squad.xp_of(ids[1]) > 0,
        "a level 11 bot kills the level 10 monsters through the normal queue: {}",
        squad.state_dump(&env.config, &env.world, ids[1])
    );
}

#[test]
fn a_seeded_hunter_in_a_zone_without_a_player_still_drifts() {
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    env.move_player(Position {
        zone: 1,
        x: 4000,
        z: 16000,
        y: 0,
    });
    let mut now = skills::now_ms();
    for _ in 0..8 {
        now += 500;
        env.world.tick(now);
        assert_eq!(env.step(&mut squad, now).active, 0, "no World call");
    }
    assert_eq!(env.world.observed_bots(), 0);
}

#[test]
fn an_unwatched_party_kills_together_and_splits_experience_and_coins() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    env.config.thresholds = vec![u64::MAX / 4; 100];
    widen_area(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    for &id in &ids {
        squad.natural_set_progress(id, 11, 0);
    }
    squad.natural_party(&ids, now + 3_600_000);
    look_away(&mut env);
    let deps = natural_deps(&env);
    // The party gathers with nobody watching, then kills at its spot: a kill by
    // one member is paid to both through the normal queue.
    run(&env, &mut squad, &mut now, 60);
    place(&env.world, MONSTER, 150, 60);
    // The elements of its weapon join each hit, as they do for a player.
    let shoot = |elemental, arrows| {
        let strike = BotStrike {
            bot: ids[0],
            power: Some(crate::monsters::Power {
                attack: 1,
                elemental,
                accuracy: f32::INFINITY,
                percent: 1,
                arrows,
                extra: 0,
                hit: None,
                magic: None,
            }),
            from: Position {
                x: POST.x + 150,
                ..POST
            },
            ..strike(0)
        };
        env.world.bot_strikes(&[strike], now)[0].damage
    };
    let hit = |elemental| shoot(elemental, 0);
    assert_eq!(hit([0; 4]), 1);
    let burning = hit([0, 0, 0, 20]);
    assert!((10..=20).contains(&burning), "{burning}");
    // A melee skill that misses keeps its flat damage, one that never fails
    // lands without the accuracy for it.
    let skill = |rate| {
        let strike = BotStrike {
            bot: ids[0],
            power: Some(crate::monsters::Power {
                attack: 0,
                elemental: [0; 4],
                accuracy: 0.0,
                percent: 100,
                arrows: 0,
                extra: 3,
                hit: Some(crate::monsters::SkillHit {
                    rate,
                    relative: false,
                }),
                magic: None,
            }),
            from: Position {
                x: POST.x + 150,
                ..POST
            },
            ..strike(0)
        };
        env.world.bot_strikes(&[strike], now)[0].damage
    };
    assert_eq!((skill(0), skill(100)), (3, 3));
    // Every arrow of a volley carries them.
    assert_eq!(shoot([0, 0, 0, 20], 3), burning * 3);
    let kill = env.world.bot_strikes(
        &[BotStrike {
            bot: ids[0],
            power: Some(crate::monsters::Power {
                attack: u16::MAX,
                elemental: [0; 4],
                accuracy: f32::INFINITY,
                percent: 100,
                arrows: 0,
                extra: 0,
                hit: None,
                magic: None,
            }),
            from: Position {
                x: POST.x + 150,
                ..POST
            },
            ..strike(0)
        }],
        now,
    )[0]
    .clone();
    assert!(kill.dead, "{kill:?}");
    let before = (squad.xp_of(ids[0]), squad.xp_of(ids[1]));
    run(&env, &mut squad, &mut now, 2);
    let (a, b) = (
        squad.xp_of(ids[0]) - before.0,
        squad.xp_of(ids[1]) - before.1,
    );
    assert!(a > 0 && b > 0, "both members share the kill: {a} {b}");
    if squad.level_of(ids[0]) == 11 && squad.level_of(ids[1]) == 11 {
        assert_eq!(a, b, "equal levels share equally");
    }
    // Coins of a kill are split by level between the members.
    let before = (squad.coins_of(ids[0]), squad.coins_of(ids[1]));
    squad.deliver(
        &env.config,
        &deps,
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: ids[0],
            items: vec![(crate::loot::GOLD, 1000)],
        }],
    );
    let (l0, l1) = (
        u32::from(squad.level_of(ids[0])),
        u32::from(squad.level_of(ids[1])),
    );
    assert_eq!(squad.coins_of(ids[0]) - before.0, 1000 * l0 / (l0 + l1));
    assert_eq!(squad.coins_of(ids[1]) - before.1, 1000 * l1 / (l0 + l1));
}

#[test]
fn a_natural_bot_sells_only_in_a_town_and_walks_there_when_its_bag_fills() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let item = |n: u32| crate::starter::Item {
        flag: 0,
        id: 120150001 + n,
        durability: 100,
        count: 1,
    };
    let coins = squad.natural_data(id).coins;
    // A bag that is not crowded is never sold out in the field.
    squad.natural_edit(id, |nat| {
        for (slot, entry) in nat.bag.iter_mut().enumerate().take(10) {
            *entry = item(slot as u32 % 3);
        }
    });
    let mut visited = false;
    for _ in 0..80 {
        run(&env, &mut squad, &mut now, 1);
        visited |= squad.plan_of(id) == "visit";
    }
    assert!(!visited, "no town trip for a bag with room");
    assert_eq!(squad.natural_data(id).coins, coins, "nothing sold");
    // A crowded one sends it to a town, where the NPC pays for the items.
    squad.natural_edit(id, |nat| {
        for (slot, entry) in nat.bag.iter_mut().enumerate().take(26) {
            *entry = item(slot as u32 % 3);
        }
    });
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        if squad.natural_data(id).coins > coins {
            break;
        }
    }
    assert!(squad.natural_data(id).coins > coins, "the town NPC paid");
}

#[test]
fn a_logged_out_natural_bot_leaves_no_damage_for_the_next_character_of_its_id() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    place(&env.world, MONSTER, 0, 5_000);
    {
        let mut inner = env.world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.damage_by.insert(format!("#{id}"), 100);
        mob.damage_by
            .insert(format!("#{}", crate::bots::HUNTER_FIRST), 50);
    }
    squad.natural_spend_budget(id);
    squad.clock(now, 1_000);
    run(&env, &mut squad, &mut now, 40);
    assert!(squad.natural_ids().is_empty());
    let inner = env.world.inner.lock().unwrap();
    let damage = &inner.mobs[&MONSTER].damage_by;
    assert!(!damage.contains_key(&format!("#{id}")), "{damage:?}");
    assert!(
        damage.contains_key(&format!("#{}", crate::bots::HUNTER_FIRST)),
        "other hunters keep theirs"
    );
    drop(inner);
    assert!(env.world.take_natural().0.is_empty());
}

#[test]
fn a_rogue_shoots_only_with_a_bow_worn() {
    let Some(env) = natural_env(0, 0) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let dagger = hunt_bot::NatData::default();
    assert_eq!(
        hunt_bot::fighting_build(catalog, &dagger, 2, "archer"),
        "assassin"
    );
    assert_eq!(
        hunt_bot::fighting_build(catalog, &dagger, 2, "assassin"),
        "assassin"
    );
    assert_eq!(
        hunt_bot::fighting_build(catalog, &dagger, 4, "smite"),
        "smite"
    );
}

/// Every level of both nations has a hunting area to log in at and real
/// monsters in it: a lone spot of the owner's bands up to level 70, from 71 a
/// party-only band (a lone bot there takes the highest band below, and the
/// party rules look for a party for it).
#[test]
fn no_natural_level_is_without_a_suited_area_and_monsters() {
    let Some(env) = shipped(1) else {
        return;
    };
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
    let config = &env.config;
    let holds = |a: &hunt_bot::Area, zone: u8| {
        rows.iter().any(|row| {
            let x = (number(row, "x0") + number(row, "x1")) as f64 / 20.0;
            let z = (number(row, "z0") + number(row, "z1")) as f64 / 20.0;
            number(row, "zone") == i64::from(zone)
                && number(row, "monster") == 1
                && number(row, "kind") == 0
                && number(row, "regen_type") == 0
                && number(row, "respawn_ms") <= 120_000
                && a.protos.contains(&(number(row, "prototype") as u16))
                && (x - f64::from(a.x)).hypot(z - f64::from(a.z)) <= f64::from(a.radius)
        })
    };
    let mut gaps = Vec::new();
    let mut lone_gaps = Vec::new();
    for nation in [1u8, 2] {
        for level in 1..=80u8 {
            let suited: Vec<&hunt_bot::Area> = config
                .areas
                .iter()
                .filter(|a| {
                    a.open(nation, true)
                        && a.min_party <= 1
                        && level >= a.level[0]
                        && level <= a.level[1]
                        && [nation, 21].contains(&a.zone)
                })
                .collect();
            if suited.is_empty() {
                lone_gaps.push((nation, level));
                assert!(
                    config.party_only_band(nation, level),
                    "nation {nation} level {level} has neither a lone nor a party spot"
                );
                continue;
            }
            if !suited.iter().any(|a| holds(a, a.zone)) {
                gaps.push((nation, level));
            }
            let zone = config
                .best_zone_for(nation, level, 0)
                .unwrap_or_else(|| panic!("nation {nation} level {level} has no zone"));
            assert_eq!(config.login_zone_for(nation, level, 0), Some(zone));
        }
    }
    assert!(
        gaps.is_empty(),
        "levels without a monster to hunt: {gaps:?}"
    );
    // Lone bots have no spot only from level 46 up (the El Morad bands end there;
    // Luferson's at 55): above it a party of four (six from 71) hunts.
    assert!(
        lone_gaps.iter().all(|&(_, level)| level >= 46),
        "{lone_gaps:?}"
    );
    // And the fallback: even a level no band covers logs in somewhere.
    let squad = env.spawn();
    let occ = vec![0; config.areas.len()];
    for nation in [1u8, 2] {
        for level in 1..=80u8 {
            let zone = config.login_zone_for(nation, level, 0).unwrap();
            assert!(config.closest_area_for(zone, nation, level, &occ).is_some());
        }
    }
    drop(squad);
}

#[test]
fn a_natural_spell_is_rolled_by_the_player_magic_formula_not_attack_against_defence() {
    let Some((world, _db)) = fixture() else {
        return;
    };
    place(&world, MONSTER, 0, 100_000);
    let now = skills::now_ms();
    let spell = |first: u16, attack: u16, raw: bool| BotStrike {
        bot: crate::bots::NATURAL_FIRST,
        power: Some(crate::monsters::Power {
            elemental: [0; 4],
            attack,
            accuracy: f32::INFINITY,
            percent: 100,
            arrows: 0,
            extra: 0,
            hit: None,
            magic: Some(crate::monsters::MagicDamage {
                element: 1,
                first,
                over_time: 0,
                duration: 0,
                charisma: 100,
                bonus: 0,
                raw_over_time: false,
                raw_first: raw,
            }),
        }),
        ..strike(0)
    };
    // 100 table damage with charisma 100: about 49 scaled, 0.85 to 1.15 of
    // it plus the charisma bonus, whatever the caster's attack stat is.
    let mut seen = Vec::new();
    for _ in 0..30 {
        let outcome = world.bot_strikes(&[spell(100, 1, false)], now)[0].clone();
        assert!(!outcome.refused);
        seen.push(outcome.damage);
    }
    assert!(seen.iter().all(|&d| (30..=100).contains(&d)), "{seen:?}");
    let strong = world.bot_strikes(&[spell(100, u16::MAX, false)], now)[0].damage;
    assert!(
        (30..=100).contains(&strong),
        "attack stat is not used: {strong}"
    );
    // A raw table amount is not scaled.
    assert_eq!(world.bot_strikes(&[spell(77, 1, true)], now)[0].damage, 77);
}

#[test]
fn only_natural_rows_are_written_on_the_fast_cadence_and_items_only_when_changed() {
    let Some(env) = natural_env(2, 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let natural = squad.dirty_names(&env.config, true);
    assert!(natural.len() == 2, "{natural:?}");
    // Nothing is dirty after a write; seeded rows are written by the slow save.
    assert!(squad.dirty_names(&env.config, true).is_empty());
    let rest = squad.dirty_names(&env.config, false);
    assert!(rest.iter().all(|n| !natural.contains(n)), "{rest:?}");
    // Items: rewritten only when the bag or the worn items changed.
    let db = env.lobby.db.lock().unwrap();
    crate::hunt_bot::initialize_roster(&db).unwrap();
    let mut rows = squad.natural_idents(&env.config);
    hunt_bot::save_for_test(&db, &rows).unwrap();
    let items = |db: &rusqlite::Connection| -> i64 {
        db.query_row("SELECT count(*) FROM natural_bot_items", [], |r| r.get(0))
            .unwrap()
    };
    for row in &mut rows {
        row.nat.as_mut().unwrap().items_dirty = true;
    }
    hunt_bot::save_for_test(&db, &rows).unwrap();
    let first = items(&db);
    assert!(first > 0, "the starter kit is saved with a new character");
    db.execute("DELETE FROM natural_bot_items", []).unwrap();
    for row in &mut rows {
        row.nat.as_mut().unwrap().items_dirty = false;
        row.nat.as_mut().unwrap().coins += 1;
    }
    hunt_bot::save_for_test(&db, &rows).unwrap();
    assert_eq!(items(&db), 0, "unchanged items are not rewritten");
    for row in &mut rows {
        row.nat.as_mut().unwrap().items_dirty = true;
    }
    hunt_bot::save_for_test(&db, &rows).unwrap();
    assert_eq!(items(&db), first);
}

#[test]
fn many_natural_bots_share_an_area_beyond_the_seeded_limit() {
    let Some(env) = natural_env(0, 24) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 200);
    now += 11 * 60_000;
    run(&env, &mut squad, &mut now, 200);
    assert_eq!(
        squad.natural_ids().len(),
        24,
        "all of them play in the one natural area, not ten at most"
    );
}

/// A natural env with the one area copied into `names` areas (same ground).
fn spots_env(names: &[&str]) -> Option<Env> {
    spots_env_with(names, 1)
}

/// `spots_env` with `natural` bots.
fn spots_env_with(names: &[&str], natural: usize) -> Option<Env> {
    let mut env = natural_env(0, natural)?;
    let first = env.config.areas[0].clone();
    env.config.areas.clear();
    for name in names {
        let mut a = first.clone();
        a.name = (*name).to_owned();
        a.level = [1, 80];
        env.config.areas.push(a);
    }
    Some(env)
}

fn mob(proto: u16, _level: u8) -> hunt_bot::PoolMob {
    hunt_bot::PoolMob { proto, count: 12 }
}

#[test]
fn spots_are_chosen_at_random_with_the_same_chance_whatever_the_gear_or_the_pay() {
    let Some(mut env) = spots_env(&["Old", "Young", "Third"]) else {
        return;
    };
    env.config.rewards.insert(911, 3000);
    env.config.rewards.insert(912, 3100);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 60, 0);
    // Weak gear, monsters far above it and one far worse paying: no matter.
    squad.natural_strength(id, 50, 30, 300);
    let (tough, easy) = (mob(911, 90), mob(912, 52));
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![tough]),
        (1, vec![easy]),
        (2, vec![mob(913, 60)]),
    ]));
    let mut counts = [0usize; 3];
    for _ in 0..900 {
        let spot = squad.natural_spot(&env.config, id, 21).expect("a spot");
        counts[spot.0] += 1;
        // Every monster of the area is a fair target, the level 90 ones too.
        assert_eq!(spot.1.len(), 1);
    }
    for n in counts {
        assert!((240..=360).contains(&n), "an even spread: {counts:?}");
    }
}

#[test]
fn a_spot_crowded_past_its_monsters_sends_the_next_bot_to_another_one() {
    let Some(mut env) = spots_env(&["Few", "Many"]) else {
        return;
    };
    // The same monster, but the few pay twice as much each.
    env.config.rewards.insert(921, 4000);
    env.config.rewards.insert(922, 2000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.natural_strength(id, 3000, 1500, 6000);
    // The better spot has only a few monsters; the other plenty.
    squad.natural_profiles(std::collections::HashMap::from([
        (
            0,
            vec![hunt_bot::PoolMob {
                count: 4,
                ..mob(921, 31)
            }],
        ),
        (
            1,
            vec![hunt_bot::PoolMob {
                count: 20,
                ..mob(922, 27)
            }],
        ),
    ]));
    // Alone both spots are open to it (four monsters for one group).
    let mut seen = [false; 2];
    for _ in 0..60 {
        seen[squad.natural_spot(&env.config, id, 21).expect("a spot").0] = true;
    }
    assert_eq!(seen, [true, true], "alone: either");
    for _ in 0..30 {
        let crowded = squad
            .natural_spot_with(&env.config, id, 21, &[6, 0])
            .expect("a spot");
        assert_eq!(crowded.0, 1, "six bots on four monsters: elsewhere");
    }
}

#[test]
fn a_party_is_placed_by_its_average_level_where_its_lowest_member_alone_would_not_fit() {
    let Some(mut env) = spots_env_with(&["Low", "High"], 2) else {
        return;
    };
    env.config.areas[0].level = [30, 37];
    env.config.areas[1].level = [38, 45];
    env.config.rewards.insert(931, 800);
    env.config.rewards.insert(932, 3000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 2 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 2, "two bots logged in");
    let (a, b) = (ids[0], ids[1]);
    squad.natural_set_progress(a, 40, 0);
    squad.natural_set_progress(b, 36, 0);
    for id in [a, b] {
        squad.natural_strength(id, 4000, 2000, 8000);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(931, 30)]),
        (1, vec![mob(932, 42)]),
    ]));
    // Alone the level 36 bot is inside the first band only.
    for _ in 0..20 {
        assert_eq!(squad.natural_spot(&env.config, b, 21).unwrap().0, 0);
    }
    // Together the party's average (38) is inside the second.
    squad.force_party(&[a, b]);
    for _ in 0..20 {
        let spot = squad.natural_group_spot(&env.config, &[a, b], 21).unwrap();
        assert_eq!(spot, 1, "the party's average level decides");
    }
}

#[test]
fn a_full_spot_is_left_to_every_group_but_one_with_a_gear_quest_there_and_a_quest_needs_room() {
    let Some(mut env) = spots_env_with(&["Few", "Many"], 3) else {
        return;
    };
    env.config.rewards.insert(941, 4000);
    env.config.rewards.insert(942, 1000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 3 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 3, "three bots logged in");
    let (me, others) = (ids[0], &ids[1..3]);
    // Each a solo group, `me` among them.
    squad.set_area_for_test(me, 1);
    for &id in &ids[..3] {
        squad.natural_set_progress(id, 30, 0);
        squad.natural_strength(id, 3000, 1500, 6000);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (
            0,
            vec![hunt_bot::PoolMob {
                count: 7,
                ..mob(941, 30)
            }],
        ),
        (
            1,
            vec![hunt_bot::PoolMob {
                count: 30,
                ..mob(942, 28)
            }],
        ),
    ]));
    // Two other groups there: 7 monsters for three, under three each.
    for &id in others {
        squad.set_area_for_test(id, 0);
    }
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 1);
    // A quest for those monsters does not lift the capacity rule: a spot
    // that is full for everyone stays full for a quest too.
    squad.natural_edit(me, |nat| nat.targets = vec![941]);
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 1);
    // With room (one other group: 7 monsters take a second group) the quest
    // brings it there again, though the other spot is just as open.
    squad.set_area_for_test(others[1], 1);
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 0);
}

#[test]
fn only_a_gear_upgrade_quest_may_join_a_full_spot() {
    let Some(mut env) = spots_env_with(&["Few", "Many"], 3) else {
        return;
    };
    with_economy(&mut env);
    {
        // The quest NPC stands in Moradon and in the castle town.
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS world_merchants (
             id INTEGER PRIMARY KEY,prototype INTEGER NOT NULL,appearance INTEGER NOT NULL,name TEXT NOT NULL,
             selling_group INTEGER NOT NULL,nation INTEGER NOT NULL,level INTEGER NOT NULL,kind INTEGER NOT NULL,
             zone INTEGER NOT NULL,x INTEGER NOT NULL,z INTEGER NOT NULL,y INTEGER NOT NULL DEFAULT 0);
             INSERT INTO world_merchants VALUES(11002,13009,0,'Q1',0,0,1,34,1,1,1,0);
             INSERT INTO world_merchants VALUES(11003,13009,0,'Q2',0,0,1,34,21,1,1,0);",
        )
        .unwrap();
    }
    with_quests(
        &mut env,
        941,
        &[
            // Two castle town item quests: one is no upgrade for the bot (not
            // in `gear_quests`), the other is (marked below).
            TestQuest {
                zone: 1,
                ..TestQuest::kills(9801, 30, 941, 5, &[(SCROLL, 1)])
            },
            TestQuest {
                zone: 1,
                ..TestQuest::kills(9802, 30, 941, 5, &[(SCROLL, 1)])
            },
        ],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 3 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 3, "three bots logged in");
    let (me, others) = (ids[0], &ids[1..3]);
    squad.set_area_for_test(me, 1);
    for &id in &ids[..3] {
        squad.natural_set_progress(id, 30, 0);
        squad.natural_strength(id, 3000, 1500, 6000);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (
            0,
            vec![hunt_bot::PoolMob {
                count: 7,
                ..mob(941, 30)
            }],
        ),
        (
            1,
            vec![hunt_bot::PoolMob {
                count: 30,
                ..mob(942, 28)
            }],
        ),
    ]));
    // Two other groups on the 7 monsters: full.
    for &id in others {
        squad.set_area_for_test(id, 0);
    }
    // A castle item quest that is no upgrade (gear known) ranks only among
    // the spots with room.
    squad.set_quest_for_test(me, 9801, &[941], false);
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 1);
    // The same quest with the gear notes not yet made counts as no gear.
    squad.natural_edit(me, |nat| nat.gear_known = false);
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 1);
    // A gear-upgrade quest there may join the full spot.
    squad.set_quest_for_test(me, 9802, &[941], true);
    assert_eq!(squad.natural_spot(&env.config, me, 21).unwrap().0, 0);
}

/// Natural bots for the quest-party tests: two spots ("Few" holds 7 monsters
/// of 941, "Many" 30 of 942), castle-town gear quests 9802 (target 941) in
/// the book, `count` bots of level 30 logged in.
fn quest_party_squad(count: usize) -> Option<(Env, Squad, Vec<u16>, u64)> {
    let mut env = spots_env_with(&["Few", "Many"], count)?;
    with_economy(&mut env);
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS world_merchants (
             id INTEGER PRIMARY KEY,prototype INTEGER NOT NULL,appearance INTEGER NOT NULL,name TEXT NOT NULL,
             selling_group INTEGER NOT NULL,nation INTEGER NOT NULL,level INTEGER NOT NULL,kind INTEGER NOT NULL,
             zone INTEGER NOT NULL,x INTEGER NOT NULL,z INTEGER NOT NULL,y INTEGER NOT NULL DEFAULT 0);
             INSERT INTO world_merchants VALUES(11002,13009,0,'Q1',0,0,1,34,1,1,1,0);
             INSERT INTO world_merchants VALUES(11003,13009,0,'Q2',0,0,1,34,21,1,1,0);",
        )
        .unwrap();
    }
    with_quests(
        &mut env,
        941,
        &[TestQuest {
            zone: 1,
            ..TestQuest::kills(9802, 30, 941, 5, &[(SCROLL, 1)])
        }],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= count {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    if ids.len() < count {
        return None;
    }
    for party in squad.party_ids() {
        squad.expire_party(party);
    }
    run(&env, &mut squad, &mut now, 4);
    now += 6 * 60_000;
    for &id in &ids[..count] {
        squad.natural_set_progress(id, 30, 0);
        squad.natural_strength(id, 3000, 1500, 6000);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (
            0,
            vec![hunt_bot::PoolMob {
                count: 7,
                ..mob(941, 30)
            }],
        ),
        (
            1,
            vec![hunt_bot::PoolMob {
                count: 30,
                ..mob(942, 28)
            }],
        ),
    ]));
    Some((env, squad, ids, now))
}

#[test]
fn only_a_party_whose_members_all_have_the_gear_quest_may_join_a_full_spot() {
    // Owner rule: those with the quest form a quest party; one questing
    // member does not take the whole party onto a full spot.
    let Some((env, mut squad, ids, _)) = quest_party_squad(5) else {
        return;
    };
    let (party, others) = (&ids[..3], &ids[3..5]);
    // Two other groups on the 7 monsters of "Few": full.
    for &id in others {
        squad.set_area_for_test(id, 0);
    }
    for &id in party {
        squad.set_area_for_test(id, 1);
    }
    squad.natural_party(party, u64::MAX);
    // One member with the quest: the party takes a spot with room.
    squad.set_quest_for_test(party[0], 9802, &[941], true);
    assert_eq!(squad.natural_group_spot(&env.config, party, 21), Some(1));
    // Two of three: still not a quest party.
    squad.set_quest_for_test(party[1], 9802, &[941], true);
    assert_eq!(squad.natural_group_spot(&env.config, party, 21), Some(1));
    // All three: a quest party may join the full spot (the only quest spot).
    squad.set_quest_for_test(party[2], 9802, &[941], true);
    assert_eq!(squad.natural_group_spot(&env.config, party, 21), Some(0));
    // A member whose quest is no gear upgrade breaks it again.
    squad.set_quest_for_test(party[2], 9802, &[941], false);
    assert_eq!(squad.natural_group_spot(&env.config, party, 21), Some(1));
}

#[test]
fn natural_parties_form_by_gear_quest_those_with_it_together_and_the_others_apart() {
    let Some((env, mut squad, ids, now)) = quest_party_squad(4) else {
        return;
    };
    for &id in &ids {
        squad.make_for_test(id, 1, 30);
        squad.set_area_for_test(id, 1);
    }
    squad.set_quest_for_test(ids[0], 9802, &[941], true);
    squad.set_quest_for_test(ids[2], 9802, &[941], true);
    squad.natural_form_parties(&env.config, now);
    let mut with = squad.party_members_for_test(ids[0]);
    with.sort_unstable();
    let mut want = vec![ids[0], ids[2]];
    want.sort_unstable();
    assert_eq!(with, want, "the quest bots party together");
    let mut without = squad.party_members_for_test(ids[1]);
    without.sort_unstable();
    let mut want = vec![ids[1], ids[3]];
    want.sort_unstable();
    assert_eq!(without, want, "the others party together");
}

/// A squad for the party-merge tests: one nation, party-only spots from four.
fn merge_squad(count: usize) -> Option<(Env, Squad, Vec<u16>, u64)> {
    let (mut env, mut squad, ids, now) = quest_party_squad(count)?;
    for a in &mut env.config.areas {
        a.min_party = 4;
    }
    let first = squad
        .probe()
        .into_iter()
        .find(|p| p.id == ids[0])
        .unwrap()
        .nation;
    for &id in &ids {
        squad.set_nation_for_test(id, first);
        squad.make_for_test(id, 1, 30);
        squad.set_area_for_test(id, 1);
    }
    Some((env, squad, ids, now))
}

#[test]
fn a_merged_quest_party_does_not_take_in_a_party_without_the_quest() {
    let Some((env, mut squad, ids, now)) = merge_squad(7) else {
        return;
    };
    for &id in &ids[..4] {
        squad.set_quest_for_test(id, 9802, &[941], true);
    }
    squad.natural_party(&ids[..2], u64::MAX);
    squad.natural_party(&ids[2..4], u64::MAX);
    squad.natural_party(&ids[4..7], u64::MAX);
    squad.natural_form_parties(&env.config, now);
    let mut quest = squad.party_members_for_test(ids[0]);
    quest.sort_unstable();
    let mut want = ids[..4].to_vec();
    want.sort_unstable();
    assert_eq!(quest, want, "the two quest parties merge, and stop at four");
    assert_eq!(
        squad.party_members_for_test(ids[4]).len(),
        3,
        "the rest keep"
    );
}

#[test]
fn a_quest_party_fills_from_its_own_solos_before_mixing_with_other_parties() {
    let Some((env, mut squad, ids, now)) = merge_squad(6) else {
        return;
    };
    for &id in &[ids[0], ids[1], ids[2], ids[5]] {
        squad.set_quest_for_test(id, 9802, &[941], true);
    }
    squad.natural_party(&ids[..3], u64::MAX);
    squad.natural_party(&ids[3..5], u64::MAX);
    // ids[5], a solo with the quest, completes the quest party (four).
    squad.natural_form_parties(&env.config, now);
    let mut quest = squad.party_members_for_test(ids[0]);
    quest.sort_unstable();
    let mut want = vec![ids[0], ids[1], ids[2], ids[5]];
    want.sort_unstable();
    assert_eq!(quest, want);
    assert_eq!(squad.party_members_for_test(ids[3]).len(), 2);
}

#[test]
fn bots_with_the_same_party_quest_leave_mixed_parties_and_hunt_it_together() {
    let Some((env, mut squad, ids, now)) = merge_squad(6) else {
        return;
    };
    squad.natural_party(&[ids[0], ids[1], ids[4]], u64::MAX);
    squad.natural_party(&[ids[2], ids[3], ids[5]], u64::MAX);
    for &id in &ids {
        squad.set_job_for_test(id, 1);
        squad.set_idle_for_test(id, now);
    }
    // Three of them are too few for a spot that asks for four: nobody moves.
    for &id in &ids[..3] {
        squad.set_quest_for_test(id, 9802, &[941], true);
    }
    squad.gather_for_test(&env.config, now);
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 3);
    assert!(squad.party_members_for_test(ids[0]).contains(&ids[4]));
    // The fourth makes it a party, which goes to the quest's spot.
    squad.set_quest_for_test(ids[3], 9802, &[941], true);
    squad.gather_for_test(&env.config, now);
    let mut party = squad.party_members_for_test(ids[0]);
    party.sort_unstable();
    let mut want = ids[..4].to_vec();
    want.sort_unstable();
    assert_eq!(party, want);
    assert_eq!(squad.natural_group_spot(&env.config, &party, 21), Some(0));
    assert!(!squad.party_members_for_test(ids[4]).contains(&ids[0]));
    // Once together the next passes leave them alone.
    squad.gather_for_test(&env.config, now + 30 * 60_000);
    let mut again = squad.party_members_for_test(ids[0]);
    again.sort_unstable();
    assert_eq!(again, want);
}

/// Four members with the quest in a party of five that hunts something else are
/// not "together" for it: they are called out. At the quest's spot they stay.
#[test]
fn enough_quest_members_in_a_party_that_hunts_elsewhere_are_still_called() {
    let Some((env, mut squad, ids, now)) = merge_squad(5) else {
        return;
    };
    for &id in &ids[..5] {
        squad.set_job_for_test(id, 1);
        squad.set_area_for_test(id, 0);
        squad.set_idle_for_test(id, now);
    }
    squad.natural_party(&ids[..5], u64::MAX);
    for &id in &ids[..4] {
        squad.set_quest_for_test(id, 9802, &[941], true);
    }
    squad.gather_for_test(&env.config, now);
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 5, "at the spot");
    for &id in &ids[..5] {
        squad.set_area_for_test(id, 1);
    }
    squad.natural_party(&ids[..5], u64::MAX);
    squad.gather_for_test(&env.config, now);
    let mut party = squad.party_members_for_test(ids[0]);
    party.sort_unstable();
    let mut want = ids[..4].to_vec();
    want.sort_unstable();
    assert_eq!(party, want);
    assert_eq!(squad.natural_group_spot(&env.config, &party, 21), Some(0));
}

#[test]
fn a_quest_spot_is_for_the_quest_and_for_others_only_when_nothing_else_fits() {
    let Some((mut env, mut squad, ids, _)) = merge_squad(4) else {
        return;
    };
    for &id in &ids {
        squad.set_job_for_test(id, 1);
    }
    env.config.areas[0].quest = true;
    // Nobody has the quest: always the ordinary spot.
    for _ in 0..20 {
        assert_eq!(squad.natural_group_spot(&env.config, &ids, 21), Some(1));
    }
    for &id in &ids {
        squad.set_quest_for_test(id, 9802, &[941], true);
    }
    assert_eq!(squad.natural_group_spot(&env.config, &ids, 21), Some(0));
    // Alone nobody goes there, quest or not.
    assert_ne!(
        squad.natural_group_spot(&env.config, &ids[..1], 21),
        Some(0)
    );
    // Without an ordinary spot for the group the quest spot takes it.
    for &id in &ids {
        squad.set_quest_for_test(id, 9802, &[941], false);
    }
    assert_eq!(squad.natural_group_spot(&env.config, &ids, 21), Some(1));
    env.config.areas[1].level = [70, 75];
    assert_eq!(squad.natural_group_spot(&env.config, &ids, 21), Some(0));
}

#[test]
fn only_a_gear_quest_opens_a_spot_a_little_below_the_bot() {
    let Some((mut env, mut squad, ids, now)) = quest_party_squad(1) else {
        return;
    };
    let id = ids[0];
    squad.make_for_test(id, 1, 30);
    squad.set_area_for_test(id, 1);
    squad.set_job_for_test(id, 1);
    env.config.areas[0].level = [5, 10];
    // Twenty levels above the band of the quest's spot: no plain quest leads there.
    squad.set_quest_for_test(id, 9802, &[941], false);
    assert_eq!(squad.natural_group_spot(&env.config, &[id], 21), Some(1));
    squad.set_quest_for_test(id, 9802, &[941], true);
    assert_eq!(squad.natural_group_spot(&env.config, &[id], 21), Some(0));
    squad.refresh_huntable_for_test(&env.config, id, now);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(squad.quest_state_for_test(id, 9802), Some(1), "kept");
    // Twenty-one levels above it is out of reach.
    env.config.areas[0].level = [5, 9];
    assert_eq!(squad.natural_group_spot(&env.config, &[id], 21), Some(1));
}

#[test]
fn a_lone_bot_keeps_a_quest_whose_monsters_only_a_party_may_hunt() {
    let Some((env, mut squad, ids, now)) = merge_squad(1) else {
        return;
    };
    // Both spots ask for a party of four; the quest wants monster 941.
    let id = ids[0];
    squad.set_job_for_test(id, 1);
    squad.set_quest_for_test(id, 9802, &[941], true);
    squad.refresh_huntable_for_test(&env.config, id, now);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(squad.quest_state_for_test(id, 9802), Some(1), "kept alone");
    // Far above the spots' bands no party could take it there either.
    let top = env.config.areas.iter().map(|a| a.level[1]).max().unwrap();
    squad.make_for_test(id, 1, top + 21);
    squad.refresh_huntable_for_test(&env.config, id, now + 6 * 60_000);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(squad.quest_state_for_test(id, 9802), Some(4), "given up");
}

#[test]
fn a_solo_bot_without_the_quest_does_not_join_a_party_of_quest_bots() {
    let Some((env, mut squad, ids, now)) = quest_party_squad(3) else {
        return;
    };
    for &id in &ids {
        squad.make_for_test(id, 1, 30);
        squad.set_area_for_test(id, 1);
    }
    squad.set_quest_for_test(ids[0], 9802, &[941], true);
    squad.set_quest_for_test(ids[1], 9802, &[941], true);
    squad.natural_party(&ids[..2], u64::MAX);
    squad.natural_form_parties(&env.config, now);
    assert!(
        !squad.natural_in_party(ids[2]),
        "a bot without the quest stays out of the quest party"
    );
    // A third bot with the quest joins it.
    squad.set_quest_for_test(ids[2], 9802, &[941], true);
    squad.natural_form_parties(&env.config, now);
    assert_eq!(squad.party_members_for_test(ids[2]).len(), 3);
}

/// Owner rule: chests are opened in Moradon, on any bot's town visit there.
#[test]
fn a_bot_opens_its_chests_on_a_visit_to_moradon_and_nowhere_else() {
    const CHEST: u32 = 379_155_000;
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    {
        let db = env.lobby.db.lock().unwrap();
        for id in 430..450 {
            let mut row = serde_json::json!({"nOriginItemNum1": CHEST.to_string(), "nOriginItemCount1": "1", "bRandomFlag": "101"});
            for i in 1..=5 {
                row[format!("nExchangeItemNum{i}")] = "330310014".into();
                row[format!("nExchangeItemCount{i}")] = "2000".into();
            }
            db.execute(
                "INSERT OR REPLACE INTO world_reference_rules VALUES('ITEM_EXCHANGE',?1,?2)",
                rusqlite::params![id, row.to_string()],
            )
            .unwrap();
        }
    }
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_edit(id, |nat| {
        nat.bag[5] = item_of(CHEST, 1);
        nat.inn = vec![item_of(CHEST, 1)];
    });
    // The homeland's town: they are kept, not sold.
    let nation = squad.natural_idents(&env.config)[0].nation;
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, nation, 30);
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    assert_eq!(have_all(&squad, id, CHEST), 2);
    visit_town(&env, &mut squad, &mut now, id, 30);
    assert_eq!(have_all(&squad, id, CHEST), 0);
    // Everybody reads what came out, once the bot's items are saved.
    env.queue();
    squad.anvil_step_for_test(&env.config, &env.lobby, now);
    hunt_bot::save(&env.lobby, &env.config, &mut squad, true);
    let text = format!(
        "{} has obtained the unique item Kekuri Ring!",
        squad.name_of_for_test(id)
    );
    let packet = crate::operator_chat::notice(text.as_bytes());
    assert_eq!(env.queue().iter().filter(|p| **p == packet).count(), 2);
    hunt_bot::save(&env.lobby, &env.config, &mut squad, true);
    assert!(!env.queue().contains(&packet));
}

#[test]
fn a_castle_quest_paying_a_gear_upgrade_is_taken_and_kept_however_far_below_it_is() {
    let Some(mut env) = natural_env(0, 4) else {
        return;
    };
    with_economy(&mut env);
    let proto = area_proto(&env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let (id, character, slot, old, better) = bot_with_armour_pair(&env, &mut squad, &mut now);
    // Level 10 quests: twenty levels below the bot.
    with_quests(
        &mut env,
        proto,
        &[
            // (Two kills: one counted is started, not finished.)
            TestQuest::kills(9751, 10, proto, 2, &[(better, 1)]),
            TestQuest::kills(9752, 10, proto, 2, &[(QUEST_COINS, 50_000)]),
            TestQuest::kills(9753, 12, proto, 2, &[(QUEST_COINS, 50_000)]),
            TestQuest::kills(9754, 10, proto, 2, &[(379_155_000, 1)]),
        ],
    );
    squad.natural_edit(id, |nat| {
        nat.equip = Default::default();
        nat.equip[slot] = item_of(old, 1);
    });
    let catalog = env.lobby.combat.as_ref().unwrap();
    // Eight quests carried and one that pays an upgrade on offer: one that
    // pays none and was not begun makes room, the lowest level first. (Five of
    // them are unknown to the book and stay.)
    let mut left = |carried: &[(u16, u8)], wanted| {
        let mut all = carried.to_vec();
        all.extend((1..=5).map(|n| (60_000 + n, 1)));
        let mut kept = squad.make_room_for_test(&env.config, catalog, &character, id, &all, wanted);
        kept.retain(|&flag| flag < 60_000);
        kept
    };
    assert_eq!(left(&[(9751, 0), (9753, 0), (9752, 0)], 1), [9751, 9753]);
    assert_eq!(left(&[(9751, 0), (9753, 0), (9752, 1)], 1), [9751, 9752]);
    assert_eq!(left(&[(9751, 0), (9753, 0), (9752, 0)], 3), [9751]);
    // Nothing goes with room to spare, or with nothing on offer.
    assert_eq!(left(&[(9753, 0), (9752, 0)], 1), [9753, 9752]);
    assert_eq!(left(&[(9751, 0), (9753, 0), (9752, 0)], 0).len(), 3);
    squad.natural_edit(id, |nat| nat.quests.clear());
    let check = |squad: &Squad, flag, castle| {
        squad.gear_quest_for_test(&env.config, catalog, &character, id, flag, castle, None)
    };
    assert_eq!(
        check(&squad, 9751, true),
        (true, true),
        "a castle gear upgrade"
    );
    assert_eq!(
        check(&squad, 9751, false),
        (false, false),
        "Moradon's random gear"
    );
    assert_eq!(check(&squad, 9752, true), (false, false), "only Noah");
    assert_eq!(check(&squad, 9754, true), (true, true), "a treasure chest");
    // A gear quest whose monsters no spot it can hunt holds is given up,
    // even once started.
    let none: &[u16] = &[u16::MAX];
    assert_eq!(
        squad.gear_quest_for_test(&env.config, catalog, &character, id, 9751, true, Some(none)),
        (true, false),
        "unhuntable gear quest dropped"
    );
    // Once it wears the better piece the reward is no upgrade any more.
    squad.natural_edit(id, |nat| nat.equip[slot] = item_of(better, 1));
    assert_eq!(
        check(&squad, 9751, true),
        (false, false),
        "no longer an upgrade"
    );
}

#[test]
fn two_deaths_in_a_spot_close_it_until_the_lost_experience_is_earned_back() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 20, 400_000);
    squad.natural_set_area(id, 0);
    let before = env.config.total_xp(20, 400_000);
    squad.natural_dies(&env.config, id);
    assert!(
        !squad.natural_banned(&env.config, id, "Alpha"),
        "one death does not close the spot"
    );
    squad.natural_dies(&env.config, id);
    assert!(squad.natural_banned(&env.config, id, "Alpha"));
    assert!(!squad.natural_banned(&env.config, id, "Beta"));
    let spots = squad.natural_spots(id);
    assert_eq!(spots.len(), 1);
    assert_eq!((spots[0].deaths, spots[0].before), (2, before));
    assert!(
        !squad.natural_may_stay(&env.config, id),
        "it leaves a spot it is banned from"
    );
    // The ban is saved with the character and survives a restart.
    let db = env.lobby.db.lock().unwrap();
    crate::hunt_bot::initialize_roster(&db).unwrap();
    hunt_bot::save_for_test(&db, &squad.natural_idents(&env.config)).unwrap();
    let loaded = hunt_bot::load_for_test(&db, &env.config, &env.creation);
    let nat = loaded[0].nat.as_ref().unwrap();
    assert_eq!(nat.spots, spots);
    drop(db);
    // Still banned below the old total, lifted once it is reached.
    let (level, xp) = (squad.level_of(id), squad.xp_of(id));
    assert!(env.config.total_xp(level, xp) < before);
    squad.natural_set_progress(id, 20, 400_000);
    assert!(!squad.natural_banned(&env.config, id, "Alpha"));
    squad.natural_forget_recovered(&env.config, id);
    assert!(squad.natural_spots(id).is_empty());
    // A third death after the recovery starts a fresh count.
    squad.natural_dies(&env.config, id);
    assert!(!squad.natural_banned(&env.config, id, "Alpha"));
}

#[test]
fn a_party_does_not_go_to_a_spot_one_of_its_members_is_banned_from() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    env.config.set_natural_wanted(2);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    for &id in &ids {
        squad.natural_set_progress(id, 20, 500_000);
        squad.natural_set_area(id, 0);
    }
    squad.natural_dies(&env.config, ids[1]);
    squad.natural_dies(&env.config, ids[1]);
    assert!(squad.natural_banned(&env.config, ids[1], "Alpha"));
    squad.natural_party(&ids, now + 3_600_000);
    // Alpha is closed to the second member: the group's best spot is Beta.
    let spot = squad
        .natural_group_spot(&env.config, &ids, 21)
        .expect("a spot");
    assert_eq!(env.config.areas[spot].name, "Beta");
    assert!(
        !squad.natural_may_stay(&env.config, ids[0]),
        "the party leaves Alpha"
    );
}

#[test]
fn natural_bots_may_level_up_to_80_and_every_level_has_a_place() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    assert_eq!(hunt_bot::MAX_NATURAL_LEVEL, 80);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 79, 0);
    squad.natural_gain(&env.config, id, 1e12);
    assert_eq!(squad.level_of(id), 80, "level 80 is reachable");
    squad.natural_gain(&env.config, id, 1e12);
    assert_eq!(squad.level_of(id), 80, "and the cap holds");
}

/// The monsters of the shipped spawns as the world would show them, with a
/// rough damage by level and a reward growing with the level.
fn shipped_view(config: &mut Config) -> Vec<crate::monsters::MobView> {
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
    let mut view = Vec::new();
    for (index, row) in table["rows"].as_array().unwrap().iter().enumerate() {
        let n = |name: &str| row[col(name)].as_i64().unwrap();
        if n("monster") != 1 || n("kind") != 0 || n("regen_type") != 0 {
            continue;
        }
        let level = n("level").clamp(1, 255) as u8;
        let prototype = n("prototype") as u16;
        config
            .rewards
            .insert(prototype, u32::from(level) * u32::from(level) * 10);
        view.push(crate::monsters::MobView {
            id: index as u16,
            defence: 100,
            zone: n("zone") as u8,
            x: ((n("x0") + n("x1")) / 2) as u16,
            z: ((n("z0") + n("z1")) / 2) as u16,
            hp: n("hp") as u32,
            max_hp: n("hp") as u32,
            level,
            prototype,
            radius: 0.0,
            respawn_seconds: (n("respawn_ms") / 1000) as u64,
            chasing: None,
            slowed_until: 0,
            speed: 6.0,
            reach: 3.5,
        });
    }
    view
}

#[test]
fn natural_bots_of_a_middle_level_stay_in_their_homeland_once_profiles_are_loaded() {
    let Some(mut env) = shipped(1) else {
        return;
    };
    env.config.set_natural_wanted(1);
    let view = shipped_view(&mut env.config);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_profiles(Squad::profile_areas(&env.config, &view));
    for level in [10u8, 20, 30, 40, 45] {
        squad.natural_strength(
            id,
            u16::from(level) * 9,
            u16::from(level) * 6,
            u16::from(level) * 40,
        );
        for nation in [1u8, 2] {
            let zones = [nation, 21];
            let area = squad
                .natural_spot_as(&env.config, id, nation, level, &zones)
                .unwrap_or_else(|| panic!("no spot for level {level} nation {nation}"));
            let a = &env.config.areas[area];
            if level >= 30 {
                assert_eq!(
                    a.zone, nation,
                    "level {level} nation {nation} chose {}",
                    a.name
                );
            }
            assert!(
                a.level[0] >= level.saturating_sub(15).min(8),
                "level {level} nation {nation} chose {} {:?}",
                a.name,
                a.level
            );
        }
    }
    // A level-15 bot does not settle for the starting areas of Moradon.
    squad.natural_strength(id, 135, 90, 600);
    let area = squad
        .natural_spot_as(&env.config, id, 1, 15, &[21])
        .expect("a spot");
    assert!(
        env.config.areas[area].level[0] >= 8,
        "chose {}",
        env.config.areas[area].name
    );
}

#[test]
fn deaths_below_level_six_count_and_the_spot_reopens_after_a_share_of_the_level() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 3, 100);
    squad.natural_set_area(id, 0);
    squad.natural_dies(&env.config, id);
    assert!(!squad.natural_banned(&env.config, id, "Alpha"));
    squad.natural_dies(&env.config, id);
    assert_eq!(
        squad.natural_data(id).spots[0].deaths,
        2,
        "free deaths count"
    );
    assert!(squad.natural_banned(&env.config, id, "Alpha"));
    // A fifth of the level's experience reopens it.
    squad.natural_set_progress(id, 3, 100 + 150_000);
    assert!(squad.natural_banned(&env.config, id, "Alpha"));
    squad.natural_set_progress(id, 3, 100 + 200_000);
    assert!(!squad.natural_banned(&env.config, id, "Alpha"));
}

fn two_natural_bots(env: &Env, squad: &mut Squad, now: &mut u64) -> Vec<u16> {
    env.config.set_natural_wanted(2);
    squad.wake();
    log_natural_in(env, squad, now, 2);
    let ids = squad.natural_ids();
    for &id in &ids {
        squad.natural_set_progress(id, 30, 0);
        squad.natural_set_area(id, 0);
    }
    ids
}

#[test]
fn a_party_without_a_suitable_spot_keeps_together_at_the_closest_band_with_room() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    // The bots are level 30: Alpha's band lies 20 above them, Beta's 5, and
    // a party of two is too small for a spot that needs six.
    env.config.areas[0].level = [50, 60];
    env.config.areas[1].level = [35, 45];
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let ids = two_natural_bots(&env, &mut squad, &mut now);
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(921, 60)]),
        (1, vec![mob(922, 60)]),
    ]));
    squad.natural_party(&ids, now + 3_600_000);
    squad.natural_area_expired(ids[0]);
    squad.natural_change_areas(&env.config, now);
    assert!(
        squad.natural_in_party(ids[1]),
        "no churn: the party keeps together"
    );
    assert_eq!(squad.natural_area_of(ids[0]), 1, "the closest band");
    assert_eq!(squad.natural_area_of(ids[1]), 1);
}

#[test]
fn a_party_with_no_spot_at_all_splits() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    // Both spots need six: nothing a party of two may choose, not even as a
    // fallback.
    for area in &mut env.config.areas {
        area.min_party = 6;
    }
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let ids = two_natural_bots(&env, &mut squad, &mut now);
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(921, 60)]),
        (1, vec![mob(922, 60)]),
    ]));
    squad.natural_party(&ids, now + 3_600_000);
    squad.natural_area_expired(ids[0]);
    squad.natural_change_areas(&env.config, now);
    assert!(!squad.natural_in_party(ids[1]), "nowhere to go: it splits");
}

#[test]
fn the_fallback_skips_full_spots_and_takes_the_nearest_band_with_room() {
    let Some(mut env) = spots_env(&["Far", "Mid", "Near"]) else {
        return;
    };
    env.config.areas[0].level = [50, 60];
    env.config.areas[1].level = [40, 45];
    env.config.areas[2].level = [35, 45];
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let ids = two_natural_bots(&env, &mut squad, &mut now);
    let id = ids[0];
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(931, 60)]),
        (1, vec![mob(932, 60)]),
        (2, vec![mob(933, 60)]),
    ]));
    let cap = env.config.natural_cap_for_test();
    let spot = |occ: [usize; 3]| {
        squad
            .natural_fallback(&env.config, &[id], 21, &occ)
            .unwrap()
    };
    assert_eq!(spot([0, 0, 0]), 2, "the nearest band");
    assert_eq!(spot([0, 0, cap]), 1, "the nearest is full: the next one");
    assert_eq!(spot([0, cap, cap]), 0, "only the far band has room");
    assert_eq!(
        spot([cap, cap, cap + 5]),
        2,
        "no room anywhere: the closest band"
    );
}

// ---- Natural bots: economy ----------------------------------------------

const MERCHANT_RULES: &str = include_str!("../../../data/merchant-bots.json");

/// Loads the merchant price rules and the economy tables into the env's config.
fn with_economy(env: &mut Env) {
    let db = env.lobby.db.lock().unwrap();
    let rules: Value = serde_json::from_str(MERCHANT_RULES).unwrap();
    for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
        db.execute(
            "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
            rusqlite::params![index, rule.to_string()],
        )
        .unwrap();
    }
    env.config
        .load_economy(&db, env.lobby.combat.as_ref().unwrap(), None);
}

#[test]
fn moradon_merchants_sell_wearable_gear_for_every_armour_slot() {
    let Some(env) = natural_env(0, 0) else {
        return;
    };
    // Moradon's real merchants: groups that end in 001/002, never in 000.
    let merchants: Vec<crate::shops::Merchant> = [201_001u32, 202_001, 203_002]
        .into_iter()
        .enumerate()
        .map(|(n, group)| {
            crate::shops::merchant(crate::population::Spawn {
                id: 100 + n as u16,
                monster: false,
                position: Position {
                    zone: 21,
                    x: 0,
                    z: 0,
                    y: 0,
                },
                prototype: 1,
                appearance: 0,
                name: "Merchant".into(),
                kind: 21,
                group,
                nation: 0,
                level: 1,
                size: 100,
                weapons: [0, 0],
                direction: 0,
                bounds: [0; 4],
                hp: 1,
                armor: 0,
                resistance: [0; 6],
                respawn_ms: 0,
                regen_type: 0,
                move_type: 0,
                route: None,
            })
        })
        .collect();
    {
        let db = env.lobby.db.lock().unwrap();
        let rules: Value = serde_json::from_str(MERCHANT_RULES).unwrap();
        for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
            db.execute(
                "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
                rusqlite::params![index, rule.to_string()],
            )
            .unwrap();
        }
        env.config
            .load_economy(&db, env.lobby.combat.as_ref().unwrap(), Some(&merchants));
    }
    let catalog = env.lobby.combat.as_ref().unwrap();
    let slots = env.config.shop_slots_for_test(catalog, 21, 10);
    for slot in [1usize, 4, 10, 12, 13, 6, 8] {
        assert!(
            slots[slot],
            "Moradon sells nothing for slot {slot}: {slots:?}"
        );
    }
}

fn item_of(id: u32, count: u16) -> crate::starter::Item {
    crate::starter::Item {
        id,
        durability: 5000,
        count,
        flag: 0,
    }
}

/// An item worth a stall that asks for more of a stat than any other: no bot
/// of a middling level keeps it to wear soon, whatever its job.
fn far_off_item(env: &Env) -> crate::starter::Item {
    let catalog = env.lobby.combat.as_ref().unwrap();
    let (need, id) = catalog
        .base_ids()
        .flat_map(|base| base + 1..=base + 4)
        .filter(|&id| {
            env.config
                .economy_value(catalog, id)
                .is_some_and(|v| (100_000..=3_000_000).contains(&v))
                && catalog.item(id).is_some_and(|(_, ext)| ext.is_some())
                && crate::trade::tradable(catalog, id).is_ok()
        })
        .filter_map(|id| Some((catalog.stat_needs(id)?.into_iter().max()?, id)))
        .max()
        .unwrap();
    assert!(need >= 170, "{id} needs only {need}");
    item_of(id, 1)
}

/// An item a level 1 bot cannot wear that merchants price at 100,000 or more.
fn pricey_item(env: &Env) -> crate::starter::Item {
    let catalog = env.lobby.combat.as_ref().unwrap();
    let mut bases: Vec<u32> = catalog.base_ids().collect();
    bases.sort_unstable();
    for base in bases {
        for plus in 1..=4 {
            let id = base + plus;
            let Some(value) = env.config.economy_value(catalog, id) else {
                continue;
            };
            if (150_000..=3_000_000).contains(&value)
                && catalog.item(id).is_some_and(|(_, ext)| ext.is_some())
                && catalog.level_bound(id).is_none_or(|(low, _)| low > 30)
                && crate::trade::tradable(catalog, id).is_ok()
                && crate::trade::stack_limit(catalog, id) > 0
            {
                return item_of(id, 1);
            }
        }
    }
    let mut seen = 0;
    let mut best = 0;
    for base in catalog.base_ids() {
        for plus in 1..=4 {
            if let Some(v) = env.config.economy_value(catalog, base + plus) {
                seen += 1;
                best = best.max(v);
            }
        }
    }
    panic!("no pricey item: {seen} priced, best {best}");
}

fn character_of(env: &Env, squad: &Squad, id: u16) -> crate::characters::Character {
    let _ = squad;
    env.lobby.social.lock().unwrap().hunters[&id]
        .session
        .character
        .clone()
}

#[test]
fn natural_bots_buy_real_potions_and_keep_them_when_selling() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    {
        let nat = squad.nat_mut(id);
        nat.bag = Default::default();
        nat.coins = 100_000;
        nat.items_dirty = true;
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let nat = squad.nat_mut(id).clone();
    let potions: Vec<_> = nat.bag.iter().filter(|i| i.id / 1_000_000 == 389).collect();
    assert!(!potions.is_empty(), "potions bought: {:?}", nat.bag);
    let paid: u64 = potions
        .iter()
        .map(|i| env.config.shop_price(i.id).unwrap() * u64::from(i.count))
        .sum();
    // (It may also have bought a piece of gear; the potions cost their shop price.)
    assert!(u64::from(nat.coins) + paid <= 100_000, "real shop prices");
    assert!(paid <= 35_000, "at most 35 % on supplies: {paid}");
    // A second visit sells what is not needed but keeps the potions.
    squad.nat_mut(id).bag[20] = item_of(110110001, 1);
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let after = squad.nat_mut(id).clone();
    assert!(after.bag.iter().any(|i| i.id / 1_000_000 == 389));
}

#[test]
fn net_worth_decides_between_an_npc_and_trading() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let item = pricey_item(&env);
    let value = env
        .config
        .economy_value(env.lobby.combat.as_ref().unwrap(), item.id)
        .unwrap();
    // A bot with 100 times the item's value sells it to an NPC ...
    {
        let nat = squad.nat_mut(id);
        nat.bag = Default::default();
        nat.coins = (value * 100).min(2_000_000_000) as u32;
        nat.bag[0] = item;
        nat.inn = Vec::new();
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let nat = squad.nat_mut(id).clone();
    assert!(
        nat.bag.iter().all(|i| i.id != item.id) && nat.inn.iter().all(|i| i.id != item.id),
        "an item worth 1 % of the net worth or less goes to an NPC"
    );
    // (Potions and arrows it bought on the same visit count as money: an archer
    // fills up to 9000 arrows.)
    let supplies: u64 = nat
        .bag
        .iter()
        .filter(|i| matches!(i.id / 1_000_000, 389 | 391))
        .map(|i| env.config.shop_price(i.id).unwrap_or(0) * u64::from(i.count))
        .sum();
    assert!(u64::from(nat.coins) + supplies > value * 100, "and pays");
    // ... a poor one keeps it for trading, in the inn (it is no use to it).
    {
        let nat = squad.nat_mut(id);
        nat.bag = Default::default();
        nat.coins = 1_000;
        nat.bag[0] = item;
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let nat = squad.nat_mut(id).clone();
    assert!(nat.inn.iter().any(|i| i.id == item.id), "stored in the inn");
    assert!(nat.bag.iter().all(|i| i.id != item.id));
    assert!(nat.coins <= 1_000, "nothing sold: {}", nat.coins);
}

#[test]
fn the_inn_keeps_items_across_a_restart_and_gives_them_back() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.natural_names()[0].clone();
    let item = pricey_item(&env);
    {
        let nat = squad.nat_mut(id);
        nat.bag = Default::default();
        nat.coins = 1_000;
        nat.bag[0] = item;
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    let stored: i64 = env
        .lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM natural_bot_inn WHERE name=?1 AND item_id=?2",
            rusqlite::params![name, item.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, 1, "the inn row is written");
    // A new squad (a restart) reads it back; withdrawing frees the slot.
    env.lobby.social.lock().unwrap().hunters.clear();
    let mut again = env.spawn();
    again.wake();
    let benched = again.benched().iter().find(|i| i.name == name).cloned();
    let nat = benched.and_then(|i| i.nat).expect("the character is back");
    assert!(nat.inn.iter().any(|i| i.id == item.id));
    let mut nat = *nat;
    let catalog = env.lobby.combat.as_ref().unwrap();
    let slot = nat.inn.iter().position(|i| i.id == item.id).unwrap();
    assert!(nat.retrieve_for_test(catalog, slot));
    assert!(nat.bag.iter().any(|i| i.id == item.id));
    assert!(nat.inn.iter().all(|i| i.id != item.id));
}

fn player_coins(env: &Env) -> u32 {
    crate::starter::coins(&env.lobby.db.lock().unwrap(), "test", 0).unwrap()
}

fn player_bag(env: &Env) -> [crate::starter::Item; 28] {
    crate::starter::inventory(&env.lobby.db.lock().unwrap(), "test", 0).unwrap()
}

fn bot_rows(env: &Env, name: &str) -> (u32, Vec<(u32, u16)>) {
    let db = env.lobby.db.lock().unwrap();
    let coins = db
        .query_row(
            "SELECT coins FROM natural_bots WHERE name=?1",
            [name],
            |r| r.get(0),
        )
        .unwrap();
    let mut q = db
        .prepare("SELECT item_id,count FROM natural_bot_items WHERE name=?1 AND place='bag'")
        .unwrap();
    let items = q
        .query_map([name], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (coins, items)
}

/// Stands a natural bot next to the player.
fn stand_by_player(env: &Env, squad: &mut Squad, id: u16, now: u64) {
    let pos = env.session.position;
    squad.stand_in_town(
        id,
        f32::from(pos.x) / 10.0 + 0.5,
        f32::from(pos.z) / 10.0,
        now,
    );
    let mut hub = env.lobby.social.lock().unwrap();
    hub.place_hunter(
        id,
        Position {
            x: pos.x + 5,
            ..pos
        },
        true,
    );
    hub.refresh_views();
}

fn bag_without_supplies(env: &Env) -> [crate::starter::Item; 28] {
    let _ = env;
    let mut bag = [crate::starter::Item::default(); 28];
    // Enough potions and arrows that a bot has nothing to shop for.
    bag[24] = item_of(389_010_000, 20);
    bag[25] = item_of(389_016_000, 20);
    bag[26] = item_of(391_010_000, 400);
    bag
}

#[test]
fn a_natural_bot_stands_at_a_stall_a_player_buys_from_it_and_the_sale_survives() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.natural_names()[0].clone();
    let item = pricey_item(&env);
    let catalog = env.lobby.combat.as_ref().unwrap();
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
        nat.coins = 5_000;
    }
    // The stall lists the item at the merchant bots' price for it (never under
    // what an NPC pays), taken from the bot's own bag.
    let character = character_of(&env, &squad, id);
    let rec = squad
        .plan_stall_for_test(&env.config, catalog, &character, id, now)
        .expect("a stall for an item worth trading");
    assert_eq!(rec.prices.len(), 1);
    let (slot, priced, price) = rec.prices[0];
    assert_eq!(priced, item.id);
    assert_eq!(slot, 0);
    let value = env.config.economy_value(catalog, item.id).unwrap();
    assert!(
        price >= 100_000 && u64::from(price) >= value / 2,
        "{price} {value}"
    );
    assert!(rec.until > now);
    stand_by_player(&env, &mut squad, id, now);
    squad.begin_stall(&env.config, id, rec, now);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    run(&env, &mut squad, &mut now, 3);
    assert_eq!(squad.plan_of(id), "stall");
    {
        let hub = env.lobby.social.lock().unwrap();
        let lines = crate::merchant::stall_lines(&hub, id).expect("the stall is open");
        assert_eq!(lines, vec![(item.id, 1, price)]);
    }
    // A player buys it: the item, the player's Noah and the bot's rows move in
    // one transaction.
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_wallets SET coins=?1 WHERE account='test'",
            [price + 1_000],
        )
        .unwrap();
    let [lo, hi] = id.to_le_bytes();
    crate::merchant::process(&env.lobby, env.player, &[0x68, 5, lo, hi]);
    let mut packet = vec![0x68, 6];
    packet.extend(item.id.to_le_bytes());
    packet.extend(1u16.to_le_bytes());
    packet.extend([0, 3]);
    crate::merchant::process(&env.lobby, env.player, &packet);
    assert_eq!(player_coins(&env), 1_000, "the player paid");
    assert_eq!(player_bag(&env)[3].id, item.id);
    let (coins, items) = bot_rows(&env, &name);
    assert_eq!(coins, 5_000 + price, "the bot was paid");
    assert!(items.iter().all(|(i, _)| *i != item.id), "and gave it up");
    // Sold out: the stall closes and the bot logs out with the Noah, and no
    // stale memory writes the sold item back.
    run(&env, &mut squad, &mut now, 6);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    let (coins, items) = bot_rows(&env, &name);
    assert_eq!(coins, 5_000 + price);
    assert!(items.iter().all(|(i, _)| *i != item.id), "no duplicate");
    assert!(squad.natural_ids().is_empty(), "the bot logged out");
    let ident = squad.benched().iter().find(|i| i.name == name).unwrap();
    let nat = ident.nat.as_ref().unwrap();
    assert!(nat.stall.is_none());
    assert_eq!(nat.coins, 5_000 + price);
}

#[test]
fn a_stall_survives_a_restart_and_ends_on_time() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.natural_names()[0].clone();
    let item = pricey_item(&env);
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
    }
    let rec = crate::hunt_bot::StallRec {
        until: now + 30 * 60_000,
        prices: vec![(0, item.id, 300_000)],
    };
    squad.begin_stall(&env.config, id, rec, now);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    env.lobby.social.lock().unwrap().stalls.clear();
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    assert_eq!(again.natural_ids().len(), 1, "it stands again");
    assert_eq!(again.plan_of(again.natural_ids()[0]), "stall");
    {
        let hub = env.lobby.social.lock().unwrap();
        let lines = crate::merchant::stall_lines(&hub, again.natural_ids()[0]).unwrap();
        assert_eq!(lines, vec![(item.id, 1, 300_000)]);
    }
    // It is no grinding: the budget does not run while it stands.
    let before = again.nat_mut(again.natural_ids()[0]).played_ms;
    run(&env, &mut again, &mut later, 20);
    assert_eq!(again.nat_mut(again.natural_ids()[0]).played_ms, before);
    // After its time it logs out (with the item it did not sell).
    later = now + 31 * 60_000;
    run(&env, &mut again, &mut later, 8);
    // (A level-1 account may have taken its place: a stall is not grinding.)
    let ident = again.benched().iter().find(|i| i.name == name).unwrap();
    assert!(ident.nat.as_ref().unwrap().stall.is_none());
    assert!(
        ident
            .nat
            .as_ref()
            .unwrap()
            .bag
            .iter()
            .any(|i| i.id == item.id)
    );
}

#[test]
fn a_natural_bot_buys_an_upgrade_from_another_bots_stall_and_nothing_is_duplicated() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let (seller, buyer) = (ids[0], ids[1]);
    let names = squad.natural_names();
    let catalog = env.lobby.combat.as_ref().unwrap();
    // An item the buyer would wear (an empty or weaker slot).
    let character = character_of(&env, &squad, buyer);
    let level = squad.level_of(buyer);
    squad.nat_mut(buyer).equip = Default::default();
    let mut bases: Vec<u32> = catalog.base_ids().collect();
    bases.sort_unstable();
    let wear = bases
        .into_iter()
        .map(|b| b + 1)
        .find(|&id| {
            catalog.item(id).is_some_and(|(_, e)| e.is_some())
                && crate::trade::tradable(catalog, id).is_ok()
                && !is_stack(catalog, id)
                && squad
                    .nat_mut(buyer)
                    .would_wear(catalog, &character, level, id)
        })
        .expect("a wearable item");
    stand_by_player(&env, &mut squad, seller, now);
    stand_by_player(&env, &mut squad, buyer, now);
    // Let both finish their town visits, then set the scene.
    run(&env, &mut squad, &mut now, 3);
    squad.nat_mut(seller).bag = bag_without_supplies(&env);
    squad.nat_mut(seller).bag[0] = item_of(wear, 1);
    squad.nat_mut(seller).coins = 500;
    squad.nat_mut(buyer).bag = bag_without_supplies(&env);
    squad.nat_mut(buyer).equip = Default::default();
    squad.nat_mut(buyer).coins = 100_000;
    let rec = crate::hunt_bot::StallRec {
        until: now + 3_600_000,
        prices: vec![(0, wear, 10_000)],
    };
    squad.begin_stall(&env.config, seller, rec, now);
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(squad.plan_of(seller), "stall");
    squad.nat_mut(buyer).items_dirty = true;
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    let before = bot_rows(&env, &names[0]).0 + bot_rows(&env, &names[1]).0;
    squad.browse_for_test(&env.config, &env.lobby, now);
    let after = bot_rows(&env, &names[0]).0 + bot_rows(&env, &names[1]).0;
    assert_eq!(before, after, "Noah is conserved");
    assert_eq!(squad.nat_mut(buyer).coins, 90_000);
    assert!(squad.nat_mut(buyer).bag.iter().any(|i| i.id == wear));
    let owners: Vec<_> = names
        .iter()
        .filter(|n| bot_rows(&env, n).1.iter().any(|(i, _)| *i == wear))
        .collect();
    assert_eq!(owners.len(), 1, "exactly one bot owns the item: {owners:?}");
    assert_eq!(owners[0], &names[1]);
    // The seller learns of the sale before anything is saved again.
    run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.nat_mut(seller).coins, 10_500);
    assert!(squad.nat_mut(seller).bag.iter().all(|i| i.id != wear));
}

fn is_stack(catalog: &crate::combat::Catalog, id: u32) -> bool {
    catalog
        .item(id)
        .is_some_and(|(row, _)| crate::combat::integer(row, 23) != 0)
}

#[test]
fn a_natural_bot_resells_what_a_stall_sells_far_under_its_value_but_not_at_market_price() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let (seller, buyer) = (ids[0], ids[1]);
    let names = squad.natural_names();
    let item = pricey_item(&env);
    let catalog = env.lobby.combat.as_ref().unwrap();
    let value = env.config.economy_value(catalog, item.id).unwrap() as u32;
    for (price, bought) in [(value, false), (value * 2 / 5, true)] {
        squad_reset(&mut squad, seller, buyer, item, price, value, &env, now);
        squad.browse_for_test(&env.config, &env.lobby, now);
        let owns = squad.nat_mut(buyer).bag.iter().any(|i| i.id == item.id);
        assert_eq!(owns, bought, "price {price} of value {value}");
        let _ = &names;
        // Reset for the next round.
        squad.nat_mut(buyer).bag = Default::default();
    }
}

#[test]
fn bots_enter_their_room_of_the_war_and_hunt_on_with_their_reward() {
    let Some(env) = natural_env(0, 3) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    let ids = squad.natural_ids();
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO world_town_starts VALUES(84,41,53,218,195,10,30,'test')",
            [],
        )
        .unwrap();
    let names: Vec<String> = squad
        .natural_names()
        .iter()
        .map(|n| n.to_ascii_lowercase())
        .collect();
    let home: Vec<_> = ids
        .iter()
        .map(|&id| squad.war_place_for_test(&env.config, id))
        .map(|p| p.0)
        .collect();
    for &id in &ids[..3] {
        squad.war_queue_for_test(id, now);
    }
    // A player of the same side in the same room.
    let nation = env.lobby.social.lock().unwrap().players[&env.player]
        .s
        .character
        .nation();
    for &id in &ids[..2] {
        squad.set_nation_for_test(id, nation);
    }
    // The third has a stall by the time the rooms form.
    squad.nat_mut(ids[2]).stall = Some(crate::hunt_bot::StallRec {
        until: now + 3_600_000,
        prices: Vec::new(),
    });
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.events.gates.bdw = Some(crate::events::BdwGate {
            signup: false,
            fighting: vec![],
        });
        for name in &names {
            hub.events.bdw_rooms.insert(name.clone(), 5);
        }
    }
    squad.war_tick(&env.config, &env.lobby, now);
    let room = |id: u16| {
        env.lobby.social.lock().unwrap().hunters[&id]
            .session
            .event_room
    };
    for (i, &id) in ids[..2].iter().enumerate() {
        let (zone, plan, _, saved) = squad.war_place_for_test(&env.config, id);
        assert_eq!((zone, plan, room(id)), (84, "war", 5));
        assert_eq!(saved, home[i], "a restart brings it back home");
    }
    assert_eq!(squad.war_place_for_test(&env.config, ids[2]).0, home[2]);
    assert_eq!(room(ids[2]), 0);

    // The player is given a place in the bots' party and keeps it.
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.zone = 84;
        p.s.event_room = 5;
    }
    for i in 0..20 {
        squad.war_tick(&env.config, &env.lobby, now + i * 10);
        human_tick(&env, &mut squad, now + i * 10);
    }
    let seated = |env: &Env| {
        let hub = env.lobby.social.lock().unwrap();
        hub.bot_link.party_of(env.player)
    };
    let party = seated(&env).expect("in the party");
    assert_eq!(squad.humans_in_for_test(party), 1);
    for &id in &ids[..2] {
        let (_, plan, in_party, _) = squad.war_place_for_test(&env.config, id);
        assert_eq!((plan, in_party), ("war", true), "the bots stay in it");
    }

    // Back from the dead a bot is no target for fifteen seconds.
    let gate = |fighting| {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.events.gates.bdw = Some(crate::events::BdwGate {
            signup: false,
            fighting,
        });
    };
    gate(vec![5]);
    let blink = crate::pvp::BLINK_MS;
    // (So is one that just entered the room.)
    let died = now + blink;
    assert!(!squad.war_seen_for_test(&env.lobby, 5, ids[0], now));
    assert!(squad.war_seen_for_test(&env.lobby, 5, ids[0], died));
    squad.war_return_for_test(&env.config, ids[0], died);
    assert!(!squad.war_seen_for_test(&env.lobby, 5, ids[0], died + blink - 1));
    assert!(squad.war_seen_for_test(&env.lobby, 5, ids[1], died));
    assert!(squad.war_seen_for_test(&env.lobby, 5, ids[0], died + blink));
    gate(vec![]);

    // Kills pay national points: 16 alone, a share each in a party of three
    // (two bots and the player).
    let total = |id: u16| {
        let hub = env.lobby.social.lock().unwrap();
        let name = &hub.hunters[&id].session.character.name;
        (
            hub.bot_points.total(name),
            hub.players[&env.player].s.rewards.loyalty,
        )
    };
    let own = 300; // (What its save has.)
    let share = crate::pvp::party_share(16, 3);
    assert_eq!(share, 14);
    for (n, killer) in [(1, ids[0]), (2, env.player)] {
        let kill = crate::bot_points::Kill { killer, gain: 16 };
        env.lobby.social.lock().unwrap().bot_points.kills.push(kill);
        squad.share_points(&env.lobby);
        for &id in &ids[..2] {
            assert_eq!(total(id), (300 + n * share, own + n * share));
        }
    }

    // The room pays and closes.
    let before = squad.nat_mut(ids[0]).coins;
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.events
            .bot_rewards
            .push((names[0].clone(), vec![(379_154_000, 1), (900_002_000, 250)]));
        hub.events.bdw_rooms.clear();
        hub.events.gates.bdw = None;
    }
    squad.war_tick(&env.config, &env.lobby, now + 500);
    for &id in &ids[..2] {
        let (zone, plan, party, _) = squad.war_place_for_test(&env.config, id);
        assert_ne!(zone, 84);
        assert_eq!((plan, party, room(id)), ("hunt", false, 0));
    }
    human_tick(&env, &mut squad, now + 600);
    assert_eq!(seated(&env), None, "the party ends with the war");
    let nat = squad.nat_mut(ids[0]);
    let held: Vec<u32> = nat.bag.iter().map(|i| i.id).collect();
    assert_eq!(held.iter().filter(|&&id| id == 379_154_000).count(), 1);
    assert_eq!(nat.coins, before);
    assert!(!held.contains(&900_002_000), "points are no item");
    let name = names[0].clone();
    let won = 300 + 2 * share + 250;
    assert_eq!(
        env.lobby.social.lock().unwrap().bot_points.total(&name),
        won
    );

    // Alone it wins all; the points, the rank and the symbol are saved.
    let kill = crate::bot_points::Kill {
        killer: ids[0],
        gain: 32,
    };
    env.lobby.social.lock().unwrap().bot_points.kills.push(kill);
    squad.share_points(&env.lobby);
    crate::hunt_bot::save(&env.lobby, &env.config, &mut squad, false);
    let clock = chrono::Local::now().naive_local();
    crate::np_ranks::tick(&env.lobby, clock, true).unwrap();
    let mut book = crate::bot_points::Book::default();
    book.load(&env.lobby.db.lock().unwrap()).unwrap();
    let points = book.get(&name).unwrap().clone();
    assert_eq!((points.total, points.monthly), (won + 32, won + 32 - 300));
    assert!(points.ranks.0.is_some() && points.ranks.1.is_some());
    assert_eq!(
        env.lobby.social.lock().unwrap().hunters[&ids[0]]
            .session
            .np_rank,
        crate::np_ranks::symbol_bytes(points.ranks)
    );
}

/// Three bots of each nation that may go to Ronark Land and one of each that may not.
fn ronark_env() -> Option<(Env, Squad, Vec<u16>, u64)> {
    ronark_env_of(8, 6)
}

/// So many bots, the first `strong` of them above level 60.
fn ronark_env_of(count: usize, strong: usize) -> Option<(Env, Squad, Vec<u16>, u64)> {
    let mut env = natural_env_with(0, 16, Some(40))?;
    with_economy(&mut env);
    env.config.terrain = std::sync::Arc::new(Terrain::load(&reko_common::game_dir(), &[71]));
    if !env.config.terrain.has_zone(71) {
        return None;
    }
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
        if squad.natural_ids().len() >= count {
            break;
        }
    }
    let mut ids = squad.natural_ids();
    assert!(ids.len() >= count, "{} natural bots logged in", ids.len());
    ids.truncate(count);
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO world_town_starts VALUES(71,1380,1090,630,920,10,10,'test')",
            [],
        )
        .unwrap();
    for (n, &id) in ids.iter().enumerate() {
        let level = if n < strong { 62 } else { 59 };
        squad.field_level_for_test(id, 1 + (n % 2) as u8, level, now);
    }
    Some((env, squad, ids, now))
}

#[test]
fn bots_spend_their_break_in_ronark_land_and_come_home_unharmed() {
    let Some((env, mut squad, ids, mut now)) = ronark_env() else {
        return;
    };
    let places = |squad: &Squad| -> Vec<(u8, String, u8)> {
        ids.iter()
            .map(|&id| squad.war_place_for_test(&env.config, id))
            .map(|(zone, plan, _, saved)| (zone, plan.to_owned(), saved))
            .collect()
    };
    let home = places(&squad);
    let coins: Vec<u32> = ids.iter().map(|&id| squad.nat_mut(id).coins).collect();
    // Nobody goes before the time has come.
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    assert_eq!(places(&squad), home);
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    let out = places(&squad);
    for (n, p) in out.iter().enumerate() {
        let there = (71, "war".to_owned(), home[n].0);
        assert_eq!(p, if n < 6 { &there } else { &home[n] }, "bot {n}");
    }
    // The save tells where they are until they are back.
    let away = |squad: &mut Squad, now: u64| -> i64 {
        squad.save_away(&env.lobby, now);
        let db = env.lobby.db.lock().unwrap();
        let sql = "SELECT count(*) FROM natural_bot_away WHERE zone=71 AND x>100";
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(away(&mut squad, now), 6);
    // A player there can fight them, one elsewhere cannot.
    {
        let hub = env.lobby.social.lock().unwrap();
        assert!(crate::pvp::opponent(&hub, ids[0]).is_some());
        assert!(crate::pvp::opponent(&hub, ids[6]).is_none());
    }
    // One dies there and returns at its nation's town.
    let xp = squad.field_bots_for_test().2;
    squad.field_kill_for_test(ids[0]);
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(
        squad.field_bots_for_test().2,
        xp,
        "a death there costs nothing"
    );
    // The zone closes for a war: home, whole, and the break they were due.
    env.lobby.social.lock().unwrap().events.gates.war = Some(crate::events::WarGate {
        zone: 61,
        entry_open: false,
        loser: None,
        level_min: 1,
        level_max: 80,
        nation_cap: 10,
        np_kill: 0,
        np_death: 0,
        lockout: vec![71],
    });
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    // (The two that stayed may be on their way to their homeland by now: no spot
    // here is of their level.)
    assert_eq!(places(&squad)[..6], home[..6]);
    assert_eq!(away(&mut squad, now + 60_000), 0);
    for (n, &id) in ids.iter().enumerate() {
        assert_eq!(squad.nat_mut(id).coins, coins[n]);
        let (_, _, party, ends) = squad.field_after_for_test(id);
        assert!(!party && (n >= 6 || ends <= now));
    }
    let hub = env.lobby.social.lock().unwrap();
    assert!(crate::pvp::opponent(&hub, ids[0]).is_none());
}

#[test]
fn a_whole_party_hunts_in_ronark_land_for_experience_and_goes_back_to_its_spots() {
    // Owner rule: not everybody of level 60 and more in one place.
    let Some((env, mut squad, ids, now)) = ronark_env_of(8, 8) else {
        return;
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.set_nation_for_test(id, 1);
        squad.field_job_for_test(id, if n == 0 { 4 } else { 1 });
        squad.field_session_for_test(id, now + 5 * 3_600_000);
    }
    let there = |squad: &Squad| {
        ids.iter()
            .filter(|&&id| squad.war_place_for_test(&env.config, id).0 == 71)
            .count()
    };
    // Bots alone do not go, nor anybody while the bots' PvP is off.
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    squad.grind_soon_for_test();
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 31_000);
    assert_eq!(there(&squad), 0);
    squad.make_party_for_test(&env.config, &ids, now);
    let switch = |off: bool| env.lobby.social.lock().unwrap().events.gates.bot_pvp_off = off;
    switch(true);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 62_000);
    assert_eq!(there(&squad), 0);
    switch(false);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 93_000);
    assert_eq!(there(&squad), 8, "{:?}", squad.field_report_for_test());
    let parties = squad.grinders_for_test();
    assert_eq!(parties.len(), 1);
    let (nation, members, until) = parties[0];
    assert_eq!((nation, members), (1, 8));
    assert!((60 * 60_000..=120 * 60_000).contains(&(until - now - 93_000)));
    // No enemy is about: it stays all the same.
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 300_000);
    assert_eq!(there(&squad), 8);
    // Its time is up: home, and its session goes on.
    squad.field_tick(&env.world, &env.config, &env.lobby, until + 61_000);
    assert_eq!(there(&squad), 0);
    for &id in &ids {
        assert_eq!(squad.field_after_for_test(id).3, now + 5 * 3_600_000);
    }
    assert!(squad.grinders_for_test().is_empty());
}

#[test]
fn a_party_with_a_priest_goes_to_bifrost_even_from_ronark_land() {
    let Some((mut env, mut squad, ids, now)) = ronark_env() else {
        return;
    };
    let mut terrain = Terrain::load(&reko_common::game_dir(), &[31, 71]);
    Config::open_bifrost_for_test(&mut terrain);
    env.config.terrain = std::sync::Arc::new(terrain);
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO world_town_starts VALUES(31,78,730,245,950,10,10,'test')",
            [],
        )
        .unwrap();
    let there = |squad: &Squad, zone: u8| {
        ids.iter()
            .filter(|&&id| squad.war_place_for_test(&env.config, id).0 == zone)
            .count()
    };
    let home: Vec<u8> = ids
        .iter()
        .map(|&id| squad.war_place_for_test(&env.config, id).0)
        .collect();
    let go = |squad: &mut Squad, zone: u8, now: u64| {
        squad.fields_soon_for_test(zone, now);
        squad.field_tick(&env.world, &env.config, &env.lobby, now);
        squad.field_tick(&env.world, &env.config, &env.lobby, now + 500);
    };
    // Six of them are out in Ronark Land.
    go(&mut squad, 71, now);
    assert_eq!(there(&squad, 71), 6);
    // Level 62 and 59: too low.
    go(&mut squad, 31, now + 40_000);
    assert_eq!(there(&squad, 31), 0);
    // One nation's worth of level 66, but nobody heals.
    for (n, &id) in ids.iter().enumerate() {
        squad.set_nation_for_test(id, 1);
        squad.field_job_for_test(id, if n == 1 { 2 } else { 1 });
        squad.field_raise_for_test(id, 66);
    }
    go(&mut squad, 31, now + 80_000);
    assert_eq!(there(&squad, 31), 0);
    squad.field_job_for_test(ids[0], 4);
    go(&mut squad, 31, now + 120_000);
    assert_eq!(there(&squad, 31), 8, "{:?}", squad.field_report_for_test());
    assert_eq!(there(&squad, 71), 0);
    // Home again, to where they came from before Ronark Land.
    env.lobby.social.lock().unwrap().events.gates.bot_pvp_off = true;
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 121_000);
    for (n, &id) in ids.iter().enumerate() {
        let (zone, plan, _, _) = squad.war_place_for_test(&env.config, id);
        assert_eq!((zone, plan), (home[n], "hunt"), "bot {n}");
    }
}

#[test]
fn switching_pvp_off_brings_the_bots_home_and_on_lets_them_go_again() {
    let Some((env, mut squad, ids, now)) = ronark_env() else {
        return;
    };
    let there = |squad: &Squad| {
        ids.iter()
            .filter(|&&id| squad.war_place_for_test(&env.config, id).0 == 71)
            .count()
    };
    let switch = |off: bool| env.lobby.social.lock().unwrap().events.gates.bot_pvp_off = off;
    switch(true);
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 90_000);
    assert_eq!(there(&squad), 0, "nobody goes while it is off");
    switch(false);
    squad.fields_soon_for_test(71, now + 100_000);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 100_000);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 190_000);
    assert_eq!(there(&squad), 6);
    switch(true);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 191_000);
    assert_eq!(there(&squad), 0, "all come home at once");
    switch(false);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 192_000);
    assert_eq!(there(&squad), 6, "and go again without waiting");
}

#[test]
fn a_party_comes_to_take_the_boss_the_enemy_fights() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(14, 14) else {
        return;
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.field_job_for_test(id, if n < 2 { 4 } else { 1 });
    }
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    let boss = MobView {
        id: 20_000,
        zone: 71,
        hp: 100_000,
        max_hp: 100_000,
        level: 70,
        respawn_seconds: 7_200,
        ..env.world.hunt_view(&[21]).remove(0)
    };
    // (Neither may start on one itself in this outing.)
    let goes = squad.field_boss_for_test(&env.config, &boss, now);
    assert_eq!(goes, [[false, true], [false, false]]);
}

/// Owner rule: nobody stands there to be killed, however many they are.
#[test]
fn a_bot_before_a_crowd_fights_back_and_a_priest_steps_aside() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(14, 14) else {
        return;
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.field_job_for_test(id, if n < 2 { 4 } else { 1 });
    }
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    let like = env.world.hunt_view(&[21]).remove(0);
    let mut does = |n: usize, far: f32, hit: bool| {
        squad.field_cornered_for_test(&env.config, ids[n], &like, (far, hit), now)
    };
    // Ten far off are left alone, by whoever is not hit.
    assert!(!does(2, 25.0, false).0);
    assert!(does(2, 25.0, true).0, "it goes for who hits it");
    assert!(does(2, 45.0, true).0, "from afar too");
    assert!(does(2, 8.0, false).0, "they are upon it");
    assert_eq!(does(0, 5.0, true), (false, true), "a priest steps aside");
    assert_eq!(does(0, 40.0, true), (false, true), "from an archer too");
}

#[test]
fn no_party_out_there_stands_still_for_good() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(14, 14) else {
        return;
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.field_job_for_test(id, if n < 2 { 4 } else { 1 });
    }
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    squad.field_priests_lead_for_test();
    assert_eq!(squad.field_leads_for_test(), [4, 4]);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 500);
    assert_eq!(
        squad.field_leads_for_test(),
        [1, 1],
        "a fighter leads again"
    );
    // Pushed onto closed ground a bot finds its way back.
    let [all, walk] = squad.field_step_out_for_test(&env.config, now + 1_000);
    assert!(all >= 2 && walk == all, "{walk} of {all}");
}

#[test]
fn bots_leave_ronark_land_when_no_enemy_is_left() {
    let Some((env, mut squad, ids, now)) = ronark_env() else {
        return;
    };
    let zone = |squad: &Squad, n: usize| squad.war_place_for_test(&env.config, ids[n]).0;
    squad.fields_soon_for_test(71, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 90_000);
    assert!((0..6).all(|n| zone(&squad, n) == 71));
    // The second nation goes home; the first waits a minute, then goes too.
    squad.field_leave_for_test(2);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 100_000);
    assert!((0..6).all(|n| (zone(&squad, n) == 71) == (n % 2 == 0)));
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 101_000);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 140_000);
    assert!((0..6).all(|n| (zone(&squad, n) == 71) == (n % 2 == 0)));
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 162_000);
    assert!((0..6).all(|n| zone(&squad, n) != 71));
}

#[test]
fn a_bot_with_plenty_of_noah_buys_a_red_chest_from_a_poor_ones_stall() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let chest = crate::starter::Item {
        flag: 0,
        id: 379_154_000,
        count: 1,
        durability: 1,
    };
    // (`squad_reset` gives the buyer five times the value in Noah.)
    for (value, bought) in [(1_500_000, false), (2_000_000, true)] {
        squad_reset(
            &mut squad, ids[0], ids[1], chest, 2_200_000, value, &env, now,
        );
        squad.browse_for_test(&env.config, &env.lobby, now);
        let owns =
            |squad: &mut Squad, id: u16| squad.nat_mut(id).bag.iter().any(|i| i.id == chest.id);
        assert_eq!(owns(&mut squad, ids[1]), bought, "Noah {}", value * 5);
        if bought {
            assert_eq!(squad.nat_mut(ids[1]).coins, value * 5 - 2_200_000);
        }
    }
}

#[test]
fn the_rich_buy_a_poor_bots_fragments_one_after_the_other() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let stack = crate::starter::Item {
        flag: 0,
        id: 389_160_000,
        count: 5,
        durability: 1,
    };
    squad_reset(
        &mut squad, ids[0], ids[1], stack, 1_000_000, 2_200_000, &env, now,
    );
    // Eleven million: the first is a tenth of it at most, the second too, the
    // third no longer.
    for _ in 0..4 {
        squad.browse_for_test(&env.config, &env.lobby, now);
        now += 6_000;
    }
    let units = |squad: &mut Squad, id: u16| -> Vec<u16> {
        let bag = &squad.nat_mut(id).bag;
        bag.iter()
            .filter(|i| i.id == stack.id)
            .map(|i| i.count)
            .collect()
    };
    assert_eq!(units(&mut squad, ids[1]), [2], "on one stack");
    assert_eq!(squad.nat_mut(ids[1]).coins, 9_000_000);
}

#[allow(clippy::too_many_arguments)]
fn squad_reset(
    squad: &mut Squad,
    seller: u16,
    buyer: u16,
    item: crate::starter::Item,
    price: u32,
    value: u32,
    env: &Env,
    now: u64,
) {
    {
        let nat = squad.nat_mut(seller);
        nat.bag = bag_without_supplies(env);
        nat.bag[0] = item;
        nat.coins = 500;
        nat.stall = None;
    }
    {
        let nat = squad.nat_mut(buyer);
        nat.bag = bag_without_supplies(env);
        nat.equip = Default::default();
        nat.coins = value.saturating_mul(5);
    }
    stand_by_player(env, squad, seller, now);
    stand_by_player(env, squad, buyer, now);
    squad.begin_stall(
        &env.config,
        seller,
        crate::hunt_bot::StallRec {
            until: now + 3_600_000,
            prices: vec![(0, item.id, price)],
        },
        now,
    );
    squad.save_now(&env.config, &env.lobby);
    let mut hub = env.lobby.social.lock().unwrap();
    hub.stalls.clear();
    let lines = squad.lines_for_test(seller);
    crate::merchant::open_natural(&mut hub, seller, &lines, b"");
}

/// Adds a one-scroll upgrade of the test sword (+1 to +2, certain, 100 Noah).
fn with_sword_recipe(env: &Env, chain: bool) {
    with_piece_recipe(env, 110110001, chain);
}

/// Adds a certain one-scroll upgrade (100 Noah) of `id` to the next plus, and
/// with `chain` one of that to the next as well.
fn with_piece_recipe(env: &Env, id: u32, chain: bool) {
    let db = env.lobby.db.lock().unwrap();
    db.execute(
        "INSERT OR IGNORE INTO world_upgrade_item_types VALUES(?1,3,0)",
        [id / 1000 * 1000],
    )
    .unwrap();
    for (n, origin) in [id % 100000, (id + 1) % 100000]
        .into_iter()
        .take(if chain { 2 } else { 1 })
        .enumerate()
    {
        let mut row = serde_json::json!({
            "nIndex": 100000 + n, "nNPCNum": 5001, "nOriginType": -1, "nOriginItem": origin,
            "nReqItem1": SCROLL, "nReqNoah": 100, "bRateType": 3, "nGenRate": 10000,
            "nGiveItem": 1
        });
        for i in 2..=8 {
            row[format!("nReqItem{i}")] = 0.into();
        }
        db.execute(
            "INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',?1,?2)",
            rusqlite::params![100000 + n, row.to_string()],
        )
        .unwrap();
    }
}

/// The worn item of a slot in the bot's saved rows.
fn equip_row(env: &Env, name: &str, slot: usize) -> Option<u32> {
    env.lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT item_id FROM natural_bot_items WHERE name=?1 AND place='equip' AND slot=?2",
            rusqlite::params![name, slot],
            |r| r.get(0),
        )
        .ok()
}

#[test]
fn a_bot_buys_the_upgrade_scroll_from_a_cheaper_stall_else_from_the_npc_shop() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_sword_recipe(&env, false);
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let (seller, buyer) = (ids[0], ids[1]);
    let names = squad.natural_names();
    let catalog = env.lobby.combat.as_ref().unwrap();
    // (No tariff is set, so the shop asks the unit price.)
    let shop = crate::merchant_bot::npc_unit_price(catalog, SCROLL).expect("a priced scroll");
    let start = 50_000_000u32;
    let scrolls = crate::starter::Item {
        count: 3,
        durability: 1,
        ..item_of(SCROLL, 3)
    };
    for (stall_price, from_stall) in [(shop - 1, true), (shop + 1, false), (shop, false)] {
        squad_reset(
            &mut squad,
            seller,
            buyer,
            scrolls,
            stall_price as u32,
            0,
            &env,
            now,
        );
        let (seller_before, _) = bot_rows(&env, &names[0]);
        {
            let nat = squad.nat_mut(buyer);
            nat.coins = start;
            nat.equip = Default::default();
            nat.equip[6] = item_of(110110001, 1);
        }
        squad.save_now(&env.config, &env.lobby);
        let buyer_before = bot_rows(&env, &names[1]).0;
        squad.upgrade_for_test(&env.config, &env.lobby, now);
        // The upgrade is saved with the bot (shop path too), not only held in memory
        // (the tick applies the sale to the seller's memory before it saves).
        squad.apply_sales_for_test(&env.lobby);
        squad.save_now(&env.config, &env.lobby);
        assert_eq!(
            equip_row(&env, &names[1], 6),
            Some(110110002),
            "saved, price {stall_price}"
        );
        let nat = squad.nat_mut(buyer);
        assert_eq!(nat.equip[6].id, 110110002, "price {stall_price}");
        assert!(
            nat.bag.iter().all(|i| i.id != SCROLL),
            "the scroll is used, not kept"
        );
        let paid = u64::from(start - nat.coins);
        let (seller_after, seller_items) = bot_rows(&env, &names[0]);
        let listed = seller_items
            .iter()
            .find(|(id, _)| *id == SCROLL)
            .map_or(0, |(_, n)| *n);
        if from_stall {
            assert_eq!(paid, stall_price + 100);
            assert_eq!(u64::from(seller_after - seller_before), stall_price);
            assert_eq!(listed, 2, "the listing lost exactly one scroll");
            // Noah of both bots is conserved but for the anvil's 100.
            assert_eq!(
                u64::from(seller_after) + u64::from(buyer_before) - paid,
                u64::from(seller_before) + u64::from(buyer_before) - 100
            );
            let hub = env.lobby.social.lock().unwrap();
            assert_eq!(crate::merchant::offers(&hub, 21)[0].count, 2);
        } else {
            assert_eq!(paid, shop + 100, "price {stall_price}");
            assert_eq!(seller_after, seller_before, "the stall is untouched");
            assert_eq!(listed, 3);
        }
    }
}

#[test]
fn a_bot_buys_two_scrolls_from_one_stack_in_one_visit() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_sword_recipe(&env, true);
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let (seller, buyer) = (ids[0], ids[1]);
    let names = squad.natural_names();
    let catalog = env.lobby.combat.as_ref().unwrap();
    let shop = crate::merchant_bot::npc_unit_price(catalog, SCROLL).expect("a priced scroll");
    let price = shop - 10;
    let scrolls = crate::starter::Item {
        durability: 1,
        ..item_of(SCROLL, 3)
    };
    squad_reset(
        &mut squad,
        seller,
        buyer,
        scrolls,
        price as u32,
        0,
        &env,
        now,
    );
    let seller_before = bot_rows(&env, &names[0]).0;
    {
        let nat = squad.nat_mut(buyer);
        nat.coins = 100_000_000;
        nat.equip = Default::default();
        nat.equip[6] = item_of(110110001, 1);
    }
    squad.upgrade_for_test(&env.config, &env.lobby, now);
    let nat = squad.nat_mut(buyer);
    assert_eq!(nat.equip[6].id, 110110003, "two upgrades in one visit");
    let (seller_after, items) = bot_rows(&env, &names[0]);
    assert_eq!(u64::from(seller_after - seller_before), 2 * price);
    assert_eq!(
        items.iter().find(|(id, _)| *id == SCROLL).map(|i| i.1),
        Some(1)
    );
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(crate::merchant::offers(&hub, 21)[0].count, 1);
}

/// A kind 24 NPC at Moradon, and a type 8 object row under it, so that the
/// economy has a real anvil standing at (x, z) metres.
fn with_anvil_object(env: &mut Env, x: f64, z: f64) {
    let merchant = crate::shops::merchant(crate::population::Spawn {
        id: 300,
        monster: false,
        position: Position {
            zone: 21,
            x: 0,
            z: 0,
            y: 0,
        },
        prototype: 5001,
        appearance: 0,
        name: "Anvil".into(),
        kind: 24,
        group: 0,
        nation: 0,
        level: 1,
        size: 100,
        weapons: [0, 0],
        direction: 0,
        bounds: [0; 4],
        hp: 1,
        armor: 0,
        resistance: [0; 6],
        respawn_ms: 0,
        regen_type: 0,
        move_type: 0,
        route: None,
    });
    let db = env.lobby.db.lock().unwrap();
    db.execute(
        "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',2105001,?1)",
        [
            serde_json::json!({"Type": "8", "PosX": x.to_string(), "PosZ": z.to_string()})
                .to_string(),
        ],
    )
    .unwrap();
    env.config
        .load_economy(&db, env.lobby.combat.as_ref().unwrap(), Some(&[merchant]));
}

#[test]
fn a_bot_far_from_the_anvil_walks_there_and_upgrades_on_arrival() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_sword_recipe(&env, false);
    // The Moradon anvil of the supplied data.
    with_anvil_object(&mut env, 337.9, 389.9);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item_of(SCROLL, 1);
        nat.equip = Default::default();
        nat.equip[6] = item_of(110110001, 1);
        nat.coins = 3_000_000;
    });
    squad.set_anvil_for_test(id, 0, "visit", (330.0, 405.0));
    env.move_player(Position {
        zone: 21,
        x: 3379,
        z: 3899,
        y: 0,
    });
    squad.arm_anvil_for_test(id);
    let mut last = squad.dm_for_test(id);
    let (mut longest, mut walked) = (0.0f32, 0.0f32);
    let mut upgraded_at = None;
    for tick in 0..200 {
        // Region effects must still reach a player whose actor view was reset.
        env.lobby.social.lock().unwrap().reset_view(env.player);
        squad.anvil_step_for_test(&env.config, &env.lobby, now);
        // (Checked before the next tick: a sword may not suit the bot's class.)
        if squad.natural_data(id).equip[6].id == 110110002 {
            upgraded_at = Some(tick);
            break;
        }
        run(&env, &mut squad, &mut now, 1);
        let here = squad.dm_for_test(id);
        let step = (here.0 - last.0).hypot(here.1 - last.1);
        longest = longest.max(step);
        walked += step;
        last = here;
    }
    assert!(upgraded_at.is_some(), "the upgrade follows the walk");
    assert!(
        env.queue().contains(&vec![0x33, 8, 1, 44, 1]),
        "the nearby player receives the successful anvil effect"
    );
    // It walked (many small steps, never a jump of more than a few metres)
    // and stands within the player's range of the anvil when it upgrades.
    assert!(walked > 50.0, "walked {walked} dm");
    assert!(longest <= 80.0, "longest step {longest} dm");
    let here = squad.dm_for_test(id);
    let anvil = Position {
        zone: 21,
        x: 3379,
        z: 3899,
        y: 0,
    };
    let at = Position {
        zone: 21,
        x: here.0 as u16,
        z: here.1 as u16,
        y: 0,
    };
    assert!(crate::upgrading::anvil_in_range(at, anvil), "{here:?}");
}

#[test]
fn anvil_bots_return_through_the_trusted_moradon_exit() {
    let Some(env) = shipped(1) else {
        return;
    };
    if !env.config.terrain.has_zone(21) {
        return;
    }
    env.config.set_natural_wanted(1);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    for at in [(337.9, 392.9), (340.9, 389.9)] {
        squad.set_anvil_for_test(id, 0, "hunt", at);
        assert!(
            squad.anvil_return_route_for_test(&env.config, id, now),
            "the bot at {at:?} routes through the town start and exits"
        );
    }
}

#[test]
fn a_bot_upgrade_notice_reaches_other_zones_once_after_the_save() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_piece_recipe(&env, 110110007, false);
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.name_of_for_test(id);
    squad.natural_set_progress(id, 10, 0);
    squad.set_place_for_test(id, 21, 10);
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item_of(SCROLL, 1);
        nat.equip = Default::default();
        nat.equip[6] = item_of(110110007, 1);
        nat.coins = 3_000_000;
    });
    let market = squad.town_start_for_test(&env.config, id).unwrap();
    squad.set_anvil_for_test(id, 0, "hunt", market);
    squad.arm_anvil_for_test(id);
    env.move_player(Position {
        zone: 2,
        ..env.session.position
    });
    env.queue();
    squad.anvil_step_for_test(&env.config, &env.lobby, now);
    let message = format!("{name} has succeeded to upgrade Dagger (+8).");
    let packet = crate::operator_chat::notice(message.as_bytes());
    assert_eq!(squad.natural_data(id).equip[6].id, 110110008);
    assert!(!env.queue().contains(&packet));
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_upgrade_save BEFORE INSERT ON natural_bot_items
         BEGIN SELECT RAISE(ABORT, 'test save failure'); END;",
        )
        .unwrap();
    hunt_bot::save(&env.lobby, &env.config, &mut squad, true);
    assert!(!env.queue().contains(&packet));
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_upgrade_save")
        .unwrap();
    hunt_bot::save(&env.lobby, &env.config, &mut squad, true);
    assert_eq!(equip_row(&env, &name, 6), Some(110110008));
    assert_eq!(env.queue().iter().filter(|p| **p == packet).count(), 1);
    hunt_bot::save(&env.lobby, &env.config, &mut squad, true);
    assert!(!env.queue().contains(&packet));
}

#[test]
fn a_bot_in_town_between_hunts_upgrades_and_a_dropped_flag_backs_off() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_sword_recipe(&env, false);
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 10, 0);
    squad.set_place_for_test(id, 21, 10);
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item_of(SCROLL, 1);
        nat.equip[6] = item_of(110110001, 1);
        nat.coins = 3_000_000;
    });
    // In the market (the town start), hunting: the in-place visit upgrades.
    let market = squad
        .town_start_for_test(&env.config, id)
        .unwrap_or((330.0, 405.0));
    squad.set_anvil_for_test(id, 0, "hunt", market);
    squad.arm_anvil_for_test(id);
    squad.anvil_step_for_test(&env.config, &env.lobby, now);
    assert_eq!(squad.anvil_state_for_test(id).0, 0, "no back-off");
    assert_eq!(squad.natural_data(id).equip[6].id, 110110002);
    // A flag of a bot far out in the fields is dropped, with a back-off.
    squad.set_anvil_for_test(id, 0, "hunt", (3000.0, 3000.0));
    squad.arm_anvil_for_test(id);
    squad.anvil_step_for_test(&env.config, &env.lobby, now);
    assert_eq!(
        squad.anvil_state_for_test(id).0,
        hunt_bot::ANVIL_BACKOFF_CHECKS
    );
}

#[test]
fn the_anvil_back_off_skips_exactly_its_checks_and_then_a_trip_is_allowed() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    // A visit that upgraded nothing sets the back-off; the gear checks that
    // follow take it down one by one, and the one after them is free.
    squad.set_anvil_for_test(id, hunt_bot::ANVIL_BACKOFF_CHECKS, "hunt", (3000.0, 3000.0));
    let checks: Vec<bool> = (0..5).map(|_| squad.take_backoff_for_test(id)).collect();
    assert_eq!(checks, [true, true, true, false, false]);
    assert_eq!(hunt_bot::ANVIL_BACKOFF_CHECKS, 3);
}

#[test]
fn a_bot_out_of_potions_walks_to_a_shop_and_restocks_with_its_own_noah() {
    for shops in [false, true] {
        let Some(mut env) = natural_env(0, 1) else {
            return;
        };
        if shops {
            with_economy(&mut env);
        }
        let mut squad = env.spawn();
        squad.wake();
        let mut now = skills::now_ms();
        log_natural_in(&env, &mut squad, &mut now, 1);
        let id = squad.natural_ids()[0];
        {
            let nat = squad.nat_mut(id);
            nat.bag = Default::default();
            nat.coins = 5_000;
        }
        squad.allow_supply_trip(id);
        squad.nat_mut(id).stall = None;
        run(&env, &mut squad, &mut now, 20);
        // With shops in the world it leaves its spot for a town; without
        // them (no economy) nothing changes.
        assert_eq!(
            squad.plan_of(id),
            if shops { "visit" } else { "hunt" },
            "shops: {shops}"
        );
    }
}

#[test]
fn a_bot_with_noah_buys_a_wearable_upgrade_from_the_shop() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = 400_000;
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let nat = squad.nat_mut(id).clone();
    let worn = nat.equip.iter().filter(|i| i.id != 0).count();
    assert!(worn > 0, "it bought and wore something: {:?}", nat.equip);
    assert!(nat.coins < 400_000);
    // At most 60 % of its Noah went on one piece of gear and 35 % on supplies.
    assert!(400_000 - nat.coins <= 400_000 * 95 / 100);
}

/// Puts a natural bot's stall up (its goods in bag slot 0) next to the player
/// and returns the price.
fn open_stall(
    env: &Env,
    squad: &mut Squad,
    now: &mut u64,
    id: u16,
    item: crate::starter::Item,
    coins: u32,
    price: u32,
) {
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(env);
        nat.bag[0] = item;
        nat.coins = coins;
    }
    stand_by_player(env, squad, id, *now);
    squad.begin_stall(
        &env.config,
        id,
        crate::hunt_bot::StallRec {
            until: *now + 3_600_000,
            prices: vec![(0, item.id, price)],
        },
        *now,
    );
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    run(env, squad, now, 3);
    assert_eq!(squad.plan_of(id), "stall");
}

fn player_buys(env: &Env, seller: u16, item: u32, price: u32) {
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE character_wallets SET coins=?1 WHERE account='test'",
            [price + 1_000],
        )
        .unwrap();
    let [lo, hi] = seller.to_le_bytes();
    crate::merchant::process(&env.lobby, env.player, &[0x68, 5, lo, hi]);
    let mut packet = vec![0x68, 6];
    packet.extend(item.to_le_bytes());
    packet.extend(1u16.to_le_bytes());
    packet.extend([0, 3]);
    crate::merchant::process(&env.lobby, env.player, &packet);
}

#[test]
fn a_sale_landing_as_the_seller_logs_out_reaches_its_bench_entry_and_never_another_bot() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let names = squad.natural_names();
    let (seller, other) = (ids[0], ids[1]);
    let item = pricey_item(&env);
    open_stall(&env, &mut squad, &mut now, seller, item, 5_000, 250_000);
    let other_coins = squad.nat_mut(other).coins;
    player_buys(&env, seller, item.id, 250_000);
    assert_eq!(player_coins(&env), 1_000);
    // The squad has not seen the sale: the bot logs out with a stale bag and
    // Noah, and its stall closes.
    squad.finish_logout_for_test(&env.config, seller, now);
    env.lobby.social.lock().unwrap().remove_hunter(seller);
    squad.apply_sales_for_test(&env.lobby);
    let bench = squad.benched().iter().find(|i| i.name == names[0]).unwrap();
    let nat = bench.nat.as_ref().unwrap();
    assert_eq!(nat.coins, 255_000, "the Noah is not lost");
    assert!(nat.bag.iter().all(|i| i.id != item.id), "nor the item kept");
    assert_eq!(
        squad.nat_mut(other).coins,
        other_coins,
        "no other bot is touched"
    );
    // What a later save writes agrees with the rows the purchase wrote.
    squad.save_now(&env.config, &env.lobby);
    let (coins, items) = bot_rows(&env, &names[0]);
    assert_eq!(coins, 255_000);
    assert!(items.iter().all(|(i, _)| *i != item.id), "no duplicate");
}

#[test]
fn a_sale_names_its_seller_so_a_reused_slot_is_never_credited() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let names = squad.natural_names();
    let item = pricey_item(&env);
    squad.nat_mut(ids[0]).bag[5] = item;
    let before = [squad.nat_mut(ids[0]).coins, squad.nat_mut(ids[1]).coins];
    // A sale of the second bot arrives: only the second bot changes.
    env.lobby
        .social
        .lock()
        .unwrap()
        .nat_sales
        .push(crate::social::NatSale {
            name: names[1].to_ascii_uppercase(),
            slot: 5,
            item: item.id,
            count: 1,
            cost: 777,
        });
    squad.apply_sales_for_test(&env.lobby);
    assert_eq!(squad.nat_mut(ids[0]).coins, before[0]);
    assert!(squad.nat_mut(ids[0]).bag.iter().any(|i| i.id == item.id));
    assert_eq!(squad.nat_mut(ids[1]).coins, before[1] + 777);
}

#[test]
fn a_sale_adds_its_price_to_the_bots_noah_whatever_the_rows_hold() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.natural_names()[0].clone();
    let item = pricey_item(&env);
    open_stall(&env, &mut squad, &mut now, id, item, 5_000, 250_000);
    // Noah earned since the last write is in memory only.
    squad.nat_mut(id).coins += 1_234;
    player_buys(&env, id, item.id, 250_000);
    let (coins, _) = bot_rows(&env, &name);
    assert_eq!(coins, 255_000, "the rows got the delta");
    squad.apply_sales_for_test(&env.lobby);
    assert_eq!(squad.nat_mut(id).coins, 256_234, "memory got the delta too");
    squad.save_now(&env.config, &env.lobby);
    assert_eq!(bot_rows(&env, &name).0, 256_234);
}

#[test]
fn a_purchase_writes_the_buyers_whole_state_in_its_transaction() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    let names = squad.natural_names();
    let (seller, buyer) = (ids[0], ids[1]);
    let item = pricey_item(&env);
    let value = env
        .config
        .economy_value(env.lobby.combat.as_ref().unwrap(), item.id)
        .unwrap() as u32;
    open_stall(&env, &mut squad, &mut now, seller, item, 500, value * 2 / 5);
    // The buyer holds unsaved changes: a bag item and Noah it earned.
    {
        let nat = squad.nat_mut(buyer);
        nat.bag = bag_without_supplies(&env);
        nat.bag[10] = item_of(110110001, 1);
        nat.equip = Default::default();
        nat.coins = value.saturating_mul(5);
    }
    squad.stand_in_town(buyer, 100.0, 100.0, now);
    let pos = env.session.position;
    env.lobby.social.lock().unwrap().place_hunter(
        buyer,
        Position {
            x: pos.x + 7,
            ..pos
        },
        true,
    );
    squad.browse_for_test(&env.config, &env.lobby, now);
    let (coins, items) = bot_rows(&env, &names[1]);
    assert!(items.iter().any(|(i, _)| *i == item.id), "the purchase");
    assert!(
        items.iter().any(|(i, _)| *i == 110110001),
        "and the unsaved item"
    );
    assert_eq!(coins, value * 5 - value * 2 / 5, "and the unsaved Noah");
}

#[test]
fn a_stall_lists_only_the_item_it_priced_and_restores_where_it_stood() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let item = pricey_item(&env);
    open_stall(&env, &mut squad, &mut now, id, item, 5_000, 250_000);
    let at = env.lobby.social.lock().unwrap().hunters[&id]
        .session
        .position;
    // A different item in the priced slot is not listed.
    squad.nat_mut(id).bag[0] = item_of(110110001, 1);
    assert!(squad.stall_lines_for_test(id).is_empty());
    squad.nat_mut(id).bag[0] = item;
    assert_eq!(squad.stall_lines_for_test(id).len(), 1);
    // After a restart the stall stands in the same place.
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    env.lobby.social.lock().unwrap().stalls.clear();
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    let back = env.lobby.social.lock().unwrap().hunters[&again.natural_ids()[0]]
        .session
        .position;
    assert_eq!((back.zone, back.x, back.z), (at.zone, at.x, at.z));
}

#[test]
fn natural_bot_tables_that_are_out_of_date_stop_the_bots_instead_of_starting_none() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    {
        let db = env.lobby.db.lock().unwrap();
        crate::hunt_bot::initialize_roster(&db).unwrap();
        db.execute_batch(
            "DROP TABLE natural_bots; CREATE TABLE natural_bots (name TEXT PRIMARY KEY);",
        )
        .unwrap();
    }
    env.lobby.social.lock().unwrap().hunters.clear();
    let result = hunt_bot::spawn(
        &mut env.lobby.social.lock().unwrap(),
        &env.lobby.db.lock().unwrap(),
        &env.config,
        env.lobby.combat.as_ref().unwrap(),
        &env.creation,
        skills::now_ms(),
        7,
    );
    let error = result.err().expect("spawn fails loudly").to_string();
    assert!(error.contains("056-natural-economy"), "{error}");
}

#[test]
fn a_party_too_small_to_go_on_without_a_member_without_potions_shops_together() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    // Wait until both hunt, then form the party and take their potions.
    for _ in 0..4_000 {
        if ids.iter().all(|&id| squad.plan_of(id) == "hunt") {
            break;
        }
        run(&env, &mut squad, &mut now, 1);
    }
    assert!(ids.iter().all(|&id| squad.plan_of(id) == "hunt"));
    squad.natural_party(&ids, now + 3_600_000);
    for &id in &ids {
        let nat = squad.nat_mut(id);
        nat.bag = Default::default();
        nat.coins = 5_000;
        squad.allow_supply_trip(id);
    }
    run(&env, &mut squad, &mut now, 20);
    // Two cannot hold a party spot without the third: all of them refresh
    // together and stay in the party.
    assert!(ids.iter().all(|&id| squad.plan_of(id) == "visit"));
    assert!(ids.iter().all(|&id| squad.in_party(id)));
}

#[test]
fn an_archer_out_of_arrows_fights_as_an_assassin_until_it_has_more() {
    let Some(env) = natural_env(0, 0) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let bow = (100..=220u32)
        .flat_map(|p| [110_001, 111_001, 112_001, 120_001].map(|s| p * 1_000_000 + s))
        .find(|&id| {
            catalog
                .item(id)
                .is_some_and(|(row, _)| matches!(crate::combat::integer(row, 10), 70 | 71))
        });
    let Some(bow) = bow else {
        return;
    };
    let mut nat = hunt_bot::NatData::default();
    nat.equip[6] = item_of(bow, 1);
    assert_eq!(
        hunt_bot::fighting_build(catalog, &nat, 2, "archer"),
        "archer"
    );
    nat.real = true;
    assert_eq!(
        hunt_bot::fighting_build(catalog, &nat, 2, "archer"),
        "assassin"
    );
    nat.bag[0] = item_of(391_010_000, 100);
    assert_eq!(
        hunt_bot::fighting_build(catalog, &nat, 2, "archer"),
        "archer"
    );
}

// ---- Natural bots: quests ------------------------------------------------

/// One synthetic quest of the save's quest tables (a Moradon quest).
struct TestQuest {
    flag: u16,
    level: u8,
    class: u8,
    nation: u8,
    /// Kill objective: monster prototype and count.
    kill: Option<(u16, u8)>,
    /// Collected items.
    items: Vec<(u32, u32)>,
    rewards: Vec<(u32, u32)>,
    /// The quest NPC and the town it stands in.
    npc: u16,
    zone: u8,
}

impl TestQuest {
    fn kills(flag: u16, level: u8, proto: u16, count: u8, rewards: &[(u32, u32)]) -> Self {
        Self {
            flag,
            level,
            class: 5,
            nation: 0,
            kill: Some((proto, count)),
            items: Vec::new(),
            rewards: rewards.to_vec(),
            npc: 13009,
            zone: 21,
        }
    }

    fn collects(flag: u16, level: u8, items: &[(u32, u32)], rewards: &[(u32, u32)]) -> Self {
        Self {
            kill: None,
            items: items.to_vec(),
            ..Self::kills(flag, level, 0, 0, rewards)
        }
    }
}

const QUEST_COINS: u32 = 900_000_000;
const QUEST_XP: u32 = 900_001_000;
const SCROLL: u32 = 379_021_000;
const POTION: u32 = 389_010_000;
const ARROWS: u32 = 391_010_000;

/// Writes the quests as the real tables hold them (and a monster that drops
/// the scroll) and loads the quest book.
fn with_quests(env: &mut Env, proto: u16, quests: &[TestQuest]) {
    let db = env.lobby.db.lock().unwrap();
    crate::loot::initialize(&db).unwrap();
    db.execute("INSERT INTO world_monster_loot VALUES(?1,0,7000)", [proto])
        .unwrap();
    db.execute(
        "INSERT INTO world_drop_rules VALUES(7000,2,?1,10000)",
        [SCROLL],
    )
    .unwrap();
    let put = |table: &str, id: i64, data: Value| {
        db.execute(
            "INSERT INTO world_reference_rules VALUES(?1,?2,?3)",
            rusqlite::params![table, id, data.to_string()],
        )
        .unwrap();
    };
    for (n, q) in quests.iter().enumerate() {
        let exchange = 9_000 + i64::from(q.flag);
        for (k, status) in [0, 1, 2, 4].into_iter().enumerate() {
            put(
                "QUEST_HELPER",
                800_000 + n as i64 * 10 + k as i64,
                serde_json::json!({
                    "nIndex": "1", "bMessageType": "2", "bLevel": q.level.to_string(),
                    "nExp": "0", "bClass": q.class.to_string(), "bNation": q.nation.to_string(),
                    "bQuestType": "1", "bZone": q.zone.to_string(), "sNpcId": q.npc.to_string(),
                    "sEventDataIndex": q.flag.to_string(), "bEventStatus": status.to_string(),
                    "nEventTriggerIndex": "100", "nEventCompleteIndex": "0",
                    "nExchangeIndex": exchange.to_string(), "nEventTalkIndex": "500",
                    "strLuaFilename": "13009_test.lua"
                }),
            );
        }
        let mut rule = serde_json::json!({ "bRandomFlag": "10" });
        let mut origin = 1;
        if let Some((proto, count)) = q.kill {
            put(
                "QUEST_MONSTER",
                i64::from(q.flag),
                serde_json::json!({
                    "sQuestNum": q.flag.to_string(), "sNum1a": proto.to_string(),
                    "sCount1": count.to_string()
                }),
            );
            rule[format!("nOriginItemNum{origin}")] = "900005000".into();
            rule[format!("nOriginItemCount{origin}")] = q.flag.to_string().into();
            origin += 1;
        }
        for (item, count) in &q.items {
            rule[format!("nOriginItemNum{origin}")] = item.to_string().into();
            rule[format!("nOriginItemCount{origin}")] = count.to_string().into();
            origin += 1;
        }
        for (i, (item, count)) in q.rewards.iter().enumerate() {
            rule[format!("nExchangeItemNum{}", i + 1)] = item.to_string().into();
            rule[format!("nExchangeItemCount{}", i + 1)] = count.to_string().into();
        }
        put("ITEM_EXCHANGE", exchange, rule);
    }
    env.config
        .load_quests(&db, env.lobby.combat.as_ref().unwrap());
}

fn area_proto(env: &Env) -> u16 {
    env.config.areas[0].protos[0]
}

/// Visits the town (zone 21) with the bot at `level`.
fn visit_town(env: &Env, squad: &mut Squad, now: &mut u64, id: u16, level: u8) {
    if squad.level_of(id) != level {
        squad.natural_set_progress(id, level, 0);
    }
    squad.set_place_for_test(id, 21, level);
    squad.stand_in_town(id, 330.0, 405.0, *now);
    run(env, squad, now, 4);
}

fn quest_flags(squad: &Squad, id: u16, state: u8) -> Vec<u16> {
    let mut out: Vec<u16> = squad
        .quests_of(id)
        .iter()
        .filter(|q| q.state == state)
        .map(|q| q.flag)
        .collect();
    out.sort_unstable();
    out
}

/// The first potion of the HP ladder (one a bot drinks and keeps; other
/// potion-family items are sold, `tidy_supplies`).
fn drunk_potion(env: &Env) -> u32 {
    env.config.hp_potion_for_test().unwrap_or(POTION)
}

/// Bag and inn together (a potion it does not drink waits in the inn,
/// `tidy_supplies`).
fn have_all(squad: &Squad, id: u16, item: u32) -> u32 {
    let nat = squad.natural_data(id);
    nat.bag
        .iter()
        .chain(nat.inn.iter())
        .filter(|i| i.id == item)
        .map(|i| u32::from(i.count))
        .sum()
}

fn have(squad: &Squad, id: u16, item: u32) -> u32 {
    squad
        .natural_data(id)
        .bag
        .iter()
        .filter(|i| i.id == item)
        .map(|i| u32::from(i.count))
        .sum()
}

fn quest_counts(squad: &Squad, id: u16, flag: u16) -> [u8; 4] {
    squad
        .quests_of(id)
        .iter()
        .find(|q| q.flag == flag)
        .map(|q| q.counts)
        .unwrap()
}

#[test]
fn the_quest_book_holds_only_quests_a_hunting_bot_can_finish() {
    let Some(mut env) = natural_env(0, 0) else {
        return;
    };
    let proto = area_proto(&env);
    let quests = [
        TestQuest::kills(9101, 1, proto, 3, &[(QUEST_XP, 100)]),
        TestQuest::collects(9102, 1, &[(SCROLL, 2)], &[(QUEST_COINS, 100)]),
        // Nothing drops a potion directly.
        TestQuest::collects(9103, 1, &[(POTION, 2)], &[(QUEST_COINS, 100)]),
        // A job-change marker reward is no hunting quest.
        TestQuest::kills(9104, 1, proto, 3, &[(900_006_000, 1)]),
    ];
    with_quests(&mut env, proto, &quests);
    let book = env.config.quests().unwrap();
    let mut got: Vec<u16> = book.defs.iter().map(|d| d.flag).collect();
    got.sort_unstable();
    assert_eq!(got, vec![9101, 9102]);
    assert_eq!(book.skipped_for("item no monster drops"), 1);
    assert_eq!(book.skipped_for("marker reward"), 1);
}

#[test]
fn bots_take_eligible_quests_and_give_up_outleveled_ones() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let ident = squad.natural_idents(&env.config)[0].clone();
    let other_class = (ident.job % 4) + 1;
    let other_nation = if ident.nation == 1 { 2 } else { 1 };
    let quests = [
        TestQuest::kills(9201, 2, proto, 5, &[(QUEST_XP, 1_000)]),
        TestQuest::kills(9202, 3, proto, 5, &[(QUEST_XP, 1_000)]),
        // Too high for a level 5 bot, another class, another nation.
        TestQuest::kills(9203, 20, proto, 5, &[(QUEST_XP, 1_000)]),
        TestQuest {
            class: other_class,
            ..TestQuest::kills(9204, 2, proto, 5, &[(QUEST_XP, 1_000)])
        },
        TestQuest {
            nation: other_nation,
            ..TestQuest::kills(9205, 2, proto, 5, &[(QUEST_XP, 1_000)])
        },
    ];
    with_quests(&mut env, proto, &quests);
    visit_town(&env, &mut squad, &mut now, id, 5);
    assert_eq!(quest_flags(&squad, id, 1), vec![9201, 9202]);
    // Level 7: quest 9201 (level 2) is more than four levels below it and is
    // given up unstarted; 9202 (level 3) is still worth it.
    visit_town(&env, &mut squad, &mut now, id, 7);
    assert_eq!(quest_flags(&squad, id, 1), vec![9202]);
    assert_eq!(quest_flags(&squad, id, 4), vec![9201]);
    // Level 8: 9202 goes too, and nothing outleveled is taken again.
    visit_town(&env, &mut squad, &mut now, id, 8);
    assert!(quest_flags(&squad, id, 1).is_empty());
    assert_eq!(quest_flags(&squad, id, 4), vec![9201, 9202]);
}

#[test]
fn bots_prefer_quests_that_pay_noah_or_gear_they_would_wear() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let catalog = env.lobby.combat.as_ref().unwrap();
    let character = character_of(&env, &squad, id);
    // A piece the level 5 bot would wear.
    let wear = {
        let probe = squad.natural_data(id);
        catalog
            .item_ids()
            .find(|&i| probe.would_wear(catalog, &character, 5, i))
    };
    let mut quests = vec![
        TestQuest::kills(9301, 3, proto, 5, &[(QUEST_COINS, 100_000)]),
        TestQuest::kills(9302, 3, proto, 5, &[(QUEST_XP, 5_000)]),
        TestQuest::kills(9303, 3, proto, 5, &[(QUEST_XP, 1_000)]),
        TestQuest::kills(9304, 3, proto, 5, &[(SCROLL, 1)]),
    ];
    if let Some(wear) = wear {
        quests.push(TestQuest::kills(9305, 3, proto, 5, &[(wear, 1)]));
    }
    with_quests(&mut env, proto, &quests);
    visit_town(&env, &mut squad, &mut now, id, 5);
    let taken = quest_flags(&squad, id, 1);
    assert_eq!(taken.len(), 3, "at most three at once: {taken:?}");
    assert!(taken.contains(&9301), "Noah first: {taken:?}");
    if wear.is_some() {
        assert!(taken.contains(&9305), "then gear it would wear: {taken:?}");
    } else {
        assert!(taken.contains(&9302), "then the most experience: {taken:?}");
    }
    assert!(
        !taken.contains(&9304),
        "a reward it cannot use ranks last: {taken:?}"
    );
}

#[test]
fn kills_count_for_quests_from_watched_and_unwatched_hunting() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![u64::MAX / 4; 100];
    let proto = {
        let view = env.world.hunt_view(&[21]);
        view.iter().find(|m| m.id == MONSTER).unwrap().prototype
    };
    with_quests(
        &mut env,
        proto,
        &[
            TestQuest::kills(9401, 8, proto, 5, &[(QUEST_COINS, 1_000)]),
            // Another monster: never counted.
            TestQuest::kills(9402, 8, proto + 1, 5, &[(QUEST_COINS, 1_000)]),
            TestQuest::kills(9403, 8, proto, 5, &[(QUEST_COINS, 1_000)]),
        ],
    );
    widen_area(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 11, 0);
    squad.natural_edit(id, |nat| {
        nat.accept_quest(9401);
        nat.accept_quest(9402);
    });
    // Kills nobody watches count, up to the quest's count and no further: the
    // bot kills the monster seven times (its place is reset after each kill)
    // while the player is in another zone.
    look_away(&mut env);
    let one_shot = |bot: u16| BotStrike {
        bot,
        power: Some(crate::monsters::Power {
            attack: u16::MAX,
            elemental: [0; 4],
            accuracy: f32::INFINITY,
            percent: 100,
            arrows: 0,
            extra: 0,
            hit: None,
            magic: None,
        }),
        ..strike(0)
    };
    for _ in 0..7 {
        place(&env.world, MONSTER, 0, 60);
        assert!(env.world.bot_strikes(&[one_shot(id)], now)[0].dead);
        run(&env, &mut squad, &mut now, 2);
    }
    assert_eq!(quest_counts(&squad, id, 9401)[0], 5, "capped at its count");
    assert_eq!(quest_counts(&squad, id, 9402)[0], 0, "another monster");
    // A watched kill: the world queues the credit and the squad counts it.
    squad.natural_edit(id, |nat| nat.accept_quest(9403));
    place(&env.world, MONSTER, 0, 60);
    let kill = env.world.bot_strikes(
        &[BotStrike {
            bot: id,
            power: Some(crate::monsters::Power {
                attack: u16::MAX,
                elemental: [0; 4],
                accuracy: f32::INFINITY,
                percent: 100,
                arrows: 0,
                extra: 0,
                hit: None,
                magic: None,
            }),
            ..strike(0)
        }],
        now,
    )[0]
    .clone();
    assert!(kill.dead, "{kill:?}");
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(quest_counts(&squad, id, 9403)[0], 1, "the watched kill");
    // (Finished, it is handed in at the next visit.)
    let finished = squad
        .quests_of(id)
        .into_iter()
        .find(|q| q.flag == 9401)
        .unwrap();
    assert!(
        finished.state == 2 || finished.counts[0] == 5,
        "{finished:?}"
    );
}

#[test]
fn collected_items_are_kept_and_a_turn_in_pays_the_rewards_once() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    let drunk = drunk_potion(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::collects(
            9501,
            1,
            &[(SCROLL, 3)],
            &[(QUEST_COINS, 25_000), (QUEST_XP, 400), (drunk, 5)],
        )],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.nat_mut(id).bag = [crate::starter::Item::default(); 28];
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 1), vec![9501]);
    // The monster that drops the item is worth hunting for it.
    assert!(squad.natural_data(id).targets.contains(&proto));
    let deps = natural_deps(&env);
    let drop = |n: u16| {
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: id,
            items: vec![(SCROLL, n)],
        }]
    };
    squad.deliver(&env.config, &deps, drop(2));
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 1), vec![9501], "two of three");
    assert_eq!(have(&squad, id, SCROLL), 2, "kept, not sold to the NPC");
    squad.deliver(&env.config, &deps, drop(1));
    let (xp, coins) = (squad.xp_of(id), squad.coins_of(id));
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 2), vec![9501], "one-time: done");
    assert_eq!(have(&squad, id, SCROLL), 0, "the items were handed in");
    assert_eq!(have_all(&squad, id, drunk), 5, "the reward item");
    assert_eq!(squad.coins_of(id), coins + 25_000);
    assert_eq!(squad.xp_of(id), xp + 400);
    // Again: nothing more is paid and the quest is not offered again.
    let (xp, coins) = (squad.xp_of(id), squad.coins_of(id));
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!((squad.xp_of(id), squad.coins_of(id)), (xp, coins));
    assert_eq!(quest_flags(&squad, id, 2), vec![9501]);
    assert!(quest_flags(&squad, id, 1).is_empty());
}

#[test]
fn a_repeatable_quest_is_offered_again_and_a_full_bag_delays_the_turn_in() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    // 114 is one of the repeatable ingredient quests (it ends in state 4).
    let drunk = drunk_potion(&env);
    with_quests(
        &mut env,
        proto,
        &[
            TestQuest::kills(114, 1, proto, 1, &[(QUEST_COINS, 5_000)]),
            TestQuest::kills(9601, 1, proto, 1, &[(drunk, 3)]),
        ],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.nat_mut(id).bag = [crate::starter::Item::default(); 28];
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 1), vec![114, 9601]);
    squad.quest_kill_for_test(&env.config, id, proto);
    assert_eq!(quest_counts(&squad, id, 114)[0], 1);
    // A bag full of potions it drinks (supplies are never sold): 9601 cannot
    // be handed in yet, the Noah quest can, and being repeatable it is taken
    // again at once.
    let catalog = env.lobby.combat.as_ref().unwrap();
    let drunk = squad
        .tidy_supplies_for_test(&env.config, catalog, id)
        .unwrap_or(POTION);
    squad.nat_mut(id).bag = [item_of(drunk, 9999); 28];
    let coins = squad.coins_of(id);
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(squad.coins_of(id), coins + 5_000, "paid once");
    assert_eq!(quest_flags(&squad, id, 1), vec![114, 9601]);
    assert_eq!(quest_counts(&squad, id, 114), [0; 4], "starts over");
    assert_eq!(quest_counts(&squad, id, 9601)[0], 1, "9601 waits for room");
    // With room it goes through.
    squad.nat_mut(id).bag = [crate::starter::Item::default(); 28];
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 2), vec![9601]);
    assert_eq!(have_all(&squad, id, drunk), 3);
}

#[test]
fn quest_progress_survives_a_restart() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[
            TestQuest::kills(9701, 1, proto, 9, &[(QUEST_COINS, 5_000)]),
            TestQuest::kills(9702, 1, proto, 1, &[(QUEST_COINS, 7_000)]),
        ],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    visit_town(&env, &mut squad, &mut now, id, 3);
    for _ in 0..4 {
        squad.quest_kill_for_test(&env.config, id, proto);
    }
    // 9702 is finished and handed in; 9701 is under way.
    visit_town(&env, &mut squad, &mut now, id, 3);
    let before = squad.quests_of(id);
    assert_eq!(quest_flags(&squad, id, 2), vec![9702]);
    assert_eq!(quest_counts(&squad, id, 9701)[0], 4);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    let id = again.natural_ids()[0];
    assert_eq!(again.quests_of(id), before, "state and counters are saved");
    assert!(
        again.natural_data(id).targets.contains(&proto),
        "and its targets are known again"
    );
}

#[test]
fn bots_go_to_town_for_quests_only_when_it_is_worth_it() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(9801, 1, proto, 1, &[(QUEST_COINS, 5_000)])],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    // A bot that logs in with a quest to take goes to town and takes it.
    assert_eq!(quest_flags(&squad, id, 1), vec![9801]);
    squad.set_place_for_test(id, 21, 3);
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert!(
        !squad.quest_due_for_test(&env.config, id, now),
        "just looked"
    );
    // Finished: due as soon as the supply cooldown is over.
    squad.quest_kill_for_test(&env.config, id, proto);
    assert_eq!(squad.quest_trip_for_test(&env.config, id, now), None);
    assert_eq!(
        squad.quest_trip_for_test(&env.config, id, now + 21 * 60_000),
        Some(21)
    );
    // A bot in a zone whose town holds no quest NPC of its own has no reason.
    squad.set_place_for_test(id, 1, 3);
    assert!(!squad.quest_due_for_test(&env.config, id, now + 21 * 60_000));
    // (A finished one still sends it to its NPC's town, Moradon.)
}

#[test]
fn a_quest_spot_is_marked_wanted_and_the_safe_list_is_every_monster_of_the_area() {
    let Some(mut env) = spots_env(&["Low", "Mid", "High"]) else {
        return;
    };
    for (area, (proto, level)) in [(901u16, 30u8), (902, 40), (903, 50)]
        .into_iter()
        .enumerate()
    {
        env.config.rewards.insert(proto, u32::from(level) * 40);
        env.config.areas[area].protos = vec![proto];
    }
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 50, 0);
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(901, 30)]),
        (1, vec![mob(902, 40)]),
        (2, vec![mob(903, 50)]),
    ]));
    // The owner's bands decide, not the monsters' strength: even a weak bot
    // may hunt every monster of a spot whose band holds its level.
    squad.natural_strength(id, 500, 300, 2000);
    let all = squad.solo_candidates_for_test(&env.config, id, &[21]);
    assert_eq!(all.len(), 3);
    for (area, safe) in &all {
        assert_eq!(safe, &vec![901 + *area as u16]);
    }
}

#[test]
fn a_bot_with_a_quest_goes_to_the_spot_holding_its_monsters_even_if_it_pays_less() {
    let Some(mut env) = spots_env(&["Low", "Mid", "High"]) else {
        return;
    };
    for (area, (proto, level)) in [(901u16, 30u8), (902, 40), (903, 50)]
        .into_iter()
        .enumerate()
    {
        env.config.rewards.insert(proto, u32::from(level) * 40);
        env.config.areas[area].protos = vec![proto];
    }
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 50, 0);
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(901, 30)]),
        (1, vec![mob(902, 40)]),
        (2, vec![mob(903, 50)]),
    ]));
    squad.natural_strength(id, 3000, 1500, 6000);
    let (plain, _) = squad.natural_spot(&env.config, id, 21).unwrap();
    assert_eq!(plain, 2, "without quests the best paying spot");
    // The monsters of the quest live in the poorest spot: it goes there
    // (levelling past the quests is what left most of them undone).
    squad.natural_edit(id, |nat| nat.targets = vec![901]);
    let (quest, safe) = squad.natural_spot(&env.config, id, 21).unwrap();
    assert_eq!(quest, 0);
    assert!(safe.contains(&901));
    // Crowding does not send it off to a spot without the monsters.
    let (crowded, _) = squad
        .natural_spot_with(&env.config, id, 21, &[3, 0, 0])
        .unwrap();
    assert_eq!(crowded, 0);
    // A quest spot crowded out (a share of its monsters under a third of
    // what a bot needs) does not hold the bot: the crowd rule applies again.
    let (full, _) = squad
        .natural_spot_with(&env.config, id, 21, &[40, 0, 0])
        .unwrap();
    assert_ne!(full, 0, "a crowded quest spot is left");
    // A quest for a monster it cannot fight safely changes nothing.
    squad.natural_edit(id, |nat| nat.targets = vec![999]);
    assert_eq!(squad.natural_spot(&env.config, id, 21).unwrap().0, 2);
}

#[test]
fn a_party_hunts_what_any_member_wants_for_its_quests() {
    let Some(env) = natural_env(0, 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    squad.natural_edit(ids[0], |nat| nat.targets = vec![901, 777]);
    squad.natural_edit(ids[1], |nat| nat.targets = vec![902]);
    assert_eq!(
        squad.group_focus_for_test(&ids, &[901, 902, 903]),
        Some(vec![901, 902]),
        "the safe monsters of every member's quests"
    );
    assert_eq!(squad.group_focus_for_test(&ids, &[903]), None);
}

#[test]
fn quests_are_kept_while_started_and_dropped_when_unstarted_unreachable_or_far_outgrown() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[
            TestQuest::kills(9701, 10, proto, 5, &[(QUEST_COINS, 1_000)]),
            TestQuest::kills(9702, 10, proto, 5, &[(QUEST_COINS, 1_000)]),
        ],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 12, 0);
    squad.set_place_for_test(id, 21, 12);
    // Not a priest: a priest's quests never depend on its solo strength.
    squad.set_job_for_test(id, 1);
    squad.set_huntable_for_test(id, Some(vec![proto]));
    squad.natural_edit(id, |nat| {
        nat.accept_quest(9701);
        nat.accept_quest(9702);
    });
    squad.quest_kill_for_test(&env.config, id, proto);
    assert_eq!(quest_counts(&squad, id, 9701)[0], 1);
    // The monsters leave every spot it can hunt: the unstarted one goes, the
    // started one stays while it is not outgrown.
    squad.set_huntable_for_test(id, Some(Vec::new()));
    squad.natural_edit(id, |nat| {
        nat.quests.iter_mut().for_each(|q| q.counts = [0; 4])
    });
    squad.natural_edit(id, |nat| nat.quests[0].counts[0] = 2);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(quest_flags(&squad, id, 1), vec![9701]);
    assert_eq!(quest_flags(&squad, id, 4), vec![9702]);
    // Outgrown (level 15 on a level 10 quest) but started and still
    // huntable: it is kept; unstarted it would go.
    squad.set_huntable_for_test(id, Some(vec![proto]));
    squad.set_place_for_test(id, 21, 15);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(quest_flags(&squad, id, 1), vec![9701], "started: kept");
    // Far outgrown (more than 8 levels above): dropped whatever its progress.
    squad.set_place_for_test(id, 21, 19);
    squad.drop_stale_for_test(&env.config, id);
    assert!(quest_flags(&squad, id, 1).is_empty());
}

#[test]
fn a_priest_out_of_a_party_keeps_quests_its_solo_strength_could_not_hunt() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(
            9721,
            10,
            proto,
            5,
            &[(QUEST_COINS, 1_000)],
        )],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.set_job_for_test(id, 1);
    squad.natural_set_progress(id, 12, 0);
    squad.set_place_for_test(id, 21, 12);
    squad.natural_edit(id, |nat| nat.accept_quest(9721));
    // Alone it could hunt nothing, but a priest hunts in parties.
    squad.set_huntable_for_test(id, Some(Vec::new()));
    squad.set_job_for_test(id, 4);
    squad.drop_stale_for_test(&env.config, id);
    assert_eq!(quest_flags(&squad, id, 1), vec![9721], "a priest keeps it");
    // Any other class alone drops it.
    squad.set_job_for_test(id, 1);
    squad.drop_stale_for_test(&env.config, id);
    assert!(quest_flags(&squad, id, 1).is_empty());
}

#[test]
fn a_quest_it_would_outgrow_at_once_or_cannot_hunt_is_not_taken() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(
            9711,
            10,
            proto,
            5,
            &[(QUEST_COINS, 1_000)],
        )],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.set_job_for_test(id, 1);
    // Level 14 on a level 10 quest: one more level and it is outgrown.
    squad.set_huntable_for_test(id, Some(vec![proto]));
    visit_town(&env, &mut squad, &mut now, id, 14);
    assert!(quest_flags(&squad, id, 1).is_empty(), "no headroom");
    // Level 13: worth taking, but only when some spot holds the monster.
    squad.set_huntable_for_test(id, Some(vec![proto + 100]));
    visit_town(&env, &mut squad, &mut now, id, 13);
    assert!(quest_flags(&squad, id, 1).is_empty(), "nowhere to hunt it");
    squad.set_huntable_for_test(id, Some(vec![proto]));
    visit_town(&env, &mut squad, &mut now, id, 13);
    assert_eq!(quest_flags(&squad, id, 1), vec![9711]);
}

#[test]
fn a_bot_that_took_a_quest_leaves_a_spot_without_its_monsters() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(9721, 3, proto, 5, &[(QUEST_COINS, 1_000)])],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.set_safe_for_test(id, &[proto + 100]);
    squad.set_area_until_for_test(id, now + 3_600_000);
    visit_town(&env, &mut squad, &mut now, id, 5);
    assert_eq!(quest_flags(&squad, id, 1), vec![9721]);
    assert!(
        squad.area_until_for_test(id) <= now,
        "it looks for another spot at once"
    );
}

/// A natural bot of level 30 whose class has a worn armour piece and a
/// better one worth at least 5,000 (some classes have none at that level):
/// (bot, character, equipment slot, worn piece, better piece). Logs in
/// four bots and takes the first that has such a pair.
fn bot_with_armour_pair(
    env: &Env,
    squad: &mut Squad,
    now: &mut u64,
) -> (u16, crate::characters::Character, usize, u32, u32) {
    for _ in 0..12 {
        if squad.natural_ids().len() >= 4 {
            break;
        }
        run(env, squad, now, 24);
        *now += 11 * 60_000;
    }
    let catalog = env.lobby.combat.as_ref().unwrap();
    for id in squad.natural_ids() {
        squad.natural_set_progress(id, 30, 0);
        squad.set_place_for_test(id, 21, 30);
        let character = character_of(env, squad, id);
        let probe = squad.natural_data(id);
        let found = [4usize, 10, 1, 12, 13].into_iter().find_map(|slot| {
            let (low, high) = armour_pair(env, &character, 30, slot, 5_000)?;
            let mut bare = probe.clone();
            bare.equip = Default::default();
            bare.equip[slot] = item_of(low, 1);
            bare.would_wear(catalog, &character, 30, high)
                .then_some((low, high))
        });
        if let Some((old, better)) = found {
            let slot = (0..14).find(|&s| catalog.equip_slot(old, s)).unwrap();
            return (id, character, slot, old, better);
        }
    }
    panic!("none of the bots has a worn armour piece and a better one");
}

/// An item of the catalog that fits the slot, the character may wear at
/// `level`, and the market values at `min_value` or more; the weakest and the
/// strongest by defence.
fn armour_pair(
    env: &Env,
    character: &crate::characters::Character,
    level: u8,
    slot: usize,
    min_value: u64,
) -> Option<(u32, u32)> {
    let catalog = env.lobby.combat.as_ref().unwrap();
    let mut found: Vec<(i32, u32)> = catalog
        .item_ids()
        .filter(|&id| {
            catalog.equip_slot(id, slot)
                && catalog.eligible(id, character, level).is_ok()
                && env
                    .config
                    .economy_value(catalog, id)
                    .is_some_and(|v| v >= min_value)
        })
        .map(|id| {
            let (_, defence) = hunt_bot::item_power(catalog, id);
            (defence, id)
        })
        .collect();
    found.sort_unstable();
    let (low, high) = (found.first()?, found.last()?);
    (high.0 > low.0 * 2 && high.0 > low.0 + 20).then_some((low.1, high.1))
}

#[test]
fn a_quest_reward_piece_is_worn_and_a_cheap_replaced_one_goes_to_the_npc() {
    let Some(mut env) = natural_env(0, 4) else {
        return;
    };
    with_economy(&mut env);
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let (id, character, slot, old, better) = bot_with_armour_pair(&env, &mut squad, &mut now);
    let _ = &character;
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(9731, 28, proto, 1, &[(better, 1)])],
    );
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.equip[slot] = item_of(old, 1);
        nat.coins = 1_000;
        nat.inn = Vec::new();
    });
    squad.set_huntable_for_test(id, Some(vec![proto]));
    visit_town(&env, &mut squad, &mut now, id, 30);
    assert_eq!(quest_flags(&squad, id, 1), vec![9731]);
    squad.quest_kill_for_test(&env.config, id, proto);
    visit_town(&env, &mut squad, &mut now, id, 30);
    assert_eq!(quest_flags(&squad, id, 2), vec![9731], "handed in");
    let nat = squad.nat_mut(id).clone();
    assert_eq!(nat.equip[slot].id, better, "the reward piece is worn");
    assert!(
        nat.inn.iter().all(|i| i.id != old),
        "gear under 150,000 takes no room in the inn: {old}, {} Noah",
        nat.coins
    );
    assert!(nat.bag.iter().all(|i| i.id != old), "not left in the bag");
}

#[test]
fn a_gear_trip_is_only_planned_when_the_purchase_would_happen() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, 21, 30);
    let catalog = env.lobby.combat.as_ref().unwrap();
    let character = character_of(&env, &squad, id);
    let mut agree = 0;
    let mut bought_any = false;
    for coins in [
        0u32, 50, 500, 3_000, 10_000, 40_000, 150_000, 600_000, 3_000_000,
    ] {
        let mut nat = squad.natural_data(id);
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = coins;
        let (wanted, bought) = env
            .config
            .gear_trip_and_purchase_for_test(catalog, &nat, &character, 30, 21)
            .unwrap();
        assert_eq!(
            wanted, bought,
            "{coins} Noah: trip {wanted}, purchase {bought}"
        );
        agree += 1;
        bought_any |= bought;
    }
    assert!(agree > 0 && bought_any);
}

#[test]
fn a_bot_with_noah_fills_its_empty_armour_slots_and_spends_at_most_its_share() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, 21, 30);
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = 2_000_000;
    }
    squad.stand_in_town(id, 330.0, 405.0, now);
    run(&env, &mut squad, &mut now, 4);
    let nat = squad.nat_mut(id).clone();
    let armour = [1usize, 4, 10, 12, 13]
        .iter()
        .filter(|&&s| nat.equip[s].id != 0)
        .count();
    // (A bow is held in the left hand.)
    assert!(
        nat.equip[6].id != 0 || nat.equip[8].id != 0,
        "a weapon: {:?}",
        nat.equip
    );
    assert!(
        armour >= 4,
        "armour slots filled: {armour} of {:?}",
        nat.equip
    );
    // Gear took at most 60 % of the Noah (supplies and upgrades take theirs).
    assert!(nat.coins >= 2_000_000 * 5 / 100, "{}", nat.coins);
    let spent = 2_000_000 - nat.coins;
    assert!(
        (2_000_000 / 10..=2_000_000 * 60 / 100).contains(&spent),
        "gear spending {spent} of 2000000"
    );
}

#[test]
fn a_bot_with_noah_and_bare_slots_goes_to_town_for_gear_by_itself() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, 21, 30);
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = 2_000_000;
    });
    // The refit notices that a shop sells something it would wear.
    squad.reset_gear_check_for_test(id);
    run(&env, &mut squad, &mut now, 4);
    assert!(
        squad.gear_due_for_test(id).is_some()
            || squad.natural_data(id).equip.iter().any(|i| i.id != 0),
        "a gear trip is due"
    );
    for _ in 0..400 {
        run(&env, &mut squad, &mut now, 1);
        if squad
            .natural_data(id)
            .equip
            .iter()
            .filter(|i| i.id != 0)
            .count()
            >= 4
        {
            break;
        }
    }
    let worn = squad
        .natural_data(id)
        .equip
        .iter()
        .filter(|i| i.id != 0)
        .count();
    assert!(worn >= 4, "it went and dressed: {worn}");
    let spent = 2_000_000 - squad.natural_data(id).coins;
    assert!(
        (2_000_000 / 20..=2_000_000 * 60 / 100).contains(&spent),
        "gear spending {spent} of 2000000"
    );
}

/// A weapon bought from a stall after the town visit waited for the back-off of
/// that visit's anvil check and stayed unupgraded.
#[test]
fn a_newly_worn_weapon_ends_the_anvil_back_off() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_sword_recipe(&env, false);
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.equip[6] = item_of(110110001, 1);
        nat.coins = 0;
    });
    run(&env, &mut squad, &mut now, 2);
    let place = squad.town_start_for_test(&env.config, id).unwrap();
    squad.set_anvil_for_test(id, 3, "hunt", place);
    // The same gear refitted: the back-off stays.
    squad.natural_edit(id, |_| {});
    run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.anvil_state_for_test(id).0, 3);
    squad.natural_edit(id, |nat| nat.bag[0] = item_of(110110003, 1));
    run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.natural_data(id).equip[6].id, 110110003);
    assert_eq!(squad.anvil_state_for_test(id).0, 0);
}

#[test]
fn a_bot_out_in_the_fields_walks_to_town_before_it_shops() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, 21, 30);
    let nation = squad.probe().iter().find(|p| p.id == id).unwrap().nation;
    let (sx, sz) = env.config.town_start_for_test(21, nation).unwrap();
    squad.move_for_test(id, sx + 150.0, sz);
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = 2_000_000;
    });
    squad.reset_gear_check_for_test(id);
    let mut dressed = false;
    for _ in 0..600 {
        run(&env, &mut squad, &mut now, 1);
        let p = squad.probe().into_iter().find(|p| p.id == id).unwrap();
        let worn = squad.natural_data(id).equip.iter().any(|i| i.id != 0);
        if worn && !dressed {
            dressed = true;
            assert!(
                (p.x - sx).hypot(p.z - sz) <= 80.0 + 1.0,
                "it shopped out in the field at {},{}",
                p.x,
                p.z
            );
        }
    }
    assert!(dressed, "it reached town and dressed");
}

#[test]
fn a_bot_logged_in_at_the_market_with_noah_dresses_and_no_plan_stalls() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 30, 0);
    squad.set_place_for_test(id, 21, 30);
    // Where saved bots often stand: the market, about 55 m from the town
    // start, as Moradon's (330, 405) lies from (307, 353).
    let nation = squad.probe().iter().find(|p| p.id == id).unwrap().nation;
    let (sx, sz) = env.config.town_start_for_test(21, nation).unwrap();
    squad.move_for_test(id, sx + 23.0, sz + 52.0);
    squad.natural_edit(id, |nat| {
        nat.bag = bag_without_supplies(&env);
        nat.equip = Default::default();
        nat.coins = 2_000_000;
    });
    squad.reset_gear_check_for_test(id);
    let mut idle_visit = 0;
    for _ in 0..600 {
        run(&env, &mut squad, &mut now, 1);
        // No visit or transfer plan may hold on without progress.
        if matches!(squad.plan_of(id), "visit" | "transfer") {
            idle_visit += 1;
        } else {
            idle_visit = 0;
        }
        assert!(idle_visit < 300, "stuck in {}", squad.plan_of(id));
    }
    let worn = squad
        .natural_data(id)
        .equip
        .iter()
        .filter(|i| i.id != 0)
        .count();
    assert!(worn >= 4, "it dressed from the market: {worn}");
}

#[test]
fn quest_experience_follows_the_natural_level_cap_not_the_seeded_one() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    with_quests(
        &mut env,
        proto,
        &[TestQuest::kills(
            9901,
            60,
            proto,
            1,
            &[(QUEST_XP, 1_500_000)],
        )],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_progress(id, 62, 0);
    squad.natural_edit(id, |nat| nat.accept_quest(9901));
    squad.quest_kill_for_test(&env.config, id, proto);
    visit_town(&env, &mut squad, &mut now, id, 62);
    run(&env, &mut squad, &mut now, 2);
    assert_eq!(quest_flags(&squad, id, 2), vec![9901]);
    assert_eq!(squad.level_of(id), 63, "levelled past the seeded cap of 60");
    assert_eq!(squad.xp_of(id), 500_000);
}

#[test]
fn a_finished_quest_in_another_town_sends_the_bot_there_and_unreachable_ones_go() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let nation = squad.natural_idents(&env.config)[0].nation;
    let other = if nation == 1 { 2 } else { 1 };
    let home = TestQuest {
        zone: nation,
        ..TestQuest::kills(9911, 1, proto, 1, &[(QUEST_COINS, 100)])
    };
    let abroad = TestQuest {
        zone: other,
        ..TestQuest::kills(9912, 1, proto, 1, &[(QUEST_COINS, 100)])
    };
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS world_merchants (
             id INTEGER PRIMARY KEY,prototype INTEGER NOT NULL,appearance INTEGER NOT NULL,name TEXT NOT NULL,
             selling_group INTEGER NOT NULL,nation INTEGER NOT NULL,level INTEGER NOT NULL,kind INTEGER NOT NULL,
             zone INTEGER NOT NULL,x INTEGER NOT NULL,z INTEGER NOT NULL,y INTEGER NOT NULL DEFAULT 0);
             INSERT INTO world_merchants VALUES(11002,13009,0,'Q1',0,0,1,34,1,1,1,0);
             INSERT INTO world_merchants VALUES(11003,13009,0,'Q2',0,0,1,34,2,1,1,0);",
        )
        .unwrap();
    }
    with_quests(&mut env, proto, &[home, abroad]);
    squad.set_place_for_test(id, 21, 60);
    squad.natural_set_progress(id, 60, 0);
    squad.natural_edit(id, |nat| nat.accept_quest(9911));
    let later = now + 60 * 60_000;
    assert_eq!(
        squad.quest_trip_for_test(&env.config, id, later),
        None,
        "not finished"
    );
    squad.quest_kill_for_test(&env.config, id, proto);
    assert_eq!(
        squad.quest_trip_for_test(&env.config, id, later),
        Some(nation),
        "it goes to the town of the NPC"
    );
    // From Eslant too, and standing in that town it just visits.
    squad.set_place_for_test(id, 10 + nation, 60);
    assert_eq!(
        squad.quest_trip_for_test(&env.config, id, later),
        Some(nation)
    );
    squad.set_place_for_test(id, nation, 60);
    assert_eq!(
        squad.quest_trip_for_test(&env.config, id, later),
        Some(nation)
    );
    // A quest whose town the bot cannot go to is given up at its next visit.
    squad.natural_edit(id, |nat| nat.accept_quest(9912));
    squad.quest_kill_for_test(&env.config, id, proto);
    visit_town(&env, &mut squad, &mut now, id, 60);
    assert_eq!(quest_flags(&squad, id, 4), vec![9912]);
}

#[test]
fn only_the_needed_count_of_a_quest_item_is_protected_and_the_focus_ends_with_the_quest() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let proto = area_proto(&env);
    with_quests(&mut env, proto, &[]);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let catalog = env.lobby.combat.as_ref().unwrap();
    let character = character_of(&env, &squad, id);
    squad.natural_edit(id, |nat| {
        nat.bag = [crate::starter::Item::default(); 28];
        nat.bag[0] = item_of(SCROLL, 8);
        nat.bag[1] = item_of(SCROLL, 8);
        nat.bag[2] = item_of(SCROLL, 4);
        nat.keep = vec![(SCROLL, 5)];
    });
    squad.natural_edit(id, |nat| {
        nat.dispose(None, catalog, &character, 5);
    });
    let kept = have(&squad, id, SCROLL);
    assert_eq!(
        kept, 15,
        "the quest's 5 and `STACK_KEEP` more stay, the surplus went to the NPC"
    );
    // The focus: only while a safe quest monster is a target, alone.
    squad.set_safe_for_test(id, &[901, 902]);
    squad.natural_edit(id, |nat| nat.targets = vec![902]);
    assert_eq!(squad.focus_for_test(id), Some(vec![902]));
    squad.natural_edit(id, |nat| nat.targets.clear());
    assert_eq!(
        squad.focus_for_test(id),
        None,
        "done: everything safe again"
    );
    squad.natural_edit(id, |nat| nat.targets = vec![950]);
    assert_eq!(squad.focus_for_test(id), None, "never an unsafe monster");
}

/// A stackable item the NPC pays for, other than the quest scroll.
fn stack_item(catalog: &crate::combat::Catalog) -> u32 {
    let mut ids: Vec<u32> = catalog.base_ids().collect();
    ids.sort_unstable();
    ids.into_iter()
        .find(|&id| {
            id != SCROLL
                && id / 1_000_000 != 389
                && id / 1_000_000 != 391
                && is_stack(catalog, id)
                && crate::trade::tradable(catalog, id).unwrap_or(false)
                && hunt_bot::NatData::payout_for_test(catalog, id, 1) > 0
        })
        .expect("a stackable item")
}

fn stack_nat(
    catalog: &crate::combat::Catalog,
    id: u32,
    bag: u16,
    inn: u16,
) -> (hunt_bot::NatData, crate::characters::Character) {
    let _ = catalog;
    let mut nat = hunt_bot::NatData {
        bag: [crate::starter::Item::default(); 28],
        coins: 0,
        ..Default::default()
    };
    if bag > 0 {
        nat.bag[0] = item_of(id, bag);
    }
    if inn > 0 {
        nat.inn.resize(192, Default::default());
        nat.inn[0] = item_of(id, inn);
    }
    (
        nat,
        crate::characters::Character {
            slot: 0,
            name: "StackTest".into(),
            race: 1,
            class: 101,
            face: 0,
            hair: 0,
            stats: [90, 90, 90, 90, 90],
        },
    )
}

#[test]
fn a_bot_sells_the_stack_beyond_ten_to_an_npc_and_keeps_ten() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let id = stack_item(catalog);
    let (mut nat, character) = stack_nat(catalog, id, 14, 0);
    assert!(nat.dispose(None, catalog, &character, 5));
    assert_eq!(nat.held_for_test(id), 10);
    assert_eq!(
        u64::from(nat.coins),
        hunt_bot::NatData::payout_for_test(catalog, id, 4)
    );
    assert!(nat.items_dirty);
    // A repeat visit sells nothing more.
    let coins = nat.coins;
    assert!(!nat.dispose(None, catalog, &character, 5));
    assert_eq!((nat.coins, nat.held_for_test(id)), (coins, 10));
    // Bag and inn are counted together, the inn is sold first.
    let (mut nat, character) = stack_nat(catalog, id, 6, 8);
    nat.dispose(None, catalog, &character, 5);
    assert_eq!(nat.held_for_test(id), 10);
    assert!(nat.inn_dirty);
    // 4 of the 8 in the inn went; the 6 of the bag wait in the inn for the
    // day's stall (the bag keeps room for loot).
    assert_eq!(nat.bag[0].id, 0);
    assert_eq!(nat.inn.iter().map(|i| u32::from(i.count)).sum::<u32>(), 10);
    // Quest needs come on top of the ten.
    let (mut nat, character) = stack_nat(catalog, id, 30, 0);
    nat.keep = vec![(id, 12)];
    nat.dispose(None, catalog, &character, 5);
    assert_eq!(nat.held_for_test(id), 22);
    // An upgrade's scrolls above ten are kept; fewer still keep ten.
    let (mut nat, character) = stack_nat(catalog, id, 30, 0);
    let planned = std::collections::HashMap::from([(id, 18)]);
    nat.dispose_with(None, catalog, &character, 5, &planned);
    assert_eq!(nat.held_for_test(id), 18);
    let (mut nat, character) = stack_nat(catalog, id, 30, 0);
    let planned = std::collections::HashMap::from([(id, 3)]);
    nat.dispose_with(None, catalog, &character, 5, &planned);
    assert_eq!(nat.held_for_test(id), 10);
    // Supplies are untouched.
    let (mut nat, character) = stack_nat(catalog, POTION, 200, 0);
    nat.dispose(None, catalog, &character, 5);
    assert_eq!(nat.held_for_test(POTION), 200);
    assert_eq!(nat.coins, 0);
}

#[test]
fn a_cheap_stack_a_stall_pays_no_more_for_is_sold_whole_and_a_dear_one_keeps_ten() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let catalog = env.lobby.combat.as_ref().unwrap();
    let mut ids: Vec<u32> = catalog.base_ids().collect();
    ids.sort_unstable();
    let stackable = |id: &u32| {
        id / 1_000_000 != 389
            && id / 1_000_000 != 391
            && is_stack(catalog, *id)
            && crate::trade::tradable(catalog, *id).unwrap_or(false)
            && hunt_bot::NatData::payout_for_test(catalog, *id, 1) > 0
    };
    let worthy = |id: u32| hunt_bot::NatData::stall_worthy_for_test(&env.config, catalog, id);
    let cheap = ids
        .iter()
        .copied()
        .filter(stackable)
        .find(|&id| !worthy(id));
    let dear = ids.iter().copied().filter(stackable).find(|&id| worthy(id));
    assert!(
        cheap.is_some() && dear.is_some(),
        "the catalog has cheap and dear stackables"
    );
    if let Some(id) = cheap {
        let (mut nat, character) = stack_nat(catalog, id, 14, 0);
        nat.dispose_in_economy_for_test(&env.config, catalog, &character, 5);
        assert_eq!(nat.held_for_test(id), 0, "cheap trash is sold whole");
        assert_eq!(
            u64::from(nat.coins),
            hunt_bot::NatData::payout_for_test(catalog, id, 14)
        );
    }
    if let Some(id) = dear {
        let (mut nat, character) = stack_nat(catalog, id, 14, 0);
        nat.dispose_in_economy_for_test(&env.config, catalog, &character, 5);
        assert_eq!(nat.held_for_test(id), 10, "a stall-worthy stack keeps ten");
    }
}

#[test]
fn a_safe_list_judged_for_another_area_falls_back_to_the_level_window() {
    let Some(env) = spots_env(&["Here", "There"]) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.natural_set_area(id, 0);
    squad.set_safe_for_test(id, &[901]);
    assert_eq!(squad.safe_here_for_test(id), Some(vec![901]));
    // Moved without a new spot choice (an arrival or a fallback area): the
    // old list would keep it off every monster of the new area.
    squad.natural_set_area(id, 1);
    assert_eq!(squad.safe_here_for_test(id), None);
}

#[test]
fn quests_need_their_npc_in_the_world_and_big_or_capped_rewards_are_handled() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    env.config.thresholds = vec![1_000_000; 100];
    let proto = area_proto(&env);
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS world_merchants (
             id INTEGER PRIMARY KEY,prototype INTEGER NOT NULL,appearance INTEGER NOT NULL,name TEXT NOT NULL,
             selling_group INTEGER NOT NULL,nation INTEGER NOT NULL,level INTEGER NOT NULL,kind INTEGER NOT NULL,
             zone INTEGER NOT NULL,x INTEGER NOT NULL,z INTEGER NOT NULL,y INTEGER NOT NULL DEFAULT 0);
             INSERT INTO world_merchants VALUES(11001,13009,0,'Quester',0,0,1,34,21,1,1,0);",
        )
        .unwrap();
    }
    let missing = TestQuest {
        npc: 13016,
        ..TestQuest::kills(9921, 1, proto, 1, &[(QUEST_COINS, 100)])
    };
    with_quests(
        &mut env,
        proto,
        &[
            TestQuest::kills(9920, 1, proto, 1, &[(QUEST_COINS, 100)]),
            missing,
            TestQuest::kills(9922, 1, proto, 1, &[(ARROWS, 10_000)]),
            TestQuest::kills(9923, 1, proto, 1, &[(QUEST_COINS, 5_000)]),
        ],
    );
    let book = env.config.quests().unwrap();
    assert!(book.defs.iter().all(|d| d.flag != 9921));
    assert_eq!(book.skipped_for("NPC not in the world"), 1);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.nat_mut(id).bag = [crate::starter::Item::default(); 28];
    // A reward beyond one stack goes into several; a wallet that cannot hold
    // the Noah refuses the hand-in (nothing is clamped or lost).
    squad.natural_edit(id, |nat| {
        nat.accept_quest(9922);
        nat.accept_quest(9923);
        nat.coins = 2_100_000_000 - 100;
    });
    squad.quest_kill_for_test(&env.config, id, proto);
    visit_town(&env, &mut squad, &mut now, id, 3);
    assert_eq!(quest_flags(&squad, id, 1), vec![9923], "the Noah waits");
    assert!(
        squad.coins_of(id) >= 2_100_000_000 - 100,
        "nothing was taken"
    );
    assert!(
        quest_flags(&squad, id, 2).contains(&9922),
        "the big stack went through"
    );
}

// ---- Natural bots: clans -------------------------------------------------

/// Logs `count` natural bots in and makes them able to found a clan: level 25,
/// standing in their homeland town, with `coins` Noah.
fn clan_bots(env: &Env, squad: &mut Squad, now: &mut u64, count: usize, coins: u32) -> Vec<u16> {
    for _ in 0..12 {
        run(env, squad, now, 24);
        *now += 11 * 60_000;
        if squad.natural_ids().len() >= count {
            break;
        }
    }
    let ids = squad.natural_ids();
    assert_eq!(ids.len(), count, "natural bots logged in");
    for &id in &ids {
        squad.natural_set_progress(id, 25, 0);
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, 25);
        squad.natural_edit(id, |nat| nat.coins = coins);
    }
    ids
}

fn clan_cycles(env: &Env, squad: &mut Squad, now: &mut u64, cycles: usize) {
    for _ in 0..cycles {
        *now += 31_000;
        squad.clan_due_for_test();
        squad.clan_tick(&env.config, &env.lobby, *now);
    }
}

fn session_clan(env: &Env, id: u16) -> crate::clans::Info {
    env.lobby
        .social
        .lock()
        .unwrap()
        .hunters
        .get(&id)
        .unwrap()
        .session
        .clan
        .clone()
}

#[test]
fn a_clan_is_founded_only_under_the_real_conditions_and_costs_the_real_noah() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 1, 1_000_000);
    let id = ids[0];
    let name = squad.name_of_for_test(id);
    let nation = squad.nation_of_for_test(id);
    // Not in the homeland town, below level 20, too little Noah (the cost
    // must be at most 60 % of it): never.
    squad.set_place_for_test(id, 21, 25);
    clan_cycles(&env, &mut squad, &mut now, 200);
    assert_eq!(squad.clan_of_for_test(&name), None, "wrong place");
    squad.set_place_for_test(id, nation, 19);
    clan_cycles(&env, &mut squad, &mut now, 200);
    assert_eq!(squad.clan_of_for_test(&name), None, "level 19");
    squad.set_place_for_test(id, nation, 25);
    squad.natural_edit(id, |nat| nat.coins = 800_000);
    clan_cycles(&env, &mut squad, &mut now, 200);
    assert_eq!(squad.clan_of_for_test(&name), None, "too poor");
    assert_eq!(squad.coins_of(id), 800_000);
    // Able: founded, for the real cost.
    squad.natural_edit(id, |nat| nat.coins = 1_000_000);
    clan_cycles(&env, &mut squad, &mut now, 400);
    let (clan, fame) = squad.clan_of_for_test(&name).expect("founded");
    assert_eq!(fame, 1, "the founder leads");
    assert_eq!(squad.coins_of(id), 1_000_000 - 500_000);
    let db = env.lobby.db.lock().unwrap();
    let (title, clan_nation): (String, u8) = db
        .query_row("SELECT name,nation FROM clans WHERE id=?1", [clan], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert!(crate::clans::valid_name(&title), "{title}");
    assert_eq!(clan_nation, nation);
    let (low, high) = crate::clans::id_range(nation);
    assert!((low + 1..=high).contains(&clan), "the nation's id range");
    let saved: i64 = db
        .query_row(
            "SELECT coins FROM natural_bots WHERE name=?1",
            [&name],
            |r| r.get(0),
        )
        .unwrap_or(500_000);
    assert_eq!(saved, 500_000, "the Noah is written with the clan");
    drop(db);
    // What players see: the session carries the clan.
    let shown = session_clan(&env, id);
    assert_eq!(
        (shown.id, shown.fame, shown.name.as_str()),
        (clan, 1, title.as_str())
    );
    assert_eq!(squad.brain_clan_for_test(id), clan);
    assert_eq!(
        env.lobby.social.lock().unwrap().display_fame(id),
        1,
        "the user-in shows the leader rank"
    );
    // The real ranking counts the bot member like a player without a row.
    let db = env.lobby.db.lock().unwrap();
    let points: u64 = {
        crate::clan_ranking::refresh(&db).unwrap();
        db.query_row(
            "SELECT points FROM clan_ranks WHERE clan_id=?1",
            [clan],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(points % 300, 0);
    assert!(points >= 300, "every member counts");
}

#[test]
fn generated_clan_names_are_valid_and_unique() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    let names = squad.clan_names_for_test(400);
    assert_eq!(names.len(), 400);
    let lower: std::collections::HashSet<String> =
        names.iter().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(lower.len(), 400, "unique");
    assert!(
        names
            .iter()
            .all(|n| crate::clans::valid_name(n) && !n.contains(' '))
    );
}

#[test]
fn clans_invite_the_best_co_grinding_partner_first() {
    let Some(env) = natural_env_with(0, 12, Some(20)) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 12, 0);
    let nation = squad.nation_of_for_test(ids[0]);
    let same: Vec<u16> = ids
        .iter()
        .copied()
        .filter(|&i| squad.nation_of_for_test(i) == nation)
        .collect();
    if same.len() < 3 {
        return;
    }
    let (founder, partner) = (same[0], same[1]);
    let founder_name = squad.name_of_for_test(founder);
    let partner_name = squad.name_of_for_test(partner);
    squad.natural_edit(founder, |nat| nat.coins = 5_000_000);
    squad.add_pals_for_test(&founder_name, &partner_name, 3_600);
    // Only the founder can found: nobody else has the Noah.
    clan_cycles(&env, &mut squad, &mut now, 400);
    let (clan, _) = squad.clan_of_for_test(&founder_name).expect("founded");
    // The partner is the first to be invited among all the clanless bots.
    let first = (0..400).find_map(|_| {
        clan_cycles(&env, &mut squad, &mut now, 1);
        let members = squad
            .clans_for_test()
            .into_iter()
            .find(|c| c.0 == clan)
            .map(|c| c.3)
            .unwrap_or_default();
        (members.len() > 1).then_some(members)
    });
    // (The founder was already the leader; the partner may have joined during the founding loop.)
    let members = first.unwrap_or_else(|| {
        squad
            .clans_for_test()
            .into_iter()
            .find(|c| c.0 == clan)
            .unwrap()
            .3
    });
    assert!(
        members.contains(&partner_name.to_ascii_lowercase()),
        "the partner is in: {members:?}"
    );
}

#[test]
fn most_bots_end_up_in_several_clans_of_several_members() {
    let Some(env) = natural_env_with(0, 14, Some(20)) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 14, 2_000_000);
    clan_cycles(&env, &mut squad, &mut now, 900);
    let clans = squad.clans_for_test();
    let in_clans: usize = clans.iter().map(|c| c.3.len()).sum();
    assert!(clans.len() >= 2, "several clans: {clans:?}");
    assert!(
        in_clans * 10 >= ids.len() * 7,
        "most are in one: {in_clans} of {}",
        ids.len()
    );
    for (_, name, nation, members) in &clans {
        assert!(members.len() <= 8, "{name} stays below the soft cap");
        for m in members {
            let id = ids
                .iter()
                .copied()
                .find(|&i| squad.name_of_for_test(i).eq_ignore_ascii_case(m))
                .unwrap();
            assert_eq!(squad.nation_of_for_test(id), *nation, "one nation per clan");
        }
    }
    assert!(
        clans.iter().filter(|c| c.3.len() >= 2).count() >= 2,
        "several members each: {clans:?}"
    );
}

#[test]
fn a_lowered_count_keeps_the_clans_and_passes_a_leader_that_may_not_play_on() {
    let Some(env) = natural_env_with(0, 6, Some(20)) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 6, 2_000_000);
    clan_cycles(&env, &mut squad, &mut now, 600);
    let clans = squad.clans_for_test();
    let Some(big) = clans.iter().find(|c| c.3.len() >= 3) else {
        return;
    };
    let clan = big.0;
    let id_of = |squad: &Squad, name: &str| {
        ids.iter()
            .copied()
            .find(|&i| squad.name_of_for_test(i).eq_ignore_ascii_case(name))
            .unwrap()
    };
    let everyone: Vec<String> = ids.iter().map(|&i| squad.name_of_for_test(i)).collect();
    let all: Vec<&str> = everyone.iter().map(String::as_str).collect();
    // The count goes to (nearly) nothing and comes back: the same clans.
    squad.allow_only_for_test(&["nobody"]);
    clan_cycles(&env, &mut squad, &mut now, 20);
    assert_eq!(squad.clans_for_test(), clans, "kept while nobody may play");
    squad.allow_only_for_test(&all);
    clan_cycles(&env, &mut squad, &mut now, 20);
    assert_eq!(squad.clans_for_test()[..], clans[..], "and when it returns");
    // A player belongs to the big clan too (a row of the real table).
    {
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        db.execute(
            "INSERT INTO clan_members VALUES('realplayer',0,?1,4)",
            [clan],
        )
        .unwrap();
    }
    // The leader is not logged in (it waits on the bench): it keeps the rank and
    // an online member of the clan runs it as an assistant, who recruits.
    let leader = big
        .3
        .iter()
        .find(|m| squad.clan_of_for_test(m).is_some_and(|c| c.1 == 1))
        .unwrap()
        .clone();
    squad.finish_logout_for_test(&env.config, id_of(&squad, &leader), now);
    clan_cycles(&env, &mut squad, &mut now, 3);
    assert_eq!(
        squad.clan_of_for_test(&leader).map(|c| c.1),
        Some(1),
        "the absent leader keeps its rank"
    );
    let online: Vec<String> = squad
        .natural_ids()
        .iter()
        .map(|&i| squad.name_of_for_test(i).to_ascii_lowercase())
        .collect();
    let rank = |squad: &Squad, n: &String| squad.clan_of_for_test(n).map(|c| c.1);
    let assistants = big
        .3
        .iter()
        .filter(|m| !m.eq_ignore_ascii_case(&leader) && rank(&squad, m) == Some(2))
        .count();
    assert!(
        (1..=3).contains(&assistants),
        "an online member is an assistant: {assistants}"
    );
    assert!(
        big.3
            .iter()
            .any(|m| rank(&squad, m) == Some(2) && online.contains(m)),
        "an assistant of the clan is among the members"
    );
    let leaders = big
        .3
        .iter()
        .filter(|m| squad.clan_of_for_test(m).is_some_and(|c| c.1 == 1))
        .count();
    assert_eq!(leaders, 1, "still exactly one leader");
    // Identities that exist nowhere any more leave (the leader waiting on the
    // bench still exists and stays); the clan with a player stays.
    squad.allow_only_for_test(&all);
    for name in big.3.iter().filter(|m| !m.eq_ignore_ascii_case(&leader)) {
        let id = id_of(&squad, name);
        squad.away_for_test(id);
    }
    clan_cycles(&env, &mut squad, &mut now, 5);
    let db = env.lobby.db.lock().unwrap();
    let left: i64 = db
        .query_row(
            "SELECT count(*) FROM natural_bot_clans WHERE clan_id=?1",
            [clan],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1, "only the leader on the bench is left");
    let exists: i64 = db
        .query_row("SELECT count(*) FROM clans WHERE id=?1", [clan], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(exists, 1, "a clan with a player is never removed");
    db.execute("DELETE FROM clan_members WHERE clan_id=?1", [clan])
        .unwrap();
    drop(db);
    let others: Vec<(u16, String, u8, Vec<String>)> = squad
        .clans_for_test()
        .into_iter()
        .filter(|c| c.0 != clan)
        .collect();
    if let Some(other) = others.first() {
        for m in &other.3 {
            let id = id_of(&squad, m);
            squad.away_for_test(id);
        }
        clan_cycles(&env, &mut squad, &mut now, 5);
        let db = env.lobby.db.lock().unwrap();
        let exists: i64 = db
            .query_row("SELECT count(*) FROM clans WHERE id=?1", [other.0], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(exists, 0, "no orphan clan is left");
    }
}

#[test]
fn clans_rank_with_the_players_clans_without_a_phantom_member() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    crate::clans::initialize(&db).unwrap();
    db.execute_batch(
        "CREATE TABLE character_quest_rewards(account TEXT,slot INTEGER,loyalty INTEGER);
         INSERT INTO clans VALUES(1,'Empty',1);",
    )
    .unwrap();
    crate::clan_ranking::refresh(&db).unwrap();
    let points: i64 = db
        .query_row("SELECT points FROM clan_ranks WHERE clan_id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(points, 0, "a clan with no member has no points");
}

#[test]
fn clans_and_partners_survive_a_restart_and_seeded_bots_stay_out() {
    let Some(env) = natural_env(2, 4) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 4, 2_000_000);
    let first = squad.name_of_for_test(ids[0]);
    let second = squad.name_of_for_test(ids[1]);
    squad.add_pals_for_test(&first, &second, 777);
    clan_cycles(&env, &mut squad, &mut now, 700);
    let before = squad.clans_for_test();
    assert!(!before.is_empty(), "a clan exists");
    // (Parties of natural bots, e.g. a lone priest's, add to it while they last.)
    let pals_before = squad.pals_for_test(&first, &second);
    assert!(pals_before >= 777);
    for &id in &ids {
        squad.set_place_for_test(id, 21, 25);
    }
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    later += 11 * 60_000;
    run(&env, &mut again, &mut later, 24);
    clan_cycles(&env, &mut again, &mut later, 1);
    assert_eq!(again.clans_for_test(), before, "the clans are the same");
    assert_eq!(
        again.pals_for_test(&first, &second),
        pals_before,
        "the time spent together is saved and restored"
    );
    for id in again.natural_ids() {
        let name = again.name_of_for_test(id);
        let want = again.clan_of_for_test(&name).map_or(0, |c| c.0);
        assert_eq!(
            session_clan(&env, id).id,
            want,
            "{name} logs in with its clan"
        );
    }
    // Seeded hunters never get a clan.
    let hub = env.lobby.social.lock().unwrap();
    for (&hid, hunter) in &hub.hunters {
        if hid < crate::bots::NATURAL_FIRST {
            assert_eq!(hunter.session.clan.id, 0);
        }
    }
}

// ---- Real players meeting the bots (`hunt_humans.rs`) -----------------------

fn human_tick(env: &Env, squad: &mut Squad, now: u64) {
    squad.human_tick(&env.config, &env.lobby, now);
}

/// Owner rule: a hunter that waits for its party does not stand about.
#[test]
fn who_waits_at_the_edge_hunts_beside_the_spot_but_not_in_it() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let mut mob = env.world.hunt_view(&[21])[0].clone();
    let area = &env.config.areas[0];
    let edge = area.x + area.radius;
    let bot = (id, edge * 10.0, area.z * 10.0);
    mob.level = squad.level_of(id);
    (mob.hp, mob.chasing) = (mob.max_hp, None);
    let at = |mob: &crate::monsters::MobView, x: f32| {
        let mut m = mob.clone();
        (m.x, m.z) = ((x * 10.0) as u16, (area.z * 10.0) as u16);
        m
    };
    let (inside, outside) = (at(&mob, edge - 10.0), at(&mob, edge + 25.0));
    let c = &env.config;
    assert_eq!(
        squad.beside_for_test(c, bot, &[&inside], 20_000, now),
        (None, true)
    );
    assert_eq!(
        squad.beside_for_test(c, bot, &[&outside], 2_000, now),
        (None, true)
    );
    let taken = (Some(mob.id), true);
    assert_eq!(
        squad.beside_for_test(c, bot, &[&outside], 20_000, now),
        taken
    );
    let mut other = outside.clone();
    other.chasing = Some(1);
    assert_eq!(
        squad.beside_for_test(c, bot, &[&other], 20_000, now),
        (None, true)
    );
}

/// Owner rule: nearly dead it runs to its friends, but some never do, and a lone
/// enemy that is worse off is finished.
#[test]
fn a_bot_that_is_nearly_dead_runs_to_its_friends() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let two = [((5.0, 0.0), 90), ((6.0, 3.0), 90)];
    let mut run = |seed: u64, percent: u16, foes: &[((f32, f32), u32)]| {
        squad.flight_for_test(&env.config, id, seed, percent, foes, now)
    };
    let to = run(6, 20, &two).expect("it runs");
    assert!(to.0 < -10.0, "away from them, to its friend: {to:?}");
    assert_eq!(run(6, 80, &two), None, "healthy enough");
    assert_eq!(run(7, 20, &two), None, "one that never runs");
    assert_eq!(
        run(6, 20, &[((5.0, 0.0), 5)]),
        None,
        "the enemy is worse off"
    );
}

/// Owner rule: whoever takes a group's monsters is asked to stop, then sworn at;
/// nobody is for a monster the group does not fight, and a player who
/// greets is answered.
#[test]
fn a_kill_stealer_hears_about_it_and_a_greeting_is_answered() {
    let Some(env) = natural_env(0, 3) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    let bot = squad.natural_ids()[0];
    let (owner, at) = {
        let hub = env.lobby.social.lock().unwrap();
        let s = &hub.players[&env.player].s;
        (s.character.name.clone(), s.position)
    };
    let hit = |mob: u16, life: u32| crate::monsters::PlayerHit {
        owner: owner.clone(),
        mob,
        life,
        prototype: 1,
        zone: at.zone,
        x: at.x,
        z: at.z,
    };
    let mut lines = 0;
    for n in 0..4u16 {
        now += 46_000;
        let hub = env.lobby.social.lock().unwrap();
        squad.rob_for_test(&hub, bot, hit(MONSTER + n % 2, u32::from(n)), now);
        // The same life again is not another theft.
        squad.rob_for_test(&hub, bot, hit(MONSTER + n % 2, u32::from(n)), now + 1);
        lines += 1;
        assert_eq!(squad.typing_for_test().len(), lines);
    }
    assert!(
        squad
            .typing_for_test()
            .iter()
            .all(|t| t.0 == bot && t.1.is_ascii())
    );
    now += 10_000;
    squad.talk_tick(&env.config, &env.lobby, now);
    assert!(squad.typing_for_test().is_empty(), "said by now");
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"slm");
    squad.talk_tick(&env.config, &env.lobby, now + 1);
    let typing = squad.typing_for_test();
    assert_eq!(typing.len(), 1);
}

/// Bots in one forced party next to the player (who is level matched).
fn bot_party(env: &Env, count: usize) -> (Squad, u64, u32, Vec<u16>) {
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(env, &mut squad, &mut now, 4);
    let ids: Vec<u16> = squad.probe().iter().map(|p| p.id).take(count).collect();
    assert_eq!(ids.len(), count, "enough hunters");
    squad.force_party(&ids);
    let pid = squad.party_ids()[0];
    let level = squad.level_of(ids[0]);
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = level;
    (squad, now, pid, ids)
}

fn packets_with(env: &Env, prefix: &[u8]) -> Vec<Vec<u8>> {
    env.lobby
        .social
        .lock()
        .unwrap()
        .take_queue(env.player)
        .into_iter()
        .filter(|p| p.starts_with(prefix))
        .collect()
}

fn chat_text(packet: &[u8]) -> String {
    let name = usize::from(packet[5]);
    let at = 6 + name;
    let len = usize::from(u16::from_le_bytes([packet[at], packet[at + 1]]));
    String::from_utf8_lossy(&packet[at + 2..at + 2 + len]).into_owned()
}

#[test]
fn bot_phrases_belong_to_one_channel_each_and_never_swallow_other_chat() {
    use crate::hunt_bot::{Kind, classify};
    for text in [
        "add pls",
        "ADD PARTY",
        " pt pls ",
        "add",
        "Party please!",
        "add pt",
        "pt pls?",
        "add  pls!",
        "party pls",
        "Party PLZ",
        "pt",
        "pt plz",
        "add plz",
        "add me",
        "pls add",
        "party?",
    ] {
        assert_eq!(classify(1, text.as_bytes()), Some(Kind::Invite), "{text}");
        assert_eq!(classify(3, text.as_bytes()), None, "{text} in party chat");
        assert_eq!(classify(5, text.as_bytes()), None, "{text} shouted");
    }
    for (text, kind) in [
        ("sw pls", Kind::Swift),
        ("444", Kind::Teleport),
        ("44", Kind::Teleport),
        ("tp", Kind::Teleport),
        ("TP pls", Kind::Teleport),
        ("tptp", Kind::Teleport),
        ("buff ac", Kind::Buff),
        ("++ac", Kind::Buff),
        ("+++", Kind::Buff),
        ("Buff pls", Kind::Buff),
    ] {
        assert_eq!(classify(3, text.as_bytes()), Some(kind), "{text}");
        assert_eq!(classify(1, text.as_bytes()), None, "{text} in all chat");
    }
    for text in [
        "add me later",
        "please add pls",
        "tp me",
        "sw",
        "4444",
        "hello",
        "add pls now",
        "party pls now",
        "pt is full",
        "my party",
        "add me to your clan",
        "",
    ] {
        assert_eq!(classify(1, text.as_bytes()), None, "{text}");
        assert_eq!(classify(3, text.as_bytes()), None, "{text}");
    }
}

#[test]
fn add_pls_invites_once_and_the_real_accept_flow_joins_the_player() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 4);
    {
        // Party phrases in all chat and "add pls" in party chat do nothing.
        let mut hub = env.lobby.social.lock().unwrap();
        hub.bot_link.ask(env.player, 1, b"sw pls");
        hub.bot_link.ask(env.player, 3, b"add pls");
    }
    human_tick(&env, &mut squad, now);
    assert!(packets_with(&env, &[0x2f]).is_empty());
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"Add PLS?");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let invites = packets_with(&env, &[0x2f, 2]);
    assert_eq!(invites.len(), 1, "one party answers");
    let leader = u16::from_le_bytes([invites[0][2], invites[0][3]]);
    assert!(ids.contains(&leader));
    // Asking again at once (spam) changes nothing.
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(packets_with(&env, &[0x2f, 2]).is_empty());
    {
        let mut hub = env.lobby.social.lock().unwrap();
        assert!(hub.bot_link.invited(env.player));
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 1]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(hub.bot_link.party_of(env.player), Some(pid));
    assert!(hub.party(env.player).is_none(), "not a real party");
    assert!(!hub.bot_link.invited(env.player));
    drop(hub);
    assert_eq!(
        packets_with(&env, &[0x2f, 3]).len(),
        5,
        "four bots and itself"
    );
    assert_eq!(squad.held_for_test(), vec![pid]);
    assert!(squad.anchor_for_test(ids[0]).is_some());
    hub_has_no_hunter_party(&env);
}

#[test]
fn a_full_bot_party_answers_party_full_once_in_all_chat() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 8);
    // No bot of the player's class (a mage) is in the party.
    for &id in &ids {
        squad.set_job_for_test(id, 2);
    }
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let c = &mut hub.players.get_mut(&env.player).unwrap().s.character;
        c.class = c.class / 100 * 100 + 3;
    }
    let mut rx = env.lobby.chat.subscribe();
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"pt pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let said = rx.try_recv().expect("one bot answers");
    assert_eq!(said.channel, 1);
    assert_eq!(chat_text(&said.packet), "party full");
    assert!(ids.contains(&u16::from_le_bytes([said.packet[3], said.packet[4]])));
    assert!(packets_with(&env, &[0x2f, 2]).is_empty(), "no invitation");
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add party");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(rx.try_recv().is_err(), "rate limited");
}

/// A full party of rogues with one warrior (not the leader), and a warrior
/// player next to it. Returns the warrior bot.
fn full_party_with_a_warrior(env: &Env, squad: &mut Squad, ids: &[u16], class_job: u16) -> u16 {
    for &id in ids {
        squad.set_job_for_test(id, 2);
    }
    squad.set_job_for_test(ids[3], 1);
    let mut hub = env.lobby.social.lock().unwrap();
    let c = &mut hub.players.get_mut(&env.player).unwrap().s.character;
    c.class = c.class / 100 * 100 + class_job;
    ids[3]
}

fn ask_party(env: &Env, squad: &mut Squad, now: u64) {
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    human_tick(env, squad, now);
}

#[test]
fn a_full_party_makes_room_for_the_player_and_releases_the_bot_when_joined() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 8);
    let out = full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    let mut rx = env.lobby.chat.subscribe();
    now += 1000;
    ask_party(&env, &mut squad, now);
    let said = rx.try_recv().expect("the bot speaks");
    assert_eq!(chat_text(&said.packet), "making room for you");
    assert_eq!(packets_with(&env, &[0x2f, 2]).len(), 1, "party invites");
    assert_eq!(squad.rooms_for_test(), vec![(pid, out)]);
    let members = squad.party_members_for_test(ids[0]);
    assert_eq!(members.len(), 7);
    assert!(!members.contains(&out));
    assert_eq!(squad.party_of_for_test(out), None);
    assert_eq!(squad.humans_in_for_test(pid), 1, "the slot counts as taken");
    // Another ask at once does not stack a second reservation.
    now += 6000;
    ask_party(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test().len(), 1);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 1]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .party_of(env.player),
        Some(pid)
    );
    assert!(squad.rooms_for_test().is_empty(), "released");
    // The bot does not go back, even after the reservation would have ended.
    now += 40_000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.party_of_for_test(out), None);
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 7);
}

#[test]
fn the_bot_takes_its_place_back_when_the_player_does_not_join() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 8);
    let out = full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    now += 1000;
    ask_party(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test(), vec![(pid, out)]);
    now += 10_000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test().len(), 1, "still waiting");
    now += 25_000;
    human_tick(&env, &mut squad, now);
    assert!(squad.rooms_for_test().is_empty());
    assert_eq!(squad.party_of_for_test(out), Some(pid));
    let members = squad.party_members_for_test(ids[0]);
    assert_eq!(members.len(), 8);
    assert_eq!(members[3], out, "its old slot");
    assert!(
        !env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .invited(env.player)
    );
    // A declined invitation puts it back at once.
    now += 31_000;
    ask_party(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test().len(), 1);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 0]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.rooms_for_test().is_empty());
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 8);
}

#[test]
fn a_full_party_without_a_bot_of_the_class_still_says_party_full() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 8);
    // The only warrior is the leader, who never steps out; the player is a mage.
    for &id in &ids {
        squad.set_job_for_test(id, 2);
    }
    squad.set_job_for_test(ids[0], 1);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let c = &mut hub.players.get_mut(&env.player).unwrap().s.character;
        c.class = c.class / 100 * 100 + 3;
    }
    let mut rx = env.lobby.chat.subscribe();
    now += 1000;
    ask_party(&env, &mut squad, now);
    assert_eq!(
        chat_text(&rx.try_recv().expect("answer").packet),
        "party full"
    );
    now += 6000;
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let c = &mut hub.players.get_mut(&env.player).unwrap().s.character;
        c.class = c.class / 100 * 100 + 1;
    }
    ask_party(&env, &mut squad, now);
    assert_eq!(
        chat_text(&rx.try_recv().expect("answer").packet),
        "party full",
        "the leader stays"
    );
    assert!(squad.rooms_for_test().is_empty());
    assert!(packets_with(&env, &[0x2f, 2]).is_empty());
}

#[test]
fn a_bot_that_logs_out_during_the_wait_is_not_put_back() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 8);
    let out = full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    now += 1000;
    ask_party(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test().len(), 1);
    squad.set_away_for_test(out);
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.rooms_for_test().is_empty());
    now += 40_000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.party_of_for_test(out), None);
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 7);
}

#[test]
fn a_natural_bot_waits_through_full_steps_with_a_crowded_bag_and_rejoins() {
    let Some(env) = natural_env_with(0, 8, Some(8)) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..6 {
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
        if squad.natural_ids().len() >= 8 {
            break;
        }
    }
    run(&env, &mut squad, &mut now, 4);
    let ids: Vec<u16> = squad.natural_ids().into_iter().take(8).collect();
    assert_eq!(ids.len(), 8, "natural bots logged in");
    squad.force_party(&ids);
    let pid = squad.party_of_for_test(ids[0]).unwrap();
    let probe = squad.probe();
    let job = probe.iter().find(|p| p.id == ids[3]).unwrap().job;
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.progress.level = squad.level_of(ids[0]);
        let c = &mut p.s.character;
        c.class = c.class / 100 * 100 + [1, 2, 3, 4][usize::from(job) - 1];
    }
    // Put every bot next to the player so that it hears the ask.
    let at = env.session.position;
    for &id in &ids {
        squad.move_for_test(id, f32::from(at.x) / 10.0, f32::from(at.z) / 10.0);
    }
    now += 1000;
    ask_party(&env, &mut squad, now);
    let rooms = squad.rooms_for_test();
    assert_eq!(rooms.len(), 1, "a natural bot of the class steps out");
    let out = rooms[0].1;
    assert_ne!(out, ids[0], "not the leader");
    let item = |n: u32| crate::starter::Item {
        flag: 0,
        id: 120150001 + n,
        durability: 100,
        count: 1,
    };
    squad.natural_edit(out, |nat| {
        for (slot, entry) in nat.bag.iter_mut().enumerate().take(26) {
            *entry = item(slot as u32 % 3);
        }
    });
    for _ in 0..40 {
        run(&env, &mut squad, &mut now, 1);
        human_tick(&env, &mut squad, now);
        assert_eq!(squad.rooms_for_test().len(), 1, "still waiting");
        assert_eq!(squad.plan_of(out), "hunt", "no trip to town");
        assert_eq!(squad.party_of_for_test(out), None);
    }
    for _ in 0..40 {
        run(&env, &mut squad, &mut now, 1);
        human_tick(&env, &mut squad, now);
    }
    eprintln!(
        "DBG {:?} plan {} members {:?} pid {} ids {:?} out {}",
        squad.party_ids(),
        squad.plan_of(out),
        squad.party_members_for_test(ids[0]),
        pid,
        ids,
        out
    );
    assert!(squad.rooms_for_test().is_empty());
    assert_eq!(squad.party_of_for_test(out), Some(pid), "back in its party");
}

#[test]
fn a_bot_returning_from_town_cannot_take_the_reserved_slot() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 8);
    let out = full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    // One bot is out for supplies (it will come back), a player is in the party:
    // seven places are taken, so the party is full.
    // (Out of the player's level range, so it is no solo inviter either.)
    squad.set_level(ids[7], 70);
    squad.leave_for_test(ids[7], now);
    assert!(squad.back_for_test(ids[7]));
    let ally = add_ally(&env, "Ally", Some(pid), 0, 100);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let _ = packets_with(&env, &[0x2f]);
    ask_party(&env, &mut squad, now + 6000);
    assert_eq!(squad.rooms_for_test(), vec![(pid, out)], "room is made");
    for i in 0..5 {
        human_tick(&env, &mut squad, now + 7000 + i * 500);
    }
    assert_eq!(squad.party_of_for_test(ids[7]), None, "slot not taken");
    assert_eq!(squad.party_members_for_test(ids[0]).len(), 6);
    let _ = ally;
}

#[test]
fn a_declined_room_is_not_made_again_for_a_while() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 8);
    full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    now += 1000;
    ask_party(&env, &mut squad, now);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 0]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.rooms_for_test().is_empty());
    let mut rx = env.lobby.chat.subscribe();
    now += 10_000;
    ask_party(&env, &mut squad, now);
    assert!(squad.rooms_for_test().is_empty(), "no new room after 10 s");
    assert!(rx.try_recv().is_err(), "and nobody talks");
    now += 30_000;
    ask_party(&env, &mut squad, now);
    assert_eq!(squad.rooms_for_test().len(), 1, "later it may again");
}

#[test]
fn a_player_too_far_or_of_another_level_is_not_invited() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, _ids) = bot_party(&env, 4);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.x = p.s.position.x.saturating_add(2000);
        hub.bot_link.ask(env.player, 1, b"add pls");
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(packets_with(&env, &[0x2f, 2]).is_empty(), "out of range");
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.x -= 2000;
        p.s.progress.level = 1;
    }
    squad.make_for_test(squad.probe()[0].id, 1, 70);
    for p in squad.probe() {
        squad.set_level(p.id, 70);
    }
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    let mut rx = env.lobby.chat.subscribe();
    now += 20_000;
    human_tick(&env, &mut squad, now);
    assert!(packets_with(&env, &[0x2f, 2]).is_empty(), "level rule");
    let said = rx.try_recv().expect("a bot explains");
    assert_eq!(chat_text(&said.packet), "level too low");
}

#[test]
fn a_solo_bot_seated_in_a_bot_party_before_the_accept_takes_the_player_along() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(2) else {
        return;
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pt");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let invites = packets_with(&env, &[0x2f, 2]);
    assert_eq!(invites.len(), 1, "the solo bot invites");
    let inviter = u16::from_le_bytes([invites[0][2], invites[0][3]]);
    // Moradon seats it with another lone bot before the player answers.
    squad.make_party_for_test(&env.config, &ids, now);
    let pid = squad.party_ids()[0];
    now += 1000;
    accept_invite(&env, &mut squad, now);
    let hub = env.lobby.social.lock().unwrap();
    assert_eq!(hub.bot_link.party_of(env.player), Some(pid), "joined");
    drop(hub);
    assert!(squad.party_of(pid).unwrap().1.contains(&inviter));
    assert!(
        packets_with(&env, &[0x2f, 3, 0xff, 0xff]).is_empty(),
        "no refusal"
    );
}

fn favours(env: &mut Env) -> Option<(Squad, u64, u32, Vec<u16>)> {
    env.lobby.skills = Some(skills::Catalog::load(&reko_common::game_dir()).ok()?);
    let (mut squad, now, pid, ids) = bot_party(env, 5);
    // rogue 40, rogue 5 (no Swift), mage 40, priest 50, priest 30
    for (id, job, level) in [
        (ids[0], 2, 40),
        (ids[1], 2, 5),
        (ids[2], 3, 40),
        (ids[3], 4, 50),
        (ids[4], 4, 30),
    ] {
        squad.make_for_test(id, job, level);
    }
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    Some((squad, now, pid, ids))
}

fn finish(env: &Env, squad: &mut Squad, now: &mut u64) {
    for _ in 0..40 {
        *now += 1000;
        human_tick(env, squad, *now);
        if squad.tasks_for_test().is_empty() {
            return;
        }
    }
    panic!("favour did not finish");
}

fn player_buffs(env: &Env) -> Vec<u8> {
    let hub = env.lobby.social.lock().unwrap();
    let mut v: Vec<u8> = hub.players[&env.player]
        .s
        .skills
        .buffs
        .keys()
        .copied()
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn party_chat_swift_is_cast_by_the_one_rogue_that_has_it() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, ids)) = favours(&mut env) else {
        return;
    };
    assert!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .chat(env.player, 3, b"sw pls"),
        "party chat of a bot-party player is accepted"
    );
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(
        squad.tasks_for_test(),
        vec![ids[0]],
        "only the level 40 rogue"
    );
    let mana = squad.mana_for_test(ids[0]);
    finish(&env, &mut squad, &mut now);
    assert!(
        squad.mana_for_test(ids[0]) < 3000 || mana < 3000,
        "it paid mana"
    );
    assert!(
        player_buffs(&env).contains(&6),
        "Swift: {:?}",
        player_buffs(&env)
    );
}

#[test]
fn party_chat_summon_is_cast_by_a_mage_and_without_the_skill_says_so() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, pid, ids)) = favours(&mut env) else {
        return;
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 3, b"tptp");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.tasks_for_test(), vec![ids[2]]);
    finish(&env, &mut squad, &mut now);
    {
        let hub = env.lobby.social.lock().unwrap();
        let name = hub.players[&env.player]
            .s
            .character
            .name
            .to_ascii_lowercase();
        let (position, by) = hub.bot_summons.get(&name).expect("summon queued").clone();
        assert_eq!(position.zone, 21);
        assert_eq!(by, squad.name_of_for_test(ids[2]));
    }
    // A mage too weak for the spell answers "no tp skill".
    squad.make_for_test(ids[2], 3, 1);
    packets_with(&env, &[0x10]);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 3, b"444");
    now += 10_000;
    human_tick(&env, &mut squad, now);
    assert!(squad.tasks_for_test().is_empty());
    let said = packets_with(&env, &[0x10, 3]);
    assert_eq!(said.len(), 1);
    assert_eq!(chat_text(&said[0]), "no tp skill");
    let _ = pid;
}

#[test]
fn party_chat_buffs_come_from_the_strongest_priest_with_hp_defence_and_resistance() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, ids)) = favours(&mut env) else {
        return;
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 3, b"++ac");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.tasks_for_test(), vec![ids[3]], "the level 50 priest");
    finish(&env, &mut squad, &mut now);
    let buffs = player_buffs(&env);
    for category in [1u8, 2, 8] {
        assert!(buffs.contains(&category), "category {category}: {buffs:?}");
    }
    assert!(squad.mana_for_test(ids[3]) < 3000, "mana was paid");
    // The skill state was written, not only the hub copy.
    let hub = env.lobby.social.lock().unwrap();
    assert!(hub.skill_refresh.contains(&env.player));
    let db = env.lobby.db.lock().unwrap();
    let saved = skills::load(&db, "test", hub.players[&env.player].s.character.slot).unwrap();
    assert!(saved.buffs.contains_key(&2));
}

#[test]
fn favours_wait_for_nobody_dead_or_out_of_range() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, _ids)) = favours(&mut env) else {
        return;
    };
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.x = p.s.position.x.saturating_add(2000);
        hub.bot_link.ask(env.player, 3, b"sw pls");
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.tasks_for_test().is_empty());
    let said = packets_with(&env, &[0x10, 3]);
    assert_eq!(said.len(), 1);
    assert_eq!(chat_text(&said[0]), "too far");
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.x -= 2000;
        p.s.skills.hp = 0;
        hub.bot_link.ask(env.player, 3, b"+++");
    }
    now += 10_000;
    human_tick(&env, &mut squad, now);
    assert!(squad.tasks_for_test().is_empty());
    let said = packets_with(&env, &[0x10, 3]);
    assert_eq!(said.len(), 1);
    assert_eq!(chat_text(&said[0]), "you are dead");
    // Outside a bot party the phrase is ordinary party chat.
    let mut hub = env.lobby.social.lock().unwrap();
    hub.bot_link.leave(env.player);
    assert!(!hub.chat(env.player, 3, b"sw pls"));
}

#[test]
fn bots_stay_with_a_player_member_and_are_free_again_when_it_leaves_or_disconnects() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 4);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    human_tick(&env, &mut squad, now);
    for &id in &ids {
        squad.expire_area(id);
    }
    squad.expire_party(pid);
    for _ in 0..20 {
        run(&env, &mut squad, &mut now, 2);
        human_tick(&env, &mut squad, now);
    }
    assert_eq!(
        squad.party_ids(),
        vec![pid],
        "the party lasts while a player is in it"
    );
    assert!(ids.iter().all(|&id| squad.anchor_for_test(id).is_some()));
    // The player leaves through the real leave request.
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &{
            let mut p = vec![0x2f, 4];
            p.extend(env.player.to_le_bytes());
            p
        });
    }
    run(&env, &mut squad, &mut now, 2);
    human_tick(&env, &mut squad, now);
    assert!(squad.held_for_test().is_empty());
    assert!(ids.iter().all(|&id| squad.anchor_for_test(id).is_none()));
    assert_eq!(packets_with(&env, &[0x2f, 5]).len(), 1, "told it left");
    run(&env, &mut squad, &mut now, 2);
    assert!(squad.party_ids().is_empty(), "the expired party ends now");
}

#[test]
fn a_disconnect_or_zone_change_removes_the_player_from_the_bot_party() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, _ids) = bot_party(&env, 4);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.held_for_test(), vec![pid]);
    crate::party::zone_leave(&mut env.lobby.social.lock().unwrap(), env.player);
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.held_for_test().is_empty(), "zone change");
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    now += 1000;
    human_tick(&env, &mut squad, now);
    env.lobby.social.lock().unwrap().disconnect(env.player);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let hub = env.lobby.social.lock().unwrap();
    assert!(!hub.bot_link.in_party(env.player));
    assert!(squad.held_for_test().is_empty(), "disconnect");
}

#[test]
fn a_player_in_a_bot_party_shares_experience_and_loot_with_its_bots() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let hub = env.lobby.social.lock().unwrap();
    let name = hub.players[&env.player].s.character.name.clone();
    let position = hub.players[&env.player].s.position;
    let damage: HashMap<String, u32> = [(name.clone(), 100)].into();
    // The bots did 200 and 50 more; another hunter outside the party 500.
    let hunters = [(ids[0], 200), (ids[1], 50), (ids[0] + 100, 500)];
    let (credits, kills) = hub.death_with_bots(100, 40, position, &damage, 750, &hunters);
    assert_eq!(kills, vec![name.clone()]);
    let mine: Vec<_> = credits.iter().filter(|(n, _)| *n == name).collect();
    assert_eq!(mine.len(), 1);
    let credit = &mine[0].1;
    let (members, _) = credit.party.expect("shared as a party");
    assert_eq!(members, 4, "the player and three bots");
    assert_eq!(credit.damage, 350, "its own damage plus its bots'");
    assert_eq!(credit.total_damage, 850, "everyone's damage");
    // A hunter of another party with more damage than the player alone does
    // not out-damage the player and its bots together.
    let best = hub.top_candidate_damage_with_bots(&damage, &hunters);
    assert_eq!(best, 350);
    assert_eq!(hub.top_candidate_damage(&damage), 100);
}

/// A player that keeps moving and fighting is not away from the keyboard.
fn active(env: &Env) {
    let mut hub = env.lobby.social.lock().unwrap();
    hub.players.get_mut(&env.player).unwrap().s.last_action += 1;
}

fn plan_of(squad: &Squad, id: u16) -> &'static str {
    squad.probe().iter().find(|p| p.id == id).unwrap().plan
}

#[test]
fn logouts_wait_while_a_player_is_in_the_party_and_then_go_one_at_a_time() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    human_tick(&env, &mut squad, now);
    for &id in &ids {
        squad.expire_session(id);
    }
    for _ in 0..20 {
        run(&env, &mut squad, &mut now, 1);
        active(&env);
        human_tick(&env, &mut squad, now);
    }
    for &id in &ids {
        assert_eq!(plan_of(&squad, id), "hunt", "no logout while held");
    }
    assert_eq!(squad.party_ids(), vec![pid]);
    // Past the deferral cap one bot leaves, the next only after a minute.
    now += 2 * 3_600_000 + 1;
    active(&env);
    human_tick(&env, &mut squad, now);
    assert!(!squad.holds_for_test(ids[0], now), "the first may go");
    assert!(squad.holds_for_test(ids[1], now), "not the second at once");
    assert!(
        !squad.holds_for_test(ids[1], now + 61_000),
        "a minute later"
    );
    // Without a player nothing is held.
    env.lobby.social.lock().unwrap().bot_link.leave(env.player);
    human_tick(&env, &mut squad, now + 2000);
    assert!(!squad.holds_for_test(ids[2], now + 2000));
}

#[test]
fn the_party_window_follows_leavers_returners_and_a_new_leader() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    now += 1000;
    human_tick(&env, &mut squad, now);
    packets_with(&env, &[0x2f]);
    // A bot goes away (here: cannot come back yet): everyone sees it leave.
    squad.set_hp(ids[2], 0);
    squad.leave_for_test(ids[2], now);
    assert!(squad.back_for_test(ids[2]), "it may come back");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let left = packets_with(&env, &[0x2f, 4]);
    assert_eq!(left.len(), 1);
    assert_eq!(u16::from_le_bytes([left[0][2], left[0][3]]), ids[2]);
    // It returns and appears in the window again.
    squad.set_hp(ids[2], 1);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let back = packets_with(&env, &[0x2f, 3]);
    assert_eq!(back.len(), 1);
    assert_eq!(u16::from_le_bytes([back[0][2], back[0][3]]), ids[2]);
    assert!(squad.party_of(pid).unwrap().1.contains(&ids[2]));
    // A new leader rebuilds the window: disband, then every member.
    squad.set_hp(ids[0], 0);
    squad.leave_for_test(ids[0], now);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let all = packets_with(&env, &[0x2f]);
    assert!(all.iter().any(|p| p == &vec![0x2f, 5]), "window reset");
    assert!(all.iter().filter(|p| p[1] == 3).count() >= 3, "rebuilt");
}

#[test]
fn an_invitation_joins_the_party_that_sent_it_and_favours_have_their_own_limit() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    env.lobby.skills = skills::Catalog::load(&reko_common::game_dir()).ok();
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 4);
    squad.make_for_test(ids[0], 2, 40);
    for id in &ids {
        squad.set_level(*id, 40);
    }
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 40;
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(packets_with(&env, &[0x2f, 2]).len(), 1);
    // The inviting bot leaves the party before the answer: no joining.
    let inviter = {
        let hub = env.lobby.social.lock().unwrap();
        hub.bot_link.invites_for_test(env.player).unwrap()
    };
    squad.leave_for_test(inviter, now);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 1]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(
        !env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .in_party(env.player)
    );
    // A second invitation, accepted, joins the party that sent it.
    squad.force_party(&ids);
    let pid = *squad.party_ids().iter().max().unwrap();
    squad.make_for_test(ids[0], 2, 40);
    // Swift picks a random eligible Rogue. Give this fixture exactly one.
    for &id in &ids[1..] {
        squad.make_for_test(id, 1, 40);
    }
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    now += 20_000;
    human_tick(&env, &mut squad, now);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        assert_eq!(
            hub.bot_link.invited_party_for_test(env.player),
            Some(pid),
            "the invitation names its party"
        );
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 1]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .party_of(env.player),
        Some(pid)
    );
    // The invitation's limit (15 s) does not stop a favour a second later.
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 3, b"sw pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.tasks_for_test(), vec![ids[0]]);
}

#[test]
fn a_pending_summon_dies_with_the_party_membership() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, ids)) = favours(&mut env) else {
        return;
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 3, b"tp");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.tasks_for_test(), vec![ids[2]]);
    // The player leaves while the mage casts: nothing is summoned.
    env.lobby.social.lock().unwrap().bot_link.leave(env.player);
    for _ in 0..5 {
        now += 1000;
        human_tick(&env, &mut squad, now);
    }
    assert!(env.lobby.social.lock().unwrap().bot_summons.is_empty());
    // A summon already queued is dropped by the zone change.
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let name = hub.players[&env.player]
            .s
            .character
            .name
            .to_ascii_lowercase();
        let position = hub.players[&env.player].s.position;
        hub.bot_summons.insert(name, (position, "Mage".into()));
        crate::party::zone_leave(&mut hub, env.player);
        assert!(hub.bot_summons.is_empty());
    }
}

#[test]
fn a_player_in_a_bot_party_gets_experience_without_hitting_and_owns_the_box_it_out_damaged() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    now += 1000;
    human_tick(&env, &mut squad, now);
    let hub = env.lobby.social.lock().unwrap();
    let name = hub.players[&env.player].s.character.name.clone();
    let position = hub.players[&env.player].s.position;
    // Only its bots hit: the player still shares.
    let (credits, kills) =
        hub.death_with_bots(100, 40, position, &HashMap::new(), 300, &[(ids[0], 300)]);
    assert_eq!(
        kills,
        vec![name.clone()],
        "the quest kill goes to the player too"
    );
    let mine: Vec<_> = credits.iter().filter(|(n, _)| *n == name).collect();
    assert_eq!(mine.len(), 1, "a share without a hit");
    assert_eq!(mine[0].1.damage, 300);
    assert_eq!(mine[0].1.party.unwrap().0, 4);
    // The box: a bot party that out-damaged a solo outsider owns it.
    let outsider = "Outsider".to_string();
    let hunters = [(ids[0], 200)];
    let damage: HashMap<String, u32> = [(name.clone(), 10), (outsider.clone(), 100)].into();
    assert_eq!(hub.bot_party_owner(&damage, &hunters), Some(name.clone()));
    let damage: HashMap<String, u32> = [(name.clone(), 10), (outsider, 500)].into();
    assert_eq!(
        hub.bot_party_owner(&damage, &hunters),
        None,
        "the outsider won"
    );
    // Bots alone (no player hit): the party still owns it, through a player.
    assert_eq!(hub.bot_party_owner(&HashMap::new(), &hunters), Some(name));
}

#[test]
fn bots_guard_the_players_slot_even_when_its_monster_is_outside_their_solo_rules() {
    let Some(env) = natural_env(8, 0) else { return };
    let (mut squad, mut now, _, ids) = bot_party(&env, 3);
    let mut at = POST;
    at.x += 1_500;
    squad.wait_together(&ids, at);
    let party = *squad.party_ids().iter().max().unwrap();
    for &id in &ids {
        squad.make_for_test(id, 1, 35);
    }
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.players.get_mut(&env.player).unwrap().s.position = at;
        hub.bot_link.join_for_test(env.player, party);
    }
    {
        let mut inner = env.world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.position = Position { x: at.x + 30, ..at };
        mob.level = 3;
        mob.hp = 100_000;
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    squad.wake();
    assert!(ids.iter().all(|&id| squad.anchor_for_test(id).is_some()));
    assert!(
        env.world
            .hunt_view(&[at.zone])
            .iter()
            .any(|m| m.id == MONSTER)
    );
    for _ in 0..10 {
        now += 500;
        env.step(&mut squad, now);
    }
    assert!(
        squad.fighting_on(MONSTER) >= 2,
        "the party attacks the nearby low-level monster: {:?}",
        squad.probe()
    );
}

/// Owner report: a party at an Apostle spot stopped fighting when a player joined.
#[test]
fn bots_with_a_player_go_on_with_the_high_monsters_of_their_spot() {
    let Some(env) = natural_env(8, 0) else { return };
    let (mut squad, mut now, _, ids) = bot_party(&env, 3);
    let mut at = POST;
    at.x += 1_500;
    squad.wait_together(&ids, at);
    let party = *squad.party_ids().iter().max().unwrap();
    for &id in &ids {
        squad.make_for_test(id, 1, 35);
    }
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.players.get_mut(&env.player).unwrap().s.position = at;
        hub.bot_link.join_for_test(env.player, party);
    }
    {
        let mut inner = env.world.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&MONSTER).unwrap();
        mob.position = Position { x: at.x + 30, ..at };
        mob.level = 45;
        mob.hp = 100_000;
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    squad.wake();
    assert!(ids.iter().all(|&id| squad.anchor_for_test(id).is_some()));
    assert!(
        env.world
            .hunt_view(&[at.zone])
            .iter()
            .any(|m| m.id == MONSTER)
    );
    // Ten levels above them: only when the party's spot was chosen for it.
    let view = env.world.hunt_view(&[at.zone]);
    let proto = view.iter().find(|m| m.id == MONSTER).unwrap().prototype;
    for &id in &ids {
        squad.set_safe_for_test(id, &[proto + 100]);
    }
    for _ in 0..10 {
        now += 500;
        env.step(&mut squad, now);
    }
    assert_eq!(squad.fighting_on(MONSTER), 0, "{:?}", squad.probe());
    for &id in &ids {
        squad.set_safe_for_test(id, &[proto]);
    }
    for _ in 0..10 {
        now += 500;
        env.step(&mut squad, now);
    }
    assert!(
        squad.fighting_on(MONSTER) >= 2,
        "the party goes on with its spot's monster: {:?}",
        squad.probe()
    );
}

#[test]
fn bots_walk_to_a_far_player_and_hunt_around_it_and_an_afk_player_frees_them() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    // The player stands 150 m away, outside the area: the anchor follows it.
    {
        let mut hub = env.lobby.social.lock().unwrap();
        let p = hub.players.get_mut(&env.player).unwrap();
        p.s.position.x = p.s.position.x.saturating_add(1500);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    let ax = squad.anchor_for_test(ids[0]).unwrap().0 / 10.0;
    let before = squad.probe().iter().find(|p| p.id == ids[0]).unwrap().x;
    for _ in 0..30 {
        run(&env, &mut squad, &mut now, 2);
        active(&env);
        human_tick(&env, &mut squad, now);
    }
    let after = squad.probe().iter().find(|p| p.id == ids[0]).unwrap().x;
    assert!(
        (after - ax).abs() < (before - ax).abs(),
        "it came closer to the player ({before} -> {after}, player {ax})"
    );
    // A player that only casts (position and melee timers unchanged) for
    // ten minutes stays: every cast stamps its last action.
    for _ in 0..4 {
        now += 4 * 60_000;
        env.lobby
            .social
            .lock()
            .unwrap()
            .players
            .get_mut(&env.player)
            .unwrap()
            .s
            .last_action = now;
        human_tick(&env, &mut squad, now);
    }
    assert_eq!(squad.held_for_test(), vec![pid], "casting is activity");
    // Standing still for ten minutes frees the bots.
    for _ in 0..3 {
        now += 5 * 60_000;
        human_tick(&env, &mut squad, now);
    }
    assert!(squad.held_for_test().is_empty(), "inactive player released");
    assert!(
        !env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .in_party(env.player)
    );
    assert!(!packets_with(&env, &[0x2f, 5]).is_empty());
}

#[tokio::test]
async fn actions_stamp_the_last_action_but_movement_and_heartbeats_do_not() {
    let Some((lobby, mut s)) = world_service_tests::setup() else {
        return;
    };
    s.entered = true;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let _client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut sock, peer) = listener.accept().await.unwrap();
    let mut world = Some(s);
    let account = Some("test");
    crate::handle_game_payload(&mut sock, peer, &[0x41], &lobby, account, &mut world).await;
    assert_eq!(world.as_ref().unwrap().last_action, 0, "heartbeat");
    crate::handle_game_payload(
        &mut sock,
        peer,
        b"\x10\x01\x02\x00hi",
        &lobby,
        account,
        &mut world,
    )
    .await;
    assert!(world.as_ref().unwrap().last_action > 0, "chat");
    world.as_mut().unwrap().last_action = 0;
    // A spell request (even a refused one) is an action too.
    let cast = [
        0x31, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    crate::handle_game_payload(&mut sock, peer, &cast, &lobby, account, &mut world).await;
    assert!(world.as_ref().unwrap().last_action > 0, "magic");
}

#[test]
fn natural_coins_of_a_party_box_reach_the_bot_by_name() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let name = squad.name_of_for_test(id);
    let before = squad.coins_of(id);
    env.lobby
        .social
        .lock()
        .unwrap()
        .nat_coins
        .push((name.to_ascii_uppercase(), 123));
    squad.apply_sales_for_test(&env.lobby);
    assert_eq!(squad.coins_of(id), before + 123);
    assert!(env.lobby.social.lock().unwrap().nat_coins.is_empty());
}

// ---- Natural bots: builds (tier 6) ----------------------------------------

#[test]
fn natural_priests_heal_below_their_own_threshold_with_the_smallest_sufficient_heal() {
    let Some(env) = small(1, |_| {}) else { return };
    env.spawn().check_natural_heals(&env.config);
}

#[test]
fn a_natural_priest_casts_malice_in_a_party_with_the_tables_mana_and_recast() {
    let Some(env) = natural_env(0, 1) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let (first, again, paid, curses) = squad.malice_for_test(id, 1_000_000);
    assert!(first, "cast");
    assert!(!again, "recast not over");
    assert_eq!((paid, curses), (40, 1));
}

/// Owner rule: a strong arrow from afar, a run in, then volleys one after
/// another at their cast time.
#[test]
fn an_archer_runs_in_after_its_first_arrow_and_shoots_volleys_without_a_break() {
    let Some(env) = natural_env(0, 1) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.check_archer_for_test(&env.config, id, now);
}

#[test]
fn a_natural_mage_casts_absolute_power_with_the_scroll_and_a_stone_per_cast() {
    let Some(env) = natural_env(0, 1) else {
        panic!("the original assets are missing")
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.check_natural_power(&env.config, id, 1_000_000);
}

#[test]
fn a_standing_natural_bot_fights_back_against_any_monster_but_a_walking_one_walks_on() {
    let Some(env) = natural_env(0, 1) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let (world, _) = fixture_act(1).unwrap();
    let mut target = world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == MONSTER)
        .unwrap();
    target.x = POST.x + 20;
    target.z = POST.z;
    // A level far outside any spot window: it still counts as an attacker.
    target.level = 80;
    assert!(
        squad.fight_back_for_test(&env.config, id, &target, false, now),
        "a standing bot fights the monster that hits it"
    );
    assert!(
        !squad.fight_back_for_test(&env.config, id, &target, true, now),
        "a walking bot keeps walking"
    );
    let gone = MobView { hp: 0, ..target };
    assert!(
        !squad.fight_back_for_test(&env.config, id, &gone, false, now),
        "not against a monster the hunt view does not hold (boss, dead)"
    );
}

#[test]
fn a_natural_priest_fights_alone_and_supports_its_party() {
    let Some(rules) = CreationRules::load(&reko_common::game_dir()).ok() else {
        return;
    };
    let Some(env) = natural_env(0, 1) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    squad.make_priest_for_test(id, &rules);
    let (world, _) = fixture_act(1).unwrap();
    let mut target = world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == MONSTER)
        .unwrap();
    target.x = POST.x + 150;
    target.z = POST.z;
    assert!(
        squad.choose_target_for_test(&env.config, id, &target, now),
        "a lone priest selects a valid monster to fight"
    );
    // Another natural bot of its area and nation: they party up.
    let Some(env) = natural_env(0, 3) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    let ids = squad.natural_ids();
    squad.make_priest_for_test(ids[0], &rules);
    for &other in &ids[1..] {
        squad.make_for_test(other, 1, 1);
    }
    run(&env, &mut squad, &mut now, 60);
    let nation = |i: u16| {
        squad
            .probe()
            .into_iter()
            .find(|p| p.id == i)
            .unwrap()
            .nation
    };
    if ids.iter().all(|&i| nation(i) == nation(ids[0])) {
        assert!(
            squad.party_of_for_test(ids[0]).is_some(),
            "the priest found a party"
        );
    }
    // Force a mixed party and verify that damage attacks never take over the
    // priest's support role, even if the priest was fighting alone before.
    let priest_nation = nation(ids[0]);
    squad.set_nation_for_test(ids[1], priest_nation);
    squad.force_party(&ids[..2]);
    assert!(
        !squad.choose_target_for_test(&env.config, ids[0], &target, now),
        "a mixed-party priest does not claim a monster"
    );
    // The priest leads the party (force_party makes the first id leader),
    // but it never leads the way into the spot: its fighter does, else the
    // priest waits by its fighters and they by it and nobody hunts.
    assert_eq!(
        squad.field_lead_for_test(ids[0]),
        Some(ids[1]),
        "a fighter leads in the field"
    );
    // A party of priests only keeps its own leader.
    squad.make_priest_for_test(ids[1], &rules);
    assert_eq!(squad.field_lead_for_test(ids[0]), Some(ids[0]));
}

#[test]
fn a_party_member_waits_for_most_of_its_party_before_it_picks_a_monster() {
    let Some(env) = natural_env(0, 4) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 4);
    let ids = squad.natural_ids();
    let (world, _) = fixture_act(1).unwrap();
    let mut target = world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == MONSTER)
        .unwrap();
    target.x = POST.x + 150;
    target.z = POST.z;
    // A bot alone takes the monster at once.
    assert!(squad.choose_target_for_test(&env.config, ids[3], &target, now));
    squad.force_party(&ids);
    let slot = |id: u16| usize::from(id - HUNTER_FIRST);
    for &id in &ids[1..] {
        squad.stand_for_test(slot(id));
        squad.teleport(slot(id), 10.0, 10.0);
    }
    assert!(
        !squad.choose_target_for_test(&env.config, ids[0], &target, now),
        "one of four at the spot: it waits"
    );
    squad.teleport(slot(ids[1]), target.x.into(), target.z.into());
    assert!(
        !squad.choose_target_for_test(&env.config, ids[0], &target, now),
        "two of four is not more than half"
    );
    squad.teleport(slot(ids[2]), target.x.into(), target.z.into());
    assert!(
        squad.choose_target_for_test(&env.config, ids[0], &target, now),
        "three of four: the fight starts"
    );
    // The wait ends after four minutes (a member may be stuck).
    squad.stand_for_test(slot(ids[0]));
    squad.teleport(slot(ids[1]), 10.0, 10.0);
    squad.teleport(slot(ids[2]), 10.0, 10.0);
    assert!(!squad.choose_target_for_test(&env.config, ids[0], &target, now));
    assert!(squad.choose_target_for_test(&env.config, ids[0], &target, now + 5 * 60_000));
    // Released: it does not wait again after the fight (no new four minutes).
    squad.stand_for_test(slot(ids[0]));
    assert!(squad.choose_target_for_test(&env.config, ids[0], &target, now + 5 * 60_000 + 2_000));
    // A new party (or a new spot) starts the wait afresh.
    squad.force_party(&ids);
    for &id in &ids[1..] {
        squad.stand_for_test(slot(id));
        squad.teleport(slot(id), 10.0, 10.0);
    }
    squad.stand_for_test(slot(ids[0]));
    assert!(!squad.choose_target_for_test(&env.config, ids[0], &target, now + 5 * 60_000 + 4_000));
}

#[test]
fn members_in_town_do_not_hold_the_party_up() {
    let Some(env) = natural_env(0, 4) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 4);
    let ids = squad.natural_ids();
    let (world, _) = fixture_act(1).unwrap();
    let mut target = world
        .hunt_view(&[21])
        .into_iter()
        .find(|m| m.id == MONSTER)
        .unwrap();
    target.x = POST.x + 150;
    target.z = POST.z;
    squad.force_party(&ids);
    let slot = |id: u16| usize::from(id - HUNTER_FIRST);
    for &id in &ids[1..] {
        squad.stand_for_test(slot(id));
        squad.teleport(slot(id), 10.0, 10.0);
    }
    squad.stand_for_test(slot(ids[3]));
    squad.teleport(slot(ids[3]), target.x.into(), target.z.into());
    squad.visit_town_for_test(slot(ids[1]));
    squad.visit_town_for_test(slot(ids[2]));
    assert!(
        squad.choose_target_for_test(&env.config, ids[0], &target, now),
        "two of the two hunting members stand at the spot: two in town do not count"
    );
}

#[test]
fn a_party_of_four_is_the_smallest_one_for_the_spots_from_level_40() {
    let Some(mut env) = spots_env(&["Alpha"]) else {
        return;
    };
    let area = &mut env.config.areas[0];
    area.level = [41, 50];
    area.min_party = 4;
    area.natural = true;
    area.nation = 1;
    assert!(env.config.party_only_band(1, 45));
    assert_eq!(env.config.party_need(1, 45), 4);
    env.config.areas[0].min_party = 6;
    assert_eq!(env.config.party_need(1, 45), 6);
}

#[test]
fn a_party_spot_binds_the_natural_bots_but_not_the_seeded_hunters() {
    let Some(mut env) = spots_env(&["Alpha"]) else {
        return;
    };
    let area = &mut env.config.areas[0];
    area.level = [41, 50];
    area.min_party = 4;
    area.natural = false;
    area.nation = 1;
    area.hunters = [5, 5];
    let zone = area.zone;
    let mut squad = env.spawn();
    assert_eq!(
        squad.pick_area_for_test(&env.config, zone, 1, 45, false),
        Some(0),
        "a lone seeded hunter must always find a spot (rotation, transfer, login)"
    );
    assert_eq!(
        squad.pick_area_for_test(&env.config, zone, 1, 45, true),
        None,
        "a lone natural bot may not take a spot that needs four"
    );
}

#[test]
fn spots_near_a_rare_boss_are_skipped_unless_every_spot_is_marked() {
    let Some(env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let ids = two_natural_bots(&env, &mut squad, &mut now);
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(921, 60)]),
        (1, vec![mob(922, 60)]),
    ]));
    squad.boss_marks_for_test(&[0]);
    for _ in 0..20 {
        let (area, _) = squad.natural_spot(&env.config, ids[0], 21).unwrap();
        assert_eq!(area, 1, "the marked spot is left out");
    }
    squad.boss_marks_for_test(&[0, 1]);
    assert!(
        squad.natural_spot(&env.config, ids[0], 21).is_some(),
        "every spot marked: the marks are ignored instead of idling"
    );
    squad.boss_marks_for_test(&[]);
    assert!(squad.natural_spot(&env.config, ids[0], 21).is_some());
}

#[test]
fn a_lone_level_60_bot_without_a_party_takes_the_closest_lower_spot_not_a_party_spot() {
    let Some(mut env) = spots_env(&["Alpha", "Beta"]) else {
        return;
    };
    env.config.areas[0].level = [55, 70];
    env.config.areas[0].min_party = 4;
    env.config.areas[1].level = [40, 50];
    let mut squad = env.spawn();
    let mut now = skills::now_ms();
    let ids = two_natural_bots(&env, &mut squad, &mut now);
    for &id in &ids {
        squad.natural_set_progress(id, 60, 0);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(921, 60)]),
        (1, vec![mob(922, 60)]),
    ]));
    squad.set_area_for_test(ids[0], 1);
    assert!(
        squad.natural_spot(&env.config, ids[0], 21).is_none(),
        "no party-free spot holds level 60"
    );
    assert_eq!(
        squad.natural_fallback(&env.config, &[ids[0]], 21, &[0, 0]),
        Some(1),
        "it hunts the closest lower band until it finds a party"
    );
}

#[test]
fn an_existing_natural_bot_is_rebuilt_from_its_level_with_real_points() {
    let Some(rules) = CreationRules::load(&reko_common::game_dir()).ok() else {
        return;
    };
    let Some(env) = natural_env(0, 3) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    for id in squad.natural_ids() {
        squad.set_level(id, 62);
    }
    run(&env, &mut squad, &mut now, 4);
    for id in squad.natural_ids() {
        let p = squad.probe().into_iter().find(|p| p.id == id).unwrap();
        let (_, points, attacks, heals, malice) = squad.build_of(id);
        assert_eq!(
            points.iter().map(|&v| u32::from(v)).sum::<u32>(),
            2 * (62 - 9)
        );
        assert!(points[8] >= 1 && points[8] <= 2, "master tree opened");
        if p.job == 4 {
            assert!(malice.is_some() && !heals.is_empty());
        } else {
            assert!(malice.is_none() && heals.is_empty());
        }
        if p.job != 4 {
            assert!(!attacks.is_empty(), "job {} opened attacks", p.job);
        }
        let _ = &rules;
    }
}

#[test]
fn natural_priests_heal_and_buff_the_players_of_their_party() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, ids)) = favours(&mut env) else {
        return;
    };
    squad.natural_priest_for_test(&env.config, ids[3], 50);
    let hurt = |env: &Env, percent: u16| {
        let mut hub = env.lobby.social.lock().unwrap();
        let s = &mut hub.players.get_mut(&env.player).unwrap().s.skills;
        s.hp = (u32::from(s.max_hp) * u32::from(percent) / 100) as u16;
    };
    // Healthy and unbuffed: a buff of the buff tree, nothing else.
    hurt(&env, 100);
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(
        squad.tasks_for_test(),
        vec![ids[3]],
        "only the natural priest"
    );
    let spells = squad.task_spells_for_test();
    let catalog = env.lobby.skills.as_ref().unwrap();
    assert!(
        catalog.spells[&spells[0][0]].types == [4, 0],
        "a buff of the opened buff tree"
    );
    finish(&env, &mut squad, &mut now);
    assert!(
        player_buffs(&env).iter().any(|c| matches!(c, 1 | 2 | 8)),
        "{:?}",
        player_buffs(&env)
    );
    // Hurt below every threshold: a heal of its opened heals, in reach.
    hurt(&env, 40);
    now += 5000;
    human_tick(&env, &mut squad, now);
    let spells = squad.task_spells_for_test();
    assert_eq!(spells.len(), 1, "one cast for the hurt player");
    let spell = &catalog.spells[&spells[0][0]];
    assert_eq!(spell.types, [3, 0], "a heal");
    assert!(spell.required_points <= 50);
    // A player out of the party's reach or dead is not looked after.
    finish(&env, &mut squad, &mut now);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.players.get_mut(&env.player).unwrap().s.skills.hp = 0;
    }
    now += 5000;
    human_tick(&env, &mut squad, now);
    assert!(squad.tasks_for_test().is_empty(), "no heal for the dead");
}

/// Owner request: a player heals, buffs and cures the bots of its party with
/// its normal skills, single and party-wide, and never bots of others.
#[test]
fn a_player_heals_and_buffs_the_bots_of_its_party() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, pid, ids)) = favours(&mut env) else {
        return;
    };
    let mut s = env.session.clone();
    s.character.class = s.character.class / 100 * 100 + 12;
    s.progress.points = [0, 0, 0, 0, 0, 80, 80, 80, 20];
    s.skills.set_limits(5000, 10_000);
    skills::save(&env.lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
    let side = u32::from(s.character.class / 100) * 100_000;
    let (heal, restore, all_heal) = (side + 11_536, side + 11_512, side + 11_557);
    let (brave, undying) = (side + 11_615, side + 11_654);
    let (armour, resist) = (side + 11_612, side + 9_506);
    let bot = ids[0];
    let at = s.position;
    let hurt = |squad: &mut Squad, hp: u16| {
        for &id in &ids {
            squad.set_hp(id, hp);
            let mut hub = env.lobby.social.lock().unwrap();
            let h = &mut hub.hunters.get_mut(&id).unwrap().session;
            h.skills.hp = hp;
            h.position = at;
        }
    };
    now += 1_000;
    human_tick(&env, &mut squad, now);
    let max = squad.support_state(bot, &env.config).1;
    // A heal on one bot, that one alone.
    hurt(&mut squad, 10);
    let mana = s.skills.mana;
    let cast = |s: &mut crate::world_entry::Session, skill, target| {
        crate::friendly::cast_for_test(&env.lobby, s, skill, target)
    };
    assert_eq!(cast(&mut s, heal, bot), Ok(vec![bot]));
    let cost = env.lobby.skills.as_ref().unwrap().spells[&heal].mana;
    assert_eq!(s.skills.mana, mana - cost, "paid once");
    now += 100;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.hp_of(bot), max.min(970));
    assert_eq!(squad.hp_of(ids[1]), 10);
    // A restore works over time and is not stacked.
    hurt(&mut squad, 10);
    cast(&mut s, restore, bot).unwrap();
    assert!(cast(&mut s, restore, bot).is_err());
    now += 100;
    human_tick(&env, &mut squad, now);
    assert!(cast(&mut s, restore, bot).is_err());
    assert_eq!(squad.hp_of(bot), 10);
    let start = now;
    for _ in 0..20 {
        now += 2_000;
        squad.expire_support_for_test(bot, now);
    }
    assert_eq!(
        squad.hp_of(bot),
        max.min(10 + 400 / 15 * 15),
        "from {start}"
    );
    // The party-wide heal reaches every bot.
    hurt(&mut squad, 10);
    let reached = cast(&mut s, all_heal, u16::MAX).unwrap();
    assert!(ids.iter().all(|id| reached.contains(id)), "{reached:?}");
    now += 100;
    human_tick(&env, &mut squad, now);
    assert!(ids.iter().all(|&id| squad.hp_of(id) > 10));
    // Buffs: health, armour, resistance; one of a kind at a time.
    let (_, _, defence, _, _) = squad.support_state(bot, &env.config);
    let fire = squad.aid_state(bot, now).0;
    for skill in [brave, armour, resist] {
        cast(&mut s, skill, bot).unwrap();
    }
    let mana = s.skills.mana;
    assert!(cast(&mut s, brave, bot).is_err());
    assert_eq!(s.skills.mana, mana, "a refused buff costs nothing");
    now += 100;
    human_tick(&env, &mut squad, now);
    assert!(cast(&mut s, undying, bot).is_err());
    let (_, buffed, armoured, _, _) = squad.support_state(bot, &env.config);
    assert_eq!((buffed, armoured), (max + 240, defence + 40));
    assert_eq!(squad.aid_state(bot, now).0, fire + 20);
    // Cures: lasting damage by the one, stuns and slows by the other.
    human_tick(&env, &mut squad, now);
    squad.harm_for_test(bot, now);
    let harm = |squad: &Squad, now| {
        let (_, lasting, held) = squad.aid_state(bot, now);
        (lasting, held)
    };
    assert_eq!(harm(&squad, now), (true, true));
    cast(&mut s, side + 11_535, bot).unwrap();
    now += 100;
    human_tick(&env, &mut squad, now);
    assert_eq!(harm(&squad, now), (false, true));
    cast(&mut s, side + 11_525, bot).unwrap();
    now += 100;
    human_tick(&env, &mut squad, now);
    assert_eq!(harm(&squad, now), (false, false));
    // The dead, those out of reach and the bots of others get nothing.
    human_tick(&env, &mut squad, now);
    hurt(&mut squad, 10);
    let edit = |id: u16, f: &dyn Fn(&mut crate::world_entry::Session)| {
        let mut hub = env.lobby.social.lock().unwrap();
        f(&mut hub.hunters.get_mut(&id).unwrap().session);
    };
    edit(ids[1], &|h| h.skills.hp = 0);
    edit(ids[2], &|h| h.position.x += 2_000);
    assert!(cast(&mut s, heal, ids[1]).is_err());
    assert!(cast(&mut s, heal, ids[2]).is_err());
    env.lobby.social.lock().unwrap().bot_link.leave(env.player);
    assert!(cast(&mut s, heal, bot).is_err(), "not in party {pid} now");
    // The buffs end by themselves.
    now += 601_000;
    squad.expire_support_for_test(bot, now);
    let (_, plain, bare, _, _) = squad.support_state(bot, &env.config);
    assert_eq!((plain, bare), (max, defence));
    assert_eq!(squad.aid_state(bot, now).0, fire);
}

/// Adds a player of its own (account, save row, hub copy) next to the test
/// player; `party` joins the bot party. Returns its id.
fn add_ally(env: &Env, name: &str, party: Option<u32>, dx: i16, hp: u16) -> u16 {
    let mut s = crate::social::tests::player(&env.lobby, name, 1, 80);
    s.position = env.session.position;
    s.position.x = (i32::from(s.position.x) + i32::from(dx)) as u16;
    s.skills.set_limits(100, 100);
    s.skills.hp = hp;
    s.zone_loading = false;
    skills::save(&env.lobby.db.lock().unwrap(), name, 0, &s.skills).unwrap();
    let mut hub = env.lobby.social.lock().unwrap();
    hub.synchronize(name, &s);
    if let Some(party) = party {
        hub.bot_link.join_for_test(s.player_id, party);
    }
    s.player_id
}

fn has_wolf(env: &Env, id: u16) -> bool {
    let hub = env.lobby.social.lock().unwrap();
    hub.players[&id].s.skills.buffs.contains_key(&4)
}

#[test]
fn a_natural_rogue_gives_wolf_to_the_players_in_range_of_its_party_and_pays_once() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, pid, ids)) = favours(&mut env) else {
        return;
    };
    let at = env.session.position;
    squad.natural_rogue_for_test(ids[0], 50, at);
    // The other bots are no natural priests: only the rogue acts.
    let near = add_ally(&env, "WolfNear", Some(pid), 20, 100);
    let far = add_ally(&env, "WolfFar", Some(pid), 3000, 100);
    let dead = add_ally(&env, "WolfDead", Some(pid), 20, 0);
    let outsider = add_ally(&env, "WolfOut", None, 20, 100);
    let mana = squad.mana_for_test(ids[0]);
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.tasks_for_test(), vec![ids[0]], "only the rogue casts");
    let wolf = squad.task_spells_for_test()[0][0];
    let catalog = env.lobby.skills.as_ref().unwrap();
    let spell = catalog.spells[&wolf].clone();
    assert_eq!((spell.moral, spell.id % 1000), (6, 30), "the party Wolf");
    finish(&env, &mut squad, &mut now);
    assert!(has_wolf(&env, env.player) && has_wolf(&env, near));
    assert!(!has_wolf(&env, far), "out of the radius");
    assert!(!has_wolf(&env, dead), "dead");
    assert!(!has_wolf(&env, outsider), "outside the party");
    assert_eq!(
        squad.mana_for_test(ids[0]),
        mana - spell.mana,
        "the rogue paid once for everyone"
    );
    // Saved and flagged, so the player's own task keeps it.
    {
        let db = env.lobby.db.lock().unwrap();
        for (account, slot) in [("WolfNear", 0), ("test", env.session.character.slot)] {
            assert!(
                skills::load(&db, account, slot)
                    .unwrap()
                    .buffs
                    .contains_key(&4)
            );
        }
        let hub = env.lobby.social.lock().unwrap();
        assert!(hub.skill_refresh.contains(&near) && hub.skill_refresh.contains(&env.player));
        assert!(!hub.skill_refresh.contains(&far) && !hub.skill_refresh.contains(&outsider));
    }
    // Everyone holds it: nothing more is cast and no mana goes.
    now += 5000;
    human_tick(&env, &mut squad, now);
    assert!(squad.tasks_for_test().is_empty());
    assert_eq!(squad.mana_for_test(ids[0]), mana - spell.mana);
}

#[test]
fn a_wolf_the_rogue_already_paid_for_its_bots_reaches_the_players_for_free() {
    let Some(mut env) = natural_env(8, 0) else {
        return;
    };
    let Some((mut squad, mut now, _pid, ids)) = favours(&mut env) else {
        return;
    };
    squad.natural_rogue_for_test(ids[0], 50, env.session.position);
    let spell = {
        let catalog = env.lobby.skills.as_ref().unwrap();
        catalog
            .spells
            .values()
            .find(|s| {
                s.id / 1000 % 100 >= 7 && s.id % 1000 == 30 && s.moral == 6 && s.id / 1000 == 108
            })
            .map(|s| s.id)
    };
    let Some(spell) = spell else { return };
    squad.wolf_paid_for_test(ids[0], spell, now);
    let mana = squad.mana_for_test(ids[0]);
    now += 1000;
    human_tick(&env, &mut squad, now);
    finish(&env, &mut squad, &mut now);
    assert!(has_wolf(&env, env.player));
    assert_eq!(squad.mana_for_test(ids[0]), mana, "paid already");
}

#[test]
fn a_lone_natural_priest_joins_an_existing_natural_party_with_room() {
    let Some(rules) = CreationRules::load(&reko_common::game_dir()).ok() else {
        return;
    };
    let Some(env) = natural_env(0, 3) else { return };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 3);
    let ids = squad.natural_ids();
    let nation = |squad: &Squad, i: u16| {
        squad
            .probe()
            .into_iter()
            .find(|p| p.id == i)
            .unwrap()
            .nation
    };
    if ids
        .iter()
        .any(|&i| nation(&squad, i) != nation(&squad, ids[0]))
    {
        return;
    }
    squad.make_for_test(ids[0], 1, 1);
    squad.make_for_test(ids[1], 2, 1);
    squad.force_party(&ids[..2]);
    squad.make_priest_for_test(ids[2], &rules);
    run(&env, &mut squad, &mut now, 4);
    assert_eq!(
        squad.party_of_for_test(ids[2]),
        squad.party_of_for_test(ids[0]),
        "the priest took the open seat"
    );
    assert!(squad.party_of_for_test(ids[2]).is_some());
}

#[test]
fn live_rate_updates_do_not_block_hunter_ticks_or_party_kill_rewards() {
    use std::{
        sync::{Arc, Barrier, mpsc},
        thread,
        time::Duration,
    };
    let Some(mut env) = small(1, |_| {}) else {
        return;
    };
    let mut squad = env.spawn();
    let mut mate = crate::social::tests::player(&env.lobby, "RateMate", 1, 80);
    let position = env.world.inner.lock().unwrap().mobs[&MONSTER].position;
    env.move_player(position);
    mate.position = position;
    let mut book = {
        let db = env.lobby.db.lock().unwrap();
        db.execute_batch(r#"INSERT INTO character_privileges VALUES('test',0,1);
        INSERT INTO world_reference_rules VALUES('MONSTER_REWARD',100,'{"iExp":"1000","iLoyalty":"10"}');
        INSERT INTO world_reference_rules VALUES('QUEST_MONSTER',101,'{"sNum1a":"100","sCount1":"5"}');
        INSERT INTO character_quests VALUES('test',0,101,1),('RateMate',0,101,1);
        INSERT INTO world_monster_loot VALUES(100,1000,0);"#).unwrap();
        crate::loot::Book::load(&db, env.lobby.combat.as_ref().unwrap()).unwrap()
    };
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.synchronize("RateMate", &mate);
        hub.parties
            .insert(env.player, vec![env.player, mate.player_id]);
    }
    book.social = Some(env.lobby.social.clone());
    env.world.social = Some(env.lobby.social.clone());
    let world = Arc::new(env.world);
    env.lobby.monsters = Some(world.clone());
    let (done, wait) = mpsc::channel();
    // The timeout lives outside the worker scope. A recursive lock cannot
    // block the test harness while it waits to join a stalled worker.
    let worker = thread::spawn(move || {
        let lobby = &env.lobby;
        let actor = env.session.clone();
        let change = |command: &[u8]| {
            let response = crate::operator_chat::command(lobby, "test", &actor, command).unwrap();
            assert!(response.windows(6).any(|s| s == b"set to"));
        };
        let deps = || hunt_bot::tick_deps(lobby, lobby.combat.as_ref().unwrap());
        change(b"op rate all 2");
        let first = deps();
        assert_eq!((first.exp_percent, first.coin_percent), (200, 200));
        assert!(lobby.rates.try_lock().is_ok());
        let start = Barrier::new(4);
        thread::scope(|scope| {
            for command in [b"op rate all 2", b"op rate all 3"] {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..16 {
                        change(command);
                    }
                });
            }
            scope.spawn(|| {
                start.wait();
                let now = skills::now_ms();
                for i in 1..=32 {
                    let snapshot = deps();
                    assert!(matches!(
                        (snapshot.exp_percent, snapshot.coin_percent),
                        (200, 200) | (300, 300)
                    ));
                    hunt_bot::step(
                        &world,
                        &lobby.social,
                        &env.config,
                        &snapshot,
                        &mut squad,
                        now + i * 500,
                    );
                }
            });
            start.wait();
            for count in 1..=5 {
                {
                    let mut inner = world.inner.lock().unwrap();
                    let mob = inner.mobs.get_mut(&MONSTER).unwrap();
                    mob.hp = 1;
                    mob.damage_by.clear();
                }
                assert!(
                    world
                        .hit_owned(
                            MONSTER,
                            player_attack(position),
                            Some(&actor.character.name),
                            || Ok(())
                        )
                        .unwrap()
                        .dead
                );
                for (account, s) in [("test", &mut env.session), ("RateMate", &mut mate)] {
                    let before = s.rewards.experience;
                    crate::quest_rewards::settle_logout(lobby, account, s);
                    assert!(s.rewards.experience > before);
                    assert_eq!(
                        crate::quests::counts(&lobby.db.lock().unwrap(), account, 0, 101).unwrap()
                            [0],
                        count
                    );
                }
                assert!(
                    book.kill_and_loot(lobby, "test", &mut env.session, 100, crate::loot::GOLD)
                        .unwrap()
                );
            }
        });
        let saved = {
            let db = lobby.db.lock().unwrap();
            for account in ["test", "RateMate"] {
                assert!(crate::starter::coins(&db, account, 0).unwrap() > 1_000_000);
            }
            crate::rates::load(&db).unwrap()
        };
        assert_eq!(saved, *lobby.rates.lock().unwrap());
        done.send(()).unwrap();
    });
    assert_ne!(
        wait.recv_timeout(Duration::from_secs(20)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "hunter tick or reward worker blocked"
    );
    worker.join().unwrap();
}

// ---- Natural bots: stall places and the reset ----------------------------

/// Stands a natural bot up at a stall (a listed item) as a bot leaving town does.
fn stall_up(env: &Env, squad: &mut Squad, id: u16, item: crate::starter::Item, now: u64) {
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(env);
        nat.bag[0] = item;
    }
    let rec = crate::hunt_bot::StallRec {
        until: now + 30 * 60_000,
        prices: vec![(0, item.id, 300_000)],
    };
    stand_by_player(env, squad, id, now);
    squad.begin_stall(&env.config, id, rec, now);
}

fn hunter_at(env: &Env, id: u16) -> (f32, f32) {
    let hub = env.lobby.social.lock().unwrap();
    let p = hub.hunters[&id].session.position;
    (f32::from(p.x), f32::from(p.z))
}

fn apart(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The real Moradon collision map (the fixture world has none); `false` when
/// the client files are missing.
fn moradon_terrain(env: &mut Env) -> bool {
    env.config.terrain = std::sync::Arc::new(Terrain::load(&reko_common::game_dir(), &[21]));
    env.config.terrain.has_zone(21)
}

/// Seeded merchants' stall spots (decimetres) of the shipped data.
fn merchant_spots(env: &Env) -> Vec<(f32, f32)> {
    let db = env.lobby.db.lock().unwrap();
    crate::merchant_bot::stall_spots(&db, 21)
        .iter()
        .map(|s| (s.0, s.1))
        .collect()
}

/// A wall-clearance check for a stall place in decimetres.
fn clear_of_walls(env: &Env, p: (f32, f32)) -> bool {
    env.config
        .terrain
        .open_around(21, p.0 / 10.0, p.1 / 10.0, 3.0)
}

#[test]
fn natural_stalls_stand_around_the_plaza_and_keep_off_walls_and_each_other() {
    let Some(mut env) = natural_env(0, 4) else {
        return;
    };
    if !moradon_terrain(&mut env) {
        return;
    }
    with_economy(&mut env);
    env.config.stall_spots = merchant_spots(&env)
        .into_iter()
        .map(|p| (p.0, p.1, 0))
        .collect();
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 4);
    let item = pricey_item(&env);
    let ids = squad.natural_ids();
    for &id in &ids {
        stall_up(&env, &mut squad, id, item, now);
        run(&env, &mut squad, &mut now, 3);
    }
    // Stalls open only after the bot walks to its reserved place.
    for _ in 0..600 {
        if ids
            .iter()
            .all(|id| env.lobby.social.lock().unwrap().stalls.contains_key(id))
        {
            break;
        }
        run(&env, &mut squad, &mut now, 1);
    }
    assert!(
        ids.iter()
            .all(|id| env.lobby.social.lock().unwrap().stalls.contains_key(id))
    );
    let (plaza, radius) = Config::plaza_for_test();
    let places: Vec<(f32, f32)> = ids.iter().map(|&id| hunter_at(&env, id)).collect();
    for (i, p) in places.iter().enumerate() {
        assert!(clear_of_walls(&env, *p), "three metres from walls: {p:?}");
        assert!(apart(*p, plaza) <= radius * 10.0, "inside the ring: {p:?}");
        for q in &places[i + 1..] {
            assert!(apart(*p, *q) >= 30.0, "three metres apart: {p:?} {q:?}");
        }
    }
    // The place is what is saved, so a restart stands there again.
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    for &id in &ids {
        let name = squad.name_of_for_test(id);
        let (x, z): (f32, f32) = env
            .lobby
            .db
            .lock()
            .unwrap()
            .query_row("SELECT x,z FROM natural_bots WHERE name=?1", [&name], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let shown = hunter_at(&env, id);
        assert!(
            apart((x * 10.0, z * 10.0), shown) <= 10.0,
            "{name}: {x} {z}"
        );
    }
}

#[test]
fn many_natural_stalls_spread_around_the_plaza_thinning_out_toward_the_edge() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    if !moradon_terrain(&mut env) {
        return;
    }
    with_economy(&mut env);
    // Some merchant stalls stand at their spots already.
    let merchants: Vec<(f32, f32)> = merchant_spots(&env).into_iter().take(20).collect();
    assert_eq!(merchants.len(), 20);
    let (plaza, radius) = Config::plaza_for_test();
    let placed = env.config.plaza_stalls_for_test(&merchants, 150, 7);
    assert_eq!(placed.len(), 150, "the plaza holds every stall");
    for (i, p) in placed.iter().enumerate() {
        assert!(clear_of_walls(&env, *p), "three metres from walls: {p:?}");
        assert!(apart(*p, plaza) <= radius * 10.0, "inside the ring: {p:?}");
        assert!(
            !(p.0 >= 2960.0 && p.0 <= 3170.0 && p.1 >= 3700.0 && p.1 <= 3800.0),
            "not at the foot of the south-west wall: {p:?}"
        );
        for q in placed[i + 1..].iter().chain(merchants.iter()) {
            assert!(apart(*p, *q) >= 30.0, "three metres apart: {p:?} {q:?}");
        }
    }
    // Density (stalls per area) is higher near the plaza than at the edge.
    let ring = |lo: f32, hi: f32| {
        let n = placed
            .iter()
            .filter(|p| (lo * 10.0..hi * 10.0).contains(&apart(**p, plaza)))
            .count();
        n as f32 / (hi * hi - lo * lo)
    };
    let (inner, outer) = (ring(6.0, 20.0), ring(radius - 8.0, radius));
    assert!(
        inner > 2.0 * outer,
        "denser around the plaza: {inner} against {outer}"
    );
}

#[test]
fn a_stall_is_planned_in_moradon_only() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let item = pricey_item(&env);
    let catalog = env.lobby.combat.as_ref().unwrap();
    let character = character_of(&env, &squad, id);
    let nation = squad.nation_of_for_test(id);
    let offer = |squad: &mut Squad, zone: u8| {
        // (A visit may sell the goods: give them again each time.)
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
        nat.stall = None;
        // (Stalls are the day's rest: the day's play is spent.)
        nat.played_ms = nat.budget_ms;
        squad.exit_visit_stalls_for_test(&env.config, catalog, &character, id, zone, now)
    };
    assert!(offer(&mut squad, 21), "a stall in Moradon");
    assert!(
        !offer(&mut squad, nation),
        "no stall in the homeland town: the bot logs out"
    );
}

#[test]
fn a_natural_reset_removes_every_natural_bot_and_their_clans_and_nothing_else() {
    let Some(mut env) = natural_env(1, 6) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 6, 2_000_000);
    clan_cycles(&env, &mut squad, &mut now, 400);
    let names = squad.natural_names();
    let db = |sql: &str| -> i64 {
        env.lobby
            .db
            .lock()
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    };
    // One bot stands at a stall with goods; a player clan exists too.
    let item = pricey_item(&env);
    // (Which classes can wear the item depends on the roster: the first bot
    // that keeps it in its bag stands.)
    let mut stand = None;
    for &id in &ids {
        stall_up(&env, &mut squad, id, item, now);
        run(&env, &mut squad, &mut now, 3);
        if env.lobby.social.lock().unwrap().stalls.contains_key(&id) {
            stand = Some(id);
            break;
        }
    }
    let stand = stand.expect("a bot stands at a stall");
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO clans(id,name,nation) VALUES(29999,'PlayerClanX',1)",
            [],
        )
        .unwrap();
    assert!(
        db("SELECT count(*) FROM natural_bot_clans") > 0,
        "bot clans exist"
    );
    assert!(db("SELECT count(*) FROM clans") >= 2);
    let seeded = env
        .lobby
        .social
        .lock()
        .unwrap()
        .hunters
        .keys()
        .filter(|&&id| id < crate::bots::NATURAL_FIRST)
        .count();
    // (One on its way out may still stand beside its successor.)
    assert!(seeded >= 1);
    assert!(
        env.lobby.social.lock().unwrap().stalls.contains_key(&stand),
        "the stall is open"
    );

    env.config.request_natural_reset();
    squad.run_reset(&env.config, &env.lobby, now);
    run(&env, &mut squad, &mut now, 2);

    assert!(squad.natural_ids().is_empty(), "no natural bot is online");
    assert!(
        squad.benched().iter().all(|i| i.nat.is_none()),
        "none benched"
    );
    for table in [
        "natural_bots",
        "natural_bot_items",
        "natural_bot_inn",
        "natural_bot_quests",
        "natural_bot_clans",
        "natural_bot_pals",
        "natural_bot_points",
    ] {
        assert_eq!(db(&format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
    assert_eq!(
        db("SELECT count(*) FROM clans"),
        1,
        "only the player clan is left"
    );
    assert_eq!(db("SELECT count(*) FROM clans WHERE name='PlayerClanX'"), 1);
    {
        let hub = env.lobby.social.lock().unwrap();
        assert!(hub.stalls.is_empty(), "stalls are closed");
        assert!(!hub.hunters.is_empty(), "the seeded hunter stays");
        assert!(
            hub.hunters
                .keys()
                .all(|&id| id < crate::bots::NATURAL_FIRST)
        );
    }
    for name in &names {
        assert!(!crate::bots::name_reserved(name), "{name} is free again");
    }

    // The stored count stays: new level-1 characters appear.
    assert_eq!(env.config.natural_wanted(), 6);
    for _ in 0..12 {
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
        if squad.natural_ids().len() >= 6 {
            break;
        }
    }
    let fresh = squad.natural_ids();
    assert_eq!(fresh.len(), 6, "the population starts over");
    for id in fresh {
        assert_eq!((squad.level_of(id), squad.xp_of(id)), (1, 0));
    }
}

#[test]
fn a_stall_outside_moradon_is_not_moved_and_a_restored_stall_at_a_wall_is_placed_anew() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    if !moradon_terrain(&mut env) {
        return;
    }
    with_economy(&mut env);
    env.config.stall_spots = vec![(3300.0, 4050.0, 0), (3230.0, 4050.0, 0)];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let (id, other) = (squad.natural_ids()[0], squad.natural_ids()[1]);
    let item = pricey_item(&env);
    // Outside Moradon the bot stays where it stands.
    stall_up(&env, &mut squad, id, item, now);
    let nation = squad.nation_of_for_test(id);
    squad.set_place_for_test(id, nation, 1);
    let before = hunter_at(&env, id);
    run(&env, &mut squad, &mut now, 3);
    assert_eq!(hunter_at(&env, id), before, "no Moradon place elsewhere");
    // In Moradon: one stall saved at the foot of a wall, one at a good place.
    let (plaza, radius) = Config::plaza_for_test();
    let mut wall = None;
    let mut good = None;
    for dx in (-300..=300).step_by(10) {
        for dz in (-300..=300).step_by(10) {
            let p = (plaza.0 + dx as f32, plaza.1 + dz as f32);
            if apart(p, plaza) > radius * 10.0
                || !env.config.terrain.walkable(21, p.0 / 10.0, p.1 / 10.0)
            {
                continue;
            }
            if env.config.stall_site_ok_for_test(p) {
                good.get_or_insert(p);
            } else if !clear_of_walls(&env, p) {
                wall.get_or_insert(p);
            }
        }
    }
    let (wall, good) = (wall.expect("a spot by a wall"), good.expect("a good spot"));
    assert!(!env.config.stall_site_ok_for_test(wall));
    let rec = |now: u64| crate::hunt_bot::StallRec {
        until: now + 30 * 60_000,
        prices: vec![(0, item.id, 300_000)],
    };
    let names = [squad.name_of_for_test(id), squad.name_of_for_test(other)];
    stall_up(&env, &mut squad, other, item, now);
    for (who, p) in [(id, wall), (other, good)] {
        squad.set_place_for_test(who, 21, 1);
        squad.stand_in_town(who, p.0 / 10.0, p.1 / 10.0, now);
        squad.begin_stall(&env.config, who, rec(now), now);
    }
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.hunters.clear();
        hub.stalls.clear();
    }
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    for _ in 0..600 {
        if env.lobby.social.lock().unwrap().stalls.len() == 2 {
            break;
        }
        run(&env, &mut again, &mut later, 1);
    }
    assert_eq!(env.lobby.social.lock().unwrap().stalls.len(), 2);
    let stand = |name: &str| {
        let id = again
            .natural_ids()
            .into_iter()
            .find(|&i| again.name_of_for_test(i).eq_ignore_ascii_case(name))
            .expect("the bot logged in again");
        assert_eq!(again.plan_of(id), "stall");
        hunter_at(&env, id)
    };
    let moved = stand(&names[0]);
    assert!(apart(moved, wall) > 30.0, "the wall stall moved: {moved:?}");
    assert!(env.config.stall_site_ok_for_test(moved), "to a good place");
    let kept = stand(&names[1]);
    assert!(apart(kept, good) <= 10.0, "a good stall stays: {kept:?}");
}

#[test]
fn restored_stalls_that_pile_up_or_hug_a_merchant_are_spread_and_a_lone_good_one_stays() {
    let Some(mut env) = natural_env(0, 4) else {
        return;
    };
    if !moradon_terrain(&mut env) {
        return;
    }
    with_economy(&mut env);
    env.config.stall_spots = merchant_spots(&env)
        .into_iter()
        .map(|p| (p.0, p.1, 0))
        .collect();
    // One seeded merchant stands at the first spot of the list.
    let merchant = {
        let db = env.lobby.db.lock().unwrap();
        let catalog = env.lobby.combat.as_ref().unwrap();
        let market = crate::merchant_bot::Market::load(&db, catalog)
            .unwrap()
            .expect("merchant rules");
        let mut hub = env.lobby.social.lock().unwrap();
        crate::merchant_bot::resize(&mut hub, &db, &market, catalog, 1, skills::now_ms(), 1)
            .unwrap();
        let m = hub
            .bots
            .values()
            .next()
            .expect("a merchant")
            .session
            .position;
        (f32::from(m.x), f32::from(m.z))
    };
    let (plaza, radius) = Config::plaza_for_test();
    let mut goods = Vec::new();
    for dx in (-300..=300).step_by(10) {
        for dz in (-300..=300).step_by(10) {
            let p = (plaza.0 + dx as f32, plaza.1 + dz as f32);
            if apart(p, plaza) <= radius * 10.0
                && env.config.stall_site_ok_for_test(p)
                && apart(p, merchant) > 100.0
            {
                goods.push(p);
            }
        }
    }
    let (pile, lone) = (goods[0], *goods.last().unwrap());
    assert!(apart(pile, lone) > 100.0);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 4);
    let item = pricey_item(&env);
    let ids = squad.natural_ids();
    let names: Vec<String> = ids.iter().map(|&id| squad.name_of_for_test(id)).collect();
    // Two stalls on one point, one next to the merchant, one alone.
    let saved = [pile, pile, (merchant.0 + 15.0, merchant.1), lone];
    for (&id, p) in ids.iter().zip(saved) {
        stall_up(&env, &mut squad, id, item, now);
        squad.set_place_for_test(id, 21, 1);
        squad.stand_in_town(id, p.0 / 10.0, p.1 / 10.0, now);
        squad.begin_stall(
            &env.config,
            id,
            crate::hunt_bot::StallRec {
                until: now + 30 * 60_000,
                prices: vec![(0, item.id, 300_000)],
            },
            now,
        );
    }
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.hunters.clear();
        hub.stalls.clear();
    }
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    run(&env, &mut again, &mut later, 24);
    run(&env, &mut again, &mut later, 3);
    let at = |name: &str| {
        let id = again
            .natural_ids()
            .into_iter()
            .find(|&i| again.name_of_for_test(i).eq_ignore_ascii_case(name))
            .expect("the bot logged in again");
        assert_eq!(again.plan_of(id), "stall");
        hunter_at(&env, id)
    };
    let places: Vec<(f32, f32)> = names.iter().map(|n| at(n)).collect();
    for (i, p) in places.iter().enumerate() {
        assert!(env.config.stall_site_ok_for_test(*p), "{p:?}");
        assert!(apart(*p, merchant) >= 30.0, "off the merchant: {p:?}");
        for q in &places[i + 1..] {
            assert!(apart(*p, *q) >= 30.0, "three metres apart: {p:?} {q:?}");
        }
    }
    assert!(apart(places[3], lone) <= 10.0, "the lone good stall stays");
}

// ---- Natural bots: the level-band director --------------------------------

fn accounts(levels: &[(usize, u8)]) -> [usize; hunt_bot::BANDS] {
    let mut have = [0; hunt_bot::BANDS];
    for &(n, level) in levels {
        have[hunt_bot::band_of(level)] += n;
    }
    have
}

#[test]
fn the_band_table_sums_to_everyone_and_maps_levels_to_bands() {
    assert_eq!(hunt_bot::SHARES.iter().sum::<u32>(), 100);
    for (level, band) in [
        (1, 0),
        (24, 0),
        (25, 1),
        (34, 1),
        (35, 2),
        (44, 2),
        (45, 3),
        (49, 3),
        (50, 4),
        (59, 4),
        (60, 5),
        (69, 5),
        (70, 6),
        (80, 6),
    ] {
        assert_eq!(hunt_bot::band_of(level), band, "level {level}");
    }
}

#[test]
fn a_mature_population_gets_the_end_state_shares() {
    let have = [900; hunt_bot::BANDS];
    assert_eq!(
        hunt_bot::targets(500, &have),
        [30, 35, 45, 40, 150, 150, 50]
    );
    // Moradon keeps six percent.
    assert_eq!(hunt_bot::targets(1_000, &have)[0], 60);
    for count in [1, 7, 19, 20, 33, 100, 499, 1_000] {
        assert_eq!(
            hunt_bot::targets(count, &have).iter().sum::<usize>(),
            count,
            "count {count}"
        );
    }
}

#[test]
fn the_targets_never_ask_for_levels_the_population_has_not_reached() {
    // The best bot is level 40: nothing above its band, Moradon keeps its
    // floor, and the rest goes to the two highest bands that exist (3 to 2).
    let have = accounts(&[(5, 3), (300, 28), (300, 40)]);
    let t = hunt_bot::targets(500, &have);
    assert_eq!(t[3..], [0, 0, 0, 0], "no bands above the best level");
    assert_eq!(t[0], 30, "Moradon floor of 6 percent");
    assert_eq!(t.iter().sum::<usize>(), 500);
    assert!(
        t[2] > t[1] && t[1] > 100,
        "the 35-44 band carries most: {t:?}"
    );
    assert_eq!(t[2], 279);
    assert_eq!(t[1], 191);
    // A band without accounts below the best level donates upward too.
    let have = accounts(&[(5, 3), (300, 28), (300, 55)]);
    let t = hunt_bot::targets(500, &have);
    assert_eq!((t[2], t[3], t[5], t[6]), (0, 0, 0, 0), "{t:?}");
    assert_eq!(t[0], 30);
    assert!(t[4] > 150, "the donated share lands on the top band: {t:?}");
    assert_eq!(t.iter().sum::<usize>(), 500);
    // Everyone level 1: only Moradon exists.
    assert_eq!(hunt_bot::targets(500, &[10, 0, 0, 0, 0, 0, 0])[0], 500);
}

#[test]
fn a_band_never_gets_more_than_its_accounts_and_the_rest_moves_up() {
    let have = accounts(&[(5, 3), (10, 28), (300, 55), (300, 65), (50, 75)]);
    let t = hunt_bot::targets(500, &have);
    assert!(t[1] <= 10 && t[6] <= 50, "{t:?}");
    assert_eq!(t.iter().sum::<usize>(), 500);
    assert_eq!(t[0], 30);
}

/// Natural bots logged in, with levels given to them in order.
fn level_naturals(env: &Env, squad: &mut Squad, now: &mut u64, levels: &[u8]) -> Vec<u16> {
    for _ in 0..80 {
        run(env, squad, now, 24);
        *now += 11 * 60_000;
        if squad.natural_ids().len() >= levels.len() {
            break;
        }
    }
    let ids = squad.natural_ids();
    assert_eq!(ids.len(), levels.len(), "natural bots logged in");
    for (&id, &level) in ids.iter().zip(levels) {
        squad.natural_set_progress(id, level, 0);
    }
    ids
}

#[test]
fn the_director_logs_out_over_full_bands_gradually_and_spares_player_parties() {
    let Some(env) = natural_env(0, 20) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    // Six bots at 25-34 (target 1), the rest where they belong.
    let levels = [
        28, 28, 29, 30, 31, 32, 40, 41, 47, 48, 55, 55, 56, 57, 65, 65, 66, 67, 72, 73,
    ];
    let ids = level_naturals(&env, &mut squad, &mut now, &levels);
    // (Supplied, so no bot leaves its party for a shop during the run.)
    for &id in &ids {
        squad.nat_mut(id).bag = bag_without_supplies(&env);
    }
    let low: Vec<u16> = ids[..6].to_vec();
    // Two of the low bots are in a party with a player: they are never sent home.
    squad.force_party(&low[..2]);
    let pid = squad.party_of_for_test(low[0]).unwrap();
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 28;
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    let plan_count = |squad: &Squad, plan: &str| {
        squad
            .probe()
            .iter()
            .filter(|p| p.id >= crate::bots::NATURAL_FIRST && p.plan == plan)
            .count()
    };
    let before: Vec<usize> = (0..hunt_bot::BANDS)
        .map(|b| {
            squad
                .probe()
                .iter()
                .filter(|p| p.id >= crate::bots::NATURAL_FIRST)
                .filter(|p| hunt_bot::band_of(p.level) == b)
                .count()
        })
        .collect();
    // One manage interval sends at most a couple home.
    for _ in 0..11 {
        run(&env, &mut squad, &mut now, 1);
        active(&env);
        human_tick(&env, &mut squad, now);
    }
    assert!(plan_count(&squad, "logout") <= 2, "gradual");
    // A bot may leave a party for its own reasons (supplies, a full bag, a quest;
    // which bots need them depends on their jobs, i.e. on the names other tests
    // reserved), so the check is per tick: while a low bot is in the party with
    // the player the director never sends it home.
    for _ in 0..1_200 {
        for p in squad.probe().iter().filter(|p| low[..2].contains(&p.id)) {
            if p.party.is_some() {
                assert_eq!(p.plan, "hunt", "the director spares a player's party");
            }
        }
        run(&env, &mut squad, &mut now, 1);
        active(&env);
        human_tick(&env, &mut squad, now);
    }
    let after: Vec<usize> = (0..hunt_bot::BANDS)
        .map(|b| {
            squad
                .probe()
                .iter()
                .filter(|p| p.id >= crate::bots::NATURAL_FIRST && p.plan != "logout")
                .filter(|p| hunt_bot::band_of(p.level) == b)
                .count()
        })
        .collect();
    assert!(
        after[1] < before[1],
        "the 25-34 band was thinned: {after:?}"
    );
    // Bands that were not over target are left alone.
    for b in 2..hunt_bot::BANDS {
        assert!(
            after[b] >= before[b].saturating_sub(1),
            "band {b}: {after:?} {before:?}"
        );
    }
    // Moradon is short: a level-1 account was made for it.
    let idents = squad.natural_idents(&env.config);
    assert!(idents.iter().any(|i| i.level == 1), "a new Moradon account");
    // (Where the ones sent home are by now, on a stall trip, on the bench or
    // logged back in, depends on their goods and so on the reserved names.)
}

#[test]
fn the_director_logs_accounts_in_by_band_and_makes_none_while_one_rests_in_moradon() {
    let Some(env) = natural_env(0, 20) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let now = skills::now_ms();
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: Some(&env.starters),
    };
    // Sixty rested accounts, due now, at levels covering every band.
    for _ in 0..60 {
        assert!(squad.make_natural_for_test(&env.config, &deps, now));
    }
    let spread = [3u8, 12, 28, 38, 47, 55, 65, 75];
    squad.bench_edit_for_test(|i, ident| {
        ident.level = spread[i % spread.len()];
        ident.next_login = 0;
    });
    let have = accounts(
        &spread
            .iter()
            .enumerate()
            .map(|(k, &l)| ((60 + 7 - k) / 8, l))
            .collect::<Vec<_>>(),
    );
    let mut now = now;
    run(&env, &mut squad, &mut now, 200);
    let ids = squad.natural_ids();
    assert_eq!(ids.len(), 20, "the count is online, not the accounts");
    let want = hunt_bot::targets(20, &have);
    for b in 0..hunt_bot::BANDS {
        let online = squad
            .probe()
            .iter()
            .filter(|p| hunt_bot::band_of(p.level) == b)
            .count();
        assert_eq!(online, want[b], "band {b}: {want:?}");
    }
    assert_eq!(
        squad.natural_idents(&env.config).len(),
        60,
        "no account is made while accounts rest in Moradon's band"
    );
}

#[test]
fn a_bot_logging_out_outside_moradon_travels_there_and_stands_at_a_stall() {
    let Some(mut env) = natural_env(0, 8) else {
        return;
    };
    with_economy(&mut env);
    let spots = {
        let db = env.lobby.db.lock().unwrap();
        crate::merchant_bot::stall_spots(&db, 21)
    };
    assert!(spots.len() > 20, "the Moradon spot list");
    env.config.stall_spots = spots.clone();
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = level_naturals(&env, &mut squad, &mut now, &[30; 8]);
    let item = pricey_item(&env);
    for &id in &ids {
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, 30);
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
        // (Goods that are a small part of a bot's wealth are sold to the town
        // NPC instead of listed: with the same job-dependent kit the test
        // would depend on the names the other tests reserved.)
        nat.coins = 0;
        nat.equip = Default::default();
        // (Stalls are the day's rest: the day's play is spent.)
        squad.natural_spend_budget(id);
        squad.natural_logout_for_test(&env.config, id, now);
    }
    let travelling: Vec<u16> = ids
        .iter()
        .copied()
        .filter(|&id| plan_of(&squad, id) == "transfer")
        .collect();
    assert!(
        !travelling.is_empty(),
        "some bots go to Moradon for a stall"
    );
    for &id in &ids {
        assert!(matches!(plan_of(&squad, id), "transfer" | "logout"));
    }
    let state = |squad: &Squad, id: u16| {
        squad
            .probe()
            .iter()
            .find(|p| p.id == id)
            .map_or("gone", |p| p.plan)
    };
    // (Ids are login slots: a bot that logged out may leave its id to a new
    // one, so the travellers are known by name.)
    let names: Vec<String> = travelling
        .iter()
        .map(|&id| squad.name_of_for_test(id))
        .collect();
    let same = |squad: &Squad, k: usize| squad.name_of_for_test(travelling[k]) == names[k];
    for _ in 0..16_000 {
        // (A spent bot does its town business, a visit, before its stall.)
        if (0..travelling.len()).all(|k| {
            !same(&squad, k)
                || !matches!(
                    state(&squad, travelling[k]),
                    "transfer" | "logout" | "visit"
                )
        }) {
            break;
        }
        run(&env, &mut squad, &mut now, 1);
    }
    // Time to walk from where it arrived to the stall place (it opens on arrival).
    run(&env, &mut squad, &mut now, 600);
    // Every traveller reached Moradon. Most stand at a stall around the plaza;
    // one whose goods the town NPC bought first (what a bot keeps depends on its
    // job, which depends on the names other tests reserved) logged out there
    // with nothing to list.
    let mut standing = 0;
    for (k, &id) in travelling.iter().enumerate() {
        if same(&squad, k) && state(&squad, id) == "stall" {
            standing += 1;
            let p = hunter_at(&env, id);
            let (plaza, radius) = Config::plaza_for_test();
            assert!(
                apart(plaza, p) <= radius * 10.0,
                "around the plaza of Moradon: {p:?}"
            );
            let hub = env.lobby.social.lock().unwrap();
            assert!(crate::merchant::stall_lines(&hub, id).is_some());
        } else {
            let name = names[k].clone();
            let ident = squad
                .benched()
                .iter()
                .find(|i| i.name == name)
                .unwrap_or_else(|| panic!("it logged out: {}", state(&squad, id)));
            assert_eq!(ident.zone, 21, "it logged out in Moradon");
            assert!(ident.nat.as_ref().unwrap().stall.is_none());
        }
    }
    assert!(standing >= 1, "some bot stands at a stall");
}

/// A bot whose day's play time is spent always stands as a merchant for its
/// rest (no roll), until its own next day starts; one with nothing to sell
/// logs out until then.
#[test]
fn a_spent_bot_with_goods_stands_as_a_merchant_until_its_next_day() {
    let Some(mut env) = natural_env(0, 8) else {
        return;
    };
    with_economy(&mut env);
    let spots = {
        let db = env.lobby.db.lock().unwrap();
        crate::merchant_bot::stall_spots(&db, 21)
    };
    env.config.stall_spots = spots;
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = level_naturals(&env, &mut squad, &mut now, &[30; 8]);
    let item = far_off_item(&env);
    let started = now;
    let (with_goods, without) = ids.split_at(6);
    for &id in &ids {
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, 30);
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.coins = 0;
        nat.equip = Default::default();
        if with_goods.contains(&id) {
            nat.bag[0] = item;
        }
        squad.natural_same_day_for_test(id, now);
        squad.natural_spend_budget(id);
        squad.natural_logout_for_test(&env.config, id, now);
    }
    for &id in with_goods {
        assert_eq!(
            plan_of(&squad, id),
            "transfer",
            "a spent bot with goods always goes to stand at a stall"
        );
    }
    for &id in without {
        assert_eq!(
            plan_of(&squad, id),
            "visit",
            "nothing to sell: its town business first, then it leaves"
        );
    }
    // The town business (a visit of 3 to 8 minutes) comes before the stall.
    for _ in 0..6 {
        run(&env, &mut squad, &mut now, 4_000);
    }
    let day = hunt_bot::DAY_MS;
    let mut standing = 0;
    for &id in with_goods {
        if plan_of(&squad, id) != "stall" {
            continue;
        }
        standing += 1;
        let nat = squad.natural_data(id);
        let own = ((started + nat.offset) / day + 1) * day - nat.offset;
        let until = nat.stall.as_ref().expect("a stall").until;
        assert!(
            (own..=own + hunt_bot::NEXT_DAY_JITTER_MINUTES * 60_000).contains(&until),
            "the stall lasts until the bot's next day: {until} {own}"
        );
    }
    assert!(standing >= 1, "some bot stands at a stall");
    // Those without goods wait on the bench until their own next day.
    for &id in without {
        let name = squad.name_of_for_test(id);
        let ident = squad.benched().iter().find(|i| i.name == name).cloned();
        let Some(ident) = ident else { continue };
        let nat = ident.nat.as_ref().unwrap();
        let own = ((started + nat.offset) / day + 1) * day - nat.offset;
        assert!(ident.next_login >= own);
        assert!(
            ident.next_login <= own + hunt_bot::NEXT_DAY_JITTER_MINUTES * 60_000,
            "{} {own}",
            ident.next_login
        );
    }
    // After the rest the stall closes and the bot plays its new day.
    let stand: Vec<(String, u64)> = with_goods
        .iter()
        .filter(|&&id| plan_of(&squad, id) == "stall")
        .map(|&id| {
            let nat = squad.natural_data(id);
            (squad.name_of_for_test(id), nat.stall.unwrap().until)
        })
        .collect();
    let latest = stand.iter().map(|s| s.1).max().unwrap();
    now = latest + 1;
    run(&env, &mut squad, &mut now, 10);
    for (name, _) in &stand {
        let ident = squad
            .natural_idents(&env.config)
            .into_iter()
            .find(|i| &i.name == name)
            .unwrap();
        let nat = ident.nat.unwrap();
        assert_eq!(nat.day, (now + nat.offset) / day, "a new day started");
        assert!(nat.played_ms < 60_000, "with a fresh budget");
        assert!(nat.stall.is_none(), "the stall closed");
    }
}

/// A free hunter near the player, with the player level matched to it.
fn solo_invite_env(seeded: usize) -> Option<(Env, Squad, u64, Vec<u16>)> {
    let env = natural_env(seeded, 0)?;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    let ids: Vec<u16> = squad.probe().iter().map(|p| p.id).collect();
    let level = squad.level_of(ids[0]);
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = level;
    Some((env, squad, now, ids))
}

fn accept_invite(env: &Env, squad: &mut Squad, now: u64) {
    let mut hub = env.lobby.social.lock().unwrap();
    crate::party::process(&mut hub, env.player, &[0x2f, 2, 1]);
    drop(hub);
    human_tick(env, squad, now);
}

#[test]
fn a_solo_bot_invites_forms_the_party_stays_and_dissolves_when_the_player_leaves() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(1) else {
        return;
    };
    assert!(squad.party_ids().is_empty(), "the bot is alone");
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"party pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let invites = packets_with(&env, &[0x2f, 2]);
    assert_eq!(invites.len(), 1, "the solo bot invites");
    assert_eq!(u16::from_le_bytes([invites[0][2], invites[0][3]]), ids[0]);
    assert!(squad.party_ids().is_empty(), "no party before the accept");
    now += 1000;
    accept_invite(&env, &mut squad, now);
    let pid = {
        let hub = env.lobby.social.lock().unwrap();
        hub.bot_link.party_of(env.player).expect("joined")
    };
    assert_eq!(squad.party_of(pid).unwrap().1, vec![ids[0]]);
    assert_eq!(
        packets_with(&env, &[0x2f, 3]).len(),
        2,
        "the bot and itself"
    );
    // A one-bot party with a player is not dissolved by the upkeep.
    run(&env, &mut squad, &mut now, 30);
    human_tick(&env, &mut squad, now);
    assert_eq!(squad.party_ids(), vec![pid]);
    assert!(
        squad.anchor_for_test(ids[0]).is_some(),
        "stays with the player"
    );
    // The player leaves: the party ends cleanly.
    env.lobby.social.lock().unwrap().bot_link.leave(env.player);
    now += 500;
    human_tick(&env, &mut squad, now);
    run(&env, &mut squad, &mut now, 2);
    assert!(squad.party_ids().is_empty());
    assert!(squad.party_of_for_test(ids[0]).is_none());
    assert!(squad.held_for_test().is_empty());
}

#[test]
fn a_solo_invitation_that_is_refused_or_outlived_forms_no_party() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(1) else {
        return;
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"pt pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(packets_with(&env, &[0x2f, 2]).len(), 1);
    {
        let mut hub = env.lobby.social.lock().unwrap();
        crate::party::process(&mut hub, env.player, &[0x2f, 2, 0]);
    }
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert!(squad.party_ids().is_empty());
    assert!(squad.party_of_for_test(ids[0]).is_none());
}

#[test]
fn an_open_party_is_preferred_to_solo_bots_when_it_is_about_as_near() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, _pid, ids) = bot_party(&env, 4);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"party plz");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let invites = packets_with(&env, &[0x2f, 2]);
    assert_eq!(invites.len(), 1);
    let inviter = u16::from_le_bytes([invites[0][2], invites[0][3]]);
    assert!(ids.contains(&inviter), "a member of the party invites");
    accept_invite(&env, &mut squad, now + 1000);
    assert_eq!(squad.party_ids().len(), 1, "no second party is formed");
}

#[test]
fn a_party_with_a_player_recruits_a_free_bot_and_the_window_shows_it() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(6) else {
        return;
    };
    squad.force_party(&ids[..2]);
    let pid = squad.party_of_for_test(ids[0]).unwrap();
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    human_tick(&env, &mut squad, now);
    let _ = packets_with(&env, &[0x2f]);
    for _ in 0..200 {
        now += 5_000;
        squad.top_up_for_test(&env.config, now, true);
        if squad.party_of(pid).unwrap().1.len() == 3 {
            break;
        }
    }
    let members = squad.party_of(pid).unwrap().1;
    assert_eq!(members.len(), 3, "one bot joined");
    let joined = *members.iter().find(|m| !ids[..2].contains(m)).unwrap();
    now += 1000;
    human_tick(&env, &mut squad, now);
    let added = packets_with(&env, &[0x2f, 3]);
    assert!(
        added
            .iter()
            .any(|p| u16::from_le_bytes([p[2], p[3]]) == joined),
        "the player's party window gets the member"
    );
    assert_eq!(squad.party_of_for_test(joined), Some(pid));
}

#[test]
fn a_party_that_is_full_counting_its_players_recruits_nobody() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(7) else {
        return;
    };
    squad.force_party(&ids[..4]);
    let pid = squad.party_ids()[0];
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    human_tick(&env, &mut squad, now);
    for _ in 0..100 {
        now += 5_000;
        squad.top_up_for_test(&env.config, now, true);
    }
    assert_eq!(squad.party_of(pid).unwrap().1.len(), 4, "4 bots + 1 player");
}

#[test]
fn a_plain_bot_party_tops_up_too() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(6) else {
        return;
    };
    squad.force_party(&ids[..2]);
    let pid = squad.party_ids()[0];
    for _ in 0..200 {
        now += 5_000;
        squad.top_up_for_test(&env.config, now, false);
        if squad.party_of(pid).unwrap().1.len() >= 3 {
            break;
        }
    }
    assert!(squad.party_of(pid).unwrap().1.len() >= 3);
}

#[test]
fn in_moradon_bots_of_both_nations_invite_and_party_up_but_not_elsewhere() {
    assert!(crate::zone_rules::rule(21).party_other_nation);
    assert!(!crate::zone_rules::rule(30).party_other_nation);
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(6) else {
        return;
    };
    let nation = env.lobby.social.lock().unwrap().players[&env.player]
        .s
        .character
        .nation();
    let other = 3 - nation;
    // The only free bot is of the other nation: it still invites.
    for &id in &ids[1..] {
        squad.set_nation_for_test(id, other);
    }
    squad.set_nation_for_test(ids[0], nation);
    squad.force_party(&ids[..2]);
    let pid = squad.party_ids()[0];
    // A mixed bot party tops up in Moradon with either nation.
    for _ in 0..200 {
        now += 5_000;
        squad.top_up_for_test(&env.config, now, false);
        if squad.party_of(pid).unwrap().1.len() >= 4 {
            break;
        }
    }
    assert!(squad.party_of(pid).unwrap().1.len() >= 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add me");
    now += 1000;
    human_tick(&env, &mut squad, now);
    assert_eq!(
        packets_with(&env, &[0x2f, 2]).len(),
        1,
        "a bot of either nation invites"
    );
}

#[test]
fn new_characters_are_made_for_moradon_however_many_accounts_rest() {
    let Some(env) = natural_env(0, 20) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: Some(&env.starters),
    };
    // Far more resting accounts (level 30, not due) than any multiple of the count.
    for _ in 0..120 {
        assert!(squad.make_natural_for_test(&env.config, &deps, now));
    }
    squad.bench_edit_for_test(|_, ident| {
        ident.level = 30;
        ident.next_login = now + 30 * 86_400_000;
    });
    run(&env, &mut squad, &mut now, 40);
    let made = squad
        .natural_idents(&env.config)
        .iter()
        .filter(|i| i.level == 1)
        .count();
    assert!(made >= 1, "a level-1 character is made for Moradon: {made}");
    assert!(squad.natural_idents(&env.config).len() > 120, "no cap");
}

// ---- Natural bots: director churn, stall trips, stops and clan assistants ----

/// A director environment: `count` bots online from a bench of rested
/// accounts spread over every band (nothing else is made).
fn spread_bench(env: &Env, squad: &mut Squad, now: u64, accounts: usize) {
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: Some(&env.starters),
    };
    for _ in 0..accounts {
        assert!(squad.make_natural_for_test(&env.config, &deps, now));
    }
    let spread = [3u8, 12, 28, 38, 47, 55, 65, 75];
    squad.bench_edit_for_test(|i, ident| {
        ident.level = spread[i % spread.len()];
        ident.next_login = 0;
    });
}

#[test]
fn a_steady_population_makes_no_logins_or_logouts_even_with_a_band_that_cannot_be_filled() {
    let Some(env) = natural_env(0, 20) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    spread_bench(&env, &mut squad, now, 64);
    // The 45-49 band has accounts that rest until tomorrow: it is short for good.
    squad.bench_edit_for_test(|_, ident| {
        if ident.level == 47 {
            ident.next_login = now + 86_400_000;
        }
    });
    run(&env, &mut squad, &mut now, 300);
    assert_eq!(squad.natural_ids().len(), 20, "the count is online");
    let ids = squad.natural_ids();
    let before = squad.counters();
    for _ in 0..40 {
        run(&env, &mut squad, &mut now, 20);
        assert_eq!(squad.natural_ids(), ids, "the same bots stay online");
    }
    let after = squad.counters();
    assert_eq!(after.logins, before.logins, "no login");
    assert_eq!(after.logouts, before.logouts, "no logout");
}

#[test]
fn bots_on_a_stall_trip_are_not_counted_online_and_nobody_else_is_sent_home() {
    let Some(mut env) = natural_env(0, 20) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    spread_bench(&env, &mut squad, now, 64);
    run(&env, &mut squad, &mut now, 300);
    let ids = squad.natural_ids();
    assert_eq!(ids.len(), 20);
    let item = pricey_item(&env);
    let mut travelling = 0;
    for &id in &ids {
        if travelling == 3 {
            break;
        }
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, squad.level_of(id));
        {
            let nat = squad.nat_mut(id);
            nat.bag = bag_without_supplies(&env);
            nat.bag[0] = item;
        }
        squad.natural_spend_budget(id);
        squad.natural_logout_for_test(&env.config, id, now);
        if plan_of(&squad, id) == "transfer" {
            travelling += 1;
        }
    }
    assert!(travelling >= 1, "some bot goes to Moradon for a stall");
    let logins = squad.counters().logins;
    let leaving = squad
        .probe()
        .iter()
        .filter(|p| p.id >= crate::bots::NATURAL_FIRST && p.plan == "logout")
        .count();
    run(&env, &mut squad, &mut now, 60);
    let still: usize = squad
        .probe()
        .iter()
        .filter(|p| p.id >= crate::bots::NATURAL_FIRST && p.plan == "logout")
        .count();
    // Nobody besides those that were already going was sent home, and the
    // places of the travellers were given to others.
    assert!(still <= leaving + travelling.max(3), "{still} {leaving}");
    assert!(
        squad.counters().logins >= logins + travelling,
        "the travellers' places are filled by logins"
    );
}

#[test]
fn an_administrators_stop_logs_bots_out_where_they_are_without_a_stall_trip() {
    let Some(mut env) = natural_env(0, 8) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = level_naturals(&env, &mut squad, &mut now, &[30; 8]);
    let item = pricey_item(&env);
    for &id in &ids {
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, 30);
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
    }
    env.config.set_natural_wanted(0);
    for _ in 0..200 {
        run(&env, &mut squad, &mut now, 1);
        for &id in &ids {
            let plan = squad
                .probe()
                .iter()
                .find(|p| p.id == id)
                .map_or("gone", |p| p.plan);
            assert_ne!(plan, "transfer", "no stall trip on a stop");
        }
    }
    assert!(
        squad.counters().logouts >= 1 || squad.natural_ids().len() < ids.len(),
        "the stop logs bots out"
    );
}

#[test]
fn a_stall_brought_back_after_a_restart_starts_the_days_budget_afresh() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let item = pricey_item(&env);
    {
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
    }
    let rec = crate::hunt_bot::StallRec {
        until: now + 30 * 60_000,
        prices: vec![(0, item.id, 300_000)],
    };
    squad.begin_stall(&env.config, id, rec, now);
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    env.lobby.social.lock().unwrap().stalls.clear();
    let mut again = env.spawn();
    again.wake();
    let later = skills::now_ms();
    // Yesterday's budget was all played.
    again.bench_edit_for_test(|_, ident| {
        let nat = ident.nat.as_mut().unwrap();
        nat.day = later / 86_400_000 - 1;
        nat.played_ms = nat.budget_ms;
    });
    let mut later = later;
    run(&env, &mut again, &mut later, 24);
    let id = again.natural_ids()[0];
    assert_eq!(again.plan_of(id), "stall");
    let nat = again.natural_data(id);
    assert_eq!(nat.day, (later + nat.offset) / 86_400_000, "today's budget");
    assert!(nat.played_ms < 60_000);
}

#[test]
fn a_leader_that_is_away_gets_one_assistant_who_steps_down_when_it_returns() {
    let Some(env) = natural_env_with(0, 6, Some(20)) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = clan_bots(&env, &mut squad, &mut now, 6, 2_000_000);
    clan_cycles(&env, &mut squad, &mut now, 600);
    let clans = squad.clans_for_test();
    let Some(big) = clans.iter().find(|c| c.3.len() >= 3) else {
        return;
    };
    let rank = |squad: &Squad, n: &String| squad.clan_of_for_test(n).map(|c| c.1);
    let leader = big
        .3
        .iter()
        .find(|m| rank(&squad, m) == Some(1))
        .unwrap()
        .clone();
    let assistants = |squad: &Squad| big.3.iter().filter(|m| rank(squad, m) == Some(2)).count();
    let before = assistants(&squad);
    let leader_id = ids
        .iter()
        .copied()
        .find(|&i| squad.name_of_for_test(i).eq_ignore_ascii_case(&leader))
        .unwrap();
    squad.finish_logout_for_test(&env.config, leader_id, now);
    clan_cycles(&env, &mut squad, &mut now, 40);
    assert_eq!(
        rank(&squad, &leader),
        Some(1),
        "the absent leader keeps its rank"
    );
    let during = assistants(&squad);
    assert!(
        during == before.max(1) && during <= 1 + before,
        "one assistant, never more: {before} then {during}"
    );
    // The leader comes back: the appointed assistant steps down.
    squad.bench_edit_for_test(|_, ident| {
        ident.next_login = 0;
        if let Some(nat) = ident.nat.as_mut() {
            nat.played_ms = 0;
        }
    });
    run(&env, &mut squad, &mut now, 30);
    clan_cycles(&env, &mut squad, &mut now, 5);
    assert!(
        squad
            .natural_ids()
            .iter()
            .any(|&i| squad.name_of_for_test(i).eq_ignore_ascii_case(&leader)),
        "the leader is online again"
    );
    assert_eq!(rank(&squad, &leader), Some(1));
    assert_eq!(
        assistants(&squad),
        before,
        "the appointed assistant is a member again"
    );
}

#[test]
fn a_failed_accept_leaves_the_inviting_one_bot_party_alone() {
    let Some((env, mut squad, mut now, ids)) = solo_invite_env(3) else {
        return;
    };
    squad.force_party(&ids[..1]);
    let pid = squad.party_ids()[0];
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    now += 1000;
    human_tick(&env, &mut squad, now);
    let invites = packets_with(&env, &[0x2f, 2]);
    assert_eq!(invites.len(), 1);
    // The player no longer fits the party's level when it accepts.
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 1;
    let inviter = u16::from_le_bytes([invites[0][2], invites[0][3]]);
    accept_invite(&env, &mut squad, now + 1000);
    assert!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .party_of(env.player)
            .is_none(),
        "the accept failed"
    );
    if inviter == ids[0] {
        assert!(squad.party_ids().contains(&pid), "its party is untouched");
    }
    assert_eq!(squad.party_of_for_test(ids[0]), Some(pid));
}

#[test]
fn a_natural_bot_in_a_players_party_keeps_the_party_and_its_spot_through_deaths() {
    let Some(env) = natural_env(0, 4) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = level_naturals(&env, &mut squad, &mut now, &[1; 4]);
    for &id in &ids {
        squad.nat_mut(id).bag = bag_without_supplies(&env);
    }
    squad.force_party(&ids[..2]);
    let pid = squad.party_of_for_test(ids[0]).unwrap();
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 1;
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    for _ in 0..11 {
        run(&env, &mut squad, &mut now, 1);
        active(&env);
        human_tick(&env, &mut squad, now);
    }
    assert_eq!(squad.held_for_test(), vec![pid], "a player holds the party");
    let victim = ids[0];
    let area = squad.natural_area_of(victim);
    let mut deaths = 0;
    let mut was_dead = false;
    for round in 0..3 {
        // Dies at the same spot again and again: the two-deaths ban rule would
        // move a bot on its own, but never while a player is in the party.
        squad.set_hp(victim, 0);
        for _ in 0..80 {
            run(&env, &mut squad, &mut now, 1);
            active(&env);
            human_tick(&env, &mut squad, now);
            let p = squad.probe();
            let me = p.iter().find(|p| p.id == victim).unwrap();
            let dead = me.state == "dead";
            if dead && !was_dead {
                deaths += 1;
            }
            if dead || was_dead {
                assert_eq!(
                    me.party,
                    Some(pid),
                    "dead or just back: still in the party (round {round})"
                );
            }
            was_dead = dead;
        }
        assert_eq!(squad.natural_area_of(victim), area, "the spot is kept");
    }
    assert!(deaths >= 2, "it died and came back: {deaths}");
    assert_eq!(squad.party_of_for_test(victim), Some(pid));
    assert_eq!(plan_of(&squad, victim), "hunt");
}

#[test]
fn repeated_asks_go_round_the_nearby_parties_and_start_again() {
    let Some(env) = natural_env(6, 0) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    let ids: Vec<u16> = squad.probe().iter().map(|p| p.id).take(6).collect();
    assert_eq!(ids.len(), 6, "enough hunters");
    for &id in &ids {
        squad.set_level(id, 20);
    }
    for pair in ids.chunks(2) {
        squad.force_party(pair);
    }
    assert_eq!(squad.party_ids().len(), 3);
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 20;
    let party_of = |squad: &Squad, bot: u16| {
        squad
            .party_ids()
            .into_iter()
            .find(|&pid| squad.party_of(pid).unwrap().1.contains(&bot))
            .expect("a party member invites")
    };
    let mut seen = Vec::new();
    for _ in 0..4 {
        packets_with(&env, &[]);
        env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .ask(env.player, 1, b"party pls");
        now += 7_000;
        human_tick(&env, &mut squad, now);
        let invites = packets_with(&env, &[0x2f, 2]);
        assert_eq!(invites.len(), 1, "one invitation per ask");
        let inviter = u16::from_le_bytes([invites[0][2], invites[0][3]]);
        seen.push(party_of(&squad, inviter));
        // The player declines and asks again.
        crate::party::process(
            &mut env.lobby.social.lock().unwrap(),
            env.player,
            &[0x2f, 2, 0],
        );
        human_tick(&env, &mut squad, now);
    }
    let mut first = seen[..3].to_vec();
    first.sort_unstable();
    first.dedup();
    assert_eq!(first.len(), 3, "each party in turn: {seen:?}");
    assert_eq!(seen[3], seen[0], "then the first again");
}

// ---- Natural bots on a copy of a real save -------------------------------

/// Runs the natural bots of a COPY of a save (`SIM_DB`) in the real world for
/// `SIM_HOURS` simulated hours and reports quest and gear statistics per level
/// band: the loop of the server (economy, quests, profiles, step, stalls,
/// saves) without clans and player favours. `SIM_NATURAL` is the head count.
/// `SIM_MAGES=1` prints the mage parties every quarter of a minute;
/// `SIM_MAGE_SPOT` names the only spots they may have (`|` between).
/// `SIM_RAID=1` starts the day's boss hunts after three minutes and prints them.
/// Natural bots are always simulated in detail, players or not (`SIM_PLAYERS=1`
/// only adds three players in the towns, which matters for seeded hunters).
/// `SIM_CONCURRENT=<ms>` runs the world on its own thread in real time (every
/// 250 ms, first tick after that offset) against bot ticks every 500 ms, as the
/// server does: the phases then show the waits for the world's locks (offset 0
/// is the worst alignment, 130 ms the best).
/// Never point it at the live save: it writes the copy.
#[test]
#[ignore = "long simulation on a save copy: run with --ignored --nocapture"]
fn natural_quests_and_gear_simulation_on_a_save_copy() {
    let Ok(path) = std::env::var("SIM_DB") else {
        return;
    };
    let hours: f64 = std::env::var("SIM_HOURS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3.0);
    let natural: usize = std::env::var("SIM_NATURAL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    let players = std::env::var("SIM_PLAYERS").is_ok_and(|v| v == "1");
    // The monsters act and respawn without a player (SIM_WORLD=1).
    let sim_world = std::env::var("SIM_WORLD").is_ok_and(|v| v == "1");
    let game = reko_common::game_dir();
    let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
    if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
        return;
    }
    let bootstrap = crate::world_entry::Bootstrap::load(&game).unwrap();
    let mut lobby = Lobby::new(
        Connection::open(&path).unwrap(),
        CreationRules::load(&game).unwrap(),
        bootstrap,
    )
    .unwrap();
    lobby.starters = Some(crate::starter::Catalog::load(&game).unwrap());
    let mut spells = skills::Catalog::load(&game).unwrap();
    spells
        .load_type1_add_damage(&lobby.db.lock().unwrap())
        .unwrap();
    lobby.merchants = crate::shops::load(&lobby.db.lock().unwrap(), &game).unwrap();
    lobby
        .merchants
        .extend(crate::shops::load_population(&lobby.db.lock().unwrap(), &game).unwrap());
    lobby
        .merchants
        .extend(crate::shops::load_objects(&lobby.db.lock().unwrap()).unwrap());
    let mut catalog = crate::combat::Catalog::load(&game, rules).unwrap();
    catalog
        .load_level_bounds(&lobby.db.lock().unwrap())
        .unwrap();
    catalog
        .load_item_economy(&lobby.db.lock().unwrap())
        .unwrap();
    catalog.load_set_items(&lobby.db.lock().unwrap()).unwrap();
    lobby.combat = Some(catalog);
    let config = Config::load(
        &lobby.db.lock().unwrap(),
        lobby.combat.as_ref().unwrap(),
        &lobby.rules,
        &spells,
    )
    .unwrap()
    .unwrap();
    config.set_wanted(0);
    config.set_natural_wanted(natural);
    // Long searches run in the worker pool, as live (`SIM_SYNC=1`: on the tick).
    config.set_async_search(std::env::var("SIM_SYNC").is_err());
    let mut world = World::load(&game).unwrap();
    world.social = Some(lobby.social.clone());
    {
        let mut book =
            crate::loot::Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap())
                .unwrap();
        book.social = Some(lobby.social.clone());
        world.loot = Some(std::sync::Arc::new(book));
    }
    world
        .load_population(&lobby.db.lock().unwrap(), &game)
        .unwrap();
    world
        .load_ai(&lobby.db.lock().unwrap(), Some(&spells))
        .unwrap();
    lobby.skills = Some(spells);
    config.warm_routes();
    lobby.hunt_bots = Some(config);
    lobby.monsters = Some(std::sync::Arc::new(world));
    let config = lobby.hunt_bots.as_ref().unwrap();
    let world = lobby.monsters.as_ref().unwrap();
    let start = skills::now_ms();
    let mut squad = hunt_bot::spawn(
        &mut lobby.social.lock().unwrap(),
        &lobby.db.lock().unwrap(),
        config,
        lobby.combat.as_ref().unwrap(),
        &lobby.rules,
        start,
        11,
    )
    .unwrap();
    squad.wake();
    if players {
        let mut session = world_service_tests::setup().unwrap().1;
        for (n, (zone, x, z)) in [(21u8, 3000u16, 2000u16), (1, 5000, 16000), (2, 15000, 4000)]
            .into_iter()
            .enumerate()
        {
            session.player_id = crate::bots::FIRST_ID - 3 + n as u16;
            session.position = Position { zone, x, z, y: 0 };
            lobby
                .social
                .lock()
                .unwrap()
                .synchronize(&format!("probe{n}"), &session);
        }
    }
    if std::env::var("SIM_AUDIT").is_ok() {
        // Every spot against the live world: its own spawns by box and the
        // monsters standing inside the radius now.
        let mut zones: Vec<u8> = config.areas.iter().map(|a| a.zone).collect();
        zones.sort_unstable();
        zones.dedup();
        let spawns = world.hunt_spawns(&zones);
        let view = world.hunt_view(&zones);
        for (i, a) in config.areas.iter().enumerate() {
            let (cx, cz, reach) = (a.x * 10.0, a.z * 10.0, a.radius * 10.0);
            let boxes: Vec<_> = spawns
                .iter()
                .filter(|s| {
                    s.zone == a.zone && a.protos.contains(&s.prototype) && s.respawn_seconds <= 120
                })
                .filter(|s| {
                    let [x0, z0, x1, z1] = s.bounds.map(f32::from);
                    let n = (
                        cx.clamp(x0.min(x1), x0.max(x1)),
                        cz.clamp(z0.min(z1), z0.max(z1)),
                    );
                    (n.0 - cx).hypot(n.1 - cz) <= reach
                })
                .collect();
            let inside = view
                .iter()
                .filter(|m| {
                    m.zone == a.zone
                        && a.protos.contains(&m.prototype)
                        && m.respawn_seconds <= 120
                        && (f32::from(m.x) - cx).hypot(f32::from(m.z) - cz) <= reach
                })
                .count();
            let walkable = view
                .iter()
                .filter(|m| {
                    m.zone == a.zone
                        && a.protos.contains(&m.prototype)
                        && (f32::from(m.x) - cx).hypot(f32::from(m.z) - cz) <= reach
                        && config.terrain.walkable(
                            m.zone,
                            f32::from(m.x) / 10.0,
                            f32::from(m.z) / 10.0,
                        )
                })
                .count();
            println!(
                "AUDIT {i} '{}' zone {} band {:?} r {} min_party {} protos {} boxes_near {} in_radius_now {inside} walkable_now {walkable} legs {}",
                a.name,
                a.zone,
                a.level,
                a.radius,
                a.min_party,
                a.protos.len(),
                boxes.len(),
                config
                    .route_to_area(i, if a.nation == 0 { 1 } else { a.nation })
                    .len()
            );
        }
    }
    let report = |squad: &Squad, label: &str| {
        let mut bands: std::collections::BTreeMap<u8, [f64; 9]> = Default::default();
        for ident in squad.natural_idents(config) {
            let Some(nat) = ident.nat.as_deref() else {
                continue;
            };
            let band = match ident.level {
                1..=9 => 1,
                10..=19 => 10,
                20..=24 => 20,
                25..=29 => 25,
                _ => 30,
            };
            let b = bands.entry(band).or_default();
            let worn = nat.equip.iter().filter(|i| i.id != 0).count();
            let armour = [1usize, 4, 10, 12, 13]
                .iter()
                .filter(|&&s| nat.equip[s].id != 0)
                .count();
            let active: Vec<_> = nat.quests.iter().filter(|q| q.state == 1).collect();
            b[0] += 1.0;
            b[1] += worn as f64;
            b[2] += armour as f64;
            b[3] += active.len() as f64;
            b[4] += active
                .iter()
                .filter(|q| q.counts.iter().any(|&c| c > 0))
                .count() as f64;
            b[5] += nat.quests.iter().filter(|q| q.state == 2).count() as f64;
            b[6] += nat.inn.iter().filter(|i| i.id != 0).count() as f64;
            b[7] += nat.bag.iter().filter(|i| i.id != 0).count() as f64;
            b[8] += f64::from(nat.coins);
        }
        println!("== {label}");
        for (band, v) in bands {
            let n = v[0];
            println!(
                "level {band}+: {n} bots, worn {:.1}, armour slots {:.1}/5, active quests {:.2} (with progress {:.2}), one-time done {:.2}, inn {:.1}, bag {:.1}, noah {:.0}",
                v[1] / n,
                v[2] / n,
                v[3] / n,
                v[4] / n,
                v[5] / n,
                v[6] / n,
                v[7] / n,
                v[8] / n
            );
        }
        let s = &hunt_bot::QUEST_STATS;
        println!(
            "quests taken {}, handed in {}, given up {} (NPC out of reach {}, far outgrown {}, \
             outgrown unstarted {}, no spot with the monsters {})",
            s[0].load(std::sync::atomic::Ordering::Relaxed),
            s[1].load(std::sync::atomic::Ordering::Relaxed),
            s[2].load(std::sync::atomic::Ordering::Relaxed),
            s[3].load(std::sync::atomic::Ordering::Relaxed),
            s[4].load(std::sync::atomic::Ordering::Relaxed),
            s[5].load(std::sync::atomic::Ordering::Relaxed),
            s[6].load(std::sync::atomic::Ordering::Relaxed)
        );
    };
    report(&squad, "before");
    let mut now = start;
    let ticks = (hours * 7200.0) as u64;
    let wall = std::time::Instant::now();
    // Bots found in a visit or transfer at each hourly sample: one that stays so for
    // two samples in a row is stuck.
    let mut escort = crate::hunt_bot::Escort::default();
    let mut trips: std::collections::HashMap<u16, (&'static str, u32, String, String)> =
        Default::default();
    let mut stuck_max = 0usize;
    let mut field_worth: std::collections::HashMap<u16, (u64, u64, u8)> = Default::default();
    let mut field_near = 0usize;
    let mut field_names: std::collections::HashMap<u16, String> = Default::default();
    let conc: Option<u64> = std::env::var("SIM_CONCURRENT")
        .ok()
        .and_then(|v| v.parse().ok());
    let mut last_tick = std::time::Instant::now();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let world_ref = lobby.monsters.as_ref().unwrap().clone();
    std::thread::scope(|scope| {
        if let Some(offset) = conc {
            let (w, stop) = (world_ref.clone(), &stop);
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(offset));
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let t = std::time::Instant::now();
                    w.tick(skills::now_ms());
                    std::thread::sleep(
                        std::time::Duration::from_millis(250).saturating_sub(t.elapsed()),
                    );
                }
            });
        }
        for tick in 0..ticks {
            now += 500;
            if conc.is_some() {
                std::thread::sleep(
                    std::time::Duration::from_millis(500).saturating_sub(last_tick.elapsed()),
                );
                last_tick = std::time::Instant::now();
            } else if players || sim_world {
                world.tick(now);
            }
            hunt_bot::tick_once(&lobby, &mut squad, now);
            if tick % 120 == 0 {
                squad.log_spot_minutes_for_test(config);
            }
            if std::env::var("SIM_WAR").is_ok() {
                // A whole Border Defence War: sign-up after half a minute,
                // closed half a minute later, then as the rule says.
                let clock = chrono::DateTime::from_timestamp_millis(now as i64)
                    .unwrap()
                    .naive_utc();
                if tick == 0 {
                    let rules = crate::event_runtime::load(&lobby.db.lock().unwrap());
                    *lobby.events.lock().unwrap() = rules.unwrap();
                }
                if tick == 60 {
                    lobby.events.lock().unwrap().start_bdw(clock).unwrap();
                }
                if tick == 120 {
                    let said = lobby.events.lock().unwrap().advance_bdw(clock);
                    println!("WAR {said:?}");
                }
                if tick == 1440 {
                    // (The fights end after eleven minutes.)
                    let said = lobby.events.lock().unwrap().advance_bdw(clock);
                    println!("WAR {said:?}");
                }
                if tick % 2 == 0 {
                    crate::event_runtime::tick(&lobby, clock);
                }
                if tick % 120 == 0 {
                    for line in squad.war_places_for_test(config, 1) {
                        println!("PLACE {:.2} {line}", tick as f64 / 120.0);
                    }
                }
                if tick % 120 == 0 {
                    println!(
                        "WAR {:.2} min [{:?}] signed up and inside {:?}",
                        tick as f64 / 120.0,
                        wall.elapsed(),
                        squad.war_counts_for_test()
                    );
                    println!("WAR AFTER {}", squad.war_after_for_test(config));
                    let mut lines = Vec::new();
                    lobby.events.lock().unwrap().bdw_status(clock, &mut lines);
                    for line in lines.into_iter().chain(squad.war_report_for_test()) {
                        println!("WAR   {line}");
                    }
                }
            }
            if let Some(level) = std::env::var("SIM_TEMPLE")
                .ok()
                .and_then(|z| z.parse::<u8>().ok())
            {
                // A whole Forgotten Temple for this level once the bots are in.
                let clock = chrono::DateTime::from_timestamp_millis(now as i64)
                    .unwrap()
                    .naive_utc();
                if tick == 0 {
                    let rules = crate::event_runtime::load(&lobby.db.lock().unwrap()).unwrap();
                    let mut events = lobby.events.lock().unwrap();
                    *events = rules;
                    events.schedule.clear();
                    // (Only the last waves: a quick look at the end.)
                    if let Some(last) = std::env::var("SIM_TEMPLE_LAST")
                        .ok()
                        .and_then(|n| n.parse::<usize>().ok())
                    {
                        for waves in events.waves.values_mut() {
                            let skip = waves.len().saturating_sub(last);
                            waves.drain(..skip);
                        }
                    }
                }
                if tick == 240 {
                    let rules = crate::event_runtime::load(&lobby.db.lock().unwrap()).unwrap();
                    let rule = rules
                        .schedule
                        .iter()
                        .find_map(|e| match &e.rule {
                            crate::events::Rule::Temple(r)
                                if (r.level_min..=r.level_max).contains(&level) =>
                            {
                                Some(r.clone())
                            }
                            _ => None,
                        })
                        .unwrap();
                    lobby
                        .events
                        .lock()
                        .unwrap()
                        .start_temple(rule, clock)
                        .unwrap();
                }
                if tick % 2 == 0 {
                    crate::event_runtime::tick(&lobby, clock);
                }
                if tick % 40 == 0 {
                    let (alive, lines) = squad.temple_report_for_test();
                    let status = lobby.events.lock().unwrap().status(clock);
                    let mobs: Vec<_> = world.hunt_view(&[crate::events::TEMPLE_ZONE]);
                    let health: u64 = mobs.iter().map(|m| u64::from(m.hp)).sum();
                    println!(
                        "TEMPLE {:.1} min [{:?}] bots {alive}, monsters {} with {health} health; {status:?}",
                        tick as f64 / 120.0,
                        wall.elapsed(),
                        mobs.len()
                    );
                    for line in lines {
                        println!("TEMPLE   {line}");
                    }
                }
            }
            if tick == 60 && std::env::var("SIM_FORMS").is_ok() {
                squad.give_forms_for_test();
            }
            if tick == 300 && std::env::var("SIM_GRIND").is_ok() {
                squad.grind_soon_for_test();
            }
            if let Some(zone) = std::env::var("SIM_FIELD")
                .ok()
                .and_then(|z| z.parse::<u8>().ok())
            {
                // An outing to Ardream or Ronark Land once the bots are in.
                if tick == 300 && std::env::var_os("SIM_STRAYS").is_none() {
                    squad.fields_soon_for_test(zone, now);
                } else if tick == 300 {
                    squad.strays_soon_for_test(71);
                    squad.strays_soon_for_test(72);
                }
                let (out, near, worth) = squad.field_bots_for_test();
                for (id, coins, xp, level) in worth {
                    field_names
                        .entry(id)
                        .or_insert_with(|| squad.field_name_for_test(id).to_owned());
                    let first = field_worth.entry(id).or_insert((coins, xp, level));
                    if level < first.2 || level == first.2 && xp < first.1 {
                        println!("FIELD LOST XP {id} {first:?} -> {coins} {xp} {level}");
                        *first = (coins, xp, level);
                    }
                    if coins < first.0 {
                        println!("FIELD COINS {id} {} -> {coins}", first.0);
                        first.0 = coins;
                    }
                }
                field_near += near;
                if tick % 10 == 0 && std::env::var("SIM_PLACES").is_ok() {
                    let places: Vec<String> = squad
                        .field_places_for_test(config)
                        .iter()
                        .filter(|p| p.0 == zone)
                        .map(|p| {
                            let on = u8::from(p.5);
                            let [id, job, speed] = p.6;
                            let (nation, party) = (p.1, p.2);
                            format!(
                                "{nation},{party},{:.1},{:.1},{on},{id},{job},{speed}",
                                p.3, p.4
                            )
                        })
                        .collect();
                    println!("PLACES {tick} {}", places.join(" "));
                    if tick == 300 {
                        for x in 0..512 {
                            let open: String = (0..512)
                                .map(|z| {
                                    let (x, z) = (x as f32 * 4.0 + 2.0, z as f32 * 4.0 + 2.0);
                                    let open = config.terrain.walkable(zone, x, z);
                                    if open { '1' } else { '0' }
                                })
                                .collect();
                            println!("GROUND {open}");
                        }
                    }
                }
                if tick % 60 == 0 {
                    println!(
                        "FIELD {:.1} min [{:?}] out {out} near the enemy's town {field_near}",
                        tick as f64 / 120.0,
                        wall.elapsed()
                    );
                    for line in squad.field_report_for_test() {
                        println!("FIELD   {line}");
                    }
                }
                if out == 0 && !field_worth.is_empty() && tick % 60 == 0 {
                    let mut after: std::collections::BTreeMap<String, usize> = Default::default();
                    for &id in field_worth.keys() {
                        if squad.field_name_for_test(id) != field_names[&id] {
                            *after.entry("gone for its break".into()).or_default() += 1;
                            continue;
                        }
                        let (zone, plan, party, _) = squad.field_after_for_test(id);
                        *after.entry(format!("{zone} {plan} {party}")).or_default() += 1;
                    }
                    println!("FIELD AFTER {after:?}");
                }
            }
            if std::env::var("SIM_ESCORT").is_ok() {
                squad.escort_for_test(config, &mut escort);
                if tick % 240 == 0 {
                    println!("ESCORT {} min: {escort}", tick / 120);
                }
            }
            if std::env::var("SIM_MAGES").is_ok() {
                if tick % 60 == 0 {
                    squad.gather_mages_soon_for_test();
                }
                if tick % 30 == 0 {
                    println!("MAGE {:.2} min [{:?}]", tick as f64 / 120.0, wall.elapsed());
                    for line in squad.mage_report_for_test(world, config, now) {
                        println!("MAGE   {line}");
                    }
                }
            }
            if tick == 600 {
                for (worth, name) in squad.riches_for_test(config) {
                    println!("RICH {worth} {name}");
                }
            }
            if std::env::var("SIM_RAID").is_ok() && tick >= 360 && tick % 20 == 0 {
                squad.raid_tick_for_test(world, config, &lobby.db, now, 1);
                if tick % 120 == 0 {
                    println!("RAID {:.1} min [{:?}]", tick as f64 / 120.0, wall.elapsed());
                    for line in squad.raid_report_for_test(world, config) {
                        println!("RAID   {line}");
                    }
                }
            }
            if tick % 7200 == 7199 {
                let (mut low, mut holding, mut moving) = (0, 0, 0);
                for ident in squad.natural_idents(config) {
                    let Some(nat) = ident
                        .nat
                        .as_deref()
                        .filter(|_| (5..=28).contains(&ident.level))
                    else {
                        continue;
                    };
                    low += 1;
                    let active: Vec<_> = nat.quests.iter().filter(|q| q.state == 1).collect();
                    holding += usize::from(!active.is_empty());
                    moving += usize::from(active.iter().any(|q| q.counts.iter().any(|&c| c > 0)));
                }
                let mut seen = std::collections::HashMap::new();
                for id in squad.natural_ids() {
                    let plan = squad.plan_of(id);
                    if matches!(plan, "visit" | "transfer") {
                        let n = trips
                            .get(&id)
                            .filter(|t| t.0 == plan)
                            .map_or(1, |t| t.1 + 1);
                        let before = trips.get(&id).map(|t| t.2.clone()).unwrap_or_default();
                        seen.insert(id, (plan, n, squad.trip_detail_for_test(id, now), before));
                    }
                }
                trips = seen;
                let stuck = trips.values().filter(|t| t.1 >= 2).count();
                stuck_max = stuck_max.max(stuck);
                println!("stuck in a visit or transfer for 2 h: {stuck}");
                for (id, t) in &trips {
                    if t.1 >= 2 {
                        println!("STUCK id {id} {}", squad.trip_detail_for_test(*id, now));
                        println!("  previous sample: {}", t.3);
                    }
                }
                println!(
                    "[{:?} wall] {:.1} h, online {}; levels 5-28: {low} bots, {holding} hold a quest, {moving} with progress",
                    wall.elapsed(),
                    (tick + 1) as f64 / 7200.0,
                    squad.natural_ids().len()
                );
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    report(&squad, &format!("after {hours} h"));
    println!("{}", squad.spread_report_for_test(config));
    println!("{}", squad.priest_party_report_for_test());
    for line in squad.potion_report_for_test(config) {
        println!("{line}");
    }
    {
        // Potions drunk and bought per hour by level band, valued at shop prices.
        let prices: std::collections::HashMap<u32, u64> = serde_json::from_str::<Value>(
            &std::fs::read_to_string("../../config/item-balance.json").unwrap(),
        )
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["id"].as_u64().unwrap() as u32,
                    i["price"].as_u64().unwrap(),
                )
            })
            .collect();
        let log = hunt_bot::POTION_LOG.lock().unwrap();
        let mut bands: std::collections::BTreeMap<u8, [u64; 4]> = Default::default();
        for (&(what, band, item), &count) in log.iter().filter(|(k, _)| k.2 / 1_000_000 == 389) {
            let v = bands.entry(band).or_default();
            let value = prices.get(&item).copied().unwrap_or(0) * count;
            let slot = usize::from(what == "bought") * 2;
            v[slot] += count;
            v[slot + 1] += value;
            println!(
                "POTIONLOG {what} level {band}+ item {item}: {count} (x {} Noah)",
                prices.get(&item).copied().unwrap_or(0)
            );
        }
        for (band, v) in bands {
            println!(
                "POTIONSPEND level {band}+: drunk {} potions worth {} Noah/h, bought {} worth {} Noah/h",
                v[0] as f64 / hours,
                v[1] as f64 / hours,
                v[2] as f64 / hours,
                v[3] as f64 / hours
            );
        }
    }
    for ((name, level), [deaths, lost, won, minutes]) in hunt_bot::SPOT_LOG.lock().unwrap().iter() {
        println!(
            "SPOTLOG '{name}' level {level} bot_hours {:.1} deaths {deaths} xp_won {won:.0} xp_lost {lost:.0}",
            minutes / 60.0
        );
    }
    for line in squad.load_lines() {
        println!("LOAD {line}");
    }
    println!(
        "KILLED natural bots by monster {} boss {} other {}",
        squad.killed_by()[0],
        squad.killed_by()[1],
        squad.killed_by()[2]
    );
    if let Some(min) = std::env::var("SIM_SPOTS").ok().and_then(|v| v.parse().ok()) {
        for line in squad.spot_report_for_test(config, min) {
            println!("{line}");
        }
    }
    println!(
        "gate warps {}, fees paid {} ({} gates, {} destinations in the save)",
        squad.counters().gate_warps,
        squad.counters().gate_coins,
        config.gate_counts().0,
        config.gate_counts().1
    );
    println!("UPGRADE attempts: {}", hunt_bot::upgrade_attempts());
    println!("stuck plans (most at one sample): {stuck_max}");
    assert_eq!(stuck_max, 0, "bots stuck in a visit or transfer");
    {
        let log = hunt_bot::SEARCH_LOG.lock().unwrap();
        let mut rows: Vec<_> = log.iter().collect();
        rows.sort_by_key(|(_, v)| std::cmp::Reverse(v.1));
        let total: u64 = rows.iter().map(|(_, v)| v.1).sum();
        println!("SEARCHLOG total nodes {total}, distinct {}", rows.len());
        let failed: u64 = rows.iter().filter(|(k, _)| !k.6).map(|(_, v)| v.0).sum();
        let failed_long: u64 = rows
            .iter()
            .filter(|(k, _)| !k.6 && k.5 >= 80_000)
            .map(|(_, v)| v.0)
            .sum();
        println!(
            "SEARCHLOG failed {failed} (long {failed_long}) of {}",
            rows.iter().map(|(_, v)| v.0).sum::<u64>()
        );
        for (k, v) in rows.iter().take(12) {
            println!(
                "SEARCHLOG top zone {} ({},{}) to ({},{}) cap {} found {}: {} searches {} nodes",
                k.0,
                k.1 * 20,
                k.2 * 20,
                k.3 * 20,
                k.4 * 20,
                k.5,
                k.6,
                v.0,
                v.1
            );
        }
        rows.retain(|(k, _)| !k.6 && k.5 >= 80_000);
        for (k, v) in rows.iter().take(25) {
            println!(
                "SEARCHLOG zone {} from ({},{}) to ({},{}) cap {} found {} : {} searches {} nodes",
                k.0,
                k.1 * 20,
                k.2 * 20,
                k.3 * 20,
                k.4 * 20,
                k.5,
                k.6,
                v.0,
                v.1
            );
        }
    }
    if std::env::var("SIM_GEAR").is_ok() {
        let hub = lobby.social.lock().unwrap();
        for id in squad.natural_ids() {
            let Some(h) = hub.hunters.get(&id) else {
                continue;
            };
            let line = squad.gear_diag_for_test(
                config,
                lobby.combat.as_ref().unwrap(),
                id,
                &h.session.character,
            );
            if line.contains("lvl 2") {
                println!("GEAR {line}");
            }
        }
    }
}

// ---- Travel gates ---------------------------------------------------------

/// The natural area's spot (metres): where the area's route starts.
fn gate_spot() -> (f32, f32) {
    (f32::from(POST.x + 150) / 10.0, f32::from(POST.z) / 10.0)
}

/// One natural bot in the gate fixture; `warps` are `(x offset, coins,
/// nation, group)` destinations next to the spot, the gate stands 10 m from
/// where the far trips start (spot + 600 m east) and belongs to `belong`.
fn gate_env(belong: u8, warps: &[(f32, u32, u8)]) -> Option<(Env, Squad, u64, u16)> {
    let mut env = natural_env(0, 1)?;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let spot = gate_spot();
    let warps: Vec<_> = warps
        .iter()
        .enumerate()
        .map(|(i, &(dx, coins, nation))| (21u8, spot.0 + dx, spot.1, coins, nation, 110 + i as u16))
        .collect();
    env.config
        .set_gates_for_test(&[(21, spot.0 + 590.0, spot.1, 11, belong)], &warps);
    // The spot is next to the town start, where the town command beats any
    // gate (`a_spot_trip_takes_the_town_command_instead_of_a_gate_to_town`):
    // these tests check the gates themselves.
    env.config
        .no_town_first
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Some((env, squad, now, id))
}

#[test]
fn a_spot_trip_takes_the_town_command_instead_of_a_gate_to_town() {
    let Some((env, mut squad, now, id)) = gate_env(0, &[(10.0, 5_000, 0)]) else {
        return;
    };
    env.config
        .no_town_first
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let spot = gate_spot();
    squad.set_coins_for_test(id, 20_000);
    let area = squad.area_of(id);
    let trip = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
    assert!(trip.warped.is_none(), "no gate: {:?}", trip.warped);
    let from = (spot.0 + 600.0, spot.1);
    let jumped = (trip.planned_at.0 - from.0).hypot(trip.planned_at.1 - from.1);
    assert!(
        jumped > 500.0,
        "the town command put it at the town start at once: {:?}",
        trip.planned_at
    );
    assert_eq!(squad.gate_warps_for_test(id), 0);
    assert_eq!(trip.coins_after, trip.coins_before, "the command is free");
    assert!(
        (trip.end.0 - spot.0).hypot(trip.end.1 - spot.1) <= 40.0,
        "walked on from the town start to the spot: {:?}",
        trip.end
    );
}

#[test]
fn a_far_bot_takes_the_town_command_and_the_towns_gate_to_a_spot_near_its_exit() {
    let Some((mut env, mut squad, now, id)) = gate_env(0, &[]) else {
        return;
    };
    env.config
        .no_town_first
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let town = gate_spot();
    // A second spot 600 m from the town; a gate in town leads next to it.
    let mut far = env.config.areas[0].clone();
    far.name = "Far".into();
    far.x += 600.0;
    env.config.areas.push(far);
    env.config.set_gates_for_test(
        &[(21, town.0 + 5.0, town.1, 11, 0)],
        &[(21, town.0 + 590.0, town.1, 5_000, 0, 110)],
    );
    let from = (town.0, town.1 + 400.0);
    squad.set_coins_for_test(id, 20_000);
    let trip = squad.gate_trip_for_test(&env.config, id, from, 1, now);
    assert!(
        (trip.planned_at.0 - town.0).hypot(trip.planned_at.1 - town.1) <= 40.0,
        "the town command first: {:?}",
        trip.planned_at
    );
    assert!(trip.warped.is_some(), "then the town's gate");
    assert_eq!(trip.coins_after, 15_000);
    assert!((trip.end.0 - town.0 - 600.0).hypot(trip.end.1 - town.1) <= 60.0);
    // Without the money for the gate it walks straight there.
    squad.set_coins_for_test(id, 1_000);
    let poor = squad.gate_trip_for_test(&env.config, id, from, 1, now);
    assert!(poor.warped.is_none() && poor.coins_after == 1_000);
}

#[test]
fn a_place_only_another_villages_gate_leads_to_is_reached_over_both_gates() {
    let Some((mut env, mut squad, now, id)) = gate_env(0, &[]) else {
        return;
    };
    let spot = gate_spot();
    // The gate at the start leads to a village 700 m north; only the gate there
    // leads next to the spot.
    env.config.set_gates_for_test(
        &[
            (21, spot.0 + 590.0, spot.1, 11, 0),
            (21, spot.0 + 610.0, spot.1 + 700.0, 12, 0),
        ],
        &[
            (21, spot.0 + 600.0, spot.1 + 700.0, 5_000, 0, 110),
            (21, spot.0 + 10.0, spot.1, 5_000, 0, 120),
        ],
    );
    let from = (spot.0 + 600.0, spot.1);
    let area = squad.area_of(id);
    squad.set_coins_for_test(id, 40_000);
    let trip = squad.gate_trip_for_test(&env.config, id, from, area, now);
    assert_eq!(squad.gate_warps_for_test(id), 2);
    assert_eq!(trip.coins_after, 30_000, "both fees");
    assert!((trip.end.0 - spot.0).hypot(trip.end.1 - spot.1) <= 40.0);
    // Enough for one gate only: it does not set out for the first.
    squad.set_coins_for_test(id, 39_999);
    let poor = squad.gate_trip_for_test(&env.config, id, from, area, now);
    assert!(poor.warped.is_none() && poor.coins_after == 39_999);
}

#[test]
fn a_natural_bot_far_from_its_spot_pays_the_gate_and_walks_on_from_the_destination() {
    let Some((env, mut squad, now, id)) = gate_env(0, &[(10.0, 5_000, 0), (200.0, 1_000, 0)])
    else {
        return;
    };
    let spot = gate_spot();
    squad.set_coins_for_test(id, 20_000);
    let area = squad.area_of(id);
    let trip = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
    let at = trip.warped.expect("it used the gate");
    // The destination closest to the spot, not the cheapest.
    assert!(
        (at.0 - (spot.0 + 10.0)).abs() < 1.0 && (at.1 - spot.1).abs() < 1.0,
        "{at:?}"
    );
    assert_eq!(trip.coins_after, trip.coins_before - 5_000);
    assert!(
        (trip.end.0 - spot.0).hypot(trip.end.1 - spot.1) <= 40.0,
        "{:?}",
        trip.end
    );
    assert_eq!(squad.gate_warps_for_test(id), 1);
}

#[test]
fn a_gate_walk_that_is_interrupted_or_ends_away_from_the_gate_never_warps() {
    let Some((env, mut squad, now, id)) = gate_env(0, &[(10.0, 5_000, 0)]) else {
        return;
    };
    let spot = gate_spot();
    let area = squad.area_of(id);
    // Starting 100 m past the gate: the gate is planned but not reached.
    let from = (spot.0 + 700.0, spot.1);
    for interrupt in [true, false] {
        squad.set_coins_for_test(id, 20_000);
        let (planned, warps) =
            squad.gate_interrupted_for_test(&env.config, id, from, area, interrupt, now);
        assert!(planned, "the far spot plans a gate trip");
        assert_eq!(
            warps, 0,
            "interrupt {interrupt}: no warp away from the gate"
        );
        assert_eq!(squad.natural_data(id).coins, 20_000, "no fee paid");
    }
}

#[test]
fn a_natural_bot_walks_to_a_near_spot_when_it_is_broke_or_the_gate_is_not_its_nation() {
    let Some((env, mut squad, now, id)) = gate_env(0, &[(10.0, 5_000, 0)]) else {
        return;
    };
    let spot = gate_spot();
    let area = squad.area_of(id);
    squad.set_coins_for_test(id, 20_000);
    // A spot 100 m away saves nothing.
    let near = squad.gate_trip_for_test(&env.config, id, (spot.0 + 100.0, spot.1), area, now);
    assert!(near.warped.is_none() && near.coins_after == 20_000);
    // Too poor: the fee would take more than a quarter of the coins.
    squad.set_coins_for_test(id, 19_999);
    let poor = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
    assert!(poor.warped.is_none() && poor.coins_after == 19_999);
    assert!(
        (poor.end.0 - spot.0).hypot(poor.end.1 - spot.1) <= 40.0,
        "it walked there"
    );
    // Four times the fee: affordable, three quarters kept.
    squad.set_coins_for_test(id, 20_000);
    let exact = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
    assert!(exact.warped.is_some() && exact.coins_after == 15_000);
    // A gate of the other nation, or a destination offered to the other
    // nation only, is never used.
    for kind in 0..2 {
        // The bot's nation is only known once it exists: build, then edit.
        let Some((mut env, mut squad, now, id)) = gate_env(0, &[(10.0, 0, 0)]) else {
            return;
        };
        let other = 3 - squad.nation_of_for_test(id);
        let spot = gate_spot();
        let (belong, warp_nation) = if kind == 0 { (other, 0) } else { (0, other) };
        env.config.set_gates_for_test(
            &[(21, spot.0 + 590.0, spot.1, 11, belong)],
            &[(21, spot.0 + 10.0, spot.1, 0, warp_nation, 110)],
        );
        squad.set_coins_for_test(id, 20_000);
        let area = squad.area_of(id);
        let trip = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
        assert!(trip.warped.is_none(), "gate {belong} warp {warp_nation}");
        // The same gate for the bot's own nation is used (the test is not vacuous).
        let own = 3 - other;
        env.config.set_gates_for_test(
            &[(21, spot.0 + 590.0, spot.1, 11, own)],
            &[(21, spot.0 + 10.0, spot.1, 0, own, 110)],
        );
        let ok = squad.gate_trip_for_test(&env.config, id, (spot.0 + 600.0, spot.1), area, now);
        assert!(ok.warped.is_some(), "own nation");
        assert_eq!(trip.coins_after, 20_000);
    }
}

#[test]
fn a_gate_is_used_when_a_wall_leaves_no_plain_walk() {
    let Some((mut env, mut squad, now, id)) = gate_env(0, &[(10.0, 5_000, 0)]) else {
        return;
    };
    let spot = gate_spot();
    // A wall of blocked squares across the whole test zone between the far
    // start and the spot: no plain walk exists, the gate is the only way.
    let wall: Vec<(f32, f32, f32)> = (0..103)
        .map(|n| (spot.0 + 300.0, 5.0 + 10.0 * n as f32, 6.0))
        .collect();
    env.config.terrain = std::sync::Arc::new(Terrain::flat(21, 257, &wall));
    squad.set_coins_for_test(id, 20_000);
    let area = squad.area_of(id);
    let from = (spot.0 + 600.0, spot.1);
    assert!(!env.config.terrain.connected(21, from, spot), "walled off");
    let trip = squad.gate_trip_for_test(&env.config, id, from, area, now);
    assert!(trip.warped.is_some(), "no plain way: the gate is used");
    assert_eq!(trip.coins_after, trip.coins_before - 5_000);
    assert!(
        (trip.end.0 - spot.0).hypot(trip.end.1 - spot.1) <= 40.0,
        "{:?}",
        trip.end
    );
}

#[test]
fn long_searches_run_in_the_pool_and_a_stale_result_is_dropped() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    // An open field with a wall that has a gap far to the south: the way is long.
    let wall: Vec<(f32, f32, f32)> = (0..30)
        .map(|n| (500.0, 5.0 + 10.0 * n as f32, 6.0))
        .collect();
    env.config.terrain = std::sync::Arc::new(Terrain::flat(21, 257, &wall));
    let (a, b) = ((400.0, 100.0), (600.0, 100.0));
    let expected = env.config.find_path_for_test(21, a, b, 1_000_000);
    let Some(expected) = expected else {
        panic!("the field is connected: a way exists")
    };
    assert!(expected.len() >= 2, "a detour, not a straight line");
    env.config.set_async_search(true);
    // The first ask queues the search.
    assert!(env.config.find_path_later_for_test(21, a, b));
    // Later asks take the finished path: the same one the tick would find.
    let mut got = None;
    for _ in 0..2_000 {
        match env.config.find_path_for_test(21, a, b, 1_000_000) {
            Some(p) => {
                got = Some(p);
                break;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    assert_eq!(got.as_ref(), Some(&expected));
    // A result nobody asks for again is dropped; one just used stays.
    assert_eq!(env.config.pool_held(), 1);
    env.config
        .expire_searches_for_test(std::time::Duration::from_secs(3_600));
    assert_eq!(env.config.pool_held(), 1);
    env.config
        .expire_searches_for_test(std::time::Duration::ZERO);
    assert_eq!(env.config.pool_held(), 0);
    // A walk between two other places is a new search, not the old answer.
    assert!(env.config.find_path_later_for_test(21, b, a));
    env.config.set_async_search(false);
}

// ---- Hands: a bow or two-hander leaves the other hand empty -------------

const SOLACE_DAGGER: u32 = 110110004;
const SOLACE_BOW: u32 = 160100002;
const SHIELD: u32 = 170150001;

fn rogue() -> crate::characters::Character {
    crate::characters::Character {
        slot: 0,
        name: "Solace".into(),
        race: 1,
        class: 107,
        face: 0,
        hair: 0,
        stats: [90, 90, 90, 90, 90],
    }
}

/// Every item a bot owns, sorted: nothing may be lost or made.
fn owned(nat: &hunt_bot::NatData) -> Vec<u32> {
    let mut all: Vec<u32> = nat
        .equip
        .iter()
        .chain(nat.bag.iter())
        .chain(nat.inn.iter())
        .map(|i| i.id)
        .filter(|&i| i != 0)
        .collect();
    all.sort_unstable();
    all
}

fn archer_nat() -> hunt_bot::NatData {
    hunt_bot::NatData {
        gear: hunt_bot::GearPref {
            job: 2,
            archer: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A two-handed melee weapon the character table knows (not a bow).
fn two_hander(catalog: &crate::combat::Catalog) -> u32 {
    let mut ids: Vec<u32> = catalog.item_ids().collect();
    ids.sort_unstable();
    ids.into_iter()
        .find(|&id| {
            catalog.two_handed(id)
                && catalog.equip_slot(id, 6)
                && !hunt_bot::is_bow_for_test(catalog, id)
                && catalog.item(id).is_some_and(|(_, e)| e.is_some())
        })
        .expect("a two-handed weapon")
}

#[test]
fn a_bow_or_two_hander_leaves_the_other_hand_empty_on_every_wearing_path() {
    let Some(env) = natural_env(0, 0) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let ch = rogue();
    // The item table: a bow is two-handed and only fits the left hand.
    assert!(catalog.two_handed(SOLACE_BOW) && hunt_bot::is_bow_for_test(catalog, SOLACE_BOW));
    assert!(catalog.equip_slot(SOLACE_BOW, 8) && !catalog.equip_slot(SOLACE_BOW, 6));
    // Solace as she was saved: the dagger and the bow at once. A refit
    // (which also runs at every login) repairs it, losing nothing.
    let mut solace = archer_nat();
    solace.equip[6] = item_of(SOLACE_DAGGER, 1);
    solace.equip[8] = item_of(SOLACE_BOW, 1);
    let before = owned(&solace);
    assert!(solace.equip_better(catalog, &ch, 26, true));
    assert_eq!(
        (solace.equip[6].id, solace.equip[8].id),
        (0, SOLACE_BOW),
        "the bow and nothing else"
    );
    assert!(
        solace.bag.iter().any(|i| i.id == SOLACE_DAGGER),
        "dagger kept"
    );
    assert_eq!(owned(&solace), before, "nothing lost or made");
    // It stays repaired: the dagger is not put back beside the bow.
    assert!(!solace.equip_better(catalog, &ch, 26, true));
    assert!(!solace.would_wear(catalog, &ch, 26, SOLACE_DAGGER));
    // Taking a bow up from the bag (an archer holding a dagger).
    let mut taking = archer_nat();
    taking.equip[6] = item_of(SOLACE_DAGGER, 1);
    taking.bag[0] = item_of(SOLACE_BOW, 1);
    taking.equip_better(catalog, &ch, 26, true);
    assert_eq!((taking.equip[6].id, taking.equip[8].id), (0, SOLACE_BOW));
    assert!(taking.bag.iter().any(|i| i.id == SOLACE_DAGGER));
    // A weapon that arrives (loot, a quest, the shop, the inn) while a bow is
    // worn stays in the bag.
    let mut loot = archer_nat();
    loot.equip[8] = item_of(SOLACE_BOW, 1);
    loot.bag[3] = item_of(SOLACE_DAGGER, 1);
    loot.equip_better(catalog, &ch, 26, true);
    assert_eq!((loot.equip[6].id, loot.equip[8].id), (0, SOLACE_BOW));
    assert_eq!(loot.bag[3].id, SOLACE_DAGGER);
    // A shield never sits beside a bow or a two-hander.
    let mut shield = archer_nat();
    shield.equip[8] = item_of(SOLACE_BOW, 1);
    shield.equip[6] = item_of(SHIELD, 1);
    let before = owned(&shield);
    shield.equip_better(catalog, &ch, 26, true);
    assert_eq!(shield.equip[6].id, 0);
    assert_eq!(owned(&shield), before);
    let two = two_hander(catalog);
    let mut warrior = hunt_bot::NatData {
        gear: hunt_bot::GearPref {
            job: 1,
            two_handed: true,
            shield: true,
            ..Default::default()
        },
        ..Default::default()
    };
    warrior.equip[6] = item_of(two, 1);
    warrior.equip[8] = item_of(SHIELD, 1);
    let before = owned(&warrior);
    warrior.equip_better(catalog, &ch, 60, false);
    assert_eq!((warrior.equip[6].id, warrior.equip[8].id), (two, 0));
    assert_eq!(owned(&warrior), before);
    // Two two-handers: one is left.
    let mut pair = warrior.clone();
    pair.equip[6] = item_of(two, 1);
    pair.equip[8] = item_of(SOLACE_BOW, 1);
    let before = owned(&pair);
    pair.equip_better(catalog, &ch, 60, false);
    assert!(pair.equip[6].id == 0 || pair.equip[8].id == 0);
    assert_eq!(owned(&pair), before);
    // A bow in the hands of a build that is not the archer's is taken off.
    let mut assassin = hunt_bot::NatData {
        gear: hunt_bot::GearPref {
            job: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    assassin.equip[8] = item_of(SOLACE_BOW, 1);
    assassin.equip[6] = item_of(SOLACE_DAGGER, 1);
    assassin.enforce_hands(catalog, false);
    assert_eq!(
        (assassin.equip[6].id, assassin.equip[8].id),
        (SOLACE_DAGGER, 0)
    );
    // A full bag sends the displaced item to the inn.
    let mut full = archer_nat();
    full.equip[6] = item_of(SOLACE_DAGGER, 1);
    full.equip[8] = item_of(SOLACE_BOW, 1);
    for slot in full.bag.iter_mut() {
        *slot = item_of(389_010_000, 5);
    }
    let before = owned(&full);
    full.equip_better(catalog, &ch, 26, true);
    assert_eq!((full.equip[6].id, full.equip[8].id), (0, SOLACE_BOW));
    assert!(full.inn.iter().any(|i| i.id == SOLACE_DAGGER));
    assert_eq!(owned(&full), before);
}

#[test]
fn a_saved_invalid_hand_combination_is_repaired_at_login_and_every_hunter_set_is_valid() {
    let Some(env2) = natural_env(0, 1) else {
        return;
    };
    let catalog = env2.lobby.combat.as_ref().unwrap();
    let mut squad2 = env2.spawn();
    squad2.wake();
    let mut now2 = skills::now_ms();
    log_natural_in(&env2, &mut squad2, &mut now2, 1);
    let id = squad2.natural_ids()[0];
    // Solace's saved items (a dagger and a bow in the hands) on a refit.
    squad2.natural_edit(id, |nat| {
        nat.equip[6] = item_of(SOLACE_DAGGER, 1);
        nat.equip[8] = item_of(SOLACE_BOW, 1);
    });
    run(&env2, &mut squad2, &mut now2, 6);
    let nat = squad2.natural_data(id);
    let archer = hunt_bot::is_bow_for_test(catalog, nat.equip[6].id)
        || hunt_bot::is_bow_for_test(catalog, nat.equip[8].id);
    let bad = hunt_bot::hand_conflicts(catalog, &nat.equip, nat.gear.job, archer);
    assert!(bad.is_empty(), "hands after refit: {:?}", nat.equip);
    assert!(
        nat.equip[6].id == 0 || nat.equip[8].id == 0 || !(archer),
        "no weapon beside a bow"
    );
    // The seeded hunters are dressed from tables: no set breaks the rules.
    let Some(shipped_env) = shipped(1) else {
        return;
    };
    shipped_env.config.set_wanted(210);
    let _seeded = shipped_env.spawn();
    let hub = shipped_env.lobby.social.lock().unwrap();
    assert!(!hub.hunters.is_empty());
    for (id, hunter) in &hub.hunters {
        let equip: [crate::starter::Item; 14] = hunter.session.equipment;
        let archer = hunt_bot::is_bow_for_test(catalog, equip[6].id)
            || hunt_bot::is_bow_for_test(catalog, equip[8].id);
        assert!(
            hunt_bot::hand_conflicts(catalog, &equip, 0, archer).is_empty(),
            "hunter {id}: {:?}",
            equip.iter().map(|i| i.id).collect::<Vec<_>>()
        );
    }
}

#[test]
fn an_admin_summon_brings_a_hunting_bot_out_of_its_party_to_the_admin() {
    let Some(env) = natural_env(8, 0) else {
        return;
    };
    let (mut squad, mut now, pid, ids) = bot_party(&env, 3);
    let bot = ids[1];
    let from = squad
        .probe()
        .into_iter()
        .find(|p| p.id == bot)
        .expect("the bot");
    let to = Position {
        zone: from.zone,
        x: (from.x * 10.0) as u16 + 300,
        z: (from.z * 10.0) as u16 + 300,
        y: 0,
    };
    env.lobby
        .social
        .lock()
        .unwrap()
        .admin_bot_summons
        .push((bot, to));
    run(&env, &mut squad, &mut now, 1);
    let at = squad
        .probe()
        .into_iter()
        .find(|p| p.id == bot)
        .expect("the bot");
    assert!(
        (at.x * 10.0 - f32::from(to.x)).abs() < 5.0 && (at.z * 10.0 - f32::from(to.z)).abs() < 5.0,
        "brought to the admin: {at:?}"
    );
    assert!(squad.party_of_for_test(bot).is_none(), "out of its party");
    assert!(!squad.party_of(pid).is_some_and(|p| p.1.contains(&bot)));
    let hub = env.lobby.social.lock().unwrap();
    let mirror = hub.hunters[&bot].session.position;
    assert_eq!(
        (mirror.x, mirror.z),
        (to.x, to.z),
        "the world sees it there"
    );
    assert!(hub.admin_bot_summons.is_empty());
}

#[test]
fn bots_online_at_a_restart_come_back_within_the_first_manage_ticks() {
    let Some(env) = natural_env(0, 12) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 12 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let online = squad.natural_ids().len();
    assert!(online > 6, "enough bots to tell ({online})");
    assert!(squad.persist(&env.lobby.db.lock().unwrap(), &env.config));
    env.lobby.social.lock().unwrap().hunters.clear();
    let mut again = env.spawn();
    again.wake();
    let mut later = skills::now_ms();
    let saved_online = |env: &Env| -> usize {
        env.lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM natural_bots WHERE online<>0",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    // Until they are back the save lists none of them online (the admin
    // tool reads it), yet they still come back first.
    assert_eq!(saved_online(&env), 0, "cleared at startup");
    // Two manage ticks at most: three logins a tick would leave most out.
    run(&env, &mut again, &mut later, 12);
    assert_eq!(again.natural_ids().len(), online, "all are back at once");
    assert!(again.persist(&env.lobby.db.lock().unwrap(), &env.config));
    assert_eq!(
        saved_online(&env),
        online,
        "the save lists who is in the world"
    );
}

#[test]
fn a_party_leader_judging_alone_does_not_count_its_own_party_as_another_group() {
    let Some(mut env) = spots_env_with(&["Few", "Many"], 3) else {
        return;
    };
    env.config.rewards.insert(941, 4000);
    env.config.rewards.insert(942, 1000);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 3 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 3, "three bots logged in");
    let (me, mate) = (ids[0], ids[1]);
    for &id in &ids[..3] {
        squad.natural_set_progress(id, 30, 0);
        squad.natural_strength(id, 3000, 1500, 6000);
    }
    squad.natural_profiles(std::collections::HashMap::from([
        (
            0,
            vec![hunt_bot::PoolMob {
                count: 7,
                ..mob(941, 30)
            }],
        ),
        (
            1,
            vec![hunt_bot::PoolMob {
                count: 30,
                ..mob(942, 28)
            }],
        ),
    ]));
    // `me` and `mate` are one party at the better spot, `other` a solo group.
    for &id in &ids[..3] {
        squad.set_area_for_test(id, 0);
    }
    squad.natural_party(&[me, mate], u64::MAX);
    // 7 monsters for two groups (the party and `other`), not three: the
    // better spot is still open to it (a random pick finds it).
    assert!(
        (0..60).any(|_| squad.natural_spot(&env.config, me, 21).unwrap().0 == 0),
        "its own party is no other group"
    );
}

#[test]
fn solo_natural_bots_of_a_zone_in_level_range_always_end_up_in_parties() {
    let Some(env) = natural_env(0, 5) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 5 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 5, "five bots logged in");
    // They partied by themselves at once; end those parties for a fresh start.
    for party in squad.party_ids() {
        squad.expire_party(party);
    }
    run(&env, &mut squad, &mut now, 4);
    now += 6 * 60_000;
    // `party_percent` is 0 here: it only limits the seeded hunters.
    squad.natural_set_progress(ids[0], 3, 0);
    squad.natural_set_progress(ids[1], 4, 0);
    squad.natural_set_progress(ids[2], 5, 0);
    squad.natural_set_progress(ids[3], 6, 0);
    squad.natural_set_progress(ids[4], 40, 0);
    run(&env, &mut squad, &mut now, 30);
    for &id in &ids[..4] {
        assert!(squad.natural_in_party(id), "{id} is partied");
    }
    assert!(
        !squad.natural_in_party(ids[4]),
        "nobody within the level spread: it stays solo"
    );
}

fn six_natural_bots_at(level: u8, now: &mut u64) -> Option<(Env, Squad, Vec<u16>)> {
    let env = natural_env(0, 6)?;
    let mut squad = env.spawn();
    squad.wake();
    for _ in 0..16 {
        if squad.natural_ids().len() >= 6 {
            break;
        }
        run(&env, &mut squad, now, 24);
        *now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 6, "six bots logged in");
    let ids = ids[..6].to_vec();
    for &id in &ids {
        squad.natural_set_progress(id, level, 0);
        squad.natural_set_nation(id, 1, 21);
        squad.natural_set_transfer_cd(id, 0);
    }
    Some((env, squad, ids))
}

#[test]
fn a_big_party_leaves_its_zone_only_for_zones_every_member_may_enter_and_after_the_stay() {
    let mut now = skills::now_ms();
    let Some((_env, mut squad, ids)) = six_natural_bots_at(70, &mut now) else {
        return;
    };
    let zones = squad.natural_party_zones(&ids, 21, now);
    assert!(zones.contains(&11) && zones.contains(&1), "{zones:?}");
    // One member of the other nation (Moradon parties may mix): Moradon only.
    squad.natural_set_nation(ids[5], 2, 21);
    assert_eq!(squad.natural_party_zones(&ids, 21, now), vec![21]);
    squad.natural_set_nation(ids[5], 1, 21);
    // A member below Eslant's entry level keeps the party out of it.
    squad.natural_set_progress(ids[4], 40, 0);
    let zones = squad.natural_party_zones(&ids, 21, now);
    assert!(!zones.contains(&11), "{zones:?}");
    squad.natural_set_progress(ids[4], 70, 0);
    // A party that just moved zones stays for the zone-stay time.
    squad.natural_set_transfer_cd(ids[2], now + 45 * 60_000);
    assert_eq!(squad.natural_party_zones(&ids, 21, now), vec![21]);
    assert!(squad.natural_party_zones(&ids, 21, now + 46 * 60_000).len() > 1);
    // A smaller group never moves zone.
    assert_eq!(squad.natural_party_zones(&ids[..5], 21, now), vec![21]);
}

#[test]
fn a_joiner_takes_over_the_monster_list_of_the_party_it_joins() {
    let Some(env) = natural_env(0, 3) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 3 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 3);
    for party in squad.party_ids() {
        squad.expire_party(party);
    }
    run(&env, &mut squad, &mut now, 4);
    now += 6 * 60_000;
    for &id in &ids[..3] {
        squad.natural_set_progress(id, 30, 0);
    }
    // Two form a party at a spot whose monsters stand far above them.
    squad.force_party(&ids[..2]);
    squad.natural_settle(&ids[..2], &[991, 992], 0);
    assert_eq!(squad.natural_safe_of(ids[2]), None);
    squad.natural_form_parties(&env.config, now);
    assert!(squad.natural_in_party(ids[2]), "the third joins");
    assert_eq!(
        squad.natural_safe_of(ids[2]),
        Some(vec![991, 992]),
        "and fights what the party fights, whatever the monsters' level"
    );
}

#[test]
fn a_party_of_eight_may_choose_a_spot_that_needs_six() {
    let Some(mut env) = spots_env_with(&["Big"], 8) else {
        return;
    };
    env.config.areas[0].min_party = 6;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..16 {
        if squad.natural_ids().len() >= 8 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 8, "eight bots logged in");
    squad.natural_profiles(std::collections::HashMap::from([(0, vec![mob(961, 30)])]));
    for size in [6, 7, 8] {
        for party in squad.party_ids() {
            squad.expire_party(party);
        }
        squad.force_party(&ids[..size]);
        // The test world has no live monsters at the spot: a bot that found
        // it empty while logging in avoids it for a while. Not under test.
        for &id in &ids[..size] {
            squad.natural_clear_avoid_for_test(id);
        }
        assert_eq!(
            squad.natural_group_spot(&env.config, &ids[..size], 21),
            Some(0),
            "a party of {size} (six at least) may choose it"
        );
    }
}

#[test]
fn a_spot_only_a_big_party_may_choose_is_never_chosen_by_a_smaller_group() {
    let Some(mut env) = spots_env_with(&["Big", "Small"], 2) else {
        return;
    };
    env.config.areas[0].min_party = 6;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 2 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    squad.natural_profiles(std::collections::HashMap::from([
        (0, vec![mob(951, 30)]),
        (1, vec![mob(952, 30)]),
    ]));
    for _ in 0..40 {
        assert_eq!(squad.natural_spot(&env.config, ids[0], 21).unwrap().0, 1);
    }
    squad.force_party(&[ids[0], ids[1]]);
    for _ in 0..40 {
        assert_eq!(
            squad.natural_group_spot(&env.config, &[ids[0], ids[1]], 21),
            Some(1),
            "two are not six"
        );
    }
}

#[test]
fn a_natural_bot_leaving_a_party_loses_the_party_judged_safe_list() {
    let Some(env) = spots_env_with(&["Here", "There"], 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        if squad.natural_ids().len() >= 2 {
            break;
        }
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= 2, "two bots logged in");
    let (a, b) = (ids[0], ids[1]);
    squad.natural_set_area(a, 0);
    squad.natural_party(&[a, b], u64::MAX);
    squad.set_safe_for_test(a, &[901]);
    assert_eq!(squad.safe_here_for_test(a), Some(vec![901]));
    squad.leave_for_test(a, now);
    assert!(!squad.natural_in_party(a));
    assert_eq!(squad.safe_here_for_test(a), None, "the plain window again");
    // A party whose time ran out dissolves the same way for every member.
    squad.natural_party(&[a, b], 0);
    for id in [a, b] {
        squad.set_safe_for_test(id, &[901]);
    }
    squad.keep_parties_for_test(now);
    for id in [a, b] {
        assert!(!squad.natural_in_party(id));
        assert_eq!(
            squad.safe_here_for_test(id),
            None,
            "dissolved: no party list"
        );
    }
}

#[test]
fn a_natural_bot_with_no_way_to_town_uses_the_town_command_instead_of_visiting_in_the_field() {
    let Some(env) = shipped(1) else {
        return;
    };
    if !env.config.terrain.has_zone(21) {
        return;
    }
    env.config.set_natural_wanted(1);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let (field, _) = squad.go_town_for_test(&env.config, id, now);
    // Far from every route point, with no search finding a way.
    squad.move_for_test(id, field.0 + 400.0, field.1 + 400.0);
    env.config
        .no_way
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let (at, start) = squad.go_town_for_test(&env.config, id, now);
    assert!(
        (at.0 - start.0).hypot(at.1 - start.1) < 12.0,
        "at {at:?}, town start {start:?}: the visit happens in town, not in the field"
    );
}

#[test]
fn a_walk_keeps_one_end_inside_the_area_until_it_starts() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let anchor = gate_spot();
    let mut changed = false;
    for _ in 0..10 {
        let [first, second, third] = squad.area_end_for_test(&env.config, id, anchor);
        assert_eq!(first, second, "retries of one walk ask the same ends");
        changed |= third != first;
    }
    assert!(changed, "a new walk picks a new end");
}

// ---- Town trips: the town command, or a shop NPC close by ----------------

const POTION_SHOP: u32 = 253_000;

/// A natural bot in the field that needs supplies, with the zone's shop NPCs
/// `npcs` (x offsets from the spot, which is also the town start).
fn supply_env(npcs: &[f32]) -> Option<(Env, Squad, u64, u16)> {
    let mut env = natural_env(0, 1)?;
    with_economy(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let spot = gate_spot();
    let spots: Vec<_> = npcs
        .iter()
        .map(|&dx| (21u8, spot.0 + dx, spot.1, POTION_SHOP, 0u8))
        .collect();
    env.config.set_shop_spots_for_test(&spots);
    Some((env, squad, now, id))
}

#[test]
fn a_natural_bot_far_from_every_shop_uses_the_town_command_and_walks_back_out() {
    // The only shop stands in town (the town start): 600 m of walking there
    // and back against none after the command.
    let Some((env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    let (at, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    assert!(!walking, "no walk to town");
    assert!(
        (at.0 - spot.0).hypot(at.1 - spot.1) < 12.0,
        "the town command put it at the town start, not {at:?}"
    );
    // The visit then goes on as before (plan Visit with a stay), and after it
    // the bot walks (or takes a gate) back to its spot.
    assert_eq!(squad.plan_of(id), "visit");
    let (end, _) = squad.back_to_spot_for_test(&env.config, id, now);
    assert!((end.0 - spot.0).hypot(end.1 - spot.1) <= 45.0, "{end:?}");
}

#[test]
fn a_supply_trip_walks_to_a_shop_npc_up_to_130_percent_of_the_walk_after_the_command() {
    // Bot 600 m east of the town start. A shop NPC `d` metres west of the bot:
    // A walks 2d, B (command, then the walk from the start to the NPC and from
    // the NPC to the bot) 600 m, so the cut-off is d = 390.
    for (d, walks) in [(60.0, true), (380.0, true), (400.0, false)] {
        let Some((env, mut squad, now, id)) = supply_env(&[600.0 - d]) else {
            return;
        };
        let spot = gate_spot();
        let field = (spot.0 + 600.0, spot.1);
        let (at, walking, end) = squad.supply_trip_for_test(&env.config, id, field, now, false);
        if walks {
            assert!(walking, "d {d}: walks to the NPC");
            assert!((at.0 - field.0).abs() < 1.0, "d {d}: stays in the field");
            let end = end.expect("a destination");
            assert!(
                (end.0 - (spot.0 + 600.0 - d)).abs() < 2.0,
                "d {d}: ends at the NPC, not {end:?}"
            );
        } else {
            assert!(!walking, "d {d}: the town command");
            assert!((at.0 - spot.0).hypot(at.1 - spot.1) < 12.0, "d {d}: {at:?}");
        }
    }
}

#[test]
fn a_bot_under_half_hp_rests_until_it_may_use_the_town_command() {
    // Below half HP the command is refused (as for a player): it rests where it
    // stands instead of walking to town, then takes the command.
    let Some((env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    let (at, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, true);
    assert!(!walking, "no walk to town");
    assert!((at.0 - field.0).abs() < 1.0, "it stays: {at:?}");
    assert!(squad.resting_for_test(id), "it rests first");
    let (at, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    assert!(!walking);
    assert!(
        (at.0 - spot.0).hypot(at.1 - spot.1) < 12.0,
        "then the command: {at:?}"
    );
}

#[test]
fn a_bot_leaving_the_zone_from_the_fields_uses_the_town_command_first() {
    let Some((env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    let (at, walking) = squad.zone_exit_for_test(&env.config, id, field, now);
    let start = spot;
    assert!(
        (at.0 - start.0).hypot(at.1 - start.1) < 12.0,
        "the town command, not a walk across the fields: {at:?}"
    );
    let _ = walking;
}

/// Loads the economy with shop NPCs `(selling group, x offset from the spot)`
/// standing at the spot's z (Moradon).
fn with_shop_npcs(env: &mut Env, npcs: &[(u32, f32)]) {
    let spot = gate_spot();
    let merchants: Vec<crate::shops::Merchant> = npcs
        .iter()
        .enumerate()
        .map(|(n, &(group, dx))| {
            crate::shops::merchant(crate::population::Spawn {
                id: 200 + n as u16,
                monster: false,
                position: Position {
                    zone: 21,
                    x: ((spot.0 + dx) * 10.0) as u16,
                    z: (spot.1 * 10.0) as u16,
                    y: 0,
                },
                prototype: 1,
                appearance: 0,
                name: "Shop".into(),
                kind: 21,
                group,
                nation: 0,
                level: 1,
                size: 100,
                weapons: [0, 0],
                direction: 0,
                bounds: [0; 4],
                hp: 1,
                armor: 0,
                resistance: [0; 6],
                respawn_ms: 0,
                regen_type: 0,
                move_type: 0,
                route: None,
            })
        })
        .collect();
    let db = env.lobby.db.lock().unwrap();
    db.execute(
        "DELETE FROM world_reference_rules WHERE table_name='MERCHANT_BOT'",
        [],
    )
    .unwrap();
    let rules: Value = serde_json::from_str(MERCHANT_RULES).unwrap();
    for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
        db.execute(
            "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
            rusqlite::params![index, rule.to_string()],
        )
        .unwrap();
    }
    env.config
        .load_economy(&db, env.lobby.combat.as_ref().unwrap(), Some(&merchants));
}

#[test]
fn a_supply_trip_only_walks_to_an_npc_that_sells_what_is_missing() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let Some(potions) = env
        .config
        .potion_group_for_test(env.lobby.combat.as_ref().unwrap())
    else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    // A town potion shop at the start, a weapon seller 10 m from the bot and
    // a potion seller 60 m from it: the potion seller is the one it walks to.
    with_shop_npcs(
        &mut env,
        &[(potions, 0.0), (201_001, 590.0), (potions, 540.0)],
    );
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let (_, walking, end) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    let end = end.expect("a walk");
    assert!(walking && (end.0 - (spot.0 + 540.0)).abs() < 2.0, "{end:?}");
    // Without the potion seller only a weapon seller is near: the command.
    with_shop_npcs(&mut env, &[(potions, 0.0), (201_001, 590.0)]);
    let (at, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    assert!(!walking && (at.0 - spot.0).abs() < 12.0, "{at:?}");
}

#[test]
fn the_walk_to_an_npc_is_measured_over_the_real_path() {
    let Some((mut env, mut squad, now, id)) = supply_env(&[540.0]) else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    // A wall between the bot and the NPC 60 m away: the straight line says
    // walk (120 m there and back), the way round is far longer than 130 % of
    // the 600 m back from the town start.
    let wall: Vec<(f32, f32, f32)> = (0..30)
        .map(|n| (spot.0 + 570.0, 5.0 + 10.0 * n as f32, 6.0))
        .collect();
    env.config.terrain = std::sync::Arc::new(Terrain::flat(21, 257, &wall));
    let (at, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    assert!(
        !walking && (at.0 - spot.0).hypot(at.1 - spot.1) < 12.0,
        "the detour is too long: the command ({at:?})"
    );
}

#[test]
fn a_party_takes_the_town_command_and_a_member_under_half_hp_rests_first() {
    let Some(env) = natural_env(0, 2) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    squad.make_party_for_test(&env.config, &ids, now);
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    let all_ok = squad.party_trip_for_test(&env.config, &ids, &[false, false], field, now);
    assert_eq!(
        all_ok,
        [false, false],
        "every member may: all use the command"
    );
    // One member below half HP may not yet: it rests to half (as a player
    // would) instead of the whole party walking to town; nobody walks.
    let one_low = squad.party_trip_for_test(&env.config, &ids, &[false, true], field, now);
    assert_eq!(one_low, [false, false], "nobody walks to town");
    assert!(
        squad.resting_for_test(ids[0]),
        "the healthy member waits with it (the party goes together)"
    );
    assert!(
        squad.resting_for_test(ids[1]),
        "the hurt member rests first"
    );
}

#[test]
fn a_walk_to_a_field_npc_is_a_supply_visit_only() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    let Some(potions) = env
        .config
        .potion_group_for_test(env.lobby.combat.as_ref().unwrap())
    else {
        return;
    };
    let spot = gate_spot();
    let field = (spot.0 + 600.0, spot.1);
    with_shop_npcs(&mut env, &[(potions, 0.0), (potions, 540.0)]);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let junk = pricey_item(&env);
    squad.natural_edit(id, |nat| {
        nat.bag = [crate::starter::Item::default(); 28];
        nat.bag[0] = junk;
        nat.coins = 500_000;
    });
    let (_, walking, _) = squad.supply_trip_for_test(&env.config, id, field, now, false);
    assert!(walking && squad.field_visit_for_test(id), "a supply walk");
    // Keep the junk item the trip helper cleared out of the bag.
    squad.natural_edit(id, |nat| nat.bag[0] = junk);
    run(&env, &mut squad, &mut now, 120);
    let nat = squad.natural_data(id);
    assert!(
        nat.bag.iter().any(|i| i.id == junk.id),
        "nothing is sold at a field NPC"
    );
    assert!(nat.coins < 500_000, "the potions were bought");
}

/// Reports the shop NPCs of the hunting zones by distance from the town start
/// (`SIM_DB` save copy; run with `--ignored --nocapture`).
#[test]
#[ignore = "report on a save copy"]
fn shop_npcs_by_distance_from_the_town_start() {
    let Ok(path) = std::env::var("SIM_DB") else {
        return;
    };
    let game = reko_common::game_dir();
    if !game.join("Data/item_org_us.tbl").exists() {
        return;
    }
    let db = Connection::open(&path).unwrap();
    let mut all = crate::shops::load(&db, &game).unwrap();
    all.extend(crate::shops::load_population(&db, &game).unwrap());
    let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
    let catalog = crate::combat::Catalog::load(&game, rules).unwrap();
    let config = Config::load(
        &db,
        &catalog,
        &CreationRules::load(&game).unwrap(),
        &skills::Catalog::load(&game).unwrap(),
    )
    .unwrap()
    .unwrap();
    for zone in [1u8, 2, 21] {
        for nation in [1u8, 2] {
            let Some(start) = config.town_start_for_test(zone, nation) else {
                continue;
            };
            let mut near = 0;
            let mut far = Vec::new();
            for m in all
                .iter()
                .filter(|m| matches!(m.kind, 21 | 22) && m.zone() == zone)
            {
                let d = (f32::from(m.position.x) / 10.0 - start.0)
                    .hypot(f32::from(m.position.z) / 10.0 - start.1);
                if d <= 80.0 {
                    near += 1;
                } else {
                    far.push((d as u32, m.name.clone(), m.group, m.nation()));
                }
            }
            far.sort();
            println!(
                "zone {zone} nation {nation} start {start:?}: {near} shop NPCs within 80 m, {} farther: {far:?}",
                far.len()
            );
        }
    }
}

/// A party of `n` natural bots standing at the spot, `min_party` as given.
fn trip_party(n: usize, min_party: usize) -> Option<(Env, Squad, Vec<u16>)> {
    let mut env = natural_env_with(0, n, Some(n))?;
    env.config.areas[0].min_party = min_party;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..8 {
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
    }
    let ids = squad.natural_ids();
    assert!(ids.len() >= n, "natural bots logged in: {}", ids.len());
    let ids = ids[..n].to_vec();
    let area = &env.config.areas[0];
    for &id in &ids {
        let slot = usize::from(id - HUNTER_FIRST);
        squad.natural_set_area(id, 0);
        squad.stand_for_test(slot);
        squad.teleport(slot, at_metres(area.x), at_metres(area.z));
    }
    squad.force_party(&ids);
    Some((env, squad, ids))
}

#[test]
fn a_member_out_of_potions_goes_alone_and_keeps_its_party_when_enough_stay() {
    let Some((env, mut squad, ids)) = trip_party(6, 4) else {
        return;
    };
    let now = skills::now_ms();
    let party = squad.party_of_for_test(ids[2]);
    squad.own_trip_for_test(&env.config, ids[2], now);
    assert_eq!(squad.trip_state_for_test(ids[2]), (true, true, party));
    for &id in ids.iter().filter(|&&i| i != ids[2]) {
        assert_eq!(
            squad.trip_state_for_test(id),
            (false, false, party),
            "the other five keep hunting"
        );
    }
    // A second member in the same tick: four stay, still enough.
    squad.own_trip_for_test(&env.config, ids[3], now);
    assert_eq!(squad.trip_state_for_test(ids[3]), (true, true, party));
    // A third would leave three (below four, and not more than half): all go.
    squad.own_trip_for_test(&env.config, ids[4], now);
    for &id in &ids {
        assert!(squad.trip_state_for_test(id).0, "everyone refreshes");
        assert_eq!(squad.trip_state_for_test(id).2, party);
    }
    assert!(!squad.trip_state_for_test(ids[0]).1);
}

#[test]
fn four_at_a_spot_for_four_lose_one_member_to_a_trip_alone_by_majority() {
    let Some((env, mut squad, ids)) = trip_party(4, 4) else {
        return;
    };
    let party = squad.party_of_for_test(ids[1]);
    squad.own_trip_for_test(&env.config, ids[1], skills::now_ms());
    assert_eq!(squad.trip_state_for_test(ids[1]), (true, true, party));
    assert!(!squad.trip_state_for_test(ids[0]).0, "three of four stay");
}

#[test]
fn a_trip_that_leaves_neither_the_minimum_nor_a_majority_sends_all() {
    let Some((env, mut squad, ids)) = trip_party(2, 4) else {
        return;
    };
    let now = skills::now_ms();
    let party = squad.party_of_for_test(ids[1]);
    squad.own_trip_for_test(&env.config, ids[1], now);
    for &id in &ids {
        assert_eq!(squad.trip_state_for_test(id), (true, false, party));
    }
}

#[test]
fn the_returning_member_is_back_in_the_same_party_and_judged_alone() {
    let Some((env, mut squad, ids)) = trip_party(6, 4) else {
        return;
    };
    let now = skills::now_ms();
    let slot = |id: u16| usize::from(id - HUNTER_FIRST);
    let party = squad.party_of_for_test(ids[2]);
    squad.own_trip_for_test(&env.config, ids[2], now);
    // In town with too little HP for the town command: the party's verdict
    // for the others is unaffected, and the member is judged alone.
    squad.set_hp(ids[2], 1);
    squad.sync_party_command_for_test(&env.config);
    assert!(
        squad.party_command_for_test(ids[0]),
        "the others still use the command"
    );
    // Visit over, far from the spot: still a trip member, same party.
    squad.end_visit_for_test(ids[2]);
    squad.teleport(slot(ids[2]), 10.0, 10.0);
    squad.sync_party_command_for_test(&env.config);
    assert_eq!(squad.trip_state_for_test(ids[2]), (false, true, party));
    // Back at the spot: a full member again, party kept.
    let area = &env.config.areas[0];
    squad.teleport(slot(ids[2]), at_metres(area.x), at_metres(area.z));
    squad.sync_party_command_for_test(&env.config);
    assert_eq!(squad.trip_state_for_test(ids[2]), (false, false, party));
}

#[test]
fn a_party_member_in_another_zone_never_makes_the_others_walk_to_town() {
    let Some((env, mut squad, ids)) = trip_party(4, 4) else {
        return;
    };
    let zone = env.config.areas[0].zone;
    let other = if zone == 21 { 1 } else { 21 };
    let level = squad.level_of(ids[3]);
    squad.set_place_for_test(ids[3], other, level);
    squad.sync_party_command_for_test(&env.config);
    for &id in &ids[..3] {
        assert!(
            squad.party_command_for_test(id),
            "the members in the zone still use the town command"
        );
    }
}

#[test]
fn a_leader_on_a_trip_hands_the_field_lead_to_a_fighter() {
    let Some((env, mut squad, ids)) = trip_party(6, 4) else {
        return;
    };
    let now = skills::now_ms();
    assert_eq!(squad.field_lead_for_test(ids[0]), Some(ids[0]));
    // A leader in town (a plain visit): the first fighting member leads.
    squad.visit_town_for_test(usize::from(ids[0] - HUNTER_FIRST));
    assert_eq!(squad.field_lead_for_test(ids[1]), Some(ids[1]));
    squad.end_visit_for_test(ids[0]);
    assert_eq!(squad.field_lead_for_test(ids[1]), Some(ids[0]));
    // Its own trip passes the party's leadership on.
    squad.own_trip_for_test(&env.config, ids[0], now);
    assert_eq!(squad.party_leader_for_test(ids[1]), Some(ids[1]));
    assert_eq!(squad.field_lead_for_test(ids[2]), Some(ids[1]));
}

fn at_metres(value: f32) -> f32 {
    value * 10.0
}

#[test]
fn the_priest_cap_is_one_up_to_six_members_and_two_at_seven_and_eight() {
    let priest_cap = Squad::priest_cap_for_test;
    assert_eq!((2..=6).map(priest_cap).collect::<Vec<_>>(), [1; 5]);
    assert_eq!((7..=8).map(priest_cap).collect::<Vec<_>>(), [2; 2]);
}

/// Natural bots of one nation (a fighter job except where `priests` lists
/// their index), levels 1, with the natural spot a party-only one.
fn priest_squad(
    count: usize,
    priests: &[usize],
) -> Option<(Env, Squad, Vec<u16>, u64, CreationRules)> {
    let rules = CreationRules::load(&reko_common::game_dir()).ok()?;
    let mut env = natural_env_with(0, count, Some(20))?;
    env.config.areas[0].min_party = 4;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    for _ in 0..12 {
        run(&env, &mut squad, &mut now, 24);
        now += 11 * 60_000;
        if squad.natural_ids().len() >= count {
            break;
        }
    }
    let ids = squad.natural_ids();
    assert_eq!(ids.len(), count, "natural bots logged in");
    let nation = |squad: &Squad, i: u16| {
        squad
            .probe()
            .into_iter()
            .find(|p| p.id == i)
            .unwrap()
            .nation
    };
    // One nation for all (they party only with their own), set before the
    // jobs since `make_priest_for_test` picks the race from it.
    let first = nation(&squad, ids[0]);
    for &id in &ids {
        squad.set_nation_for_test(id, first);
    }
    for (k, &id) in ids.iter().enumerate() {
        if priests.contains(&k) {
            squad.make_for_test(id, 4, 1);
            squad.make_priest_for_test(id, &rules);
        } else {
            squad.make_for_test(id, 1, 1);
        }
    }
    Some((env, squad, ids, now, rules))
}

#[test]
fn an_existing_party_over_its_priest_cap_sheds_the_last_priests_until_consistent() {
    // Seven members with four priests: two leave (cap 2 for seven), then the
    // five left hold two (cap 1 for five): one more leaves.
    let Some((env, mut squad, ids, now, _)) = priest_squad(7, &[1, 2, 3, 4]) else {
        return;
    };
    squad.force_party(&ids);
    squad.form_parties_for_test(&env.config, now);
    assert_eq!(
        squad.party_members_for_test(ids[0]),
        [ids[0], ids[1], ids[5], ids[6]],
        "the first priest stays, the ones that joined last left"
    );
    for k in [2, 3, 4] {
        assert_eq!(squad.party_of_for_test(ids[k]), None);
    }
    // A party at its cap is left alone: seven with two priests.
    let Some((env, mut squad, ids, now, _)) = priest_squad(7, &[1, 6]) else {
        return;
    };
    squad.force_party(&ids);
    squad.form_parties_for_test(&env.config, now);
    assert_eq!(
        squad.party_members_for_test(ids[0]),
        ids,
        "a 7th priest may stay"
    );
}

#[test]
fn a_party_of_four_takes_no_second_priest_and_priests_alone_form_no_party() {
    let Some((env, mut squad, ids, now, _)) = priest_squad(6, &[3, 4, 5]) else {
        return;
    };
    squad.force_party(&ids[..4]);
    squad.form_parties_for_test(&env.config, now);
    for k in [4, 5] {
        let party = squad.party_of_for_test(ids[k]);
        assert!(
            party.is_none() || party != squad.party_of_for_test(ids[0]),
            "a second priest does not join the party of four"
        );
    }
    assert_eq!(
        squad.party_members_for_test(ids[0]),
        &ids[..4],
        "the party of four is unchanged"
    );
    // Only priests: no party.
    let Some((env, mut squad, ids, now, _)) = priest_squad(3, &[0, 1, 2]) else {
        return;
    };
    squad.form_parties_for_test(&env.config, now);
    for &id in &ids {
        assert_eq!(squad.party_of_for_test(id), None, "priests stay solo");
    }
}

#[test]
fn two_small_parties_with_a_priest_each_merge_and_shed_the_extra_priest() {
    let Some((env, mut squad, ids, now, _)) = priest_squad(4, &[1, 3]) else {
        return;
    };
    squad.force_party(&ids[..2]);
    squad.force_party(&ids[2..]);
    squad.form_parties_for_test(&env.config, now);
    assert_eq!(
        squad.party_of_for_test(ids[0]),
        squad.party_of_for_test(ids[2]),
        "they merge to grow towards the spot's size"
    );
    // The next pass sheds the later priest: four members, one priest.
    squad.form_parties_for_test(&env.config, now);
    let party = squad.party_of_for_test(ids[0]);
    assert!(party.is_some());
    assert_eq!(
        squad.party_of_for_test(ids[1]),
        party,
        "the first priest stays"
    );
    assert_ne!(squad.party_of_for_test(ids[3]), party, "the second is shed");
    // One priest only: they merge.
    let Some((env, mut squad, ids, now, _)) = priest_squad(4, &[1]) else {
        return;
    };
    squad.force_party(&ids[..2]);
    squad.force_party(&ids[2..]);
    squad.form_parties_for_test(&env.config, now);
    assert_eq!(
        squad.party_of_for_test(ids[0]),
        squad.party_of_for_test(ids[2]),
        "a merge within the cap goes ahead"
    );
}

#[test]
fn potion_family_items_a_bot_does_not_drink_are_sold_from_bag_and_inn() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let catalog = env.lobby.combat.as_ref().unwrap();
    let Some(ladder) = squad.tidy_supplies_for_test(&env.config, catalog, id) else {
        return;
    };
    let other = [389_065_000u32, 389_011_000, 389_012_000]
        .into_iter()
        .find(|&p| p != ladder && catalog.item(p).is_some());
    let Some(other) = other else {
        return;
    };
    let stack = |item: u32| crate::starter::Item {
        id: item,
        durability: 0,
        count: 3,
        flag: 0,
    };
    {
        let nat = squad.nat_mut(id);
        nat.bag = [crate::starter::Item::default(); 28];
        nat.bag[0] = stack(ladder);
        nat.bag[1] = stack(other);
    }
    let gem = 389_074_000u32; // Crude Sapphire shares the potion family.
    let in_inn = catalog.item(gem).is_some();
    if in_inn {
        let nat = squad.nat_mut(id);
        nat.inn
            .resize(nat.inn.len().max(1), crate::starter::Item::default());
        nat.inn[0] = stack(gem);
    }
    let coins = squad.coins_of(id);
    squad.tidy_supplies_for_test(&env.config, catalog, id);
    let nat = squad.natural_data(id);
    assert_eq!(nat.bag[0].id, ladder, "a potion of its ladder stays");
    assert_eq!(nat.bag[1].id, 0, "another kind leaves the bag");
    assert!(
        nat.inn.iter().all(|i| i.id != other && i.id != gem),
        "sold to the NPC, the inn's too, not stored"
    );
    if in_inn {
        assert!(nat.coins > coins, "the gems paid");
    }
}

/// Puts the bot's own day so that `elapsed` ms of it have run at `now`.
fn set_day_elapsed(nat: &mut hunt_bot::NatData, now: u64, elapsed: u64) {
    nat.offset = (elapsed + hunt_bot::DAY_MS - now % hunt_bot::DAY_MS) % hunt_bot::DAY_MS;
    nat.day = (now + nat.offset) / hunt_bot::DAY_MS;
}

/// The play budget is also a window of the bot's own day: past its hours it is
/// spent whatever it played, and a benched account does not log in until the
/// next day (a not yet rolled day is judged by the shortest budget).
#[test]
fn a_bot_past_its_play_window_is_spent_and_a_benched_one_does_not_log_in() {
    hunt_bot::use_play_window();
    let hour = 3_600_000u64;
    let now = 40 * hunt_bot::DAY_MS + 5 * hour;
    let mut nat = hunt_bot::NatData {
        budget_ms: 16 * hour,
        played_ms: hour,
        ..Default::default()
    };
    set_day_elapsed(&mut nat, now, 10 * hour);
    assert_eq!(nat.elapsed_at(now), 10 * hour);
    assert!(!nat.spent_at(now));
    assert_eq!(nat.window_left_at(now), 6 * hour);
    // 16 h into its day the window is closed: spent with 15 h of play left.
    assert!(nat.spent_at(now + 6 * hour));
    assert!(nat.spent_at(now + 7 * hour));
    // Seconds short of a session the window is already shut.
    assert!(nat.spent_at(now + 6 * hour - 5 * 60_000));
    assert!(!nat.spent_at(now + 6 * hour - 20 * 60_000));
    // A day that changed is a new budget, not spent.
    assert!(!nat.spent_at(now + 15 * hour));
    // Benched accounts: the same, and an unrolled old day uses the shortest budget.
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: Some(&env.starters),
    };
    assert!(squad.make_natural_for_test(&env.config, &deps, now));
    let mut ident = squad.benched().last().unwrap().clone();
    let nat = ident.nat.as_mut().unwrap();
    nat.budget_ms = 16 * hour;
    nat.played_ms = hour;
    set_day_elapsed(nat, now, 10 * hour);
    assert!(Squad::rested_for_test(&ident, now));
    assert!(!Squad::rested_for_test(&ident, now + 6 * hour));
    assert!(!Squad::rested_for_test(&ident, now + 7 * hour));
    // Stored day is yesterday: today's budget is not rolled yet.
    let nat = ident.nat.as_mut().unwrap();
    nat.day -= 1;
    let today_start = now - 10 * hour;
    assert!(Squad::rested_for_test(&ident, today_start + 5 * 60_000));
    assert!(Squad::rested_for_test(&ident, today_start + 14 * hour));
    assert!(!Squad::rested_for_test(
        &ident,
        today_start + 15 * hour - 5 * 60_000
    ));
    assert!(!Squad::rested_for_test(&ident, today_start + 20 * hour));
}

/// A session never runs past the end of the bot's play window.
#[test]
fn a_natural_session_ends_with_the_play_window() {
    hunt_bot::use_play_window();
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let hour = 3_600_000u64;
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let deps = hunt_bot::Deps {
        catalog: env.lobby.combat.as_ref().unwrap(),
        creation: &env.creation,
        exp_percent: 100,
        coin_percent: 100,
        starters: Some(&env.starters),
    };
    assert!(squad.make_natural_for_test(&env.config, &deps, now));
    let name = squad.benched().last().unwrap().name.clone();
    // Two hours of the window are left (sessions are 3 to 6 hours).
    let window_end = now + 2 * hour;
    squad.bench_edit_for_test(|_, ident| {
        if ident.name == name {
            let nat = ident.nat.as_mut().unwrap();
            nat.budget_ms = 16 * hour;
            nat.played_ms = 0;
            set_day_elapsed(nat, now, 14 * hour);
            ident.next_login = 0;
        } else {
            ident.next_login = now + 30 * hunt_bot::DAY_MS;
        }
    });
    let mut found = None;
    for _ in 0..30 {
        run(&env, &mut squad, &mut now, 20);
        found = squad
            .natural_idents(&env.config)
            .into_iter()
            .find(|i| i.name == name && !squad.benched().iter().any(|b| b.name == name));
        if found.is_some() {
            break;
        }
    }
    let ident = found.expect("the account logged in");
    assert!(ident.session_end > 0);
    assert!(
        ident.session_end <= window_end,
        "{} {window_end}",
        ident.session_end
    );
}

/// A bot online with goods whose window closes (not its played hours) stops
/// and stands at a stall in Moradon until its own next day.
#[test]
fn a_bot_whose_play_window_closes_stands_as_a_merchant() {
    let Some(mut env) = natural_env(0, 6) else {
        return;
    };
    with_economy(&mut env);
    let spots = {
        let db = env.lobby.db.lock().unwrap();
        crate::merchant_bot::stall_spots(&db, 21)
    };
    env.config.stall_spots = spots;
    env.config.thresholds = vec![1_000_000; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    let ids = level_naturals(&env, &mut squad, &mut now, &[30; 6]);
    let item = pricey_item(&env);
    let started = now;
    for &id in &ids {
        let nation = squad.nation_of_for_test(id);
        squad.set_place_for_test(id, nation, 30);
        let nat = squad.nat_mut(id);
        nat.bag = bag_without_supplies(&env);
        nat.bag[0] = item;
        nat.coins = 0;
        nat.equip = Default::default();
        nat.budget_ms = 16 * 3_600_000;
        nat.played_ms = 3_600_000;
        // 17.5 h into its own day: past any budget, with hours of play left.
        set_day_elapsed(nat, now, 17 * 3_600_000 + 1_800_000);
    }
    hunt_bot::use_play_window();
    for _ in 0..8 {
        run(&env, &mut squad, &mut now, 4_000);
    }
    let day = hunt_bot::DAY_MS;
    let mut standing = 0;
    for &id in &ids {
        if squad.probe().iter().find(|p| p.id == id).map(|p| p.plan) != Some("stall") {
            continue;
        }
        standing += 1;
        let nat = squad.natural_data(id);
        let own = ((started + nat.offset) / day + 1) * day - nat.offset;
        let until = nat.stall.as_ref().expect("a stall").until;
        assert!(
            (own..=own + hunt_bot::NEXT_DAY_JITTER_MINUTES * 60_000).contains(&until),
            "{until} {own}"
        );
    }
    assert!(standing >= 1, "some bot stands at a stall");
}

#[test]
fn a_high_bot_without_a_spot_of_its_own_leaves_moradon_for_its_homeland() {
    // Owner report: bots of level 60 and more stayed among Moradon's beginners
    // after breaking their fragments there.
    let Some((env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    let nation = squad
        .probe()
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.nation)
        .unwrap();
    squad.set_place_for_test(id, 21, 65);
    // Eslant has no spot for a bot alone: on to the homeland, at once.
    assert_eq!(
        squad.way_home_for_test(&env.config, id, 10 + nation, now),
        (Some(nation), 21, Some(nation))
    );
    // Below the homeland's entry level it stays.
    squad.set_place_for_test(id, 21, 20);
    let (belongs, zone, on) = squad.way_home_for_test(&env.config, id, 10 + nation, now);
    assert_ne!(belongs, Some(nation));
    assert_eq!((zone, on), (21, None));
}

#[test]
fn a_bot_leaving_moradon_walks_to_its_nation_gate_and_pays_the_fee() {
    // Owner report: bots ran out of Moradon and vanished; a zone change from
    // Moradon goes through the bot's own nation gate to its castle.
    let Some((mut env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    let spot = gate_spot();
    let nation = squad
        .probe()
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.nation)
        .unwrap();
    let other = 3 - nation;
    env.config
        .add_zone_gate_for_test((21, spot.0 + 25.0, spot.1, nation, nation, 5000));
    env.config
        .add_zone_gate_for_test((21, spot.0 - 25.0, spot.1, other, other, 5000));
    squad.set_coins_for_test(id, 100_000);
    let (_, walking) = squad.zone_exit_for_test(&env.config, id, spot, now);
    assert!(walking, "it walks to the gate");
    let (goal, _) = squad.walk_goal_for_test(id);
    let goal = goal.expect("a walk");
    assert!(
        (goal.0 - (spot.0 + 25.0)).abs() < 13.0,
        "its own nation's gate: {goal:?}"
    );
    // Arrived at the gate: the fee is paid with the zone change.
    squad.zone_exit_for_test(&env.config, id, goal, now);
    squad.finish_transfer_for_test(&env.config, id, now);
    assert_eq!(squad.walk_goal_for_test(id).1, 95_000);
    // Without the whole fee it still takes its gate and pays what it has.
    let Some((mut env, mut squad, now, id)) = supply_env(&[10.0]) else {
        return;
    };
    env.config
        .add_zone_gate_for_test((21, spot.0 + 25.0, spot.1, nation, nation, 5000));
    squad.set_coins_for_test(id, 100);
    squad.zone_exit_for_test(&env.config, id, spot, now);
    let goal = squad
        .walk_goal_for_test(id)
        .0
        .expect("a poor bot walks too");
    assert!(
        (goal.0 - (spot.0 + 25.0)).hypot(goal.1 - spot.1) <= 13.0,
        "to its gate: {goal:?}"
    );
}

#[test]
fn a_party_mage_at_the_spot_summons_a_member_still_walking_there() {
    let Some(mut env) = natural_env(0, 2) else {
        return;
    };
    let Some(spells) = skills::Catalog::load(&reko_common::game_dir()).ok() else {
        return;
    };
    env.lobby.skills = Some(spells);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 2);
    let ids = squad.natural_ids();
    squad.make_party_for_test(&env.config, &ids, now);
    if squad.party_ids().is_empty() {
        return;
    }
    let (summoned, apart) =
        squad.party_summon_for_test(&env.config, &env.lobby, ids[0], ids[1], now);
    assert!(summoned, "the mage summons it");
    assert!(apart < 20.0, "next to the mage: {apart} m");
    // Not twice within the minute.
    let (again, _) =
        squad.party_summon_for_test(&env.config, &env.lobby, ids[0], ids[1], now + 1000);
    assert!(!again);
}

/// A non-stackable item the character cannot wear now or soon, whose NPC
/// payout is in `[low, high)` and (with an economy) whose market value is
/// under `high`.
fn junk_item(
    env: &Env,
    nat: &hunt_bot::NatData,
    character: &crate::characters::Character,
    levels: &[u8],
    low: u64,
    high: u64,
) -> Option<u32> {
    let catalog = env.lobby.combat.as_ref().unwrap();
    let mut ids: Vec<u32> = catalog.item_ids().collect();
    ids.sort_unstable();
    ids.into_iter().find(|&id| {
        let pay = hunt_bot::NatData::payout_for_test(catalog, id, 1);
        (low..high).contains(&pay)
            && hunt_bot::NatData::unstackable_for_test(catalog, id)
            && levels
                .iter()
                .all(|&l| !nat.would_wear(catalog, character, l.saturating_add(10), id))
            && catalog.level_bound(id).is_none_or(|(lo, _)| lo > 80)
    })
}

#[test]
fn natural_bots_bin_cheap_unstackable_loot_by_level() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let catalog = env.lobby.combat.as_ref().unwrap();
    let (nat, character) = stack_nat(catalog, SCROLL, 0, 0);
    let litter =
        |level: u8, id: u32| nat.litter_for_test(&env.config, catalog, &character, level, id);
    // Bands: 1,000 below level 25, 5,000 from 25, 10,000 from 60.
    let cheap = junk_item(&env, &nat, &character, &[1, 70], 1, 1_000).expect("a cheap item");
    assert!(litter(1, cheap) && litter(30, cheap) && litter(60, cheap));
    let mid = junk_item(&env, &nat, &character, &[1, 70], 2_000, 4_000).expect("a 3k item");
    assert!(!litter(20, mid), "kept below level 25");
    assert!(litter(30, mid), "binned from level 25");
    let high = junk_item(&env, &nat, &character, &[1, 70], 6_000, 9_000).expect("a 7k item");
    assert!(!litter(40, high), "kept below level 60");
    assert!(litter(60, high), "binned from level 60");
    // A stackable item is never binned, nor an unknown one or a quest item.
    let stack = stack_item(catalog);
    assert!(!litter(30, stack) && !litter(30, 1));
    let (mut quest, _) = stack_nat(catalog, SCROLL, 0, 0);
    quest.keep = vec![(cheap, 1)];
    assert!(!quest.litter_for_test(&env.config, catalog, &character, 30, cheap));
    // One the character wears is picked up whatever it is worth.
    let mut ids: Vec<u32> = catalog.item_ids().collect();
    ids.sort_unstable();
    let wearable = ids
        .into_iter()
        .find(|&id| {
            hunt_bot::NatData::unstackable_for_test(catalog, id)
                && hunt_bot::NatData::payout_for_test(catalog, id, 1) < 1_000
                && nat.would_wear(catalog, &character, 30, id)
        })
        .expect("a cheap wearable");
    assert!(!litter(30, wearable));
    // Without a market only the NPC payout counts: a cheap unique is binned.
    // (Owner rule: a unique is never thrown away, it goes on a stall.)
    assert!(!litter(30, 190250255));
}

#[test]
fn a_merchant_pool_price_keeps_a_cheap_to_npc_item_but_a_generic_price_does_not() {
    let Some(mut env) = natural_env(0, 1) else {
        return;
    };
    with_economy(&mut env);
    let catalog = env.lobby.combat.as_ref().unwrap();
    let (nat, character) = stack_nat(catalog, SCROLL, 0, 0);
    let litter =
        |level: u8, id: u32| nat.litter_for_test(&env.config, catalog, &character, level, id);
    // Not in a pool: the market price comes from the NPC buy price (about
    // six times the payout) and is no signal, so a 3k item is binned.
    let mid = junk_item(&env, &nat, &character, &[1, 70], 2_000, 4_000)
        .expect("an item the NPC pays 2-4k for");
    assert!(
        env.config
            .economy_value(catalog, mid)
            .is_some_and(|v| v >= 5_000)
    );
    assert!(litter(30, mid) && !litter(20, mid));
    // Gear the market lists (normal and high-plus) is a market signal too:
    // one an NPC pays under 10,000 for, which the bot cannot wear, is kept.
    let (normal, plus) = env.config.market_gear_for_test();
    for (name, list) in [("equipment", normal), ("high_plus", plus)] {
        let kept = list.iter().copied().find(|&id| {
            hunt_bot::NatData::unstackable_for_test(catalog, id)
                && (name == "high_plus"
                    || hunt_bot::NatData::payout_for_test(catalog, id, 1) < 10_000)
                && !nat.would_wear(catalog, &character, 70, id)
                && catalog.level_bound(id).is_none_or(|(lo, _)| lo > 80)
        });
        let id = kept.unwrap_or_else(|| panic!("a cheap-to-NPC {name} item"));
        assert!(!litter(60, id), "{name} item {id} stays in the bag");
    }
    // In the unique pool (price bands in the millions): kept at every level
    // although an NPC pays under 1,000.
    for id in [330310014u32, 160450255, 190250255, 310310005] {
        assert!(hunt_bot::NatData::payout_for_test(catalog, id, 1) < 1_000);
        assert!(hunt_bot::NatData::unstackable_for_test(catalog, id));
        assert!(
            !litter(30, id) && !litter(70, id),
            "unique {id} stays in the bag"
        );
    }
}

#[test]
fn loot_is_shared_in_turn_in_a_bot_party() {
    const FRAGMENT: u32 = 389_160_000;
    let Some((env, mut squad, ids)) = trip_party(5, 5) else {
        return;
    };
    let deps = natural_deps(&env);
    let at = squad.probe().into_iter().find(|p| p.id == ids[0]).unwrap();
    for &id in &ids {
        squad.nat_mut(id).bag = [crate::starter::Item::default(); 28];
        squad.teleport(
            usize::from(id - HUNTER_FIRST),
            at_metres(at.x),
            at_metres(at.z),
        );
    }
    let held =
        |squad: &Squad| -> Vec<u32> { ids.iter().map(|&id| have(squad, id, FRAGMENT)).collect() };
    let win = |squad: &mut Squad, taken: bool| {
        squad.deliver(
            &env.config,
            &deps,
            vec![crate::monsters::NaturalLoot {
                taken,
                bot: ids[0],
                items: vec![(FRAGMENT, 1), (crate::loot::GOLD, 500)],
            }],
        );
    };
    // One bot wins every kill, all get the same.
    for _ in 0..10 {
        win(&mut squad, false);
    }
    assert_eq!(held(&squad), vec![2; 5]);
    // What a bot took in a player's party stays with it.
    win(&mut squad, true);
    win(&mut squad, true);
    assert_eq!(held(&squad), vec![4, 2, 2, 2, 2]);
    // Who is far away gets none.
    squad.teleport(
        usize::from(ids[1] - HUNTER_FIRST),
        at_metres(at.x + 80.0),
        at_metres(at.z),
    );
    for _ in 0..3 {
        win(&mut squad, false);
    }
    assert_eq!(held(&squad), vec![4, 2, 3, 3, 3]);
    // Any other item goes round: to each once before the first gets another.
    squad.teleport(
        usize::from(ids[1] - HUNTER_FIRST),
        at_metres(at.x),
        at_metres(at.z),
    );
    let stack = stack_item(env.lobby.combat.as_ref().unwrap());
    for turn in 1..=2 {
        for _ in 0..5 {
            squad.deliver(
                &env.config,
                &deps,
                vec![crate::monsters::NaturalLoot {
                    taken: false,
                    bot: ids[0],
                    items: vec![(stack, 1)],
                }],
            );
        }
        for &id in &ids {
            assert_eq!(have(&squad, id, stack), turn, "round {turn}");
        }
    }
}

#[test]
fn natural_loot_that_is_binned_takes_no_slot_and_no_refit() {
    let Some(env) = natural_env(0, 1) else {
        return;
    };
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, 1);
    let id = squad.natural_ids()[0];
    let catalog = env.lobby.combat.as_ref().unwrap();
    let deps = natural_deps(&env);
    let (probe, character) = stack_nat(catalog, SCROLL, 0, 0);
    let cheap = junk_item(&env, &probe, &character, &[1, 70], 1, 1_000).expect("a cheap item");
    let stack = stack_item(catalog);
    let used = |squad: &hunt_bot::Squad| {
        squad
            .natural_data(id)
            .bag
            .iter()
            .filter(|i| i.id != 0)
            .count()
    };
    let before = used(&squad);
    squad.deliver(
        &env.config,
        &deps,
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: id,
            items: vec![(cheap, 1), (crate::loot::GOLD, 40)],
        }],
    );
    assert_eq!(used(&squad), before, "the cheap item is thrown away");
    assert!(squad.natural_data(id).bag.iter().all(|i| i.id != cheap));
    squad.deliver(
        &env.config,
        &deps,
        vec![crate::monsters::NaturalLoot {
            taken: false,
            bot: id,
            items: vec![(stack, 3)],
        }],
    );
    assert!(
        squad.natural_data(id).bag.iter().any(|i| i.id == stack),
        "a stackable one is bagged"
    );
}

// ---- A real player's claim on a spot (`hunt_claims.rs`) ---------------------

/// Whether the original assets the fixtures need are there: the only reason
/// a claim test may skip.
fn claim_assets() -> bool {
    fixture_act(1).is_some()
        && world_service_tests::setup().is_some()
        && CreationRules::load(&reko_common::game_dir()).is_ok()
}

/// The fixture, its squad, the bots, the time and the monsters.
type ClaimEnv = (Env, Squad, Vec<u16>, u64, Vec<u16>);

/// Two natural spots 150 m apart ("Claimed" holds the test monsters), `bots`
/// level 30 warriors standing at the first and four monsters that last
/// (`None`: no original assets).
fn claim_env(bots: usize) -> Option<ClaimEnv> {
    if !claim_assets() {
        return None;
    }
    let mut env = spots_env_with(&["Claimed", "Other"], bots).expect("the fixture world");
    env.config.areas[1].x += 150.0;
    env.config.thresholds = vec![u64::MAX / 4; 100];
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    log_natural_in(&env, &mut squad, &mut now, bots);
    for party in squad.party_ids() {
        squad.expire_party(party);
    }
    run(&env, &mut squad, &mut now, 2);
    let mobs = crowd(&env, 4, 1_000_000);
    let proto = env.config.areas[0].protos[0];
    let pool = || vec![mob(proto, 10)];
    squad.natural_profiles(std::collections::HashMap::from([(0, pool()), (1, pool())]));
    let ids = squad.natural_ids();
    for &id in &ids {
        squad.make_for_test(id, 1, 30);
        squad.natural_strength(id, 3000, 1500, 30_000);
        squad.set_area_for_test(id, 0);
        squad.natural_settle(&[id], &[proto], 0);
        squad.settle_at_for_test(&env.config, id, 0, now);
    }
    Some((env, squad, ids, now, mobs))
}

/// The test player hits each of the monsters once.
fn grind(env: &Env, mobs: &[u16]) {
    grind_as(env, &env.session.character.name, mobs);
}

fn grind_as(env: &Env, name: &str, mobs: &[u16]) {
    for &id in mobs {
        let position = env.world.inner.lock().unwrap().mobs[&id].position;
        env.world
            .hit_owned(id, player_attack(position), Some(name), || Ok(()))
            .expect("the player's hit lands");
    }
}

fn claim_run(env: &Env, squad: &mut Squad, now: &mut u64, ticks: u32) {
    for _ in 0..ticks {
        *now += 500;
        env.world.tick(*now);
        env.step(squad, *now);
        human_tick(env, squad, *now);
    }
}

/// The bots that said they give the spot up.
fn farewells(rx: &mut tokio::sync::broadcast::Receiver<crate::chat::Message>) -> Vec<u16> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|m| chat_text(&m.packet) == "spot is yours")
        .map(|m| u16::from_le_bytes([m.packet[3], m.packet[4]]))
        .collect()
}

fn areas_of(squad: &Squad, ids: &[u16]) -> Vec<usize> {
    ids.iter().map(|&id| squad.area_of(id)).collect()
}

#[test]
fn a_grinding_player_clears_a_solo_bot_and_a_party_off_the_spot() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(3) else {
        return;
    };
    let (solo, party) = (ids[0], [ids[1], ids[2]]);
    // Apart in level: the solo bot never joins them.
    squad.make_for_test(solo, 1, 45);
    squad.natural_party(&party, u64::MAX);
    let mut rx = env.lobby.chat.subscribe();
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.claimed_for_test(), vec![0]);
    // The grace: nobody is gone at once.
    assert_eq!(areas_of(&squad, &ids), vec![0, 0, 0]);
    claim_run(&env, &mut squad, &mut now, 140);
    assert_eq!(areas_of(&squad, &ids), vec![1, 1, 1]);
    let mut together = squad.party_members_for_test(party[0]);
    together.sort_unstable();
    assert_eq!(together, party, "the party stays together");
    let said = farewells(&mut rx);
    assert_eq!(said.len(), 2, "one line a group: {said:?}");
    assert!(said.contains(&solo) && said.iter().any(|b| party.contains(b)));
}

#[test]
fn passing_through_or_one_kill_claims_no_spot() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(1) else {
        return;
    };
    // The same two monsters again and again, then a third much later.
    for _ in 0..3 {
        grind(&env, &mobs[..2]);
        claim_run(&env, &mut squad, &mut now, 2);
    }
    claim_run(&env, &mut squad, &mut now, 130);
    grind(&env, &mobs[2..3]);
    claim_run(&env, &mut squad, &mut now, 60);
    assert!(squad.claimed_for_test().is_empty());
    assert_eq!(areas_of(&squad, &ids), vec![0]);
}

#[test]
fn the_players_own_bot_party_stays_while_a_quest_party_leaves() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(4) else {
        return;
    };
    let (own, other) = (&ids[..2], &ids[2..]);
    squad.natural_party(own, u64::MAX);
    squad.natural_party(other, u64::MAX);
    for &id in other {
        squad.set_quest_for_test(id, 9802, &[env.config.areas[0].protos[0]], true);
    }
    let pid = squad.party_of_for_test(own[0]).expect("a party");
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    claim_run(&env, &mut squad, &mut now, 2);
    assert_eq!(squad.held_for_test(), vec![pid]);
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 140);
    assert_eq!(squad.claimed_for_test(), vec![0]);
    assert_eq!(
        areas_of(&squad, own),
        vec![0, 0],
        "the player's party stays"
    );
    assert_eq!(areas_of(&squad, other), vec![1, 1]);
}

#[test]
fn no_bot_picks_a_claimed_spot_until_the_claim_runs_out() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(1) else {
        return;
    };
    let id = ids[0];
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 140);
    for _ in 0..40 {
        assert_eq!(
            squad.natural_spot(&env.config, id, 21).map(|s| s.0),
            Some(1)
        );
        assert_eq!(
            squad.natural_fallback(&env.config, &[id], 21, &[0, 99]),
            Some(1)
        );
        assert_eq!(
            squad.pick_area_for_test(&env.config, 21, 1, 30, true),
            Some(1)
        );
    }
    // A rest does not lose it; three minutes after the last hit it is over.
    assert_eq!(squad.claimed_for_test(), vec![0]);
    claim_run(&env, &mut squad, &mut now, 240);
    assert!(squad.claimed_for_test().is_empty());
    let mut seen = [false; 2];
    for _ in 0..60 {
        seen[squad.natural_spot(&env.config, id, 21).expect("a spot").0] = true;
    }
    assert!(seen[0], "open again");
}

#[test]
fn a_claim_ends_soon_after_the_player_left_the_zone() {
    let Some((mut env, mut squad, _, mut now, mobs)) = claim_env(1) else {
        return;
    };
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 2);
    look_away(&mut env);
    claim_run(&env, &mut squad, &mut now, 100);
    assert_eq!(squad.claimed_for_test(), vec![0], "a relog is waited for");
    claim_run(&env, &mut squad, &mut now, 30);
    assert!(squad.claimed_for_test().is_empty());
}

#[test]
fn asking_for_a_party_during_the_grace_keeps_the_inviting_party_until_answered() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(2) else {
        return;
    };
    squad.natural_party(&ids, u64::MAX);
    env.lobby
        .social
        .lock()
        .unwrap()
        .players
        .get_mut(&env.player)
        .unwrap()
        .s
        .progress
        .level = 30;
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 1);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    claim_run(&env, &mut squad, &mut now, 1);
    assert!(
        env.lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .invited(env.player)
    );
    claim_run(&env, &mut squad, &mut now, 90);
    assert_eq!(areas_of(&squad, &ids), vec![0, 0], "waits for the answer");
    crate::party::process(
        &mut env.lobby.social.lock().unwrap(),
        env.player,
        &[0x2f, 2, 0],
    );
    claim_run(&env, &mut squad, &mut now, 140);
    assert_eq!(areas_of(&squad, &ids), vec![1, 1], "declined: they leave");
}

#[test]
fn with_no_other_spot_the_bots_wait_in_town_without_flip_flopping() {
    let Some((mut env, mut squad, ids, mut now, mobs)) = claim_env(1) else {
        return;
    };
    env.config.areas.truncate(1);
    let id = ids[0];
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 140);
    let (mut changes, mut last) = (0, "");
    for tick in 0..600 {
        if tick % 100 == 0 {
            grind(&env, &mobs[..3]);
        }
        claim_run(&env, &mut squad, &mut now, 1);
        let p = squad.probe().into_iter().find(|p| p.id == id).unwrap();
        assert_ne!(p.state, "fight", "not at the claimed spot's monsters");
        if p.plan != last {
            changes += 1;
            last = p.plan;
        }
    }
    assert_eq!(squad.claimed_for_test(), vec![0]);
    // Five minutes, at most a look a minute.
    assert!(changes <= 12, "{changes} plan changes");
}

/// The seeded test spot and a second one 150 m east of it.
fn two_seeded_spots(env: &mut Env) {
    env.config.areas.retain(|a| !a.natural);
    let mut other = env.config.areas[0].clone();
    other.name = "Elsewhere".to_owned();
    other.x += 150.0;
    other.hunters = [1, 0];
    env.config.areas.push(other);
}

#[test]
fn seeded_hunters_leave_a_claimed_spot_too() {
    if !claim_assets() {
        return;
    }
    let mut env = small(1, |_| {}).expect("the fixture world");
    two_seeded_spots(&mut env);
    let mut squad = env.spawn();
    squad.wake();
    let mut now = skills::now_ms();
    run(&env, &mut squad, &mut now, 4);
    let ids: Vec<u16> = squad.probe().iter().map(|p| p.id).collect();
    assert!(!ids.is_empty());
    for &id in &ids {
        squad.settle_at_for_test(&env.config, id, 0, now);
    }
    let mobs = crowd(&env, 4, 1_000_000);
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 140);
    assert!(areas_of(&squad, &ids).iter().all(|&a| a == 1));
}

#[test]
fn a_party_keeping_a_slot_for_a_player_stays_until_the_slot_is_given_up() {
    if !claim_assets() {
        return;
    }
    let mut env = natural_env(8, 0).expect("the fixture world");
    two_seeded_spots(&mut env);
    let (mut squad, mut now, pid, ids) = bot_party(&env, 8);
    let out = full_party_with_a_warrior(&env, &mut squad, &ids, 1);
    for &id in &ids {
        squad.settle_at_for_test(&env.config, id, 0, now);
    }
    // The second spot's hunter stands there, out of the player's hearing.
    for p in squad.probe() {
        if !ids.contains(&p.id) {
            squad.settle_at_for_test(&env.config, p.id, 1, now);
        }
    }
    let mobs = crowd(&env, 4, 1_000_000);
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 1);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .ask(env.player, 1, b"add pls");
    claim_run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.rooms_for_test(), vec![(pid, out)]);
    claim_run(&env, &mut squad, &mut now, 40);
    assert_eq!(squad.area_of(ids[0]), 0, "the slot is still kept");
    // The reservation runs out unanswered; then the party goes.
    now += 30_000;
    claim_run(&env, &mut squad, &mut now, 140);
    assert!(squad.rooms_for_test().is_empty());
    assert_eq!(squad.area_of(ids[0]), 1);
}

/// Kills the monster with the player's hit and brings it back: the same id, a
/// new life.
fn kill_and_respawn(env: &Env, id: u16) {
    env.world
        .inner
        .lock()
        .unwrap()
        .mobs
        .get_mut(&id)
        .unwrap()
        .hp = 1;
    grind(env, &[id]);
    let mut inner = env.world.inner.lock().unwrap();
    let mob = inner.mobs.get_mut(&id).unwrap();
    assert_eq!(mob.hp, 0, "killed");
    mob.hp = 1_000_000;
    mob.respawn = 0;
}

#[test]
fn a_contested_three_monster_spot_is_claimed_and_a_respawn_is_a_new_monster() {
    let Some((env, mut squad, _, mut now, mobs)) = claim_env(2) else {
        return;
    };
    env.world.inner.lock().unwrap().mobs.remove(&mobs[3]);
    // The same monster three lives over: each respawn counts.
    kill_and_respawn(&env, mobs[0]);
    claim_run(&env, &mut squad, &mut now, 2);
    kill_and_respawn(&env, mobs[0]);
    claim_run(&env, &mut squad, &mut now, 2);
    assert!(squad.claimed_for_test().is_empty(), "two quick lives");
    grind(&env, &mobs[..1]);
    claim_run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.claimed_for_test(), vec![0]);
}

#[test]
fn two_lives_over_twenty_seconds_claim_but_one_long_fight_does_not() {
    let Some((env, mut squad, _, mut now, mobs)) = claim_env(1) else {
        return;
    };
    for _ in 0..12 {
        grind(&env, &mobs[..1]);
        claim_run(&env, &mut squad, &mut now, 10);
    }
    assert!(squad.claimed_for_test().is_empty(), "one monster");
    grind(&env, &mobs[1..2]);
    claim_run(&env, &mut squad, &mut now, 1);
    assert_eq!(squad.claimed_for_test(), vec![0]);
}

/// Two bot parties of two at the claimed spot, the first with the test player.
fn healer_setup(squad: &mut Squad, ids: &[u16]) -> u32 {
    squad.natural_party(&ids[..2], u64::MAX);
    squad.natural_party(&ids[2..], u64::MAX);
    squad.party_of_for_test(ids[0]).expect("a party")
}

/// `claim_run` with monsters that die fast and come straight back.
fn claim_run_respawning(env: &Env, squad: &mut Squad, now: &mut u64, ticks: u32, mobs: &[u16]) {
    for _ in 0..ticks {
        for id in mobs {
            let mut inner = env.world.inner.lock().unwrap();
            let mob = inner.mobs.get_mut(id).unwrap();
            if mob.hp == 0 || mob.hp > 3_000 {
                mob.hp = 3_000;
                mob.respawn = 0;
            }
        }
        claim_run(env, squad, now, 1);
    }
}

#[test]
fn a_player_who_only_heals_in_a_bot_party_claims_and_the_other_party_leaves() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(4) else {
        return;
    };
    let pid = healer_setup(&mut squad, &ids);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    // The player never hits: the party's bots do.
    claim_run_respawning(&env, &mut squad, &mut now, 200, &mobs);
    assert_eq!(squad.claimed_for_test(), vec![0]);
    assert_eq!(areas_of(&squad, &ids), vec![0, 0, 1, 1]);
}

#[test]
fn an_idle_player_claims_no_spot_through_the_bots_of_the_party() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(4) else {
        return;
    };
    let pid = healer_setup(&mut squad, &ids);
    env.lobby
        .social
        .lock()
        .unwrap()
        .bot_link
        .join_for_test(env.player, pid);
    // The player's stillness is followed from the first tick on.
    claim_run(&env, &mut squad, &mut now, 1);
    now += 2 * 60_000; // `CLAIM_IDLE_MS`
    claim_run_respawning(&env, &mut squad, &mut now, 200, &mobs);
    assert_eq!(squad.held_for_test(), vec![pid], "still in the party");
    assert!(squad.claimed_for_test().is_empty());
}

#[test]
fn bots_without_a_real_player_never_claim_a_spot() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(4) else {
        return;
    };
    healer_setup(&mut squad, &ids);
    let xp = |squad: &Squad| ids.iter().map(|&id| squad.xp_of(id)).sum::<u64>();
    let before = xp(&squad);
    claim_run_respawning(&env, &mut squad, &mut now, 200, &mobs);
    assert!(xp(&squad) > before, "they killed monsters");
    assert!(squad.claimed_for_test().is_empty());
}

#[test]
fn the_farewell_is_said_at_the_spot_though_the_bot_takes_the_town_command() {
    let Some((mut env, mut squad, ids, mut now, mobs)) = claim_env(1) else {
        return;
    };
    // The only spot, 100 m from the town start.
    env.config.areas.truncate(1);
    env.config.areas[0].x += 100.0;
    let spot = env.config.areas[0].clone();
    for &id in &mobs {
        env.world
            .inner
            .lock()
            .unwrap()
            .mobs
            .get_mut(&id)
            .unwrap()
            .position
            .x += 1_000;
    }
    env.move_player(Position {
        x: POST.x + 1_030,
        ..POST
    });
    squad.settle_at_for_test(&env.config, ids[0], 0, now);
    let mut rx = env.lobby.chat.subscribe();
    grind(&env, &mobs[..3]);
    let message = (0..140)
        .find_map(|_| {
            claim_run(&env, &mut squad, &mut now, 1);
            std::iter::from_fn(|| rx.try_recv().ok())
                .find(|m| chat_text(&m.packet) == "spot is yours")
        })
        .expect("the bot says it");
    let off = |x: f32, z: f32| (x - spot.x).hypot(z - spot.z);
    assert!(
        off(
            f32::from(message.position.x) / 10.0,
            f32::from(message.position.z) / 10.0
        ) <= spot.radius + 8.0,
        "heard at the spot: {:?}",
        message.position
    );
    let bot = squad.probe().into_iter().find(|p| p.id == ids[0]).unwrap();
    assert!(off(bot.x, bot.z) > 50.0, "it has taken the town command");
}

#[test]
fn a_damage_over_time_tick_extends_a_claim() {
    let Some((env, mut squad, _, mut now, mobs)) = claim_env(1) else {
        return;
    };
    grind(&env, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 300);
    assert_eq!(squad.claimed_for_test(), vec![0]);
    // A spell without initial damage.
    let position = env.world.inner.lock().unwrap().mobs[&mobs[0]].position;
    let spell = Attack {
        extra: 0,
        magic: Some(crate::monsters::MagicDamage {
            element: 1,
            first: 0,
            over_time: 40,
            duration: 20,
            charisma: 0,
            bonus: 0,
            raw_over_time: true,
            raw_first: true,
        }),
        ..player_attack(position)
    };
    let hit = env
        .world
        .hit_owned(mobs[0], spell, Some(&env.session.character.name), || Ok(()))
        .expect("cast");
    assert_eq!(hit.damage, 0);
    // Past three minutes after the last direct hit.
    claim_run(&env, &mut squad, &mut now, 100);
    assert_eq!(squad.claimed_for_test(), vec![0]);
}

#[test]
fn two_rival_players_both_hold_a_spot_and_neither_bot_party_is_moved() {
    let Some((env, mut squad, ids, mut now, mobs)) = claim_env(4) else {
        return;
    };
    let pid = healer_setup(&mut squad, &ids);
    let rivals = squad.party_of_for_test(ids[2]).expect("a party");
    let mut rival = env.session.clone();
    rival.player_id += 100;
    rival.character.name = "RivalTest".to_owned();
    {
        let mut hub = env.lobby.social.lock().unwrap();
        hub.synchronize("rival", &rival);
        hub.bot_link.join_for_test(env.player, pid);
        hub.bot_link.join_for_test(rival.player_id, rivals);
    }
    claim_run(&env, &mut squad, &mut now, 2);
    grind(&env, &mobs[..3]);
    grind_as(&env, &rival.character.name, &mobs[..3]);
    claim_run(&env, &mut squad, &mut now, 160);
    assert_eq!(squad.claimed_for_test(), vec![0]);
    let holders = squad.claim_holders_for_test(0);
    assert_eq!(
        holders,
        vec![
            "rivaltest".to_owned(),
            env.session.character.name.to_ascii_lowercase()
        ]
    );
    assert_eq!(areas_of(&squad, &ids), vec![0, 0, 0, 0]);
}

/// How long the fifteen-second save of thousands of bots holds the database.
#[test]
#[ignore = "timing probe on a save copy: run with --ignored --nocapture"]
fn timing_probe_of_the_natural_save() {
    let Ok(path) = std::env::var("SIM_DB") else {
        return;
    };
    let game = reko_common::game_dir();
    let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    for (name, value) in [
        ("synchronous", "SIM_SYNCHRONOUS"),
        ("cache_size", "SIM_CACHE"),
    ] {
        if let Ok(v) = std::env::var(value) {
            db.pragma_update(None, name, v).unwrap();
        }
    }
    let creation = CreationRules::load(&game).unwrap();
    let mut catalog = crate::combat::Catalog::load(&game, rules).unwrap();
    catalog.load_level_bounds(&db).unwrap();
    catalog.load_item_economy(&db).unwrap();
    let spells = skills::Catalog::load(&game).unwrap();
    let config = Config::load(&db, &catalog, &creation, &spells)
        .unwrap()
        .unwrap();
    let mut rows = hunt_bot::load_for_test(&db, &config, &creation);
    rows.sort_by_key(|r| std::cmp::Reverse(r.level));
    rows.truncate(3500);
    let mut took = Vec::new();
    for round in 0..12u32 {
        for (n, row) in rows.iter_mut().enumerate() {
            row.xp += 1;
            let nat = row.nat.as_mut().unwrap();
            // A third fights: a stack of its bag and a quest counter change.
            let busy = n % 3 == 0 && std::env::var("SIM_CALM").is_err();
            nat.items_dirty = busy;
            nat.quests_dirty = busy;
            nat.inn_dirty = false;
            if busy {
                nat.coins += 1;
                if let Some(it) = nat.bag.iter_mut().find(|it| it.id != 0) {
                    it.durability = it.durability.wrapping_add(1);
                }
                if let Some(q) = nat.quests.last_mut() {
                    q.counts[0] = (round % 7) as _;
                }
            }
        }
        let started = std::time::Instant::now();
        hunt_bot::save_for_test(&db, &rows).unwrap();
        took.push(started.elapsed().as_millis());
    }
    println!("SAVE ms {took:?}");
}

#[test]
fn bots_at_the_cap_go_out_between_the_outings_and_come_home_for_the_war() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(14, 14) else {
        return;
    };
    let out = |squad: &Squad| -> Vec<usize> {
        (0..ids.len())
            .filter(|&n| squad.war_place_for_test(&env.config, ids[n]).0 == 71)
            .collect()
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.field_job_for_test(id, if n < 2 { 4 } else { 1 });
        squad.field_raise_for_test(id, if n < 10 { 80 } else { 62 });
    }
    squad.fields_soon_for_test(71, now);
    // The outing of all is not due for long.
    squad.field_gap_for_test(71, now + 40 * 60_000);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    assert_eq!(out(&squad), (0..10).collect::<Vec<_>>());
    let ends = squad.field_after_for_test(ids[0]).3;
    let signup = crate::events::BdwGate {
        signup: true,
        ..Default::default()
    };
    env.lobby.social.lock().unwrap().events.gates.bdw = Some(signup);
    squad.field_tick(&env.world, &env.config, &env.lobby, now + 90_000);
    assert_eq!(out(&squad), Vec::<usize>::new());
    assert_eq!(
        squad.field_after_for_test(ids[0]).3,
        ends,
        "it goes on playing"
    );
}

#[test]
fn a_bot_at_the_cap_joins_the_party_of_a_lower_clan_mate_now_and_then() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(6, 6) else {
        return;
    };
    let ids = &ids[..4];
    for (n, &id) in ids.iter().enumerate() {
        squad.field_level_for_test(id, 1, if n == 3 { 80 } else { 62 }, now);
        squad.field_job_for_test(id, 1);
        squad.clan_for_test(id, if n == 1 || n == 3 { 7 } else { 0 });
    }
    squad.force_party(&ids[..3]);
    let party = squad.party_of_for_test(ids[0]).expect("a party");
    let helper = Squad::slot_for_test(ids[3]);
    assert!(squad.clan_party_for_test(helper, party));
    // Not with a member it may not party with, nor without its clan.
    squad.field_raise_for_test(ids[0], 50);
    assert!(!squad.clan_party_for_test(helper, party));
    squad.field_raise_for_test(ids[0], 62);
    squad.clan_for_test(ids[1], 8);
    assert!(!squad.clan_party_for_test(helper, party));
    squad.clan_for_test(ids[1], 7);
    // In about every fourth hour it looks for one.
    let hours = (0..400u64)
        .filter(|h| squad.helps_clan_for_test(helper, now + h * 3_600_000))
        .count();
    assert!((60..=140).contains(&hours), "{hours} of 400");
    let _ = env;
}

#[test]
fn bots_at_the_cap_choose_the_spots_with_the_best_loot() {
    let Some((_env, mut squad, ids, _)) = ronark_env_of(2, 2) else {
        return;
    };
    squad.set_riches_for_test([(1, 100), (2, 60), (3, 20)].into());
    assert_eq!(squad.rich_for_test(ids[0], &[1, 2, 3]), [1, 2, 3]);
    squad.field_raise_for_test(ids[0], 80);
    assert_eq!(squad.rich_for_test(ids[0], &[1, 2, 3]), [1, 2]);
    assert_eq!(squad.rich_for_test(ids[0], &[3, 4]), [3]);
    assert_eq!(
        squad.rich_for_test(ids[0], &[4, 5]),
        [4, 5],
        "none is known"
    );
}

#[test]
fn ronark_land_is_not_left_empty_between_the_outings() {
    let Some((env, mut squad, ids, mut now)) = ronark_env_of(16, 16) else {
        return;
    };
    for (n, &id) in ids.iter().enumerate() {
        squad.field_job_for_test(id, if n < 4 { 4 } else { 1 });
        squad.field_session_for_test(id, now + 5 * 3_600_000);
    }
    // No outing of all is due.
    squad.fields_soon_for_test(72, now);
    squad.field_gap_for_test(72, u64::MAX);
    for &id in &ids {
        squad.field_session_for_test(id, now + 5 * 3_600_000);
    }
    let count = |squad: &Squad, nation: u8| -> usize {
        let groups = squad.strays_for_test();
        groups.iter().filter(|g| g.0 == nation).map(|g| g.1).sum()
    };
    let mut most = 0;
    for _ in 0..40 {
        squad.strays_soon_for_test(71);
        squad.field_tick(&env.world, &env.config, &env.lobby, now);
        let sides = [count(&squad, 1), count(&squad, 2)];
        assert!(sides.iter().all(|&n| n <= 8), "{sides:?}");
        assert!(squad.strays_for_test().iter().all(|g| g.1 <= 8));
        most = most.max(
            squad
                .strays_for_test()
                .iter()
                .map(|g| g.1)
                .max()
                .unwrap_or(0),
        );
        now += 1_000;
    }
    assert!(count(&squad, 1) >= 5 && count(&squad, 2) >= 5);
    assert!(most >= 3, "they make parties: {most}");
    let ends = squad.strays_for_test().iter().map(|g| g.2).max().unwrap();
    let sessions: Vec<u64> = ids
        .iter()
        .map(|&i| squad.field_after_for_test(i).3)
        .collect();
    // Their time is up: home, and they go on playing.
    squad.fields_soon_for_test(72, now);
    squad.field_gap_for_test(72, u64::MAX);
    for (&id, &end) in ids.iter().zip(&sessions) {
        squad.field_session_for_test(id, end);
    }
    squad.strays_stop_for_test();
    squad.field_tick(&env.world, &env.config, &env.lobby, ends + 90_000);
    assert!(squad.strays_for_test().is_empty());
    let after: Vec<u64> = ids
        .iter()
        .map(|&i| squad.field_after_for_test(i).3)
        .collect();
    assert_eq!(after, sessions);
}

#[test]
fn a_party_goes_out_between_the_outings_when_nobody_hunts_alone() {
    let Some((env, mut squad, ids, now)) = ronark_env_of(16, 16) else {
        return;
    };
    let side = |nation: usize| -> Vec<u16> {
        let of = ids.iter().enumerate().filter(|(n, _)| n % 2 == nation);
        of.map(|(_, &id)| id).collect()
    };
    squad.fields_soon_for_test(72, now);
    squad.field_gap_for_test(72, u64::MAX);
    for &id in &ids {
        squad.field_session_for_test(id, now + 5 * 3_600_000);
    }
    squad.force_party(&side(0)[..6]);
    squad.force_party(&side(0)[6..]);
    squad.force_party(&side(1));
    squad.strays_soon_for_test(71);
    squad.field_tick(&env.world, &env.config, &env.lobby, now);
    let out: Vec<(u8, usize)> = squad.strays_for_test().iter().map(|g| (g.0, g.1)).collect();
    assert!(out.contains(&(2, 8)), "{out:?}");
    assert!(out.contains(&(1, 2)) || out.contains(&(1, 6)), "{out:?}");
}

#[test]
fn bots_go_out_by_themselves_when_they_have_a_reason() {
    let Some((env, mut squad, ids, _)) = ronark_env_of(2, 2) else {
        return;
    };
    let (hour, id) = (3_600_000, ids[0]);
    let mut hours = |level: u8, coins, quest, left, groups| {
        squad.field_raise_for_test(id, level);
        squad.drawn_for_test(&env.config, id, coins, quest, left, groups)
    };
    // A quest to hunt for, a long day and room at its spot: it stays there.
    assert_eq!(hours(62, 0, true, 5 * hour, 1), 0);
    // At the cap mostly, with money only.
    assert!((260..=340).contains(&hours(80, 6_000_000, true, 5 * hour, 1)));
    assert_eq!(hours(80, 1_000_000, true, 5 * hour, 1), 0);
    // Its break is near; no quest is left.
    assert!((160..=240).contains(&hours(62, 0, true, hour / 2, 1)));
    assert!((30..=95).contains(&hours(62, 0, false, 5 * hour, 1)));
}
