//! Mage parties of the natural bots (owner rule). Now and then five or six
//! mages and a priest meet for the Uruks and Harpies, in the homelands with a
//! second priest, a warrior or a rogue who only keeps them company. They stand off from the pack, open together from afar with an ice
//! area spell among the first ones, and then strike with area spells only,
//! stepping back before a monster is in reach: a slowed monster is slower than
//! they are. One of them renews the slow before it runs out; whoever has no
//! great area spell ready casts the quick one of its element.

use super::*;
use crate::monsters::{Home, MobView};

/// The monsters they hunt and the levels of a party for them (owner rule: from
/// 55): slow ones that stand together and only hit from near. Fighting from
/// afar, a mage party may be below the levels of an ordinary one.
const PREY: [(u16, [u8; 2]); 11] = [
    (2251, [55, 74]), // Harpy
    (2201, [55, 74]),
    (1692, [55, 64]), // Uruk Hai
    (1693, [55, 74]), // Uruk Blade
    (2451, [55, 74]), // Stone golem
    (1694, [55, 80]), // Uruk Tron
    (2252, [55, 80]), // Raven Harpy
    (2202, [55, 80]),
    (2452, [62, 80]), // Giant golem (it killed mages of 57)
    (2253, [72, 80]), // Crimson Wing
    (2254, [75, 80]), // Falcon
];
/// Their packs take long, and the way back leads past other monsters: there
/// everybody looks like a monster (Transformation Scroll, owner rule), and only
/// what they strike wakes.
const DISGUISED: [u16; 2] = [2253, 2254];
/// The same for ordinary parties, each from its level on (owner rule): these stand
/// together and one hit nearly kills, but no monster calls the others for help.
/// In disguise a party has only the one it strikes after it, else the whole pack.
const PARTY_DISGUISED: [(u16, u8); 6] = [
    (2452, 60), // Giant golem
    (2451, 62), // Stone golem
    (2154, 62), // Paramun
    (2403, 70), // Dark stone (its hits kill at once at 62)
    (2453, 70),
    (2404, 79), // Titan
];
pub(super) const PARTY_FORM_LEVEL: u8 = 60;
/// A party of fewer is none at a spot of Eslant.
pub(super) const FEW: usize = 3;
/// Metres to the spot from which such a party goes in disguise.
const FORM_M: f32 = 200.0;
/// This near to such a spot nobody puts it off.
const AMONG_M: f32 = 80.0;
/// The monsters they turn into, each as likely, and for how long (ms). Owner rule:
/// no big ones, and an archer always as the Orc bandit officer with the bow.
const KOBOLD: u32 = 472090;
const SKELETONS: [u32; 2] = [472110, 472202];
const ORC_SORCERER: u32 = 472300;
const ORC_ARCHER: u32 = 472310;
const ORC_WARRIOR: u32 = 472320;
const FORM_MS: u64 = 3_600_000;
/// Harpies want one of this level at least in the party (owner rule).
const LED: [u16; 4] = [2251, 2201, 2252, 2202];
const LED_BY: u8 = 60;
/// Packs that are no spot (zone, metres): the way to this one, the Raven
/// Harpies in the south of El Morad's Eslant, kills the parties before they
/// are there (every simulated one).
const NO_WAY: [(u8, (f32, f32)); 1] = [(12, (411.0, 270.0))];
/// Fewest monsters of a pack worth a spot of its own.
const PACK_MOBS: usize = 4;
/// Mages of a party made for this, and the fewest it goes on with.
const MAGES: [usize; 2] = [5, 6];
const MAGES_LEAST: usize = 4;
/// Such parties a nation has at a time, each at a spot of its own, and the next
/// one this long after the last was made (ms); the first this long after the
/// server start.
const PARTIES: usize = 3;
const PAUSE_MS: [u64; 2] = [8 * 60_000, 20 * 60_000];
const FIRST_MS: [u64; 2] = [10 * 60_000, 40 * 60_000];
/// Parties are looked for this often (ms), and a bot is called again after.
const GATHER_EVERY_MS: u64 = 3 * 60_000;
const CALL_CD_MS: u64 = 3 * 60 * 60_000;
/// How long such a party stays together (ms).
const TOGETHER_MS: [u64; 2] = [35 * 60_000, 60 * 60_000];
/// Metres round a pack of its spot in which the party plans together.
const FIELD_M: f32 = 75.0;
/// Metres to the pack's middle they open from, and to its nearest monster.
const OPEN_M: f32 = 23.5;
const CLEAR_M: f32 = 16.0;
/// Reach of the area spells (metres) and what is kept for the monsters' walk.
const RANGE_M: f32 = 24.5;
/// Packs of the same monsters this near to theirs, or to one of those, are hunted
/// in turn (metres between their homes); bots or players this near to one's home
/// hold it.
const ROUND_M: f32 = 90.0;
const HELD_M: f32 = 25.0;
/// Monsters whose homes are this near to one another are a pack (metres).
const HOME_M: f32 = 14.0;
/// A monster this long overdue is not waited for (ms).
const OVERDUE_MS: u64 = 10_000;
/// Another pack is chosen when it saves this much time (ms).
const RATHER_MS: u64 = 4_000;
/// The slow is renewed this long before it ends (ms).
const RENEW_MS: u64 = 3_500;
/// They open without those still on their way after this (ms); with fewer than
/// three mages only after the longer one. Who is farther than this from the
/// standing point is not waited for at all (metres).
const LATE_MS: u64 = 2_000;
const FEW_MS: u64 = 15_000;
const NEAR_M: f32 = 40.0;
/// They stand still this long before they try something else (ms), and leave a
/// monster they cannot reach alone this long.
const STUCK_MS: u64 = 20_000;
const SHUN_MS: u64 = 60_000;
/// Metres kept free when a cast begins, beyond what a monster walks during it,
/// and metres more they step back to.
const SAFE_M: f32 = 2.0;
const BACK_M: f32 = 6.0;
const CAST_S: f32 = 1.6;
/// What a monster may walk during a cast (metres): a slow is only counted on
/// this far inside its edge, and nothing unslowed may be this near to a strike.
const STRAY_M: f32 = 2.5;
/// From the beginning of an area spell to its landing (ms; whole ticks).
const LANDS_MS: u64 = 1_500;
/// The slow must last until a spell begun now has landed (ms).
const LAND_MS: u64 = 2_200;

/// An area spell: its radius (metres) and its slow (percent of the speed left,
/// milliseconds).
#[derive(Clone, Copy, Debug)]
pub(super) struct AreaSpell {
    pub skill: Skill,
    pub radius: f32,
    pub slow: Option<(u16, u64)>,
}

/// An area spell being cast at a place (metres).
#[derive(Clone, Copy, Debug)]
pub(super) struct AreaCast {
    spell: AreaSpell,
    at: (f32, f32),
    lands: u64,
}

/// A monster of the pack as the party sees it (metres, metres per second).
#[derive(Clone, Copy, Debug)]
struct Foe {
    id: u16,
    at: (f32, f32),
    /// Where it will be when a cast begun now lands.
    soon: (f32, f32),
    awake: bool,
    slowed_until: u64,
    /// Slowed when a spell begun now lands: only then is it struck.
    iced: bool,
    speed: f32,
    reach: f32,
}

/// What the party does this tick.
#[derive(Debug, Default)]
pub(super) struct Order {
    area: usize,
    /// Home of the pack they are after.
    site: (f32, f32),
    /// The middle of its monsters, as the spells reach it.
    mid: (f32, f32),
    /// Homes of all packs they hunt.
    homes: Vec<(f32, f32)>,
    foes: Vec<Foe>,
    /// Other living monsters near the spot: nobody backs into them.
    others: Vec<(f32, f32)>,
    /// The attack is on.
    go: bool,
    /// Everybody goes as a monster.
    disguised: bool,
    stand: (f32, f32),
    /// The middle of its mages.
    crowd: (f32, f32),
    /// The mages of the party, each with its own place in the line.
    line: Vec<u16>,
    /// Who casts an ice area spell now: the spell and the place.
    slow: SlowPlan,
}

/// A place and a radius (metres).
type Circle = ((f32, f32), f32);

/// By caster: the spell and the place.
type SlowPlan = HashMap<u16, (usize, (f32, f32))>;

struct MageParty {
    area: usize,
    until: u64,
    /// Since when a pack waits for the party to open.
    waiting: Option<u64>,
    /// The side they stand on (radians).
    side: Option<f32>,
    /// Home of the pack they are after, and its monsters they have begun with:
    /// all of them die before the next pack.
    pack: Option<(f32, f32)>,
    begun: HashSet<u16>,
    /// When they last did something (a spell or a walk to another pack), and the
    /// monsters after them that they cannot reach, until when.
    acted: u64,
    shunned: HashMap<u16, u64>,
    /// Since when a monster is dead.
    dead: HashMap<u16, u64>,
    /// Where the monsters near it were at the last tick, and when.
    seen: HashMap<u16, (f32, f32)>,
    seen_at: u64,
    #[cfg(test)]
    guesses: Vec<(u64, u16, (f32, f32), bool)>,
    #[cfg(test)]
    misses: Vec<(f32, bool)>,
}

/// The mage parties there are, and who was in one lately (names).
#[derive(Default)]
pub(super) struct MageParties {
    list: HashMap<u32, MageParty>,
    called: HashMap<String, u64>,
    /// Every spawn of the monsters they hunt.
    homes: Vec<Home>,
    next: u64,
    /// When the next one may be made, by nation (0: not drawn yet).
    due: [u64; 2],
    /// When a nation's last party for each monster was made, and for each spot.
    hunted: HashMap<(u8, u16), u64>,
    been: HashMap<(u8, usize), u64>,
}

/// Simulation: only spots whose name holds one of `SIM_MAGE_SPOT` (`|` between).
#[cfg(test)]
fn sim_spot(name: &str) -> bool {
    std::env::var("SIM_MAGE_SPOT").map_or(true, |v| v.split('|').any(|v| name.contains(v)))
}
#[cfg(not(test))]
fn sim_spot(_: &str) -> bool {
    true
}

/// Whether a bot of this level carries Transformation Scrolls for its parties.
pub(super) fn disguises(level: u8) -> bool {
    level >= PARTY_FORM_LEVEL
}

/// The monsters a bot of this job may turn into.
fn forms(job: u8, archer: bool) -> Vec<u32> {
    if archer {
        return vec![ORC_ARCHER];
    }
    let mut forms = vec![KOBOLD];
    forms.extend(SKELETONS);
    match job {
        1 => forms.push(ORC_WARRIOR),
        3 => forms.push(ORC_SORCERER),
        _ => {}
    }
    forms
}

/// Whether an ordinary party hunts at this spot in disguise.
pub(super) fn party_disguise(area: &Area) -> bool {
    party_form_level(area).is_some()
}

/// The level from which a party in disguise may hunt there.
pub(super) fn party_form_level(area: &Area) -> Option<u8> {
    let low = |p: &u16| PARTY_DISGUISED.iter().find(|d| d.0 == *p).map(|d| d.1);
    let lows: Option<Vec<u8>> = area.protos.iter().map(low).collect();
    lows?.into_iter().max()
}

/// What a mage party hunts at a spot of these monsters, and its levels for it.
fn prey(protos: &[u16]) -> Option<(u16, [u8; 2])> {
    PREY.iter().find(|(p, _)| protos.contains(p)).copied()
}

