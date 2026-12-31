//! Natural bots in the Border Defence War (owner rule). While its sign-up is
//! open, bots that hunt at an ordinary spot (no quest spot, boss hunt or mage
//! party, no player in their party) are signed up behind the players, each in
//! the bracket of its level and every side with a priest. In their room the
//! priests buff and heal the party, the others fight the nearest enemies
//! (players and bots) and the other nation's monument. After the result they
//! keep what the room paid and hunt on.
//!
//! The monster code moves and strikes for them: enemies and the monument are
//! shown to it as `MobView`s, and `war_strikes` turns its strikes into hits by
//! the player-against-player rules (`pvp`).

use super::fields::{self, Trip};
use super::instinct::Instinct;
use super::life::{Party, PartyInfo};
use super::support::HP;
use super::temple;
use super::{
    Acts, Brain, Config, Found, HUNTER_FIRST, Out, Plan, Rng, Role, Squad, State, Terrain,
    attack_packet, metres, release,
};
use crate::events::{BDW_ZONE, BdwKill, BotSignup, Wanted};
use crate::lobby::Lobby;
use crate::monsters::{Attack, BotStrike, MobView, Power};
use crate::pvp::{self, BotBlow, Lasting};
use crate::skills;
use crate::social::Hub;
use crate::starter::Item;
use crate::world_entry::Session;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Rooms of one level bracket the bots fill up at most.
const MAX_ROOMS: usize = 8;
/// Fewest of a side when no player waits.
const LEAST_SIDE: usize = 4;
/// Priests of a full side when there are enough.
const PRIESTS: usize = 2;
/// How often the sign-up list is looked at (ms).
const SIGN_MS: u64 = 5_000;
/// After the sign-up closed its bots are still known this long, until the
/// rooms are announced (ms).
const GRACE_MS: u64 = 15_000;
/// An enemy this near is fought before the monument (metres).
pub(super) const ENEMY_M: f32 = 30.0;
/// The returned dead wait for each other on their terrace: this many go down
/// together, or whoever is there after the time (ms).
const GROUP: usize = 3;
const GATHER_MS: u64 = 6_000;
/// The priests start on the buffs this long after the entry, when the players'
/// clients have loaded the map, and the side waits for the buffs at most this
/// long after it (ms).
const LOAD_MS: u64 = 6_000;
const BUFFED_MS: u64 = 40_000;
/// Fighters this near to each other are a group for the priests (metres).
const CROWD_M: f32 = 15.0;
/// Who stands this near fights alongside (metres).
const BESIDE_M: f32 = 40.0;
/// Those sent for the monument only turn on enemies this near (metres).
const BLOCKED_M: f32 = 9.0;
/// Enemies this near to the own monument call its defenders back (metres).
const GUARD_M: f32 = 25.0;
/// A priest closes up from here, to there (metres).
const FOLLOW_M: [f32; 2] = [8.0, 4.0];
/// The gaps in the walls between each monument's yard and the field in the
/// middle (metres), too narrow for the two-metre walking grid.
const GAPS: [&[(f32, f32)]; 2] = [
    &[
        (66.0, 121.0),
        (70.0, 117.0),
        (76.0, 115.3),
        (83.0, 114.6),
        (88.0, 115.0),
        (94.0, 120.2),
    ],
    &[
        (188.0, 138.7),
        (184.0, 140.8),
        (180.0, 141.4),
        (176.0, 141.4),
        (173.0, 141.2),
        (172.5, 143.2),
        (166.0, 143.5),
        (160.0, 136.2),
    ],
];
/// The banks below the two starting terraces: edge and foot (metres). They are
/// too steep to climb, so nobody comes back up.
const BANKS: [[(f32, f32); 2]; 2] = [
    [(49.0, 97.0), (49.0, 109.0)],
    [(220.0, 165.0), (220.0, 157.0)],
];
/// The middle of the map, and a point of each terrace (metres).
const FIELD: (f32, f32) = (128.0, 132.0);
const SURE_STARTS: [(f32, f32); 2] = [(41.0, 63.0), (218.0, 205.0)];
/// Ids from here on are the world's: monuments, not players or bots.
pub(super) const WORLD_IDS: u16 = 10_000;

/// Fighters by id and place (metres).
type Fighters = Vec<(u16, (f32, f32))>;
type Friends = Arc<Fighters>;

/// A bot in a room, or in Ardream or Ronark Land (`Brain::war`).
#[derive(Clone, Debug)]
pub(super) struct Warrior {
    /// Its room; for a trip a number of its zone (`fields::key`).
    pub room: u16,
    /// Its side's start (decimetres), where it also comes back to life.
    start: (f32, f32),
    /// Where it was taken from: zone and position (decimetres).
    pub home: (u8, f32, f32),
    stunned_until: u64,
    slowed_until: u64,
    /// Back from the dead, it neither fights nor is fought until then.
    blink_until: u64,
    /// Back from the dead, it waits for others until then.
    pub gather_until: u64,
    /// The last points of its path that lie on the bank (`war_descend`).
    bank: usize,
    /// Lasting damage: amount, next tick, end, and who cast it.
    lasting: Vec<(u16, u64, u64, u16)>,
    /// The living fighters of its side, players too (id, metres).
    pub friends: Friends,
    pub instinct: Instinct,
    /// Out in Ardream, Ronark Land or Bifrost, not in the war.
    pub trip: Option<Trip>,
}

impl Warrior {
    pub(super) fn new(
        room: u16,
        start: (f32, f32),
        home: (u8, f32, f32),
        trip: Option<Trip>,
    ) -> Self {
        Self {
            room,
            start,
            home,
            stunned_until: 0,
            slowed_until: 0,
            blink_until: 0,
            gather_until: 0,
            bank: 0,
            lasting: Vec::new(),
            friends: Friends::default(),
            instinct: Instinct::default(),
            trip,
        }
    }

    /// Its side's start in metres.
    pub(super) fn home_start(&self) -> (f32, f32) {
        (self.start.0 / 10.0, self.start.1 / 10.0)
    }
}

#[derive(Default)]
pub(super) struct War {
    /// Bots signed up: id and name.
    pub queued: HashMap<u16, String>,
    queued_until: u64,
    /// How often each bot was in the war lately, and the lot of this one
    /// (`temple::turn_key`).
    turns: (HashMap<String, u32>, u64),
    next: u64,
    /// The bots' parties, one per room and nation.
    pub parties: HashSet<u32>,
    /// Players that were given a place in the party of their side (room, id).
    joined: HashSet<(u16, u16)>,
    /// What a side of a room sees: its enemies and their monument.
    pub views: HashMap<(u16, u8), Vec<MobView>>,
    /// Where everybody stands in a room, players too, by nation (metres).
    pub standing: HashMap<u16, [Vec<(f32, f32)>; 2]>,
    /// The strikes of this tick, and whether each is a skill's.
    pub strikes: Vec<(BotStrike, bool)>,
    pub busy: bool,
    /// Hits and damage per room and nation on players and bots, and the
    /// health of the monument a side attacks (simulations).
    #[cfg(test)]
    seen: HashMap<(u16, u8), [u64; 4]>,
    #[cfg(test)]
    fought: HashSet<u16>,
    /// Hits of area spells on enemies.
    #[cfg(test)]
    area_hits: usize,
}

impl War {
    pub(super) fn holds(&self, party: u32) -> bool {
        self.parties.contains(&party)
    }
}

/// Makes the map of the war walkable for bots where players walk.
pub(super) fn open_gaps(terrain: &mut Terrain) {
    for gap in GAPS {
        terrain.open_way(BDW_ZONE, gap);
    }
}

