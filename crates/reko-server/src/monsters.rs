//! Combat fixtures and imported historical spawn rectangles/respawn timers.

use crate::{movement::Position, skills};
use reko_assets::{CellValue, Table};
use std::{collections::HashMap, path::Path, sync::Mutex};
fn basic_reach(weapon: f32, body: f32) -> f32 {
    ((weapon + body) * 1.2).max(3.0) + 0.15
}
#[path = "npc_ai.rs"]
mod ai;
pub(crate) use ai::BotView;
#[cfg(test)]
#[path = "guard_tests.rs"]
mod guard_tests;
#[cfg(test)]
#[path = "hunt_bot_tests.rs"]
mod hunt_bot_tests;

#[derive(Clone)]
pub(crate) struct Event {
    pub personal_hp: Vec<(String, i16)>,
    pub zone: u8,
    pub packet: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct ExperienceCredit {
    pub party: Option<(u32, u32)>,
    pub prototype: u16,
    pub level: u8,
    pub position: Position,
    pub damage: u32,
    pub total_damage: u64,
    /// The dead entity is an NPC (armed static NPC or non-monster spawn): its
    /// reward comes from the NPC table, not the monster table.
    pub npc: bool,
}

/// One natural bot's part in a kill, like an `ExperienceCredit` of a player:
/// the squad turns it into experience with the player rules.
#[derive(Clone, Debug)]
pub(crate) struct NaturalCredit {
    pub bot: u16,
    pub prototype: u16,
    pub level: u8,
    pub position: Position,
    pub damage: u32,
    /// Everyone's damage, players' and every hunter's.
    pub total_damage: u64,
    /// The bot did the most damage of all hunters and more than any player
    /// or party: the kill counts for its quests (as the top player's does).
    pub top: bool,
}

/// Loot a natural bot won: the items and coins (`loot::GOLD`) of one kill.
#[derive(Clone, Debug)]
pub(crate) struct NaturalLoot {
    pub bot: u16,
    pub items: Vec<(u32, u16)>,
    /// The bot took it in the loot rotation of a player's party: it keeps it.
    pub taken: bool,
}

#[derive(Default)]
struct NaturalQueue {
    credits: Vec<NaturalCredit>,
    loot: Vec<NaturalLoot>,
    /// The party of each natural bot that has one, as of the squad's last tick.
    parties: HashMap<u16, u32>,
}

/// The natural bots that did the most damage, a party counting as one: its best
/// member and the damage of all together. A tie goes to the lowest id.
fn best_bots(bots: &[(u16, u32)], parties: &HashMap<u16, u32>) -> Option<(u16, u64)> {
    // By party, or by the bot itself: (damage of all, best member's damage, its id).
    let mut groups: HashMap<Result<u32, u16>, (u64, u32, std::cmp::Reverse<u16>)> = HashMap::new();
    for &(bot, damage) in bots {
        let group = groups
            .entry(parties.get(&bot).copied().ok_or(bot))
            .or_insert((0, 0, std::cmp::Reverse(bot)));
        group.0 += u64::from(damage);
        (group.1, group.2) = (group.1, group.2).max((damage, std::cmp::Reverse(bot)));
    }
    let (total, _, bot) = groups.into_values().max()?;
    Some((bot.0, total))
}

/// Most queued natural credits or loot entries (a stalled squad loses the oldest).
const MAX_NATURAL_QUEUE: usize = 4096;

/// Owner of an event-managed world entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EventTag {
    Temple,
    War,
    /// Homeland service NPCs armed while the homeland is invaded.
    Invasion,
    Siege,
    Bdw,
}

/// Who may damage an event entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Restriction {
    /// Players of this nation cannot damage it (own war NPCs and monuments).
    Nation(u8),
    /// Only clan members outside the owning clan and its alliance may damage it.
    Clan { owner: u16 },
    /// Border Defence War monument: only players of the other nation inside
    /// the same event room may damage it.
    Room { nation: u8, room: u16 },
}

/// An event entity died or a monument changed hands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventDeath {
    pub tag: EventTag,
    pub id: u16,
    pub prototype: u16,
    /// Entity nation before the death or capture.
    pub nation: u8,
    pub killer: Option<String>,
    pub captured_by: Option<u8>,
    /// Nation and clan of the last permitted attacker.
    pub attacker: Option<(u8, u16)>,
}

#[derive(Clone, Debug, Default)]
struct EventMark {
    tag: Option<EventTag>,
    restriction: Option<Restriction>,
    /// Monuments change nation instead of dying.
    capture: bool,
    /// Temporary ID: removed and reusable after death.
    summoned: bool,
    /// Border Defence War room; 0 for ordinary entities visible to everyone.
    room: u16,
    dead_since: u64,
    /// Nation and clan of the last permitted attacker, kept for kill credit
    /// when the killer has since gone offline.
    last_attacker: Option<(u8, u16)>,
}

/// Dead temporary entities keep their ID this long so every client has
/// processed the death before the ID is reused.
const SUMMON_ID_REUSE_MS: u64 = 10_000;

/// Nation, clan and event room of an online attacker.
/// The last field is the attacker clan's alliance id (0 when none).
type Attacker = (u8, u16, u16, u16);

/// Viewer clan and alliance ids.
pub type Viewer = (u16, u16);

/// Known 1453 `CheckAlliance` against the castle owner: the owner clan itself
/// or a clan whose alliance id is the owner clan's id.
pub(crate) fn owner_side(owner: u16, (clan, alliance): Viewer) -> bool {
    clan != 0 && (clan == owner || alliance == owner)
}