/// Spots for mage parties (owner rule: nobody has to define them): each group of
/// packs of their monsters, found in the spawns, where the data has no spot.
pub(super) fn mage_areas(db: &Connection, areas: &[Area]) -> Vec<Area> {
    type Spawn = (u16, u8, (f32, f32), String);
    let spawns: Vec<Spawn> = db
        .prepare(
            "SELECT prototype,zone,(x0+x1)/20.0,(z0+z1)/20.0,name FROM world_spawns
             WHERE monster=1 AND kind=0 AND regen_type=0 AND zone IN(1,2,11,12) ORDER BY id",
        )
        .and_then(|mut q| {
            q.query_map([], |r| {
                let at = (r.get::<_, f64>(2)? as f32, r.get::<_, f64>(3)? as f32);
                Ok((r.get(0)?, r.get(1)?, at, r.get(4)?))
            })?
            .collect()
        })
        .unwrap_or_default();
    let mut out: Vec<Area> = Vec::new();
    for (proto, level) in PREY {
        for zone in [1u8, 2, 11, 12] {
            let nation = zone % 10;
            let mut name = "";
            let mut packs: Vec<((f32, f32), usize)> = Vec::new();
            for (_, _, at, text) in spawns.iter().filter(|s| s.0 == proto && s.1 == zone) {
                name = text.trim();
                match packs
                    .iter_mut()
                    .find(|(home, _)| apart(*home, *at) <= HOME_M)
                {
                    Some(pack) => pack.1 += 1,
                    None => packs.push((*at, 1)),
                }
            }
            let closed = |at| {
                NO_WAY
                    .iter()
                    .any(|n| n.0 == zone && apart(n.1, at) <= HOME_M)
            };
            packs.retain(|p| p.1 >= PACK_MOBS && !closed(p.0));
            let mut number = 0;
            while let Some((first, _)) = packs.pop() {
                // Packs near one another are hunted in turn: one spot for them.
                let mut group = vec![first];
                while let Some(i) = packs
                    .iter()
                    .position(|p| group.iter().any(|&g| apart(g, p.0) <= ROUND_M))
                {
                    group.push(packs.swap_remove(i).0);
                }
                let listed = areas.iter().any(|a| {
                    a.zone == zone
                        && a.natural
                        && !a.quest
                        && !a.removed
                        && a.protos.contains(&proto)
                        && group
                            .iter()
                            .any(|&g| apart(g, (a.x, a.z)) <= a.radius + SPOT_MARGIN_M)
                });
                if listed {
                    continue;
                }
                let mid = middle(group.iter().copied()).unwrap_or(first);
                let (x, z) = group
                    .into_iter()
                    .min_by(|&a, &b| apart(a, mid).total_cmp(&apart(b, mid)))
                    .unwrap_or(first);
                number += 1;
                let land = match zone {
                    1 => "Luferson",
                    2 => "El Morad",
                    11 => "Karus Eslant",
                    _ => "El Morad Eslant",
                };
                out.push(Area {
                    name: format!("Mages {land} {name} {number}"),
                    zone,
                    nation,
                    x,
                    z,
                    radius: 20.0,
                    level,
                    hunters: [0, 0],
                    protos: vec![proto],
                    natural: true,
                    min_party: MAGES[0] + 1,
                    removed: false,
                    quest: false,
                    mages: true,
                });
            }
        }
    }
    tracing::info!(spots = out.len(), "mage spots made from the spawns");
    out
}

/// Monsters that appear at one place, dead ones too.
struct Pack {
    home: (f32, f32),
    mobs: Vec<Home>,
}

impl Pack {
    /// Milliseconds until all of it stands there again (0: it does); one that is
    /// long overdue does not count.
    fn whole_in(&self, dead: &HashMap<u16, u64>, now: u64) -> u64 {
        self.mobs
            .iter()
            .filter_map(|m| {
                let due = dead.get(&m.id)? + m.respawn_ms;
                (now < due + OVERDUE_MS).then(|| due.saturating_sub(now).max(500))
            })
            .max()
            .unwrap_or(0)
    }
}

fn apart(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn middle(points: impl Iterator<Item = (f32, f32)>) -> Option<(f32, f32)> {
    let (mut n, mut sum) = (0.0f32, (0.0, 0.0));
    for p in points {
        n += 1.0;
        sum = (sum.0 + p.0, sum.1 + p.1);
    }
    (n > 0.0).then(|| (sum.0 / n, sum.1 / n))
}

/// The unit vector from `a` to `b`.
fn towards(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let d = apart(a, b).max(0.01);
    ((b.0 - a.0) / d, (b.1 - a.1) / d)
}

/// How far a running monster gets (metres) until a spell begun now lands: slower
/// from the moment an ice spell on its way (`slowing`: when it lands, percent of
/// the speed left) reaches it.
fn walk_until(speed: f32, now: u64, slowing: Option<(u64, u16)>) -> f32 {
    let seconds = |ms: u64| ms as f32 / 1000.0;
    match slowing {
        Some((lands, percent)) => {
            let free = lands.saturating_sub(now).min(LANDS_MS);
            speed * (seconds(free) + seconds(LANDS_MS - free) * f32::from(percent) / 100.0)
        }
        None => speed * seconds(LANDS_MS),
    }
}

/// The point `walks` metres on from `at` towards `to`, no nearer than `reach`.
fn meet(at: (f32, f32), to: (f32, f32), reach: f32, walks: f32) -> (f32, f32) {
    let go = walks.min((apart(at, to) - reach).max(0.0));
    let way = towards(at, to);
    (at.0 + way.0 * go, at.1 + way.1 * go)
}

/// A monster that is after nobody walks on as it did since the last tick.
fn drift_on(before: Option<(f32, f32)>, at: (f32, f32), now: u64, then: u64) -> (f32, f32) {
    let passed = now.saturating_sub(then);
    match before.filter(|&b| (1..=1_500).contains(&passed) && apart(b, at) < 6.0) {
        Some(b) => {
            let more = LANDS_MS as f32 / passed as f32;
            (at.0 + (at.0 - b.0) * more, at.1 + (at.1 - b.1) * more)
        }
        None => at,
    }
}

/// The place within `RANGE_M` of `from` where a spell of `radius` metres
/// reaches the most of the points, `margin` metres inside its edge: at one of them, between two, or in the middle
/// of all, and none of the `spared` ones. Returns it with their number.
fn best_place(
    points: &[(f32, f32)],
    spared: &[(f32, f32)],
    radius: f32,
    margin: f32,
    from: (f32, f32),
) -> Option<((f32, f32), usize)> {
    let mut places: Vec<(f32, f32)> = points.to_vec();
    places.extend(middle(points.iter().copied()));
    for (i, a) in points.iter().enumerate() {
        for b in &points[i + 1..] {
            places.push(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0));
        }
    }
    let hits = |c: (f32, f32)| {
        points
            .iter()
            .filter(|&&p| apart(p, c) <= radius - margin)
            .count()
    };
    let spread = |c: (f32, f32)| points.iter().map(|&p| apart(p, c)).sum::<f32>();
    places
        .into_iter()
        // (The ground target goes out in whole metres.)
        .map(|c| (c.0.round(), c.1.round()))
        .filter(|&c| apart(c, from) <= RANGE_M)
        .filter(|&c| spared.iter().all(|&s| apart(s, c) > radius + STRAY_M))
        .map(|c| (c, hits(c)))
        .filter(|&(_, n)| n > 0)
        .max_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| spread(b.0).total_cmp(&spread(a.0)))
        })
}

/// The packets of an area spell: no target, the place in whole metres.
/// Enemies together that a mage in the war leaves its single spells for.
const WAR_GROUP: usize = 4;

/// Whether one of a mage's good single spells (half its best one's damage or
/// more) is off recast.
fn single_ready(skills: &[Skill], mana: u16, might: &builds::Might, now: u64) -> bool {
    let harm = |s: &Skill| might.damage(&s.info);
    let spells = || skills.iter().filter(|s| s.info.kind == 3);
    let best = spells().map(harm).fold(0.0, f32::max);
    spells().any(|s| s.ready_at <= now && s.info.mana <= mana && harm(s) * 2.0 >= best)
}

fn area_packet(stage: u8, skill: u32, caster: u16, at: (f32, f32)) -> Vec<u8> {
    let mut p = skill_packet(stage, skill, caster, u16::MAX, 3, 0);
    p[10..12].copy_from_slice(&(at.0 as i16).to_le_bytes());
    p[14..16].copy_from_slice(&(at.1 as i16).to_le_bytes());
    p
}

impl Brain {
    /// Alone in Eslant with a spot for a whole party.
    pub(super) fn lone_in_eslant(&self, area: &Area) -> bool {
        matches!(self.zone, 11 | 12)
            && area.zone == self.zone
            && area.min_party >= quests::ESLANT_PARTY
    }

    /// Transformation Scrolls to spare for the party: less than none when it
    /// needs one itself.
    pub(super) fn spare_forms(&self) -> i64 {
        let have = self
            .nat
            .as_ref()
            .map_or(0, |n| n.count_of(economy::DISGUISE));
        i64::from(have) + i64::from(self.form_given) - i64::from(self.disguise.is_none())
    }

    /// In a party that hunts in disguise: puts it on before the pack sees it.
    pub(super) fn party_form(
        &mut self,
        config: &Config,
        info: Option<&life::PartyInfo>,
        now: u64,
        out: &mut Vec<Out>,
    ) -> bool {
        let area = &config.areas[self.area];
        self.disguise.is_none()
            && info.is_some_and(|i| i.disguised == Some(self.area))
            && self.plan == Plan::Hunt
            && self.anchor.is_none()
            && self.zone == area.zone
            && apart(self.at(), (area.x, area.z)) <= FORM_M
            && self.wear_form(now, out)
    }

    fn slows(&self) -> bool {
        self.area_spells.iter().any(|s| s.slow.is_some())
    }

    /// Whether its session and the day's play time last that much longer (ms).
    fn stays_for(&self, ms: u64, now: u64) -> bool {
        self.session_end >= now + ms
            && self
                .nat
                .as_ref()
                .is_some_and(|n| n.played_ms + ms <= n.budget_ms)
    }

    /// May begin an area spell now.
    fn casts_free(&self, now: u64) -> bool {
        self.job == 3
            && self.area_cast.is_none()
            && self.cast.is_none()
            && now >= self.next_swing
            && self.hp > 0
    }

    fn area_ready(&self, spell: &AreaSpell, now: u64) -> bool {
        spell.skill.ready_at <= now && spell.skill.info.mana <= self.supplies.mana
    }

