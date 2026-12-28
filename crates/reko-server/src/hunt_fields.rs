//! Natural bots in Ardream and Ronark Land (owner rule). A bot goes there in
//! the break at the end of its session, never otherwise: every so often those
//! whose break is due leave together, as many of each nation, spend half an
//! hour there and then take their logout as always.
//!
//! Besides them a few parties hunt at Ronark Land's monsters all day for
//! experience, as others do in their homeland (`send_grinders`).
//!
//! Some go as a party after the enemy, some alone, and some parties hunt a
//! pack of monsters and fight only who attacks them. Nobody goes near the
//! other nation's town and its towers. Two parties near a boss may take it on
//! together. Fights land by the player-against-player rules (`hunt_war.rs`,
//! whose `Warrior` they share), so a death there costs neither experience nor
//! Noah.
//!
//! Bifrost (owner rule) is an outing of its own kind: once a day, at a fixed
//! hour, parties with a priest hunt there for its fragments, each at a place
//! that fits its average level (`hunt_bifrost.rs`). Where parties of both
//! nations meet they fight for the place until one is driven off.

use super::bifrost;
use super::humans::{Want, spell_for};
use super::life::PartyInfo;
use super::natural::MOBS_PER_GROUP;
use super::support::HP;
use super::temple;
use super::veterans::TOP;
use super::war::{WORLD_IDS, Warrior};
use super::{
    Brain, Config, Found, HUNTER_FIRST, LONG_SEARCH, Plan, Rng, Squad, State, Terrain, metres,
    release,
};
use crate::lobby::Lobby;
use crate::monsters::{MobView, World};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type At = (f32, f32);

/// The rooms of the Border Defence War have small numbers; a zone's fighters
/// are told apart by this plus the zone.
const KEYS: u16 = 1_000;
/// Off closed ground it steps at most this far (metres).
const STEP_OUT_M: f32 = 16.0;
/// Nobody comes nearer to the other nation's town than this (metres); its
/// towers hit up to 30 m from a ring of 80 m.
const KEEP_OUT_M: f32 = 125.0;
/// A bot takes on enemies it sees this near (metres).
pub(super) const SIGHT_M: f32 = 35.0;
/// Friends this near count when it weighs up a fight.
const BESIDE_M: f32 = 40.0;
/// Whom a party on its way through Bifrost attacks (metres).
const PASSING_M: f32 = 18.0;
/// So many more enemies than friends are still fought, by few friends and by
/// more of them.
const ODDS: [usize; 2] = [1, 2];
/// A party that was hit fights back this long (ms).
pub(super) const ANGRY_MS: u64 = 20_000;
/// A call for help is heard this far (metres), so many groups go there, each
/// this seldom (ms).
const AID_M: f32 = 130.0;
const AID_MOST: usize = 1;
const AID_REST_MS: u64 = 150_000;
/// A party before enemies who are this near (metres) and half as many again as
/// it and the friends beside it does not run into them (owner rule): it falls
/// back so far (metres) for so long, and then stands its ground a while (ms).
const WARY_M: f32 = 60.0;
const WARY_LEAST: usize = 3;
/// Whoever is hit, or has an enemy this near (metres), fights back whatever the
/// odds: nobody stands there to be killed.
const CORNERED_M: f32 = 12.0;
/// Who shoots at it is seen from farther than others.
const SHOT_M: f32 = 55.0;
/// A priest who is hit by someone this near steps this far aside (metres), and
/// again after this long (ms).
const DODGE_M: [f32; 3] = [11.0, 8.0, 5.0];
const DODGE_MS: u64 = 3_000;
const FALL_BACK_M: [f32; 3] = [120.0, 90.0, 65.0];
const FALL_BACK_MS: u64 = 15_000;
const NERVE_MS: u64 = 25_000;
/// Parties of a nation this near to each other (metres) and with one aim for so
/// long part (ms).
const PART_M: f32 = 55.0;
const PART_MS: u64 = 8_000;
/// So many parties of a nation go for one boss.
const RALLY_MOST: usize = 2;
/// Fewer groups of a nation than this in the middle: most look there next.
const MIDDLE_LEAST: usize = 4;
const MIDDLE_PERCENT: u64 = 85;
const MIDDLE_M: f32 = 65.0;
/// Enemies farther off than this are not looked for (metres).
const TRACK_M: f32 = 400.0;
/// Back from the dead, it waits this long at the town for others of its party
/// (ms).
const BACK_MS: u64 = 20_000;
/// People see an enemy after this long (ms).
const NOTICE_MS: [u64; 2] = [200, 1_600];
/// How often a beaten party goes back for whoever killed it.
const REVENGE_PERCENT: u64 = 80;
/// A member this far behind is waited for, one farther off is on its own way
/// back (metres), and the wait at most (ms).
const BEHIND_M: [f32; 2] = [22.0, 150.0];
const HOLD_MS: u64 = 25_000;
/// A party on its way fights monsters at one place this long, then walks on
/// past them (ms).
const STAND_MS: u64 = 45_000;
const PRESS_MS: u64 = 15_000;
/// The buffs at the start take at most this long (ms).
const BUFFED_MS: u64 = 40_000;
/// Who died so often goes home.
const MAX_DEATHS: u8 = 10;
/// With no enemy left in the zone for this long they go home (ms).
const ALONE_MS: u64 = 60_000;
/// So often (percent) a group goes to where enemies are, and how long it holds
/// to one such place on the way (ms).
const TRACK_PERCENT: u64 = 35;
const TRACK_MS: u64 = 25_000;
/// Groups of one nation keep apart (owner rule): a goal with others of them
/// this near counts as so much farther off for each, and with so many of them
/// enemies there are left to them (metres).
const CROWD_M: f32 = 70.0;
const CROWD_COST_M: f32 = 90.0;
const CROWD_MOST: usize = 1;
/// A goal farther off than this is reached by a way of its own: past a place
/// aside of the straight line, up to this share of the distance (metres).
const ASIDE_FROM_M: f32 = 130.0;
const ASIDE: [f32; 2] = [0.1, 0.65];
/// The corners of a long way stand off the walls (metres).
const WALL_M: f32 = 7.0;
/// Those who follow walk in loose order around their leader, everyone at a
/// distance of its own, and each lets it get so far off its place before it goes
/// after it (metres).
const RING_M: [f32; 2] = [4.0, 13.0];
const PLACE_OFF_M: [f32; 2] = [3.0, 8.0];
/// A party hunts monsters up to this many levels above its own.
const ABOVE: u8 = 10;
/// Monsters of one pack stand this near to its middle (metres).
const PACK_M: f32 = 38.0;
const PACK_LEAST: usize = 4;
/// Those fight a boss who are this near to it (metres).
const BOSS_M: f32 = 60.0;
/// Of a living boss they were not sent against they choose places this far
/// off, and ways this far (it sees 5 to 15 m).
const BOSS_OFF_M: f32 = 20.0;
const BOSS_PASS_M: f32 = 12.0;
/// And from monsters far above their level.
const DANGER_M: f32 = 20.0;
const RALLY_MS: u64 = 8 * 60_000;
/// A boss the enemy fights is seen, or heard of, from this far (metres).
const RALLY_M: f32 = 350.0;
/// How often a party that hunts monsters goes to a pack the enemy hunts (%).
const TAKE_PERCENT: u64 = 40;
/// Parties of a nation that hunt in Ronark Land for experience, outing or not,
/// how many set out together at least, how long they stay (minutes) and at one
/// pack (minutes), and how often they go to one the enemy hunts (%).
const GRIND_ZONE: u8 = 71;
const GRIND_PARTIES: usize = 5;
const GRIND_LEAST: usize = 6;
const GRIND_MINUTES: [u64; 2] = [60, 120];
const GRIND_STAY: [u64; 2] = [15, 30];
const GRIND_TAKE_PERCENT: u64 = 5;
/// Minutes between two outings for those at the level cap, and how many of a
/// side make parties of their own.
const VETERAN_GAP: [u64; 2] = [10, 20];
const VETERAN_LEAST: usize = 5;
/// Between the outings Ardream and Ronark Land are never empty (owner rule):
/// with fewer than so many of a nation anybody goes there by itself, a few more
/// every so often (seconds), how long they stay (minutes), and how many keep to
/// themselves instead of joining a party there (%).
const STRAY_ZONES: [u8; 2] = [71, 72];
const STRAY_SIDE: usize = 12;
const STRAY_EVERY: [u64; 2] = [60, 150];
const STRAY_MINUTES: [u64; 2] = [20, 45];
const STRAY_ALONE_PERCENT: u64 = 25;
/// A nation has at most so many more of them there than the other.
const STRAY_LEAD: usize = 3;
/// Beyond those everybody goes who has a reason (`Squad::drawn`), without a limit
/// but that of the zone: how likely in an hour (%) those at the level cap with so
/// much Noah, those whose spot has no room, whose break is this near (ms) and
/// who have no quest to hunt for; how many parties or loners at a time, how many
/// more than of the other nation, and the least time for it (ms).
const DRAWN_PERCENT: [u64; 4] = [75, 60, 50, 15];
const DRAWN_PURSE: u64 = 5_000_000;
const DRAWN_BREAK_MS: u64 = 45 * 60_000;
const DRAWN_AT_ONCE: u64 = 4;
const DRAWN_LEAD: usize = 24;
const DRAWN_LEAST_MS: u64 = 8 * 60_000;
/// Those at the cap stay longer (minutes).
const VETERAN_MINUTES: [u64; 2] = [60, 120];
/// After the server started they wait this long only (ms).
const STRAY_QUIET_MS: u64 = 5 * 60_000;
/// With fewer left such a party goes home.
const GRIND_FEWEST: usize = 4;
/// A monster that returns later than this is a boss (seconds).
const BOSS_SECONDS: u64 = 1_200;
/// Fewest and most of a side.
const LEAST_SIDE: usize = 3;
const PARTY: usize = 8;
/// After the server started nobody goes for this long (ms).
const QUIET_MS: u64 = 20 * 60_000;
const LOOK_MS: u64 = 30_000;
const SUMMON_M: f32 = 100.0;
/// Bifrost: fewest of a party, the level from which a priest comes along with a
/// stronger party, how long a party stays at a place without monsters (some
/// return after three minutes) and how long it may be on its way (ms).
const CAVE_PARTY: usize = 5;
const CAVE_PRIEST: u8 = 62;
/// Beyond the Egos only a party that set out full goes, while this many are left.
const CAVE_FULL: usize = PARTY - 2;
/// Back from the dead, a member waits at the entrance this long for its mage's
/// call or for so many others of its party: alone nobody gets past the monsters.
const CAVE_BACK_MS: u64 = 75_000;
const CAVE_TOGETHER: usize = 3;
/// As many deaths by monsters as it has members within this long are too many
/// for a party (ms).
const CAVE_HARD_MS: u64 = 10 * 60_000;
/// Beaten parties gather before their entrance until they are as many as the
/// enemies among the Egos, or most of those between the entrance and the Egos
/// are there, at most this long (ms); who is this near to the gathering place
/// counts, and who is between (metres). From the first distance a party attacks
/// those who hold the place it goes to.
const CAVE_WAVE_MS: u64 = 240_000;
const CAVE_WAVE_M: f32 = 60.0;
const CAVE_GATE_M: f32 = 220.0;
/// Within this of its town's start it counts as back there (metres).
const CAVE_START_M: f32 = 45.0;
const CAVE_BARE_MS: u64 = 200_000;
const CAVE_WAY_MS: u64 = 25 * 60_000;
/// A way to town for potions and back takes this long (ms).
const CAVE_SHOP_MS: u64 = 60_000;
const MORADON: u8 = 21;
/// Who is this near to a place of Bifrost hunts there (metres).
const PLACE_M: f32 = 35.0;

struct Field {
    zone: u8,
    /// Levels of the bots that go there (owner rule: Ardream 50 to 59, Ronark
    /// Land from 60 on).
    level: [u8; 2],
    /// Those go whose session ends within this (ms), the nearest to their break
    /// first. (After a server start most sessions have hours left.)
    ahead: u64,
    most: usize,
    minutes: [u64; 2],
    /// Minutes between two outings.
    gap: [u64; 2],
    /// Where most fights are, and the ground before each nation's town
    /// (Karus, El Morad).
    middle: &'static [At],
    fronts: [&'static [At]; 2],
    /// The heart of the zone, never without parties of either nation for long.
    bowl: &'static [At],
}

const FIELDS: [Field; 3] = [
    Field {
        zone: 71,
        level: [60, u8::MAX],
        ahead: 600 * 60_000,
        most: 150,
        minutes: [22, 35],
        gap: [35, 80],
        middle: &[
            (1000.0, 1050.0),
            (905.0, 1130.0),
            (1070.0, 1175.0),
            (1110.0, 1010.0),
            (930.0, 930.0),
            (1000.0, 1180.0),
            // (In the bowl, between its bosses.)
            (1030.0, 945.0),
            (965.0, 1000.0),
            (1055.0, 1000.0),
        ],
        fronts: [
            &[(1200.0, 1095.0), (1190.0, 1000.0), (1230.0, 1200.0)],
            &[(790.0, 1040.0), (800.0, 900.0), (690.0, 1075.0)],
        ],
        bowl: &[
            (1030.0, 945.0),
            (965.0, 1000.0),
            (1055.0, 1000.0),
            (1000.0, 1050.0),
        ],
    },
    Field {
        zone: 72,
        level: [50, 59],
        ahead: 300 * 60_000,
        most: 60,
        minutes: [20, 32],
        gap: [25, 60],
        middle: &[
            (530.0, 620.0),
            (430.0, 590.0),
            (700.0, 470.0),
            (500.0, 520.0),
            (330.0, 625.0),
        ],
        fronts: [
            &[(745.0, 300.0), (840.0, 300.0), (640.0, 200.0)],
            &[(235.0, 745.0), (335.0, 880.0), (150.0, 740.0)],
        ],
        bowl: &[(530.0, 620.0), (500.0, 520.0), (430.0, 590.0)],
    },
    // (Its hours are in `hunt_bifrost.rs`; anybody of the level may go.)
    Field {
        zone: bifrost::ZONE,
        level: [65, u8::MAX],
        ahead: 30 * 24 * 3_600_000,
        most: 70,
        minutes: [90, 90],
        gap: [180, 180],
        middle: &[(238.0, 766.0)],
        // (Equally far from the Egos: a hundred metres.)
        fronts: [&[(135.0, 770.0)], &[(220.0, 865.0)]],
        bowl: &[],
    },
];

fn field(zone: u8) -> &'static Field {
    FIELDS.iter().find(|f| f.zone == zone).expect("a field")
}

pub(super) fn key(zone: u8) -> u16 {
    KEYS + u16::from(zone)
}

fn apart(a: At, b: At) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn place(m: &MobView) -> At {
    (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0)
}

/// A number that stays the same for the same two (people differ).
fn quirk(a: u64, b: u64) -> u64 {
    let mut x = (a << 32 ^ b).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^ x >> 29
}

/// A share of the way from the first to the second.
fn between([lo, hi]: [f32; 2], lot: u64) -> f32 {
    lo + (hi - lo) * (lot % 1_000) as f32 / 1_000.0
}

fn count_near(list: &[At], at: At, reach: f32) -> usize {
    list.iter().filter(|&&p| apart(p, at) <= reach).count()
}

/// Whether so many enemies are too many for so many friends.
fn outmatched(foes: usize, friends: usize) -> bool {
    foes >= WARY_LEAST && foes * 2 > friends * 3
}

/// How many of these groups are at a place, or on their way to or past it.
fn crowd_at(groups: &[[At; 3]], p: At) -> usize {
    groups
        .iter()
        .filter(|g| g.iter().any(|&at| apart(at, p) <= CROWD_M))
        .count()
}

/// Whether the way from `a` to `b` comes within `reach` of `from`.
fn passes(a: At, b: At, from: At, reach: f32) -> bool {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dz * dz;
    let t = if long == 0.0 {
        0.0
    } else {
        (((from.0 - a.0) * dx + (from.1 - a.1) * dz) / long).clamp(0.0, 1.0)
    };
    apart((a.0 + t * dx, a.1 + t * dz), from) < reach
}

/// What a bot out there is about (`Warrior::trip`); its group writes it anew
/// every tick.
#[derive(Clone, Debug)]
pub(super) struct Trip {
    pub zone: u8,
    /// Where its group goes (metres).
    goal: At,
    /// It hunts the monsters around `goal`.
    camp: bool,
    /// Bifrost: the level its group picks monsters by (`Group::level`).
    level: u8,
    /// Bifrost: its group holds a place and attacks every enemy who comes.
    holds: bool,
    /// Bifrost: since when it is back at the entrance, far from its party (0:
    /// it need not wait any more), and whether it waits there.
    back: Option<u64>,
    waits: bool,
    /// How often monsters killed it.
    pub fallen: u8,
    /// The one it follows, and where that is; none: it leads.
    lead: Option<(u16, At)>,
    /// Its place in the order around the leader.
    rank: usize,
    /// It waits for members that fell behind.
    hold: bool,
    /// Until then it walks on, whatever monsters bite.
    press_until: u64,
    pub angry_until: u64,
    /// The boss its parties attack now.
    pub boss: Option<u16>,
    pub deaths: u8,
    /// The other nation's town.
    enemy: At,
    /// No way led to `goal`.
    lost: bool,
    /// Monsters far too strong for them; the way to a goal keeps off.
    danger: Arc<[At]>,
    /// The living bosses about, none in Bifrost.
    bosses: Arc<[At]>,
    /// Its group falls back before too many enemies.
    flees: bool,
    /// Since when it has seen enemies, and when it last did.
    noticed: [u64; 2],
}

impl Trip {
    /// A stay in a zone without enemies.
    pub(super) fn inside(zone: u8, goal: At, level: u8) -> Self {
        Self {
            zone,
            goal,
            camp: true,
            level,
            holds: false,
            back: None,
            waits: false,
            fallen: 0,
            lead: None,
            rank: 0,
            hold: false,
            press_until: 0,
            angry_until: 0,
            boss: None,
            deaths: 0,
            // (Nowhere: `roam_to` keeps off it.)
            enemy: (-10_000.0, -10_000.0),
            lost: false,
            danger: Arc::new([]),
            bosses: Arc::new([]),
            flees: false,
            noticed: [0; 2],
        }
    }