/// `registered` is the siege registration snapshot: when present, a clan
/// restriction also needs the attacker's clan on it.
fn permits(
    restriction: Option<Restriction>,
    attacker: Option<Attacker>,
    registered: Option<&[u16]>,
) -> bool {
    match restriction {
        None => true,
        Some(Restriction::Clan { owner }) if registered.is_some() => {
            attacker.is_some_and(|(_, clan, _, alliance)| {
                !owner_side(owner, (clan, alliance))
                    && registered.is_some_and(|list| list.contains(&clan))
            })
        }
        Some(Restriction::Nation(nation)) => attacker.is_some_and(|(n, ..)| n != nation),
        Some(Restriction::Clan { owner }) => attacker.is_some_and(|(_, clan, _, alliance)| {
            clan != 0 && !owner_side(owner, (clan, alliance))
        }),
        Some(Restriction::Room { nation, room }) => {
            attacker.is_some_and(|(n, _, r, _)| n != nation && r == room)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defence_percent_scales_armor_and_resistances() {
        let position = crate::movement::Position {
            zone: 84,
            x: 440,
            z: 1280,
            y: 0,
        };
        let spawn = crate::population::Spawn {
            id: 30001,
            monster: true,
            position,
            prototype: 1,
            appearance: 1,
            name: "Monument".into(),
            kind: 0,
            group: 0,
            nation: 1,
            level: 80,
            size: 100,
            weapons: [0; 2],
            direction: 0,
            bounds: [position.x, position.z, position.x, position.z],
            hp: 100,
            armor: 500,
            resistance: [100; 6],
            respawn_ms: 1000,
            regen_type: 1,
            move_type: 0,
            route: None,
        };
        let mut mob = Mob::from_spawn(spawn, Role::Monster);
        assert_eq!((mob.defence(), mob.resistance(3)), (500, 100));
        mob.defence_percent = 75;
        assert_eq!((mob.defence(), mob.resistance(3)), (375, 75));
        mob.defence_percent = 50;
        assert_eq!((mob.defence(), mob.resistance(1)), (250, 50));
    }
    #[test]
    fn damage_events_attribute_only_actual_direct_and_periodic_damage_to_each_owner() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let world = World::load(&game).unwrap();
        let mut events = world.events.subscribe();
        let position = world.inner.lock().unwrap().mobs[&10000].position;
        world
            .hit_owned(
                10000,
                Attack {
                    position,
                    range: 5.0,
                    attack: 0,
                    percent: 0,
                    extra: 123,
                    skill: true,
                    drain_percent: 0,
                    arrow: false,
                    penetrate: false,
                    hit: None,
                    magic: None,
                },
                Some("DirectOwner"),
                || Ok(()),
            )
            .unwrap();
        let direct = events.try_recv().unwrap();
        assert_eq!(direct.personal_hp, vec![("DirectOwner".into(), -123)]);
        let now = skills::now_ms();
        {
            let mut inner = world.inner.lock().unwrap();
            let mob = inner.mobs.get_mut(&10000).unwrap();
            mob.hp = 1000;
            mob.dots = vec![
                Dot {
                    owner: Some("Alice".into()),
                    amount: 10,
                    remaining: 1,
                    next: now,
                },
                Dot {
                    owner: Some("Bob".into()),
                    amount: 20,
                    remaining: 1,
                    next: now,
                },
                Dot {
                    owner: Some("Alice".into()),
                    amount: 30,
                    remaining: 1,
                    next: now,
                },
            ];
        }
        let ticks = world.tick(now);
        let tick = ticks
            .iter()
            .find(|e| e.packet.first() == Some(&0x22) && e.packet[1..3] == 10000u16.to_le_bytes())
            .unwrap();
        let parts: HashMap<_, _> = tick.personal_hp.iter().cloned().collect();
        assert_eq!(parts["Alice"], -40);
        assert_eq!(parts["Bob"], -20);
        assert_eq!(world.inner.lock().unwrap().mobs[&10000].hp, 940);
        assert_eq!(
            i16::from_le_bytes(tick.packet[12..14].try_into().unwrap()),
            -60
        );
    }
    #[test]
    fn suppression_gate_removal_and_boss_countdown_work_for_direct_and_periodic_kills() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        for (zone, prototype, boss) in [
            (82, 7033, false),
            (83, 7034, false),
            (82, 7008, true),
            (83, 7013, true),
        ] {
            for periodic in [false, true] {
                let lobby = crate::social::tests::lobby();
                {
                    let db = lobby.db.lock().unwrap();
                    crate::population::tests::seed(&db);
                    db.execute("UPDATE world_spawns SET zone=?1,prototype=?2,hp=50,regen_type=1,x0=2000,x1=2000,z0=2000,z1=2000",rusqlite::params![zone,prototype]).unwrap();
                }
                let world = World::load(&game).unwrap();
                world
                    .load_population(&lobby.db.lock().unwrap(), &game)
                    .unwrap();
                let mut events = world.events.subscribe();
                let position = Position {
                    zone,
                    x: 2000,
                    z: 2000,
                    y: 0,
                };
                let now = skills::now_ms();
                let hit = world
                    .hit_owned(
                        12000,
                        Attack {
                            position,
                            range: 5.0,
                            attack: 0,
                            percent: 0,
                            extra: if periodic { 0 } else { 100 },
                            skill: true,
                            drain_percent: 0,
                            arrow: false,
                            penetrate: false,
                            hit: None,
                            magic: periodic.then_some(MagicDamage {
                                element: 1,
                                first: 0,
                                over_time: 100,
                                duration: 2,
                                charisma: 0,
                                bonus: 0,
                                raw_over_time: true,
                                raw_first: true,
                            }),
                        },
                        Some("Test"),
                        || Ok(()),
                    )
                    .unwrap();
                let mut packets = Vec::new();
                while let Ok(e) = events.try_recv() {
                    packets.push(e.packet);
                }
                if periodic {
                    assert!(!hit.dead);
                    packets.extend(world.tick(now + 3000).into_iter().map(|e| e.packet));
                } else {
                    assert!(hit.dead);
                }
                let out = vec![0x0a, 2, 0xe0, 0x2e]; // source entity12000
                assert_eq!(packets.contains(&out), !boss);
                assert!(!world.visible_from(12000, position, 0));
                assert_eq!(world.suppression_deadline(zone).is_some(), boss);
                let deadline = world.suppression_deadline(zone);
                assert!(
                    world
                        .hit_owned(
                            12000,
                            Attack {
                                position,
                                range: 5.0,
                                attack: 100,
                                percent: 100,
                                extra: 100,
                                skill: true,
                                drain_percent: 0,
                                arrow: false,
                                penetrate: false,
                                hit: None,
                                magic: None
                            },
                            Some("Test"),
                            || Ok(())
                        )
                        .is_err()
                );
                world.tick(now + 100000000);
                assert_eq!(world.suppression_deadline(zone), deadline);
                assert!(!world.visible_from(12000, position, 0));
            }
        }
    }
    #[test]
    fn party_monster_death_queues_each_members_rewards_and_kill_once() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let lobby = crate::social::tests::lobby();
        let a = crate::social::tests::player(&lobby, "WorldA", 1, 80);
        let b = crate::social::tests::player(&lobby, "WorldB", 1, 80);
        lobby
            .social
            .lock()
            .unwrap()
            .parties
            .insert(a.player_id, vec![a.player_id, b.player_id]);
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let mut world = World::load(&game).unwrap();
        world.social = Some(lobby.social.clone());
        world.load_population(&db, &game).unwrap();
        let position = world.inner.lock().unwrap().mobs[&12000].position;
        let hit = world
            .hit_owned(
                12000,
                Attack {
                    position,
                    range: 5.0,
                    attack: 0,
                    percent: 0,
                    extra: 1000,
                    skill: true,
                    drain_percent: 0,
                    arrow: false,
                    penetrate: false,
                    hit: None,
                    magic: None,
                },
                Some("WorldA"),
                || Ok(()),
            )
            .unwrap();
        assert!(hit.dead);
        for name in ["WorldA", "WorldB"] {
            let credits = world.take_experience(name);
            assert_eq!(credits.len(), 1);
            assert_eq!(credits[0].party, Some((2, 160)));
            assert_eq!(world.take_quest_kills(name), [100]);
            assert!(world.take_experience(name).is_empty());
        }
    }

    #[test]
    fn percent_drains_use_current_health_above_legacy_packet_limit() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let world = World::load(&game).unwrap();
        let position = {
            let mut inner = world.inner.lock().unwrap();
            let mob = inner.mobs.get_mut(&10000).unwrap();
            mob.hp = 1_000_000;
            mob.max_hp = 1_000_000;
            mob.position
        };
        let mut events = world.events.subscribe();
        for (percent, expected, remaining) in [
            (10, 100000, 900000),
            (10, 90000, 810000),
            (5, 40500, 769500),
            (5, 38475, 731025),
        ] {
            let hit = world
                .hit_owned(
                    10000,
                    Attack {
                        position,
                        range: 5.0,
                        attack: 0,
                        percent: 0,
                        extra: 0,
                        skill: true,
                        drain_percent: percent,
                        arrow: false,
                        penetrate: false,
                        hit: None,
                        magic: None,
                    },
                    Some("DrainTester"),
                    || Ok(()),
                )
                .unwrap();
            assert_eq!(hit.damage, expected);
            assert!(!hit.dead);
            let health = events.try_recv().unwrap().packet;
            assert_eq!(
                u32::from_le_bytes(health[8..12].try_into().unwrap()),
                remaining
            );
            assert_eq!(
                i16::from_le_bytes(health[12..14].try_into().unwrap()),
                -32767
            );
        }
        assert_eq!(
            world.inner.lock().unwrap().mobs[&10000].damage_by["DrainTester"],
            268975
        );
    }

    #[test]
    fn basic_reach_has_owner_multiplier_and_minimum_without_affecting_skill_ranges() {
        assert!((basic_reach(0.1, 0.2) - 3.15).abs() < 0.001);
        assert!((basic_reach(1.0, 4.0) - 6.15).abs() < 0.001);
    }

    #[test]
    fn equipped_elemental_bonus_adds_to_monster_hits() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let world = World::load(&game).unwrap();
        world.load_population(&db, &game).unwrap();
        let p = world.inner.lock().unwrap().mobs[&12000].position;
        let attack = Attack {
            position: p,
            range: 5.0,
            attack: 1,
            percent: 100,
            extra: 0,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let hp = world.inner.lock().unwrap().mobs[&12000].hp;
        let hit = world
            .hit_owned_elemental(12000, attack, Some("Elem"), [40, 0, 0, 0], || Ok(()))
            .unwrap();
        let resist = world.inner.lock().unwrap().mobs[&12000].resistance(1);
        let bonus = crate::combat::elemental_bonus([40, 0, 0, 0], [resist, 0, 0, 0]);
        assert!(hit.damage >= bonus.min(hp), "{} {bonus}", hit.damage);
    }

    #[test]
    fn natural_boss_melee_and_dot_death_use_one_timer_and_manual_summons_do_not() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        crate::bosses::initialize(&db).unwrap();
        db.execute_batch("INSERT INTO world_boss_pools VALUES ('21:test',21,'Test Boss',21600000);INSERT INTO world_boss_members VALUES (12000,'21:test');").unwrap();
        let world = World::load(&game).unwrap();
        world.load_population(&db, &game).unwrap();
        let p = world.inner.lock().unwrap().mobs[&12000].position;
        let attack = || Attack {
            position: p,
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
        };
        assert!(
            world
                .hit_owned(12000, attack(), Some("Tester"), || Ok(()))
                .unwrap()
                .dead
        );
        assert!(world.boss_status(21, "Test")[0].contains("06:00:00"));
        let due = world
            .bosses
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .status(21, "", skills::now_ms());
        assert_eq!(due.len(), 1);
        let now = skills::now_ms();
        world.tick(now + 21_599_000);
        assert!(world.validate(12000, p, 100.0, 1).is_err());
        world.tick(now + 21_601_000);
        assert_eq!(world.inner.lock().unwrap().mobs[&12000].hp, 100);
        let mut definition = crate::population::load(&db, &game).unwrap().remove(0);
        definition.position = p;
        let manual = world.summon(definition, &Default::default()).unwrap();
        assert!(
            world
                .hit_owned(manual, attack(), Some("Tester"), || Ok(()))
                .unwrap()
                .dead
        );
        assert!(world.boss_status(21, "")[0].contains("alive"));
        let mut dot = attack();
        dot.extra = 0;
        dot.magic = Some(MagicDamage {
            element: 1,
            first: 0,
            over_time: 100,
            duration: 2,
            charisma: 60,
            bonus: 0,
            raw_first: true,
            raw_over_time: true,
        });
        let p2 = world.inner.lock().unwrap().mobs[&12000].position;
        dot.position = p2;
        world
            .hit_owned(12000, dot, Some("Tester"), || Ok(()))
            .unwrap();
        world.tick(skills::now_ms() + 3000);
        assert_eq!(world.inner.lock().unwrap().mobs[&12000].hp, 0);
        assert!(world.boss_status(21, "")[0].contains("respawn in"));
        assert_eq!(world.take_quest_kills("Tester").len(), 3);
    }
    #[test]
    fn melee_skills_land_on_a_monster_the_server_sees_ten_meters_away() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let world = World::load(&game).unwrap();
        world.load_population(&db, &game).unwrap();
        let mob = world.inner.lock().unwrap().mobs[&12000].position;
        let attack = |meters: u16| Attack {
            position: crate::movement::Position {
                x: mob.x - meters * 10,
                ..mob
            },
            range: crate::magic::skill_reach(1, 0, 1.0),
            attack: 0,
            percent: 100,
            extra: 0,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        // Logged refusals while circling were 5-10 m against a 5 m limit.
        assert!(world.hit(12000, attack(10), || Ok(())).is_ok());
        assert_eq!(
            world.hit(12000, attack(25), || Ok(())).unwrap_err(),
            "The target is too far away."
        );
    }

    #[test]
    fn imported_monsters_use_database_timers_and_rectangles_for_hits_and_dots() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let world = World::load(&game).unwrap();
        world.load_population(&db, &game).unwrap();
        assert_eq!(
            world.spawns(21).len(),
            4,
            "three training fixtures must remain"
        );
        let position = world.inner.lock().unwrap().mobs[&12000].position;
        let attack = || Attack {
            position,
            range: 2.0,
            attack: 0,
            percent: 100,
            extra: 0,
            skill: true,
            drain_percent: 100,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        world
            .hit_owned(
                12000,
                Attack {
                    drain_percent: 25,
                    ..attack()
                },
                Some("OtherOwner"),
                || Ok(()),
            )
            .unwrap();
        assert!(
            world
                .hit_owned(12000, attack(), Some("QuestOwner"), || Ok(()))
                .unwrap()
                .dead
        );
        assert!(world.take_quest_kills("OtherOwner").is_empty());
        assert_eq!(world.take_quest_kills("QuestOwner"), [100]);
        assert!(world.take_quest_kills("QuestOwner").is_empty());
        let credits = world.take_experience("QuestOwner");
        assert_eq!(credits.len(), 1);
        assert_eq!(credits[0].prototype, 100);
        assert_eq!((credits[0].damage, credits[0].total_damage), (75, 100));
        let other = world.take_experience("OtherOwner");
        assert_eq!((other[0].damage, other[0].total_damage), (25, 100));
        assert!(world.take_experience("QuestOwner").is_empty());
        assert!(
            world
                .hit_owned(12000, attack(), Some("QuestOwner"), || Ok(()))
                .is_err()
        );
        assert!(world.take_experience("QuestOwner").is_empty());
        let deadline = world.inner.lock().unwrap().mobs[&12000].respawn;
        assert!(deadline >= skills::now_ms() + 19900);
        world.tick(deadline - 1);
        assert_eq!(world.spawns(21).len(), 3);
        let events = world.tick(deadline);
        assert_eq!(
            events
                .iter()
                .filter(|e| e.packet.starts_with(&[0x0a, 1]))
                .count(),
            1
        );
        let inner = world.inner.lock().unwrap();
        let mob = &inner.mobs[&12000];
        assert_eq!(mob.hp, 100);
        assert!((3200..=3300).contains(&mob.position.x) && (3900..=4000).contains(&mob.position.z));
        let position = mob.position;
        drop(inner);
        let now = skills::now_ms();
        world
            .hit_owned(
                12000,
                Attack {
                    position,
                    range: 2.0,
                    attack: 0,
                    percent: 100,
                    extra: 0,
                    skill: true,
                    drain_percent: 0,
                    arrow: false,
                    penetrate: false,
                    hit: None,
                    magic: Some(MagicDamage {
                        element: 4,
                        first: 0,
                        over_time: 100,
                        duration: 4,
                        charisma: 60,
                        bonus: 0,
                        raw_over_time: true,
                        raw_first: false,
                    }),
                },
                Some("DotOwner"),
                || Ok(()),
            )
            .unwrap();
        world.tick(now + 2100);
        world.tick(now + 4200);
        assert_eq!(world.inner.lock().unwrap().mobs[&12000].hp, 0);
        assert_eq!(world.take_experience("DotOwner").len(), 1);
        assert!(world.take_experience("DotOwner").is_empty());
        assert_eq!(
            world.inner.lock().unwrap().mobs[&12000].respawn,
            now + 24200
        );
        let spell = MagicDamage {
            element: 1,
            first: 1000,
            over_time: 0,
            duration: 0,
            charisma: 200,
            bonus: 0,
            raw_first: false,
            raw_over_time: false,
        };
        assert!(spell.sample(1000, 7, 100) < spell.sample(1000, 7, 0));
        let above_base_stat_cap = MagicDamage {
            charisma: 305,
            ..spell
        };
        assert!(above_base_stat_cap.sample(1000, 7, 0) > spell.sample(1000, 7, 0));
    }
    #[test]
    fn original_client_spawn_layout_and_damage_authority() {
        let mob = Mob {
            id: 10000,
            resource: 100,
            name: "Target".into(),
            position: Position {
                zone: 21,
                x: 3250,
                z: 4000,
                y: 0,
            },
            level: 80,
            hp: 25000,
            max_hp: 25000,
            armor: 0,
            respawn: 0,
            next_regen: skills::now_ms() + 10000,
            dots: Vec::new(),
            speed_percent: 100,
            slow_until: 0,
            stunned_until: 0,
            modifiers: HashMap::new(),
            definition: None,
            damage_by: HashMap::new(),
            life: 0,
            role: Role::Monster,
            guarded: false,
            defence_percent: 100,
            event: EventMark::default(),
        };
        let packet = mob.spawn();
        assert_eq!(packet.len(), 48);
        assert_eq!(&packet[..9], &[0x0a, 1, 0x10, 0x27, 150, 0, 100, 0, 0]);
        assert_eq!(packet[23], 6);
        assert_eq!(&packet[24..30], b"Target");
        let world = World {
            social: None,
            bosses: Mutex::new(None),
            appearances: std::collections::HashSet::from([100]),
            radii: crate::model_radius::Radii::default(),
            inner: Mutex::new(Inner {
                mobs: HashMap::from([(mob.id, mob)]),
                rng: 1,
            }),
            events: tokio::sync::broadcast::channel(16).0,
            loot: None,
            ai: Mutex::new(ai::Brain::default()),
            suppression: Mutex::new(crate::suppression::Rooms::default()),
            quest_kills: Mutex::new(HashMap::new()),
            experience: Mutex::new(HashMap::new()),
            natural: Mutex::default(),
            player_hits: Mutex::default(),
            natural_swings: std::sync::atomic::AtomicU64::new(1),
            event_deaths: Mutex::new(Vec::new()),
            armed: Mutex::new(std::collections::HashSet::new()),
            restricted: std::sync::atomic::AtomicUsize::new(0),
            siege_registered: Mutex::new(None),
            evade: Mutex::new(HashMap::new()),
        };
        let attack = || Attack {
            position: Position {
                zone: 21,
                x: 3250,
                z: 4000,
                y: 0,
            },
            range: 1.0,
            attack: 131,
            percent: 600,
            extra: 100,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        assert!(world.hit(10000, attack(), || Err("No mana")).is_err());
        let hp = world.health(10000, 21).unwrap();
        assert_eq!(&hp[8..12], &25000u32.to_le_bytes());
        let hit = world.hit(10000, attack(), || Ok(())).unwrap();
        assert!((754..=950).contains(&hit.damage));
        let mut wrong_zone = attack();
        wrong_zone.position.zone = 1;
        assert!(
            world
                .hit(10000, wrong_zone, || panic!(
                    "must not debit invalid target"
                ))
                .is_err()
        );
        let mut approached = attack();
        approached.position.x = 3229;
        approached.position.z = 4005;
        assert!(world.hit(10000, approached, || Ok(())).is_ok());
        let mut distant = attack();
        distant.position.x = 3200;
        assert!(
            world
                .hit(10000, distant, || panic!(
                    "out-of-range attack must not spend resources"
                ))
                .is_err()
        );
    }
    #[test]
    fn basic_hits_roll_hit_rate_against_known_monster_evasion() {
        let Some((_lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let game = reko_common::game_dir();
        let world = World::load(&game).unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let mut definition = crate::population::load(&db, &game).unwrap().remove(0);
        definition.appearance = 1701;
        definition.size = 100;
        definition.hp = 30_000_000;
        definition.prototype = 4242;
        definition.position = Position {
            zone: 21,
            x: 3250,
            z: 4000,
            y: 0,
        };
        s.position = definition.position;
        let target = world.summon(definition, &Default::default()).unwrap();
        let attack = |position| Attack {
            position,
            range: 1.0,
            attack: 0,
            percent: 100,
            extra: 1,
            skill: false,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let misses = |s: &crate::world_entry::Session| {
            (0..400)
                .filter(|_| {
                    world
                        .hit_session_owned(target, attack(s.position), s, true, || Ok(()))
                        .unwrap()
                        .damage
                        == 0
                })
                .count()
        };
        // No evasion data: basic hits never miss.
        s.combat.hit_rate = 1.0;
        assert_eq!(misses(&s), 0);
        // Hit rate 1 against evasion 1000 is the 50% floor tier.
        world.evade.lock().unwrap().insert(4242, 1000.0);
        let floor = misses(&s);
        assert!((120..=280).contains(&floor), "{floor}");
        // A far higher hit rate rarely misses (2%).
        s.combat.hit_rate = 10_000.0;
        assert!(misses(&s) < 40);
        // Concentration never misses.
        s.combat.hit_rate = 1.0;
        s.skills.buffs.insert(
            9,
            crate::skills::Buff {
                skill: 108775,
                until: crate::skills::now_ms() + 60000,
            },
        );
        assert_eq!(misses(&s), 0);
        // Illusion scales the accuracy down but still hits some.
        s.skills.buffs.insert(
            9,
            crate::skills::Buff {
                skill: 108630,
                until: crate::skills::now_ms() + 60000,
            },
        );
        assert!(misses(&s) > 120);
        // Skills (non-basic) are unaffected.
        s.skills.buffs.clear();
        let mut skill = attack(s.position);
        skill.skill = true;
        assert!(
            world
                .hit_session_owned(target, skill, &s, false, || Ok(()))
                .unwrap()
                .damage
                > 0
        );
    }
    #[test]
    fn transformed_basic_melee_uses_form_radius_and_scale_without_extending_skills_or_expired_forms()
     {
        let Some((_lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let game = reko_common::game_dir();
        let world = World::load(&game).unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let mut definition = crate::population::load(&db, &game).unwrap().remove(0);
        definition.appearance = 1701;
        definition.size = 100;
        definition.hp = 25000;
        definition.position = Position {
            zone: 21,
            x: 3250,
            z: 4000,
            y: 0,
        };
        let target_position = definition.position;
        let target = world.summon(definition, &Default::default()).unwrap();
        let normal = world.radii.player(s.character.race, None).unwrap();
        let transformed = world.radii.player(s.character.race, Some(472350)).unwrap();
        assert!((transformed - world.radii.monsters[&1701] * 2.4).abs() < 0.0001);
        assert!(transformed > normal);
        let target_radius = world.radii.monsters[&1701];
        let human_reach = basic_reach(1.0, (normal + target_radius) / 2.0);
        let form_reach = basic_reach(1.0, (transformed + target_radius) / 2.0);
        let gap = (human_reach + form_reach) / 2.0;
        s.position = Position {
            x: target_position.x - (gap * 10.0).round() as u16,
            ..target_position
        };
        let attack = |position| Attack {
            position,
            range: 1.0,
            attack: 0,
            percent: 100,
            extra: 10000,
            skill: false,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        assert!(
            world
                .hit_session_owned(target, attack(s.position), &s, true, || panic!(
                    "Rejected human reach must not charge"
                ))
                .is_err()
        );
        s.skills.buffs.insert(
            crate::transformation::CATEGORY,
            crate::skills::Buff {
                skill: 472350,
                until: crate::skills::now_ms() + 60000,
            },
        );
        assert_eq!(
            world
                .hit_session_owned(target, attack(s.position), &s, true, || Ok(()))
                .unwrap()
                .damage,
            10000
        );
        assert!(
            world
                .hit_session_owned(target, attack(s.position), &s, false, || panic!(
                    "Transformation must not extend spell reach"
                ))
                .is_err()
        );
        s.skills
            .buffs
            .get_mut(&crate::transformation::CATEGORY)
            .unwrap()
            .until = 0;
        assert!(
            world
                .hit_session_owned(target, attack(s.position), &s, true, || panic!(
                    "Expired form must not retain reach"
                ))
                .is_err()
        );
        s.skills
            .buffs
            .get_mut(&crate::transformation::CATEGORY)
            .unwrap()
            .until = crate::skills::now_ms() + 60000;
        s.position.x = target_position.x - ((form_reach + 1.0) * 10.0).round() as u16;
        assert!(
            world
                .hit_session_owned(target, attack(s.position), &s, true, || panic!(
                    "Distant form attack must not charge"
                ))
                .is_err()
        );
    }
    #[test]
    fn basic_reach_uses_original_joint_radii_and_spawn_scale() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        let world = World::load(&game).unwrap();
        let mut definition = crate::population::load(&db, &game).unwrap().remove(0);
        definition.appearance = 1701;
        definition.position.x = 3250;
        definition.position.z = 4000;
        definition.hp = 25000;
        definition.size = 100;
        let small = world
            .summon(definition.clone(), &Default::default())
            .unwrap();
        definition.size = 240;
        let large = world.summon(definition, &Default::default()).unwrap();
        let attack = |x| Attack {
            position: Position {
                x,
                z: 4000,
                ..Position::default()
            },
            range: 1.0,
            attack: 0,
            percent: 100,
            extra: 10000,
            skill: false,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        assert!(
            world
                .hit_basic_owned(small, attack(3210), Some("Test"), 2, || panic!(
                    "out-of-range hit charged"
                ))
                .is_err()
        );
        assert_eq!(
            world
                .hit_basic_owned(large, attack(3210), Some("Test"), 2, || Ok(()))
                .unwrap()
                .damage,
            10000
        );
        assert!(
            world
                .hit_basic_owned(large, attack(3180), Some("Test"), 2, || panic!(
                    "out-of-range hit charged"
                ))
                .is_err()
        );
        assert_eq!(
            world
                .hit_basic_owned(small, attack(3230), Some("Test"), 2, || Ok(()))
                .unwrap()
                .damage,
            10000
        );
    }

    #[test]
    fn one_life_source_spawns_do_not_reappear_on_normal_regen_ticks() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::population::tests::seed(&db);
        db.execute("UPDATE world_spawns SET regen_type=1", [])
            .unwrap();
        let world = World::load(&game).unwrap();
        world.load_population(&db, &game).unwrap();
        let position = world.inner.lock().unwrap().mobs[&12000].position;
        let hit = world
            .hit(
                12000,
                Attack {
                    position,
                    range: 5.0,
                    attack: 1000,
                    percent: 100,
                    extra: 1000,
                    skill: true,
                    drain_percent: 0,
                    arrow: false,
                    penetrate: false,
                    hit: None,
                    magic: None,
                },
                || Ok(()),
            )
            .unwrap();
        assert!(hit.dead);
        let _ = world.tick(skills::now_ms() + 1000000000);
        assert_eq!(world.inner.lock().unwrap().mobs[&12000].hp, 0);
        assert!(
            !world
                .spawns(21)
                .iter()
                .any(|p| u16::from_le_bytes([p[2], p[3]]) == 12000)
        );
    }
}

fn lightning_stun_chance(resistance: u16) -> u16 {
    (50.0 - f32::from(resistance) / 2.0).clamp(0.0, 100.0) as u16
}

#[derive(Debug, Clone)]
struct Mob {
    id: u16,
    resource: u16,
    name: String,
    position: Position,
    level: u8,
    hp: u32,
    max_hp: u32,
    armor: u16,
    respawn: u64,
    next_regen: u64,
    dots: Vec<Dot>,
    speed_percent: u16,
    slow_until: u64,
    stunned_until: u64,
    modifiers: HashMap<u8, Modifier>,
    definition: Option<crate::population::Spawn>,
    damage_by: HashMap<String, u32>,
    /// Deaths so far: tells one life of this id from the next.
    life: u32,
    role: Role,
    /// A guard damaged this monster: its death rewards nobody until it respawns.
    guarded: bool,
    event: EventMark,
    /// Share of the armor and resistances that applies (Border Defence War
    /// monuments weaken late in the fight; 100 for everything else).
    defence_percent: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Monster,
    /// Town guard or tower: simulated, attacks monsters. Only enemy-nation
    /// players can attack it, and only where guards attack players.
    Guard,
}

#[derive(Debug, Clone)]
struct Modifier {
    percent: u16,
    until: u64,
}

impl Mob {
    fn from_spawn(s: crate::population::Spawn, role: Role) -> Self {
        Self {
            id: s.id,
            resource: s.appearance,
            name: s.name.clone(),
            position: s.position,
            level: s.level,
            hp: s.hp,
            max_hp: s.hp,
            armor: s.armor,
            respawn: 0,
            next_regen: skills::now_ms() + 10000,
            dots: Vec::new(),
            speed_percent: 100,
            slow_until: 0,
            stunned_until: 0,
            modifiers: HashMap::new(),
            definition: Some(s),
            damage_by: HashMap::new(),
            life: 0,
            role,
            guarded: false,
            defence_percent: 100,
            event: EventMark::default(),
        }
    }
    /// Players may heal-target or otherwise assist this entity (monsters only).
    fn player_targetable(&self) -> bool {
        self.role == Role::Monster
    }
    fn gate_out(&self) -> Option<Vec<u8>> {
        let s = self.definition.as_ref()?;
        if !matches!((s.position.zone, s.prototype), (82, 7033) | (83, 7034)) {
            return None;
        }
        let mut p = vec![0x0a, 2];
        p.extend(self.id.to_le_bytes());
        Some(p)
    }
    /// Damage that earns rewards: what real players did. Server-only hunting
    /// bots (keys start with `#`, which no character name can) are never
    /// credited (no experience, NP, quest or event credit and nothing stored
    /// for them), but stay in `damage_by` so the monster AI still fights them.
    /// Every reader of `damage_by` that credits a player must use this. Hunters
    /// only take part in the shares: see `total_damage_with_hunters` and
    /// `hunter_damage`.
    fn reward_damage(&self) -> HashMap<String, u32> {
        self.damage_by
            .iter()
            .filter(|(owner, _)| !owner.starts_with('#'))
            .map(|(owner, damage)| (owner.clone(), *damage))
            .collect()
    }
    /// What the hunting bots did to this monster, counted for shares only.
    fn hunter_damage(&self) -> u64 {
        self.damage_by
            .iter()
            .filter(|(owner, _)| owner.starts_with('#'))
            .map(|(_, damage)| u64::from(*damage))
            .sum()
    }
    fn struck(&self, owner: &str) -> PlayerHit {
        PlayerHit {
            owner: owner.to_owned(),
            mob: self.id,
            life: self.life,
            prototype: self.definition.as_ref().map_or(0, |d| d.prototype),
            zone: self.position.zone,
            x: self.position.x,
            z: self.position.z,
        }
    }
    /// Everyone's damage including the hunters', the denominator of a player's
    /// or party's experience share (a hunter's share is simply lost).
    #[cfg(test)]
    fn total_damage_with_hunters(&self) -> u64 {
        self.damage_by.values().map(|v| u64::from(*v)).sum()
    }
    /// Damage of each natural bot (ids from `bots::NATURAL_FIRST`) that hit this monster.
    fn natural_damage(&self) -> Vec<(u16, u32)> {
        self.damage_by
            .iter()
            .filter_map(|(owner, &damage)| {
                let id = owner.strip_prefix('#')?.parse::<u16>().ok()?;
                (id >= crate::bots::NATURAL_FIRST && damage > 0).then_some((id, damage))
            })
            .collect()
    }
    /// Each hunter's damage (ids from the `#<id>` keys), for the share a
    /// player of a bot party gets with its bots.
    fn hunters(&self) -> Vec<(u16, u32)> {
        self.damage_by
            .iter()
            .filter_map(|(owner, &damage)| {
                Some((owner.strip_prefix('#')?.parse::<u16>().ok()?, damage))
            })
            .collect()
    }
    /// The most damage one hunter did.
    fn top_hunter_damage(&self) -> u32 {
        self.damage_by
            .iter()
            .filter(|(owner, _)| owner.starts_with('#'))
            .map(|(_, damage)| *damage)
            .max()
            .unwrap_or(0)
    }
    fn maximum(&self) -> u32 {
        self.modifiers
            .get(&1)
            .filter(|m| skills::now_ms() < m.until)
            .map_or(self.max_hp, |m| {
                // u64: owner-edited HP can exceed u32::MAX / 100.
                ((u64::from(self.max_hp) * u64::from(m.percent) / 100).min(u64::from(u32::MAX))
                    as u32)
                    .max(1)
            })
    }
    /// Active curse percentage for a category (100 when absent or expired).
    fn curse_percent(&self, category: u8, now: u64) -> u16 {
        self.modifiers
            .get(&category)
            .filter(|m| now < m.until)
            .map_or(100, |m| m.percent)
    }
    /// Massive / Subside (category 4): share of normal attack power.
    pub(crate) fn damage_percent(&self, now: u64) -> u16 {
        self.curse_percent(4, now)
    }
    /// Slow (category 5, attack speed 70%): stretches the attack interval.
    pub(crate) fn attack_delay(&self, delay: u64, now: u64) -> u64 {
        (delay * 100 / u64::from(self.curse_percent(5, now).max(1))).max(1)
    }
    fn defence(&self) -> u32 {
        let armor = u32::from(self.armor) * u32::from(self.defence_percent) / 100;
        self.modifiers
            .get(&2)
            .filter(|m| skills::now_ms() < m.until)
            .map_or(armor, |m| {
                (u64::from(armor) * u64::from(m.percent) / 100).min(u64::from(u32::MAX)) as u32
            })
    }
    fn spawn(&self) -> Vec<u8> {
        let mut p = vec![0x0a, 1];
        p.extend(self.id.to_le_bytes());
        let definition = self.definition.as_ref();
        p.extend(definition.map_or(150, |s| s.prototype).to_le_bytes());
        p.extend(self.resource.to_le_bytes());
        p.push(definition.map_or(0, |s| s.kind));
        p.extend(definition.map_or(0, |s| s.group).to_le_bytes());
        p.extend(definition.map_or(100, |s| s.size).to_le_bytes());
        for weapon in definition.map_or([0; 2], |s| s.weapons) {
            p.extend(weapon.to_le_bytes());
        }
        let name: Vec<u8> = self.name.chars().map(|c| c as u8).collect();
        p.push(name.len() as u8);
        p.extend(name);
        p.extend([definition.map_or(0, |s| s.nation), self.level]);
        p.extend(self.position.x.to_le_bytes());
        p.extend(self.position.z.to_le_bytes());
        p.extend(self.position.y.to_le_bytes());
        p.extend([0; 9]);
        p.push(definition.map_or(0, |s| s.direction));
        p
    }
    /// Spawn record for one viewer. Known 1453 server behavior sends the siege
    /// artifact's nation per viewer: 3 for the owner clan and its alliance, 0 for everyone else.
    fn spawn_for(&self, viewer: Viewer) -> Vec<u8> {
        let mut p = self.spawn();
        if let Some(Restriction::Clan { owner }) = self.event.restriction {
            let at = 18 + usize::from(p[17]);
            p[at] = if owner_side(owner, viewer) { 3 } else { 0 };
        }
        p
    }
    fn respawn_delay(&self) -> u64 {
        self.definition.as_ref().map_or(1000, |s| s.respawn_ms)
    }
    fn respawn_at(&self, now: u64) -> u64 {
        if self.definition.as_ref().is_some_and(|s| s.regen_type == 1) {
            u64::MAX
        } else {
            now.saturating_add(self.respawn_delay())
        }
    }
    fn resistance(&self, element: u8) -> u16 {
        self.definition
            .as_ref()
            .and_then(|s| {
                element
                    .checked_sub(1)
                    .and_then(|e| s.resistance.get(usize::from(e)).copied())
            })
            .map_or(0, |r| {
                (u32::from(r) * u32::from(self.defence_percent) / 100) as u16
            })
    }
    fn health(&self, delta: i16, immediate: bool) -> Vec<u8> {
        let mut p = vec![0x22];
        p.extend(self.id.to_le_bytes());
        p.push(u8::from(immediate));
        p.extend(self.maximum().to_le_bytes());
        p.extend(self.hp.to_le_bytes());
        p.extend(delta.to_le_bytes());
        p
    }
}

struct Inner {
    mobs: HashMap<u16, Mob>,
    rng: u64,
}

/// A living ordinary monster a hunting bot may fight (see `World::hunt_view`).
#[derive(Clone, Debug)]
pub(crate) struct MobView {
    pub id: u16,
    pub zone: u8,
    pub x: u16,
    pub z: u16,
    pub hp: u32,
    pub max_hp: u32,
    pub level: u8,
    /// Its armour, for the choice of a skill.
    pub defence: u32,
    pub prototype: u16,
    /// Model radius in metres (0 when unknown).
    pub radius: f32,
    /// Seconds until it comes back after a kill.
    pub respawn_seconds: u64,
    /// Whom it is after.
    pub chasing: Option<u16>,
    pub slowed_until: u64,
    /// Its present running speed (metres per second) and how far it hits (metres).
    pub speed: f32,
    pub reach: f32,
}

/// Where a monster appears: the middle of its box (metres).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Home {
    pub id: u16,
    pub zone: u8,
    pub prototype: u16,
    pub at: (f32, f32),
    pub respawn_ms: u64,
}

/// One spawn of the hunt view's kind (`World::hunt_spawns`).
#[derive(Clone, Debug)]
pub(crate) struct SpawnView {
    pub zone: u8,
    pub prototype: u16,
    pub alive: bool,
    /// Spawn box `[x0, z0, x1, z1]` in decimetres.
    pub bounds: [u16; 4],
    pub respawn_seconds: u64,
}

/// What a natural bot swings with: its real attack and hit rate, so the
/// world rolls the damage with the player rules instead of a fraction of the
/// monster's health.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Power {
    pub attack: u16,
    /// Its equipment's fire, ice, lightning and poison damage, added to each
    /// hit less the monster's resistance, as to a player's.
    pub elemental: [u16; 4],
    pub accuracy: f32,
    /// Percent of the basic hit (skills hit harder); of a volley, all its
    /// arrows together.
    pub percent: u16,
    /// Arrows of an arrow skill, each rolled on its own as a player's (0: a
    /// melee hit or a spell).
    pub arrows: u8,
    /// Flat damage a skill adds past the armour.
    pub extra: u16,
    /// The table's own hit roll of a skill (`None`: a plain swing).
    pub hit: Option<SkillHit>,
    /// A spell: its damage by the player magic formula (the spell's table
    /// damage scaled by the caster's charisma and the monster's resistance),
    /// not attack against defence.
    pub magic: Option<MagicDamage>,
}

/// One hunting bot swing, validated and applied by `World::bot_strikes`.
#[derive(Clone, Debug)]
pub(crate) struct BotStrike {
    /// The bot is on a boss hunt: its target may be a rare boss.
    pub raid: bool,
    /// One of the monsters an area spell reached.
    pub area: bool,
    /// The slow of an ice area spell: percent of the speed left, milliseconds.
    pub slow: Option<(u16, u64)>,
    pub bot: u16,
    pub target: u16,
    /// Fixed damage of a seeded hunter (ignored when `power` is set).
    pub amount: u32,
    pub power: Option<Power>,
    /// Reach in metres from `from`.
    pub reach: f32,
    pub from: Position,
}

#[derive(Clone, Debug)]
pub(crate) struct BotOutcome {
    pub bot: u16,
    pub target: u16,
    pub damage: u32,
    pub dead: bool,
    /// The strike was refused (not a huntable monster, dead or out of reach).
    pub refused: bool,
    /// The monster's maximum and current HP after the hit, for the players
    /// who have it targeted (never a damage delta: native clients print one).
    pub health: (u32, u32),
    /// The damage as the spot claims count it (no owner; `None` without any).
    pub struck: Option<PlayerHit>,
}

/// Player hits kept for the bots between two of their ticks.
const MAX_PLAYER_HITS: usize = 4_096;

/// A damaging hit on a monster, for the hunting bots' spot claims.
#[derive(Clone, Debug)]
pub(crate) struct PlayerHit {
    /// Character name.
    pub owner: String,
    pub mob: u16,
    /// Which life of the monster (it keeps its id when it respawns).
    pub life: u32,
    pub prototype: u16,
    pub zone: u8,
    /// Where the monster stood (decimetres).
    pub x: u16,
    pub z: u16,
}

/// Most pending credits kept per character while saving keeps failing.
const MAX_PENDING_CREDITS: usize = 256;

fn requeue<T>(map: &Mutex<HashMap<String, Vec<T>>>, name: &str, mut items: Vec<T>) {
    if items.is_empty() {
        return;
    }
    let mut map = map.lock().unwrap();
    let entry = map.entry(name.to_owned()).or_default();
    items.append(entry);
    let excess = items.len().saturating_sub(MAX_PENDING_CREDITS);
    if excess > 0 {
        tracing::warn!(
            character = name,
            excess,
            "pending credit limit reached; oldest dropped"
        );
        items.drain(..excess);
    }
    *entry = items;
}

pub(crate) struct World {
    pub social: Option<std::sync::Arc<Mutex<crate::social::Hub>>>,
    bosses: Mutex<Option<crate::bosses::Scheduler>>,
    appearances: std::collections::HashSet<u32>,
    radii: crate::model_radius::Radii,
    suppression: Mutex<crate::suppression::Rooms>,
    quest_kills: Mutex<HashMap<String, Vec<u16>>>,
    experience: Mutex<HashMap<String, Vec<ExperienceCredit>>>,
    /// Damage shares and loot of kills natural bots took part in, drained by
    /// their squad (`hunt_natural.rs`); a leaf lock.
    natural: Mutex<NaturalQueue>,
    /// (player, monster) hit since the bots' last tick (`take_player_hits`).
    player_hits: Mutex<HashMap<(String, u16, u32), PlayerHit>>,
    natural_swings: std::sync::atomic::AtomicU64,
    ai: Mutex<ai::Brain>,
    pub loot: Option<std::sync::Arc<crate::loot::Book>>,
    inner: Mutex<Inner>,
    pub events: tokio::sync::broadcast::Sender<Event>,
    event_deaths: Mutex<Vec<EventDeath>>,
    /// Static NPC IDs temporarily replaced by combat entities.
    armed: Mutex<std::collections::HashSet<u16>>,
    /// Count of restricted or capturable entities; zero skips attacker lookups.
    restricted: std::sync::atomic::AtomicUsize,
    /// Clans registered for the running siege; `None` means no registration rule.
    siege_registered: Mutex<Option<Vec<u16>>>,
    /// Known 1453 monster evasion by prototype (`MONSTER_EVADE` rules).
    evade: Mutex<HashMap<u16, f32>>,
}

#[derive(Debug)]
pub(crate) struct Hit {
    pub damage: u32,
    pub dead: bool,
    /// Calculated damage before the remaining-HP clamp; known 1453 behavior
    /// sizes weapon wear by it, so killing hits wear fully.
    pub wear: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Curse {
    pub category: u8,
    pub percent: u16,
    pub duration_ms: u64,
}

pub(crate) struct Attack {
    pub position: Position,
    pub range: f32,
    pub attack: u16,
    pub percent: u16,
    pub extra: u16,
    pub skill: bool,
    pub drain_percent: u8,
    pub arrow: bool,
    pub penetrate: bool,
    /// Skill hit roll (Type 1 / Type 2 tables); `None` always lands.
    pub hit: Option<SkillHit>,
    pub magic: Option<MagicDamage>,
}

/// Known 1453 skill accuracy: a fixed percentage chance, or the caster's hit
/// rate against the target's evasion scaled by `rate / 100`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SkillHit {
    pub rate: u16,
    pub relative: bool,
}

#[derive(Debug, Clone)]
struct Dot {
    owner: Option<String>,
    amount: u16,
    remaining: u8,
    next: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MagicDamage {
    pub element: u8,
    pub first: u16,
    pub over_time: u16,
    pub duration: u8,
    pub charisma: u16,
    pub bonus: u16,
    pub raw_over_time: bool,
    pub raw_first: bool,
}

impl MagicDamage {
    fn sample(self, raw: u16, random: u64, resistance: u16) -> u16 {
        if raw == 0 {
            return 0;
        }
        let base =
            u32::from(raw) * u32::from(self.charisma) / 186 * 230 / (250 + u32::from(resistance));
        let roll = (random % (u64::from(base) + 1)) as f32;
        (0.85 * base as f32
            + 0.3 * roll
            + f32::from(self.charisma.saturating_sub(86))
            + f32::from(self.bonus)) as u16
    }
}

impl World {
    pub fn load_ai(
        &self,
        db: &rusqlite::Connection,
        catalog: Option<&crate::skills::Catalog>,
    ) -> anyhow::Result<()> {
        // Optional rule set from migration 024; without it player hits never miss monsters.
        if let Ok(mut q) = db.prepare(
            "SELECT rule_id,CAST(json_extract(data,'$.evade') AS INTEGER) FROM world_reference_rules WHERE table_name='MONSTER_EVADE'",
        ) && let Ok(rows) = q.query_map([], |r| Ok((r.get::<_, u16>(0)?, r.get::<_, u32>(1)?)))
        {
            *self.evade.lock().unwrap() = rows
                .flatten()
                .map(|(id, evade)| (id, evade as f32))
                .collect();
        }
        self.ai.lock().unwrap().load(db, catalog)
    }
    pub fn observe(&self, s: &crate::world_entry::Session, now: u64) {
        self.ai.lock().unwrap().observe(s, now);
    }
    /// Registers hunting bots as monster targets and takes the strikes the
    /// monsters queued against them since the last call.
    pub(crate) fn observe_bots(
        &self,
        bots: &[(u16, ai::BotView)],
        now: u64,
    ) -> Vec<(u16, Vec<ai::Strike>)> {
        let mut ai = self.ai.lock().unwrap();
        let ids: Vec<u16> = bots.iter().map(|(id, _)| *id).collect();
        let strikes = ai.take_many(&ids);
        for (id, view) in bots {
            ai.observe_bot(*id, view, now);
        }
        strikes
    }
    /// Drops hunting bots from the monsters' target list (death, zone left).
    pub(crate) fn forget_bots(&self, ids: &[u16]) {
        let mut ai = self.ai.lock().unwrap();
        for &id in ids {
            ai.remove(id);
        }
    }
    #[cfg(test)]
    pub(crate) fn observed_bots(&self) -> usize {
        self.ai.lock().unwrap().observed_bots()
    }
    /// Whether the monster belongs to a rare-boss pool.
    pub(crate) fn is_boss(&self, id: u16) -> bool {
        self.bosses
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|b| b.contains(id))
    }
    /// Ordinary monsters hunting bots may fight in the given zones: alive,
    /// monster role, kind 0, normal regeneration, no event owner, not summoned,
    /// not a member of a rare-boss pool (checked against the boss scheduler),
    /// and with an attack rule (they fight back).
    pub(crate) fn hunt_view(&self, zones: &[u8]) -> Vec<MobView> {
        self.mob_views(zones, false, true)
    }
    /// The rare bosses alive in the given zones, in the hunt view's form, for
    /// the daily boss hunt.
    pub(crate) fn boss_view(&self, zones: &[u8]) -> Vec<MobView> {
        self.mob_views(zones, true, true)
    }

    /// Every spawn slot of the huntable monsters in the zones, the dead ones
    /// waiting to respawn included (`hp` 0): what a spot holds by its spawns,
    /// whatever is alive at the moment.
    pub(crate) fn spawn_view(&self, zones: &[u8]) -> Vec<MobView> {
        self.mob_views(zones, false, false)
    }

    /// Every ordinary spawn of these monsters, dead or alive.
    pub(crate) fn homes_of(&self, prototypes: &[u16]) -> Vec<Home> {
        let inner = self.inner.lock().unwrap();
        let mut homes: Vec<Home> = inner
            .mobs
            .values()
            .filter_map(|m| {
                let d = m.definition.as_ref()?;
                let [x0, z0, x1, z1] = d.bounds.map(f32::from);
                prototypes.contains(&d.prototype).then(|| Home {
                    id: m.id,
                    zone: m.position.zone,
                    prototype: d.prototype,
                    at: ((x0 + x1) / 20.0, (z0 + z1) / 20.0),
                    respawn_ms: m.respawn_delay(),
                })
            })
            .collect();
        homes.sort_by_key(|h| h.id);
        homes
    }

    fn mob_views(&self, zones: &[u8], bosses_only: bool, alive_only: bool) -> Vec<MobView> {
        let inner = self.inner.lock().unwrap();
        let bosses = self
            .bosses
            .lock()
            .unwrap()
            .as_ref()
            .map(crate::bosses::Scheduler::members)
            .unwrap_or_default();
        let ai = self.ai.lock().unwrap();
        inner
            .mobs
            .values()
            .filter(|m| {
                (m.hp > 0 || !alive_only)
                    && zones.contains(&m.position.zone)
                    && bosses.contains(&m.id) == bosses_only
                    && if bosses_only {
                        ai.boss_target(m)
                    } else {
                        ai.huntable(m)
                    }
            })
            .map(|m| {
                let prototype = m.definition.as_ref().map_or(0, |d| d.prototype);
                let scale = m
                    .definition
                    .as_ref()
                    .map_or(1.0, |s| f32::from(s.size) / 100.0);
                MobView {
                    id: m.id,
                    zone: m.position.zone,
                    x: m.position.x,
                    z: m.position.z,
                    hp: m.hp,
                    max_hp: m.max_hp,
                    level: m.level,
                    defence: m.defence(),
                    prototype,
                    radius: self
                        .radii
                        .monsters
                        .get(&m.resource)
                        .map_or(0.0, |r| r * scale),
                    respawn_seconds: m.respawn_delay() / 1000,
                    chasing: ai.chases(m.id),
                    slowed_until: if m.speed_percent < 100 {
                        m.slow_until
                    } else {
                        0
                    },
                    speed: ai.run_speed(prototype) * f32::from(m.speed_percent) / 100.0,
                    reach: ai.hit_reach(prototype, scale),
                }
            })
            .collect()
    }
    /// The rare bosses alive in the given zones: zone, position in decimetres
    /// and name (bots keep away from the spots they stand near).
    pub(crate) fn rare_bosses(&self, zones: &[u8]) -> Vec<(u8, u16, u16, String)> {
        let members = self
            .bosses
            .lock()
            .unwrap()
            .as_ref()
            .map(crate::bosses::Scheduler::members)
            .unwrap_or_default();
        if members.is_empty() {
            return Vec::new();
        }
        let inner = self.inner.lock().unwrap();
        members
            .iter()
            .filter_map(|id| inner.mobs.get(id))
            .filter(|m| m.hp > 0 && zones.contains(&m.position.zone))
            .map(|m| (m.position.zone, m.position.x, m.position.z, m.name.clone()))
            .collect()
    }
    /// The name of a monster (diagnostics).
    pub(crate) fn mob_name(&self, id: u16) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .mobs
            .get(&id)
            .map(|m| m.name.clone())
    }
    /// Every spawn an ordinary hunter may fight in the given zones, alive or
    /// waiting to respawn (see `hunt_view`, which lists the living ones only):
    /// what a hunting spot can hold. A respawn puts a monster anywhere in its
    /// spawn box, so the box (decimetres), not the last position, says where.
    pub(crate) fn hunt_spawns(&self, zones: &[u8]) -> Vec<SpawnView> {
        let inner = self.inner.lock().unwrap();
        let bosses = self
            .bosses
            .lock()
            .unwrap()
            .as_ref()
            .map(crate::bosses::Scheduler::members)
            .unwrap_or_default();
        let ai = self.ai.lock().unwrap();
        inner
            .mobs
            .values()
            .filter(|m| {
                zones.contains(&m.position.zone) && !bosses.contains(&m.id) && ai.huntable(m)
            })
            .filter_map(|m| {
                let d = m.definition.as_ref()?;
                Some(SpawnView {
                    zone: m.position.zone,
                    prototype: d.prototype,
                    alive: m.hp > 0,
                    bounds: d.bounds,
                    respawn_seconds: m.respawn_delay() / 1000,
                })
            })
            .collect()
    }
    /// The standing Border Defence War monuments: room, nation and view.
    pub(crate) fn war_monuments(&self) -> Vec<(u16, u8, MobView)> {
        let inner = self.inner.lock().unwrap();
        inner
            .mobs
            .values()
            .filter_map(|m| {
                let Some(Restriction::Room { nation, room }) = m.event.restriction else {
                    return None;
                };
                let definition = m.definition.as_ref();
                let scale = definition.map_or(1.0, |s| f32::from(s.size) / 100.0);
                (m.hp > 0).then(|| {
                    (
                        room,
                        nation,
                        MobView {
                            id: m.id,
                            zone: m.position.zone,
                            x: m.position.x,
                            z: m.position.z,
                            hp: m.hp,
                            max_hp: m.maximum(),
                            level: m.level,
                            defence: m.defence(),
                            prototype: definition.map_or(0, |d| d.prototype),
                            radius: self
                                .radii
                                .monsters
                                .get(&m.resource)
                                .map_or(0.0, |r| r * scale),
                            respawn_seconds: 0,
                            chasing: None,
                            slowed_until: 0,
                            speed: 0.0,
                            reach: 0.0,
                        },
                    )
                })
            })
            .collect()
    }

    /// A bot's hit on the other nation's monument in its room. The caller
    /// checks that the room fights.
    pub(crate) fn war_strike(
        &self,
        strike: &BotStrike,
        (nation, room): (u8, u16),
        now: u64,
    ) -> Option<BotOutcome> {
        let mut inner = self.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&strike.target)?;
        let open = matches!(mob.event.restriction, Some(Restriction::Room { .. }))
            && permits(mob.event.restriction, Some((nation, 0, room, 0)), None)
            && mob.hp > 0
            && mob.position.zone == strike.from.zone
            && f32::from(mob.position.x.abs_diff(strike.from.x))
                .hypot(f32::from(mob.position.z.abs_diff(strike.from.z)))
                <= (strike.reach + 2.0) * 10.0;
        if !open {
            return None;
        }
        let damage = strike
            .power
            .map_or(strike.amount, |p| {
                self.natural_damage_roll(mob, &p, strike.bot, now)
            })
            .min(mob.hp);
        mob.hp -= damage;
        *mob.damage_by.entry(format!("#{}", strike.bot)).or_default() += damage;
        let dead = mob.hp == 0;
        let outcome = BotOutcome {
            bot: strike.bot,
            target: strike.target,
            damage,
            dead,
            refused: false,
            health: (mob.maximum(), mob.hp),
            struck: None,
        };
        let events = if dead {
            self.finish_death(mob, now, false)
        } else {
            Vec::new()
        };
        drop(inner);
        for event in events {
            let _ = self.events.send(event);
        }
        Some(outcome)
    }

    /// Applies hunting bot swings under the world lock (the guard strike
    /// pattern). Damage is credited to the key `#<bot id>`, which the monster
    /// AI counts but `reward_damage` ignores; a monster hit this way fights
    /// back. A kill gives no loot, coins, experience or quest credit unless a
    /// real player also damaged the monster.
    pub(crate) fn bot_strikes(&self, strikes: &[BotStrike], now: u64) -> Vec<BotOutcome> {
        let mut outcomes = Vec::with_capacity(strikes.len());
        let mut events = Vec::new();
        let mut provoked = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            for strike in strikes {
                let refused = BotOutcome {
                    bot: strike.bot,
                    target: strike.target,
                    damage: 0,
                    dead: false,
                    refused: true,
                    health: (0, 0),
                    struck: None,
                };
                let Some(mob) = inner.mobs.get_mut(&strike.target) else {
                    outcomes.push(refused);
                    continue;
                };
                let huntable = mob.hp > 0
                    && mob.position.zone == strike.from.zone
                    // (A rare boss only for the bots sent against it.)
                    && if self.is_boss(mob.id) {
                        strike.raid && self.ai.lock().unwrap().boss_target(mob)
                    } else {
                        self.ai.lock().unwrap().huntable(mob)
                    }
                    && f32::from(mob.position.x.abs_diff(strike.from.x))
                        .hypot(f32::from(mob.position.z.abs_diff(strike.from.z)))
                        <= (strike.reach + 2.0) * 10.0;
                if !huntable {
                    outcomes.push(refused);
                    continue;
                }
                let amount = match strike.power {
                    Some(power) => self.natural_damage_roll(mob, &power, strike.bot, now),
                    None => strike.amount,
                };
                let damage = amount.min(mob.hp);
                let natural_boss = if damage == mob.hp {
                    match self.boss_death(mob.id, now) {
                        Ok(boss) => boss,
                        Err(_) => {
                            outcomes.push(refused);
                            continue;
                        }
                    }
                } else {
                    false
                };
                mob.hp -= damage;
                *mob.damage_by.entry(format!("#{}", strike.bot)).or_default() += damage;
                let dead = mob.hp == 0;
                let health = (mob.maximum(), mob.hp);
                // (Before a death counts the next life.)
                let struck = (damage > 0).then(|| mob.struck(""));
                if dead {
                    events.extend(self.finish_death(mob, now, natural_boss));
                } else {
                    if let Some((percent, ms)) = strike.slow {
                        mob.speed_percent = percent;
                        mob.slow_until = now + ms;
                    }
                    provoked.push((strike.target, strike.bot));
                }
                outcomes.push(BotOutcome {
                    bot: strike.bot,
                    target: strike.target,
                    damage,
                    dead,
                    refused: false,
                    health,
                    struck,
                });
            }
        }
        if !provoked.is_empty() {
            let mut ai = self.ai.lock().unwrap();
            for (mob, bot) in provoked {
                ai.provoke(mob, bot);
            }
        }
        for event in events {
            let _ = self.events.send(event);
        }
        outcomes
    }
    pub fn incoming(&self, id: u16) -> Vec<ai::Strike> {
        self.ai.lock().unwrap().take(id)
    }
    /// Marks invaded homeland zones (`op invade`; war invasions will call it);
    /// their guards and towers then attack enemy-nation players. Not persisted.
    /// Whether Mage Armor of a `nation` player can reflect onto this NPC.
    /// Original NPC type of a live entity (for example 12 = patrol guard).
    pub(crate) fn kind(&self, id: u16) -> Option<u8> {
        self.inner
            .lock()
            .unwrap()
            .mobs
            .get(&id)
            .and_then(|m| m.definition.as_ref().map(|d| d.kind))
    }
    pub(crate) fn reflectable(&self, id: u16, nation: u8) -> bool {
        self.inner
            .lock()
            .unwrap()
            .mobs
            .get(&id)
            .is_some_and(|m| self.affectable(m, Some(nation)))
    }
    /// Whether the zone is marked invaded (hunters stay in town then).
    pub(crate) fn guards_invaded(&self, zone: u8) -> bool {
        self.ai.lock().unwrap().is_invaded(zone)
    }
    pub(crate) fn set_guard_invaded(&self, zone: u8, invaded: bool) {
        self.ai.lock().unwrap().set_invaded(zone, invaded);
    }
    /// Whether a player of `nation` may attack, debuff or reflect onto this
    /// entity. Guards and towers are open only to enemy-nation players in zones
    /// where guards attack players (PvP zones and invaded homelands).
    fn affectable(&self, mob: &Mob, nation: Option<u8>) -> bool {
        match mob.role {
            Role::Monster => true,
            Role::Guard => {
                let guard = mob.definition.as_ref().map_or(0, |s| s.nation);
                nation.is_some_and(|n| guard != 0 && n != guard)
                    && self
                        .ai
                        .lock()
                        .unwrap()
                        .guards_hostile_to_players(mob.position.zone)
            }
        }
    }
    /// Nation of an online player by name.
    fn owner_nation(&self, owner: Option<&str>) -> Option<u8> {
        let hub = self.social.as_ref()?.lock().unwrap();
        let id = hub.named(owner?)?;
        Some(hub.players[&id].s.character.nation())
    }
    pub fn forget(&self, id: u16) {
        self.ai.lock().unwrap().remove(id);
    }

    #[cfg(test)]
    pub fn target_attributes(&self, id: u16) -> (u32, u32) {
        let inner = self.inner.lock().unwrap();
        let mob = &inner.mobs[&id];
        (mob.maximum(), mob.defence())
    }
    pub fn curse(
        &self,
        id: u16,
        position: Position,
        range: f32,
        curse: Curse,
        owner: &str,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let attacker = self.attacker(Some(owner));
        let mut inner = self.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&id).ok_or("Unknown combat target.")?;
        let nation = match mob.role {
            Role::Guard => self.owner_nation(Some(owner)),
            Role::Monster => None,
        };
        if mob.position.zone != position.zone || mob.hp == 0 || !self.affectable(mob, nation) {
            return Err("The target is unavailable.");
        }
        if !permits(
            mob.event.restriction,
            attacker,
            self.siege_registered.lock().unwrap().as_deref(),
        ) {
            return Err("You cannot attack this target.");
        }
        if f32::from(mob.position.x.abs_diff(position.x))
            .hypot(f32::from(mob.position.z.abs_diff(position.z)))
            > (range + 2.0) * 10.0
        {
            return Err("The target is too far away.");
        }
        // Category 6 (item speed curses) carries a speed percent up to 200.
        let max_percent = if curse.category == 6 { 200 } else { 100 };
        if !matches!(curse.category, 1 | 2 | 4 | 5 | 6 | 7)
            || !(1..=max_percent).contains(&curse.percent)
        {
            return Err("Unsupported NPC curse.");
        }
        // Superior Parasite (30% HP reduction) does not apply to unique/boss monsters.
        let is_boss = self
            .bosses
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|b| b.members().contains(&id));
        if curse.category == 1 && curse.percent <= 70 && is_boss {
            return Err("This skill does not apply to unique monsters.");
        }
        pay()?;
        if curse.category == 6 {
            // Speed curse: the same slow state as the Type 1/3 slow riders.
            let now = skills::now_ms();
            mob.speed_percent = curse.percent;
            mob.slow_until = now + curse.duration_ms;
        } else {
            mob.modifiers.insert(
                curse.category,
                Modifier {
                    percent: curse.percent,
                    until: skills::now_ms() + curse.duration_ms,
                },
            );
        }
        let before = mob.hp;
        mob.hp = mob.hp.min(mob.maximum());
        let event = Event {
            personal_hp: vec![(owner.to_owned(), -((before - mob.hp).min(32767) as i16))],
            zone: mob.position.zone,
            packet: mob.health(-((before - mob.hp).min(32767) as i16), false),
        };
        drop(inner);
        let _ = self.events.send(event);
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn curse_state(&self, id: u16) -> Vec<(u8, u16)> {
        let now = skills::now_ms();
        let inner = self.inner.lock().unwrap();
        let mut out: Vec<_> = inner.mobs[&id]
            .modifiers
            .iter()
            .filter(|(_, m)| now < m.until)
            .map(|(c, m)| (*c, m.percent))
            .collect();
        out.sort_unstable();
        out
    }
    #[cfg(test)]
    pub(crate) fn slow_state(&self, id: u16) -> (u16, bool) {
        let inner = self.inner.lock().unwrap();
        let mob = &inner.mobs[&id];
        (mob.speed_percent, skills::now_ms() < mob.slow_until)
    }
    pub fn stun(&self, id: u16, duration_ms: u64, nation: u8) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mob) = inner.mobs.get_mut(&id)
            && mob.hp > 0
            && self.affectable(mob, Some(nation))
        {
            mob.stunned_until = mob.stunned_until.max(skills::now_ms() + duration_ms);
        }
    }
    pub fn sleep(&self, id: u16, duration_ms: u64, nation: u8) {
        self.stun(id, duration_ms, nation);
    }
    pub fn provoke(&self, id: u16, player_id: u16, nation: u8) {
        let alive = self
            .inner
            .lock()
            .unwrap()
            .mobs
            .get(&id)
            .is_some_and(|m| m.hp > 0 && self.affectable(m, Some(nation)));
        if alive {
            self.ai.lock().unwrap().provoke(id, player_id);
        }
    }
    pub fn validate(
        &self,
        id: u16,
        position: Position,
        range: f32,
        nation: u8,
    ) -> Result<(), &'static str> {
        self.position_if_valid(id, position, range, nation)
            .map(|_| ())
    }
    pub fn position_if_valid(
        &self,
        id: u16,
        position: Position,
        range: f32,
        nation: u8,
    ) -> Result<Position, &'static str> {
        let inner = self.inner.lock().unwrap();
        let mob = inner.mobs.get(&id).ok_or("Unknown combat target.")?;
        if mob.position.zone != position.zone || mob.hp == 0 || !self.affectable(mob, Some(nation))
        {
            return Err("The target is unavailable.");
        }
        if f32::from(mob.position.x.abs_diff(position.x))
            .hypot(f32::from(mob.position.z.abs_diff(position.z)))
            > (range + 2.0) * 10.0
        {
            return Err("The target is too far away.");
        }
        Ok(mob.position)
    }
    /// Living, affectable entities around `center`. Border Defence War
    /// entities count only for casters of their own `room`; ordinary
    /// (room 0) entities count for everyone.
    pub fn area_targets(&self, center: Position, radius: f32, nation: u8, room: u16) -> Vec<u16> {
        let mut ids: Vec<_> = self
            .inner
            .lock()
            .unwrap()
            .mobs
            .values()
            .filter(|m| {
                m.hp > 0
                    && m.position.zone == center.zone
                    && (m.event.room == 0 || m.event.room == room)
                    && self.affectable(m, Some(nation))
                    && f32::from(m.position.x.abs_diff(center.x))
                        .hypot(f32::from(m.position.z.abs_diff(center.z)))
                        <= radius * 10.0
            })
            .map(|m| m.id)
            .collect();
        ids.sort_unstable();
        ids
    }
    pub fn load(game: &Path) -> anyhow::Result<Self> {
        let looks = Table::from_encrypted_bytes(&std::fs::read(game.join("Data/NPC_Looks.tbl"))?)?;
        anyhow::ensure!(
            looks
                .rows
                .iter()
                .any(|row| row.first() == Some(&CellValue::U32(100))),
            "missing training target appearance"
        );
        let mut mobs = HashMap::new();
        for (id, x, z, armor, name) in [
            (10000, 3250, 4000, 0, "Training Target"),
            (10001, 3280, 4030, 240, "Armored Target"),
            (10002, 3250, 4060, 500, "Heavy Armor Target"),
        ] {
            mobs.insert(
                id,
                Mob {
                    id,
                    resource: 100,
                    name: name.into(),
                    position: Position {
                        zone: 21,
                        x,
                        z,
                        y: 0,
                    },
                    level: 80,
                    hp: 25000,
                    max_hp: 25000,
                    armor,
                    respawn: 0,
                    next_regen: skills::now_ms() + 10000,
                    dots: Vec::new(),
                    speed_percent: 100,
                    slow_until: 0,
                    stunned_until: 0,
                    modifiers: HashMap::new(),
                    definition: None,
                    damage_by: HashMap::new(),
                    life: 0,
                    role: Role::Monster,
                    guarded: false,
                    defence_percent: 100,
                    event: EventMark::default(),
                },
            );
        }
        Ok(Self {
            social: None,
            bosses: Mutex::new(None),
            radii: crate::model_radius::Radii::load(game, &looks)?,
            appearances: looks
                .rows
                .iter()
                .filter_map(|r| match r.first() {
                    Some(CellValue::U32(id)) => Some(*id),
                    _ => None,
                })
                .collect(),
            loot: None,
            ai: Mutex::new(ai::Brain::default()),
            suppression: Mutex::new(crate::suppression::Rooms::default()),
            quest_kills: Mutex::new(HashMap::new()),
            experience: Mutex::new(HashMap::new()),
            natural: Mutex::default(),
            player_hits: Mutex::default(),
            natural_swings: std::sync::atomic::AtomicU64::new(1),
            inner: Mutex::new(Inner {
                mobs,
                rng: skills::now_ms().max(1),
            }),
            events: tokio::sync::broadcast::channel(4096).0,
            event_deaths: Mutex::new(Vec::new()),
            armed: Mutex::new(std::collections::HashSet::new()),
            restricted: std::sync::atomic::AtomicUsize::new(0),
            siege_registered: Mutex::new(None),
            evade: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn summon(
        &self,
        s: crate::population::Spawn,
        reserved: &std::collections::HashSet<u16>,
    ) -> anyhow::Result<u16> {
        self.summon_with(s, reserved, None, None, true)
    }

    /// One-life temporary entity. Its ID returns to the pool shortly after death
    /// or when its event despawns it. `model_checked` is false only for map
    /// objects whose look comes from the zone file instead of NPC_Looks.
    pub(crate) fn summon_with(
        &self,
        s: crate::population::Spawn,
        reserved: &std::collections::HashSet<u16>,
        tag: Option<EventTag>,
        restriction: Option<Restriction>,
        model_checked: bool,
    ) -> anyhow::Result<u16> {
        self.summon_in_room(s, reserved, tag, restriction, model_checked, 0)
    }

    /// [`World::summon_with`] for an entity seen only inside one Border
    /// Defence War room (`room` 0: everyone).
    pub(crate) fn summon_in_room(
        &self,
        mut s: crate::population::Spawn,
        reserved: &std::collections::HashSet<u16>,
        tag: Option<EventTag>,
        restriction: Option<Restriction>,
        model_checked: bool,
        room: u16,
    ) -> anyhow::Result<u16> {
        if model_checked {
            anyhow::ensure!(
                self.appearances.contains(&u32::from(s.appearance)),
                "This monster's model is absent from the original1453 client."
            );
            anyhow::ensure!(
                self.radii.monsters.contains_key(&s.appearance),
                "This monster's original character assets are missing or unsupported."
            );
        }
        anyhow::ensure!(
            s.hp > 0
                && s.size > 0
                && s.name.chars().count() <= 255
                && s.name.chars().all(|c| u32::from(c) <= 255),
            "Invalid monster template."
        );
        let mut inner = self.inner.lock().unwrap();
        let id = (30000..=32767)
            .find(|id| !reserved.contains(id) && !inner.mobs.contains_key(id))
            .ok_or_else(|| anyhow::anyhow!("Temporary monster IDs are all in use."))?;
        s.id = id;
        s.regen_type = 1;
        let mut mob = Mob::from_spawn(s, Role::Monster);
        mob.event = EventMark {
            tag,
            restriction,
            summoned: true,
            room,
            ..EventMark::default()
        };
        let event = Event {
            personal_hp: Vec::new(),
            zone: mob.position.zone,
            packet: mob.spawn(),
        };
        inner.mobs.insert(id, mob);
        self.recount(&inner);
        drop(inner);
        let _ = self.events.send(event);
        Ok(id)
    }

    fn recount(&self, inner: &Inner) {
        let count = inner
            .mobs
            .values()
            .filter(|m| m.event.restriction.is_some() || m.event.capture)
            .count();
        self.restricted
            .store(count, std::sync::atomic::Ordering::Relaxed);
    }

    /// Nation, clan and event room of a named attacker, only while restricted
    /// entities exist. The room is 0 while that Border Defence War room is not
    /// fighting, so its monuments (present from the room's start) cannot be
    /// damaged during the preparation.
    fn attacker(&self, owner: Option<&str>) -> Option<Attacker> {
        if self.restricted.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        let hub = self.social.as_ref()?.lock().unwrap();
        let id = hub.named(owner?)?;
        let s = &hub.players[&id].s;
        let room = if hub.events.gates.bdw_fighting(s.event_room)
            && !crate::pvp::blinking(s, crate::skills::now_ms())
        {
            s.event_room
        } else {
            0
        };
        Some((s.character.nation(), s.clan.id, room, s.clan.alliance))
    }

    /// Turns static NPCs into one-life combat entities with their existing IDs.
    /// Returns the armed IDs with their nation.
    pub(crate) fn arm(
        &self,
        spawns: Vec<crate::population::Spawn>,
        tag: EventTag,
        capture: bool,
    ) -> Vec<(u16, u8)> {
        self.arm_entities(spawns, tag, capture, Role::Monster)
    }

    pub(crate) fn arm_guards(&self, spawns: Vec<crate::population::Spawn>) {
        self.arm_entities(spawns, EventTag::War, false, Role::Guard);
    }

    /// Arms passive nation NPCs (never attack or move; they keep their
    /// respawn rule) under `tag`; only enemy-nation players can damage them.
    pub(crate) fn arm_passive(&self, spawns: Vec<crate::population::Spawn>, tag: EventTag) {
        self.arm_entities(spawns, tag, false, Role::Guard);
    }

    fn arm_entities(
        &self,
        spawns: Vec<crate::population::Spawn>,
        tag: EventTag,
        capture: bool,
        role: Role,
    ) -> Vec<(u16, u8)> {
        let mut inner = self.inner.lock().unwrap();
        let mut armed = self.armed.lock().unwrap();
        let mut result = Vec::new();
        for mut s in spawns {
            if inner.mobs.contains_key(&s.id) {
                continue;
            }
            if role == Role::Monster {
                s.regen_type = 1;
            }
            let nation = s.nation;
            let mut mob = Mob::from_spawn(s, role);
            mob.event = EventMark {
                tag: Some(tag),
                restriction: matches!(nation, 1 | 2).then_some(Restriction::Nation(nation)),
                capture,
                ..EventMark::default()
            };
            armed.insert(mob.id);
            result.push((mob.id, nation));
            inner.mobs.insert(mob.id, mob);
        }
        drop(armed);
        self.recount(&inner);
        result
    }

    /// Removes every entity of an event. Temporary entities leave client view;
    /// armed static NPCs revert to their static entries.
    pub(crate) fn despawn_event(&self, tag: EventTag) -> usize {
        self.despawn_matching(tag, None, None)
    }

    /// Sets the share of armor and resistances that applies to an event
    /// room's entities (Border Defence War monuments). Returns how many changed.
    pub(crate) fn set_room_defence(&self, tag: EventTag, room: u16, percent: u16) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let mut changed = 0;
        for mob in inner
            .mobs
            .values_mut()
            .filter(|m| m.event.tag == Some(tag) && m.event.room == room)
        {
            mob.defence_percent = percent;
            changed += 1;
        }
        changed
    }

    /// Removes one Border Defence War room's entities of an event.
    pub(crate) fn despawn_room(&self, tag: EventTag, room: u16) -> usize {
        self.despawn_matching(tag, Some(room), None)
    }

    /// Removes the entities of an event standing in one zone.
    pub(crate) fn despawn_zone(&self, tag: EventTag, zone: u8) -> usize {
        self.despawn_matching(tag, None, Some(zone))
    }

    fn despawn_matching(&self, tag: EventTag, room: Option<u16>, zone: Option<u8>) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let ids: Vec<u16> = inner
            .mobs
            .values()
            .filter(|m| {
                m.event.tag == Some(tag)
                    && room.is_none_or(|r| m.event.room == r)
                    && zone.is_none_or(|z| m.position.zone == z)
            })
            .map(|m| m.id)
            .collect();
        let mut events = Vec::new();
        let mut armed = self.armed.lock().unwrap();
        let mut ai = self.ai.lock().unwrap();
        for id in &ids {
            let mob = inner.mobs.remove(id).unwrap();
            armed.remove(id);
            ai.forget_mob(*id);
            if mob.event.summoned {
                let mut out = vec![0x0a, 2];
                out.extend(id.to_le_bytes());
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: out,
                });
            } else if mob.hp == 0 {
                // A static NPC killed while armed stays a corpse on clients:
                // clear it and show the restored static NPC.
                let mut out = vec![0x0a, 2];
                out.extend(id.to_le_bytes());
                for packet in [out, mob.spawn()] {
                    events.push(Event {
                        personal_hp: Vec::new(),
                        zone: mob.position.zone,
                        packet,
                    });
                }
            }
        }
        drop(ai);
        drop(armed);
        // Deaths not yet reported belong to the despawned run (a death in the
        // same tick as the run's end is dropped with it).
        self.event_deaths.lock().unwrap().retain(|death| {
            death.tag != tag || (room.is_some() || zone.is_some()) && !ids.contains(&death.id)
        });
        self.recount(&inner);
        drop(inner);
        for event in events {
            let _ = self.events.send(event);
        }
        ids.len()
    }

    pub(crate) fn event_alive(&self, tag: EventTag) -> usize {
        self.inner
            .lock()
            .unwrap()
            .mobs
            .values()
            .filter(|m| m.event.tag == Some(tag) && m.hp > 0)
            .count()
    }

    pub(crate) fn take_event_deaths(&self) -> Vec<EventDeath> {
        std::mem::take(&mut *self.event_deaths.lock().unwrap())
    }

    /// Static NPC IDs currently replaced by combat entities.
    pub(crate) fn armed_ids(&self) -> std::collections::HashSet<u16> {
        self.armed.lock().unwrap().clone()
    }

    /// A monument changes nation and look instead of dying. Without a known
    /// capturing nation it is restored unchanged; it never stays dead.
    fn capture(&self, mob: &mut Mob, killer: Option<&String>) -> Vec<Event> {
        let online = killer.and_then(|name| {
            let hub = self.social.as_ref()?.lock().unwrap();
            let id = hub.named(name)?;
            Some(hub.players[&id].s.character.nation())
        });
        let nation = online
            .or(mob.event.last_attacker.map(|(nation, _)| nation))
            .filter(|n| matches!(n, 1 | 2));
        mob.hp = mob.max_hp;
        mob.respawn = 0;
        mob.damage_by.clear();
        mob.dots.clear();
        if let (Some(nation), Some(tag), Some(definition)) =
            (nation, mob.event.tag, mob.definition.as_mut())
        {
            let before = definition.nation;
            definition.nation = nation;
            mob.resource = if nation == 1 { 14003 } else { 14004 };
            mob.event.restriction = Some(Restriction::Nation(nation));
            self.event_deaths.lock().unwrap().push(EventDeath {
                tag,
                id: mob.id,
                prototype: definition.prototype,
                nation: before,
                killer: killer.cloned(),
                captured_by: Some(nation),
                attacker: mob.event.last_attacker,
            });
        }
        let mut out = vec![0x0a, 2];
        out.extend(mob.id.to_le_bytes());
        vec![
            Event {
                personal_hp: Vec::new(),
                zone: mob.position.zone,
                packet: out,
            },
            Event {
                personal_hp: Vec::new(),
                zone: mob.position.zone,
                packet: mob.spawn(),
            },
        ]
    }

    pub fn load_population(&self, db: &rusqlite::Connection, game: &Path) -> anyhow::Result<()> {
        let definitions = crate::population::load(db, game)?;
        *self.suppression.lock().unwrap() = crate::suppression::Rooms::load(&definitions);
        let bosses = crate::bosses::Scheduler::load(db, &definitions, skills::now_ms())?;
        let controlled = bosses.members();
        let active = bosses.active();
        let mut inner = self.inner.lock().unwrap();
        let mut guards = 0;
        for s in definitions
            .into_iter()
            .filter(|s| s.monster || crate::population::simulated_guard(s))
        {
            anyhow::ensure!(
                !inner.mobs.contains_key(&s.id),
                "duplicate world entity {}",
                s.id
            );
            let role = if s.monster {
                Role::Monster
            } else {
                guards += 1;
                Role::Guard
            };
            inner.mobs.insert(s.id, Mob::from_spawn(s, role));
        }
        // Guards never engage rare-boss candidates; suppression rooms and
        // one-life spawns are excluded by zone and regen type in the AI.
        self.ai.lock().unwrap().exempt = controlled.clone();
        for id in &controlled {
            let mob = inner.mobs.get_mut(id).unwrap();
            mob.hp = 0;
            mob.respawn = u64::MAX;
        }
        for s in active {
            let mob = inner.mobs.get_mut(&s.id).unwrap();
            mob.position = s.position;
            mob.hp = mob.max_hp;
            mob.respawn = 0;
        }
        *self.bosses.lock().unwrap() = Some(bosses);
        tracing::info!(
            monsters = inner.mobs.len() - guards,
            guards,
            "world combat population loaded"
        );
        Ok(())
    }

    #[cfg(test)]
    pub fn spawns(&self, zone: u8) -> Vec<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        let mut mobs: Vec<_> = inner
            .mobs
            .values()
            .filter(|m| m.position.zone == zone && m.hp > 0)
            .collect();
        mobs.sort_by_key(|m| m.id);
        mobs.into_iter().map(Mob::spawn).collect()
    }

    /// Living entities in view of `position`; Border Defence War entities
    /// only for viewers of their `room` (see [`crate::events::room_visible`]).
    #[cfg(test)]
    pub fn nearby_spawns(&self, position: Position, room: u16) -> Vec<Vec<u8>> {
        self.nearby_spawns_for(position, room, (0, 0))
    }
    /// [`Self::nearby_spawns`] with per-viewer clan-restricted entity nations.
    pub fn nearby_spawns_for(&self, position: Position, room: u16, clan: Viewer) -> Vec<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        let mut mobs: Vec<_> = inner
            .mobs
            .values()
            .filter(|m| {
                m.hp > 0
                    && crate::events::room_visible(m.event.room, room)
                    && crate::population::same_region_view(m.position, position)
            })
            .collect();
        mobs.sort_by_key(|m| m.id);
        mobs.into_iter().map(|m| m.spawn_for(clan)).collect()
    }
    /// Rewrites a broadcast spawn record (`0x0A 01`) for one viewer.
    pub(crate) fn personalize_spawn(&self, packet: &mut [u8], clan: Viewer) {
        if packet.len() < 20 || packet[..2] != [0x0a, 1] {
            return;
        }
        let id = u16::from_le_bytes([packet[2], packet[3]]);
        if let Some(mob) = self.inner.lock().unwrap().mobs.get(&id) {
            let personal = mob.spawn_for(clan);
            if personal.len() == packet.len() {
                packet.copy_from_slice(&personal);
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn respawn_and_position_for_test(&self, id: u16) -> (u64, Position) {
        let inner = self.inner.lock().unwrap();
        (inner.mobs[&id].respawn, inner.mobs[&id].position)
    }
    #[cfg(test)]
    pub(crate) fn set_dead_for_test(&self, id: u16) {
        if let Some(mob) = self.inner.lock().unwrap().mobs.get_mut(&id) {
            mob.hp = 0;
        }
    }
    /// Dead monsters (corpses awaiting respawn) in view of `position`. A
    /// region refresh keeps them on the client: removing the NPC also removes
    /// its loot bundle, so a corpse leaves only when out of view or respawned.
    pub fn corpses_in_view(&self, position: Position, room: u16) -> Vec<u16> {
        let inner = self.inner.lock().unwrap();
        let mut ids: Vec<u16> = inner
            .mobs
            .values()
            .filter(|m| {
                m.hp == 0
                    && crate::events::room_visible(m.event.room, room)
                    && crate::population::same_region_view(m.position, position)
            })
            .map(|m| m.id)
            .collect();
        ids.sort_unstable();
        ids
    }
    pub fn visible_from(&self, id: u16, position: Position, room: u16) -> bool {
        self.inner.lock().unwrap().mobs.get(&id).is_some_and(|m| {
            m.hp > 0
                && crate::events::room_visible(m.event.room, room)
                && crate::population::same_region_view(m.position, position)
        })
    }

    pub fn slow(&self, id: u16, percent: u16, duration: u64, refresh: bool, nation: u8) {
        let now = skills::now_ms();
        if let Some(mob) = self.inner.lock().unwrap().mobs.get_mut(&id)
            && mob.hp > 0
            && self.affectable(mob, Some(nation))
            && (refresh || now >= mob.slow_until)
        {
            mob.speed_percent = percent;
            mob.slow_until = now + duration;
        }
    }

    pub(crate) fn reflect(
        &self,
        id: u16,
        position: Position,
        amount: u16,
        element: u8,
        owner: &str,
    ) -> Result<Hit, &'static str> {
        let resistance = {
            let inner = self.inner.lock().unwrap();
            let mob = inner
                .mobs
                .get(&id)
                .ok_or("Reflection target unavailable.")?;
            let nation = match mob.role {
                Role::Guard => self.owner_nation(Some(owner)),
                Role::Monster => None,
            };
            if mob.hp == 0 || mob.position.zone != position.zone || !self.affectable(mob, nation) {
                return Err("Reflection target unavailable.");
            }
            mob.resistance(element)
        };
        let reflected = ((230 * u32::from(amount) / (u32::from(resistance) + 250)) / 100 * 25)
            .min(32767) as u16;
        self.reflect_flat(id, position, reflected, owner)
    }

    /// Unreduced reflected damage (equipment mirror) from player `owner`.
    pub(crate) fn reflect_flat(
        &self,
        id: u16,
        position: Position,
        reflected: u16,
        owner: &str,
    ) -> Result<Hit, &'static str> {
        self.hit_owned(
            id,
            Attack {
                position,
                range: 100.0,
                attack: 0,
                percent: 0,
                extra: 0,
                skill: true,
                drain_percent: 0,
                arrow: false,
                penetrate: false,
                hit: None,
                magic: Some(MagicDamage {
                    element: 0,
                    first: reflected,
                    over_time: 0,
                    duration: 0,
                    charisma: 0,
                    bonus: 0,
                    raw_over_time: false,
                    raw_first: true,
                }),
            },
            Some(owner),
            || Ok(()),
        )
    }

    /// HP a monster absorbs or drains from a player with its spell.
    pub(crate) fn heal(&self, id: u16, zone: u8, amount: u32) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mob) = inner.mobs.get_mut(&id)
            && mob.hp > 0
            && mob.player_targetable()
            && mob.position.zone == zone
        {
            mob.hp = mob.hp.saturating_add(amount).min(mob.max_hp);
        }
    }

    /// Owner rule: a Border Defence War monument is healed by players of its
    /// own nation in its room. Returns the new HP, or `None` when `id` is not
    /// a living allied monument there.
    pub(crate) fn heal_monument(
        &self,
        id: u16,
        (caster, range): (crate::movement::Position, u16),
        nation: u8,
        room: u16,
        amount: u32,
    ) -> Option<u32> {
        let mut inner = self.inner.lock().unwrap();
        let mob = inner.mobs.get_mut(&id)?;
        let allied = matches!(
            mob.event.restriction,
            Some(Restriction::Room { nation: n, room: r }) if n == nation && r == room && room != 0
        );
        if !allied || mob.hp == 0 || !crate::social::near(caster, mob.position, range) {
            return None;
        }
        mob.hp = mob.hp.saturating_add(amount).min(mob.max_hp);
        Some(mob.hp)
    }

    pub fn health(&self, id: u16, zone: u8) -> Option<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        inner
            .mobs
            .get(&id)
            .filter(|m| m.position.zone == zone)
            .map(|m| m.health(0, true))
    }

    #[cfg(test)]
    pub fn hit(
        &self,
        id: u16,
        attack: Attack,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        self.hit_owned(id, attack, None, pay)
    }
    pub fn hit_owned(
        &self,
        id: u16,
        attack: Attack,
        owner: Option<&str>,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        self.hit_with_body(id, attack, owner, pay, None, None, [0; 4], None)
    }
    /// Like `hit_owned`, adding the attacker's equipped elemental bonus damage.
    pub(crate) fn hit_owned_elemental(
        &self,
        id: u16,
        attack: Attack,
        owner: Option<&str>,
        elemental: [u16; 4],
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        self.hit_with_body(id, attack, owner, pay, None, None, elemental, None)
    }
    /// Like `hit_owned_elemental`, with the caster's accuracy for skill hit rolls.
    pub(crate) fn hit_owned_accurate(
        &self,
        id: u16,
        attack: Attack,
        owner: Option<&str>,
        elemental: [u16; 4],
        accuracy: f32,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        self.hit_with_body(
            id,
            attack,
            owner,
            pay,
            None,
            None,
            elemental,
            Some(accuracy),
        )
    }
    #[cfg(test)]
    pub(crate) fn hit_basic_owned(
        &self,
        id: u16,
        attack: Attack,
        owner: Option<&str>,
        race: u8,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        self.hit_with_body(
            id,
            attack,
            owner,
            pay,
            Some((race, None)),
            None,
            [0; 4],
            None,
        )
    }
    pub(crate) fn hit_session_owned(
        &self,
        id: u16,
        attack: Attack,
        s: &crate::world_entry::Session,
        basic: bool,
        pay: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<Hit, &'static str> {
        let attack_hit = attack.hit.is_some();
        self.hit_with_body(
            id,
            attack,
            Some(&s.character.name),
            pay,
            if basic {
                Some((s.character.race, Some(crate::transformation::appearance(s))))
            } else {
                None
            },
            Some(&s.movement),
            s.combat.elemental,
            (basic || attack_hit).then(|| crate::pvp::basic_accuracy(s)),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn hit_with_body(
        &self,
        id: u16,
        attack: Attack,
        owner: Option<&str>,
        pay: impl FnOnce() -> Result<(), &'static str>,
        race: Option<(u8, Option<u32>)>,
        motion: Option<&crate::movement::Validator>,
        elemental: [u16; 4],
        accuracy: Option<f32>,
    ) -> Result<Hit, &'static str> {
        let Attack {
            position,
            range,
            attack,
            percent,
            extra,
            skill,
            drain_percent,
            arrow,
            penetrate,
            hit: skill_hit,
            magic,
        } = attack;
        let attacker = self.attacker(owner);
        let mut inner = self.inner.lock().unwrap();
        inner.rng ^= inner.rng << 13;
        inner.rng ^= inner.rng >> 7;
        inner.rng ^= inner.rng << 17;
        let random = inner.rng;
        let mob = inner.mobs.get_mut(&id).ok_or("Unknown combat target.")?;
        let nation = match mob.role {
            Role::Guard => self.owner_nation(owner),
            Role::Monster => None,
        };
        if mob.position.zone != position.zone || mob.hp == 0 || !self.affectable(mob, nation) {
            return Err("The target is unavailable.");
        }
        if !permits(
            mob.event.restriction,
            attacker,
            self.siege_registered.lock().unwrap().as_deref(),
        ) {
            return Err("You cannot attack this target.");
        }
        if mob.event.tag.is_some()
            && let Some((nation, clan, ..)) = attacker
        {
            mob.event.last_attacker = Some((nation, clan));
        }
        let position = motion.map_or(position, |m| {
            m.combat_position(position, mob.position, std::time::Instant::now())
        });
        let dx = (f32::from(mob.position.x) - f32::from(position.x)) / 10.0;
        let dz = (f32::from(mob.position.z) - f32::from(position.z)) / 10.0;
        let body = race
            .and_then(|(race, form)| {
                let player = self.radii.player(race, form)?;
                let target = self.radii.monsters.get(&mob.resource)?;
                let scale = mob
                    .definition
                    .as_ref()
                    .map_or(1.0, |s| f32::from(s.size) / 100.0);
                Some((player + target * scale) / 2.0)
            })
            .unwrap_or(2.0);
        let limit = if race.is_some() {
            basic_reach(range, body)
        } else {
            range + body
        };
        if dx.hypot(dz) > limit {
            tracing::info!(
                target = id,
                player_x = position.x,
                player_z = position.z,
                target_x = mob.position.x,
                target_z = mob.position.z,
                distance = dx.hypot(dz),
                limit,
                "combat range rejected"
            );
            return Err("The target is too far away.");
        }
        pay()?;
        // Known 1453 `Unit::GetDamage`: a basic hit rolls the attacker's hit rate
        // against the monster's evasion; a miss deals nothing. Monsters without
        // evasion data keep always hitting.
        let evade = mob
            .definition
            .as_ref()
            .and_then(|d| self.evade.lock().unwrap().get(&d.prototype).copied());
        // Known 1453 skill rolls: a miss loses the physical part only (flat
        // Type 1 bonus and elemental/magic parts still land).
        let skill_missed = skill_hit.is_some_and(|h| {
            let mut seed = random ^ 0x9E37_79B9_7F4A_7C15;
            !crate::pvp::skill_lands(h, accuracy, evade, &mut seed)
        });
        if skill_hit.is_none()
            && let Some(numerator) = accuracy
            && let Some(evade) = evade
        {
            let mut seed = random;
            if !crate::pvp::hit_rate_tier(numerator / evade.max(0.001), &mut seed) {
                return Ok(Hit {
                    damage: 0,
                    dead: false,
                    wear: 0,
                });
            }
        }
        let amount = if drain_percent > 0 {
            ((u64::from(mob.hp) * u64::from(drain_percent) / 100) as u32).max(1)
        } else {
            let base = if penetrate {
                u32::from(attack)
            } else {
                u32::from(attack) * 200 / (mob.defence() + 240)
            };
            let hit = if skill_missed {
                0
            } else {
                base * u32::from(percent) / 100
            };
            let roll = (random % (u64::from(hit) + 1)) as f32;
            let physical = if arrow {
                0.6 * hit as f32 + roll + 0.99
            } else if skill_missed {
                0.0
            } else if skill {
                hit as f32 + 0.3 * roll + 0.99
            } else {
                0.85 * hit as f32 + 0.3 * roll
            };
            physical as u32 + u32::from(extra)
        };
        let magic_damage = magic.map_or(0, |magic| {
            if magic.raw_first {
                magic.first
            } else {
                magic.sample(magic.first, random >> 16, mob.resistance(magic.element))
            }
        });
        let amount = amount.saturating_add(u32::from(magic_damage));
        // Known 1453 equipment elemental bonus, reduced by the monster's
        // matching resistance; physical hits and staff (non-raw) magic only.
        let amount = if drain_percent == 0
            && (attack > 0 || magic.is_some_and(|m| !m.raw_first && m.first > 0))
        {
            amount.saturating_add(crate::combat::elemental_bonus(
                elemental,
                [
                    mob.resistance(1),
                    mob.resistance(2),
                    mob.resistance(3),
                    mob.resistance(6),
                ],
            ))
        } else {
            amount
        };
        let damage = if drain_percent > 0 {
            amount
        } else {
            amount.min(32767)
        }
        .min(mob.hp);
        if let Some(magic) = magic
            && magic.over_time > 0
            && magic.duration >= 2
            && (attack == 0 || damage > 0)
            && mob.dots.len() < 64
        {
            let count = magic.duration / 2;
            mob.dots.push(Dot {
                owner: owner.map(str::to_owned),
                amount: if magic.raw_over_time {
                    magic.over_time
                } else {
                    magic.sample(magic.over_time, random >> 32, mob.resistance(magic.element))
                } / u16::from(count),
                remaining: count,
                next: skills::now_ms() + 2000,
            });
        }
        let now = skills::now_ms();
        let natural_boss = if damage == mob.hp {
            self.boss_death(id, now)?
        } else {
            false
        };
        mob.hp -= damage;
        if damage > 0
            && mob.hp > 0
            && magic.is_some_and(|m| m.element == 3 && !m.raw_first)
            && skills::now_ms() >= mob.stunned_until
            && (random >> 48) % 100 < u64::from(lightning_stun_chance(mob.resistance(3)))
        {
            mob.stunned_until = skills::now_ms() + 2000;
        }
        if let Some(owner) = owner {
            *mob.damage_by.entry(owner.to_owned()).or_default() += damage;
            if damage > 0 {
                self.record_hit(mob, owner);
            }
        }
        let dead = mob.hp == 0;
        let health = mob.health(-(damage.min(32767) as i16), false);
        let zone = mob.position.zone;
        let deaths = if dead {
            self.finish_death(mob, now, natural_boss)
        } else {
            Vec::new()
        };
        drop(inner);
        let _ = self.events.send(Event {
            personal_hp: owner
                .map(|name| vec![(name.to_owned(), -(damage.min(32767) as i16))])
                .unwrap_or_default(),
            zone,
            packet: health,
        });
        for event in deaths {
            let _ = self.events.send(event);
        }
        Ok(Hit {
            damage,
            dead,
            wear: amount,
        })
    }
    /// Sets the clans allowed to damage the siege artifact (`None` lifts the rule).
    pub(crate) fn set_siege_registered(&self, clans: Option<Vec<u16>>) {
        *self.siege_registered.lock().unwrap() = clans;
    }
    pub(crate) fn suppression_deadline(&self, zone: u8) -> Option<u64> {
        self.suppression.lock().unwrap().deadline(zone)
    }
    /// Shared death bookkeeping for player hits, damage over time and guard
    /// strikes. The caller has already scheduled any natural-boss timer and set
    /// `hp` to zero. Returns the death, gate-out and loot packets in order.
    fn finish_death(&self, mob: &mut Mob, now: u64, natural_boss: bool) -> Vec<Event> {
        mob.event.dead_since = now;
        mob.life = mob.life.wrapping_add(1);
        if let Some(tag) = mob.event.tag {
            let killer = mob
                .reward_damage()
                .into_iter()
                .max_by_key(|(_, damage)| *damage)
                .map(|(name, _)| name);
            if mob.event.capture {
                let events = self.capture(mob, killer.as_ref());
                return events;
            }
            self.event_deaths.lock().unwrap().push(EventDeath {
                tag,
                id: mob.id,
                prototype: mob.definition.as_ref().map_or(0, |s| s.prototype),
                nation: mob.definition.as_ref().map_or(0, |s| s.nation),
                killer,
                captured_by: None,
                attacker: mob.event.last_attacker,
            });
        }
        mob.respawn = if natural_boss {
            u64::MAX
        } else {
            mob.respawn_at(now)
        };
        mob.dots.clear();
        let zone = mob.position.zone;
        let event = |packet| Event {
            personal_hp: Vec::new(),
            zone,
            packet,
        };
        let mut events = vec![event(crate::social::death_packet(mob.id).to_vec())];
        // A killed guard, tower or armed service NPC pays XP and NP from its
        // prototype (damage-share credit), but no loot or quest credit.
        let guard = mob.role == Role::Guard;
        self.quest_death(mob, now, !guard);
        if guard {
            return events;
        }
        events.extend(mob.gate_out().map(event));
        events.extend(self.drop(mob, now).map(event));
        events
    }
    /// Applies guard swings under the world lock. Each strike is re-validated
    /// so a monster killed earlier in the same tick is finalised only once.
    fn apply_guard_strikes(
        &self,
        inner: &mut Inner,
        strikes: Vec<ai::GuardStrike>,
        now: u64,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        for strike in strikes {
            let Some(guard) = inner
                .mobs
                .get(&strike.guard)
                .filter(|g| g.role == Role::Guard && g.hp > 0)
                .map(|g| g.position)
            else {
                continue;
            };
            let Some(mob) = inner.mobs.get_mut(&strike.target) else {
                continue;
            };
            if mob.role != Role::Monster
                || mob.hp == 0
                || mob.position.zone != guard.zone
                || f32::from(mob.position.x.abs_diff(guard.x))
                    .hypot(f32::from(mob.position.z.abs_diff(guard.z)))
                    > (strike.reach + 2.0) * 10.0
            {
                continue;
            }
            let damage = strike.amount.min(mob.hp);
            let natural_boss = if damage == mob.hp {
                match self.boss_death(mob.id, now) {
                    Ok(boss) => boss,
                    Err(_) => continue,
                }
            } else {
                false
            };
            mob.hp -= damage;
            if damage > 0 {
                mob.guarded = true;
            }
            let result = if mob.hp == 0 { 2 } else { u8::from(damage > 0) };
            let mut packet = vec![0x08, 1, result];
            packet.extend(strike.guard.to_le_bytes());
            packet.extend(strike.target.to_le_bytes());
            events.push(Event {
                personal_hp: Vec::new(),
                zone: mob.position.zone,
                packet,
            });
            if damage > 0 {
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: mob.health(-(damage.min(32767) as i16), false),
                });
            }
            if mob.hp == 0 {
                events.extend(self.finish_death(mob, now, natural_boss));
            }
        }
        events
    }
    /// Queues damage-share XP/NP credit and, when `quests`, quest kills.
    fn quest_death(&self, mob: &Mob, now: u64, quests: bool) {
        self.suppression.lock().unwrap().death(mob.id, now);
        if mob.guarded {
            // Guard-damaged kills grant no XP, NP or quest credit to anyone.
            return;
        }
        let npc = mob.role == Role::Guard
            || mob.definition.as_ref().is_some_and(|d| !d.monster)
            || (mob.event.tag.is_some() && !mob.event.summoned);
        let rewarded = mob.reward_damage();
        if !npc {
            self.queue_natural_credits(mob, &rewarded);
        }
        if rewarded.is_empty()
            && !self.social.as_ref().is_some_and(|hub| {
                // The bots of a party with a player share with it.
                let hub = hub.lock().unwrap();
                mob.hunters()
                    .iter()
                    .any(|&(id, _)| hub.bot_link.party_of_mate(id).is_some())
            })
        {
            // Only hunting bots (or nobody) damaged it: no credit for anyone.
            return;
        }
        if let (Some(hub), Some(definition)) = (&self.social, &mob.definition) {
            let hub = hub.lock().unwrap();
            let (credits, kills) = hub.death_with_bots(
                definition.prototype,
                mob.level,
                mob.position,
                &rewarded,
                mob.hunter_damage(),
                &mob.hunters(),
            );
            let mut pending = self.experience.lock().unwrap();
            for (owner, mut credit) in credits {
                credit.npc = npc;
                pending.entry(owner).or_default().push(credit);
            }
            drop(pending);
            if quests {
                let mut pending = self.quest_kills.lock().unwrap();
                for owner in kills {
                    pending.entry(owner).or_default().push(definition.prototype);
                }
            }
            return;
        }
        if let Some(definition) = &mob.definition {
            let total_damage: u64 =
                rewarded.values().map(|v| u64::from(*v)).sum::<u64>() + mob.hunter_damage();
            let mut credits = self.experience.lock().unwrap();
            for (owner, &damage) in &rewarded {
                if damage > 0 {
                    credits
                        .entry(owner.clone())
                        .or_default()
                        .push(ExperienceCredit {
                            party: None,
                            prototype: definition.prototype,
                            level: mob.level,
                            position: mob.position,
                            damage,
                            total_damage,
                            npc,
                        });
                }
            }
        }
        if quests
            && let (Some(definition), Some((owner, _))) = (
                mob.definition.as_ref(),
                rewarded.iter().max_by_key(|(_, damage)| *damage),
            )
        {
            self.quest_kills
                .lock()
                .unwrap()
                .entry(owner.clone())
                .or_default()
                .push(definition.prototype);
        }
    }
    pub fn take_quest_kills(&self, name: &str) -> Vec<u16> {
        self.quest_kills
            .lock()
            .unwrap()
            .remove(name)
            .unwrap_or_default()
    }
    pub fn take_experience(&self, name: &str) -> Vec<ExperienceCredit> {
        self.experience
            .lock()
            .unwrap()
            .remove(name)
            .unwrap_or_default()
    }
    /// Puts quest kills whose save failed back in front of newer credit, so
    /// the next drain retries them (bounded per character, oldest dropped).
    pub fn requeue_quest_kills(&self, name: &str, kills: Vec<u16>) {
        requeue(&self.quest_kills, name, kills);
    }
    pub fn requeue_experience(&self, name: &str, credits: Vec<ExperienceCredit>) {
        requeue(&self.experience, name, credits);
    }
    /// Characters with pending quest kills or experience credit.
    pub fn pending_owners(&self) -> Vec<String> {
        let mut names: Vec<String> = self.quest_kills.lock().unwrap().keys().cloned().collect();
        names.extend(self.experience.lock().unwrap().keys().cloned());
        names.sort_unstable();
        names.dedup();
        names
    }
    /// Whether one hunter did more damage than the best player, where a party
    /// counts as one candidate (like the owner rule of the loot). A tie goes
    /// to the player. Always false without hunter damage.
    fn hunter_won_loot(&self, mob: &Mob, rewarded: &HashMap<String, u32>) -> bool {
        let hunter = mob.top_hunter_damage();
        if hunter == 0 {
            return false;
        }
        u64::from(hunter) > self.best_candidate(mob, rewarded)
    }
    /// The best player or party damage (a party counts as one candidate; the
    /// bots of a player's bot party count for that player).
    fn best_candidate(&self, mob: &Mob, rewarded: &HashMap<String, u32>) -> u64 {
        match &self.social {
            Some(hub) => hub
                .lock()
                .unwrap()
                .top_candidate_damage_with_bots(rewarded, &mob.hunters()),
            None => rewarded.values().copied().map(u64::from).max().unwrap_or(0),
        }
    }
    /// A natural bot of a party with a player takes an item of its box (the
    /// squad puts it in its bag like any loot it won).
    pub(crate) fn give_natural_loot(&self, bot: u16, items: Vec<(u32, u16)>) {
        let mut queue = self.natural.lock().unwrap();
        queue.loot.push(NaturalLoot {
            bot,
            items,
            taken: true,
        });
        let extra = queue.loot.len().saturating_sub(MAX_NATURAL_QUEUE);
        queue.loot.drain(..extra);
    }
    /// Queues every natural bot's damage share of a dead monster.
    fn queue_natural_credits(&self, mob: &Mob, rewarded: &HashMap<String, u32>) {
        let Some(definition) = &mob.definition else {
            return;
        };
        let bots = mob.natural_damage();
        if bots.is_empty() {
            return;
        }
        let total = rewarded.values().map(|&n| u64::from(n)).sum::<u64>() + mob.hunter_damage();
        let (hunter_top, players_top) =
            (mob.top_hunter_damage(), self.best_candidate(mob, rewarded));
        let mut queue = self.natural.lock().unwrap();
        // One bot is the top dealer, for its party.
        let top_bot = best_bots(&bots, &queue.parties)
            .filter(|&(_, damage)| damage >= u64::from(hunter_top) && damage > players_top)
            .map(|(bot, _)| bot);
        for (bot, damage) in bots {
            queue.credits.push(NaturalCredit {
                bot,
                prototype: definition.prototype,
                level: mob.level,
                position: mob.position,
                damage,
                total_damage: total,
                top: Some(bot) == top_bot,
            });
        }
        let extra = queue.credits.len().saturating_sub(MAX_NATURAL_QUEUE);
        queue.credits.drain(..extra);
    }
    /// The damage of one natural bot swing by the player rules: a hit roll of
    /// its hit rate against the monster's evasion, then
    /// `attack * 200 / (defence + 240)` with the basic-hit spread.
    fn natural_damage_roll(&self, mob: &Mob, power: &Power, bot: u16, now: u64) -> u32 {
        let mut seed = now
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(u64::from(bot) << 20)
            .wrapping_add(u64::from(mob.hp))
            ^ self
                .natural_swings
                .fetch_add(0x2545_F491, std::sync::atomic::Ordering::Relaxed);
        seed ^= seed >> 29;
        seed = seed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        seed ^= seed >> 32;
        let elemental = crate::combat::elemental_bonus(
            power.elemental,
            [1, 2, 3, 6].map(|kind| mob.resistance(kind)),
        );
        if let Some(magic) = power.magic {
            // A spell always lands (as a player's does); a raw table amount
            // is not scaled.
            let amount = if magic.raw_first {
                magic.first
            } else {
                magic.sample(magic.first, seed >> 16, mob.resistance(magic.element))
            };
            // (Equipment elements join a scaled spell only, as a player's.)
            let extra = if !magic.raw_first && magic.first > 0 {
                elemental
            } else {
                0
            };
            return (u32::from(amount) + extra).max(1);
        }
        let evade = mob
            .definition
            .as_ref()
            .and_then(|d| self.evade.lock().unwrap().get(&d.prototype).copied());
        let lands = |mut roll: u64| {
            if let Some(hit) = power.hit {
                return crate::pvp::skill_lands(hit, Some(power.accuracy), evade, &mut roll);
            }
            evade
                .is_none_or(|e| crate::pvp::hit_rate_tier(power.accuracy / e.max(0.001), &mut roll))
        };
        let base = u32::from(power.attack) * 200 / (mob.defence() + 240);
        if power.arrows > 0 {
            // A miss loses the physical part of that arrow only.
            let one = base * u32::from(power.percent) / 100 / u32::from(power.arrows);
            return (1..=u64::from(power.arrows))
                .map(|n| {
                    let mut seed = seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    seed = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    seed ^= seed >> 31;
                    let hit = if lands(seed) { one } else { 0 };
                    let roll = ((seed >> 20) % (u64::from(hit) + 1)) as f32;
                    (0.6 * hit as f32 + roll + 0.99) as u32 + elemental
                })
                .sum();
        }
        let landed = lands(seed);
        if power.hit.is_some() {
            // A melee skill, as a player's: a miss loses the physical part.
            let hit = if landed {
                base * u32::from(power.percent) / 100
            } else {
                0
            };
            let roll = (seed % (u64::from(hit) + 1)) as f32;
            let physical = if landed {
                (hit as f32 + 0.3 * roll + 0.99) as u32
            } else {
                0
            };
            return physical + u32::from(power.extra) + elemental;
        }
        if !landed {
            return 0;
        }
        let hit = base * u32::from(power.percent) / 100;
        let roll = (seed % (u64::from(hit) + 1)) as f32;
        ((0.85 * hit as f32 + 0.3 * roll) as u32 + elemental).max(1)
    }
    /// Forgets what a natural bot logged out with: its pending credit and
    /// loot, and its damage on living monsters, so a new character that gets
    /// the same id never inherits them (the next kill then goes to whoever
    /// is still there).
    pub(crate) fn purge_natural(&self, ids: &[u16]) {
        if ids.is_empty() {
            return;
        }
        // Damage first: a kill landing between the two steps then finds no
        // key of these bots, and what it queued before is removed after.
        let keys: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
        {
            let mut inner = self.inner.lock().unwrap();
            for mob in inner.mobs.values_mut() {
                if !mob.damage_by.is_empty() {
                    mob.damage_by.retain(|k, _| !keys.contains(k));
                }
            }
        }
        let mut queue = self.natural.lock().unwrap();
        queue.credits.retain(|c| !ids.contains(&c.bot));
        queue.loot.retain(|l| !ids.contains(&l.bot));
    }
    /// Notes a player's damage for the spot claims (a leaf lock).
    fn record_hit(&self, mob: &Mob, owner: &str) {
        if mob.role != Role::Monster || owner.starts_with('#') {
            return;
        }
        // The bots' tick drains it; without one (no bots loaded) it stops here.
        let mut hits = self.player_hits.lock().unwrap();
        if hits.len() < MAX_PLAYER_HITS {
            hits.insert((owner.to_owned(), mob.id, mob.life), mob.struck(owner));
        }
    }
    /// Takes the players' monster hits since the last call.
    pub(crate) fn take_player_hits(&self) -> Vec<PlayerHit> {
        std::mem::take(&mut *self.player_hits.lock().unwrap())
            .into_values()
            .collect()
    }
    /// Notes who is in which bot party, for the damage of a party as a whole.
    pub(crate) fn set_bot_parties(&self, parties: HashMap<u16, u32>) {
        self.natural.lock().unwrap().parties = parties;
    }
    /// Takes what natural bots earned since the last call.
    pub(crate) fn take_natural(&self) -> (Vec<NaturalCredit>, Vec<NaturalLoot>) {
        let mut queue = self.natural.lock().unwrap();
        (
            std::mem::take(&mut queue.credits),
            std::mem::take(&mut queue.loot),
        )
    }
    /// The loot of one kill a natural bot won (rolled from the monster's
    /// real drop table).
    pub(crate) fn roll_bot_loot(&self, prototype: u16, nation: u8) -> Vec<(u32, u16)> {
        self.loot
            .as_ref()
            .map_or_else(Vec::new, |book| book.roll_for_bot(prototype, nation))
    }
    /// What the loot of one kill is worth on average (`loot::Book::worth`).
    pub(crate) fn loot_worth(&self, prototype: u16, price: &dyn Fn(u32) -> u64) -> u64 {
        self.loot
            .as_ref()
            .map_or(0, |book| book.worth(prototype, price))
    }
    /// A natural bot or its party, by the damage of all its bots together, that
    /// out-damaged every player (and party) takes the loot like players would:
    /// rolled here, delivered through the queue. Natural bots count as players
    /// for this, ahead of the other hunters.
    fn natural_loot(&self, mob: &Mob, rewarded: &HashMap<String, u32>, now: u64) -> bool {
        let best = best_bots(&mob.natural_damage(), &self.natural.lock().unwrap().parties);
        let Some((bot, damage)) = best else {
            return false;
        };
        let Some(definition) = &mob.definition else {
            return false;
        };
        if damage <= self.best_candidate(mob, rewarded) {
            return false;
        }
        let nation = match &self.social {
            Some(hub) => {
                let mut hub = hub.lock().unwrap();
                let Some(nation) = hub.hunters.get(&bot).map(|h| h.session.character.nation())
                else {
                    return false;
                };
                hub.hunter_pickups.insert(bot, (mob.position, now + 8_000));
                nation
            }
            None => 0,
        };
        let items = self.roll_bot_loot(definition.prototype, nation);
        if !items.is_empty() {
            let mut queue = self.natural.lock().unwrap();
            queue.loot.push(NaturalLoot {
                bot,
                items,
                taken: false,
            });
            let extra = queue.loot.len().saturating_sub(MAX_NATURAL_QUEUE);
            queue.loot.drain(..extra);
        }
        true
    }
    fn drop(&self, mob: &Mob, now: u64) -> Option<Vec<u8>> {
        if mob.guarded {
            return None;
        }
        let rewarded = mob.reward_damage();
        if self.natural_loot(mob, &rewarded, now) {
            return None;
        }
        if self.hunter_won_loot(mob, &rewarded) {
            // A hunter out-damaged every player (and party): it takes the
            // loot, so no box and no coins enter the economy. Resolve the
            // visual at this same decision, even on a player's killing blow.
            if let Some(hub) = &self.social
                && let Some((_, id)) = mob
                    .damage_by
                    .iter()
                    .filter_map(|(owner, &damage)| {
                        Some((damage, owner.strip_prefix('#')?.parse::<u16>().ok()?))
                    })
                    .max()
            {
                let mut hub = hub.lock().unwrap();
                if hub.hunters.contains_key(&id) {
                    hub.hunter_pickups.insert(id, (mob.position, now + 8_000));
                }
            }
            return None;
        }
        // A bot party with a player that out-damaged the rest owns the box
        // (as a real party would); else the top hitter, and so its party.
        let bots_owner = self.social.as_ref().and_then(|hub| {
            hub.lock()
                .unwrap()
                .bot_party_owner(&rewarded, &mob.hunters())
        });
        let owner = match &bots_owner {
            Some(owner) => owner,
            None => rewarded.iter().max_by_key(|(_, damage)| **damage)?.0,
        };
        self.loot.as_ref()?.create(
            mob.definition.as_ref()?.prototype,
            mob.id,
            mob.position,
            owner,
        )
    }

    fn boss_death(&self, id: u16, now: u64) -> Result<bool, &'static str> {
        self.bosses
            .lock()
            .unwrap()
            .as_mut()
            .map_or(Ok(false), |b| b.death(id, now))
            .map_err(|error| {
                tracing::error!(entity=id,%error,"boss death timer scheduling failed");
                "Boss timer could not be scheduled; target unchanged."
            })
    }
    pub(crate) fn boss_status(&self, zone: u8, query: &str) -> Vec<String> {
        self.bosses
            .lock()
            .unwrap()
            .as_ref()
            .map_or_else(Vec::new, |b| b.status(zone, query, skills::now_ms()))
    }

    pub(crate) fn tick(&self, now: u64) -> Vec<Event> {
        let mut inner = self.inner.lock().unwrap();
        let mut events = Vec::new();
        inner.rng = inner.rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let random = inner.rng;
        let due = self
            .bosses
            .lock()
            .unwrap()
            .as_mut()
            .map_or_else(Vec::new, |b| b.tick(now));
        for s in due {
            let mob = inner.mobs.get_mut(&s.id).unwrap();
            mob.position = s.position;
            mob.hp = mob.max_hp;
            mob.respawn = 0;
            mob.damage_by.clear();
            mob.guarded = false;
            mob.modifiers.clear();
            mob.dots.clear();
            mob.speed_percent = 100;
            mob.slow_until = 0;
            mob.stunned_until = 0;
            mob.next_regen = now + 10000;
            let mut out = vec![0x0a, 2];
            out.extend(mob.id.to_le_bytes());
            events.push(Event {
                personal_hp: Vec::new(),
                zone: mob.position.zone,
                packet: out,
            });
            events.push(Event {
                personal_hp: Vec::new(),
                zone: mob.position.zone,
                packet: mob.spawn(),
            });
        }
        for mob in inner.mobs.values_mut() {
            let hp_modified = mob.modifiers.contains_key(&1);
            mob.modifiers.retain(|_, m| now < m.until);
            if hp_modified && !mob.modifiers.contains_key(&1) && mob.hp > 0 {
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: mob.health(0, false),
                });
            }
            if mob.speed_percent != 100 && now >= mob.slow_until {
                mob.speed_percent = 100;
                mob.slow_until = 0;
            }

            if mob.hp == 0 && now >= mob.respawn {
                if let Some(s) = mob.definition.as_ref() {
                    let seed =
                        random.wrapping_add(u64::from(mob.id).wrapping_mul(1442695040888963407));
                    mob.position.x = crate::population::coordinate(s.bounds[0], s.bounds[2], seed);
                    mob.position.z = crate::population::coordinate(
                        s.bounds[1],
                        s.bounds[3],
                        seed.rotate_left(29),
                    );
                }
                mob.hp = mob.max_hp;
                mob.damage_by.clear();
                mob.guarded = false;
                mob.modifiers.clear();
                mob.respawn = 0;
                mob.speed_percent = 100;
                mob.slow_until = 0;
                mob.stunned_until = 0;
                mob.dots.clear();
                mob.next_regen = now + 10000;
                let mut out = vec![0x0a, 2];
                out.extend(mob.id.to_le_bytes());
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: out,
                });
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: mob.spawn(),
                });
            } else if mob.hp > 0 {
                let mut loss = 0u32;
                let mut owner_parts = Vec::new();
                for dot in &mut mob.dots {
                    if now >= dot.next && dot.remaining > 0 {
                        let amount = u32::from(dot.amount).min(mob.hp.saturating_sub(loss));
                        loss += amount;
                        if let Some(owner) = dot.owner.as_ref() {
                            *mob.damage_by.entry(owner.clone()).or_default() += amount;
                            owner_parts.push((owner.clone(), amount));
                        }
                        dot.remaining -= 1;
                        dot.next = now + 2000;
                    }
                }
                mob.dots.retain(|dot| dot.remaining > 0);
                let loss = loss.min(mob.hp).min(32767);
                if loss > 0 {
                    let natural_boss = if loss == mob.hp {
                        match self.boss_death(mob.id, now) {
                            Ok(boss) => boss,
                            Err(_) => continue,
                        }
                    } else {
                        false
                    };
                    mob.hp -= loss;
                    for (owner, amount) in &owner_parts {
                        if *amount > 0 {
                            self.record_hit(mob, owner);
                        }
                    }
                    events.push(Event {
                        personal_hp: {
                            let mut budget = loss;
                            let mut totals: HashMap<String, u32> = HashMap::new();
                            for (owner, amount) in owner_parts {
                                let actual = amount.min(budget);
                                budget -= actual;
                                *totals.entry(owner).or_default() += actual;
                            }
                            totals
                                .into_iter()
                                .map(|(owner, amount)| (owner, -(amount.min(32767) as i16)))
                                .collect()
                        },
                        zone: mob.position.zone,
                        packet: mob.health(-(loss as i16), false),
                    });
                    if mob.hp == 0 {
                        events.extend(self.finish_death(mob, now, natural_boss));
                        continue;
                    }
                }
                if now > mob.next_regen {
                    mob.next_regen = now + 10000;
                    let maximum = mob.maximum();
                    let amount = (maximum / 20).min(maximum.saturating_sub(mob.hp));
                    if amount > 0 {
                        mob.hp += amount;
                        events.push(Event {
                            personal_hp: Vec::new(),
                            zone: mob.position.zone,
                            packet: mob.health(amount.min(32767) as i16, false),
                        });
                    }
                }
            }
        }
        let strikes = {
            let mut ai = self.ai.lock().unwrap();
            events.extend(ai.tick(&mut inner.mobs, now));
            ai.take_guard_strikes()
        };
        events.extend(self.apply_guard_strikes(&mut inner, strikes, now));
        let expired: Vec<u16> = inner
            .mobs
            .values()
            .filter(|m| {
                m.event.summoned
                    && m.hp == 0
                    && now >= m.event.dead_since.saturating_add(SUMMON_ID_REUSE_MS)
            })
            .map(|m| m.id)
            .collect();
        if !expired.is_empty() {
            let mut ai = self.ai.lock().unwrap();
            for id in expired {
                let mob = inner.mobs.remove(&id).unwrap();
                ai.forget_mob(id);
                let mut out = vec![0x0a, 2];
                out.extend(id.to_le_bytes());
                events.push(Event {
                    personal_hp: Vec::new(),
                    zone: mob.position.zone,
                    packet: out,
                });
            }
            drop(ai);
            self.recount(&inner);
        }
        events
    }

    pub async fn run(self: std::sync::Arc<Self>) {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            interval.tick().await;
            for event in self.tick(skills::now_ms()) {
                let _ = self.events.send(event);
            }
        }
    }
}