    /// One tick in a mage party. `false`: the bot is not at the spot, it walks
    /// there like any other.
    pub(super) fn mage_step(
        &mut self,
        config: &Config,
        order: &Order,
        view: &[&MobView],
        now: u64,
        step: f32,
        acts: &mut Acts,
    ) -> bool {
        if self.plan != Plan::Hunt
            || self.anchor.is_some()
            || self.area != order.area
            || self.trip_member
            || !order.homes.iter().any(|&h| apart(self.at(), h) <= FIELD_M)
        {
            self.area_cast = None;
            return false;
        }
        if order.disguised && self.wear_form(now, acts.out) {
            return true;
        }
        if let Some(cast) = self.area_cast {
            self.path.clear();
            // (The tick may come a little early.)
            if now + 100 >= cast.lands {
                self.area_cast = None;
                if now < cast.lands + 2_000 {
                    acts.counters.area_possible += order.foes.len();
                    self.land(&cast, view, now, acts);
                }
            }
            return true;
        }
        let me = self.at();
        let awake = || order.foes.iter().filter(|f| f.awake);
        let nearest = order
            .foes
            .iter()
            .filter(|f| f.awake || !order.go)
            .min_by(|a, b| apart(a.at, me).total_cmp(&apart(b.at, me)));
        self.state = match nearest.filter(|_| order.go) {
            Some(f) => State::Fight { mob: f.id },
            None => State::Idle { until: now },
        };
        self.regen_for(
            &config.settings,
            config.settings.tick_ms as f32 / 1000.0,
            0.2,
        );
        if order.go && self.casts_free(now) {
            // The slow comes before everything else, its caster's safety too.
            if let Some(&(index, at)) = order.slow.get(&self.id)
                && let Some(spell) = self.area_spells.get(index).copied()
                && self.area_ready(&spell, now)
            {
                self.begin_area(index, spell, at, now, acts);
                return true;
            }
        }
        // Monsters it can outrun are not let into reach. (Before one that is
        // not slowed running is no use: it casts on, the slow is coming.)
        let run = f32::from(self.speed(&config.settings)) / 10.0;
        let more = if self.job == 3 { 0.0 } else { 4.0 };
        let back = if self.steps_back { BACK_M } else { 0.0 };
        self.steps_back = awake()
            .filter(|f| f.speed < run * 0.9)
            .any(|f| apart(f.at, me) - f.reach < f.speed * CAST_S + SAFE_M + more + back);
        if self.steps_back {
            self.step_back(config, order, me, now);
            self.walk(config, step);
            return true;
        }
        if self.job != 3 {
            // Behind the mages; a warrior or rogue does not fight (owner rule).
            let from = middle(order.foes.iter().map(|f| f.at)).unwrap_or(order.site);
            let away = towards(from, order.crowd);
            let goal = (order.crowd.0 + away.0 * 4.0, order.crowd.1 + away.1 * 4.0);
            if apart(me, goal) > 5.0 {
                self.step_to(config, me, goal, now);
                self.walk(config, step);
            } else {
                self.path.clear();
            }
            return true;
        }
        if !order.go {
            // To its place in the line; round the pack, not through it.
            let goal = self.place_in_line(order);
            // (One that stops short of its place may not reach the pack.)
            let reaches = apart(me, order.mid) <= RANGE_M - 0.3;
            if apart(me, goal) > if reaches { 1.5 } else { 0.2 } {
                let goal = round_the_pack(order, me, goal);
                self.step_to(config, me, goal, now);
                self.walk(config, step);
            } else {
                self.path.clear();
                self.face(order.site.0 * 10.0, order.site.1 * 10.0, acts.out);
            }
            return true;
        }
        if !self.casts_free(now) {
            return true;
        }
        if self.cast_power(now, acts) {
            return true;
        }
        if let Some((index, at)) = self.best_area(order, view, now) {
            let spell = self.area_spells[index];
            self.begin_area(index, spell, at, now, acts);
            return true;
        }
        if let Some(f) = nearest
            && apart(f.at, me) > OPEN_M
        {
            // Too far after its steps back: to the edge of its reach again.
            let back = towards(f.at, me);
            let goal = (f.at.0 + back.0 * 21.0, f.at.1 + back.1 * 21.0);
            self.step_to(config, me, goal, now);
            self.walk(config, step);
        }
        true
    }

    /// Uses a Transformation Scroll, like a player: not while it casts, and it
    /// gives up the buffs it has. `true`: it did.
    fn wear_form(&mut self, now: u64, out: &mut Vec<Out>) -> bool {
        if self.disguise.is_some()
            || self.hp == 0
            || self.area_cast.is_some()
            || self.cast.is_some()
            || !crate::transformation::permitted_zone(self.zone)
            || !(std::mem::take(&mut self.form_given)
                || self
                    .nat
                    .as_mut()
                    .is_some_and(|n| n.take_item(economy::DISGUISE, 1)))
        {
            return false;
        }
        let forms = forms(self.job, self.role == Role::Archer);
        let form = forms[self.rng.range(0, forms.len() as u64 - 1) as usize];
        self.disguise = Some((form, now + FORM_MS));
        for buff in &mut self.supplies.buffs {
            buff.1 = buff.1.min(now);
        }
        self.path.clear();
        self.next_swing = self.next_swing.max(now + 1_000);
        out.push(self.form_packet());
        true
    }

    /// What it looks like now, for everybody near.
    pub(super) fn form_packet(&self) -> Out {
        let mut packet = vec![0x29];
        packet.extend(self.id.to_le_bytes());
        packet.push(3);
        packet.extend(self.disguise.map_or(1, |d| d.0).to_le_bytes());
        Out {
            actor: self.id,
            target: None,
            packet,
        }
    }

    /// Who comes near later sees the disguise too.
    pub(super) fn show_disguise(&self, session: &mut Session) {
        session.blink_until = self.war_blinks_until();
        let buffs = &mut session.skills.buffs;
        match self.disguise {
            Some((skill, until)) => {
                buffs.insert(
                    crate::transformation::CATEGORY,
                    crate::skills::Buff { skill, until },
                );
            }
            None => {
                buffs.remove(&crate::transformation::CATEGORY);
            }
        }
    }

    /// In the Border Defence War: an area spell on enemies that stand together
    /// (`foes`, metres). Single spells come first (owner rule): one of those
    /// ready, it takes a group of four, else two. `true`: it is casting.
    pub(super) fn war_area(
        &mut self,
        view: &[&MobView],
        foes: &[(u16, (f32, f32))],
        now: u64,
        acts: &mut Acts,
    ) -> bool {
        if let Some(cast) = self.area_cast {
            self.path.clear();
            // (The tick may come a little early.)
            if now + 100 >= cast.lands {
                self.area_cast = None;
                if now < cast.lands + 2_000 {
                    self.land(&cast, view, now, acts);
                }
            }
            return true;
        }
        if !self.casts_free(now) || self.heal.is_some() || self.supplies.occupied() {
            return false;
        }
        let points: Vec<(f32, f32)> = foes.iter().map(|f| f.1).collect();
        let Some(sample) = foes.first().and_then(|f| view.iter().find(|m| m.id == f.0)) else {
            return false;
        };
        let might = self.might(sample);
        let least = if single_ready(&self.skills, self.supplies.mana, &might, now) {
            WAR_GROUP
        } else {
            2
        };
        let best = self
            .area_spells
            .iter()
            .enumerate()
            .filter(|(_, s)| self.area_ready(s, now))
            .filter_map(|(i, s)| {
                let (at, hits) = best_place(&points, &[], s.radius, 1.0, self.at())?;
                (hits >= least).then(|| (i, *s, at, might.damage(&s.skill.info) * hits as f32))
            })
            .max_by(|a, b| a.3.total_cmp(&b.3));
        let Some((index, spell, at, _)) = best else {
            return false;
        };
        self.begin_area(index, spell, at, now, acts);
        true
    }

    /// The ready area spell that does the most damage, and where.
    fn best_area(&self, order: &Order, view: &[&MobView], now: u64) -> Option<(usize, (f32, f32))> {
        let points: Vec<(f32, f32)> = order
            .foes
            .iter()
            .filter(|f| f.iced || f.awake)
            .map(|f| f.soon)
            .collect();
        // One that runs at them is struck on its way, slowed or not; one that is
        // not after them yet only once ice reaches it (owner rule).
        let free: Vec<(f32, f32)> = order
            .foes
            .iter()
            .filter(|f| !f.iced && !f.awake)
            .flat_map(|f| [f.at, f.soon])
            .chain(order.others.iter().copied())
            .collect();
        let sample = order
            .foes
            .first()
            .and_then(|f| view.iter().find(|m| m.id == f.id))?;
        let might = self.might(sample);
        self.area_spells
            .iter()
            .enumerate()
            .filter(|(_, s)| self.area_ready(s, now))
            .filter_map(|(i, s)| {
                let (at, hits) = best_place(&points, &free, s.radius, 1.0, self.at())?;
                Some((i, at, might.damage(&s.skill.info) * hits as f32))
            })
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(i, at, _)| (i, at))
    }

    fn begin_area(
        &mut self,
        index: usize,
        spell: AreaSpell,
        at: (f32, f32),
        now: u64,
        acts: &mut Acts,
    ) {
        let info = spell.skill.info;
        self.path.clear();
        self.face(at.0 * 10.0, at.1 * 10.0, acts.out);
        self.supplies.mana -= info.mana;
        self.area_spells[index].skill.ready_at = now + info.cooldown_ms.max(info.cast_ms);
        self.next_swing = self.attack_due(now) + info.cast_ms + builds::CAST_GAP_MS;
        self.last_attack_skill = Some(spell.skill.id);
        self.area_cast = Some(AreaCast {
            spell,
            at,
            lands: now + info.cast_ms,
        });
        acts.out.push(Out {
            actor: self.id,
            target: None,
            packet: area_packet(1, spell.skill.id, self.id, at),
        });
    }

    /// The spell lands: every monster within its radius is struck, and slowed by
    /// an ice spell.
    fn land(&mut self, cast: &AreaCast, view: &[&MobView], now: u64, acts: &mut Acts) {
        let info = cast.spell.skill.info;
        for stage in [2u8, 3] {
            if stage == 3 || info.flies {
                acts.out.push(Out {
                    actor: self.id,
                    target: None,
                    packet: area_packet(stage, cast.spell.skill.id, self.id, cast.at),
                });
            }
        }
        acts.skill_hits.insert(self.id);
        let from = Position {
            zone: self.zone,
            x: (cast.at.0 * 10.0).clamp(0.0, 65_000.0) as u16,
            z: (cast.at.1 * 10.0).clamp(0.0, 65_000.0) as u16,
            y: self.y,
        };
        let power = self.skill_power(100, &info, now);
        let mut hits = 0;
        for mob in view.iter().filter(|m| {
            m.hp > 0
                && m.zone == self.zone
                && apart((f32::from(m.x) / 10.0, f32::from(m.z) / 10.0), cast.at)
                    <= cast.spell.radius
        }) {
            hits += 1;
            acts.strikes.push(BotStrike {
                raid: false,
                area: true,
                slow: cast.spell.slow,
                bot: self.id,
                target: mob.id,
                amount: 1,
                power,
                reach: cast.spell.radius,
                from,
            });
        }
        acts.counters.area_casts += 1;
        acts.counters.area_hits += hits;
    }

    /// Its place in the line at the standing point, the pack's middle in reach.
    fn place_in_line(&self, order: &Order) -> (f32, f32) {
        let out = towards(order.site, order.stand);
        let rank = order.line.iter().position(|&m| m == self.id).unwrap_or(0);
        let n = rank as f32 - order.line.len().saturating_sub(1) as f32 / 2.0;
        let place = (
            order.stand.0 - out.1 * n * 1.3,
            order.stand.1 + out.0 * n * 1.3,
        );
        let off = apart(place, order.mid);
        if off <= OPEN_M {
            return place;
        }
        let part = OPEN_M / off;
        (
            order.mid.0 + (place.0 - order.mid.0) * part,
            order.mid.1 + (place.1 - order.mid.1) * part,
        )
    }

    fn step_to(&mut self, config: &Config, me: (f32, f32), goal: (f32, f32), now: u64) {
        if !self.path.is_empty() && now < self.step_plan_at {
            return;
        }
        self.step_plan_at = now + 1_000;
        if let Found::Path(leg) = config.find_path(self.zone, me, goal, 2_500) {
            self.walk_tag = search::CHASE;
            self.set_path(&leg);
            self.packet_due = true;
        }
    }

    /// A few metres away from the monsters after it: where none is near, not
    /// into others, and not far from the spot.
    fn step_back(&mut self, config: &Config, order: &Order, me: (f32, f32), now: u64) {
        if !self.path.is_empty() && now < self.step_plan_at {
            return;
        }
        let awake: Vec<&Foe> = order.foes.iter().filter(|f| f.awake).collect();
        let Some(from) = awake
            .iter()
            .min_by(|a, b| apart(a.at, me).total_cmp(&apart(b.at, me)))
            .map(|f| f.at)
        else {
            return;
        };
        let away = (me.1 - from.1).atan2(me.0 - from.0);
        let sleepers = order
            .foes
            .iter()
            .filter(|f| !f.awake)
            .map(|f| f.at)
            .chain(order.others.iter().copied());
        let sleepers: Vec<(f32, f32)> = sleepers.collect();
        let mut goals: Vec<(f32, (f32, f32))> =
            [0.0f32, 0.5, -0.5, 1.0, -1.0, 1.5, -1.5, 2.1, -2.1]
                .into_iter()
                .map(|turn| {
                    let angle = away + turn;
                    (me.0 + angle.cos() * 8.0, me.1 + angle.sin() * 8.0)
                })
                .filter(|&g| {
                    config.terrain.walkable(self.zone, g.0, g.1)
                        && config.terrain.connected(self.zone, me, g)
                })
                .map(|g| {
                    let clear = awake
                        .iter()
                        .map(|f| apart(f.at, g) - f.reach)
                        .fold(f32::MAX, f32::min);
                    let woken: f32 = sleepers
                        .iter()
                        .map(|&s| (CLEAR_M - apart(s, g)).max(0.0))
                        .fold(0.0, f32::max);
                    let far = (apart(g, order.site) - 60.0).max(0.0);
                    (clear - 1.5 * woken - far, g)
                })
                .collect();
        goals.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.step_plan_at = now + 1_000;
        for (_, goal) in goals.into_iter().take(2) {
            if let Found::Path(leg) = config.find_path(self.zone, me, goal, 1_200) {
                self.walk_tag = search::CHASE;
                self.set_path(&leg);
                self.packet_due = true;
                return;
            }
        }
    }
}