    pub(super) fn goal(&self) -> At {
        self.goal
    }

    /// Where the one it follows is.
    pub(super) fn lead_place(&self) -> Option<At> {
        self.lead.map(|l| l.1)
    }

    pub(super) fn follow(&mut self, goal: At, lead: Option<(u16, At)>) {
        self.goal = goal;
        self.lead = lead;
    }
}

struct Group {
    nation: u8,
    camp: bool,
    /// It came for experience, not in its break: it goes back to its spots.
    grinds: bool,
    /// It came by itself between the outings, and whether others may join it.
    strays: bool,
    open: bool,
    until: u64,
    /// Average level when it set out. In Bifrost it falls below that of a
    /// place whose monsters were too much for the party.
    level: u8,
    /// Bifrost: how often monsters had killed its members when the count for its
    /// place began, and when that was.
    fallen: (usize, u64),
    party: Option<u32>,
    /// Slot and name: the slot may get another bot.
    members: Vec<(usize, String)>,
    lead: Option<usize>,
    goal: At,
    /// The place it goes past on its way there.
    via: Option<At>,
    goal_since: u64,
    /// There since, and how long it stays.
    reached: Option<u64>,
    stay: u64,
    /// Goals given up one after the other for the danger on the way.
    refused: u8,
    danger: Arc<[At]>,
    /// Back to its own front to gather after losses.
    regroups: bool,
    behind_since: Option<u64>,
    /// Where it stands about, and since when.
    stands: (At, u64),
    press_until: u64,
    /// The monsters of its pack were last seen alive.
    prey_at: u64,
    /// A boss it goes for: its id, and until when it tries.
    rally: Option<(u16, u64)>,
    /// Its goal is a place where enemies are.
    tracks: bool,
    /// No enemy is left: it goes home.
    through: bool,
    /// Before then it answers no other call for help.
    aid_next: u64,
    /// It is on its way to friends in need.
    aids: bool,
    /// Since when another party of its nation goes the same way beside it.
    close_since: Option<u64>,
    /// It falls back until then, and does so no more before the second.
    flees_until: u64,
    nerve_until: u64,
    /// It walks about where it stays, the next time then.
    stroll: u64,
}

struct Outing {
    zone: u8,
    /// Bots in their break are (or were just) out, not only `Group::grinds`
    /// and `Group::strays`.
    breaks: bool,
    groups: Vec<Group>,
    /// Where most of them look for each other now, and until when.
    hot: (At, u64),
    /// Whether the parties of a nation may still go for a boss together.
    rallies: [bool; 2],
    /// Since when a nation has no enemy in the zone.
    alone: [Option<u64>; 2],
}

/// A pack of monsters: its middle and highest level.
type Pack = (At, u8);

#[derive(Default)]
pub(super) struct Fields {
    outings: Vec<Outing>,
    next: HashMap<u8, u64>,
    next_look: u64,
    /// Those at the level cap go out by themselves from then on, and whether the
    /// outing under way is such a one.
    next_veterans: u64,
    veterans_out: bool,
    /// No party goes to hunt for experience before then.
    next_grind: u64,
    /// Nobody goes to a zone by itself before then.
    next_stray: HashMap<u8, u64>,
    /// `op pvp off` held at the last tick.
    pvp_off: bool,
    next_rally: u64,
    next_summon: u64,
    /// Next write of where the bots on a trip are, and whether there were any.
    next_away: u64,
    were_away: bool,
    packs: HashMap<u8, Vec<Pack>>,
    /// Where every ordinary monster of a zone lives, with its level.
    homes: HashMap<u8, Vec<(At, u8)>>,
    /// Both towns of a zone (Karus, El Morad).
    starts: HashMap<u8, [At; 2]>,
    /// The time Bifrost is open for, whatever the clock says.
    #[cfg(test)]
    pub(super) cave_ms: Option<u64>,
    /// Kills between bots, deaths, summons and boss attacks (simulations).
    #[cfg(test)]
    pub(super) seen: [usize; 6],
    /// Calls for help answered, trips for revenge and retreats.
    #[cfg(test)]
    pub(super) instinct: [usize; 3],
}

impl Terrain {
    /// A place to stand near `at`, joined to `from`.
    pub(super) fn spot_near(
        &self,
        zone: u8,
        at: At,
        spread: f32,
        from: At,
        rng: &mut Rng,
    ) -> Option<At> {
        (0..24)
            .map(|_| {
                let mut aside = || (rng.range(0, 2_000) as f32 / 1_000.0 - 1.0) * spread;
                (at.0 + aside(), at.1 + aside())
            })
            .find(|&p| self.walkable(zone, p.0, p.1) && self.connected(zone, from, p))
    }

    /// The same way with its corners off the walls, where there is room: the
    /// shortest one runs along them, and everybody would walk the same line.
    fn off_the_walls(&self, zone: u8, from: At, mut way: Vec<At>, rng: &mut Rng) -> Vec<At> {
        let mut before = from;
        for i in 0..way.len().saturating_sub(1) {
            let (p, after) = (way[i], way[i + 1]);
            if !self.open_around(zone, p.0, p.1, WALL_M) {
                let turn = rng.range(0, 15) as f32;
                let aside = [WALL_M + 5.0, WALL_M]
                    .into_iter()
                    .flat_map(|far| {
                        (0..16).map(move |k| (far, (k as f32 + turn) * std::f32::consts::FRAC_PI_8))
                    })
                    .map(|(far, a)| (p.0 + far * a.cos(), p.1 + far * a.sin()))
                    .find(|&q| {
                        self.open_around(zone, q.0, q.1, WALL_M - 1.0)
                            && self.clear(zone, before, q)
                            && self.clear(zone, q, after)
                    });
                way[i] = aside.unwrap_or(p);
            }
            before = way[i];
        }
        way
    }
}

impl Brain {
    /// Buys potions and arrows as on a visit to Moradon, wherever it is.
    /// `long`: for an hour without a shop.
    pub(super) fn shop_in_town(&mut self, config: &Config, lobby: &Lobby, long: bool, now: u64) {
        if let Some(catalog) = lobby.combat.as_ref() {
            let zone = std::mem::replace(&mut self.zone, MORADON);
            super::economy::supply_visit(config, catalog, self, long, now);
            self.zone = zone;
        }
    }

    /// Its trip to Ardream, Ronark Land or Bifrost.
    pub(super) fn trip(&self) -> Option<&Trip> {
        self.war.as_ref().and_then(|w| w.trip.as_ref())
    }

    /// Whether it hits enemies now, not monsters.
    pub(super) fn on_enemy(&self) -> bool {
        matches!(self.state, State::Fight { mob } if mob < WORLD_IDS)
    }

    /// Goes to `goal` (metres), up to `near` of it. `false`: no way leads there.
    pub(super) fn roam_to(&mut self, config: &Config, goal: At, near: f32, now: u64) -> bool {
        let Some((zone, enemy)) = self.trip().map(|t| (t.zone, t.enemy)) else {
            return false;
        };
        let me = self.at();
        let walking = matches!(self.state, State::Walk) && !self.path.is_empty();
        let far = apart(me, goal);
        if far <= near {
            if walking {
                self.pause_for(now, 0);
                self.packet_due = true;
            }
            return true;
        }
        // (A goal that moves is followed the closer the nearer it is.)
        let kept = self.follow_at.is_some_and(|at| {
            apart((at.0 / 10.0, at.1 / 10.0), goal) <= (far * 0.15).clamp(2.0, 12.0)
        });
        if walking && kept {
            return true;
        }
        // A fight may leave it on ground where no way begins: off it first.
        if !config.terrain.connected(zone, me, goal)
            && let Some(p) = config.terrain.nearest(zone, me.0, me.1, STEP_OUT_M, 2_000)
            && config.terrain.connected(zone, p, goal)
        {
            self.set_path(&[p]);
            self.state = State::Walk;
            self.follow_at = Some((goal.0 * 10.0, goal.1 * 10.0));
            self.chase_at = None;
            self.packet_due = true;
            return true;
        }
        let nodes = if far <= 60.0 { 4_000 } else { LONG_SEARCH };
        let found = config.find_path(zone, me, goal, nodes);
        let leg = match found {
            Found::Path(leg) => leg,
            Found::Later => {
                // (The answer is for this very place: it waits here.)
                if walking && nodes > 4_000 {
                    self.pause_for(now, 0);
                    self.packet_due = true;
                }
                return true;
            }
            Found::Missing => return false,
        };
        let leg = if far > 60.0 && zone != bifrost::ZONE {
            config.terrain.off_the_walls(zone, me, leg, &mut self.rng)
        } else {
            leg
        };
        // Never past the enemy's towers.
        let mut from = me;
        for &p in &leg {
            if apart(from, enemy) >= KEEP_OUT_M && passes(from, p, enemy, KEEP_OUT_M) {
                return false;
            }
            from = p;
        }
        // (Those around it now it cannot help.)
        let mut from = me;
        // (Who follows goes where the others got through.)
        let danger = self
            .trip()
            .filter(|t| t.lead.is_none())
            .map(|t| t.danger.clone())
            .unwrap_or_default();
        let bosses = self
            .trip()
            .filter(|t| t.lead.is_none())
            .map(|t| t.bosses.clone())
            .unwrap_or_default();
        if far > 60.0 {
            for &p in &leg {
                let meets = |list: &[At], off: f32| {
                    list.iter()
                        .any(|&d| apart(d, me) > off + 15.0 && passes(from, p, d, off))
                };
                if meets(&danger, DANGER_M) || meets(&bosses, BOSS_PASS_M) {
                    return false;
                }
                from = p;
            }
        }
        self.set_path(&leg);
        self.state = State::Walk;
        self.follow_at = Some((goal.0 * 10.0, goal.1 * 10.0));
        self.chase_at = None;
        self.packet_due = true;
        true
    }