/// The way from `here` to `goal` (metres): `None` when there is none, else the
/// bank to go down first, if any (its edge, unless already past it, and foot).
pub(super) fn way_down(
    terrain: &Terrain,
    here: (f32, f32),
    goal: (f32, f32),
) -> Option<Option<&'static [(f32, f32)]>> {
    let joined = |a, b| terrain.connected(BDW_ZONE, a, b);
    if joined(here, goal) {
        return Some(None);
    }
    BANKS.iter().find_map(|bank| {
        let [edge, foot] = *bank;
        if !joined(foot, goal) {
            return None;
        }
        // (A fight can stop it half way.)
        let on_it = (here.0 - edge.0).abs() <= 6.0
            && here.1 >= edge.1.min(foot.1) - 1.0
            && here.1 <= edge.1.max(foot.1) + 1.0;
        if joined(here, edge) {
            Some(Some(&bank[..]))
        } else {
            on_it.then_some(Some(&bank[1..]))
        }
    })
}

/// A place of its own for a bot near its side's start (metres), with a way to
/// the field: some corners of the terraces have none.
fn start_near(terrain: &Terrain, centre: (f32, f32), nation: u8, rng: &mut Rng) -> (f32, f32) {
    let mut aside = || rng.range(0, 160) as f32 / 10.0 - 8.0;
    (0..40)
        .map(|_| (centre.0 + aside(), centre.1 + aside()))
        .find(|&p| matches!(way_down(terrain, p, FIELD), Some(Some(way)) if way.len() > 1))
        .unwrap_or(SURE_STARTS[usize::from(nation == 2)])
}

/// How many of one side fight, and how many bots of it (priests, others) that
/// takes. `free` are the bots there are: priests and others.
fn sides(size: usize, players: [usize; 2], free: [[usize; 2]; 2]) -> [[usize; 2]; 2] {
    let most = |n: usize| {
        let [priests, others] = free[n];
        // (Every party has a priest; players may come without one.)
        (players[n] + priests + others)
            .min(size * MAX_ROOMS)
            .min((size * priests).max(players[n]))
    };
    let mut each = most(0).min(most(1));
    let waiting = players[0].max(players[1]);
    if each > size && each - each % size >= waiting {
        each -= each % size;
    }
    if each < LEAST_SIDE && waiting == 0 {
        return [[0; 2]; 2];
    }
    [0, 1].map(|n| {
        let [priests, others] = free[n];
        let need = each.saturating_sub(players[n]);
        let healers = (PRIESTS * each.div_ceil(size))
            .max(need.saturating_sub(others))
            .min(priests)
            .min(need);
        [healers, (need - healers).min(others)]
    })
}

/// A strike as the player-against-player rules take it.
fn attack_of(strike: &BotStrike, power: &Power, skill: bool) -> Attack {
    let arrows = u16::from(power.arrows.max(1));
    Attack {
        position: strike.from,
        range: strike.reach,
        attack: if power.magic.is_some() {
            0
        } else {
            power.attack
        },
        percent: power.percent / arrows,
        extra: power.extra,
        skill,
        drain_percent: 0,
        arrow: power.arrows > 0,
        penetrate: false,
        hit: power.hit,
        magic: power.magic,
    }
}

/// The bot's session with the strength of this strike.
fn striker(session: &Session, power: &Power) -> Session {
    let mut s = session.clone();
    s.combat.attack = power.attack;
    s.combat.hit_rate = power.accuracy;
    s.combat.elemental = power.elemental;
    s
}

/// Sets the hub's copy of a fighting bot's health: the brain's, less the blows
/// of players the squad has not taken in yet.
pub(super) fn mirror_hp(hub: &mut Hub, id: u16, hp: u16) {
    let mut left = u32::from(hp);
    for blow in hub.events.bot_blows.iter().filter(|b| b.bot == id) {
        left = if blow.dead {
            0
        } else {
            left.saturating_sub(blow.damage)
        };
    }
    if let Some(h) = hub.hunters.get_mut(&id) {
        h.session.skills.hp = left as u16;
    }
}

impl Brain {
    /// In the field with its party: hunting, or in the war.
    pub(super) fn fielding(&self) -> bool {
        matches!(self.plan, Plan::Hunt | Plan::War)
    }

    /// Its room in the war.
    pub(super) fn war_room(&self) -> Option<u16> {
        self.war
            .as_ref()
            .filter(|w| w.trip.is_none())
            .map(|w| w.room)
    }

    /// A mage's area spells on enemies that stand together.
    pub(super) fn war_cast(
        &mut self,
        config: &Config,
        view: &[&MobView],
        now: u64,
        acts: &mut Acts,
    ) -> bool {
        if self.job != 3 || self.war_descends() || self.war_blinks(now) {
            return false;
        }
        let trip = self.trip().map(|t| t.zone);
        // In the temple the monsters are what it fights.
        let temple = trip == Some(crate::events::TEMPLE_ZONE);
        // (Out in the open it does not start a fight with one.)
        if trip.is_some() && !temple && self.area_cast.is_none() && !self.on_enemy() {
            return false;
        }
        let me = self.at();
        let foes: Vec<(u16, (f32, f32))> = view
            .iter()
            .filter(|m| (m.id >= WORLD_IDS) == temple && m.hp > 0)
            .map(|m| (m.id, (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0)))
            .filter(|&(_, at)| {
                (at.0 - me.0).hypot(at.1 - me.1) <= ENEMY_M
                    && match trip {
                        Some(zone) => config.terrain.connected(zone, me, at),
                        None => way_down(&config.terrain, me, at).is_some(),
                    }
            })
            .collect();
        self.war_area(view, &foes, now, acts)
    }