/// The next point of a way to `goal` that keeps off the pack.
fn round_the_pack(order: &Order, me: (f32, f32), goal: (f32, f32)) -> (f32, f32) {
    let Some(mid) = middle(order.foes.iter().map(|f| f.at)) else {
        return goal;
    };
    let angle = |p: (f32, f32)| (p.1 - mid.1).atan2(p.0 - mid.0);
    let mut turn = angle(goal) - angle(me);
    while turn > std::f32::consts::PI {
        turn -= std::f32::consts::TAU;
    }
    while turn < -std::f32::consts::PI {
        turn += std::f32::consts::TAU;
    }
    if turn.abs() < 0.9 || apart(me, mid) < 12.0 {
        return goal;
    }
    let next = angle(me) + 0.8 * turn.signum();
    let ring = OPEN_M + 6.0;
    (mid.0 + next.cos() * ring, mid.1 + next.sin() * ring)
}

impl Squad {
    /// Whether a party is a mage party: it keeps its members and its spot.
    pub(super) fn mage_party(&self, party: Option<u32>) -> bool {
        party.is_some_and(|p| self.mages.list.contains_key(&p))
    }

    /// The ordinary parties that hunt in disguise: there is one or a scroll for
    /// everybody, and at the spot who has two gives one to a mate without. A
    /// party too low for its spot without them leaves it.
    pub(super) fn party_disguises(
        &mut self,
        config: &Config,
        views: &mut HashMap<u32, life::PartyInfo>,
        now: u64,
    ) {
        for (id, info) in views {
            let Some(party) = self.parties.get(id) else {
                continue;
            };
            // An emptied party has no leader (0) until it is dropped.
            if !party.members.contains(&party.leader) {
                continue;
            }
            let at = self.brains[Self::slot(party.leader)].area;
            let area = &config.areas[at];
            if !party_disguise(area) || info.mages.is_some() {
                continue;
            }
            let slots: Vec<usize> = party.members.iter().map(|&m| Self::slot(m)).collect();
            if slots
                .iter()
                .map(|&m| self.brains[m].spare_forms())
                .sum::<i64>()
                >= 0
            {
                info.disguised = Some(at);
                for &m in &slots {
                    let b = &self.brains[m];
                    if b.spare_forms() >= 0
                        || b.zone != area.zone
                        || apart(b.at(), (area.x, area.z)) > FORM_M
                    {
                        continue;
                    }
                    let paid = slots.iter().any(|&g| {
                        let giver = &mut self.brains[g];
                        giver.spare_forms() > 0
                            && giver
                                .nat
                                .as_mut()
                                .is_some_and(|n| n.take_item(economy::DISGUISE, 1))
                    });
                    self.brains[m].form_given = paid;
                }
            } else if slots.iter().all(|&m| self.brains[m].level < area.level[0])
                && !quests::open_to_parties(
                    area,
                    slots
                        .iter()
                        .map(|&m| self.brains[m].level)
                        .max()
                        .unwrap_or(0),
                )
            {
                for m in slots {
                    let b = &mut self.brains[m];
                    b.area_until = b.area_until.min(now);
                }
            }
        }
    }

    /// Ends the disguises that ran out, and those of the dead and of bots no
    /// longer in a party that needs them (not among the monsters, though).
    pub(super) fn end_disguises(
        &mut self,
        config: &Config,
        views: &HashMap<u32, life::PartyInfo>,
        now: u64,
        out: &mut Vec<Out>,
    ) {
        for b in &mut self.brains {
            let Some((_, until)) = b.disguise else {
                continue;
            };
            let needed = b.party.and_then(|p| views.get(&p)).is_some_and(|i| {
                i.disguised == Some(b.area)
                    || i.mages
                        .as_deref()
                        .is_some_and(|o| o.disguised && b.area == o.area)
            });
            let among = || {
                config.areas.iter().any(|a| {
                    a.zone == b.zone && party_disguise(a) && apart(b.at(), (a.x, a.z)) <= AMONG_M
                })
            };
            if now >= until || b.hp == 0 || !(needed || among()) {
                b.disguise = None;
                out.push(b.form_packet());
            }
        }
    }

    /// Whether the party may fight as one: natural bots only, mages and
    /// priests (and `guests` others), enough mages, and an ice area spell among
    /// them.
    fn all_mages(&self, party: &life::Party, least: usize, guests: usize) -> bool {
        let of = |job: u8| {
            party
                .members
                .iter()
                .filter(|&&m| self.brains[Self::slot(m)].job == job)
                .count()
        };
        let natural = |m: &u16| {
            let b = &self.brains[Self::slot(*m)];
            b.natural() && b.raid.is_none()
        };
        of(3) >= least
            && of(4) >= 1
            && of(3) + of(4) + guests >= party.members.len()
            && party.members.iter().all(natural)
            && party
                .members
                .iter()
                .any(|&m| self.brains[Self::slot(m)].slows())
    }