    /// Chooses what it does out there: a priest keeps to the fighters, the
    /// others fight an enemy, a boss their parties take on, what bites them or
    /// the monsters of their pack, or go on with their group.
    pub(super) fn roam_pick(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        info: Option<&PartyInfo>,
    ) {
        if self.cast.is_some() || self.heal.is_some() || self.supplies.occupied() {
            return;
        }
        let Some(war) = self.war.as_ref() else {
            return;
        };
        let Some(trip) = war.trip.clone() else {
            return;
        };
        if trip.zone == crate::events::TEMPLE_ZONE {
            self.temple_pick(config, view, claims, now, info, &trip);
            return;
        }
        let (start, gathers) = (war.home_start(), now < war.gather_until);
        let friends = war
            .friends
            .iter()
            .filter(|f| f.0 != self.id && apart(f.1, self.at()) <= BESIDE_M)
            .count();
        let me = self.at();
        if trip.waits && now >= trip.angry_until {
            if matches!(self.state, State::Walk) {
                self.pause_for(now, 0);
                self.packet_due = true;
            }
            return;
        }
        let hitter = war.instinct.hitter(now);
        let hit = hitter.is_some();
        // Too many of them for its group: away, together, but for whoever
        // finds one right before it.
        if trip.flees {
            let blocked = view.iter().any(|m| {
                m.id < WORLD_IDS
                    && m.hp > 0
                    && apart(place(m), me) <= 5.0
                    && self.id.is_multiple_of(3)
            });
            let aside = between([-7.0, 7.0], quirk(self.id.into(), 1));
            let along = between([-7.0, 7.0], quirk(self.id.into(), 2));
            let mine = (trip.goal.0 + aside, trip.goal.1 + along);
            let to = if config.terrain.walkable(trip.zone, mine.0, mine.1) {
                mine
            } else {
                trip.goal
            };
            if !blocked && apart(to, me) > 4.0 {
                if let State::Fight { mob } = self.state {
                    release(claims, mob);
                    self.supplies.pursuit = None;
                    self.pause_for(now, 0);
                }
                // (No way yet, and hit: it does not stand there meanwhile.)
                if self.roam_to(config, to, 4.0, now) && (!self.path.is_empty() || !hit) {
                    return;
                }
            }
        }
        if self.support_priest(info) {
            if hit && self.dodge(config, view, trip.zone, now) {
                return;
            }
            self.keep_by(config, info, &trip, now);
            return;
        }
        let near = self.foes_in(view);
        self.call_for_help(near.len(), friends, now);
        if self.runs_away(config, &near, claims, now) {
            return;
        }
        let grudge = self.grudge(now);
        let current = match self.state {
            State::Fight { mob } => Some(mob),
            _ => None,
        };
        let avoided = self.avoid.filter(|a| now < a.1).map(|a| a.0);
        let angry = now < trip.angry_until;
        let joined = |m: &MobView| config.terrain.connected(trip.zone, me, place(m));
        let foes: Vec<&&MobView> = view
            .iter()
            .filter(|m| {
                m.id < WORLD_IDS
                    && m.hp > 0
                    && {
                        let far = apart(place(m), me);
                        let hits = hitter == Some(m.id);
                        (Some(m.id) != avoided || hits && far <= CORNERED_M)
                            && far <= if hits { SHOT_M } else { SIGHT_M }
                    }
                    && apart(place(m), trip.enemy) > KEEP_OUT_M
                    && joined(m)
            })
            .collect();
        // (Whoever they see, on the way and at their monsters too, as players do;
        // for its place in Bifrost a party fights whatever the odds.
        // On the one road of Bifrost, where everybody meets, a party that is going
        // on takes only who is close by and not in greater numbers: else no party
        // would get beyond the Egos.)
        let passing = trip.zone == bifrost::ZONE && !trip.holds;
        let close = |m: &MobView| !passing || angry || apart(place(m), me) <= PASSING_M;
        let bold = ODDS[usize::from(friends >= 3)];
        let more = if passing { 0 } else { bold };
        // (Whoever killed it is worth a risk.)
        let wronged = foes.iter().any(|m| grudge == Some(m.id));
        let more = more + if wronged { ODDS[0] } else { 0 };
        // (Hit, they fight back against more, but not against any number.)
        let more = more
            + if angry && trip.zone != bifrost::ZONE {
                friends.div_ceil(2) + 1
            } else {
                0
            };
        let willing =
            trip.holds || angry && trip.zone == bifrost::ZONE || foes.len() <= friends + 1 + more;
        // (Nobody sees an enemy the moment it comes near, nor all of them at once.)
        let seen = !foes.is_empty();
        let mut notices = true;
        if let Some(w) = self.war.as_mut()
            && let Some(t) = w.trip.as_mut()
            && seen
        {
            if now >= t.noticed[1] + 6_000 {
                t.noticed[0] = now;
            }
            t.noticed[1] = now;
            let lot = quirk(self.id.into(), t.noticed[0]) % (NOTICE_MS[1] - NOTICE_MS[0]);
            notices = now >= t.noticed[0] + NOTICE_MS[0] + lot || w.instinct.hit_lately(now);
        }
        let willing = willing && (notices || self.on_enemy());
        // (Too many for it: only those upon it, and who hits it.)
        let upon = |m: &MobView| hitter == Some(m.id) || apart(place(m), me) <= CORNERED_M;
        let cornered = !willing && notices && foes.iter().any(|m| upon(m));
        let foe = foes
            .iter()
            .filter(|m| {
                if cornered {
                    upon(m)
                } else {
                    willing && (close(m) || grudge == Some(m.id))
                }
            })
            .map(|m| {
                // The near and the weak first, and together.
                let health = m.hp as f32 / m.max_hp.max(1) as f32;
                // (A few on one, not all of them, and everybody chooses its own.)
                let mates = f32::from(claims.get(&m.id).copied().unwrap_or(0).min(8));
                let mates = 3.0 * mates.min(3.0) - 4.0 * (mates - 3.0).max(0.0);
                let taste = between([0.0, 8.0], quirk(self.id.into(), m.id.into()));
                let kept = if current == Some(m.id) { 8.0 } else { 0.0 };
                let wanted = if grudge == Some(m.id) { 12.0 } else { 0.0 };
                let score = apart(place(m), me) + 15.0 * health + taste - mates - kept - wanted;
                (score, m.id)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id);
        let target = foe.or_else(|| self.roam_monster(config, view, &trip, info, avoided, now));
        if let Some(target) = target {
            if current != Some(target) {
                if let Some(old) = current {
                    release(claims, old);
                }
                *claims.entry(target).or_default() += 1;
                self.path.clear();
                self.supplies.pursuit = None;
                self.engage(&config.settings, target, now);
            }
            return;
        }
        if let Some(old) = current {
            // It ran out of sight, or into its town.
            release(claims, old);
            self.supplies.pursuit = None;
            self.pause_for(now, 0);
        }
        if matches!(self.state, State::Rest) {
            if !hit {
                return;
            }
            self.pause_for(now, 0);
            self.packet_due = true;
        }
        let s = &config.settings;
        if foes.is_empty()
            && !hit
            && u32::from(self.hp) * 100 < u32::from(self.max_hp) * s.rest_below_percent
        {
            self.pause_for(now, 0);
            self.packet_due = true;
            self.state = State::Rest;
            return;
        }
        if matches!(self.state, State::Idle { until } if now < until) {
            return;
        }
        if !foes.is_empty() && !trip.camp && trip.lead.is_none() && friends == 0 {
            // Alone before a crowd: back towards its own town.
            self.roam_to(config, start, 20.0, now);
            return;
        }
        if trip.zone != bifrost::ZONE && trip.lead.is_some_and(|l| apart(l.1, me) > WARY_M) {
            // On its way back to its party: round a crowd, not through it.
            let ahead = view
                .iter()
                .filter(|m| m.id < WORLD_IDS && m.hp > 0 && apart(place(m), me) <= WARY_M)
                .count();
            if outmatched(ahead, friends + 1) && self.roam_to(config, start, 20.0, now) {
                return;
            }
        }
        if gathers && self.lacks_buffs(info) {
            return;
        }
        let idle = !matches!(self.state, State::Walk);
        match trip.lead {
            None if trip.hold => {
                if !idle {
                    self.pause_for(now, 0);
                    self.packet_due = true;
                }
            }
            None => {
                let near = if trip.camp { 12.0 } else { 6.0 };
                let ways = self.roam_to(config, trip.goal, near, now);
                if let Some(t) = self.war.as_mut().and_then(|w| w.trip.as_mut()) {
                    t.lost |= !ways;
                }
            }
            Some((_, lead)) => {
                let far = apart(lead, me);
                if far > 60.0 {
                    // Back from the dead: after them, by a goal that stays put.
                    if !self.roam_to(config, trip.goal, 8.0, now) {
                        self.roam_to(config, lead, 8.0, now);
                    }
                } else {
                    // (Its place shifts a little every quarter of a minute.)
                    let own = u64::from(self.id);
                    let turn = quirk(own, now / 1_000 / (11 + own % 7));
                    let angle = trip.rank as f32 * 2.4 + between([-0.6, 0.6], turn);
                    let ring = between(RING_M, quirk(own, 3));
                    let mine = [ring, 3.0]
                        .map(|r| (lead.0 + r * angle.cos(), lead.1 + r * angle.sin()))
                        .into_iter()
                        .find(|p| {
                            config.terrain.walkable(trip.zone, p.0, p.1)
                                && config.terrain.clear(trip.zone, lead, *p)
                        });
                    let near = if mine.is_some() { 1.5 } else { 3.0 };
                    let to = mine.unwrap_or(lead);
                    let slack = between(PLACE_OFF_M, quirk(own, 4));
                    if !idle || apart(to, me) > near + slack {
                        self.roam_to(config, to, near, now);
                    }
                }
            }
        }
    }

    /// The monster it fights when no enemy is there.
    fn roam_monster(
        &self,
        config: &Config,
        view: &[&MobView],
        trip: &Trip,
        info: Option<&PartyInfo>,
        avoided: Option<u16>,
        now: u64,
    ) -> Option<u16> {
        let me = self.at();
        let near = |m: &MobView| apart(place(m), me);
        if let Some(boss) = trip.boss {
            return view
                .iter()
                .find(|m| m.id == boss && m.hp > 0 && near(m) <= BOSS_M * 1.5)
                .map(|m| m.id);
        }
        if now < trip.press_until {
            return None;
        }
        let mine = |id: u16| {
            id == self.id || info.is_some_and(|i| i.members.iter().any(|m| m.id == id && m.alive))
        };
        let s = &config.settings;
        let cave = trip.zone == bifrost::ZONE;
        // (Many monsters of Bifrost return later than those elsewhere.)
        let rare = if cave {
            BOSS_SECONDS
        } else {
            s.max_respawn_seconds
        };
        let level = if cave { trip.level } else { self.level };
        // (Too strong a monster of Bifrost is fought when it bites.)
        let suits = |m: &MobView| {
            fits(trip.zone, level, m)
                || cave && m.chasing.is_some_and(mine) && fits(trip.zone, u8::MAX, m)
        };
        let fair = |m: &MobView| {
            m.id >= WORLD_IDS
                && m.hp > 0
                && near(m) <= BESIDE_M
                && Some(m.id) != avoided
                && m.respawn_seconds <= rare.min(BOSS_SECONDS)
                && suits(m)
                && config.terrain.connected(trip.zone, me, place(m))
        };
        let current = match self.state {
            State::Fight { mob } if mob >= WORLD_IDS => Some(mob),
            _ => None,
        };
        let fought = |id: u16| {
            info.is_some_and(|i| {
                i.focus == Some(id) || i.members.iter().any(|m| m.alive && m.fighting == Some(id))
            })
        };
        let focus = info.and_then(|i| i.focus);
        let healthy = u32::from(self.hp) * 100 >= u32::from(self.max_hp) * s.rest_below_percent;
        // A pack is started only with the party around.
        let together = info.is_none_or(|i| {
            let there = i
                .members
                .iter()
                .filter(|m| m.alive && m.zone == self.zone)
                .filter(|m| (m.x - self.x).hypot(m.z - self.z) <= metres(BESIDE_M))
                .count();
            there * 3 >= i.members.len() * 2
        });
        view.iter()
            .filter(|m| fair(m))
            .filter_map(|m| {
                let far = near(m);
                let bites = m.chasing.is_some_and(mine) && far <= 15.0;
                let prey = trip.camp
                    && far <= BESIDE_M
                    && apart(place(m), trip.goal) <= PACK_M + 12.0
                    && (fought(m.id) || together && healthy);
                let kept = current == Some(m.id) && far <= BESIDE_M;
                (bites || prey || kept).then(|| {
                    let mut score = far;
                    if focus == Some(m.id) {
                        score -= 60.0;
                    } else if fought(m.id) {
                        score -= 20.0;
                    }
                    if kept {
                        score -= 10.0;
                    }
                    if bites {
                        score -= 8.0;
                    }
                    (score, m.id)
                })
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    }

    /// Someone of its party here still waits for the priest's health buff.
    fn lacks_buffs(&self, info: Option<&PartyInfo>) -> bool {
        let near = || {
            info.into_iter().flat_map(|i| &i.members).filter(|m| {
                m.alive
                    && m.zone == self.zone
                    && (m.x - self.x).hypot(m.z - self.z) <= metres(BESIDE_M / 2.0)
            })
        };
        near().any(|m| m.job == 4) && near().any(|m| m.covered & (1 << HP) == 0)
    }

    /// A priest who is hit steps aside, away from whoever is near, instead of
    /// standing there. `false`: nobody to be seen, or no room.
    fn dodge(&mut self, config: &Config, view: &[&MobView], zone: u8, now: u64) -> bool {
        let me = self.at();
        let hitter = self.war.as_ref().and_then(|w| w.instinct.hitter(now));
        let near = view
            .iter()
            .filter(|m| m.id < WORLD_IDS && m.hp > 0)
            .filter(|m| hitter == Some(m.id) || apart(place(m), me) <= CORNERED_M)
            .map(|m| place(m))
            .min_by(|&a, &b| apart(a, me).total_cmp(&apart(b, me)));
        let Some(foe) = near else {
            return false;
        };
        let step = (now + u64::from(self.id) * 700) / DODGE_MS;
        let first = between([-1.0, 1.0], quirk(self.id.into(), step));
        let away = (me.1 - foe.1).atan2(me.0 - foe.0);
        // (One way for a while, not another each moment.)
        if matches!(self.state, State::Walk) && !self.path.is_empty() {
            return true;
        }
        let to = DODGE_M
            .into_iter()
            .flat_map(|far| [0.0, 1.2, -1.2, 2.2, -2.2].map(|turn| (far, away + first + turn)))
            .map(|(far, a)| (me.0 + far * a.cos(), me.1 + far * a.sin()))
            .find(|&p| {
                config.terrain.walkable(zone, p.0, p.1) && config.terrain.clear(zone, me, p)
            });
        to.is_some_and(|p| self.roam_to(config, p, 1.5, now) && !self.path.is_empty())
    }

    /// Keeps a priest near most of its party's fighters.
    pub(super) fn keep_by(
        &mut self,
        config: &Config,
        info: Option<&PartyInfo>,
        trip: &Trip,
        now: u64,
    ) {
        let me = self.at();
        let mates: Vec<At> = info
            .into_iter()
            .flat_map(|i| &i.members)
            .filter(|m| m.id != self.id && m.job != 4 && m.alive && m.zone == self.zone)
            .map(|m| (m.x / 10.0, m.z / 10.0))
            .collect();
        let worth = |at: At| {
            let crowd = mates.iter().filter(|&&m| apart(m, at) <= 15.0).count();
            crowd as f32 * 25.0 - apart(at, me)
        };
        let Some(goal) = mates
            .iter()
            .copied()
            .max_by(|&a, &b| worth(a).total_cmp(&worth(b)))
        else {
            // Nobody left standing: out of the enemy's way.
            let start = self.war.as_ref().map_or(me, Warrior::home_start);
            self.roam_to(config, start, 20.0, now);
            return;
        };
        let far = apart(goal, me);
        let walking = matches!(self.state, State::Walk);
        if far > 60.0 {
            if !self.roam_to(config, trip.goal, 8.0, now) {
                self.roam_to(config, goal, 8.0, now);
            }
        } else if walking || far > 8.0 {
            self.roam_to(config, goal, 4.0, now);
        }
    }
}

impl Squad {
    /// One look at the bots in Ardream, Ronark Land and Bifrost, before they act:
    /// new outings, where each group goes, summons, and who goes home.
    pub(crate) fn field_tick(&mut self, world: &World, config: &Config, lobby: &Lobby, now: u64) {
        if self.fields.next_look == 0 {
            // (Not together, and never right after the start.)
            self.fields.next_look = now;
            self.fields.next_grind = now + QUIET_MS;
            self.fields.next_veterans = now + QUIET_MS;
            for zone in STRAY_ZONES {
                self.fields.next_stray.insert(zone, now + STRAY_QUIET_MS);
            }
            for f in &FIELDS {
                // (Bifrost waits for its hour anyway.)
                let more = if f.zone == bifrost::ZONE { 0 } else { 25 };
                let wait = QUIET_MS + self.rng.range(0, more) * 60_000;
                self.fields.next.insert(f.zone, now + wait);
            }
        }
        let off = lobby.social.lock().unwrap().events.gates.bot_pvp_off;
        if std::mem::replace(&mut self.fields.pvp_off, off) && !off {
            // Switched on again: they go now, not after the gap (owner rule).
            // (Bifrost keeps to its hour, once a day.)
            self.fields.next_look = now;
            for f in FIELDS.iter().filter(|f| f.zone != bifrost::ZONE) {
                self.fields.next.insert(f.zone, now);
            }
        }
        if now >= self.fields.next_look {
            self.fields.next_look = now + LOOK_MS;
            for f in &FIELDS {
                if self
                    .fields
                    .outings
                    .iter()
                    .any(|o| o.zone == f.zone && o.breaks)
                {
                    continue;
                }
                if now >= self.fields.next[&f.zone] {
                    let gone = if f.zone != bifrost::ZONE {
                        self.set_out(world, config, lobby, f, f.level, now)
                    } else if let Some(left) = self.fields.cave_left() {
                        self.enter_bifrost(world, config, lobby, f, now, left)
                    } else {
                        continue;
                    };
                    let wait = if gone { 0 } else { 5 * 60_000 };
                    self.fields.next.insert(f.zone, now + wait);
                } else if f.zone == GRIND_ZONE && now >= self.fields.next_veterans {
                    // Between the outings of all those at the cap go (owner rule).
                    self.fields.next_veterans = now + 5 * 60_000;
                    let level = [TOP, u8::MAX];
                    self.fields.veterans_out = self.set_out(world, config, lobby, f, level, now);
                }
            }
            if now >= self.fields.next_grind {
                self.send_grinders(world, config, lobby, now);
            }
            for zone in STRAY_ZONES {
                let due = self.fields.next_stray.get(&zone);
                if due.is_some_and(|&t| now >= t) {
                    let wait = self.rng.range(STRAY_EVERY[0], STRAY_EVERY[1]) * 1_000;
                    self.fields.next_stray.insert(zone, now + wait);
                    self.send_strays(world, config, lobby, field(zone), now);
                }
            }
        }
        if self.fields.outings.is_empty() {
            return;
        }
        let gates = lobby.social.lock().unwrap().events.gates.clone();
        let war_calls = gates.bdw.as_ref().is_some_and(|g| g.signup);
        let mut outings = std::mem::take(&mut self.fields.outings);
        for o in &mut outings {
            let shut = shut(&gates, o.zone);
            if now >= o.hot.1 {
                // (Fights move about; so do the places they start at.)
                let f = field(o.zone);
                let place = self.rng.range(0, f.middle.len() as u64 - 1) as usize;
                o.hot = (f.middle[place], now + self.rng.range(4, 8) * 60_000);
            }
            self.look_for_foes(lobby, o, now);
            self.go_home(config, lobby, o, shut, war_calls, now);
            self.lead_groups(world, config, o, now);
        }
        self.war.parties.retain(|p| self.parties.contains_key(p));
        outings.retain_mut(|o| {
            if o.breaks && o.groups.iter().all(|g| g.grinds || g.strays) {
                o.breaks = false;
                let [lo, hi] = field(o.zone).gap;
                let wait = self.rng.range(lo, hi) * 60_000;
                if o.zone == GRIND_ZONE {
                    let soon = self.rng.range(VETERAN_GAP[0], VETERAN_GAP[1]);
                    self.fields.next_veterans = now + soon * 60_000;
                }
                // (An outing of those at the cap does not put off the others'.)
                if o.zone != GRIND_ZONE || !std::mem::take(&mut self.fields.veterans_out) {
                    self.fields.next.insert(o.zone, now + wait);
                }
                tracing::info!(zone = o.zone, "the natural bots' outing is over");
            }
            !o.groups.is_empty()
        });
        self.fields.outings = outings;
        if self.fields.outings.is_empty() {
            self.war.busy =
                !self.war.queued.is_empty() || self.brains.iter().any(|b| b.war.is_some());
        }
        if now >= self.fields.next_summon {
            self.fields.next_summon = now + 2_000;
            self.field_summons(config, lobby, now);
        }
    }

    /// Notes where the bots are that are in Ardream, Ronark Land, Bifrost or the
    /// Border Defence War, for the admin tool: their rows keep the place they
    /// return to.
    pub(crate) fn save_away(&mut self, lobby: &Lobby, now: u64) {
        if now < self.fields.next_away {
            return;
        }
        self.fields.next_away = now + 5_000;
        let away: Vec<&Brain> = self
            .brains
            .iter()
            .filter(|b| b.natural() && b.war.is_some())
            .collect();
        if away.is_empty() && !self.fields.were_away {
            return;
        }
        self.fields.were_away = !away.is_empty();
        let write = |db: &rusqlite::Connection| -> rusqlite::Result<()> {
            let tx = db.unchecked_transaction()?;
            tx.execute("DELETE FROM natural_bot_away", [])?;
            for b in &away {
                let (x, z) = b.at();
                tx.prepare_cached("INSERT OR REPLACE INTO natural_bot_away VALUES(?1,?2,?3,?4)")?
                    .execute(rusqlite::params![b.name, b.zone, x, z])?;
            }
            tx.commit()
        };
        if let Err(error) = write(&lobby.db.lock().unwrap()) {
            tracing::warn!(%error, "places of the bots on a trip not saved");
        }
    }

    /// Whether the bot may go now: its break is due, it hunts at an ordinary
    /// spot alone or with bots, on no errand and with potions.
    /// `ahead`: its session ends within this (ms).
    pub(super) fn may_roam(
        &self,
        config: &Config,
        slot: usize,
        ahead: u64,
        level: [u8; 2],
        now: u64,
    ) -> bool {
        let b = &self.brains[slot];
        b.natural()
            && (level[0]..=level[1]).contains(&b.level)
            && b.plan == Plan::Hunt
            && b.hp > 0
            && b.war.is_none()
            && b.raid.is_none()
            && b.anchor.is_none()
            && b.room_until == 0
            && !b.trip_member
            && !b.quest_stay
            && b.session_end <= now + ahead
            && !config.areas[b.area].mages
            && b.nat
                .as_ref()
                .is_some_and(|n| n.stall.is_none() && !n.spent(now))
            && matches!(
                b.state,
                State::Idle { .. } | State::Walk | State::Rest | State::Fight { .. }
            )
            && !b.unsupplied(config)
            && !self.regrouping(slot)
            && b.party
                .is_none_or(|p| !self.held_party(Some(p)) && self.humans_in(p) == 0)
    }

    /// Sends the bots of these levels whose break is due to a zone, as many of
    /// each nation; half of the places are for those at the level cap.
    fn set_out(
        &mut self,
        world: &World,
        config: &Config,
        lobby: &Lobby,
        f: &'static Field,
        level: [u8; 2],
        now: u64,
    ) -> bool {
        if !config.terrain.has_zone(f.zone) || config.economy().is_none() {
            return false;
        }
        let gates = lobby.social.lock().unwrap().events.gates.clone();
        // (Nor while the Border Defence War calls its own.)
        if shut(&gates, f.zone) || gates.bdw.is_some() {
            return false;
        }
        if !self.know_field(world, lobby, f.zone) {
            return false;
        }
        let mut sides = [1u8, 2].map(|nation| {
            let mut list: Vec<usize> = (0..self.brains.len())
                .filter(|&i| self.brains[i].nation == nation)
                .filter(|&i| self.may_roam(config, i, f.ahead, level, now))
                .collect();
            list.sort_by_key(|&i| {
                let b = &self.brains[i];
                (b.session_end, i)
            });
            self.share_places(&mut list);
            list
        });
        let each = sides[0].len().min(sides[1].len()).min(f.most);
        if each < LEAST_SIDE {
            return false;
        }
        for side in &mut sides {
            // Every party needs a priest, so those go first.
            let (mut priests, others): (Vec<usize>, Vec<usize>) =
                side.drain(..).partition(|&i| self.brains[i].job == 4);
            priests.truncate(each.div_ceil(PARTY - 1).min(each / 3).max(1));
            side.extend(&priests);
            // (More than those would have to go alone.)
            let seats = priests.len() * (PARTY - 1) + 4.max(priests.len() * 2);
            side.extend(others.into_iter().take((each - priests.len()).min(seats)));
        }
        // (Without enough fighters a side may be short.)
        let each = sides[0].len().min(sides[1].len());
        if each < LEAST_SIDE {
            return false;
        }
        let [lo, hi] = f.minutes;
        let until = now + self.rng.range(lo, hi) * 60_000;
        let mut groups = Vec::new();
        for (side, nation) in sides.iter_mut().zip([1u8, 2]) {
            side.truncate(each);
            // Those at the cap keep together and stay longer, when they can fill
            // a party with a priest.
            let (top, rest): (Vec<usize>, Vec<usize>) =
                side.iter().partition(|&&i| self.brains[i].veteran());
            let healed = top.iter().any(|&i| self.brains[i].job == 4);
            let teams = if top.len() >= VETERAN_LEAST && healed {
                vec![(true, top), (false, rest)]
            } else {
                vec![(false, std::mem::take(side))]
            };
            for (longer, team) in teams.into_iter().filter(|t| !t.1.is_empty()) {
                for (camp, members) in self.split(&team) {
                    let mut g = self.send_group(config, f, nation, camp, &members, now);
                    g.until = if longer { until + (until - now) } else { until };
                    groups.push(g);
                }
            }
        }
        // (With those at the cap a side always goes for a boss it can beat.)
        let rallies = [1u8, 2].map(|nation| {
            let mut out = groups.iter().filter(|g| g.nation == nation);
            out.any(|g| g.members.iter().any(|m| self.brains[m.0].veteran()))
                || self.rng.range(1, 100) <= 50
        });
        tracing::info!(
            zone = f.zone,
            each,
            groups = groups.len(),
            "natural bots go out in their break"
        );
        self.start_outing(lobby, f, groups, true, rallies);
        true
    }

    /// Now and then a party that hunts together in its homeland or Eslant goes on
    /// to Ronark Land's monsters for an hour or two (owner rule: not everybody in
    /// one place), one of each nation at a time.
    fn send_grinders(&mut self, world: &World, config: &Config, lobby: &Lobby, now: u64) {
        let f = field(GRIND_ZONE);
        if !config.terrain.has_zone(f.zone) || config.economy().is_none() {
            return;
        }
        let gates = lobby.social.lock().unwrap().events.gates.clone();
        if shut(&gates, f.zone) || gates.bdw.is_some() || !self.know_field(world, lobby, f.zone) {
            return;
        }
        let mut groups = Vec::new();
        for nation in [1u8, 2] {
            let there = self
                .fields
                .outings
                .iter()
                .flat_map(|o| &o.groups)
                .filter(|g| g.grinds && g.nation == nation)
                .count();
            if there >= GRIND_PARTIES {
                continue;
            }
            let stay = self.rng.range(GRIND_MINUTES[0], GRIND_MINUTES[1]) * 60_000;
            let mut ready: Vec<Vec<usize>> = Vec::new();
            for p in self.parties.values() {
                let members: Vec<usize> = p
                    .members
                    .iter()
                    .map(|&id| Self::slot(id))
                    .filter(|&i| self.brains[i].nation == nation)
                    .filter(|&i| self.brains[i].session_end > now + GRIND_MINUTES[0] * 30_000)
                    .filter(|&i| self.may_roam(config, i, u64::MAX / 4, f.level, now))
                    .take(PARTY)
                    .collect();
                if members.len() >= GRIND_LEAST && members.iter().any(|&i| self.brains[i].job == 4)
                {
                    ready.push(members);
                }
            }
            if ready.is_empty() {
                continue;
            }
            // (The map has no order of its own.)
            ready.sort();
            let members = ready.swap_remove(self.rng.range(0, ready.len() as u64 - 1) as usize);
            // (Whose break comes sooner takes the others along.)
            let ends = members.iter().map(|&i| self.brains[i].session_end).min();
            let mut g = self.send_group(config, f, nation, true, &members, now);
            g.grinds = true;
            g.until = (now + stay).min(ends.unwrap_or(u64::MAX));
            tracing::info!(
                zone = f.zone,
                nation,
                level = g.level,
                bots = members.len(),
                minutes = (g.until - now) / 60_000,
                "a natural party goes to hunt for experience"
            );
            groups.push(g);
        }
        if !groups.is_empty() {
            self.start_outing(lobby, f, groups, false, [false; 2]);
        }
    }

    /// A few bots without a party go to a zone by themselves, so that somebody is
    /// always there; most join those of their nation who came like that.
    fn send_strays(
        &mut self,
        world: &World,
        config: &Config,
        lobby: &Lobby,
        f: &'static Field,
        now: u64,
    ) {
        if !config.terrain.has_zone(f.zone) || config.economy().is_none() {
            return;
        }
        let gates = lobby.social.lock().unwrap().events.gates.clone();
        if shut(&gates, f.zone) || gates.bdw.is_some() || !self.know_field(world, lobby, f.zone) {
            return;
        }
        // (Those in their break count too.)
        let mut there = [1u8, 2].map(|nation| {
            let outings = self.fields.outings.iter().filter(|o| o.zone == f.zone);
            let groups = outings.flat_map(|o| &o.groups);
            groups
                .filter(|g| g.nation == nation && !g.grinds)
                .map(|g| g.members.len())
                .sum::<usize>()
        });
        let crowds = self.groups_per_area(config, &[]);
        for nation in [1u8, 2] {
            let side = usize::from(nation == 2);
            // Whoever has a reason to go: parties and those without one.
            let parties = self.parties.values().map(|p| {
                let slots = p.members.iter().map(|&id| Self::slot(id));
                slots.collect::<Vec<usize>>()
            });
            let single = |i: &usize| self.brains[*i].party.is_none();
            let singles = (0..self.brains.len()).filter(single).map(|i| vec![i]);
            let mut ready: Vec<Vec<usize>> = parties
                .chain(singles)
                .filter(|m| (1..=PARTY).contains(&m.len()))
                .filter(|m| {
                    m.iter().all(|&i| {
                        let b = &self.brains[i];
                        b.nation == nation
                            && b.session_end > now + DRAWN_LEAST_MS
                            && self.may_roam(config, i, u64::MAX / 4, f.level, now)
                    })
                })
                .filter(|m| self.drawn(config, m, &crowds, now))
                .collect();
            // (The map has no order of its own.)
            ready.sort();
            for _ in 0..self.rng.range(1, DRAWN_AT_ONCE) {
                let room = f
                    .most
                    .min(there[1 - side] + DRAWN_LEAD)
                    .saturating_sub(there[side]);
                ready.retain(|m| m.len() <= room);
                if ready.is_empty() {
                    break;
                }
                let at = self.rng.range(0, ready.len() as u64 - 1) as usize;
                let members = ready.swap_remove(at);
                there[side] += self.send_stray(config, lobby, f, nation, members, now);
            }
            // Nobody has, or too few: somebody is there all the same.
            let room = STRAY_SIDE
                .min(there[1 - side] + STRAY_LEAD)
                .saturating_sub(there[side]);
            if room == 0 {
                continue;
            }
            let count = (self.rng.range(1, 3) as usize).min(room);
            let least = now + STRAY_MINUTES[0] * 60_000;
            let mut free: Vec<usize> = (0..self.brains.len())
                .filter(|&i| {
                    let b = &self.brains[i];
                    b.nation == nation && b.party.is_none() && b.session_end > least
                })
                .filter(|&i| self.may_roam(config, i, u64::MAX / 4, f.level, now))
                .collect();
            let mut came = 0;
            while came < count && !free.is_empty() {
                let at = self.rng.range(0, free.len() as u64 - 1) as usize;
                let one = vec![free.swap_remove(at)];
                came += self.send_stray(config, lobby, f, nation, one, now);
            }
            // Hardly anybody hunts alone: a party goes on there together.
            if came == 0 {
                let members = self.free_party(config, f, nation, STRAY_SIDE - there[side], now);
                if !members.is_empty() {
                    came = self.send_stray(config, lobby, f, nation, members, now);
                }
            }
            there[side] += came;
        }
    }

    /// Whether a party, or one without, has a reason to go to Ardream or Ronark
    /// Land by itself this hour (owner rule): at the level cap with money, no
    /// room at its spot, its break near, or no quest left to hunt for.
    fn drawn(&self, config: &Config, members: &[usize], crowds: &[usize], now: u64) -> bool {
        let all = |f: &dyn Fn(&Brain) -> bool| members.iter().all(|&i| f(&self.brains[i]));
        let first = &self.brains[members[0]];
        let rich = |b: &Brain| {
            let coins = b.nat.as_ref().map_or(0, |n| u64::from(n.coins));
            b.veteran() && coins >= DRAWN_PURSE
        };
        let mobs = self.spot_mobs(first.area) as usize;
        let here = crowds.get(first.area).copied().unwrap_or(0);
        let full = config.areas.get(first.area).is_some()
            && mobs > 0
            && here > 1
            && here * MOBS_PER_GROUP as usize > mobs;
        let percent = if all(&rich) {
            DRAWN_PERCENT[0]
        } else if full {
            DRAWN_PERCENT[1]
        } else if all(&|b| b.session_end <= now + DRAWN_BREAK_MS) {
            DRAWN_PERCENT[2]
        } else if all(&|b| b.nat.as_ref().is_some_and(|n| n.targets.is_empty())) {
            DRAWN_PERCENT[3]
        } else {
            return false;
        };
        // (By a lot that holds for an hour, so that the look every minute or two
        // does not draw everybody in the end.)
        let seed = (now / 3_600_000) ^ 0x5EED_0000;
        temple::turn_key(&HashMap::new(), &first.name, seed).1 % 100 < percent
    }

    /// Sends these there; one alone mostly joins a party of such bots. Returns
    /// how many went (a priest without anybody to heal stays).
    fn send_stray(
        &mut self,
        config: &Config,
        lobby: &Lobby,
        f: &'static Field,
        nation: u8,
        members: Vec<usize>,
        now: u64,
    ) -> usize {
        let alone = members.len() == 1 && self.rng.range(1, 100) <= STRAY_ALONE_PERCENT;
        let priest = members.len() == 1 && self.brains[members[0]].job == 4;
        let host = self
            .fields
            .outings
            .iter()
            .filter(|o| o.zone == f.zone && members.len() == 1 && (!alone || priest))
            .flat_map(|o| &o.groups)
            .filter(|g| g.nation == nation && g.strays && g.open && g.rally.is_none())
            .filter(|g| g.members.len() < PARTY && now + 10 * 60_000 < g.until)
            // (A priest goes where there is none.)
            .filter(|g| !priest || g.members.iter().all(|m| self.brains[m.0].job != 4))
            .max_by_key(|g| g.members.len())
            .map(|g| g.members.clone());
        if priest && host.is_none() {
            return 0;
        }
        let healed = members.iter().any(|&i| self.brains[i].job == 4);
        let camp = members.len() >= 5 && healed && self.rng.range(1, 100) <= 50;
        let mut g = self.send_group(config, f, nation, camp, &members, now);
        let [lo, hi] = if members.iter().all(|&i| self.brains[i].veteran()) {
            VETERAN_MINUTES
        } else {
            STRAY_MINUTES
        };
        g.strays = true;
        g.open = !alone;
        g.until = now + self.rng.range(lo, hi) * 60_000;
        tracing::info!(
            zone = f.zone,
            nation,
            bots = members.len(),
            joins = host.as_ref().map_or(0, Vec::len),
            "natural bots go out by themselves"
        );
        self.start_outing(lobby, f, vec![g], false, [false; 2]);
        if let Some(host) = host {
            self.join_strays(f.zone, &host, &members, now);
        }
        members.len()
    }

    /// A party of bots of at most `most`, all of whom may go to a zone and have
    /// time for it; none: empty.
    fn free_party(
        &mut self,
        config: &Config,
        f: &Field,
        nation: u8,
        most: usize,
        now: u64,
    ) -> Vec<usize> {
        let ends = now + STRAY_MINUTES[0] * 60_000;
        let mut ready: Vec<Vec<usize>> = self
            .parties
            .values()
            .map(|p| p.members.iter().map(|&id| Self::slot(id)).collect())
            .filter(|m: &Vec<usize>| (2..=most.min(PARTY)).contains(&m.len()))
            .filter(|m| {
                m.iter().all(|&i| {
                    let b = &self.brains[i];
                    b.nation == nation
                        && b.session_end > ends
                        && self.may_roam(config, i, u64::MAX / 4, f.level, now)
                })
            })
            .collect();
        if ready.is_empty() {
            return Vec::new();
        }
        // (The map has no order of its own.)
        ready.sort();
        ready.swap_remove(self.rng.range(0, ready.len() as u64 - 1) as usize)
    }

    /// Those who just came join the party (or the one) that is there already.
    fn join_strays(&mut self, zone: u8, host: &[(usize, String)], new: &[usize], now: u64) {
        let mut outings = std::mem::take(&mut self.fields.outings);
        if let Some(o) = outings.iter_mut().find(|o| o.zone == zone) {
            let has = |g: &Group, slot: usize| g.members.iter().any(|m| m.0 == slot);
            let at = o.groups.iter().position(|g| has(g, new[0]));
            let to = o.groups.iter().position(|g| has(g, host[0].0));
            if let (Some(at), Some(to)) = (at, to) {
                let came = std::mem::take(&mut o.groups[at].members);
                let until = o.groups[at].until;
                let g = &mut o.groups[to];
                g.members.extend(came);
                let all: Vec<usize> = g.members.iter().map(|m| m.0).collect();
                for &i in &all {
                    self.leave_party(i, now, false);
                }
                self.seat_side(&all, now);
                g.party = self.brains[all[0]].party;
                g.until = g.until.max(until);
                // Strong enough they hunt the monsters there, now and then.
                let healed = all.iter().any(|&i| self.brains[i].job == 4);
                g.camp |= all.len() >= 5 && healed && self.rng.range(1, 100) <= 50;
                o.groups.remove(at);
            }
        }
        self.fields.outings = outings;
    }

    /// Reads the towns and the monsters of a zone once. `false`: it has no towns.
    fn know_field(&mut self, world: &World, lobby: &Lobby, zone: u8) -> bool {
        if self.fields.packs.contains_key(&zone) {
            return true;
        }
        let read = lobby.db.lock().unwrap().query_row(
            "SELECT karus_x,karus_z,elmo_x,elmo_z FROM world_town_starts WHERE zone=?1",
            [zone],
            |r| Ok([(r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?)]),
        );
        let Ok(starts) = read else {
            return false;
        };
        let starts: [(f64, f64); 2] = starts;
        let starts = starts.map(|(x, z)| (x as f32, z as f32));
        self.fields.starts.insert(zone, starts);
        let homes = homes(world, zone);
        self.fields.packs.insert(zone, packs(&homes));
        self.fields.homes.insert(zone, homes);
        true
    }

    /// Whether a bot out in Ronark Land may go on to Bifrost: calm and with
    /// potions.
    fn may_go_on(&self, config: &Config, slot: usize) -> bool {
        let b = &self.brains[slot];
        b.hp > 0
            && b.plan == Plan::War
            && b.trip()
                .is_some_and(|t| t.zone == 71 && t.boss.is_none() && t.deaths < MAX_DEATHS)
            && !b.on_enemy()
            && !matches!(b.state, State::Dead { .. } | State::Away)
            && !b.unsupplied(config)
    }

    /// The day's parties for Bifrost, each with a priest, the strongest
    /// together; those out in Ronark Land, where its gate is, come too. A
    /// nation goes with as many as it has. `left`: how long it stays open.
    fn enter_bifrost(
        &mut self,
        world: &World,
        config: &Config,
        lobby: &Lobby,
        f: &'static Field,
        now: u64,
        left: u64,
    ) -> bool {
        if !config.terrain.has_zone(f.zone) || config.economy().is_none() {
            return false;
        }
        let gates = lobby.social.lock().unwrap().events.gates.clone();
        if shut(&gates, f.zone) || !self.know_field(world, lobby, f.zone) {
            return false;
        }
        let turns = temple::turns(lobby, "bifrost");
        let lot = self.rng.next();
        let mut groups = Vec::new();
        let mut sides = [0usize; 2];
        for nation in [1u8, 2] {
            let mut list: Vec<usize> = (0..self.brains.len())
                .filter(|&i| self.brains[i].nation == nation)
                .filter(|&i| {
                    let least = if self.brains[i].job == 4 {
                        CAVE_PRIEST
                    } else {
                        f.level[0]
                    };
                    let level = [least, f.level[1]];
                    self.may_roam(config, i, f.ahead, level, now)
                        || self.brains[i].level >= least && self.may_go_on(config, i)
                })
                .collect();
            // (Among those of about the same level who was there least often.)
            list.sort_by_key(|&i| {
                let b = &self.brains[i];
                let turn = temple::turn_key(&turns, &b.name, lot);
                (std::cmp::Reverse(b.level / 5), turn)
            });
            let (mut priests, mut fighters): (Vec<usize>, Vec<usize>) =
                list.into_iter().partition(|&i| self.brains[i].job == 4);
            let seats = [f.most.div_ceil(PARTY), f.most - f.most.div_ceil(PARTY)];
            for (side, seats) in [&mut priests, &mut fighters].into_iter().zip(seats) {
                // Who goes is shared out; then the strongest go together.
                self.share_places(side);
                side.truncate(seats);
                side.sort_by_key(|&i| std::cmp::Reverse(self.brains[i].level));
            }
            for (priest, others) in priests.into_iter().zip(fighters.chunks(PARTY - 1)) {
                let side = &mut sides[usize::from(nation == 2)];
                let mut members = vec![priest];
                members.extend(others.iter().take(f.most.saturating_sub(*side + 1)));
                if members.len() < CAVE_PARTY {
                    break;
                }
                *side += members.len();
                for &i in &members {
                    self.brains[i].shop_in_town(config, lobby, false, now);
                }
                groups.push(self.send_group(config, f, nation, true, &members, now));
            }
        }
        if groups.is_empty() {
            return false;
        }
        tracing::info!(
            karus = sides[0],
            elmorad = sides[1],
            parties = groups.len(),
            minutes = left / 60_000,
            "natural bots enter Bifrost"
        );
        let names: Vec<&str> = groups
            .iter()
            .flat_map(|g: &Group| &g.members)
            .map(|m| m.1.as_str())
            .collect();
        temple::note_turns(lobby, "bifrost", &names);
        for g in &mut groups {
            g.until = now + left;
        }
        self.start_outing(lobby, f, groups, true, [false; 2]);
        true
    }

    fn start_outing(
        &mut self,
        lobby: &Lobby,
        f: &'static Field,
        groups: Vec<Group>,
        breaks: bool,
        rallies: [bool; 2],
    ) {
        self.war.busy = true;
        if let Some(o) = self.fields.outings.iter_mut().find(|o| o.zone == f.zone) {
            // Among those who are there already.
            o.groups.extend(groups);
            if breaks {
                (o.breaks, o.rallies, o.alone) = (true, rallies, [None; 2]);
            }
        } else {
            self.fields.outings.push(Outing {
                zone: f.zone,
                breaks,
                groups,
                hot: (f.middle[0], 0),
                rallies,
                alone: [None; 2],
            });
        }
        let mut hub = lobby.social.lock().unwrap();
        for b in &self.brains {
            if b.trip().is_some_and(|t| t.zone == f.zone) {
                hub.place_hunter(b.id, b.pos(), true);
            }
        }
    }

    /// The parties and the loners of a side; `true`: the party hunts monsters.
    fn split(&mut self, side: &[usize]) -> Vec<(bool, Vec<usize>)> {
        let (priests, mut others): (Vec<usize>, Vec<usize>) =
            side.iter().partition(|&&i| self.brains[i].job == 4);
        // Rogues go alone sooner than the rest, up to a fifth of them.
        others.sort_by_key(|&i| (self.brains[i].job == 2, i));
        let mut out = Vec::new();
        let alone = if priests.is_empty() {
            // Half of them keep together without one.
            if others.len() < 4 {
                others.len()
            } else {
                others.len() / 2
            }
        } else {
            let seats = priests.len() * (PARTY - 1);
            (others.len() / 5).max(others.len().saturating_sub(seats))
        };
        for i in others.split_off(others.len() - alone) {
            out.push((false, vec![i]));
        }
        // Every party gets its share of each class.
        others.sort_by_key(|&i| (self.brains[i].job, i));
        let mut parties: Vec<Vec<usize>> = priests.into_iter().map(|p| vec![p]).collect();
        if parties.is_empty() && !others.is_empty() {
            parties.push(Vec::new());
        }
        let healed = parties.iter().any(|p| !p.is_empty());
        let count = parties.len();
        for (n, i) in others.into_iter().enumerate() {
            parties[n % count].push(i);
        }
        // (At most every second party of a side hunts monsters.)
        let most = (count / 2).max(1);
        let mut camps = 0;
        for p in parties {
            let camp = healed && camps < most && p.len() >= 5 && self.rng.range(1, 100) <= 35;
            camps += usize::from(camp);
            out.push((camp, p));
        }
        out
    }

    fn send_group(
        &mut self,
        config: &Config,
        f: &Field,
        nation: u8,
        camp: bool,
        members: &[usize],
        now: u64,
    ) -> Group {
        let starts = self.fields.starts[&f.zone];
        let own = starts[usize::from(nation == 2)];
        let enemy = starts[usize::from(nation == 1)];
        // (They come one group after the other, the more of them the longer.)
        let late = self
            .rng
            .range(1_000, if f.most > 100 { 100_000 } else { 45_000 });
        let level = {
            let sum: usize = members
                .iter()
                .map(|&i| usize::from(self.brains[i].level))
                .sum();
            // (A priest of Bifrost may be below the level of the others.)
            let least = if f.zone == bifrost::ZONE {
                usize::from(f.level[0])
            } else {
                0
            };
            (sum / members.len()).max(least)
        };
        let margin = if members.len() >= 5 {
            ABOVE + 3
        } else {
            ABOVE / 2
        };
        // (Bifrost has one road, past all of them.)
        let cave = f.zone == bifrost::ZONE;
        let danger: Arc<[At]> = self.fields.homes[&f.zone]
            .iter()
            .filter(|_| !cave)
            // (A boss is a danger only while it lives, see `lead_groups`: the
            // homes of all of them fill the middle of Ronark Land.)
            .filter(|h| h.1 != u8::MAX && usize::from(h.1) > level + usize::from(margin))
            .map(|h| h.0)
            .collect();
        for &slot in members {
            self.leave_party(slot, now, false);
            self.set_plan(slot, Plan::War, now);
            let b = &mut self.brains[slot];
            b.back = None;
            b.after = None;
            b.avoid = None;
            b.supplies.pickup = None;
            let start = config
                .terrain
                .spot_near(f.zone, own, 9.0, own, &mut b.rng)
                .unwrap_or(own);
            // (From one zone on to the next it keeps the place it came from.)
            let home = b.war.as_ref().map_or((b.zone, b.x, b.z), |w| w.home);
            let trip = Trip {
                zone: f.zone,
                goal: own,
                camp,
                level: level as u8,
                holds: false,
                back: None,
                waits: false,
                fallen: 0,
                lead: None,
                rank: 0,
                hold: true,
                press_until: 0,
                angry_until: 0,
                boss: None,
                deaths: 0,
                enemy,
                lost: false,
                danger: Arc::new([]),
                bosses: Arc::new([]),
                flees: false,
                noticed: [0; 2],
            };
            b.war = Some(Warrior::new(
                key(f.zone),
                (metres(start.0), metres(start.1)),
                home,
                Some(trip),
            ));
            b.left_claims = true;
            b.drop_swift();
            b.war_respawn(config, now);
            if let Some(w) = b.war.as_mut() {
                w.gather_until = now + late + BUFFED_MS;
            }
            b.supplies.next_buff = now + b.rng.range(1_500, 5_000);
            let wait = late + b.rng.range(0, 2_500);
            b.pause_for(now, wait);
        }
        self.seat_side(members, now);
        Group {
            nation,
            camp,
            grinds: false,
            strays: false,
            open: false,
            until: u64::MAX,
            level: if cave && members.len() < PARTY {
                f.level[0]
            } else {
                level as u8
            },
            fallen: (0, now),
            party: self.brains[members[0]].party,
            members: members
                .iter()
                .map(|&i| (i, self.brains[i].name.clone()))
                .collect(),
            lead: None,
            goal: own,
            via: None,
            goal_since: now,
            reached: Some(now),
            stay: late,
            refused: 0,
            danger,
            regroups: false,
            behind_since: None,
            stands: (own, now),
            press_until: 0,
            prey_at: now,
            rally: None,
            tracks: false,
            through: false,
            aid_next: 0,
            aids: false,
            close_since: None,
            flees_until: 0,
            nerve_until: 0,
            stroll: 0,
        }
    }

    /// Those who came to fight leave when the other nation has nobody there
    /// any more, bot or player; a party that hunts monsters stays, and so do
    /// those who came by themselves.
    fn look_for_foes(&self, lobby: &Lobby, o: &mut Outing, now: u64) {
        let mut there = [false; 2];
        for g in &o.groups {
            there[usize::from(g.nation == 2)] |= !g.members.is_empty();
        }
        for p in lobby.social.lock().unwrap().players.values() {
            let s = &p.s;
            if s.entered && s.position.zone == o.zone && !s.is_admin {
                there[usize::from(s.character.nation() == 2)] = true;
            }
        }
        for side in [0, 1] {
            if there[1 - side] {
                o.alone[side] = None;
                continue;
            }
            let since = *o.alone[side].get_or_insert(now);
            if now >= since + ALONE_MS {
                for g in &mut o.groups {
                    g.through |= usize::from(g.nation == 2) == side && !g.camp && !g.strays;
                }
            }
        }
    }

    /// Sends home who is through: the time is up, it died too often, has no
    /// potions left, or the zone closed.
    /// `war_calls`: the Border Defence War signs up, and those at the level cap
    /// go home for it.
    fn go_home(
        &mut self,
        config: &Config,
        lobby: &Lobby,
        o: &mut Outing,
        shut: bool,
        war_calls: bool,
        now: u64,
    ) {
        // (In Bifrost who dies comes back, as often as it takes.)
        let most = if o.zone == bifrost::ZONE {
            u8::MAX
        } else {
            MAX_DEATHS
        };
        let (mut leaving, mut breaks) = (Vec::new(), Vec::new());
        if o.zone == bifrost::ZONE && !shut {
            let open = |g: &&Group| now + CAVE_SHOP_MS < g.until;
            for (slot, _) in o.groups.iter().filter(open).flat_map(|g| &g.members) {
                let b = &self.brains[*slot];
                let there = b.trip().is_some_and(|t| t.zone == o.zone);
                let busy = matches!(b.state, State::Fight { .. } | State::Dead { .. });
                if there && !busy && b.hp > 0 && b.unsupplied(config) {
                    self.shop_from_bifrost(config, lobby, *slot, now);
                }
            }
        }
        for g in &mut o.groups {
            let brains = &self.brains;
            // (Nor does it stay without a pack to hunt.)
            g.through |= g.grinds && (g.members.len() < GRIND_FEWEST || !g.camp);
            // (Neither these nor those who came by themselves are in their break.)
            let (until, strays) = (g.until, g.strays);
            let grinds = g.grinds || strays;
            g.members.retain(|(slot, name)| {
                let b = &brains[*slot];
                let Some(trip) = b
                    .trip()
                    .filter(|t| t.zone == o.zone && b.name == *name && b.plan == Plan::War)
                else {
                    return false;
                };
                let busy = matches!(b.state, State::Fight { .. } | State::Dead { .. });
                let over = shut
                    || now >= until + 60_000
                    // (Its break; the others of its party stay.)
                    || !busy && strays && now >= b.session_end
                    || !busy && g.through
                    || !busy && war_calls && b.veteran() && o.zone != bifrost::ZONE
                    || !busy && (now >= until || trip.deaths >= most || b.unsupplied(config));
                if over {
                    leaving.push(*slot);
                    // (Those at the cap hunt on and go again later.)
                    if !grinds && !b.veteran() {
                        breaks.push(*slot);
                    }
                }
                !over
            });
        }
        o.groups.retain(|g| !g.members.is_empty());
        if leaving.is_empty() {
            return;
        }
        for &slot in &breaks {
            // The break it was due: its session ends here.
            let b = &mut self.brains[slot];
            b.session_end = b.session_end.min(now);
        }
        self.send_home(config, lobby, &leaving, now);
    }

    /// Ends the trip of these bots: out of their parties, back to their spots.
    pub(super) fn send_home(
        &mut self,
        config: &Config,
        lobby: &Lobby,
        leaving: &[usize],
        now: u64,
    ) {
        for &slot in leaving {
            self.leave_party(slot, now, false);
            self.brains[slot].back = None;
        }
        self.end_war(config, leaving, now);
        let empty: Vec<u32> = self
            .war
            .parties
            .iter()
            .copied()
            .filter(|p| self.parties.get(p).is_some_and(|p| p.members.is_empty()))
            .collect();
        for p in empty {
            self.parties.remove(&p);
            self.war.parties.remove(&p);
        }
        self.show_home(&mut lobby.social.lock().unwrap(), leaving);
    }

    /// Out of potions or arrows in Bifrost: to town for more, by its own Noah,
    /// and in again by the entrance. (Who cannot pay goes home.)
    fn shop_from_bifrost(&mut self, config: &Config, lobby: &Lobby, slot: usize, now: u64) {
        let b = &mut self.brains[slot];
        b.shop_in_town(config, lobby, false, now);
        if b.unsupplied(config) {
            return;
        }
        b.war_respawn(config, now);
        b.left_claims = true;
        b.pause_for(now, CAVE_SHOP_MS);
        if let Some(w) = b.war.as_mut() {
            w.gather_until = now + CAVE_SHOP_MS;
        }
    }

    /// Decides for every group who leads, where it goes and whom it fights.
    fn lead_groups(&mut self, world: &World, config: &Config, o: &mut Outing, now: u64) {
        let f = field(o.zone);
        // The fewer they are, the more they keep to one place.
        let out: usize = o.groups.iter().map(|g| g.members.len()).sum();
        let often = match out {
            0..=20 => 60,
            21..=60 => 30,
            _ => 8,
        };
        let hot = (o.hot.0, often);
        let starts = self.fields.starts[&o.zone];
        let cave_zone = o.zone == bifrost::ZONE;
        let monsters = world.hunt_view(&[o.zone]);
        // (The rare ones, and those that return late.)
        let bosses: Vec<MobView> = world
            .boss_view(&[o.zone])
            .into_iter()
            .chain(
                monsters
                    .iter()
                    .filter(|m| m.respawn_seconds >= BOSS_SECONDS)
                    .cloned(),
            )
            .collect();
        self.rally(config, o, &bosses, starts, now);
        // Everybody who stands there, players too, by nation.
        let standing = self.war.standing.get(&key(o.zone));
        let standing = standing.cloned().unwrap_or_default();
        // Which of the parties sent for its boss each group is.
        let turn: Vec<usize> = (0..o.groups.len())
            .map(|n| {
                let g = &o.groups[n];
                let same = |h: &&Group| {
                    h.nation == g.nation && h.rally.map(|r| r.0) == g.rally.map(|r| r.0)
                };
                o.groups[..n].iter().filter(same).count()
            })
            .collect();
        let hunts: Vec<bool> = o.groups.iter().map(|g| g.camp).collect();
        // (Where a boss is fought the enemy is met.)
        let calm: Vec<MobView> = bosses
            .iter()
            .filter(|b| !self.boss_fought(o, b.id, 1) && !self.boss_fought(o, b.id, 2))
            .cloned()
            .collect();
        let calm_at: Arc<[At]> = calm.iter().filter(|_| !cave_zone).map(place).collect();
        let camps: Vec<(u8, At)> = o
            .groups
            .iter()
            .filter(|g| g.camp)
            .map(|g| (g.nation, g.goal))
            .collect();
        // Where the groups of both nations are, and how many of each stand.
        let about: Vec<(u8, At, usize)> = o
            .groups
            .iter()
            .filter_map(|g| {
                let up: Vec<&Brain> = g
                    .members
                    .iter()
                    .map(|m| &self.brains[m.0])
                    .filter(|b| b.hp > 0)
                    .collect();
                up.iter()
                    .min_by_key(|b| b.trip().is_some_and(|t| t.lead.is_some()))
                    .map(|b| (g.nation, b.at(), up.len()))
            })
            .collect();
        let cave = o.zone == bifrost::ZONE;
        // Bifrost: whether the beaten parties of a nation are strong enough
        // together to go back in. (All of them go at the same moment.)
        let strong = [1u8, 2].map(|nation| {
            let front = f.fronts[usize::from(nation == 2)][0];
            let count = |own: bool, at: At, reach: f32| -> usize {
                about
                    .iter()
                    .filter(|a| (a.0 == nation) == own && apart(a.1, at) <= reach)
                    .map(|a| a.2)
                    .sum()
            };
            let gate = bifrost::SLOTS[0].at;
            let here = count(true, front, CAVE_WAVE_M);
            here >= count(false, gate, CAVE_WAVE_M)
                || here * 5 >= count(true, front, CAVE_GATE_M) * 4
        });
        let attacks: HashSet<u16> = bosses
            .iter()
            .filter(|boss| {
                let there = |nation: u8| {
                    o.groups
                        .iter()
                        .filter(|g| g.nation == nation)
                        .filter(|g| g.rally.is_some_and(|r| r.0 == boss.id))
                        .filter(|g| {
                            let near = |i: usize| {
                                let b = &self.brains[i];
                                b.hp > 0 && apart(b.at(), place(boss)) <= BOSS_M
                            };
                            g.members.iter().filter(|m| near(m.0)).count() * 2 > g.members.len()
                        })
                        .count()
                };
                // Together or not at all; once begun they go on.
                let begun = self
                    .brains
                    .iter()
                    .any(|b| b.hp > 0 && b.trip().is_some_and(|t| t.boss == Some(boss.id)));
                begun || there(1) >= 2 || there(2) >= 2
            })
            .map(|b| b.id)
            .collect();
        // Where each group is and goes to: its own nation's others keep off.
        let mut taken: Vec<(u8, [At; 3])> = o
            .groups
            .iter()
            .map(|g| {
                let at = g.lead.map_or(g.goal, |l| self.brains[l].at());
                (g.nation, [at, g.goal, g.via.unwrap_or(g.goal)])
            })
            .collect();
        // Who calls for help, and how many go there.
        let mut calls: Vec<(usize, u8, At, usize)> =
            o.groups
                .iter()
                .enumerate()
                .filter(|_| !cave)
                .filter_map(|(n, g)| {
                    let one = g.members.iter().map(|m| &self.brains[m.0]).find(|b| {
                        b.hp > 0 && b.war.as_ref().is_some_and(|w| w.instinct.calls(now))
                    })?;
                    Some((n, g.nation, one.at(), 0))
                })
                .collect();
        for (n, g) in o.groups.iter_mut().enumerate() {
            let own = starts[usize::from(g.nation == 2)];
            let enemy = starts[usize::from(g.nation == 1)];
            let up: Vec<usize> = g
                .members
                .iter()
                .map(|m| m.0)
                .filter(|&i| self.brains[i].hp > 0)
                .collect();
            // (A priest keeps to the fighters, who follow their leader: with it as
            // the leader nobody would move.)
            let priest = |i: usize| self.brains[i].job == 4;
            let fighters = up.iter().any(|&i| !priest(i));
            if g.lead
                .is_none_or(|l| !up.contains(&l) || priest(l) && fighters)
            {
                // One where most of them are, a warrior before the others.
                g.lead = up.iter().copied().min_by_key(|&i| {
                    let b = &self.brains[i];
                    let around = up
                        .iter()
                        .filter(|&&j| apart(self.brains[j].at(), b.at()) <= BESIDE_M)
                        .count();
                    (b.job == 4, usize::MAX - around, b.job, i)
                });
            }
            let Some(lead) = g.lead else {
                continue;
            };
            let at = self.brains[lead].at();
            let off: Vec<f32> = up.iter().map(|&i| apart(self.brains[i].at(), at)).collect();
            let near = off.iter().filter(|&&o| o <= BESIDE_M).count();
            // Hit by a boss they were not sent against: away from it.
            let chased = up.iter().any(|&i| {
                self.brains[i]
                    .hurt_by
                    .is_some_and(|by| bosses.iter().any(|b| b.id == by))
            }) && g.rally.is_none();
            let level = if cave {
                g.level
            } else {
                self.brains[lead].level
            };
            let alive =
                |m: &&MobView| fits(o.zone, level, m) && apart(place(m), g.goal) <= PACK_M + 12.0;
            if !g.camp || g.reached.is_none() || monsters.iter().any(|m| alive(&m)) {
                g.prey_at = now;
            }
            let fallen: usize = g
                .members
                .iter()
                .filter_map(|m| self.brains[m.0].trip())
                .map(|t| usize::from(t.fallen))
                .sum();
            // Many deaths by the monsters while it is there: too hard for it.
            if g.reached.is_none() || now >= g.fallen.1 + CAVE_HARD_MS {
                g.fallen = (fallen, now);
            }
            let slot = cave.then(|| bifrost::nearest(g.goal));
            let beyond = slot.filter(|p| {
                p.level > f.level[0]
                    && g.level >= p.level
                    && !g.regroups
                    && (fallen >= g.fallen.0 + g.members.len() || g.members.len() < CAVE_FULL)
            });
            if let Some(p) = beyond {
                g.level = p.level - 1;
                tracing::info!(
                    nation = g.nation,
                    level = p.level,
                    x = p.at.0,
                    z = p.at.1,
                    "a place in Bifrost is too hard for a party"
                );
            }
            // (A place on the way that is not reached is left out.)
            let lost = self.brains[lead].trip().is_some_and(|t| t.lost) && g.via.take().is_none();
            if g.via.is_some_and(|v| {
                apart(at, v) <= 20.0
                    || apart(at, g.goal) <= SIGHT_M
                    || now >= g.goal_since + 180_000
            }) {
                g.via = None;
            }
            let others: Vec<[At; 3]> = taken
                .iter()
                .enumerate()
                .filter(|&(i, t)| i != n && t.0 == g.nation && !cave)
                .map(|(_, t)| t.1)
                .collect();
            let crowd = |p: At| crowd_at(&others, p);
            let danger = g.danger.clone();
            let beaten = g.members.len() >= 4 && near * 2 < g.members.len();
            let there = apart(at, g.goal) <= 14.0;
            let bowl = |p: At| f.bowl.iter().any(|&b| apart(b, p) <= MIDDLE_M);
            // Too many enemies before it, or at a place it might go to.
            let side = usize::from(g.nation == 2);
            let (mates, foes) = (&standing[side], &standing[1 - side]);
            let too_many = |p: At| {
                !cave
                    && outmatched(
                        count_near(foes, p, WARY_M),
                        count_near(mates, p, WARY_M)
                            + if apart(at, p) > WARY_M { up.len() } else { 0 },
                    )
            };
            let faced = count_near(foes, at, WARY_M);
            let beside = count_near(mates, at, BESIDE_M).max(near);
            let fleeing = now < g.flees_until && faced > 0;
            if !fleeing {
                g.flees_until = g.flees_until.min(now);
            }
            let falls_back = !cave
                && !fleeing
                && now >= g.nerve_until
                && outmatched(faced, beside)
                && apart(at, own) > CAVE_START_M;
            if there && g.reached.is_none() {
                g.refused = 0;
                g.reached = Some(now);
                g.stay = match (g.regroups, g.camp) {
                    (true, _) if cave => CAVE_WAVE_MS,
                    (true, _) => 45_000,
                    // (Friends helped, it goes on; it does not settle there.)
                    _ if g.aids => self.rng.range(5, 15) * 1_000,
                    _ if g.grinds => self.rng.range(GRIND_STAY[0], GRIND_STAY[1]) * 60_000,
                    // (Elsewhere than in Bifrost they try another pack then.)
                    (_, true) if !cave => self.rng.range(5, 10) * 60_000,
                    (_, true) => u64::MAX / 2,
                    _ if g.tracks => self.rng.range(3, 8) * 1_000,
                    _ if bowl(g.goal) => self.rng.range(60, 180) * 1_000,
                    _ => self.rng.range(12, 50) * 1_000,
                };
            }
            let stayed = g.reached.is_some_and(|r| now >= r + g.stay)
                || g.regroups
                    && there
                    && near * 4 >= g.members.len() * 3
                    && (!cave || strong[usize::from(g.nation == 2)]);
            // The nearest enemies it could fight: not those at their town, nor
            // far more than they are.
            let foe = about
                .iter()
                .filter(|a| a.0 != g.nation && !too_many(a.1))
                .filter(|a| out <= 20 || apart(a.1, at) <= TRACK_M)
                .filter(|a| apart(a.1, enemy) > KEEP_OUT_M + 35.0)
                .map(|a| (a.1, crowd(a.1)))
                // (Whom it is already near it fights, others there or not.)
                .filter(|a| a.1 < CROWD_MOST || apart(a.0, at) <= CROWD_M)
                .map(|a| (apart(a.0, at) + CROWD_COST_M * a.1 as f32, a.0))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|a| a.1);
            // They went elsewhere meanwhile.
            let moved = g.tracks
                && !g.camp
                && !g.regroups
                && g.rally.is_none()
                && now >= g.goal_since + TRACK_MS
                && foe.is_none_or(|p| apart(p, g.goal) > SIGHT_M);
            let patience = if cave { CAVE_WAY_MS } else { 6 * 60_000 };
            let given_up = g.reached.is_none() && now >= g.goal_since + patience;
            let bare = g.camp && now >= g.prey_at + if cave { CAVE_BARE_MS } else { 60_000 };
            let boss = g.rally.and_then(|r| bosses.iter().find(|b| b.id == r.0));
            // Friends in need that are near, unless it has its own fight.
            let busy = g.regroups
                || g.rally.is_some()
                || up.len() < 3
                || up.iter().any(|&i| self.brains[i].on_enemy());
            let aid = calls
                .iter_mut()
                .filter(|_| !busy && now >= g.aid_next)
                .filter(|c| c.0 != n && c.1 == g.nation && c.3 < AID_MOST)
                .filter(|c| (SIGHT_M..=AID_M).contains(&apart(c.2, at)))
                .filter(|c| !too_many(c.2))
                .min_by(|a, b| apart(a.2, at).total_cmp(&apart(b.2, at)))
                .map(|c| {
                    c.3 += 1;
                    c.2
                });
            // Beside another party of its nation with the same aim: one of the two
            // goes elsewhere, a party at its monsters only for another such.
            let mut mates_by = 0;
            let mut same_aim = false;
            for (t, &hunts) in taken[..n].iter().zip(&hunts) {
                if t.0 == g.nation && (!g.camp || hunts) && apart(t.1[0], at) <= PART_M {
                    mates_by += 1;
                    same_aim |= apart(t.1[1], g.goal) <= CROWD_M * 1.5 || g.reached.is_some();
                }
            }
            let beside_other = (same_aim || mates_by >= 2)
                && !cave
                && !g.aids
                && !g.regroups
                && g.rally.is_none()
                && apart(at, own) > PART_M * 2.0
                && !up.iter().any(|&i| self.brains[i].on_enemy());
            if !beside_other {
                g.close_since = None;
            }
            let parts = beside_other && now >= *g.close_since.get_or_insert(now) + PART_MS;
            if parts {
                g.close_since = Some(now);
            }
            let next = if falls_back {
                g.flees_until = now + FALL_BACK_MS;
                g.nerve_until = g.flees_until + NERVE_MS;
                g.rally = None;
                (g.tracks, g.aids) = (false, false);
                if let Some(w) = self.brains[lead].war.as_mut() {
                    w.instinct.call(now);
                }
                #[cfg(test)]
                {
                    self.fields.instinct[2] += 1;
                }
                fall_back(
                    &config.terrain,
                    o.zone,
                    at,
                    [own, enemy],
                    foes,
                    &others,
                    &danger,
                )
            } else if fleeing {
                None
            } else if beaten && !g.regroups && g.rally.is_none() && g.goal_since < now {
                g.regroups = true;
                let front = f.fronts[usize::from(g.nation == 2)];
                let first = self.rng.range(0, front.len() as u64 - 1) as usize;
                // (Not where others gather already.)
                let to = (0..front.len())
                    .map(|k| front[(first + k) % front.len()])
                    .min_by_key(|&p| if cave { 0 } else { crowd(p) })
                    .unwrap_or(own);
                let spread = if cave { 15.0 } else { 35.0 };
                config
                    .terrain
                    .spot_near(o.zone, to, spread, own, &mut self.rng)
            } else if let Some(p) = aid {
                g.aid_next = now + AID_REST_MS;
                let to = config
                    .terrain
                    .spot_near(o.zone, p, 8.0, own, &mut self.rng)
                    .filter(|&p| apart(p, enemy) > KEEP_OUT_M + 10.0);
                g.aids = to.is_some();
                #[cfg(test)]
                {
                    self.fields.instinct[0] += usize::from(to.is_some());
                }
                to
            } else if let Some(boss) = boss {
                // Short of it, all of them on their own town's side.
                let b = place(boss);
                // (Each party from another side of it.)
                let k = 34.0 / apart(b, own).max(34.0);
                let (sin, cos) = [0.0f32, 0.9, -0.9][turn[n] % 3].sin_cos();
                let (dx, dz) = ((own.0 - b.0) * k, (own.1 - b.1) * k);
                let short = (b.0 + dx * cos - dz * sin, b.1 + dx * sin + dz * cos);
                (apart(short, g.goal) > 25.0 || lost)
                    .then(|| {
                        config
                            .terrain
                            .spot_near(o.zone, short, 14.0, own, &mut self.rng)
                    })
                    .flatten()
            } else if stayed
                || given_up
                || lost
                || bare
                || chased
                || moved
                || parts
                || beyond.is_some()
            {
                g.aids = false;
                g.refused = if lost { g.refused.saturating_add(1) } else { 0 };
                // Beaten and gathered again they go back for those who did it.
                let revenge = (std::mem::take(&mut g.regroups)
                    && !cave
                    && !lost
                    && self.rng.range(1, 100) <= REVENGE_PERCENT)
                    .then(|| self.killer_of(&up, o.zone, now))
                    .flatten()
                    .and_then(|p| self.near_foe(config, f.zone, p, own, enemy, &calm, &danger))
                    .filter(|&p| !too_many(p));
                #[cfg(test)]
                {
                    self.fields.instinct[1] += usize::from(revenge.is_some());
                }
                let level = {
                    let sum: usize = up.iter().map(|&i| usize::from(self.brains[i].level)).sum();
                    (sum / up.len()) as u8
                };
                let pack = if cave {
                    Some(self.pick_slot(config, g, own, &camps))
                } else {
                    g.camp
                        .then(|| {
                            let take = if g.grinds {
                                GRIND_TAKE_PERCENT
                            } else {
                                TAKE_PERCENT
                            };
                            self.pick_pack(o.zone, level, own, enemy, &camps, g.nation, &calm, take)
                        })
                        .flatten()
                };
                // (No pack for them: they look for enemies.)
                g.camp &= pack.is_some();
                g.tracks = revenge.is_some();
                // (The middle is never left empty for long, owner rule.)
                let heart = others.iter().filter(|t| bowl(t[0]) || bowl(t[1])).count();
                let bare_heart = !f.bowl.is_empty() && heart < MIDDLE_LEAST;
                let percent = TRACK_PERCENT / if bare_heart { 2 } else { 1 };
                revenge.or(pack.map(|p| p.0)).or_else(|| {
                    // (After a way that was refused another place is tried.)
                    let track = !lost && !parts && (moved || self.rng.range(1, 100) <= percent);
                    let found = foe
                        .filter(|_| track)
                        .and_then(|p| self.near_foe(config, f.zone, p, own, enemy, &calm, &danger));
                    g.tracks = found.is_some();
                    found.or_else(|| {
                        self.pick_goal(
                            config, f, g.nation, &camps, &bosses, starts, hot, &danger, &others,
                            bare_heart,
                        )
                        .filter(|&p| !too_many(p))
                    })
                })
            } else {
                None
            };
            if next.is_none()
                && there
                && !g.camp
                && !g.regroups
                && !cave
                && g.rally.is_none()
                && now >= g.stroll
            {
                // (Nobody stands like a post where he waits for enemies.)
                g.stroll = now + self.rng.range(9_000, 24_000);
                let near = config
                    .terrain
                    .spot_near(o.zone, g.goal, 20.0, own, &mut self.rng);
                if let Some(p) = near.filter(|&p| {
                    apart(p, enemy) > KEEP_OUT_M + 10.0
                        && calm.iter().all(|b| apart(place(b), p) > BOSS_OFF_M)
                        && danger.iter().all(|&d| apart(d, p) > DANGER_M)
                }) {
                    g.goal = p;
                }
            }
            if let Some(to) = next {
                g.goal = to;
                g.via = if cave || boss.is_some() || now < g.flees_until {
                    None
                } else {
                    self.pick_way(
                        config,
                        o.zone,
                        at,
                        to,
                        [own, enemy],
                        &others,
                        &danger,
                        &calm_at,
                    )
                };
                taken[n].1 = [at, to, g.via.unwrap_or(to)];
                g.goal_since = now;
                g.reached = None;
                g.prey_at = now;
            }
            let hurt: Vec<(usize, u64)> = up
                .iter()
                .filter_map(|&i| Some((i, self.brains[i].trip()?.angry_until)))
                .filter(|h| h.1 > now)
                .collect();
            let behind = off.iter().any(|o| (BEHIND_M[0]..BEHIND_M[1]).contains(o));
            if !behind {
                g.behind_since = None;
            } else if g.behind_since.is_none() {
                g.behind_since = Some(now);
            }
            if apart(at, g.stands.0) > 20.0
                || g.camp && !cave
                || g.reached.is_some()
                || boss.is_some()
            {
                g.stands = (at, now);
            } else if now >= g.stands.1 + STAND_MS {
                g.stands.1 = now;
                g.press_until = now + PRESS_MS;
            }
            // (A wait that was in vain does not start over at once.)
            let hold = g.behind_since.is_some_and(|t| now < t + HOLD_MS);
            let boss = boss.map(|b| b.id).filter(|b| attacks.contains(b));
            #[cfg(test)]
            {
                self.fields.seen[3] += usize::from(boss.is_some());
            }
            // Bifrost: who is back at the entrance goes on with others, or is
            // called by a mage of the party (`field_summons`).
            // Elsewhere they wait a moment for each other at their town.
            let back: Vec<usize> = up
                .iter()
                .copied()
                .filter(|&i| apart(self.brains[i].at(), own) <= CAVE_START_M)
                .filter(|_| apart(at, own) > CAVE_START_M * 3.0)
                .collect();
            let caller = up
                .iter()
                .any(|&i| self.brains[i].job == 3 && apart(self.brains[i].at(), at) <= BESIDE_M);
            let company = back.len() >= CAVE_TOGETHER && !caller;
            for (rank, (slot, _)) in g.members.iter().enumerate() {
                let here = self.brains[*slot].at();
                let returned = back.contains(slot);
                let angry = hurt
                    .iter()
                    .filter(|(i, _)| apart(self.brains[*i].at(), here) <= BESIDE_M * 2.0)
                    .map(|h| h.1)
                    .max();
                let id = self.brains[lead].id;
                let b = &mut self.brains[*slot];
                if chased {
                    b.hurt_by = None;
                }
                if let Some(t) = b.war.as_mut().and_then(|w| w.trip.as_mut()) {
                    t.goal = g.via.unwrap_or(g.goal);
                    t.rank = rank;
                    t.camp = g.camp;
                    t.level = g.level;
                    t.holds = cave
                        && !g.regroups
                        && (g.reached.is_some() || apart(here, g.goal) <= CAVE_WAVE_M);
                    // (0: it goes, though the others are off before it.)
                    let since = if company { 0 } else { t.back.unwrap_or(now) };
                    t.back = returned.then_some(since);
                    let most = if cave { CAVE_BACK_MS } else { BACK_MS };
                    t.waits = t.back.is_some_and(|b| now < b + most);
                    t.flees = now < g.flees_until && !returned;
                    t.lead = (*slot != lead).then_some((id, at));
                    t.hold = hold && now >= g.press_until;
                    t.press_until = g.press_until;
                    t.boss = boss;
                    t.lost = false;
                    t.bosses = if g.refused < 6 {
                        calm_at.clone()
                    } else {
                        Arc::new([])
                    };
                    // (Rather a dangerous way than none at all.)
                    t.danger = if g.refused < 6 {
                        danger.clone()
                    } else {
                        Arc::new([])
                    };
                    t.angry_until = t.angry_until.max(angry.unwrap_or(0));
                }
            }
        }
    }

    /// Bifrost: the place for a party, of those its level allows the one with
    /// the fewest parties of its own nation, mostly the hardest of these. Enemies
    /// there keep nobody away (owner rule): the place is fought for.
    fn pick_slot(&mut self, config: &Config, g: &Group, own: At, camps: &[(u8, At)]) -> Pack {
        let mut fit: Vec<(usize, &bifrost::Slot)> = bifrost::SLOTS
            .iter()
            .filter(|s| s.level <= g.level)
            .map(|s| {
                let near = |at: At| apart(at, s.at) <= PLACE_M;
                let mates = camps
                    .iter()
                    .filter(|c| c.0 == g.nation && near(c.1))
                    .count();
                // (Its own goal is among the camps; one it leaves comes last.)
                (mates, s)
            })
            .collect();
        let least = fit.iter().map(|f| f.0).min().unwrap_or(0);
        fit.retain(|f| f.0 == least);
        fit.sort_by_key(|f| std::cmp::Reverse(f.1.level));
        let pick = if self.rng.range(1, 100) <= 70 {
            0
        } else {
            self.rng.range(0, fit.len().max(1) as u64 - 1) as usize
        };
        let slot = fit.get(pick).map_or(&bifrost::SLOTS[0], |f| f.1);
        let spot = config
            .terrain
            .spot_near(bifrost::ZONE, slot.at, 12.0, own, &mut self.rng);
        (spot.unwrap_or(slot.at), slot.level)
    }

    /// Where the one is who killed most of these bots, as far as they know: a
    /// bot of the zone where it stands, anyone else where they fell.
    fn killer_of(&self, group: &[usize], zone: u8, now: u64) -> Option<At> {
        let grudges: Vec<(u16, At)> = group
            .iter()
            .filter_map(|&i| self.brains[i].war.as_ref()?.instinct.grudge(now))
            .collect();
        let often = |id: u16| grudges.iter().filter(|g| g.0 == id).count();
        let &(id, fell) = grudges.iter().max_by_key(|g| often(g.0))?;
        let there = (id >= HUNTER_FIRST)
            .then(|| &self.brains[Self::slot(id)])
            .filter(|b| b.hp > 0 && b.trip().is_some_and(|t| t.zone == zone))
            .map(|b| b.at());
        Some(there.unwrap_or(fell))
    }

    /// Whether parties of this nation fight this boss now.
    fn boss_fought(&self, o: &Outing, boss: u16, nation: u8) -> bool {
        o.groups
            .iter()
            .filter(|g| g.nation == nation)
            .flat_map(|g| &g.members)
            .map(|m| &self.brains[m.0])
            .any(|b| b.hp > 0 && b.trip().is_some_and(|t| t.boss == Some(boss)))
    }

    /// Two parties of a nation that are near a boss they can beat may go for
    /// it together, once in an outing. While they fight it the nearest parties of
    /// the other nation (`RALLY_MOST`) come to take it from them, as often as they
    /// like: the box is for the party that did the most damage.
    fn rally(
        &mut self,
        config: &Config,
        o: &mut Outing,
        bosses: &[MobView],
        starts: [At; 2],
        now: u64,
    ) {
        for g in &mut o.groups {
            let standing = g.members.iter().filter(|m| self.brains[m.0].hp > 0).count();
            if let Some((boss, until)) = g.rally
                && (now >= until
                    || standing * 2 < g.members.len()
                    || !bosses.iter().any(|b| b.id == boss && b.hp > 0))
            {
                g.rally = None;
                g.goal_since = now;
                g.reached = Some(now);
                g.stay = 5_000;
            }
        }
        if now < self.fields.next_rally {
            return;
        }
        self.fields.next_rally = now + 10_000;
        for nation in [1u8, 2] {
            let side = usize::from(nation == 2);
            let ready: Vec<(usize, At, usize, usize)> = o
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.nation == nation && !g.camp && !g.regroups)
                .filter_map(|(n, g)| {
                    let up: Vec<&Brain> = g
                        .members
                        .iter()
                        .map(|m| &self.brains[m.0])
                        .filter(|b| b.hp > 0)
                        .collect();
                    let levels = up.iter().map(|b| usize::from(b.level)).sum();
                    let healer = up.iter().any(|b| b.job == 4);
                    let calm = up.iter().all(|b| !b.on_enemy());
                    let at = self.brains[g.lead?].at();
                    (up.len() >= 5 && healer && calm).then_some((n, at, up.len(), levels))
                })
                .collect();
            for boss in bosses.iter().filter(|b| b.hp > 0) {
                if !self.boss_fought(o, boss.id, 3 - nation) {
                    continue;
                }
                // (The nearest ones, not the whole nation.)
                let sent =
                    |g: &&Group| g.nation == nation && g.rally.is_some_and(|r| r.0 == boss.id);
                let mut sent = o.groups.iter().filter(sent).count();
                let mut ready = ready.clone();
                ready.sort_by(|a, b| apart(a.1, place(boss)).total_cmp(&apart(b.1, place(boss))));
                for &(n, at, count, levels) in &ready {
                    if sent < RALLY_MOST
                        && o.groups[n].rally.is_none()
                        && apart(at, place(boss)) <= RALLY_M
                        && usize::from(boss.level) <= levels / count + 20
                        && config.terrain.connected(o.zone, at, place(boss))
                    {
                        o.groups[n].rally = Some((boss.id, now + RALLY_MS));
                        sent += 1;
                        tracing::info!(
                            zone = o.zone,
                            nation,
                            boss = boss.id,
                            "natural bots go for the enemy's boss"
                        );
                    }
                }
            }
            // (By the time of those in their break.)
            let breaks = o.groups.iter().filter(|g| !g.grinds && !g.strays);
            let until = breaks.map(|g| g.until).max().unwrap_or(0);
            if !o.rallies[side] || now + RALLY_MS > until {
                continue;
            }
            let enemy = starts[1 - side];
            let found = bosses.iter().filter(|b| b.hp > 0).find_map(|boss| {
                let at = place(boss);
                let mut near: Vec<_> = ready.iter().filter(|r| apart(r.1, at) <= RALLY_M).collect();
                near.sort_by(|a, b| apart(a.1, at).total_cmp(&apart(b.1, at)));
                // (A third only for a boss that is too much for two.)
                let two: usize = near.iter().take(RALLY_MOST).map(|r| r.2).sum();
                near.truncate(RALLY_MOST + usize::from(boss.hp > 4_500 * two as u32));
                let count: usize = near.iter().map(|r| r.2).sum();
                let level = near.iter().map(|r| r.3).sum::<usize>() / count.max(1);
                (near.len() >= 2
                    && usize::from(boss.level) <= level + 20
                    && boss.hp <= 4_500 * count as u32
                    && apart(at, enemy) > KEEP_OUT_M + 60.0
                    && config.terrain.connected(o.zone, starts[side], at))
                .then(|| (boss.id, near.iter().map(|r| r.0).collect::<Vec<_>>()))
            });
            if let Some((boss, groups)) = found {
                o.rallies[side] = false;
                tracing::info!(
                    zone = o.zone,
                    nation,
                    boss,
                    parties = groups.len(),
                    "natural bots go for a boss together"
                );
                for n in groups {
                    o.groups[n].rally = Some((boss, now + RALLY_MS));
                }
            }
        }
    }

    /// A place near enemies that a group may go to.
    #[allow(clippy::too_many_arguments)]
    fn near_foe(
        &mut self,
        config: &Config,
        zone: u8,
        foe: At,
        own: At,
        enemy: At,
        bosses: &[MobView],
        danger: &[At],
    ) -> Option<At> {
        let p = config
            .terrain
            .spot_near(zone, foe, 12.0, own, &mut self.rng)?;
        (apart(p, enemy) > KEEP_OUT_M + 10.0
            && bosses.iter().all(|b| apart(place(b), p) > BOSS_OFF_M)
            && danger.iter().all(|&d| apart(d, p) > DANGER_M))
        .then_some(p)
    }

    /// A place aside of the straight way to a far goal, so that groups come by
    /// different ways: of some on open ground the one with the fewest others.
    #[allow(clippy::too_many_arguments)]
    fn pick_way(
        &mut self,
        config: &Config,
        zone: u8,
        from: At,
        to: At,
        [own, enemy]: [At; 2],
        others: &[[At; 3]],
        danger: &[At],
        bosses: &[At],
    ) -> Option<At> {
        let far = apart(from, to);
        if far < ASIDE_FROM_M {
            return None;
        }
        let ahead = ((to.0 - from.0) / far, (to.1 - from.1) / far);
        let mut best: Option<(usize, At)> = None;
        for _ in 0..24 {
            let mut share =
                |lo: f32, hi: f32| lo + (hi - lo) * self.rng.range(0, 1_000) as f32 / 1_000.0;
            let along = far * share(0.3, 0.7);
            let aside = far * share(ASIDE[0], ASIDE[1]) * share(-1.0, 1.0).signum();
            let p = (
                from.0 + ahead.0 * along - ahead.1 * aside,
                from.1 + ahead.1 * along + ahead.0 * aside,
            );
            if (0.0..2_048.0).contains(&p.0)
                && (0.0..2_048.0).contains(&p.1)
                && config.terrain.open_around(zone, p.0, p.1, WALL_M + 3.0)
                && config.terrain.connected(zone, own, p)
                && apart(p, enemy) > KEEP_OUT_M + 20.0
                && danger.iter().all(|&d| apart(d, p) > SIGHT_M)
                && bosses.iter().all(|&b| apart(b, p) > BOSS_OFF_M)
            {
                // (Those who are, or go, along either half of the way count.)
                let meets = |t: &&[At; 3]| {
                    [t[0], t[2]].iter().any(|&o| {
                        apart(o, from) > PART_M
                            && (passes(from, p, o, PART_M) || passes(p, to, o, PART_M))
                    })
                };
                let crowd = 2 * crowd_at(others, p) + others.iter().filter(meets).count();
                if best.is_none_or(|b| crowd < b.0) {
                    best = Some((crowd, p));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// Where a group looks for enemies next: mostly the middle of the zone or
    /// before one of the towns, sometimes the packs at its edges.
    #[allow(clippy::too_many_arguments)]
    fn pick_goal(
        &mut self,
        config: &Config,
        f: &Field,
        nation: u8,
        camps: &[(u8, At)],
        bosses: &[MobView],
        starts: [At; 2],
        (hot, often): (At, u64),
        danger: &[At],
        others: &[[At; 3]],
        bare_heart: bool,
    ) -> Option<At> {
        let side = usize::from(nation == 2);
        let (own, enemy) = (starts[side], starts[1 - side]);
        let prey: Vec<At> = camps
            .iter()
            .filter(|c| c.0 != nation)
            .map(|c| c.1)
            .collect();
        // (The place with the fewest others of its nation, of six.)
        let mut found: Vec<(usize, At)> = Vec::new();
        for _ in 0..24 {
            let roll = self.rng.range(1, 100);
            let list: Vec<At> = match roll {
                _ if bare_heart && self.rng.range(1, 100) <= MIDDLE_PERCENT => f.bowl.to_vec(),
                _ if self.rng.range(1, 100) <= often => vec![hot],
                1..=50 => f.middle.to_vec(),
                51..=62 => f.fronts[side].to_vec(),
                63..=76 => f.fronts[1 - side].to_vec(),
                77..=88 if !prey.is_empty() => prey.clone(),
                _ => self.fields.packs[&f.zone].iter().map(|p| p.0).collect(),
            };
            if list.is_empty() {
                continue;
            }
            let base = list[self.rng.range(0, list.len() as u64 - 1) as usize];
            // (Between bosses not every spot will do.)
            let spot = (0..8)
                .filter_map(|_| {
                    config
                        .terrain
                        .spot_near(f.zone, base, 22.0, own, &mut self.rng)
                })
                .find(|&p| bosses.iter().all(|b| apart(place(b), p) > BOSS_OFF_M));
            if let Some(p) = spot
                && apart(p, enemy) > KEEP_OUT_M + 10.0
                && danger.iter().all(|&d| apart(d, p) > SIGHT_M)
            {
                found.push((crowd_at(others, p), p));
                if found.len() == 6 || found.last().is_some_and(|f| f.0 == 0) {
                    break;
                }
            }
        }
        found.into_iter().min_by_key(|f| f.0).map(|f| f.1)
    }

    /// A pack for a party of this level that none of its nation has. One the
    /// enemy hunts is as good as any (owner rule): often they go to take it.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn pick_pack(
        &mut self,
        zone: u8,
        level: u8,
        own: At,
        enemy: At,
        camps: &[(u8, At)],
        nation: u8,
        bosses: &[MobView],
        take: u64,
    ) -> Option<Pack> {
        let mut fit: Vec<Pack> = self.fields.packs[&zone]
            .iter()
            .copied()
            .filter(|&(at, top)| {
                top <= level.saturating_add(ABOVE)
                    && top.saturating_add(15) >= level
                    && apart(at, enemy) > KEEP_OUT_M + 40.0
                    && !camps.iter().any(|c| c.0 == nation && apart(c.1, at) < 60.0)
                    && bosses.iter().all(|b| apart(place(b), at) > BOSS_OFF_M)
            })
            .collect();
        let theirs = |p: &Pack| {
            camps
                .iter()
                .any(|c| c.0 != nation && apart(c.1, p.0) < 60.0)
        };
        if self.rng.range(1, 100) <= take && fit.iter().any(theirs) {
            fit.retain(theirs);
        }
        // One of the nearest, not always the same.
        fit.sort_by(|a, b| apart(a.0, own).total_cmp(&apart(b.0, own)));
        fit.truncate(6);
        (!fit.is_empty()).then(|| fit[self.rng.range(0, fit.len() as u64 - 1) as usize])
    }

    /// A mage in the field calls members of its party that are far off, back
    /// from the dead at their town, once no enemy is near.
    fn field_summons(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let Some(catalog) = lobby.skills.as_ref() else {
            return;
        };
        let mut calls = Vec::new();
        for o in &self.fields.outings {
            for g in o.groups.iter().filter(|g| g.party.is_some()) {
                let up = |i: usize| {
                    let b = &self.brains[i];
                    b.hp > 0 && !matches!(b.state, State::Dead { .. } | State::Away)
                };
                let Some(mage) = g.members.iter().map(|m| m.0).find(|&i| {
                    let b = &self.brains[i];
                    // (One among the others, not one that is back at the town.)
                    b.job == 3
                        && up(i)
                        && g.lead
                            .is_some_and(|l| apart(self.brains[l].at(), b.at()) <= BESIDE_M)
                        && g.members
                            .iter()
                            .filter(|m| up(m.0) && apart(self.brains[m.0].at(), b.at()) <= BESIDE_M)
                            .count()
                            * 2
                            >= g.members.len()
                        && !b.on_enemy()
                        && b.cast.is_none()
                        && b.area_cast.is_none()
                        && !b.supplies.occupied()
                        && b.trip().is_some_and(|t| now >= t.angry_until)
                }) else {
                    continue;
                };
                let at = self.brains[mage].at();
                let far = g.members.iter().map(|m| m.0).find(|&i| {
                    let b = &self.brains[i];
                    up(i)
                        && i != mage
                        && now >= b.summon_cd
                        && !matches!(b.state, State::Fight { .. })
                        && apart(b.at(), at) > SUMMON_M
                });
                calls.extend(far.map(|i| (mage, i)));
            }
        }
        let mut hub = lobby.social.lock().unwrap();
        for (mage, member) in calls {
            let spell = spell_for(catalog, &self.brains[mage], Want::Summon)
                .filter(|s| s.mana <= self.brains[mage].supplies.mana);
            #[cfg(test)]
            {
                self.fields.seen[4] += usize::from(spell.is_none());
                if spell.is_none() && self.fields.seen[4] < 4 {
                    let b = &self.brains[mage];
                    println!(
                        "FIELD no summon: level {} mana {} of {:?}",
                        b.level,
                        b.supplies.mana,
                        spell_for(catalog, b, Want::Summon).map(|s| (s.id, s.mana))
                    );
                }
            }
            if let Some(spell) = spell {
                if matches!(self.brains[mage].state, State::Walk) {
                    self.brains[mage].pause_for(now, 1_500);
                    self.brains[mage].packet_due = true;
                }
                self.summon_member(config, &mut hub, (mage, member), &spell, now);
                #[cfg(test)]
                {
                    self.fields.seen[2] += 1;
                }
            }
        }
    }
}

/// Where a group falls back to before enemies who are too many: away from them
/// and not past them, rather towards its own town ([own, enemy]).
fn fall_back(
    terrain: &Terrain,
    zone: u8,
    at: At,
    [own, enemy]: [At; 2],
    foes: &[At],
    others: &[[At; 3]],
    danger: &[At],
) -> Option<At> {
    let near: Vec<At> = foes
        .iter()
        .copied()
        .filter(|&p| apart(p, at) <= WARY_M * 3.0)
        .collect();
    let mut best: Option<(f32, At)> = None;
    for far in FALL_BACK_M {
        for k in 0..16 {
            let a = k as f32 * std::f32::consts::FRAC_PI_8;
            let p = (at.0 + far * a.cos(), at.1 + far * a.sin());
            if !terrain.walkable(zone, p.0, p.1)
                || !terrain.connected(zone, at, p)
                || !terrain.connected(zone, own, p)
                || apart(p, enemy) <= KEEP_OUT_M + 10.0
                || danger.iter().any(|&d| apart(d, p) <= DANGER_M)
                || count_near(&near, p, WARY_M) >= WARY_LEAST
            {
                continue;
            }
            // (Through them only when there is no other way.)
            let through = near
                .iter()
                .filter(|&&f| apart(f, at) > 12.0 && passes(at, p, f, 15.0))
                .count();
            let safe = near
                .iter()
                .map(|&f| apart(f, p))
                .fold(WARY_M * 2.5, f32::min);
            // (Nor all parties to one place.)
            let crowd = crowd_at(others, p).min(4);
            let score = safe - 25.0 * through as f32 - 0.12 * apart(p, own) - 18.0 * crowd as f32;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, p));
            }
        }
    }
    best.map(|b| b.1).or(Some(own))
}

/// Whether a war keeps the zone closed, or `op pvp off` the bots at home. Every
/// PvP zone bots go to asks here, so the switch covers new ones too.
fn shut(gates: &crate::events::Gates, zone: u8) -> bool {
    gates.bot_pvp_off
        || gates
            .war
            .as_ref()
            .is_some_and(|w| w.lockout.contains(&zone))
}

/// Whether bots of this level hunt that monster there.
fn fits(zone: u8, level: u8, m: &MobView) -> bool {
    if zone == bifrost::ZONE {
        bifrost::level_for(m.prototype).is_some_and(|least| least <= level)
    } else {
        m.level <= level.saturating_add(ABOVE + 3)
    }
}

impl Fields {
    /// How long Bifrost stays open to bots today; `None`: it is closed.
    fn cave_left(&self) -> Option<u64> {
        #[cfg(test)]
        if self.cave_ms.is_some() {
            return self.cave_ms;
        }
        let clock = chrono::Local::now().time();
        bifrost::time_left(u64::from(chrono::Timelike::num_seconds_from_midnight(
            &clock,
        )))
    }
}

/// Homes and levels of a zone's monsters; a boss counts as the highest level.
fn homes(world: &World, zone: u8) -> Vec<(At, u8)> {
    let levels: HashMap<u16, u8> = world
        .spawn_view(&[zone])
        .into_iter()
        .map(|m| {
            let boss = m.respawn_seconds >= BOSS_SECONDS;
            (m.prototype, if boss { u8::MAX } else { m.level })
        })
        .collect();
    let kinds: Vec<u16> = levels.keys().copied().collect();
    world
        .homes_of(&kinds)
        .into_iter()
        .filter(|h| h.zone == zone)
        .map(|h| (h.at, levels[&h.prototype]))
        .collect()
}

/// The packs they form.
fn packs(homes: &[(At, u8)]) -> Vec<Pack> {
    let mut left: Vec<(At, u8)> = homes.iter().copied().filter(|h| h.1 != u8::MAX).collect();
    let mut packs = Vec::new();
    while let Some(&(first, _)) = left.first() {
        let (pack, rest): (Vec<_>, Vec<_>) = left.iter().partition(|m| apart(m.0, first) <= PACK_M);
        left = rest;
        if pack.len() < PACK_LEAST {
            continue;
        }
        let n = pack.len() as f32;
        let sum = pack
            .iter()
            .fold((0.0, 0.0), |s, m| (s.0 + m.0.0, s.1 + m.0.1));
        let top = pack.iter().map(|m| m.1).max().unwrap_or(0);
        packs.push(((sum.0 / n, sum.1 / n), top));
    }
    packs
}

#[cfg(test)]
impl Squad {
    /// Lets the next look send bots out, whatever the clock says.
    pub(crate) fn fields_soon_for_test(&mut self, zone: u8, now: u64) {
        if zone == bifrost::ZONE {
            self.fields.cave_ms = Some(90 * 60_000);
        }
        // A third of the bots are near their break.
        for b in self
            .brains
            .iter_mut()
            .enumerate()
            .filter(|(i, b)| i % 3 == 0 || b.level >= 60)
            .map(|(_, b)| b)
        {
            b.session_end = now + 60_000;
        }
        for f in &FIELDS {
            let at = if f.zone == zone { 1 } else { u64::MAX };
            self.fields.next.insert(f.zone, at);
        }
        self.fields.next_look = 1;
        self.fields.next_grind = if zone == GRIND_ZONE { 1 } else { u64::MAX };
    }