    /// A player's cure: of lasting damage (disease), or of stuns and slows.
    pub(super) fn war_cure(&mut self, disease: bool) {
        if let Some(w) = self.war.as_mut() {
            if disease {
                w.lasting.clear();
            } else {
                w.stunned_until = 0;
                w.slowed_until = 0;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn war_harm(&self, now: u64) -> (bool, bool) {
        self.war.as_ref().map_or((false, false), |w| {
            (
                !w.lasting.is_empty(),
                now < w.stunned_until.max(w.slowed_until),
            )
        })
    }

    /// Whether a stun holds it.
    pub(super) fn war_stunned(&self, now: u64) -> bool {
        self.war.as_ref().is_some_and(|w| now < w.stunned_until)
    }

    /// Until when it blinks after its return to life (0: it does not).
    pub(super) fn war_blinks_until(&self) -> u64 {
        self.war.as_ref().map_or(0, |w| w.blink_until)
    }

    pub(super) fn war_blinks(&self, now: u64) -> bool {
        now < self.war_blinks_until()
    }

    /// While it blinks it may walk, buff and heal, but strikes nobody. Those
    /// near are told when it ends.
    pub(super) fn war_blink_step(&mut self, now: u64, out: &mut Vec<Out>) {
        let until = self.war_blinks_until();
        if now < until {
            self.next_swing = self.next_swing.max(until);
        } else if until != 0 {
            if let Some(w) = self.war.as_mut() {
                w.blink_until = 0;
            }
            out.push(self.form_packet());
        }
    }

    /// The share of its speed a slow leaves it.
    pub(super) fn war_pace(&self, now: u64) -> f32 {
        match &self.war {
            Some(w) if now < w.slowed_until => 0.5,
            _ => 1.0,
        }
    }

    /// Back to life at its side's start.
    pub(super) fn war_respawn(&mut self, config: &Config, now: u64) -> bool {
        let Some((x, z, zone)) = self.war.as_ref().map(|w| {
            let zone = w.trip.as_ref().map_or(BDW_ZONE, |t| t.zone);
            (w.start.0, w.start.1, zone)
        }) else {
            return false;
        };
        self.zone = zone;
        self.put(config, x, z);
        self.hp = self.max_hp;
        self.power_until = 0;
        self.instant_until = 0;
        self.dirty = true;
        self.respawned = true;
        self.next_swing = now;
        self.cast = None;
        self.pause_for(now, 500);
        if let Some(w) = self.war.as_mut() {
            w.stunned_until = 0;
            w.slowed_until = 0;
            w.gather_until = now + GATHER_MS;
            if pvp::blinks_in(zone) {
                w.blink_until = now + pvp::BLINK_MS;
            }
            w.lasting.clear();
        }
        true
    }

    /// Whether it is on its way down the bank: nothing turns it round there.
    pub(super) fn war_descends(&self) -> bool {
        !self.path.is_empty() && self.war.as_ref().is_some_and(|w| self.path.len() <= w.bank)
    }

    /// Sends a bot whose `goal` (metres) lies below its terrace down the bank.
    /// `false`: no bank is in the way, or none leads there.
    pub(super) fn war_descend(&mut self, config: &Config, goal: (f32, f32)) -> bool {
        let Some(w) = self.war.as_mut().filter(|w| w.trip.is_none()) else {
            return false;
        };
        w.bank = 0;
        let here = self.at();
        let Some(way) = way_down(&config.terrain, here, goal).flatten() else {
            return false;
        };
        let foot = way[way.len() - 1];
        let mut path = if way.len() > 1 {
            match config.find_path(self.zone, here, way[0], 4_000) {
                Found::Path(leg) => leg,
                Found::Later => return true,
                Found::Missing => return false,
            }
        } else {
            Vec::new()
        };
        path.push(foot);
        self.set_path(&path);
        if let Some(w) = self.war.as_mut() {
            w.bank = 1;
        }
        self.packet_due = true;
        true
    }

    /// Chooses what it does in the war: a priest keeps to the fighters, the
    /// others take an enemy near them or go for the monument.
    pub(super) fn war_pick(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        info: Option<&PartyInfo>,
    ) {
        if self.cast.is_some() || self.heal.is_some() || view.is_empty() || self.war_descends() {
            return;
        }
        // Its friends near it, itself included.
        let beside = 1 + info
            .into_iter()
            .flat_map(|i| &i.members)
            .filter(|m| m.id != self.id && m.alive && m.zone == self.zone)
            .filter(|m| (m.x - self.x).hypot(m.z - self.z) / 10.0 <= BESIDE_M)
            .count();
        if self.war.as_ref().is_some_and(|w| now < w.gather_until)
            && (beside < GROUP || self.awaits_buffs(info))
            && matches!(way_down(&config.terrain, self.at(), FIELD), Some(Some(way)) if way.len() > 1)
        {
            return;
        }
        if self.support_priest(info) && self.war_follow(config, now) {
            return;
        }
        if let Some((_, until)) = self.avoid.as_mut() {
            *until = (*until).min(now + 3_000);
        }
        let foes = self.foes_in(view);
        if self.runs_away(config, &foes, claims, now) {
            return;
        }
        let grudge = self.grudge(now);
        let avoided = self.avoid.filter(|a| now < a.1).map(|a| a.0);
        let current = match self.state {
            State::Fight { mob } => Some(mob),
            _ => None,
        };
        let home = self.war.as_ref().map_or((0.0, 0.0), |w| w.start);
        // Part of a side guards its monument, part goes for the enemy's, and
        // the rest fights wherever the enemy is.
        let defender = self.id.is_multiple_of(4);
        let against = view
            .iter()
            .filter(|m| m.id < WORLD_IDS && m.hp > 0)
            .filter(|m| {
                let (x, z) = (f32::from(m.x), f32::from(m.z));
                (x - self.x).hypot(z - self.z) / 10.0 <= BESIDE_M
            })
            .count();
        // A group that outnumbers those before it pushes on.
        let pushes = !defender && beside >= against + 2;
        let near = if pushes || self.id % 4 == 1 || self.id % 4 == 2 && self.role == Role::Melee {
            BLOCKED_M
        } else {
            ENEMY_M
        };
        let mut best: Option<(f32, u16)> = None;
        for m in view.iter().filter(|m| m.hp > 0 && Some(m.id) != avoided) {
            let (x, z) = (f32::from(m.x), f32::from(m.z));
            // (Enemies still on their terrace are out of reach.)
            if way_down(&config.terrain, self.at(), (x / 10.0, z / 10.0)).is_none() {
                continue;
            }
            let far = (x - self.x).hypot(z - self.z) / 10.0;
            let score = if m.id >= WORLD_IDS {
                100.0
            } else if far <= near {
                // The near and the weak first, and together.
                let health = m.hp as f32 / m.max_hp.max(1) as f32;
                let mates = claims.get(&m.id).copied().unwrap_or(0).min(4);
                let kept = if current == Some(m.id) { 6.0 } else { 0.0 };
                let wanted = if grudge == Some(m.id) { 10.0 } else { 0.0 };
                far + 15.0 * health - 3.0 * f32::from(mates) - kept - wanted
            } else if defender && (x - home.0).hypot(z - home.1) / 10.0 <= GUARD_M * 3.5 {
                60.0 + far / 10.0
            } else {
                continue;
            };
            if best.is_none_or(|(s, _)| score < s) {
                best = Some((score, m.id));
            }
        }
        let Some((_, target)) = best else {
            return;
        };
        if current != Some(target) {
            if let Some(old) = current {
                release(claims, old);
            }
            *claims.entry(target).or_default() += 1;
            self.path.clear();
            self.supplies.pursuit = None;
            self.engage(&config.settings, target, now);
        }
        // (The way to the monument is long: no pursuit is given up here.)
        self.supplies.pursuit = Some((target, now));
    }

    /// Whether a priest of its party stands near and someone here still lacks
    /// its health buff.
    fn awaits_buffs(&self, info: Option<&PartyInfo>) -> bool {
        let near = || {
            info.into_iter().flat_map(|i| &i.members).filter(|m| {
                m.alive
                    && m.zone == self.zone
                    && (m.x - self.x).hypot(m.z - self.z) / 10.0 <= BESIDE_M / 2.0
            })
        };
        near().any(|m| m.job == 4) && near().any(|m| m.covered & (1 << HP) == 0)
    }

    /// Keeps a priest near the fighters. `false` when none is left standing.
    fn war_follow(&mut self, config: &Config, now: u64) -> bool {
        let me = self.at();
        let apart = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
        let friends = self
            .war
            .as_ref()
            .map(|w| w.friends.clone())
            .unwrap_or_default();
        let others = || friends.iter().filter(|f| f.0 != self.id);
        // Where most of them fight, rather than the nearest one.
        let worth = |at: (f32, f32)| {
            let crowd = others().filter(|f| apart(f.1, at) <= CROWD_M).count();
            crowd as f32 * CROWD_M - apart(at, me)
        };
        let Some(goal) = others()
            .map(|f| f.1)
            .filter(|&at| way_down(&config.terrain, me, at).is_some())
            .max_by(|&a, &b| worth(a).total_cmp(&worth(b)))
        else {
            return others().next().is_some();
        };
        let distance = apart(goal, me);
        let walking = matches!(self.state, State::Walk);
        if distance <= FOLLOW_M[1] {
            if walking {
                self.pause_for(now, 0);
                self.packet_due = true;
            }
            return true;
        }
        let kept = self
            .follow_at
            .is_some_and(|at| apart(at, (goal.0 * 10.0, goal.1 * 10.0)) <= 40.0);
        if if walking {
            kept
        } else {
            distance <= FOLLOW_M[0]
        } {
            return true;
        }
        if self.war_descend(config, goal) {
            if !self.path.is_empty() {
                self.state = State::Walk;
                self.follow_at = Some((goal.0 * 10.0, goal.1 * 10.0));
            }
            return true;
        }
        if let Found::Path(leg) = config.find_path(self.zone, self.at(), goal, 4_000) {
            self.set_path(&leg);
            self.state = State::Walk;
            self.follow_at = Some((goal.0 * 10.0, goal.1 * 10.0));
            self.packet_due = true;
        }
        true
    }
}

impl Squad {
    /// One look at the war, before the bots act: sign-up, rooms, rewards and
    /// what players did to its bots.
    pub(crate) fn war_tick(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let (gate, rewards) = {
            let hub = lobby.social.lock().unwrap();
            (
                hub.events.gates.bdw.clone(),
                !hub.events.bot_rewards.is_empty(),
            )
        };
        if gate.is_none() && !self.war.busy && !rewards {
            return;
        }
        if gate.as_ref().is_some_and(|g| g.signup) {
            if now >= self.war.queued_until {
                self.war.turns = (temple::turns(lobby, "bdw"), self.rng.next());
            }
            self.war.queued_until = now + GRACE_MS;
            if now >= self.war.next {
                self.war.next = now + SIGN_MS;
                self.sign_up(config, lobby);
            }
        } else if now >= self.war.queued_until {
            self.war.queued.clear();
        }
        self.enter_rooms(config, lobby, now);
        self.war_blows(lobby, now);
        self.leave_rooms(config, lobby, now);
        self.seat_players(lobby);
        self.look_around(lobby, now);
    }

    /// Whether the bot may be called to the war: hunting at an ordinary spot,
    /// alone or with bots, on no errand and with potions.
    fn may_war(&self, config: &Config, slot: usize) -> bool {
        let b = &self.brains[slot];
        b.natural()
            && b.nat.is_some()
            && b.plan == Plan::Hunt
            && b.hp > 0
            && b.war.is_none()
            && b.raid.is_none()
            && b.anchor.is_none()
            && b.room_until == 0
            && !b.trip_member
            // (Those at the level cap come to every war.)
            && (b.veteran() || !b.quest_stay && !config.areas[b.area].quest)
            && !config.areas[b.area].mages
            && matches!(
                b.state,
                State::Idle { .. } | State::Walk | State::Rest | State::Fight { .. }
            )
            && !b.unsupplied(config)
            && !self.regrouping(slot)
            && b.party
                .is_none_or(|p| !self.held_party(Some(p)) && self.humans_in(p) == 0)
    }

    fn sign_up(&mut self, config: &Config, lobby: &Lobby) {
        let Some((size, brackets)) = lobby.events.lock().unwrap().bdw_wanted() else {
            return;
        };
        let free: Vec<usize> = (0..self.brains.len())
            .filter(|&i| self.may_war(config, i))
            .collect();
        let picked = self.choose_warriors(size, &brackets, &free);
        let bots: Vec<BotSignup> = picked
            .iter()
            .map(|&i| {
                let b = &self.brains[i];
                BotSignup {
                    name: b.name.clone(),
                    nation: b.nation,
                    level: b.level,
                    priest: b.job == 4,
                }
            })
            .collect();
        let queued: HashMap<u16, String> = picked
            .iter()
            .map(|&i| (self.brains[i].id, self.brains[i].name.clone()))
            .collect();
        if queued.len() != self.war.queued.len() {
            tracing::info!(
                bots = queued.len(),
                "natural bots sign up for the Border Defence War"
            );
        }
        self.war.queued = queued;
        self.war.busy = true;
        // Known to the event tick before they are in its queue.
        self.name_warriors(&mut lobby.social.lock().unwrap());
        lobby.events.lock().unwrap().bdw_set_bots(&bots);
    }

    /// The bots of `free` that fill the brackets up.
    fn choose_warriors(&self, size: usize, brackets: &[Wanted], free: &[usize]) -> Vec<usize> {
        let mut picked = Vec::new();
        for bracket in brackets {
            let of = |nation: u8, priest: bool| {
                let mut list: Vec<usize> = free
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let b = &self.brains[i];
                        b.nation == nation
                            && (b.job == 4) == priest
                            && (bracket.level[0]..=bracket.level[1]).contains(&b.level)
                    })
                    .collect();
                // (Others each time, owner rule: the war pays chests.)
                let (turns, lot) = &self.war.turns;
                list.sort_by_key(|&i| {
                    let b = &self.brains[i];
                    temple::turn_key(turns, &b.name, *lot)
                });
                self.share_places(&mut list);
                // Warriors, rogues and mages in turn: the rooms get mixed parties.
                let mut turn = [0usize; 5];
                let mut order: Vec<(usize, u8, usize)> = list
                    .into_iter()
                    .map(|i| {
                        let job = self.brains[i].job;
                        let nth = &mut turn[usize::from(job.min(4))];
                        *nth += 1;
                        (*nth, job, i)
                    })
                    .collect();
                order.sort_unstable();
                order.into_iter().map(|(_, _, i)| i).collect::<Vec<_>>()
            };
            let lists = [1u8, 2].map(|n| [of(n, true), of(n, false)]);
            let counts = lists.each_ref().map(|l| l.each_ref().map(Vec::len));
            let need = sides(size, bracket.players, counts);
            for (list, need) in lists.iter().flatten().zip(need.into_iter().flatten()) {
                picked.extend(list.iter().take(need));
            }
        }
        picked
    }

    /// Tells the event code which bots take part.
    fn name_warriors(&self, hub: &mut Hub) {
        hub.events.bdw_bots = self
            .war
            .queued
            .values()
            .chain(
                self.brains
                    .iter()
                    .filter(|b| b.war_room().is_some())
                    .map(|b| &b.name),
            )
            .map(|n| n.to_ascii_lowercase())
            .collect();
    }

    /// Moves the bots of new rooms in and forms their parties.
    fn enter_rooms(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let called: Vec<(usize, u16)> = {
            let hub = lobby.social.lock().unwrap();
            self.war
                .queued
                .iter()
                .filter_map(|(&id, name)| {
                    let slot = Self::slot(id);
                    let b = &self.brains[slot];
                    let room = *hub.events.bdw_rooms.get(&name.to_ascii_lowercase())?;
                    // (Since it signed up it may have opened a stall, or found
                    // a player or a boss party: it stays out then.)
                    (b.name == *name
                        && b.war.is_none()
                        && matches!(b.plan, Plan::Hunt | Plan::Visit(_))
                        && b.nat.as_ref().is_some_and(|n| n.stall.is_none())
                        && b.raid.is_none()
                        && b.anchor.is_none()
                        && b.party
                            .is_none_or(|p| !self.held_party(Some(p)) && self.humans_in(p) == 0)
                        && b.hp > 0
                        && !matches!(b.state, State::Away | State::Dead { .. }))
                    .then_some((slot, room))
                })
                .collect()
        };
        if called.is_empty() {
            return;
        }
        let centres = {
            let db = lobby.db.lock().unwrap();
            [1, 2].map(|nation| {
                let p = crate::event_runtime::bdw_start(&db, nation).ok()?;
                Some((f32::from(p.x) / 10.0, f32::from(p.z) / 10.0))
            })
        };
        let mut groups: HashMap<(u16, u8), Vec<usize>> = HashMap::new();
        for (slot, room) in called {
            let b = &mut self.brains[slot];
            let Some(centre) = centres[usize::from(b.nation == 2)] else {
                continue;
            };
            let start = start_near(&config.terrain, centre, b.nation, &mut b.rng);
            let start = (start.0 * 10.0, start.1 * 10.0);
            #[cfg(test)]
            self.war.fought.insert(self.brains[slot].id);
            self.leave_party(slot, now, true);
            self.set_plan(slot, Plan::War, now);
            let b = &mut self.brains[slot];
            b.back = None;
            b.after = None;
            b.avoid = None;
            b.supplies.pickup = None;
            b.war = Some(Warrior::new(room, start, (b.zone, b.x, b.z), None));
            b.left_claims = true;
            b.drop_swift();
            b.war_respawn(config, now);
            if let Some(w) = b.war.as_mut() {
                w.gather_until = now + BUFFED_MS;
            }
            b.supplies.next_buff = now + LOAD_MS;
            // (Not all at once, and the priests' buffs first.)
            let wait = b.rng.range(500, 3_000);
            b.pause_for(now, wait);
            groups.entry((room, b.nation)).or_default().push(slot);
        }
        let names: Vec<&str> = groups
            .values()
            .flatten()
            .map(|&i| self.brains[i].name.as_str())
            .collect();
        temple::note_turns(lobby, "bdw", &names);
        for ((room, nation), slots) in groups {
            tracing::info!(
                room,
                nation,
                bots = slots.len(),
                "natural bots enter the Border Defence War"
            );
            self.seat_side(&slots, now);
        }
        let mut hub = lobby.social.lock().unwrap();
        for b in &self.brains {
            if let Some(room) = b.war_room()
                && let Some(h) = hub.hunters.get_mut(&b.id)
            {
                h.session.event_room = room;
                h.session.position = b.pos();
            }
        }
    }

    /// One party of a side's bots. (`make_party` would also give them all one
    /// hunting spot.)
    pub(super) fn seat_side(&mut self, slots: &[usize], now: u64) {
        if slots.len() < 2 {
            return;
        }
        let id = self.next_party;
        self.next_party += 1;
        let leader = *slots
            .iter()
            .min_by_key(|&&i| (self.brains[i].job, self.brains[i].id))
            .expect("a member");
        for &m in slots {
            self.brains[m].party = Some(id);
            self.brains[m].row_dirty = true;
        }
        self.parties.insert(
            id,
            Party {
                looted: 0,
                leader: self.brains[leader].id,
                members: slots.iter().map(|&m| self.brains[m].id).collect(),
                until: now + 3 * 3_600_000,
            },
        );
        self.war.parties.insert(id);
        self.counters.parties_formed += 1;
    }

    /// A player without a party joins the bots' party of its side once its
    /// client has loaded the map. It may leave; it is not asked again.
    fn seat_players(&mut self, lobby: &Lobby) {
        if self.war.parties.is_empty() {
            return;
        }
        let mut hub = lobby.social.lock().unwrap();
        let hub = &mut *hub;
        let waiting: Vec<(u16, u16, u8)> = hub
            .players
            .iter()
            .filter(|(id, p)| {
                p.s.position.zone == BDW_ZONE
                    && p.s.event_room != 0
                    && p.s.entered
                    && !p.s.zone_loading
                    && !self.war.joined.contains(&(p.s.event_room, **id))
            })
            .map(|(&id, p)| (id, p.s.event_room, p.s.character.nation()))
            .collect();
        for (player, room, nation) in waiting {
            if hub.party(player).is_some() || hub.bot_link.in_party(player) {
                continue;
            }
            let seat = self.war.parties.iter().copied().find(|pid| {
                self.parties.get(pid).is_some_and(|p| {
                    p.members.len() + hub.bot_link.humans_of(*pid).len() < super::humans::FULL
                        && p.members.first().is_some_and(|&m| {
                            let b = &self.brains[Self::slot(m)];
                            b.nation == nation && b.war_room() == Some(room)
                        })
                })
            });
            if let Some(pid) = seat {
                self.war.joined.insert((room, player));
                if hub.bot_link.invited(player) {
                    hub.bot_link.answer(player, false);
                }
                self.seat_player(hub, pid, player);
                tracing::info!(player, room, "player joins the bots of its side");
            }
        }
    }

    /// What players did to the bots since the last tick, and lasting damage.
    fn war_blows(&mut self, lobby: &Lobby, now: u64) {
        let blows: Vec<BotBlow> = {
            let mut hub = lobby.social.lock().unwrap();
            std::mem::take(&mut hub.events.bot_blows)
        };
        let mut kills = Vec::new();
        for blow in blows {
            let b = &mut self.brains[Self::slot(blow.bot)];
            let at = b.at();
            let Some(w) = b.war.as_mut().filter(|_| b.hp > 0) else {
                continue;
            };
            w.instinct.struck(blow.by, now);
            if blow.dead {
                w.instinct.killed(blow.by, at, now);
            }
            if let Some(t) = w.trip.as_mut() {
                t.angry_until = now + fields::ANGRY_MS;
            }
            w.stunned_until = w.stunned_until.max(blow.stunned_until);
            w.slowed_until = w.slowed_until.max(blow.slowed_until);
            if let Some(l) = blow.lasting {
                w.lasting.push((l.amount, now + 2_000, l.until, l.by));
            }
            if blow.stunned_until > now {
                b.cast = None;
                b.area_cast = None;
                b.heal = None;
            }
            if blow.dead {
                // (Its kill is counted already.)
                b.hp = 0;
                b.dirty = true;
            } else if blow.damage > 0 {
                b.hurt(blow.damage);
                if b.hp == 0 {
                    let by = b.war.as_ref().and_then(|w| w.lasting.last()).map(|l| l.3);
                    kills.push((blow.bot, by));
                }
            }
        }
        for b in &mut self.brains {
            let Some(w) = b.war.as_mut().filter(|w| b.hp > 0 && !w.lasting.is_empty()) else {
                continue;
            };
            let mut total = 0u32;
            let mut by = None;
            for (amount, next, _, caster) in &mut w.lasting {
                if now >= *next {
                    *next += 2_000;
                    total += u32::from(*amount);
                    by = Some(*caster);
                }
            }
            w.lasting.retain(|&(_, next, until, _)| next <= until);
            if total > 0 {
                b.hurt(total);
                if b.hp == 0 {
                    kills.push((b.id, by));
                }
            }
        }
        if !kills.is_empty() {
            let mut hub = lobby.social.lock().unwrap();
            for (bot, by) in kills {
                let b = &mut self.brains[Self::slot(bot)];
                let at = b.at();
                if let (Some(w), Some(by)) = (b.war.as_mut(), by) {
                    w.instinct.killed(by, at, now);
                }
                let b = &self.brains[Self::slot(bot)];
                let killer = by.and_then(|id| pvp::opponent(&hub, id).cloned());
                if let Some(killer) = &killer
                    && let Some(victim) = pvp::opponent(&hub, bot).cloned()
                {
                    pvp::bot_fell(&mut hub, killer, &victim);
                }
                let killer = killer.map(|s| s.character.name);
                let nation = 3 - b.nation;
                let killer = killer
                    .unwrap_or_else(|| ["Karus", "El Morad"][usize::from(nation == 2)].into());
                if let Some(trip) = b.trip() {
                    pvp::tell_kill(&mut hub, trip.zone, &killer, &b.name);
                } else if let Some(room) = b.war_room() {
                    hub.events.bdw_kills.push(BdwKill {
                        room,
                        nation,
                        killer,
                        victim: b.name.clone(),
                    });
                }
            }
        }
    }

    /// Shares out the national points of the kills since the last tick, as a
    /// player's party does (`pvp::party_share`): among the bots and players of
    /// the killer's party in its zone. Pays the clerk's stipends too.
    pub(crate) fn share_points(&mut self, lobby: &Lobby) {
        let clerks: Vec<String> = self
            .brains
            .iter_mut()
            .filter_map(|b| std::mem::take(&mut b.clerk_due).then(|| b.name.clone()))
            .collect();
        if clerks.is_empty() && lobby.social.lock().unwrap().bot_points.kills.is_empty() {
            return;
        }
        // Lock order: database, then social hub.
        let db = lobby.db.lock().unwrap();
        let mut hub = lobby.social.lock().unwrap();
        for name in clerks {
            let pay = hub
                .bot_points
                .stipend(&name, chrono::Utc::now().timestamp());
            if pay > 0 {
                tracing::info!(bot = name, pay, "natural bot took the knight's stipend");
                hub.nat_coins.push((name, pay));
            }
        }
        let zone_of = |hub: &Hub, id: u16| {
            let bot = hub.hunters.get(&id).map(|h| h.session.position.zone);
            bot.or_else(|| hub.players.get(&id).map(|p| p.s.position.zone))
        };
        for kill in std::mem::take(&mut hub.bot_points.kills) {
            let brain = (kill.killer >= HUNTER_FIRST)
                .then(|| self.brains.get(Self::slot(kill.killer)))
                .flatten()
                .filter(|b| b.id == kill.killer);
            let party = match brain {
                Some(b) => b.party,
                None => hub.bot_link.party_of(kill.killer),
            };
            let Some(zone) = zone_of(&hub, kill.killer) else {
                continue;
            };
            let mut near: Vec<u16> = party
                .and_then(|p| self.parties.get(&p).map(|squad| (p, squad)))
                .map(|(p, squad)| {
                    let mut ids = squad.members.clone();
                    ids.extend(hub.bot_link.humans_of(p));
                    ids
                })
                .unwrap_or_default();
            near.retain(|&id| zone_of(&hub, id) == Some(zone));
            let amount = if party.is_some() && near.contains(&kill.killer) {
                pvp::party_share(kill.gain, near.len())
            } else {
                near = vec![kill.killer];
                kill.gain
            };
            if amount == 0 {
                continue;
            }
            let mut players = Vec::new();
            for id in near {
                if let Some(p) = hub.players.get(&id) {
                    if id == kill.killer || p.s.skills.hp > 0 {
                        players.push((id, p.account.clone(), p.s.character.slot));
                    }
                } else if id == kill.killer || self.brains[Self::slot(id)].hp > 0 {
                    let name = self.brains[Self::slot(id)].name.clone();
                    hub.bot_points.earn(&name, amount);
                }
            }
            if players.is_empty() {
                continue;
            }
            let paid = (|| -> anyhow::Result<pvp::KillCredit> {
                let tx = db.unchecked_transaction()?;
                let mut credit = pvp::KillCredit::default();
                for (id, account, slot) in players {
                    credit.pay(&tx, id, &account, slot, amount)?;
                }
                tx.commit()?;
                Ok(credit)
            })();
            match paid {
                Ok(credit) => pvp::apply_kill_credit(&mut hub, kill.killer, credit),
                Err(error) => tracing::error!(%error, "PvP kill credit could not be saved"),
            }
        }
    }

    /// Hands out what the rooms paid and sends the bots of closed rooms home.
    fn leave_rooms(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let (rewards, out) = {
            let mut hub = lobby.social.lock().unwrap();
            let rewards = std::mem::take(&mut hub.events.bot_rewards);
            let out: Vec<usize> = (0..self.brains.len())
                .filter(|&i| {
                    let b = &self.brains[i];
                    b.war_room().is_some_and(|room| {
                        hub.events.bdw_rooms.get(&b.name.to_ascii_lowercase()) != Some(&room)
                    })
                })
                .collect();
            (rewards, out)
        };
        if let Some(catalog) = lobby.combat.as_ref() {
            for (name, items) in rewards {
                let Some(b) = self
                    .brains
                    .iter_mut()
                    .find(|b| b.nat.is_some() && b.name.eq_ignore_ascii_case(&name))
                else {
                    continue;
                };
                for (id, count) in items {
                    if id == crate::events::NATIONAL_POINTS {
                        let mut hub = lobby.social.lock().unwrap();
                        hub.bot_points.earn(&b.name, count);
                        continue;
                    }
                    if catalog.item(id).is_none() {
                        continue;
                    }
                    let item = Item {
                        flag: 0,
                        id,
                        count: count as u16,
                        durability: 1,
                    };
                    let kept = b
                        .nat
                        .as_mut()
                        .is_some_and(|n| n.receive_prize(catalog, item));
                    b.row_dirty = true;
                    tracing::info!(
                        bot = b.name,
                        id,
                        count,
                        kept,
                        "natural bot rewarded for an event"
                    );
                }
            }
        }
        self.end_war(config, &out, now);
        let mut hub = lobby.social.lock().unwrap();
        for &slot in &out {
            self.war.queued.remove(&self.brains[slot].id);
        }
        self.show_home(&mut hub, &out);
        self.name_warriors(&mut hub);
        if self.war.parties.is_empty() {
            self.war.joined.clear();
        }
        self.war.busy = !self.war.queued.is_empty() || self.brains.iter().any(|b| b.war.is_some());
    }

    /// Takes bots out of the war, or home from a trip: whole again, at the
    /// town of their hunting spot.
    pub(super) fn end_war(&mut self, config: &Config, out: &[usize], now: u64) {
        for &slot in out {
            if let Some(party) = self.brains[slot].party
                && self.war.parties.remove(&party)
                && let Some(p) = self.parties.remove(&party)
            {
                for m in p.members {
                    let m = &mut self.brains[Self::slot(m)];
                    m.party = None;
                    m.party_cd = 0;
                }
            }
            self.brains[slot].party = None;
            self.set_plan(slot, Plan::Hunt, now);
            let b = &mut self.brains[slot];
            let Some(w) = b.war.take() else {
                continue;
            };
            b.party_cd = 0;
            b.avoid = None;
            b.hurt_by = None;
            // Back at the town of its spot, whole again; it walks (or takes the
            // gates) to its spot from there, as after any death.
            if !b.respawn(config, now) {
                b.zone = w.home.0;
                b.put(config, w.home.1, w.home.2);
                b.hp = b.max_hp;
                b.respawned = true;
                b.pause_for(now, 1_000);
            }
            b.dirty = true;
            b.left_claims = true;
            b.zone_check = 0;
            b.quest_eval = 0;
            // The chest is looked at with the next check of its gear.
            b.refit = true;
            b.row_dirty = true;
        }
    }

    /// Shows them to the players there.
    pub(super) fn show_home(&self, hub: &mut Hub, out: &[usize]) {
        for &slot in out {
            let b = &self.brains[slot];
            if let Some(h) = hub.hunters.get_mut(&b.id) {
                h.session.event_room = 0;
                h.session.skills.hp = b.hp;
            }
            hub.place_hunter(b.id, b.pos(), true);
        }
    }

    /// What each side of a fighting room sees.
    fn look_around(&mut self, lobby: &Lobby, tick: u64) {
        self.war.views.clear();
        self.war.standing.clear();
        if !self.brains.iter().any(|b| b.war.is_some()) {
            return;
        }
        let monuments = lobby
            .monsters
            .as_ref()
            .map(|w| w.war_monuments())
            .unwrap_or_default();
        let now = skills::now_ms();
        let mut hub = lobby.social.lock().unwrap();
        let hub = &mut *hub;
        // The hub's copies show what the bots are worth now, for a player's hit.
        for b in self.brains.iter().filter(|b| b.war.is_some()) {
            if let Some(h) = hub.hunters.get_mut(&b.id) {
                h.session.combat = b.defended();
            }
            mirror_hp(hub, b.id, b.hp);
        }
        let fighting = |room: u16| hub.events.gates.bdw_fighting(room);
        for (room, nation, view) in monuments {
            if fighting(room) {
                #[cfg(test)]
                {
                    self.war.seen.entry((room, 3 - nation)).or_default()[2] = u64::from(view.hp);
                }
                self.war
                    .views
                    .entry((room, 3 - nation))
                    .or_default()
                    .push(view);
            }
        }
        let mut friends: HashMap<(u16, u8), Fighters> = HashMap::new();
        let bots = self
            .brains
            .iter()
            .filter(|b| b.war.is_some())
            .filter_map(|b| Some((&hub.hunters.get(&b.id)?.session, b.war_blinks(tick))));
        let players = hub.players.values().map(|p| &p.s).filter(|s| {
            s.entered
                && !s.zone_loading
                && !s.is_admin
                && s.skills.buffs.get(&91).is_none_or(|b| now >= b.until)
        });
        let players = players.map(|s| (s, pvp::blinking(s, now)));
        for (s, blinks) in players.chain(bots) {
            let nation = s.character.nation();
            // Ardream, Ronark Land and Bifrost are one open room each.
            let zone = s.position.zone;
            let open = pvp::open_war_zone(zone);
            if s.skills.hp == 0
                || !matches!(nation, 1 | 2)
                || !(open || zone == BDW_ZONE && fighting(s.event_room))
            {
                continue;
            }
            let room = if open {
                fields::key(zone)
            } else {
                s.event_room
            };
            let at = s
                .movement
                .current_position(s.position, std::time::Instant::now());
            let at = if s.player_id >= HUNTER_FIRST {
                s.position
            } else {
                at
            };
            if !matches!(s.character.class % 100, 4 | 11 | 12) {
                friends.entry((room, nation)).or_default().push((
                    s.player_id,
                    (f32::from(at.x) / 10.0, f32::from(at.z) / 10.0),
                ));
            }
            self.war.standing.entry(room).or_default()[usize::from(nation == 2)]
                .push((f32::from(at.x) / 10.0, f32::from(at.z) / 10.0));
            // (Nobody can attack who just came back.)
            if blinks {
                continue;
            }
            self.war
                .views
                .entry((room, 3 - nation))
                .or_default()
                .push(MobView {
                    id: s.player_id,
                    zone,
                    x: at.x,
                    z: at.z,
                    hp: u32::from(s.skills.hp),
                    max_hp: u32::from(s.skills.max_hp),
                    level: s.progress.level,
                    defence: u32::from(s.combat.defence),
                    prototype: 0,
                    radius: 0.0,
                    respawn_seconds: 0,
                    chasing: None,
                    slowed_until: 0,
                    speed: 4.5,
                    reach: 0.0,
                });
        }
        let friends: HashMap<(u16, u8), Friends> =
            friends.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        for b in &mut self.brains {
            let nation = b.nation;
            if let Some(w) = b.war.as_mut() {
                w.friends = friends.get(&(w.room, nation)).cloned().unwrap_or_default();
            }
        }
    }

    /// Lands the strikes the fighting bots made this tick.
    pub(crate) fn war_strikes(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let strikes = std::mem::take(&mut self.war.strikes);
        if strikes.is_empty() {
            return;
        }
        // The fighters' sessions, looked up once.
        let (gates, mut sessions) = {
            let hub = lobby.social.lock().unwrap();
            let sessions: HashMap<u16, Session> = strikes
                .iter()
                .flat_map(|(s, _)| [s.bot, s.target])
                .collect::<HashSet<u16>>()
                .into_iter()
                .filter_map(|id| Some((id, hub.hunters.get(&id)?.session.clone())))
                .collect();
            (hub.events.gates.clone(), sessions)
        };
        for (strike, skill) in strikes {
            let slot = Self::slot(strike.bot);
            let b = &self.brains[slot];
            let nation = b.nation;
            let Some(war) = b.war.as_ref().filter(|_| b.hp > 0 && !b.war_blinks(now)) else {
                continue;
            };
            let (room, trip) = (war.room, war.trip.is_some());
            let (Some(power), Some(own)) = (strike.power, sessions.get(&strike.bot)) else {
                continue;
            };
            if !trip && !gates.bdw_fighting(room) {
                continue;
            }
            let target = strike.target;
            // Damage and death; `None` when it could not reach.
            let landed = if target >= WORLD_IDS {
                lobby
                    .monsters
                    .as_ref()
                    .and_then(|w| w.war_strike(&strike, (nation, room), now))
                    .map(|o| {
                        let mut hub = lobby.social.lock().unwrap();
                        hub.notify_mob_hp(target, o.health.0, o.health.1);
                        (o.damage, o.dead)
                    })
            } else {
                let caster = striker(own, &power);
                if target >= HUNTER_FIRST {
                    let attack = attack_of(&strike, &power, skill);
                    let victim = sessions.get_mut(&target);
                    victim.and_then(|v| {
                        self.strike_bot(lobby, &caster, v, (&strike, &power), &attack, room, now)
                    })
                } else {
                    let mut landed = None;
                    for _ in 0..power.arrows.max(1) {
                        let attack = attack_of(&strike, &power, skill);
                        match pvp::hit_player(
                            lobby,
                            "",
                            &caster,
                            target,
                            attack,
                            false,
                            None,
                            || Ok(()),
                        ) {
                            Ok(hit) => {
                                let (sum, _) = landed.unwrap_or((0, false));
                                landed = Some((sum + hit.damage, hit.dead));
                                if hit.dead {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    landed
                }
            };
            let b = &mut self.brains[slot];
            let Some((damage, dead)) = landed else {
                // It stepped away: closer next time.
                b.chase_at = None;
                if b.role != Role::Melee {
                    b.stand = (b.stand - 2.0).max(config.settings.melee_reach_m);
                }
                continue;
            };
            b.supplies.progress = now;
            if dead && let Some(w) = b.war.as_mut() {
                w.instinct.avenged(target);
            }
            if trip {
                b.supplies.pursuit = Some((target, now));
            }
            #[cfg(test)]
            if !trip {
                let seen = self.war.seen.entry((room, nation)).or_default();
                let on = if target >= WORLD_IDS { 3 } else { 1 };
                seen[0] += 1;
                self.war.area_hits += usize::from(strike.area);
                seen[on] += u64::from(damage);
            }
            // (A skill shows through its own effect.)
            if !skill {
                let result = if dead { 2 } else { u8::from(damage > 0) };
                let out = Out {
                    actor: strike.bot,
                    target: Some(target),
                    packet: attack_packet(result, strike.bot, target),
                };
                lobby.social.lock().unwrap().broadcast_visual(
                    out.actor,
                    out.target,
                    None,
                    &out.packet,
                );
            }
        }
    }

    /// A bot's strike on a bot of the other side.
    #[allow(clippy::too_many_arguments)]
    fn strike_bot(
        &mut self,
        lobby: &Lobby,
        caster: &Session,
        victim: &mut Session,
        (strike, power): (&BotStrike, &Power),
        attack: &Attack,
        room: u16,
        now: u64,
    ) -> Option<(u32, bool)> {
        let mut seed = self.rng.next();
        let v = &mut self.brains[Self::slot(strike.target)];
        let reach = metres(strike.reach + 2.0);
        let far = (v.x - f32::from(strike.from.x)).hypot(v.z - f32::from(strike.from.z));
        if v.hp == 0
            || v.war_blinks(now)
            || v.nation == caster.character.nation()
            || v.war.as_ref().is_none_or(|w| w.room != room)
            || far > reach
        {
            return None;
        }
        victim.combat = v.defended();
        let mut raw = 0u32;
        for _ in 0..power.arrows.max(1) {
            raw += pvp::compute_damage(caster, victim, v.hp, attack, &mut seed);
        }
        let damage = (raw * v.received_percent() / 100).min(u32::from(v.hp));
        v.hurt(damage);
        let dead = v.hp == 0;
        let at = v.at();
        if let Some(w) = v.war.as_mut() {
            w.instinct.struck(strike.bot, now);
            if dead {
                w.instinct.killed(strike.bot, at, now);
            }
        }
        if let Some(t) = v.war.as_mut().and_then(|w| w.trip.as_mut()) {
            t.angry_until = now + fields::ANGRY_MS;
        }
        #[cfg(test)]
        {
            self.fields.seen[0] += usize::from(dead && v.trip().is_some());
        }
        if let Some((_, ms)) = strike.slow
            && let Some(w) = v.war.as_mut()
        {
            w.slowed_until = w.slowed_until.max(now + ms);
        }
        if !dead
            && let Some((amount, ms)) = attack
                .magic
                .and_then(|m| pvp::periodic_tick_amount(victim, m))
            && let Some(w) = v.war.as_mut()
        {
            let l = Lasting {
                amount: amount.unsigned_abs(),
                until: now + ms,
                by: caster.player_id,
            };
            w.lasting.push((l.amount, now + 2_000, l.until, l.by));
        }
        let mut hub = lobby.social.lock().unwrap();
        if dead {
            pvp::record_kill(&mut hub, caster, victim);
            pvp::bot_fell(&mut hub, caster, victim);
        }
        mirror_hp(&mut hub, strike.target, v.hp);
        Some((damage, dead))
    }

    /// One line per side of a room (tests and simulations).
    #[cfg(test)]
    pub(crate) fn war_report_for_test(&self) -> Vec<String> {
        let mut rooms: std::collections::BTreeMap<(u16, u8), Vec<&Brain>> = Default::default();
        for b in &self.brains {
            if let Some(room) = b.war_room() {
                rooms.entry((room, b.nation)).or_default().push(b);
            }
        }
        rooms
            .iter()
            .map(|((room, nation), bots)| {
                let count = |f: &dyn Fn(&Brain) -> bool| bots.iter().filter(|b| f(b)).count();
                let on = |world: bool| {
                    count(&|b| matches!(b.state, State::Fight { mob } if (mob >= WORLD_IDS) == world))
                };
                let seen = self.war.seen.get(&(*room, *nation)).copied().unwrap_or_default();
                let mean = |f: &dyn Fn(&Brain) -> u64| {
                    bots.iter().map(|b| f(b)).sum::<u64>() / bots.len() as u64
                };
                format!(
                    "room {room} nation {nation} jobs {:?} level {} hp {} ac {} alive {} buffed {} on enemies {} on monument {} hits/dmg/monument left/dmg on it {seen:?}",
                    [1, 2, 3, 4].map(|j| count(&|b| b.job == j)),
                    mean(&|b| u64::from(b.level)),
                    mean(&|b| u64::from(b.max_hp)),
                    mean(&|b| u64::from(b.defended().defence)),
                    count(&|b| b.hp > 0),
                    count(&|b| b.supplies.buffs[0].0 != 0),
                    on(false),
                    on(true),
                )
            })
            .collect()
    }

    /// What the bots that fought do afterwards (simulations): how many, by
    /// plan, in the wrong zone, in a party, at their spot, chests held.
    #[cfg(test)]
    pub(crate) fn war_after_for_test(&self, config: &Config) -> String {
        let of: Vec<&Brain> = self
            .brains
            .iter()
            .filter(|b| self.war.fought.contains(&b.id))
            .collect();
        let mut plans: std::collections::BTreeMap<String, usize> = Default::default();
        for b in &of {
            *plans.entry(self.plan_of(b.id).to_owned()).or_default() += 1;
        }
        let count = |f: &dyn Fn(&Brain) -> bool| of.iter().filter(|b| f(b)).count();
        format!(
            "area hits in the war {} fought {} now {plans:?} zone 84 {} dead {} in a party {} at their spot {} fighting {} chests {}",
            self.war.area_hits,
            of.len(),
            count(&|b| b.zone == BDW_ZONE),
            count(&|b| b.hp == 0),
            count(&|b| b.party.is_some()),
            count(&|b| {
                let a = &config.areas[b.area];
                let (x, z) = b.at();
                a.zone == b.zone && (a.x - x).hypot(a.z - z) <= a.radius + 20.0
            }),
            count(&|b| matches!(b.state, State::Fight { .. })),
            of.iter()
                .filter_map(|b| b.nat.as_ref())
                .flat_map(|n| n.bag.iter().chain(&n.inn))
                .filter(|i| i.id == 379_154_000)
                .count(),
        )
    }

    /// Where the bots of a room are and what they do (simulations).
    #[cfg(test)]
    pub(crate) fn war_places_for_test(&self, config: &Config, room: u16) -> Vec<String> {
        self.brains
            .iter()
            .filter(|b| b.war.as_ref().is_some_and(|w| w.room == room))
            .map(|b| {
                let doing = match b.state {
                    State::Idle { .. } => "idle".to_owned(),
                    State::Fight { mob } => format!("on {mob}"),
                    State::Dead { .. } => "dead".to_owned(),
                    State::Walk => "walk".to_owned(),
                    _ => "?".to_owned(),
                };
                let (x, z) = b.at();
                format!(
                    "{} n{} job {} {doing} at {x:.0},{z:.0} walkable {} way {:?} path {} avoid {:?} hp {}",
                    b.id,
                    b.nation,
                    b.job,
                    config.terrain.walkable(BDW_ZONE, x, z),
                    way_down(&config.terrain, (x, z), FIELD).map(|w| w.map(|w| w[0])),
                    b.path.len(),
                    b.avoid.map(|a| a.0),
                    b.hp,
                )
            })
            .collect()
    }

    #[cfg(test)]
    /// Puts lasting damage, a stun and a slow on a bot.
    pub(crate) fn harm_for_test(&mut self, id: u16, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        let mut w = Warrior::new(1, (b.x, b.z), (b.zone, b.x, b.z), None);
        w.lasting.push((5, now + 60_000, now + 90_000, 1));
        w.stunned_until = now + 90_000;
        w.slowed_until = now + 90_000;
        b.war = Some(w);
    }

    /// Brings a bot back to life in its room; who the other side then sees.
    #[cfg(test)]
    pub(crate) fn war_return_for_test(&mut self, config: &Config, id: u16, now: u64) {
        assert!(self.brains[Self::slot(id)].war_respawn(config, now));
    }

    #[cfg(test)]
    pub(crate) fn war_seen_for_test(
        &mut self,
        lobby: &Lobby,
        room: u16,
        id: u16,
        now: u64,
    ) -> bool {
        self.look_around(lobby, now);
        let mut views = self.war.views.iter().filter(|(key, _)| key.0 == room);
        views.any(|(_, v)| v.iter().any(|m| m.id == id))
    }

    #[cfg(test)]
    pub(crate) fn war_queue_for_test(&mut self, id: u16, now: u64) {
        let name = self.brains[Self::slot(id)].name.clone();
        self.war.queued.insert(id, name);
        self.war.queued_until = now + GRACE_MS;
        self.war.busy = true;
    }

    /// Zone, plan and party of a bot, and the zone its save says.
    #[cfg(test)]
    pub(crate) fn war_place_for_test(&self, config: &Config, id: u16) -> (u8, &str, bool, u8) {
        let b = &self.brains[Self::slot(id)];
        let saved = b.identity(config).zone;
        (b.zone, self.plan_of(id), b.party.is_some(), saved)
    }

    #[cfg(test)]
    pub(crate) fn war_counts_for_test(&self) -> (usize, usize) {
        (
            self.war.queued.len(),
            self.brains
                .iter()
                .filter(|b| b.war_room().is_some())
                .count(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_side_is_as_strong_as_the_other_and_has_its_priests() {
        // Eight full rooms at most, two priests each.
        assert_eq!(sides(8, [0, 0], [[20, 90], [30, 80]]), [[16, 48], [16, 48]]);
        // One priest per room when there are few, and no room without one.
        assert_eq!(sides(8, [0, 0], [[2, 90], [30, 80]]), [[2, 14], [4, 12]]);
        assert_eq!(sides(8, [0, 0], [[0, 90], [30, 80]]), [[0, 0], [0, 0]]);
        // Too few for a room of their own.
        assert_eq!(sides(8, [0, 0], [[1, 2], [3, 9]]), [[0, 0], [0, 0]]);
        assert_eq!(sides(8, [0, 0], [[1, 4], [3, 9]]), [[1, 4], [2, 3]]);
        // Players are matched and filled up.
        assert_eq!(sides(8, [1, 0], [[2, 5], [2, 9]]), [[2, 5], [2, 6]]);
        assert_eq!(sides(8, [3, 0], [[0, 0], [2, 9]]), [[0, 0], [2, 1]]);
    }

    #[test]
    fn every_side_reaches_the_field_and_both_monuments() {
        let game = reko_common::game_dir();
        if !game.join("Data/Zones.tbl").exists() {
            return;
        }
        let mut t = Terrain::load(&game, &[BDW_ZONE]);
        if !t.has_zone(BDW_ZONE) {
            return;
        }
        open_gaps(&mut t);
        let places = [FIELD, (44.0, 131.0), (212.0, 133.0)];
        for gap in GAPS {
            for p in gap.windows(2) {
                assert!(t.connected(BDW_ZONE, p[0], p[1]), "{p:?}");
            }
        }
        for a in places {
            for b in places {
                assert_eq!(way_down(&t, a, b), Some(None), "{a:?} {b:?}");
            }
        }
        // On foot, not only on paper, and also from within a gap.
        for (gap, monument) in GAPS.into_iter().zip([places[1], places[2]]) {
            for from in [FIELD, gap[2]] {
                assert!(
                    t.path(BDW_ZONE, from, monument, 20_000).is_some(),
                    "{from:?}"
                );
            }
        }
        let mut rng = Rng::new(7);
        for (side, start) in SURE_STARTS.into_iter().enumerate() {
            let [edge, foot] = BANKS[side];
            for goal in places {
                assert_eq!(way_down(&t, start, goal), Some(Some(&BANKS[side][..])));
                // Stopped half way down, it goes on; nobody climbs back up.
                let half = (edge.0, (edge.1 + foot.1) / 2.0);
                assert_eq!(way_down(&t, half, goal), Some(Some(&BANKS[side][1..])));
                assert_eq!(way_down(&t, goal, start), None);
            }
            for _ in 0..200 {
                let p = start_near(&t, start, side as u8 + 1, &mut rng);
                assert_eq!(way_down(&t, p, FIELD), Some(Some(&BANKS[side][..])));
            }
        }
        // A corner of the terrace without a way out is no start.
        assert_eq!(way_down(&t, (224.0, 220.0), FIELD), None);
    }
}