    /// Drops the mage parties that are over, and now and then makes a new one:
    /// at most one per spot. A party that happens to be all mages and priests at
    /// such a spot fights the same way.
    pub(super) fn gather_mages(&mut self, config: &Config, now: u64) {
        let ended: Vec<u32> = self
            .mages
            .list
            .iter()
            .filter(|(id, p)| {
                now >= p.until
                    || self.claims.claimed(p.area)
                    || self.held_party(Some(**id))
                    || self
                        .parties
                        .get(id)
                        .is_none_or(|party| !self.all_mages(party, MAGES_LEAST, 1))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in ended {
            self.mages.list.remove(&id);
            if let Some(party) = self.parties.get(&id) {
                for m in party.members.clone() {
                    let b = &mut self.brains[Self::slot(m)];
                    b.area_cast = None;
                    b.steps_back = false;
                    b.area_until = now;
                }
            }
        }
        if now < self.mages.next {
            return;
        }
        self.mages.next = now + GATHER_EVERY_MS;
        self.mages.called.retain(|_, until| *until > now);
        let fits = |i: usize| {
            let a = &config.areas[i];
            a.natural && !a.quest && !a.removed && prey(&a.protos).is_some() && sim_spot(&a.name)
        };
        let there: Vec<(u32, usize)> = self
            .parties
            .iter()
            .filter(|(id, p)| {
                !self.mages.list.contains_key(id)
                    && !self.held_party(Some(**id))
                    && self.all_mages(p, MAGES_LEAST, 0)
            })
            .map(|(&id, p)| (id, self.brains[Self::slot(p.leader)].area))
            .filter(|&(_, area)| fits(area) && !self.claims.claimed(area))
            .collect();
        for (id, area) in there {
            self.lead_mages(config, id, area, now);
        }
        for nation in [1u8, 2] {
            let n = usize::from(nation - 1);
            if self.mages.due[n] == 0 {
                self.mages.due[n] = now + self.rng.range(FIRST_MS[0], FIRST_MS[1]);
            }
            let of_nation = |id: &&u32| {
                self.parties
                    .get(id)
                    .is_some_and(|p| self.brains[Self::slot(p.leader)].nation == nation)
            };
            // (Those on their way to Eslant count too.)
            let coming = self
                .regroups
                .iter()
                .filter(|r| config.areas[r.area].mages && config.areas[r.area].nation == nation)
                .count();
            if self.mages.list.keys().filter(of_nation).count() + coming >= PARTIES
                || now < self.mages.due[n]
            {
                continue;
            }
            // The monster hunted longest ago first, and of its spots the one
            // where they were longest ago, the new ones in any order: every spot
            // has its turn.
            // A pack of Eslant is not shared with a party that hunts there.
            let groups = self.groups_per_area(config, &[]);
            let mut spots: Vec<usize> = (0..config.areas.len())
                .filter(|&i| {
                    fits(i)
                        && !(matches!(config.areas[i].zone, 11 | 12) && groups[i] > 0)
                        && !self.regroups.iter().any(|r| r.area == i)
                        && !self.claims.claimed(i)
                        && !self.mages.list.values().any(|p| p.area == i)
                        && !self.boss_areas.iter().any(|&(a, _)| a == i)
                })
                .collect();
            for i in (1..spots.len()).rev() {
                spots.swap(i, self.rng.range(0, i as u64) as usize);
            }
            // (Those an ordinary party hunts at come last.)
            spots.sort_by_key(|&i| {
                let last = prey(&config.areas[i].protos)
                    .and_then(|(proto, _)| self.mages.hunted.get(&(nation, proto)).copied());
                let been = self.mages.been.get(&(nation, i)).copied();
                (groups[i] > 0, last, been)
            });
            if spots
                .into_iter()
                .any(|area| self.make_mage_party(config, area, nation, now))
            {
                self.mages.due[n] = now + self.rng.range(PAUSE_MS[0], PAUSE_MS[1]);
            }
        }
    }

    /// A mage party called to Eslant from outside is there: it begins, or (too
    /// few of them came) its members look for other spots at once. An ordinary
    /// party that chose the spot just hunts.
    pub(super) fn mages_arrived(
        &mut self,
        config: &Config,
        members: &[usize],
        area: usize,
        now: u64,
    ) {
        let Some(id) = self.brains[members[0]].party else {
            return;
        };
        let party = &self.parties[&id];
        if self.all_mages(party, MAGES_LEAST, 0) {
            self.lead_mages(config, id, area, now);
        } else if members.len() < config.areas[area].min_party
            || party
                .members
                .iter()
                .all(|&m| self.brains[Self::slot(m)].job != 4)
        {
            for &m in members {
                self.brains[m].area_until = now;
            }
        }
    }

    fn lead_mages(&mut self, config: &Config, id: u32, area: usize, now: u64) {
        let until = now + self.rng.range(TOGETHER_MS[0], TOGETHER_MS[1]);
        let party = self.parties.get_mut(&id).expect("the party");
        party.until = party.until.max(until);
        let slots: Vec<usize> = party.members.iter().map(|&m| Self::slot(m)).collect();
        self.settle(&slots, &config.areas[area].protos, area);
        for m in slots {
            let b = &mut self.brains[m];
            b.area = area;
            b.area_until = until;
            b.fallback_area = false;
            b.quest_stay = false;
            b.hunt_empty_since = None;
            b.row_dirty = true;
            let name = b.name.clone();
            self.mages.called.insert(name, now + CALL_CD_MS);
        }
        self.mages.list.insert(
            id,
            MageParty {
                area,
                until,
                waiting: None,
                side: None,
                pack: None,
                begun: HashSet::new(),
                acted: now,
                shunned: HashMap::new(),
                dead: HashMap::new(),
                seen: HashMap::new(),
                seen_at: 0,
                #[cfg(test)]
                guesses: Vec::new(),
                #[cfg(test)]
                misses: Vec::new(),
            },
        );
    }

    fn make_mage_party(&mut self, config: &Config, at: usize, nation: u8, now: u64) -> bool {
        let area = &config.areas[at];
        let spread = config.settings.party_level_spread;
        let Some((proto, levels)) = prey(&area.protos) else {
            return false;
        };
        if !area.open(nation, true)
            || (config.terrain.has_zone(area.zone) && config.route_to_area(at, nation).is_empty())
        {
            return false;
        }
        // (Owner rule: company of another job only in the homelands.)
        let home = matches!(area.zone, 1 | 2);
        let disguised = DISGUISED.contains(&proto);
        // To Eslant they are also called from the homeland and Moradon, and walk
        // there together: all of them there already, or all from outside.
        let abroad = |b: &Brain| {
            !home
                && b.zone != area.zone
                && b.transfer_cd <= now
                && Self::natural_zones(nation, b.level).contains(&area.zone)
                && matches!(
                    b.state,
                    State::Idle { .. } | State::Rest | State::Fight { .. }
                )
        };
        let mut free: Vec<usize> = (0..self.brains.len())
            .filter(|&i| {
                let b = &self.brains[i];
                (matches!(b.job, 3 | 4) || home)
                    && b.nation == nation
                    && (b.zone == area.zone || abroad(b))
                    && (levels[0]..=levels[1]).contains(&b.level)
                    && (b.job != 3 || b.slows())
                    && (!disguised
                        || b.nat
                            .as_ref()
                            .is_some_and(|n| n.count_of(economy::DISGUISE) > 0))
                    && !b.banned_from(config, &area.name)
                    && !b.unsupplied(config)
                    && !self.mages.called.contains_key(&b.name)
                    && !self.mage_party(b.party)
                    && b.stays_for(TOGETHER_MS[0], now)
                    && self.may_be_called(i, now)
            })
            .collect();
        if !home {
            let there = |i: usize| self.brains[i].zone == area.zone;
            let of = |job: u8| {
                let of_job = free.iter().filter(|&&i| self.brains[i].job == job);
                of_job.filter(|&&i| there(i)).count()
            };
            let inside = of(3) >= MAGES[0] && of(4) > 0;
            free.retain(|&i| there(i) == inside);
        }
        let (mut mages, others): (Vec<usize>, Vec<usize>) =
            free.into_iter().partition(|&i| self.brains[i].job == 3);
        let (mut priests, mut guests): (Vec<usize>, Vec<usize>) =
            others.into_iter().partition(|&i| self.brains[i].job == 4);
        // The mage with the most mages near its level, then the nearest.
        let near =
            |a: usize, b: usize| self.brains[a].level.abs_diff(self.brains[b].level) <= spread;
        let Some(&first) = mages.iter().max_by_key(|&&i| {
            let mates = mages.iter().filter(|&&o| near(i, o)).count();
            (mates, self.brains[i].level, self.brains[i].id)
        }) else {
            return false;
        };
        let level = self.brains[first].level;
        let order = |i: &usize| (self.brains[*i].level.abs_diff(level), self.brains[*i].id);
        mages.retain(|&i| near(first, i));
        priests.retain(|&i| near(first, i));
        mages.sort_by_key(order);
        priests.sort_by_key(order);
        let strong = |b: &Brain| b.level >= LED_BY;
        let led = mages.iter().find(|&&i| strong(&self.brains[i])).copied();
        mages.truncate(MAGES[1]);
        priests.truncate(natural::BIG_PARTY[1] - MAGES[1]);
        if home {
            // One priest, and beside it a second one, a warrior or a rogue.
            guests.retain(|&i| near(first, i));
            guests.sort_by_key(order);
            let mut company: Vec<usize> = priests.drain(1.min(priests.len())..).collect();
            for job in [1, 2] {
                company.extend(guests.iter().find(|&&i| self.brains[i].job == job));
            }
            if !priests.is_empty() && !company.is_empty() {
                let pick = self.rng.range(0, company.len() as u64 - 1) as usize;
                priests.push(company[pick]);
            }
        }
        if LED.contains(&proto)
            && !mages
                .iter()
                .chain(&priests)
                .any(|&i| strong(&self.brains[i]))
        {
            let Some(led) = led else {
                return false;
            };
            mages.pop();
            mages.push(led);
        }
        if mages.len() < MAGES[0]
            || priests.is_empty()
            || mages.len() + priests.len() < area.min_party
        {
            return false;
        }
        mages.extend(priests);
        for &m in &mages {
            self.leave_party(m, now, true);
            self.brains[m].party_cd = 0;
            self.brains[m].interrupt(now);
        }
        if self.brains[mages[0]].zone == area.zone {
            self.make_party(config, &mages, now);
            // (Not `first`: with more equal mages than places it may be left out.)
            let id = self.brains[mages[0]].party.expect("a party");
            self.lead_mages(config, id, at, now);
        } else {
            for &m in &mages {
                let name = self.brains[m].name.clone();
                self.mages.called.insert(name, now + CALL_CD_MS);
            }
            self.regroup_to(config, &mages, at, area.protos.clone(), now);
        }
        self.mages.hunted.insert((nation, proto), now);
        self.mages.been.insert((nation, at), now);
        tracing::info!(
            spot = area.name,
            members = mages.len(),
            level,
            "natural bots gathered for a mage party"
        );
        true
    }

    /// Learns where the monsters of the mage parties appear, once.
    pub(super) fn learn_homes(&mut self, world: &World) {
        if self.mages.homes.is_empty() && !self.mages.list.is_empty() {
            self.mages.homes = world.homes_of(&PREY.map(|(proto, _)| proto));
        }
    }

    /// The orders of this tick, by party.
    pub(super) fn mage_orders(
        &mut self,
        config: &Config,
        view: &[MobView],
        now: u64,
    ) -> Vec<(u32, std::sync::Arc<Order>)> {
        let mut list = std::mem::take(&mut self.mages.list);
        let mut orders = Vec::new();
        for (&id, state) in &mut list {
            if let Some(party) = self.parties.get(&id) {
                let order = self.mage_order(config, party, state, view, now);
                orders.push((id, std::sync::Arc::new(order)));
            }
        }
        self.mages.list = list;
        orders
    }

    fn mage_order(
        &self,
        config: &Config,
        party: &life::Party,
        state: &mut MageParty,
        view: &[MobView],
        now: u64,
    ) -> Order {
        let area = &config.areas[state.area];
        let packs = self.mage_packs(area, party, view);
        let homes: Vec<(f32, f32)> = packs.iter().map(|p| p.home).collect();
        let site = state
            .pack
            .filter(|p| homes.contains(p))
            .or_else(|| homes.first().copied())
            .unwrap_or((area.x, area.z));
        let mut order = Order {
            area: state.area,
            disguised: prey(&area.protos).is_some_and(|(p, _)| DISGUISED.contains(&p)),
            site,
            homes: homes.clone(),
            mid: site,
            crowd: site,
            stand: site,
            line: party
                .members
                .iter()
                .copied()
                .filter(|&m| self.brains[Self::slot(m)].job == 3)
                .collect(),
            ..Order::default()
        };
        let here: Vec<&Brain> = party
            .members
            .iter()
            .map(|&m| &self.brains[Self::slot(m)])
            .filter(|b| {
                b.plan == Plan::Hunt
                    && !b.trip_member
                    && b.hp > 0
                    && b.area == state.area
                    && !matches!(b.state, State::Dead { .. } | State::Away)
                    && b.zone == area.zone
                    && homes.iter().any(|&h| apart(b.at(), h) <= FIELD_M)
            })
            .collect();
        let mages: Vec<&&Brain> = here.iter().filter(|b| b.job == 3).collect();
        let Some(crowd) =
            middle(mages.iter().map(|b| b.at())).or_else(|| middle(here.iter().map(|b| b.at())))
        else {
            state.waiting = None;
            state.side = None;
            return order;
        };
        order.crowd = crowd;
        // Ice spells on their way.
        let coming: Vec<AreaCast> = here
            .iter()
            .filter_map(|b| b.area_cast)
            .filter(|c| c.spell.slow.is_some())
            .collect();
        let mut live: Vec<Foe> = view
            .iter()
            .filter(|m| m.zone == area.zone && m.hp > 0)
            .map(|m| (m, (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0)))
            .filter(|&(_, at)| homes.iter().any(|&h| apart(at, h) <= FIELD_M))
            .map(|(m, at)| {
                let after = m
                    .chasing
                    .and_then(|t| here.iter().find(|b| b.id == t).copied());
                // Where it is when a spell begun now lands.
                let soon = match after {
                    Some(b) => {
                        let slowing = coming
                            .iter()
                            .filter(|c| apart(c.at, at) <= c.spell.radius)
                            .filter_map(|c| {
                                let (percent, _) = c.spell.slow?;
                                Some((c.lands, percent))
                            })
                            .min()
                            .filter(|_| m.slowed_until <= now);
                        let walks = walk_until(m.speed, now, slowing);
                        meet(at, b.at(), m.reach, walks)
                    }
                    None => drift_on(state.seen.get(&m.id).copied(), at, now, state.seen_at),
                };
                #[cfg(test)]
                let soon = if std::env::var("SIM_NO_LEAD").is_ok() {
                    at
                } else {
                    soon
                };
                Foe {
                    id: m.id,
                    at,
                    soon,
                    awake: after.is_some(),
                    slowed_until: m.slowed_until,
                    iced: m.slowed_until > now + LAND_MS,
                    speed: m.speed,
                    reach: m.reach,
                }
            })
            .collect();
        #[cfg(test)]
        {
            for &(at, id, guess, awake) in &state.guesses {
                if now >= at
                    && let Some(f) = live.iter().find(|f| f.id == id)
                {
                    state.misses.push((apart(f.at, guess), awake));
                }
            }
            state.guesses.retain(|g| now < g.0);
            state
                .guesses
                .extend(live.iter().map(|f| (now + LANDS_MS, f.id, f.soon, f.awake)));
        }
        state.seen = live.iter().map(|f| (f.id, f.at)).collect();
        state.seen_at = now;
        for m in packs.iter().flat_map(|p| &p.mobs) {
            if live.iter().any(|f| f.id == m.id) {
                state.dead.remove(&m.id);
            } else {
                state.dead.entry(m.id).or_insert(now);
                state.begun.remove(&m.id);
            }
        }
        if here.iter().any(|b| b.area_cast.is_some()) || mages.iter().any(|b| !b.path.is_empty()) {
            state.acted = now;
        }
        // Nothing holds them up for long: one after them that no spell reaches is
        // left alone for a while, and before a pack they try another side.
        let stuck = now >= state.acted + STUCK_MS;
        state.shunned.retain(|_, until| now < *until);
        if stuck {
            for f in live
                .iter()
                .filter(|f| f.awake && apart(f.at, crowd) > RANGE_M)
            {
                state.shunned.insert(f.id, now + SHUN_MS);
            }
        }
        for f in &mut live {
            f.awake &= !state.shunned.contains_key(&f.id);
        }
        let fighting = live.iter().any(|f| f.awake);
        // What is left of a pack they began with dies first, then the pack that
        // is whole and reached the soonest.
        let left = live.iter().any(|f| state.begun.contains(&f.id));
        if !fighting && !left {
            state.begun.clear();
            let due = |p: &Pack| {
                let walk = (apart(p.home, crowd) - OPEN_M).max(0.0) / 4.5 * 1000.0;
                p.whole_in(&state.dead, now).max(walk as u64) + walk as u64 / 4
            };
            let best = packs.iter().min_by_key(|p| due(p));
            let kept = packs.iter().find(|p| Some(p.home) == state.pack);
            if let Some(best) = best
                && kept.is_none_or(|k| due(best) + RATHER_MS < due(k))
            {
                state.pack = Some(best.home);
                state.side = None;
                state.waiting = None;
            }
        }
        let pack = packs.iter().find(|p| Some(p.home) == state.pack);
        order.site = pack.map_or(site, |p| p.home);
        let whole = left || pack.is_some_and(|p| p.whole_in(&state.dead, now) == 0);
        let in_pack = |f: &Foe| {
            state.begun.contains(&f.id)
                || if fighting {
                    // (And those the spells on them would reach.)
                    f.awake || live.iter().any(|o| o.awake && apart(o.at, f.at) <= 12.0)
                } else {
                    !left && pack.is_some_and(|p| p.mobs.iter().any(|m| m.id == f.id))
                }
        };
        (order.foes, _) = live.iter().partition::<Vec<Foe>, _>(|f| in_pack(f));
        order.others = live.iter().filter(|f| !in_pack(f)).map(|f| f.at).collect();
        // (Until the pack is whole they stand ready for all of it.)
        let mid = middle(order.foes.iter().map(|f| f.at))
            .filter(|_| whole)
            .unwrap_or(order.site);
        order.mid = mid;
        if fighting {
            order.go = true;
            state.waiting = None;
            state.side = None;
        } else {
            if !whole {
                // Waiting for the rest of the pack is not standing still: else
                // they left their place each time as it came back.
                state.acted = now;
            } else if stuck && !order.foes.is_empty() {
                tracing::info!(
                    spot = %area.name,
                    foes = order.foes.len(),
                    mages = mages.len(),
                    off = ?mages.iter().map(|b| apart(b.at(), mid)).collect::<Vec<_>>(),
                    mana = ?mages.iter().map(|b| b.supplies.mana).collect::<Vec<_>>(),
                    health = ?mages.iter().map(|b| b.hp).collect::<Vec<_>>(),
                    "a mage party stood still before a pack and changes its side"
                );
                state.acted = now;
                state.side = state.side.map(|s| s + std::f32::consts::FRAC_PI_4);
            }
            order.stand = self.standing_point(config, area.zone, mid, crowd, state, &live);
            let healthy = |b: &Brain| {
                u32::from(b.supplies.mana) * 100 >= u32::from(b.supplies.max_mana) * 35
                    && u32::from(b.hp) * 100 >= u32::from(b.max_hp) * 60
            };
            let near: Vec<&&&Brain> = mages
                .iter()
                .filter(|b| apart(b.at(), order.stand) <= NEAR_M)
                .collect();
            let ready = near
                .iter()
                .filter(|b| b.casts_free(now) && healthy(b) && apart(b.at(), mid) <= RANGE_M)
                .count();
            if ready == 0 || order.foes.is_empty() || !whole {
                state.waiting = None;
            } else {
                let waited = now.saturating_sub(*state.waiting.get_or_insert(now));
                let healer = here
                    .iter()
                    .any(|b| b.job == 4 && apart(b.at(), crowd) <= 35.0);
                order.go = (ready == near.len() && ready >= 3 && healer)
                    || (waited >= LATE_MS && ready >= 3 && healer)
                    || (waited >= FEW_MS && ready >= 2);
            }
        }
        if order.go {
            let (slow, sure) = plan_slows(&order.foes, &mages, now);
            for f in &mut order.foes {
                f.iced |= sure
                    .iter()
                    .any(|&(at, radius)| apart(at, f.soon) <= radius - STRAY_M);
            }
            order.slow = slow;
            if !fighting {
                if order.slow.is_empty() {
                    // Never without ice.
                    order.go = false;
                } else {
                    state.waiting = None;
                    state.begun.extend(order.foes.iter().map(|f| f.id));
                }
            }
        }
        order
    }

    /// The packs a mage party hunts, by where their monsters appear: the one of
    /// its spot and those of the same monsters round it, whether or not a spot is
    /// listed there, unless somebody else hunts them.
    fn mage_packs(&self, area: &Area, party: &life::Party, view: &[MobView]) -> Vec<Pack> {
        let mut all: Vec<Pack> = Vec::new();
        let homes = self.mages.homes.iter();
        for &m in homes.filter(|h| h.zone == area.zone && area.protos.contains(&h.prototype)) {
            match all.iter_mut().find(|p| apart(p.home, m.at) <= HOME_M) {
                Some(p) => p.mobs.push(m),
                None => all.push(Pack {
                    home: m.at,
                    mobs: vec![m],
                }),
            }
        }
        let held = |p: &Pack| {
            self.brains.iter().any(|b| {
                b.zone == area.zone
                    && b.plan == Plan::Hunt
                    && !matches!(b.state, State::Away | State::Walk)
                    && !party.members.contains(&b.id)
                    && apart(b.at(), p.home) <= HELD_M
            }) || view.iter().any(|m| {
                m.chasing.is_some_and(|t| !party.members.contains(&t))
                    && p.mobs.iter().any(|h| h.id == m.id)
            })
        };
        let near = |p: &Pack| apart(p.home, (area.x, area.z));
        all.sort_by(|a, b| near(a).total_cmp(&near(b)));
        let mut mine: Vec<Pack> = Vec::new();
        for p in all {
            let own = near(&p) <= area.radius + SPOT_MARGIN_M;
            let round = mine.iter().any(|m| apart(m.home, p.home) <= ROUND_M);
            if own || (round && !held(&p)) {
                mine.push(p);
            }
        }
        mine
    }

    /// Where they stand to open: at their reach from the pack's middle, off
    /// every monster, on the side they come from. The side is kept.
    fn standing_point(
        &self,
        config: &Config,
        zone: u8,
        mid: (f32, f32),
        crowd: (f32, f32),
        state: &mut MageParty,
        live: &[Foe],
    ) -> (f32, f32) {
        let point = |side: f32| (mid.0 + side.cos() * OPEN_M, mid.1 + side.sin() * OPEN_M);
        let clear = |p: (f32, f32)| live.iter().map(|f| apart(f.at, p)).fold(CLEAR_M, f32::min);
        let good = |p: (f32, f32)| {
            config.terrain.walkable(zone, p.0, p.1) && config.terrain.connected(zone, crowd, p)
        };
        if let Some(side) = state.side
            && good(point(side))
            && clear(point(side)) >= CLEAR_M - 3.0
        {
            return point(side);
        }
        let side = (0..24)
            .map(|n| n as f32 * std::f32::consts::TAU / 24.0)
            .filter(|&s| good(point(s)))
            .max_by(|&a, &b| {
                let worth = |s: f32| 3.0 * clear(point(s)) - 0.5 * apart(point(s), crowd);
                worth(a).total_cmp(&worth(b))
            });
        state.side = side;
        side.map_or(crowd, point)
    }
}

/// Who casts an ice area spell now, so that every monster of the pack is slowed
/// and stays so: the spells that reach the most of those not slowed first. Also
/// where slows land, those already on their way included.
fn plan_slows(foes: &[Foe], mages: &[&&Brain], now: u64) -> (SlowPlan, Vec<Circle>) {
    let mut coming: Vec<Circle> = mages
        .iter()
        .filter_map(|b| b.area_cast.as_ref())
        .filter(|c| c.spell.slow.is_some())
        .map(|c| (c.at, c.spell.radius))
        .collect();
    let mut open: Vec<(f32, f32)> = foes
        .iter()
        .filter(|f| f.slowed_until < now + RENEW_MS)
        .map(|f| f.soon)
        .filter(|&p| !coming.iter().any(|&(at, r)| apart(at, p) <= r - STRAY_M))
        .collect();
    let mut plan = SlowPlan::new();
    while !open.is_empty() {
        let best = mages
            .iter()
            .filter(|b| b.casts_free(now) && !plan.contains_key(&b.id))
            .flat_map(|b| {
                let open = &open;
                b.area_spells
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.slow.is_some() && b.area_ready(s, now))
                    .filter_map(move |(i, s)| {
                        let (at, hits) = best_place(open, &[], s.radius, STRAY_M, b.at())?;
                        Some((b.id, i, at, hits, s.radius))
                    })
            })
            .max_by(|a, b| {
                a.3.cmp(&b.3)
                    .then_with(|| a.4.total_cmp(&b.4))
                    .then_with(|| b.0.cmp(&a.0))
            });
        let Some((id, spell, at, _, radius)) = best else {
            break;
        };
        plan.insert(id, (spell, at));
        coming.push((at, radius));
        open.retain(|&p| apart(p, at) > radius - STRAY_M);
    }
    (plan, coming)
}

#[cfg(test)]
impl Squad {
    /// More mages of one level than a party holds: the party is led, and it is
    /// the new one, whoever of them was left out.
    pub(crate) fn check_mage_party_of_many_equals(&mut self, config: &mut Config, now: u64) {
        let skill = self
            .brains
            .iter()
            .find_map(|b| b.skills.first().copied())
            .expect("a skill");
        config.areas[0].protos = vec![1693];
        let ids = self.natural_ids();
        assert!(ids.len() > MAGES[1] + 1, "more mages than places");
        for (n, &id) in ids.iter().enumerate() {
            let b = &mut self.brains[Self::slot(id)];
            b.job = if n == 0 { 4 } else { 3 };
            b.level = 60;
            (b.nation, b.zone) = (1, config.areas[0].zone);
            b.state = State::Idle { until: now };
            (b.gather_cd, b.yield_retry, b.room_until) = (0, 0, 0);
            (b.back, b.raid, b.trip_member) = (None, None, false);
            b.hp = b.hp.max(1);
            b.party = None;
            b.plan = Plan::Hunt;
            b.session_end = now + 10 * TOGETHER_MS[1];
            let nat = b.nat.as_mut().unwrap();
            (nat.played_ms, nat.budget_ms) = (0, 10 * TOGETHER_MS[1]);
            b.area_spells = vec![AreaSpell {
                skill,
                radius: 10.0,
                slow: Some((50, 1000)),
            }];
        }
        self.parties.clear();
        assert!(self.make_mage_party(config, 0, 1, now));
        let led: Vec<u32> = self.mages.list.keys().copied().collect();
        assert_eq!(led.len(), 1);
        assert_eq!(self.parties[&led[0]].members.len(), MAGES[1] + 1);
        self.check_waiting_for_a_pack(config, led[0], now);
        self.check_guests_and_disguise(config, led[0], now);
        self.check_party_disguise(config, led[0], now);

        // One priest, a warrior and a rogue about: one of the two comes along
        // in the homelands, neither in Eslant; the spot is not given twice.
        for (zone, size) in [(1u8, MAGES[1] + 2), (11, MAGES[1] + 1)] {
            config.areas[0].zone = zone;
            self.parties.clear();
            self.mages = MageParties::default();
            for (n, &id) in ids.iter().enumerate() {
                let b = &mut self.brains[Self::slot(id)];
                b.job = [4, 1, 2].get(n).copied().unwrap_or(3);
                b.zone = zone;
                (b.party, b.gather_cd, b.hp) = (None, 0, b.max_hp);
                b.plan = Plan::Hunt;
            }
            assert!(self.make_mage_party(config, 0, 1, now), "zone {zone}");
            let party = self.parties.values().next().unwrap();
            let of = |job| {
                let jobs = party
                    .members
                    .iter()
                    .map(|&m| self.brains[Self::slot(m)].job);
                jobs.filter(|&j| j == job).count()
            };
            assert_eq!(party.members.len(), size, "zone {zone}");
            assert_eq!((of(3), of(4)), (MAGES[1], 1));
            assert_eq!(self.mages.been.get(&(1, 0)), Some(&now));
        }

        // Nobody in Eslant: they are called from the homeland, walk there and
        // begin as a mage party once they have arrived.
        self.parties.clear();
        self.mages = MageParties::default();
        for &id in &ids {
            let b = &mut self.brains[Self::slot(id)];
            (b.zone, b.level) = (1, 62);
            (b.party, b.gather_cd, b.transfer_cd, b.hp) = (None, 0, 0, b.max_hp);
            b.plan = Plan::Hunt;
            b.state = State::Idle { until: now };
        }
        config.areas[0].mages = true;
        assert!(self.make_mage_party(config, 0, 1, now));
        assert!(self.parties.is_empty() && self.mages.list.is_empty());
        let going: Vec<usize> = self.regroups[0].members.iter().map(|m| m.0).collect();
        assert_eq!(going.len(), MAGES[1] + 1);
        assert!(
            going
                .iter()
                .all(|&m| self.brains[m].plan == Plan::Transfer && self.brains[m].transfer_to == 11)
        );
        assert!(!self.make_mage_party(config, 0, 1, now), "not called twice");
        for &m in &going {
            self.brains[m].zone = 11;
            self.brains[m].plan = Plan::Hunt;
        }
        self.gather_regroups(config, now);
        assert!(self.regroups.is_empty());
        assert_eq!(
            self.mages.list.values().map(|p| p.area).collect::<Vec<_>>(),
            [0]
        );
        assert!(going.iter().all(|&m| self.brains[m].area == 0));
        config.areas[0].mages = false;
    }