    /// When the next outing of all to a zone is due.
    pub(crate) fn field_gap_for_test(&mut self, zone: u8, at: u64) {
        self.fields.next.insert(zone, at);
    }

    pub(crate) fn field_session_for_test(&mut self, id: u16, ends: u64) {
        self.brains[Self::slot(id)].session_end = ends;
    }

    /// Lets bots go to a zone by themselves from now on.
    pub(crate) fn strays_soon_for_test(&mut self, zone: u8) {
        self.fields.next_stray.insert(zone, 1);
        self.fields.next_look = 1;
    }

    /// In how many of 400 hours the bot has a reason to go out by itself, with
    /// this much Noah, a quest to hunt for or not, its session ending after `left`
    /// and so many groups at its spot.
    pub(crate) fn drawn_for_test(
        &mut self,
        config: &Config,
        id: u16,
        coins: u32,
        quest: bool,
        left: u64,
        groups: usize,
    ) -> usize {
        let slot = Self::slot(id);
        let area = self.brains[slot].area;
        let mut crowds = vec![0; config.areas.len()];
        crowds[area] = groups;
        let nat = self.brains[slot].nat.as_mut().expect("a natural bot");
        nat.coins = coins;
        nat.targets = if quest { vec![1] } else { Vec::new() };
        let mut hours = 0;
        for h in 1..=400 {
            let now = h * 3_600_000;
            self.brains[slot].session_end = now + left;
            hours += usize::from(self.drawn(config, &[slot], &crowds, now));
        }
        hours
    }

    pub(crate) fn strays_stop_for_test(&mut self) {
        self.fields.next_stray.clear();
    }

    /// Groups that went out by themselves: nation, members and end.
    pub(crate) fn strays_for_test(&self) -> Vec<(u8, usize, u64)> {
        let groups = self.fields.outings.iter().flat_map(|o| &o.groups);
        groups
            .filter(|g| g.strays)
            .map(|g| (g.nation, g.members.len(), g.until))
            .collect()
    }

    /// Lets parties go for experience from now on (simulations).
    pub(crate) fn grind_soon_for_test(&mut self) {
        self.fields.next_grind = 1;
    }

    /// Parties that are out for experience: nation, members and end.
    pub(crate) fn grinders_for_test(&self) -> Vec<(u8, usize, u64)> {
        let groups = self.fields.outings.iter().flat_map(|o| &o.groups);
        groups
            .filter(|g| g.grinds)
            .map(|g| (g.nation, g.members.len(), g.until))
            .collect()
    }

    pub(crate) fn field_level_for_test(&mut self, id: u16, nation: u8, level: u8, now: u64) {
        self.set_nation_for_test(id, nation);
        let slot = Self::slot(id);
        self.leave_party(slot, now, false);
        self.set_plan(slot, Plan::Hunt, now);
        self.brains[slot].level = level;
        self.brains[slot].pause_for(now, 0);
    }