    /// One guest of another job may come along, two not; a disguise costs a
    /// scroll and the buffs, and ends with the party, a death or its hour.
    fn check_guests_and_disguise(&mut self, config: &Config, party: u32, now: u64) {
        let members = self.parties[&party].members.clone();
        let of = |s: &Self, guests: usize| s.all_mages(&s.parties[&party], MAGES_LEAST, guests);
        assert!(of(self, 0) && of(self, 1));
        self.brains[Self::slot(members[0])].job = 1;
        assert!(!of(self, 0) && of(self, 1), "one warrior");
        self.brains[Self::slot(members[1])].job = 2;
        assert!(!of(self, 1), "no second one");
        for &m in &members[..2] {
            self.brains[Self::slot(m)].job = 3;
        }

        let order = |disguised| {
            let mut views = self.party_views();
            for info in views.values_mut() {
                info.mages = Some(std::sync::Arc::new(Order {
                    disguised,
                    ..Order::default()
                }));
            }
            views
        };
        let (with, without) = (order(true), order(false));
        let slot = Self::slot(members[0]);
        for (views, at, hp) in [
            (&without, now, 50),
            (&with, now + FORM_MS, 50),
            (&with, now, 0),
        ] {
            let b = &mut self.brains[slot];
            b.hp = 50;
            b.nat.as_mut().unwrap().bag[0] = crate::starter::Item {
                id: economy::DISGUISE,
                durability: 1,
                count: 1,
                flag: 0,
            };
            b.supplies.buffs[1] = (100, now + 60_000);
            let mut out = Vec::new();
            assert!(b.wear_form(now, &mut out));
            let archer = b.role == Role::Archer;
            assert!(forms(b.job, archer).contains(&b.disguise.unwrap().0));
            assert_eq!(forms(2, true), [ORC_ARCHER]);
            assert!(!forms(2, false).contains(&ORC_ARCHER) && forms(4, false).contains(&KOBOLD));
            assert_eq!(b.nat.as_ref().unwrap().count_of(economy::DISGUISE), 0);
            assert!(b.supplies.buffs[1].1 <= now, "its buffs end");
            assert!(!b.wear_form(now, &mut out), "once");
            assert_eq!(out[0].packet[3], 3);
            self.end_disguises(config, &with, now, &mut out);
            assert!(self.brains[slot].disguise.is_some() && out.len() == 1);
            self.brains[slot].hp = hp;
            self.end_disguises(config, views, at, &mut out);
            assert!(self.brains[slot].disguise.is_none());
            assert_eq!(out[1].packet[4..8], 1u32.to_le_bytes(), "itself again");
        }
    }