    pub(crate) fn field_raise_for_test(&mut self, id: u16, level: u8) {
        self.brains[Self::slot(id)].level = level;
    }

    pub(crate) fn field_job_for_test(&mut self, id: u16, job: u8) {
        self.brains[Self::slot(id)].job = job;
    }

    pub(crate) fn field_leave_for_test(&mut self, nation: u8) {
        for b in self.brains.iter_mut().filter(|b| b.nation == nation) {
            if let Some(t) = b.war.as_mut().and_then(|w| w.trip.as_mut()) {
                t.deaths = MAX_DEATHS;
            }
        }
    }

    pub(crate) fn field_kill_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].hp = 0;
    }

    /// One line per group (simulations).
    pub(crate) fn field_report_for_test(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "kills {:?} by monsters {} summons {} boss ticks {} bad {} aid, revenge {:?}",
            &self.fields.seen[..1],
            self.fields.seen[1],
            self.fields.seen[2],
            self.fields.seen[3],
            self.fields.seen[4],
            self.fields.instinct,
        )];
        for o in &self.fields.outings {
            for g in &o.groups {
                let of = |f: &dyn Fn(&Brain) -> bool| {
                    g.members.iter().filter(|m| f(&self.brains[m.0])).count()
                };
                let at = g.lead.map(|l| self.brains[l].at());
                let far: Vec<i32> = g
                    .members
                    .iter()
                    .map(|m| apart(self.brains[m.0].at(), at.unwrap_or_default()) as i32)
                    .collect();
                lines.push(format!(
                    "zone {} n{} {} jobs {:?} up {} lead {at:.0?} goal {:.0?} {} apart {far:?} on foes {} on mobs {} walk {} rest {} buffed {} deaths {}{}",
                    o.zone,
                    g.nation,
                    match (g.grinds, g.camp) {
                        _ if g.strays => "stray",
                        (true, _) => "grind",
                        (_, true) => "camp",
                        _ => "hunt",
                    },
                    [1, 2, 3, 4].map(|j| of(&|b| b.job == j)),
                    of(&|b| b.hp > 0),
                    g.goal,
                    if g.regroups { "regroup" } else if g.reached.is_some() { "there" } else { "going" },
                    of(&|b| b.on_enemy()),
                    of(&|b| matches!(b.state, State::Fight { mob } if mob >= WORLD_IDS)),
                    of(&|b| matches!(b.state, State::Walk)),
                    of(&|b| matches!(b.state, State::Rest)),
                    of(&|b| b.supplies.buffs[0].0 != 0),
                    g.members
                        .iter()
                        .filter_map(|m| self.brains[m.0].trip())
                        .map(|t| usize::from(t.deaths))
                        .sum::<usize>(),
                    g.rally.map_or(String::new(), |r| format!(" boss {}", r.0)),
                ));
            }
        }
        lines
    }

    /// Bots out there, how many of them stand near the enemy's town, and the
    /// coins and experience of all who are out (id, coins, experience, level).
    #[allow(clippy::type_complexity)]
    pub(crate) fn field_bots_for_test(&self) -> (usize, usize, Vec<(u16, u64, u64, u8)>) {
        let out: Vec<&Brain> = self.brains.iter().filter(|b| b.trip().is_some()).collect();
        let near = out
            .iter()
            .filter(|b| {
                b.trip()
                    .is_some_and(|t| apart(b.at(), t.enemy) < KEEP_OUT_M - 3.0)
            })
            .count();
        let worth = out
            .iter()
            .map(|b| {
                let coins = b.nat.as_ref().map_or(0, |n| u64::from(n.coins));
                (b.id, coins, b.xp, b.level)
            })
            .collect();
        (out.len(), near, worth)
    }

    /// Zone, nation, party (0: alone) and place of everybody out there, whether
    /// they fight a bot, and who they are: id, job and speed (simulations).
    #[allow(clippy::type_complexity)]
    pub(crate) fn field_places_for_test(
        &self,
        config: &Config,
    ) -> Vec<(u8, u8, u32, f32, f32, bool, [u16; 3])> {
        self.brains
            .iter()
            .filter(|b| b.hp > 0)
            .filter_map(|b| {
                let (x, z) = b.at();
                let party = b.party.unwrap_or(0);
                let who = [b.id, b.job.into(), b.speed(&config.settings)];
                Some((b.trip()?.zone, b.nation, party, x, z, b.on_enemy(), who))
            })
            .collect()
    }

    /// Zone, plan, party and session end of a bot.
    /// One party of each nation beside a boss that the first fights: whether each
    /// party goes for it, now and once nobody fights it any more.
    pub(crate) fn field_boss_for_test(
        &mut self,
        config: &Config,
        boss: &MobView,
        now: u64,
    ) -> [[bool; 2]; 2] {
        let mut o = self.fields.outings.remove(0);
        o.rallies = [false; 2];
        o.groups.retain(|g| g.members.len() >= 5);
        assert_eq!(o.groups.len(), 2, "a party of each nation");
        let starts = self.fields.starts[&o.zone];
        let middle = field(o.zone).middle[0];
        let at = config
            .terrain
            .spot_near(o.zone, middle, 20.0, starts[0], &mut self.rng)
            .expect("open ground in the middle");
        let boss = &MobView {
            x: metres(at.0) as u16,
            z: metres(at.1) as u16,
            ..boss.clone()
        };
        for g in &mut o.groups {
            (g.camp, g.regroups, g.lead) = (false, false, Some(g.members[0].0));
            for m in &g.members {
                let b = &mut self.brains[m.0];
                (b.x, b.z) = (f32::from(boss.x), f32::from(boss.z));
                b.war.as_mut().unwrap().trip.as_mut().unwrap().boss =
                    (g.nation == 1).then_some(boss.id);
            }
        }
        [true, false].map(|fought| {
            for g in &mut o.groups {
                g.rally = None;
                for m in g.members.iter().filter(|_| !fought) {
                    self.brains[m.0]
                        .war
                        .as_mut()
                        .unwrap()
                        .trip
                        .as_mut()
                        .unwrap()
                        .boss = None;
                }
            }
            self.fields.next_rally = 0;
            self.rally(config, &mut o, std::slice::from_ref(boss), starts, now);
            [1, 2].map(|n| o.groups.iter().any(|g| g.nation == n && g.rally.is_some()))
        })
    }

    /// What one bot out there does before ten enemies this far off (metres), hit
    /// by the first of them or not: whether it attacks, and whether it walks.
    pub(crate) fn field_cornered_for_test(
        &mut self,
        config: &Config,
        id: u16,
        like: &MobView,
        (far, hit): (f32, bool),
        now: u64,
    ) -> (bool, bool) {
        let b = &mut self.brains[Self::slot(id)];
        let me = b.at();
        let foes: Vec<MobView> = (0..10u16)
            .map(|n| MobView {
                id: 9_000 + n,
                zone: b.zone,
                x: metres(me.0 + far) as u16,
                z: metres(me.1) as u16,
                ..like.clone()
            })
            .collect();
        let view: Vec<&MobView> = foes.iter().collect();
        let war = b.war.as_mut().expect("out there");
        war.instinct = Default::default();
        if hit {
            war.instinct.struck(9_000, now);
        }
        let trip = war.trip.as_mut().expect("on a trip");
        (trip.angry_until, trip.waits, trip.flees) = (0, false, false);
        // (Seen for a while already.)
        trip.noticed = [now.saturating_sub(5_000), now];
        b.hp = b.max_hp;
        (b.cast, b.heal, b.avoid) = (None, None, None);
        b.pause_for(now, 0);
        let (zone, mut claims) = (b.zone, HashMap::new());
        if b.job == 4 {
            let _ = hit && b.dodge(config, &view, zone, now);
        } else {
            b.roam_pick(config, &view, &mut claims, now, None);
        }
        (b.on_enemy(), !b.path.is_empty())
    }

    /// Makes the priest of each party its leader, as when it alone was left.
    pub(crate) fn field_priests_lead_for_test(&mut self) {
        for g in self.fields.outings.iter_mut().flat_map(|o| &mut o.groups) {
            let priest = g.members.iter().find(|m| self.brains[m.0].job == 4);
            g.lead = priest.map(|m| m.0).or(g.lead);
        }
    }

    /// The classes of the parties' leaders.
    pub(crate) fn field_leads_for_test(&self) -> Vec<u8> {
        let groups = self.fields.outings.iter().flat_map(|o| &o.groups);
        groups
            .filter(|g| g.members.len() >= 5)
            .filter_map(|g| Some(self.brains[g.lead?].job))
            .collect()
    }

    /// Puts the leaders on closed ground; how many of them then walk off it.
    pub(crate) fn field_step_out_for_test(&mut self, config: &Config, now: u64) -> [usize; 2] {
        let mut seen = [0; 2];
        let o = &self.fields.outings[0];
        let (zone, goal) = (o.zone, self.fields.starts[&o.zone][0]);
        let leads: Vec<usize> = o.groups.iter().filter_map(|g| g.lead).collect();
        let open = |x: f32, z: f32| config.terrain.walkable(zone, x, z);
        let closed = (0..400)
            .map(|n| (goal.0 + 1.0 + n as f32 * 0.5, goal.1 + 1.0))
            .find(|p| {
                !open(p.0, p.1)
                    && config
                        .terrain
                        .nearest(zone, p.0, p.1, STEP_OUT_M, 2_000)
                        .is_some_and(|q| config.terrain.connected(zone, q, goal))
            })
            .expect("closed ground by the town");
        for lead in leads {
            let b = &mut self.brains[lead];
            (b.x, b.z) = (closed.0 * 10.0, closed.1 * 10.0);
            b.pause_for(now, 0);
            seen[0] += 1;
            let ways = b.roam_to(config, goal, 1.0, now);
            seen[1] += usize::from(ways && matches!(b.state, State::Walk));
        }
        seen
    }

    pub(crate) fn field_name_for_test(&self, id: u16) -> &str {
        &self.brains[Self::slot(id)].name
    }

    pub(crate) fn field_after_for_test(&self, id: u16) -> (u8, &str, bool, u64) {
        let b = &self.brains[Self::slot(id)];
        (b.zone, self.plan_of(id), b.party.is_some(), b.session_end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Owner rule: they do not all walk the same line along a wall.
    #[test]
    fn a_long_way_keeps_off_the_walls_and_stays_open() {
        // (A wall from the edge to the middle.)
        let wall: Vec<At> = (0..60).map(|i| (100.0, i as f32 * 2.0)).collect();
        let blocked: Vec<(f32, f32, f32)> = wall.iter().map(|w| (w.0, w.1, 2.0)).collect();
        let t = Terrain::flat(71, 65, &blocked);
        let (from, to) = ((60.0, 40.0), (140.0, 40.0));
        let short = t.path(71, from, to, 100_000).expect("a way around it");
        let near = |way: &[At]| {
            way[..way.len() - 1]
                .iter()
                .flat_map(|&p| wall.iter().map(move |&w| apart(p, w)))
                .fold(f32::MAX, f32::min)
        };
        let mut rng = Rng::new(5);
        let way = t.off_the_walls(71, from, short.clone(), &mut rng);
        assert_eq!(way.last(), short.last());
        assert!(near(&short) < WALL_M, "{short:?}");
        assert!(near(&way) >= WALL_M - 1.0, "{way:?}");
        let mut before = from;
        for &p in &way {
            assert!(t.clear(71, before, p), "{before:?} to {p:?}");
            before = p;
        }
    }

    #[test]
    fn a_group_counts_where_it_is_and_where_it_goes() {
        let one = [(0.0, 0.0), (500.0, 0.0), (250.0, 200.0)];
        let two = [(900.0, 0.0); 3];
        for (p, n) in [
            ((10.0, 10.0), 1),
            ((490.0, 0.0), 1),
            ((250.0, 190.0), 1),
            ((250.0, 0.0), 0),
            ((890.0, 0.0), 1),
        ] {
            assert_eq!(crowd_at(&[one, two], p), n, "{p:?}");
        }
    }

    #[test]
    fn a_party_falls_back_from_a_crowd_and_not_through_it() {
        for (foes, friends, too_many) in [(2, 1, false), (3, 1, true), (9, 6, false), (10, 6, true)]
        {
            assert_eq!(outmatched(foes, friends), too_many, "{foes} to {friends}");
        }
        let t = Terrain::flat(71, 257, &[]);
        let at = (250.0, 250.0);
        let towns = [(60.0, 250.0), (900.0, 250.0)];
        // Thirty of them between the party and the enemy's town, then between
        // it and its own.
        for x in [290.0, 210.0] {
            let crowd: Vec<At> = (0..30)
                .map(|i| (x + (i % 6) as f32 * 2.0, 240.0 + (i / 6) as f32 * 4.0))
                .collect();
            let to = fall_back(&t, 71, at, towns, &crowd, &[], &[]).expect("a way out");
            assert_eq!(count_near(&crowd, to, WARY_M), 0, "{to:?}");
            assert!(crowd.iter().all(|&f| !passes(at, to, f, 15.0)), "{to:?}");
            // Where others of its nation are already, it does not go too.
            let other = fall_back(&t, 71, at, towns, &crowd, &[[to; 3]; 4], &[]);
            assert!(other.is_some_and(|p| apart(p, to) > CROWD_M), "{other:?}");
        }
    }

    #[test]
    fn a_way_past_the_towers_is_seen() {
        assert!(passes((0.0, 0.0), (100.0, 0.0), (50.0, 10.0), 20.0));
        assert!(!passes((0.0, 0.0), (100.0, 0.0), (50.0, 30.0), 20.0));
        assert!(!passes((0.0, 0.0), (100.0, 0.0), (150.0, 0.0), 20.0));
    }

    #[test]
    fn beaten_parties_gather_equally_far_from_the_egos() {
        let game = reko_common::game_dir();
        if !game.join("Data/Zones.tbl").exists() {
            return;
        }
        let mut t = Terrain::load(&game, &[bifrost::ZONE]);
        bifrost::open_roads(&mut t);
        let mut rng = Rng::new(3);
        let starts = [(78.0, 730.0), (245.0, 950.0)];
        let ego = bifrost::SLOTS[0].at;
        let far = [0, 1].map(|n| {
            let front = field(bifrost::ZONE).fronts[n][0];
            let near = |at: At, spread: f32, rng: &mut Rng| {
                t.spot_near(bifrost::ZONE, at, spread, starts[n], rng)
            };
            let front = near(front, 15.0, &mut rng).expect("open ground");
            let ego = near(ego, 12.0, &mut rng).expect("open ground");
            let way = t
                .path(bifrost::ZONE, front, ego, 300_000)
                .expect("a way to the Egos");
            let mut from = front;
            way.iter()
                .map(|&p| apart(std::mem::replace(&mut from, p), p))
                .sum::<f32>()
        });
        println!("{far:?}");
        assert!((far[0] - far[1]).abs() < 30.0, "{far:?}");
        assert!(far.iter().all(|f| (75.0..160.0).contains(f)), "{far:?}");
    }

    #[test]
    fn every_place_of_the_fields_is_open_and_off_the_enemys_town() {
        let game = reko_common::game_dir();
        if !game.join("Data/Zones.tbl").exists() {
            return;
        }
        let t = Terrain::load(&game, &[71, 72]);
        let towns = [
            [(1380.0, 1090.0), (630.0, 920.0)],
            [(843.0, 140.0), (190.0, 897.0)],
        ];
        let mut rng = Rng::new(3);
        for (f, towns) in FIELDS.iter().zip(towns) {
            for (n, town) in towns.into_iter().enumerate() {
                let theirs = f.fronts[n].iter().chain(f.middle);
                for &p in theirs {
                    assert!(apart(p, town) > KEEP_OUT_M + 10.0, "{} {p:?}", f.zone);
                    let spot = t.spot_near(f.zone, p, 22.0, town, &mut rng);
                    assert!(spot.is_some(), "{} {p:?}", f.zone);
                }
            }
        }
    }
}