    /// An ordinary party at Giant golems: scrolls for all are enough, whoever
    /// holds them, and among the golems the disguise outlives the party.
    fn check_party_disguise(&mut self, config: &mut Config, party: u32, now: u64) {
        let members = self.parties[&party].members.clone();
        let slots: Vec<usize> = members.iter().map(|&m| Self::slot(m)).collect();
        let at = self.brains[slots[0]].area;
        let protos = std::mem::replace(&mut config.areas[at].protos, vec![2452]);
        let level = std::mem::replace(&mut config.areas[at].level, [72, 80]);
        let spot = &config.areas[at];
        let kept: Vec<_> = slots
            .iter()
            .map(|&m| {
                let b = &self.brains[m];
                (b.x, b.z, b.zone, b.area, b.hp, b.level, b.area_until)
            })
            .collect();
        for &m in &slots {
            let b = &mut self.brains[m];
            (b.x, b.z, b.zone) = (spot.x * 10.0, spot.z * 10.0, spot.zone);
            (b.area, b.hp, b.level, b.area_until) = (at, 50, 62, now + 60_000);
            b.nat.as_mut().unwrap().bag[0] = Default::default();
        }
        let scrolls = |s: &mut Self, count: usize| {
            s.brains[slots[0]].nat.as_mut().unwrap().bag[0] = crate::starter::Item {
                id: economy::DISGUISE,
                durability: 1,
                count: count as u16,
                flag: 0,
            };
        };
        scrolls(self, slots.len() - 1);
        let mut views = self.party_views();
        self.party_disguises(config, &mut views, now);
        assert_eq!(views[&party].disguised, None, "one too few");
        assert!(slots.iter().all(|&m| self.brains[m].area_until == now));
        scrolls(self, slots.len());
        self.party_disguises(config, &mut views, now);
        assert_eq!(views[&party].disguised, Some(at));
        let mut out = Vec::new();
        for &m in &slots {
            assert_eq!(self.brains[m].spare_forms(), 0, "one each");
            assert!(self.brains[m].wear_form(now, &mut out));
        }
        let mut views = self.party_views();
        self.party_disguises(config, &mut views, now);
        assert_eq!(views[&party].disguised, Some(at), "all have theirs on");
        // The party is over: it stays on among the golems, not elsewhere.
        views.clear();
        self.end_disguises(config, &views, now, &mut out);
        assert!(slots.iter().all(|&m| self.brains[m].disguise.is_some()));
        for &m in &slots {
            self.brains[m].x += 10.0 * (AMONG_M + 1.0);
        }
        self.end_disguises(config, &views, now, &mut out);
        assert!(slots.iter().all(|&m| self.brains[m].disguise.is_none()));
        // An emptied party (leader 0) is passed over.
        let was = self.parties[&party].leader;
        let mut views = self.party_views();
        let emptied = self.parties.get_mut(&party).unwrap();
        (emptied.leader, emptied.members) = (0, Vec::new());
        self.party_disguises(config, &mut views, now);
        assert_eq!(views[&party].disguised, None);
        let back = self.parties.get_mut(&party).unwrap();
        (back.leader, back.members) = (was, members);
        for (&m, k) in slots.iter().zip(kept) {
            let b = &mut self.brains[m];
            (b.x, b.z, b.zone, b.area, b.hp, b.level, b.area_until) = k;
            b.nat.as_mut().unwrap().bag[0] = Default::default();
        }
        config.areas[at].protos = protos;
        config.areas[at].level = level;
    }

    /// A party that waits for its pack to come back does not count as stuck, and
    /// no two of its mages have the same place.
    fn check_waiting_for_a_pack(&mut self, config: &Config, party: u32, now: u64) {
        let area = &config.areas[0];
        self.mages.homes = vec![Home {
            id: 9,
            zone: area.zone,
            prototype: area.protos[0],
            at: (area.x, area.z),
            respawn_ms: 60_000,
        }];
        for m in self.parties[&party].members.clone() {
            let b = &mut self.brains[Self::slot(m)];
            b.area = 0;
            (b.x, b.z) = ((area.x + 20.0) * 10.0, area.z * 10.0);
        }
        let mut last = Vec::new();
        for t in [now, now + 2 * STUCK_MS, now + 3 * STUCK_MS] {
            last = self.mage_orders(config, &[], t);
            assert_eq!(self.mages.list[&party].acted, t, "waiting is not stuck");
        }
        let order = &last[0].1;
        assert_eq!(order.line.len(), MAGES[1]);
        let places: Vec<(f32, f32)> = order
            .line
            .iter()
            .map(|&m| self.brains[Self::slot(m)].place_in_line(order))
            .collect();
        for (i, &a) in places.iter().enumerate() {
            for &b in &places[i + 1..] {
                assert!(apart(a, b) > 0.8, "each its own place: {places:?}");
            }
        }
    }

    /// Looks for mage parties at the next tick (simulation).
    /// Two Transformation Scrolls for everybody of a level that uses them.
    pub(crate) fn give_forms_for_test(&mut self) {
        for b in &mut self.brains {
            let level = b.level;
            if let Some(nat) = b.nat.as_mut().filter(|_| disguises(level))
                && let Some(slot) = nat.bag.iter_mut().find(|i| i.id == 0)
            {
                *slot = crate::starter::Item {
                    id: economy::DISGUISE,
                    durability: 1,
                    count: 2,
                    flag: 0,
                };
            }
        }
    }

    pub(crate) fn gather_mages_soon_for_test(&mut self) {
        self.mages.next = 0;
        self.mages.due = [1, 1];
    }

    /// One line per mage party: its spot, its members and the pack.
    pub(crate) fn mage_report_for_test(
        &mut self,
        world: &World,
        config: &Config,
        now: u64,
    ) -> Vec<String> {
        let view = world.hunt_view(&[1, 2, 11, 12]);
        let orders = self.mage_orders(config, &view, now);
        let mut lines: Vec<String> = orders
            .iter()
            .map(|(id, o)| {
                let members: Vec<String> = self.parties[id]
                    .members
                    .iter()
                    .map(|&m| {
                        let b = &self.brains[Self::slot(m)];
                        let d = o
                            .foes
                            .iter()
                            .map(|f| apart(f.at, b.at()) - f.reach)
                            .fold(999.0, f32::min);
                        format!(
                            "@{:.0},{:.0} p{} {}{}:{:.0}m mid{:.0} st{:.0} hp{} mp{}{}{}",
                            b.at().0,
                            b.at().1,
                            b.path.len(),
                            match (b.job, b.disguise.is_some()) {
                                (3, false) => "M",
                                (3, true) => "MF",
                                (4, false) => "P",
                                (4, true) => "PF",
                                _ => "G",
                            },
                            b.level,
                            d,
                            middle(o.foes.iter().map(|f| f.at)).map_or(0.0, |m| apart(m, b.at())),
                            apart(b.at(), b.place_in_line(o)),
                            u32::from(b.hp) * 100 / u32::from(b.max_hp.max(1)),
                            u32::from(b.supplies.mana) * 100
                                / u32::from(b.supplies.max_mana.max(1)),
                            if b.steps_back { " back" } else { "" },
                            if b.area_cast.is_some() { " cast" } else { "" },
                        )
                    })
                    .collect();
                let slow = o.foes.iter().filter(|f| f.slowed_until > now).count();
                let awake = o.foes.iter().filter(|f| f.awake).count();
                format!(
                    "{} pack {:.0},{:.0} of {} stand {:.0},{:.0} go={} foes {} awake {awake} slowed {slow} | {}",
                    config.areas[o.area].name,
                    o.site.0,
                    o.site.1,
                    o.homes.len(),
                    o.stand.0,
                    o.stand.1,
                    o.go,
                    o.foes.len(),
                    members.join(" | ")
                )
            })
            .collect();
        for awake in [true, false] {
            let mut miss: Vec<f32> = self
                .mages
                .list
                .values()
                .flat_map(|p| &p.misses)
                .filter(|m| m.1 == awake)
                .map(|m| m.0)
                .collect();
            miss.sort_by(f32::total_cmp);
            if !miss.is_empty() {
                lines.push(format!(
                    "aim awake={awake}: {} guesses, off by {:.1} m (middle), {:.1} m (nine of ten)",
                    miss.len(),
                    miss[miss.len() / 2],
                    miss[miss.len() * 9 / 10]
                ));
            }
        }
        lines.push(format!(
            "area casts {} hits {} of {} on unslowed {} kills {} blows taken {}",
            self.counters.area_casts,
            self.counters.area_hits,
            self.counters.area_possible,
            self.counters.area_unslowed,
            self.counters.area_kills,
            self.counters.mage_blows
        ));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_war_mage_keeps_its_single_spells_until_they_are_on_recast() {
        let spell = |percent: u16, mana: u16, ready_at: u64| Skill {
            id: 1,
            info: SkillInfo {
                extra: 0,
                hit: None,
                kind: 3,
                mana,
                cast_ms: 1500,
                cooldown_ms: 5000,
                flies: false,
                arrows: 1,
                heal: 0,
                magic: None,
                percent,
            },
            ready_at,
        };
        let might = builds::Might {
            base: 100.0,
            charisma: 0,
            swing_ms: 1000,
        };
        let ready = |skills: &[Skill], mana: u16| single_ready(skills, mana, &might, 1_000);
        assert!(ready(&[spell(300, 100, 0), spell(200, 50, 5_000)], 500));
        assert!(ready(&[spell(300, 100, 5_000), spell(200, 50, 0)], 500));
        // Only a weak one is left, or the mana does not reach.
        assert!(!ready(&[spell(300, 100, 5_000), spell(100, 10, 0)], 500));
        assert!(!ready(&[spell(300, 100, 0)], 50));
        assert!(!ready(&[], 500));
    }

    #[test]
    fn packs_without_a_spot_become_mage_spots() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_spawns(id INTEGER PRIMARY KEY,prototype,zone,x0,z0,x1,z1,name,monster DEFAULT 1,kind DEFAULT 0,regen_type DEFAULT 0);
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<4)
             INSERT INTO world_spawns(prototype,zone,x0,z0,x1,z1,name)
             SELECT 2251,1,1000+i*10,1000,1000+i*10,1000,'Harpy' FROM n
             UNION ALL SELECT 2251,1,5000+i*10,5000,5000+i*10,5000,'Harpy' FROM n
             UNION ALL SELECT 2251,1,5700+i*10,5000,5700+i*10,5000,'Harpy' FROM n
             UNION ALL SELECT 2251,11,3000+i*10,3000,3000+i*10,3000,'Harpy' FROM n
             UNION ALL SELECT 2251,1,9000+i*300,9000,9000+i*300,9000,'Harpy' FROM n
             UNION ALL SELECT 700,1,7000,7000,7000,7000,'Other' FROM n;",
        )
        .unwrap();
        let listed: Area = serde_json::from_value(serde_json::json!({
            "name": "Listed", "zone": 1, "nation": 1, "x": 101, "z": 100, "radius": 20,
            "level": [67, 72], "hunters": [0, 0], "protos": [2251], "natural": true
        }))
        .unwrap();
        let spots = mage_areas(&db, &[listed]);
        // Two packs near one another are one spot; scattered ones are none.
        assert_eq!(
            spots.iter().map(|s| s.zone).collect::<Vec<_>>(),
            [1, 11],
            "the open packs of the homeland and of Eslant"
        );
        assert!((500.0..575.0).contains(&spots[0].x));
        for s in &spots {
            assert!(s.mages && s.natural && s.nation == 1 && s.hunters == [0, 0]);
            assert_eq!(s.level, [55, 74]);
        }
    }

    #[test]
    fn only_a_bot_with_time_left_is_called() {
        let mut b = Brain::vacant(1);
        let now = 1_000_000;
        b.session_end = now + 60_000;
        let mut nat = Box::<NatData>::default();
        nat.budget_ms = 100_000;
        nat.played_ms = 0;
        b.nat = Some(nat);
        assert!(b.stays_for(60_000, now));
        assert!(!b.stays_for(60_001, now), "the session ends");
        b.nat.as_mut().unwrap().played_ms = 50_000;
        assert!(!b.stays_for(60_000, now), "the day's time ends");
    }

    #[test]
    fn an_area_spell_is_put_where_it_reaches_the_most_and_spares_the_unslowed() {
        let pack = [
            (100.0, 100.0),
            (104.0, 100.0),
            (102.0, 103.0),
            (125.0, 100.0),
        ];
        let from = (102.0, 80.0);
        let (at, hits) = best_place(&pack, &[], 8.0, 1.0, from).unwrap();
        assert_eq!(hits, 3);
        assert!(apart(at, (102.0, 101.0)) <= 3.0, "{at:?}");
        assert!(
            best_place(&pack, &[], 8.0, 1.0, (102.0, 40.0)).is_none(),
            "reach"
        );
        // A monster that is not slowed keeps the spell off its place.
        let spared = [(101.0, 108.0)];
        let place = best_place(&pack, &spared, 8.0, 1.0, from);
        assert!(place.is_none_or(|(at, _)| apart(at, spared[0]) > 8.0));
    }

    #[test]
    fn the_ground_target_goes_out_in_whole_metres_without_a_target() {
        let p = area_packet(1, 110645, 9000, (1695.0, 684.0));
        assert_eq!(p[..2], [0x31, 1]);
        assert_eq!(p[8..10], [0xFF, 0xFF]);
        assert_eq!(i16::from_le_bytes([p[10], p[11]]), 1695);
        assert_eq!(i16::from_le_bytes([p[14], p[15]]), 684);
    }

    #[test]
    fn spells_are_aimed_where_the_monsters_will_be() {
        // Seven metres a second for one and a half seconds, towards its target.
        assert!((walk_until(7.0, 1_000, None) - 10.5).abs() < 0.01);
        // Ice lands after half a second and leaves 40 percent.
        let iced = walk_until(7.0, 1_000, Some((1_500, 40)));
        assert!((iced - (3.5 + 2.8)).abs() < 0.01);
        assert_eq!(meet((0.0, 0.0), (20.0, 0.0), 3.5, 10.5), (10.5, 0.0));
        assert_eq!(meet((0.0, 0.0), (8.0, 0.0), 3.5, 10.5), (4.5, 0.0));
        assert_eq!(meet((0.0, 0.0), (2.0, 0.0), 3.5, 10.5), (0.0, 0.0));
        // A wandering one goes on its way; one never seen stays.
        let on = drift_on(Some((10.0, 10.0)), (11.0, 10.0), 1_500, 1_000);
        assert_eq!(on, (14.0, 10.0));
        assert_eq!(drift_on(None, (11.0, 10.0), 1_500, 1_000), (11.0, 10.0));
    }

    #[test]
    fn a_pack_is_whole_when_all_of_it_stands_there_or_is_long_overdue() {
        let home = |id: u16| Home {
            id,
            zone: 2,
            prototype: 1692,
            at: (0.0, 0.0),
            respawn_ms: 30_000,
        };
        let pack = |ids: &[u16]| Pack {
            home: (0.0, 0.0),
            mobs: ids.iter().map(|&i| home(i)).collect(),
        };
        let dead = HashMap::from([(2, 10_000), (3, 15_000)]);
        assert_eq!(pack(&[1]).whole_in(&dead, 20_000), 0);
        assert_eq!(pack(&[1, 2, 3]).whole_in(&dead, 20_000), 25_000);
        assert_eq!(pack(&[1, 2]).whole_in(&dead, 42_000), 500, "any moment");
        assert_eq!(pack(&[1, 2]).whole_in(&dead, 50_000), 0, "not coming");
    }

    #[test]
    fn everyone_in_the_line_reaches_the_pack() {
        for turn in 0..8 {
            let side = turn as f32 * std::f32::consts::FRAC_PI_4;
            let order = Order {
                site: (100.0, 100.0),
                mid: (103.0, 98.0),
                stand: (103.0 + side.cos() * OPEN_M, 98.0 + side.sin() * OPEN_M),
                ..Order::default()
            };
            for id in 0..14 {
                let off = apart(Brain::vacant(id).place_in_line(&order), order.mid);
                assert!(off <= OPEN_M + 0.01, "bot {id}, side {turn}: {off} m");
            }
        }
    }

    #[test]
    fn stragglers_go_round_the_pack() {
        let order = Order {
            foes: vec![Foe {
                id: 1,
                at: (0.0, 0.0),
                soon: (0.0, 0.0),
                awake: false,
                slowed_until: 0,
                iced: false,
                speed: 6.0,
                reach: 3.5,
            }],
            ..Order::default()
        };
        let goal = (23.0, 0.0);
        assert_eq!(round_the_pack(&order, (30.0, 5.0), goal), goal);
        let mut me = (-30.0, 1.0);
        for _ in 0..6 {
            me = round_the_pack(&order, me, goal);
            assert!(apart(me, (0.0, 0.0)) >= 22.0, "{me:?}");
        }
        assert_eq!(me, goal);
    }
}
