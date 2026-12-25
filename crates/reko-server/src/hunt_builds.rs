//! Natural bots (part of `hunt_bot`): real stat points, skill points and class
//! builds, and the gear preferences that follow from them.
//!
//! A natural bot spends the points a player has: the creation points plus 3 per
//! level through 60 and 5 afterwards, and 2 skill points per level from 10 on
//! (a master tree only after 60, at most `level - 60` points; any other tree at
//! most `level`). The build is a pure function of the class, the race's base
//! stats, the level and the bot's persisted seed and spec, so a bot that is
//! rebuilt from its level always gets the same result and never loses a point.
//! The seeded hunters do not use any of this.
use super::*;
use crate::combat::integer;

/// Stat order of a character: STR, HP, DEX, INT, MP.
const STR: usize = 0;
const HP: usize = 1;
const DEX: usize = 2;
const INT: usize = 3;
const MP: usize = 4;
/// No stat grows beyond this.
const STAT_CAP: u32 = 255;
/// A new armour piece must score more than this share above the worn one
/// (`GearPref::item_score`) to replace it.
pub(super) const SIGNIFICANT_PERCENT: i64 = 5;
/// Level range in which a priest opens Malice (and only Malice) of the
/// debuff tree.
const MALICE_LEVEL: [u8; 2] = [30, 40];

/// Stat points a bot of this level has spent in all (creation and levels).
fn budget(level: u8) -> u32 {
    u32::from(crate::stat_points::stat_budget(level))
}

/// Free skill points a bot of this level has earned in all.
#[cfg(test)]
pub(crate) fn skill_budget(level: u8) -> u32 {
    2 * u32::from(level.saturating_sub(9))
}

/// splitmix64: a stable per-bot choice from its seed and a salt.
fn hash(seed: u64, salt: u64) -> u64 {
    let mut z = seed
        .wrapping_add(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The spec a new natural bot of a job chooses, by the owner's odds: rogues
/// 70 % assassin / 30 % archery, mages 80 % fire / 15 % lightning / 5 % glacier
/// (priests keep the seeded smite/wrath split; they heal and buff).
pub(super) fn roll_spec(job: u8, rng: &mut Rng) -> &'static str {
    let roll = rng.range(1, 100);
    match job {
        1 => "",
        2 => {
            if roll <= 70 {
                "assassin"
            } else {
                "archer"
            }
        }
        3 => match roll {
            1..=80 => "fire",
            81..=95 => "lightning",
            _ => "ice",
        },
        _ => {
            if roll <= 50 {
                "smite"
            } else {
                "wrath"
            }
        }
    }
}

// ---- Stat points ---------------------------------------------------------

enum Stage {
    /// Raise stats to absolute targets, in proportion, using exactly the
    /// points the deficits need.
    Goal(&'static [(usize, u32)]),
    /// Until `level`'s cumulative points: reach the fixed targets, put every
    /// other point in `rest`.
    ByLevel {
        until: u8,
        fixed: &'static [(usize, u32)],
        rest: usize,
    },
    /// Every further point: `main` until the cap, then HP.
    Tail(usize),
    /// Every further point alternates HP and MP.
    Halves,
}

/// The +8 mage Chitin (INT 160, MP 104) and +8 mage Shell (INT 160, MP 120)
/// robes' requirements, and the same for the priest (STR 104, INT 174 and
/// STR 108, INT 190), from the item table.
fn stages(job: u8) -> Vec<Stage> {
    match job {
        1 | 2 => {
            let main = if job == 1 { STR } else { DEX };
            vec![
                Stage::ByLevel {
                    until: 45,
                    fixed: &[(HP, 90)],
                    rest: main,
                },
                Stage::ByLevel {
                    until: 60,
                    fixed: &[(HP, 95)],
                    rest: main,
                },
                Stage::Tail(main),
            ]
        }
        3 => vec![
            Stage::Goal(&[(INT, 160), (MP, 104)]),
            Stage::Goal(&[(INT, 160), (MP, 120)]),
            Stage::Halves,
        ],
        _ => vec![
            // First the strength to wield the starter mace and shield.
            Stage::Goal(&[(STR, 58)]),
            Stage::Goal(&[(STR, 104), (INT, 174)]),
            Stage::Goal(&[(STR, 108), (INT, 190)]),
            Stage::Tail(HP),
        ],
    }
}

/// Takes `points` one at a time in proportion to what `want` still needs.
fn spread(cur: &mut [u32; 5], want: [u32; 5], points: u32) {
    let mut left = want;
    for _ in 0..points {
        let mut best: Option<usize> = None;
        for i in 0..5 {
            if left[i] == 0 {
                continue;
            }
            // left[i] / want[i] largest, the lower index on ties.
            if best.is_none_or(|b| {
                u64::from(left[i]) * u64::from(want[b]) > u64::from(left[b]) * u64::from(want[i])
            }) {
                best = Some(i);
            }
        }
        let Some(i) = best else { break };
        left[i] -= 1;
        cur[i] += 1;
    }
}

/// The stats of a natural bot of `job` and `level` from the race's `base`.
/// Never above the points a player of that level has.
pub(super) fn stats(base: [u8; 5], job: u8, level: u8) -> [u8; 5] {
    let total = budget(level);
    let mut cur: [u32; 5] = base.map(u32::from);
    let mut spent = 0u32;
    for stage in stages(job) {
        if spent >= total {
            break;
        }
        match stage {
            Stage::Goal(targets) => {
                let mut want = [0u32; 5];
                for &(i, t) in targets {
                    want[i] = t.saturating_sub(cur[i]);
                }
                let need: u32 = want.iter().sum();
                let take = need.min(total - spent);
                spread(&mut cur, want, take);
                spent += take;
                if take < need {
                    break;
                }
            }
            Stage::ByLevel { until, fixed, rest } => {
                let end = budget(until);
                let size = end.saturating_sub(spent);
                let mut want = [0u32; 5];
                for &(i, t) in fixed {
                    want[i] = t.saturating_sub(cur[i]).min(size);
                }
                want[rest] += size - want.iter().sum::<u32>();
                let take = size.min(total - spent);
                spread(&mut cur, want, take);
                spent += take;
                if take < size {
                    break;
                }
            }
            Stage::Tail(main) => {
                for _ in spent..total {
                    let i = if cur[main] < STAT_CAP { main } else { HP };
                    cur[i] += 1;
                }
                spent = total;
            }
            Stage::Halves => {
                for n in 0..total - spent {
                    cur[if n % 2 == 0 { HP } else { MP }] += 1;
                }
                spent = total;
            }
        }
    }
    cur.map(|v| v.min(STAT_CAP) as u8)
}

/// The first level from which `stats` meets every stat in `needs`
/// (STR, HP, DEX, INT, MP), or `None` when not even level 80 does.
#[cfg(test)]
pub(super) fn first_level_meeting(base: [u8; 5], job: u8, needs: [i32; 5]) -> Option<u8> {
    (1..=80u8).find(|&level| {
        stats(base, job, level)
            .iter()
            .zip(needs)
            .all(|(&s, n)| i32::from(s) >= n)
    })
}

// ---- Skill points --------------------------------------------------------

/// The main and the second skill tree (branch 5..=7) of a build.
pub(super) fn trees(job: u8, spec: &str) -> (usize, usize) {
    match (job, spec) {
        // Attack, defence.
        (1, _) => (5, 6),
        // Archery (5) or assassin (6), explore (7).
        (2, "archer") => (5, 7),
        (2, _) => (6, 7),
        // Fire (5), glacier (6), lightning (7).
        (3, "lightning") => (7, 6),
        (3, "ice") => (6, 7),
        (3, _) => (5, 6),
        // Buff (6) main, heal (5).
        _ => (6, 5),
    }
}

/// Where a build's skill points end up (owner rule; 142 points at level 80).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Goals {
    pub main: u8,
    pub second: u8,
    /// Master points taken before the second tree goes on.
    pub master: u8,
    /// What is left goes into the master tree, else into the second one.
    pub rest_master: bool,
}

pub(super) fn goals(job: u8, spec: &str, seed: u64) -> Goals {
    let of = |main, second, master, rest_master| Goals {
        main,
        second,
        master,
        rest_master,
    };
    match (job, spec) {
        // Defence 55 with 7 master points, or 52 with 10 (never more).
        (1, _) if hash(seed, 3).is_multiple_of(2) => of(80, 55, 7, false),
        (1, _) => of(80, 52, 10, false),
        // Explore 48 opens Cure disease; master 14.
        (2, "archer") => of(80, 48, 10, true),
        // Explore 52.
        (2, _) => of(80, 52, 10, false),
        // Instantly Magic at 15; second element 47.
        (3, _) => of(80, 47, 15, false),
        // Buff 78, heal 60, Malice 3: one point is left for the master tree.
        _ => of(78, 60, 0, true),
    }
}

/// The level a priest opens Malice at.
fn malice_level(seed: u64) -> u8 {
    MALICE_LEVEL[0] + (hash(seed, 4) % u64::from(MALICE_LEVEL[1] - MALICE_LEVEL[0] + 1)) as u8
}

/// The skill points a natural bot has put into its trees at `level`
/// (index = branch, 0 = points still free; unspendable points stay free).
/// Replays the levels from 10: 2 points each, main tree first (a tree takes at
/// most its level in points, as the player rule), then the second tree; from
/// 61 on the master tree takes its points (`Goals::master`) first.
pub(super) fn skill_points(job: u8, spec: &str, level: u8, seed: u64) -> [u8; 9] {
    let (main, second) = trees(job, spec);
    let goals = goals(job, spec, seed);
    let malice_at = (job == 4).then(|| malice_level(seed));
    let mut points = [0u8; 9];
    for l in 10..=level {
        for _ in 0..2 {
            let room = |branch: usize, goal: u8| points[branch] < l.min(goal);
            let master = |goal: u8| l > 60 && points[8] < (l - 60).min(goal);
            let pick = if job == 3 && l > 60 && points[second] < 45 && room(second, 45) {
                // Its second element's 45 area spell by 62 (owner rule).
                second
            } else if master(goals.master) {
                8
            } else if malice_at.is_some_and(|at| l >= at) && points[7] < 3 {
                // Malice (3 points) and nothing else of the debuff tree.
                7
            } else if room(main, goals.main) {
                main
            } else if room(second, goals.second) {
                second
            } else if goals.rest_master && master(20) {
                8
            } else if !goals.rest_master && room(second, 80) {
                second
            } else {
                0
            };
            points[pick] += 1;
        }
    }
    points
}

// ---- Gear ----------------------------------------------------------------

/// What a natural bot wants to wear: its job and its persisted choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GearPref {
    /// 0 keeps the plain "anything that fits and beats it" rules (tests and
    /// bots without a build).
    pub job: u8,
    /// A warrior's weapon: two-handed, else one-handed.
    pub two_handed: bool,
    /// Wears a shield: a priest, always. A warrior holds one only while
    /// it has no second weapon (owner rule: its hands go by attack).
    pub shield: bool,
    /// A rogue of the archer build: a bow, never a second weapon.
    pub archer: bool,
    /// A mage's main element (0 fire, 1 glacier, 2 lightning): its weapon
    /// scores that element's damage with the attack (see `weapon_score`).
    pub element: u8,
    /// The race's base stats, to see which stats it will have in a few levels.
    pub base: [u8; 5],
    /// What a point of fire, glacier, lightning and poison damage is worth to a
    /// warrior or rogue of its level, in thousandths of a point of weapon attack
    /// (`element_worth`); all 0 while the level is not known (`UNKNOWN_WORTH`).
    pub worth: [u16; 4],
}

/// The monsters bots hunt, by level (0-9, 10-19, ... 70 and up): their mean
/// armour, and the percent of fire, glacier, lightning and poison damage their
/// resistances let through (means over the spawns of the hunting zones).
const PREY: [(f32, [f32; 4]); 8] = [
    (40.0, [90.0, 90.0, 90.0, 90.0]),
    (72.0, [85.0, 85.0, 85.0, 85.0]),
    (159.0, [81.0, 78.0, 78.0, 78.0]),
    (256.0, [63.0, 57.0, 53.0, 51.0]),
    (356.0, [62.0, 59.0, 58.0, 51.0]),
    (419.0, [47.0, 28.0, 36.0, 38.0]),
    (474.0, [31.0, 12.0, 26.0, 14.0]),
    (525.0, [40.0, 37.0, 40.0, 36.0]),
];

/// The worth of an element point while the level is not known.
const UNKNOWN_WORTH: u16 = 500;

/// See `GearPref::worth`: every hit adds the whole element damage, less the
/// monster's resistance, while its stats, level and skill percents multiply the
/// weapon's attack (`combat.rs`, `monsters.rs`). So element damage counts for a
/// beginner and little for a level 60 with strong skills.
fn element_worth(job: u8, archer: bool, level: u8, stat: u8) -> [u16; 4] {
    // The mean percent of its hits (arrows): an assassin's Pierce, Thrust and
    // Spike once per ten seconds between plain ones, a warrior's strong and
    // cheap skills in turn, an archer's volleys at 99 an arrow.
    let percent = match (job, archer, level) {
        (2, true, 40..) => 145.0,
        (2, true, _) => 120.0,
        (2, false, 55..) => 205.0,
        (2, false, 35..) => 150.0,
        (2, false, 15..) => 115.0,
        (1, _, 70..) => 215.0,
        (1, _, 45..) => 190.0,
        (1, _, 25..) => 150.0,
        _ => 100.0,
    };
    // (The class coefficients of the dagger, the bow and the warrior's weapons.)
    let coefficient = match (job, archer, level) {
        (2, true, _) => 0.000_35,
        (2, false, _) => 0.000_32,
        (_, _, 60..) => 0.000_32,
        _ => 0.000_25,
    };
    let (stat, tier) = (f32::from(stat), usize::from(level / 10).min(PREY.len() - 1));
    let (armour, passes) = PREY[tier];
    let attack = 0.005 * (stat + 40.0) + coefficient * f32::from(level) * stat;
    let hit = attack * 200.0 / (armour + 240.0) * percent / 100.0;
    passes.map(|p| (1_000.0 * p / 100.0 / hit).clamp(1.0, 2_000.0) as u16)
}

impl GearPref {
    pub(super) fn for_bot(job: u8, seed: u64) -> Self {
        let two_handed = job == 1 && hash(seed, 1).is_multiple_of(2);
        Self {
            job,
            two_handed,
            base: [0; 5],
            worth: [0; 4],
            element: 0,
            archer: false,
            shield: job == 4,
        }
    }

    /// The same choices with the main element of the build's spec.
    pub(super) fn with_spec(self, spec: &str) -> Self {
        let element = match spec {
            "ice" => 1,
            "lightning" => 2,
            _ => 0,
        };
        Self {
            element,
            archer: self.job == 2 && spec == "archer",
            ..self
        }
    }

    /// What a weapon is worth to the build: its attack, and the bonus damage of
    /// its elements (Item_Ext columns 21 fire, 22 glacier, 23 lightning, 24
    /// poison). A mage counts them all with the staff's attack, its main element
    /// a little more; a warrior or rogue gets every element on each
    /// hit, so a fire or poison variant of the same weapon beats the plain one.
    /// Each counts there what it really adds next to the attack (`worth`).
    pub(super) fn weapon_score(&self, catalog: &Catalog, id: u32) -> i32 {
        let attack = super::natural::power(catalog, id).0;
        let element = |column: usize| {
            catalog.item(id).map_or(0, |(_, ext)| {
                ext.map_or(0, |row| integer(row, column).max(0))
            })
        };
        match self.job {
            3 => {
                let main = element(21 + usize::from(self.element));
                attack + main + ((21..25).map(element).sum::<i32>() - main) * 9 / 10
            }
            1 | 2 => {
                let bonus: i32 = (21..25)
                    .zip(self.worth)
                    .map(|(column, worth)| {
                        let worth = if self.worth == [0; 4] {
                            UNKNOWN_WORTH
                        } else {
                            worth
                        };
                        element(column) * i32::from(worth)
                    })
                    .sum();
                // (Rounded up: a little is still better than none.)
                attack + (bonus + 999) / 1_000
            }
            _ => attack,
        }
    }

    /// What a weapon adds in the off hand, in the units of `item_score`: half
    /// its attack but its whole element damage, as the server adds them up.
    pub(super) fn off_hand_score(&self, catalog: &Catalog, id: u32) -> i32 {
        10 * self.weapon_score(catalog, id) - 5 * super::natural::power(catalog, id).0
    }

    /// The same choices with the race's base stats.
    pub(super) fn with_base(self, base: [u8; 5]) -> Self {
        Self { base, ..self }
    }

    /// The same choices at a level: how much element damage counts there. (After
    /// `with_spec` and `with_base`.)
    pub(super) fn at_level(self, level: u8) -> Self {
        let main = if self.job == 2 { 2 } else { 0 };
        let stat = stats(self.base, self.job, level)[main];
        Self {
            worth: element_worth(self.job, self.archer, level.max(1), stat),
            ..self
        }
    }

    /// Whether the character cannot wear the item now but its build will
    /// allow it within five levels (the stats, class and level of that level).
    pub(super) fn grows_into(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        if self.job == 0 || self.base == [0; 5] || catalog.eligible(id, character, level).is_ok() {
            return false;
        }
        (level.saturating_add(1)..=level.saturating_add(5).min(80)).any(|l| {
            let mut later = character.clone();
            later.stats = stats(self.base, self.job, l);
            later.class = class_for((character.class / 100) as u8, self.job, l);
            catalog.eligible(id, &later, l).is_ok()
        })
    }

    /// What the item's stat bonuses are worth to the job, in tenths of a
    /// defence point (Item_Ext columns 30 STR, 31 STA, 32 DEX, 33 INT, 34 CHA,
    /// 35 HP, 36 MP). The weights follow how the server turns stats into power
    /// (see `combat.rs`) and the owner's choice of armour bonuses: a warrior's
    /// STR and a rogue's DEX feed the attack (3 defence points per stat point),
    /// STA 2 for both (owner: two points less of the main stat for four more of
    /// health is a gain); a mage takes STA (2) first,
    /// then CHA (1.5) and INT (1); a priest STA (2.5) and INT (1.5); a flat HP
    /// point 0.1 (0.2 for a priest), a flat MP point 0.2 for a mage and 0.1
    /// for a priest. Stats the job does not use count nothing.
    pub(super) fn stat_score(&self, catalog: &Catalog, id: u32) -> i32 {
        let Some((_, Some(ext))) = catalog.item(id) else {
            return 0;
        };
        let column = |c| integer(ext, c).max(0);
        let (hp, sta) = (column(35), column(31));
        // Owner's armour bonuses: a warrior STR or HP, a rogue DEX, a mage
        // HP (then its magic power, INT only as much as its gear asks), a
        // priest HP and INT (it is a defender, not a striker).
        match self.job {
            1 => 30 * column(30) + 20 * sta + hp,
            2 => 30 * column(32) + 20 * sta + hp,
            3 => 20 * sta + 15 * column(34) + 10 * column(33) + hp + 2 * column(36),
            4 => 25 * sta + 15 * column(33) + 2 * hp + column(36),
            _ => 0,
        }
    }

    /// One score for any item, in tenths of a defence point: attack and
    /// element damage (`weapon_score`) and defence at 10 each, plus the stat
    /// bonuses (`stat_score`). A bonus piece of armour or an accessory is
    /// compared by this, with `significantly_better` as hysteresis. A build
    /// without a job (0) scores attack plus defence only.
    pub(super) fn item_score(&self, catalog: &Catalog, id: u32) -> i32 {
        let mut defence = super::natural::power(catalog, id).1;
        if dead_end_armour(catalog, id) {
            defence = defence * DEAD_END_PERCENT / 100;
        }
        // A priest is a defender: its weapon's attack only decides between equals.
        let (attack_weight, defence_weight) = if self.job == 4 { (1, 15) } else { (10, 10) };
        attack_weight * self.weapon_score(catalog, id)
            + defence_weight * defence
            + self.stat_score(catalog, id)
            + guard_score(catalog, id)
            + self.main_stat_first(catalog, id)
    }

    /// Owner rule: a warrior's STR or a rogue's DEX comes first on an accessory.
    /// One with `MAIN_STAT_LEAST` of it or more beats every one without; among
    /// those the whole score decides. (A point or two is no reason to give up
    /// a belt with STA 6 and HP 50.)
    fn main_stat_first(&self, catalog: &Catalog, id: u32) -> i32 {
        let column = match self.job {
            1 => 30,
            2 => 32,
            _ => return 0,
        };
        match catalog.item(id) {
            Some((row, Some(ext)))
                if (91..=94).contains(&integer(row, 10))
                    && integer(ext, column) >= MAIN_STAT_LEAST =>
            {
                MAIN_STAT_FIRST
            }
            _ => 0,
        }
    }
}

/// See `GearPref::main_stat_first`: from how many points on, and by how much
/// (more than any accessory scores without the stat).
const MAIN_STAT_LEAST: i32 = 3;
const MAIN_STAT_FIRST: i32 = 2_000;

/// What an accessory's resistances (Item_Ext columns 37 to 42) are worth to
/// anybody, in the units of `item_score`: little, but more than nothing. (Those
/// of armour come with bonuses that are weighed by the owner's rules.)
fn guard_score(catalog: &Catalog, id: u32) -> i32 {
    match catalog.item(id) {
        Some((row, Some(ext))) if (91..=94).contains(&integer(row, 10)) => {
            (37..=42).map(|c| integer(ext, c).max(0)).sum()
        }
        _ => 0,
    }
}

/// What the defence of a `dead_end_armour` piece counts for a bot, in percent.
const DEAD_END_PERCENT: i32 = 40;

/// Looted armour without an upgrade grade ("... of Destruction" and "Talia
/// skin", which monsters once dropped by mistake, see `loot_generation`): no
/// anvil recipe raises it or gives it a stat bonus. Owner rule: upgradeable
/// armour is worn instead, and the piece is sold to an NPC, never on a stall.
/// The quest-made versions (extension 300 and up) are ordinary gear.
pub(super) fn dead_end_armour(catalog: &Catalog, id: u32) -> bool {
    id % 1000 < 300
        && catalog.item(id).is_some_and(|(row, _)| {
            matches!(integer(row, 10), 210 | 220 | 230 | 240)
                && integer(row, 36) == 0
                && integer(row, 21) == 2
        })
}

/// Whether the `new` score is a real step above the `worn` one: more than the
/// significance margin (hysteresis, so bots do not swap back and forth).
pub(super) fn significantly_better(new: i32, worn: i32) -> bool {
    i64::from(new) * 100 > i64::from(worn) * (100 + SIGNIFICANT_PERCENT)
}

// ---- Real skills ---------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RealKind {
    Attack,
    Heal,
    /// The priest's Malice (the armour curse of the debuff tree).
    Malice,
    /// The mage's Absolute power (Master 2): a self buff that raises spell
    /// damage. Only a natural mage uses it, and only with the Master 2 scroll
    /// in its bag (an ownership requirement) and a Stone of Mage per cast.
    Power,
    /// The mage's Instantly Magic (15 master points): the next spell has no cast
    /// time and no recast.
    Instant,
    /// A priest's heal of its whole party.
    GroupHeal,
    /// A mage's area spell (only mage parties cast them, `hunt_mages.rs`).
    Area,
}

/// One skill of the skill table a natural bot may use once it has opened it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Real {
    pub id: u32,
    /// Tree of the skill (0 = the base tree, opened by level).
    pub branch: u8,
    pub need: u16,
    pub kind: RealKind,
    pub info: SkillInfo,
    /// The curse of Malice (category, percent of armour left, seconds), or for
    /// Absolute power the buff (category, damage percent, seconds).
    pub curse: Option<(u8, u16, u64)>,
    /// Radius of an area spell (metres); the slow of an ice one is in `curse`.
    pub radius: f32,
}

impl Real {
    /// Opened at this level with these tree points.
    pub(super) fn opened(&self, level: u8, points: &[u8; 9]) -> bool {
        if self.branch == 0 {
            u16::from(level) >= self.need
        } else {
            u16::from(points[usize::from(self.branch)]) >= self.need
        }
    }
}

/// Every plain attack, single-target heal and Malice of the skill table by
/// class, with the table's own mana, cast time, recast time and damage. The
/// 70 to 80 skills a player opens by quest are open to a natural bot by its
/// tree points alone (owner decision); skills fed by scroll items stay out,
/// except the mage's Absolute power (owner decision: only mages use their
/// Master 2 skill, the other classes' are useless for grinding).
pub(super) fn real_skills(spells: &skills::Catalog) -> HashMap<u16, Vec<Real>> {
    let mut out: HashMap<u16, Vec<Real>> = HashMap::new();
    for spell in spells.spells.values() {
        let class = (spell.id / 1000) as u16;
        let branch = (spell.skill_group % 10) as u8;
        if spell.skill_group == 0
            || u32::from(spell.skill_group / 10) != u32::from(class)
            || !(branch == 0 || (5..=8).contains(&branch))
        {
            continue;
        }
        let job = match class % 100 {
            1 | 5 | 6 => 1,
            2 | 7 | 8 => 2,
            3 | 9 | 10 => 3,
            4 | 11 | 12 => 4,
            _ => continue,
        };
        let first = |table: u8| spells.effects.get(&(table, spell.id));
        let mut curse = None;
        let (kind, info) = if job == 4 && matches!(spell.moral, 2 | 6) && spell.types == [3, 0] {
            // A friendly, instant HP heal of one target or of the party.
            let Some(row) = first(3) else { continue };
            let amount = integer(row, 3);
            if integer(row, 2) != 1
                || amount <= 0
                || integer(row, 4) != 0
                || integer(row, 5) >= 2
                || spell.use_item != 0
                || spell.cooldown_ms > 7000
            {
                continue;
            }
            (
                if spell.moral == 6 {
                    RealKind::GroupHeal
                } else {
                    RealKind::Heal
                },
                SkillInfo {
                    extra: 0,
                    hit: None,
                    kind: 3,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: false,
                    arrows: 1,
                    heal: amount as u32,
                    magic: None,
                    percent: 0,
                },
            )
        } else if job == 4 && spell.moral == 7 && spell.types == [4, 0] && spell.id % 1000 == 703 {
            let Some(row) = first(4) else { continue };
            // Category 2 (armour): the share of armour left (column 7) for
            // the duration in seconds (column 3), as a player's Malice.
            if integer(row, 1) != 2 {
                continue;
            }
            curse = Some((
                2u8,
                integer(row, 7).clamp(1, 100) as u16,
                integer(row, 3).max(0) as u64,
            ));
            (
                RealKind::Malice,
                SkillInfo {
                    extra: 0,
                    hit: None,
                    kind: 4,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: false,
                    arrows: 1,
                    heal: 0,
                    magic: None,
                    percent: 0,
                },
            )
        } else if job == 3
            && spell.moral == 10
            && (5..=7).contains(&branch)
            && matches!(spell.types, [3, 0 | 4])
            && spell.use_item == 0
        {
            let Some(row) = first(3).filter(|r| integer(r, 1) > 0 && integer(r, 3) < 0) else {
                continue;
            };
            // Category 6: the share of its speed a monster keeps, for how long.
            curse = first(4)
                .filter(|_| spell.types[1] == 4)
                .filter(|r| integer(r, 1) == 6 && (1..100).contains(&integer(r, 5)))
                .map(|r| (6, integer(r, 5) as u16, integer(r, 3).max(0) as u64));
            (
                RealKind::Area,
                SkillInfo {
                    extra: 0,
                    hit: None,
                    kind: 3,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: spell.flying_effect != 0,
                    arrows: 1,
                    heal: 0,
                    magic: Some(crate::monsters::MagicDamage {
                        element: integer(row, 6).clamp(0, 6) as u8,
                        first: integer(row, 3).unsigned_abs().min(32767) as u16,
                        over_time: 0,
                        duration: 0,
                        charisma: 0,
                        bonus: 0,
                        raw_over_time: false,
                        raw_first: integer(row, 2) == 2,
                    }),
                    percent: 0,
                },
            )
        } else if job == 3 && spell.id % 1000 == 820 && spell.moral == 1 && spell.types == [4, 0] {
            // Category 23, no item.
            if first(4).is_none_or(|row| integer(row, 1) != 23) || spell.use_item != 0 {
                continue;
            }
            (
                RealKind::Instant,
                SkillInfo {
                    extra: 0,
                    hit: None,
                    kind: 4,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: false,
                    arrows: 1,
                    heal: 0,
                    magic: None,
                    percent: 0,
                },
            )
        } else if job == 3 && spell.id % 1000 == 802 && spell.moral == 1 && spell.types == [4, 0] {
            // Absolute power: category 10, damage percent (column 9), seconds.
            let Some(row) = first(4) else { continue };
            if integer(row, 1) != 10 || spell.use_item != 379_065_000 {
                continue;
            }
            curse = Some((
                10u8,
                integer(row, 9).clamp(100, 1000) as u16,
                integer(row, 3).max(0) as u64,
            ));
            (
                RealKind::Power,
                SkillInfo {
                    extra: 0,
                    hit: None,
                    kind: 4,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: false,
                    arrows: 1,
                    heal: 0,
                    magic: None,
                    percent: 0,
                },
            )
        } else if spell.moral == 7
            && (1..=3).contains(&spell.types[0])
            && (spell.use_item == 0 || spell.types[0] == 2)
            && !(job == 3 && spell.types[0] == 1)
        {
            let kind = spell.types[0];
            let Some(row) = first(kind) else { continue };
            let arrows = if kind == 2 {
                integer(row, 5).clamp(1, 5) as u8
            } else {
                1
            };
            let magic = (kind == 3)
                .then_some(row)
                .map(|row| crate::monsters::MagicDamage {
                    element: integer(row, 6).clamp(0, 6) as u8,
                    first: integer(row, 3).min(0).unsigned_abs().min(32767) as u16,
                    over_time: 0,
                    duration: 0,
                    charisma: 0,
                    bonus: 0,
                    raw_over_time: false,
                    raw_first: integer(row, 2) == 2,
                });
            if kind == 3 && magic.is_none_or(|m| m.first == 0) {
                continue;
            }
            // The table's damage share (type 1 and 2 rows: column 3), a volley
            // lands every arrow.
            let percent = if kind == 3 {
                0
            } else {
                (integer(row, 3).clamp(0, 32767) as u16).saturating_mul(u16::from(arrows))
            };
            if kind != 3 && percent == 0 {
                continue;
            }
            (
                RealKind::Attack,
                SkillInfo {
                    extra: if kind == 1 {
                        spells.type1_add_damage.get(&spell.id).copied().unwrap_or(0)
                    } else {
                        0
                    },
                    hit: (kind != 3).then(|| crate::monsters::SkillHit {
                        rate: integer(row, 2).clamp(0, 32767) as u16,
                        // (A few skills never fail, or by their own rate.)
                        relative: match kind {
                            1 => integer(row, 1) == 0,
                            _ => !matches!(integer(row, 1), 1 | 2),
                        },
                    }),
                    kind,
                    mana: spell.mana,
                    cast_ms: spell.cast_ms,
                    cooldown_ms: spell.cooldown_ms,
                    flies: kind == 2 || (kind == 3 && spell.flying_effect != 0),
                    arrows,
                    heal: 0,
                    magic,
                    percent,
                },
            )
        } else {
            continue;
        };
        out.entry(class).or_default().push(Real {
            id: spell.id,
            branch,
            need: spell.required_points,
            kind,
            info,
            curse,
            radius: if kind == RealKind::Area {
                first(3).map_or(0.0, |r| integer(r, 1).max(0) as f32)
            } else {
                0.0
            },
        });
    }
    for list in out.values_mut() {
        list.sort_by_key(|r| (r.need, r.id));
    }
    out
}

/// What a natural bot fights with: its opened attacks (arrow skills only with
/// a bow, melee skills only without), its opened heals and Malice.
pub(super) struct Kit {
    pub attacks: Vec<Skill>,
    pub heals: Vec<Skill>,
    pub malice: Option<(Skill, (u8, u16, u64))>,
    /// A mage's opened Absolute power and its buff (category, damage percent,
    /// seconds).
    pub power: Option<(Skill, (u8, u16, u64))>,
    /// A mage's opened Instantly Magic.
    pub instant: Option<Skill>,
    /// A priest's opened heals of its whole party.
    pub group_heals: Vec<Skill>,
    pub area: Vec<mages::AreaSpell>,
}

pub(super) fn kit(
    config: &Config,
    class: u16,
    level: u8,
    points: &[u8; 9],
    archer: bool,
    job: u8,
) -> Kit {
    kit_of(
        config.real.get(&class).map_or(&[][..], Vec::as_slice),
        level,
        points,
        archer,
        job,
    )
}

/// What a natural bot's hits come to on its present target, to compare its
/// skills (averages; the world rolls the real damage).
pub(super) struct Might {
    /// Its plain hit past the armour.
    pub base: f32,
    pub charisma: u16,
    /// Time between two swings of its weapon.
    pub swing_ms: u64,
}

impl Might {
    pub(super) fn damage(&self, info: &SkillInfo) -> f32 {
        match info.magic {
            Some(m) if m.raw_first => f32::from(m.first),
            Some(m) => {
                f32::from(m.first) * f32::from(self.charisma) / 186.0 * 0.92
                    + f32::from(self.charisma.saturating_sub(86))
            }
            None => self.base * f32::from(info.percent) / 100.0 + f32::from(info.extra),
        }
    }

    /// Damage per second while the skill is off recast.
    fn rate(&self, info: &SkillInfo) -> f32 {
        let time = if info.kind == 1 {
            self.swing_ms
        } else {
            info.cast_ms + CAST_GAP_MS
        };
        self.damage(info) * 1000.0 / time.max(1) as f32
    }
}

/// Time between the end of one spell and the start of the next.
pub(super) const CAST_GAP_MS: u64 = 200;

/// The attack skill of a mage, an assassin or a priest: the one with the most
/// damage for its time among the `ready` ones, `None` when a plain swing does as
/// well. With `spare` (a priest's every other attack: its mana is for heals)
/// only those at a third of the best one's mana or less count.
pub(super) fn best_skill(
    skills: &[Skill],
    ready: &[usize],
    might: &Might,
    swings: bool,
    spare: bool,
) -> Option<usize> {
    let rate = |i: usize| might.rate(&skills[i].info);
    let plain = if swings {
        might.base * 1000.0 / might.swing_ms.max(1) as f32
    } else {
        0.0
    };
    let best = |most: u16| {
        ready
            .iter()
            .copied()
            .filter(|&i| skills[i].info.mana <= most && rate(i) > plain)
            .max_by(|&a, &b| rate(a).total_cmp(&rate(b)))
    };
    let first = best(u16::MAX)?;
    if spare {
        best(skills[first].info.mana / 3)
    } else {
        Some(first)
    }
}

/// The spell a mage casts under Instantly Magic: the hardest hitting one it has
/// mana for, on recast or not.
pub(super) fn instant_spell(skills: &[Skill], mana: u16, might: &Might) -> Option<usize> {
    (0..skills.len())
        .filter(|&i| skills[i].info.kind == 3 && skills[i].info.mana <= mana)
        .max_by(|&a, &b| {
            might
                .damage(&skills[a].info)
                .total_cmp(&might.damage(&skills[b].info))
        })
}

/// The members in need from which a priest heals the whole party at once.
pub(super) const GROUP_HEAL_MEMBERS: usize = 3;

/// The longest recast of a skill a player strikes with again and again.
const FAST_RECAST_MS: u64 = 1_000;

/// The attack skill a warrior strikes with now (owner rule). Its `strong` half
/// of the attacks: the last skill it opened when that one has a recast, else (and
/// between its recasts) the hardest hitting of the fast ones, over and over. The other half saves mana: the hardest hitting
/// skill at a third of the strong one's mana or less, a fast one if it has one,
/// else a plain swing. `ready` are the skills off recast and affordable. The
/// outer `None` means it has no fast skill yet, so any of its few will do.
pub(super) fn warrior_skill(
    skills: &[Skill],
    ready: &[usize],
    strong: bool,
    might: &Might,
) -> Option<Option<usize>> {
    // (Within a class the ids follow the points a skill opens at, the class's
    // own basic skills first.)
    let order = |i: usize| skills[i].id % 1000;
    let fast = |i: usize| skills[i].info.cooldown_ms <= FAST_RECAST_MS;
    let mana = |i: usize| skills[i].info.mana;
    let harm = |i: usize| might.damage(&skills[i].info) as u32;
    let last = (0..skills.len()).max_by_key(|&i| order(i))?;
    let last_fast = (0..skills.len())
        .filter(|&i| fast(i))
        .max_by_key(|&i| order(i))?;
    let ready = ready.iter().copied();
    Some(if strong {
        ready
            .filter(|&i| i == last || fast(i))
            .max_by_key(|&i| (!fast(i), harm(i), std::cmp::Reverse(mana(i))))
    } else {
        let cheap = mana(last).max(mana(last_fast)) / 3;
        ready
            .filter(|&i| mana(i) <= cheap)
            .max_by_key(|&i| (fast(i), harm(i), std::cmp::Reverse(mana(i))))
    })
}

/// Metres within which an archer shoots its volleys, and where it stands to.
pub(super) const VOLLEY_RANGE_M: f32 = 6.0;
pub(super) const VOLLEY_STAND_M: f32 = 3.0;

/// Metres from which an archer with a volley opens on a new monster: a short
/// run is left to its volleys.
pub(super) const OPENING_RANGE_M: [f32; 2] = [8.0, 11.0];

/// How far ahead of its time an archer's stage may fall due (half a tick), so
/// a shot is not held up to the tick after.
pub(super) const ARCHER_GRACE_MS: u64 = 250;

/// Whether the archer has opened a volley (three or five arrows at once).
pub(super) fn has_volley(skills: &[Skill]) -> bool {
    skills.iter().any(|s| s.info.arrows > 1)
}

/// The arrow skill an archer shoots now (owner rule): its strongest single
/// arrow at a distant monster, a volley at one close by. Half of the volleys
/// are the strongest it has, half the cheapest, so its mana lasts. Without the
/// one kind ready it takes the other.
pub(super) fn archer_skill(
    skills: &[Skill],
    ready: &[usize],
    distance: f32,
    strong: bool,
) -> Option<usize> {
    let info = |i: usize| &skills[i].info;
    let single = ready
        .iter()
        .copied()
        .filter(|&i| info(i).arrows <= 1)
        .max_by_key(|&i| (info(i).percent, std::cmp::Reverse(info(i).mana)));
    let volleys = ready.iter().copied().filter(|&i| info(i).arrows > 1);
    let volley = if strong {
        volleys.max_by_key(|&i| info(i).percent)
    } else {
        volleys.min_by_key(|&i| info(i).mana)
    };
    if distance <= VOLLEY_RANGE_M {
        volley.or(single)
    } else {
        single.or(volley)
    }
}

fn kit_of(list: &[Real], level: u8, points: &[u8; 9], archer: bool, job: u8) -> Kit {
    let mut kit = Kit {
        attacks: Vec::new(),
        heals: Vec::new(),
        malice: None,
        power: None,
        instant: None,
        group_heals: Vec::new(),
        area: Vec::new(),
    };
    for real in list {
        if !real.opened(level, points) {
            continue;
        }
        let skill = Skill {
            id: real.id,
            info: real.info,
            ready_at: 0,
        };
        match real.kind {
            RealKind::Heal => kit.heals.push(skill),
            RealKind::GroupHeal => kit.group_heals.push(skill),
            RealKind::Instant => kit.instant = Some(skill),
            RealKind::Area => kit.area.push(mages::AreaSpell {
                skill,
                radius: real.radius,
                slow: real.curse.map(|(_, percent, s)| (percent, s * 1000)),
            }),
            RealKind::Malice => {
                kit.malice = real.curse.map(|c| (skill, c));
            }
            RealKind::Power => {
                kit.power = real.curse.map(|c| (skill, c));
            }
            RealKind::Attack => {
                // A bow shoots, a blade or staff does not.
                let fits = match real.info.kind {
                    2 => archer,
                    1 => !archer,
                    _ => true,
                };
                if fits && (job != 3 || real.info.kind == 3) {
                    kit.attacks.push(skill);
                }
            }
        }
    }
    // The best heals first, as a player reaches for the strongest it has.
    kit.heals.sort_by_key(|s| std::cmp::Reverse(s.info.heal));
    kit
}

/// Buff-tree points a natural priest has (its favours and party buffs follow them).
pub(super) fn buff_points(points: &[u8; 9]) -> u8 {
    points[6]
}

/// Share of a member's health (percent) a heal should bring it to.
const HEAL_TO_PERCENT: u64 = 95;

/// The health percent below which a natural priest heals a member: its own
/// 70-80 % (from its seed), varying by up to 2 points each decision.
pub(super) fn heal_threshold(seed: u64, rng: &mut Rng) -> u32 {
    let own = 70 + (hash(seed, 5) % 11) as i64;
    (own + rng.range(0, 4) as i64 - 2).clamp(70, 80) as u32
}

/// The opened heal to cast on a member at `projected` of `max_hp`: the
/// smallest that brings it to about 95 % or more, else the best one. Only
/// heals that are off recast and affordable count.
pub(super) fn choose_heal(
    heals: &[Skill],
    now: u64,
    mana: u16,
    projected: u32,
    max_hp: u16,
) -> Option<usize> {
    let goal = (u64::from(max_hp) * HEAL_TO_PERCENT).div_ceil(100);
    let need = goal.saturating_sub(u64::from(projected));
    let ready = heals
        .iter()
        .enumerate()
        .filter(|(_, h)| h.ready_at <= now && h.info.mana <= mana);
    ready
        .clone()
        .filter(|(_, h)| u64::from(h.info.heal) >= need)
        .min_by_key(|(_, h)| (h.info.heal, h.info.mana))
        .or_else(|| ready.max_by_key(|(_, h)| h.info.heal))
        .map(|(i, _)| i)
}

/// A bot's stats, tree points, attack ids, heal ids and Malice id (tests).
#[cfg(test)]
pub(crate) type BuildView = ([u8; 5], [u8; 9], Vec<u32>, Vec<u32>, Option<u32>);

#[cfg(test)]
impl Squad {
    /// What a bot fights with: stats, tree points, attack, heal and Malice ids.
    pub(crate) fn build_of(&self, id: u16) -> BuildView {
        let b = &self.brains[Self::slot(id)];
        (
            b.stats.bonus_stats.map(|v| v as u8),
            b.points,
            b.skills.iter().map(|s| s.id).collect(),
            b.heals.iter().map(|s| s.id).collect(),
            b.malice.map(|(s, _)| s.id),
        )
    }

    /// Turns a natural bot into a priest of a race that has the class.
    pub(crate) fn make_priest_for_test(
        &mut self,
        id: u16,
        rules: &crate::characters::CreationRules,
    ) {
        let b = &mut self.brains[Self::slot(id)];
        b.job = 4;
        b.spec = "wrath".into();
        b.race = (1..=14u8)
            .find(|&r| rules.base_stats(r, class_for(b.nation, 4, 1)).is_some())
            .unwrap();
    }

    pub(crate) fn party_of_for_test(&self, id: u16) -> Option<u32> {
        self.brains[Self::slot(id)].party
    }

    /// A natural priest in a party with Malice: casts it, then the recast
    /// blocks it. Returns (first cast, second cast at once, mana paid, curses).
    pub(crate) fn malice_for_test(&mut self, id: u16, now: u64) -> (bool, bool, u16, usize) {
        let b = &mut self.brains[Self::slot(id)];
        let info = SkillInfo {
            extra: 0,
            hit: None,
            kind: 4,
            mana: 40,
            cast_ms: 1500,
            cooldown_ms: 7400,
            flies: false,
            arrows: 1,
            heal: 0,
            magic: None,
            percent: 0,
        };
        b.malice = Some((
            Skill {
                id: 111703,
                info,
                ready_at: 0,
            },
            (2, 70, 30),
        ));
        b.party = Some(1);
        b.supplies.mana = 100;
        let mut curses = Vec::new();
        let mut acts = Acts {
            out: &mut Vec::new(),
            strikes: &mut Vec::new(),
            curses: &mut curses,
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut Default::default(),
            counters: &mut Default::default(),
        };
        // (The chance roll: try until the first cast happens.)
        let mut first = false;
        for _ in 0..200 {
            if b.cast_malice(5, now, 3.0, &mut acts) {
                first = true;
                break;
            }
        }
        let again = (0..200).any(|_| b.cast_malice(5, now + 1000, 3.0, &mut acts));
        let paid = 100 - b.supplies.mana;
        (first, again, paid, acts.curses.len())
    }

    /// An archer of level 60 fights a monster 10 m away for 30 seconds.
    pub(crate) fn check_archer_for_test(&mut self, config: &Config, id: u16, start: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.job = 2;
        b.level = 60;
        b.points = [0; 9];
        b.points[5] = 55;
        b.skills = kit(config, class_for(b.nation, 2, 60), 60, &b.points, true, 2).attacks;
        b.role = Role::Archer;
        b.party = None;
        b.anchor = None;
        b.malice = None;
        b.power = None;
        b.supplies.max_mana = 20_000;
        b.supplies.mana = 20_000;
        assert!(b.volley_archer());
        let mut nat = Box::<NatData>::default();
        nat.bag[0] = crate::starter::Item {
            id: 391_010_000,
            durability: 1,
            count: 1_000,
            flag: 0,
        };
        b.nat = Some(nat);
        let mob = MobView {
            id: 5,
            defence: 100,
            zone: b.zone,
            x: b.x as u16 + 100,
            z: b.z as u16,
            hp: 1_000_000,
            max_hp: 1_000_000,
            level: 60,
            prototype: 1,
            radius: 0.5,
            respawn_seconds: 30,
            chasing: None,
            slowed_until: 0,
            speed: 6.0,
            reach: 3.5,
        };
        b.engage(&config.settings, mob.id, start);
        assert!((8.0..=11.0).contains(&b.stand), "opens at {}", b.stand);
        b.stand = 11.0;
        let (mut out, mut strikes) = (Vec::new(), Vec::new());
        let mut landed = Vec::new();
        for tick in 1..=60u64 {
            config
                .search_budget
                .store(100_000, std::sync::atomic::Ordering::Relaxed);
            let mut acts = Acts {
                out: &mut out,
                strikes: &mut strikes,
                curses: &mut Vec::new(),
                skill_hits: &mut HashSet::new(),
                heals: &mut Vec::new(),
                buffs: &mut Vec::new(),
                reserved: &mut Default::default(),
                counters: &mut Default::default(),
            };
            let step = f32::from(b.speed(&config.settings)) * 0.5;
            b.supplies.pursuit = Some((mob.id, start + tick * 500));
            b.fight(
                config,
                &[&mob],
                &mut HashMap::new(),
                mob.id,
                start + tick * 500,
                step,
                &mut acts,
            );
            for strike in strikes.drain(..) {
                landed.push((tick, strike.power.unwrap().arrows));
            }
        }
        assert_eq!(landed[0].1, 1, "one strong arrow first: {landed:?}");
        assert!(landed[1].0 - landed[0].0 <= 9, "a short run: {landed:?}");
        assert!(landed[1..].iter().all(|&(_, n)| n >= 3), "{landed:?}");
        assert!(
            landed[1..].windows(2).all(|w| w[1].0 - w[0].0 == 3),
            "a volley every 1.5 s: {landed:?}"
        );
        // Low on mana it leaves a gap for a drink instead of drawing on.
        let mut attack = |b: &mut Brain, tick: u64| {
            let mut acts = Acts {
                out: &mut out,
                strikes: &mut strikes,
                curses: &mut Vec::new(),
                skill_hits: &mut HashSet::new(),
                heals: &mut Vec::new(),
                buffs: &mut Vec::new(),
                reserved: &mut Default::default(),
                counters: &mut Default::default(),
            };
            let at = start + tick * 500;
            b.fight(
                config,
                &[&mob],
                &mut HashMap::new(),
                mob.id,
                at,
                0.0,
                &mut acts,
            );
        };
        b.supplies.mana = 5_000;
        assert!((61..=63).any(|tick| {
            attack(b, tick);
            b.cast.is_none()
        }));
        attack(b, 64);
        // A drawn shot whose monster is gone gives back what it cost.
        let left = |b: &Brain| (b.supplies.mana, b.nat.as_ref().unwrap().bag[0].count);
        assert!(b.cast.as_ref().is_some_and(|c| !c.flown), "drawn");
        let info = b.skills[b.cast.as_ref().unwrap().skill].info;
        let before = left(b);
        b.drop_drawn(&mut out);
        assert!(b.cast.is_none());
        assert_eq!(
            left(b),
            (before.0 + info.mana, before.1 + u16::from(info.arrows))
        );
    }

    /// A natural mage with Absolute power opened: no scroll or no stone, no
    /// cast; with both, one cast uses a stone and keeps the scroll, the buff
    /// lasts its seconds and adds spell damage, the recast time blocks the
    /// next one.
    pub(crate) fn check_natural_power(&mut self, config: &Config, id: u16, now: u64) {
        use crate::starter::Item;
        let b = &mut self.brains[Self::slot(id)];
        b.job = 3;
        b.level = 62;
        b.points = [0; 9];
        b.points[8] = 2;
        let class = class_for(b.nation, 3, 62);
        let kit = kit(config, class, 62, &b.points, false, 3);
        assert!(kit.power.is_some(), "opened by 2 master points");
        b.power = kit.power;
        b.nat = Some(Box::default());
        b.supplies.max_mana = 2000;
        b.supplies.mana = 2000;
        let item = |id, count| Item {
            id,
            durability: 1,
            count,
            flag: 0,
        };
        let mut out = Vec::new();
        let mut acts = Acts {
            out: &mut out,
            strikes: &mut Vec::new(),
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut Default::default(),
            counters: &mut Default::default(),
        };
        // Stones without the scroll, and the scroll without stones: no cast.
        b.nat.as_mut().unwrap().bag[0] = item(economy::MAGE_STONE, 5);
        assert!(!b.cast_power(now, &mut acts), "no scroll");
        b.nat.as_mut().unwrap().bag[0] = item(0, 0);
        b.nat.as_mut().unwrap().bag[1] = item(economy::MASTER_SCROLL, 1);
        assert!(!b.cast_power(now, &mut acts), "no stone");
        assert_eq!(b.supplies.mana, 2000);
        // Both: one cast, one stone, the scroll stays, mana by the table.
        b.nat.as_mut().unwrap().bag[0] = item(economy::MAGE_STONE, 5);
        b.nat.as_mut().unwrap().items_dirty = false;
        let (skill, (_, share, seconds)) = b.power.unwrap();
        assert_eq!((skill.id % 1000, skill.info.mana, seconds), (802, 240, 30));
        assert!(b.cast_power(now, &mut acts));
        let nat = b.nat.as_ref().unwrap();
        assert_eq!(nat.count_of(economy::MAGE_STONE), 4);
        assert_eq!(nat.count_of(economy::MASTER_SCROLL), 1);
        assert!(nat.items_dirty, "the bag is saved");
        assert_eq!(b.supplies.mana, 2000 - 240);
        assert_eq!(acts.out.len(), 2, "the real cast stages are shown");
        // Spell hits carry the buff while it lasts, and not after.
        let magic = crate::monsters::MagicDamage {
            element: 1,
            first: 100,
            over_time: 0,
            duration: 0,
            charisma: 0,
            bonus: 0,
            raw_over_time: false,
            raw_first: false,
        };
        b.charisma = 200;
        let bonus = |b: &Brain, at| {
            b.spell_power(100, Some(magic), at)
                .unwrap()
                .magic
                .unwrap()
                .bonus
        };
        assert_eq!(
            u32::from(bonus(b, now + 1)),
            u32::from(share - 100) * 200 / 100
        );
        assert_eq!(bonus(b, now + seconds * 1000), 0);
        // The buff and the recast time block the next cast.
        b.supplies.mana = 2000;
        assert!(!b.cast_power(now + 1_000, &mut acts));
        assert!(!b.cast_power(now + 40_000, &mut acts), "recast not over");
        assert!(b.cast_power(now + 61_000, &mut acts));
        assert_eq!(b.nat.as_ref().unwrap().count_of(economy::MAGE_STONE), 3);
        // Low mana: it keeps a quarter for its spells.
        b.supplies.mana = 600;
        assert!(!b.cast_power(now + 200_000, &mut acts));
        assert_eq!(b.nat.as_ref().unwrap().count_of(economy::MAGE_STONE), 3);
    }

    /// A level 75 mage casts Instantly Magic once its hardest spell is on
    /// recast, and that spell again at once.
    pub(crate) fn check_instant_magic(&mut self, config: &Config, target: &MobView, now: u64) {
        let b = &mut self.brains[0];
        b.job = 3;
        b.level = 75;
        b.role = Role::Caster;
        b.nat = Some(Box::default());
        b.points = skill_points(3, "fire", 75, 1);
        b.refit_kit(config, class_for(b.nation, 3, 75), "fire");
        b.supplies.max_mana = 5000;
        b.supplies.mana = 5000;
        b.charisma = 180;
        let (mut out, mut strikes) = (Vec::new(), Vec::new());
        let mut acts = Acts {
            out: &mut out,
            strikes: &mut strikes,
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut Default::default(),
            counters: &mut Default::default(),
        };
        assert!(!b.cast_instant(target, now, &mut acts), "nothing on recast");
        let hardest = b.skills.iter().position(|s| s.id % 1000 == 570).unwrap();
        b.skills[hardest].ready_at = now + 20_000;
        b.supplies.mana = b.skills[hardest].info.mana;
        assert!(!b.cast_instant(target, now, &mut acts), "mana for both");
        b.supplies.mana = 5000;
        let weak = MobView {
            hp: 10,
            ..target.clone()
        };
        assert!(!b.cast_instant(&weak, now, &mut acts), "nearly dead");
        assert!(b.cast_instant(target, now, &mut acts));
        assert_eq!(b.supplies.mana, 4900);
        let later = b.next_swing;
        assert!(!b.cast_instant(target, later, &mut acts), "once");
        b.attack(config, target, later, 5.0, &mut acts);
        let cast = b.cast.as_ref().unwrap();
        assert_eq!(cast.skill, hardest, "in spite of its recast");
        assert!(cast.impact_at < later + 1_000, "no cast time");
        b.cast = None;
        b.attack(config, target, later + 1_000, 5.0, &mut acts);
        assert_ne!(b.cast.as_ref().unwrap().skill, hardest, "only one spell");
        assert!(
            !b.cast_instant(target, now + 170_000, &mut acts),
            "its recast"
        );
    }

    /// A level 80 priest heals its whole party when three need it, and one
    /// member with a heal of its own.
    pub(crate) fn check_group_heals(&mut self, config: &Config) {
        let ids: Vec<u16> = (0..4).map(|n| HUNTER_FIRST + n).collect();
        let at = self.brains[0].pos();
        self.wait_together(&ids, at);
        for b in &mut self.brains[..4] {
            b.max_hp = 2000;
            b.hp = 900;
        }
        let group = self.party_views().into_values().next().unwrap();
        let b = &mut self.brains[0];
        b.job = 4;
        b.level = 80;
        b.nat = Some(Box::default());
        b.points = skill_points(4, "wrath", 80, 1);
        b.refit_kit(config, class_for(b.nation, 4, 80), "wrath");
        b.supplies.max_mana = 6000;
        b.supplies.mana = 6000;
        let (mut heals, mut reserved) = (Vec::new(), Default::default());
        let mut acts = Acts {
            out: &mut Vec::new(),
            strikes: &mut Vec::new(),
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut heals,
            buffs: &mut Vec::new(),
            reserved: &mut reserved,
            counters: &mut Default::default(),
        };
        assert!(b.heal_step(config, Some(&group), 10_000, &mut acts));
        let cast = b.heal.as_ref().unwrap();
        assert!(cast.group);
        let (done, cost) = (cast.done_at, b.heal_skill(cast).info.mana);
        assert_eq!(b.supplies.mana, 6000 - cost);
        assert_eq!(acts.reserved.projected(&group.members[3]), 900 + 10_000);
        assert!(b.heal_step(config, Some(&group), done, &mut acts));
        let mut healed: Vec<u16> = acts.heals.iter().map(|h| h.0).collect();
        healed.sort_unstable();
        assert_eq!(healed, ids);
        // Two in need: single heals.
        let mut two = group.clone();
        for m in &mut two.members[..2] {
            m.hp = m.max_hp;
        }
        b.hp = b.max_hp;
        *acts.reserved = Default::default();
        assert!(b.heal_step(config, Some(&two), done + 60_000, &mut acts));
        assert!(!b.heal.as_ref().unwrap().group);
    }

    /// Natural priests heal below their own 70-80 %, with the smallest
    /// opened heal that gets the member to ~95 % (else the best), by the
    /// table's mana and recast.
    pub(crate) fn check_natural_heals(&mut self, config: &Config) {
        let ids = [HUNTER_FIRST, HUNTER_FIRST + 1];
        let at = self.brains[0].pos();
        self.wait_together(&ids, at);
        for (i, b) in self.brains[..2].iter_mut().enumerate() {
            b.job = 4;
            b.level = 40;
            b.nat = Some(Box::default());
            b.seed = 100 + i as u64;
            b.max_hp = 1000;
            b.hp = 1000;
            b.heals = [111536, 111527]
                .into_iter()
                .map(|id| Skill {
                    id,
                    info: config.info[&id],
                    ready_at: 0,
                })
                .collect();
        }
        let (big, small) = (
            self.brains[0].heals[0].info.heal,
            self.brains[0].heals[1].info.heal,
        );
        assert!(big > small);
        let group = self.party_views().into_values().next().unwrap();
        let mut now = 0;
        let mut cast = |this: &mut Self, hp: u16, max: u16, mana: u16, ready_at: u64| {
            let b = &mut this.brains[0];
            b.heal = None;
            b.next_heal = 0;
            b.supplies.mana = mana;
            for h in &mut b.heals {
                h.ready_at = ready_at;
            }
            let mut g = group.clone();
            // The priest is full; the other member is hurt.
            g.members[1].hp = hp;
            g.members[1].max_hp = max;
            now += 1;
            let mut reserved = support::Reservations::default();
            let started = this.brains[0].start_heal(config, Some(&g), now + 10, &mut reserved);
            started.then(|| this.brains[0].heal.as_ref().unwrap().skill)
        };
        // The threshold: 69 % always heals, 81 % never (it is 70-80 %).
        for seed in 0..40 {
            self.brains[0].seed = seed;
            assert!(cast(self, 690, 1000, 5000, 0).is_some(), "seed {seed}");
            assert!(cast(self, 810, 1000, 5000, 0).is_none(), "seed {seed}");
        }
        // At 69 % the member lacks 26 % to 95 %. Sized so that the small heal
        // just covers it, the small one (index 1) is chosen.
        let max = (small * 100 / 27) as u16;
        assert_eq!(
            cast(self, (u32::from(max) * 69 / 100) as u16, max, 5000, 0),
            Some(1)
        );
        // Sized so that only the big one covers it: the big one (index 0).
        let max = (big * 100 / 27) as u16;
        assert_eq!(
            cast(self, (u32::from(max) * 69 / 100) as u16, max, 5000, 0),
            Some(0)
        );
        // Even the best cannot reach 95 %: still the best.
        let max = (big * 10).min(60000) as u16;
        assert_eq!(cast(self, 1, max, 5000, 0), Some(0));
        let max = 1000u16;
        // Mana: only what it can pay; nothing when it cannot pay any.
        let cost_small = self.brains[0].heals[1].info.mana;
        let cost_big = self.brains[0].heals[0].info.mana;
        if cost_big > cost_small {
            assert_eq!(cast(self, 10, max, cost_small, 0), Some(1));
        }
        assert_eq!(cast(self, 10, max, cost_small - 1, 0), None);
        // Recast not over: nothing.
        assert_eq!(cast(self, 10, max, 5000, u64::MAX), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::characters::CreationRules;
    use crate::starter::Item;

    fn creation() -> Option<CreationRules> {
        CreationRules::load(&reko_common::game_dir()).ok()
    }

    /// Every race and class the creation rules know, as (race, job, base).
    fn bases(rules: &CreationRules) -> Vec<(u8, u8, [u8; 5])> {
        let mut out = Vec::new();
        for nation in [1u8, 2] {
            for race in 1..=14u8 {
                for job in 1..=4u8 {
                    let class = class_for(nation, job, 1);
                    if let Some(base) = rules.base_stats(race, class) {
                        out.push((race, job, base));
                    }
                }
            }
        }
        out.dedup();
        out
    }

    #[test]
    fn a_master_bot_takes_less_damage_by_its_master_points() {
        let received = |job: u8, level: u8, seed: u64| {
            crate::utility::master_received_percent(
                class_for(1, job, level),
                skill_points(job, "", level, seed)[8],
            )
        };
        for (job, seed) in (1..=3u8).flat_map(|j| (0..20u64).map(move |s| (j, s))) {
            assert_eq!(received(job, 60, seed), 100);
            assert_eq!(received(job, 64, seed), 100);
            assert_eq!(received(job, 65, seed), 90, "Absoluteness");
            let most = if skill_points(job, "", 80, seed)[8] >= 10 {
                85
            } else {
                90
            };
            assert_eq!(received(job, 80, seed), most, "Matchless");
        }
        // A priest's points go to its buffs and heals.
        assert_eq!(received(4, 80, 1), 100);
    }

    #[test]
    fn every_level_of_every_class_spends_at_most_the_points_a_player_has() {
        let Some(rules) = creation() else { return };
        let all = bases(&rules);
        assert!(all.len() >= 4);
        for (_, job, base) in all {
            let mut before = base;
            for level in 1..=80u8 {
                let stats = stats(base, job, level);
                let spent: u32 = stats
                    .iter()
                    .zip(base)
                    .map(|(&s, b)| u32::from(s) - u32::from(b))
                    .sum();
                assert!(spent <= budget(level), "job {job} level {level}");
                // (Below the stat cap every point is spent.)
                if stats.iter().all(|&s| s < 255) {
                    assert_eq!(spent, budget(level), "job {job} level {level}");
                }
                assert!(
                    stats.iter().zip(before).all(|(&s, b)| s >= b),
                    "a stat never falls: job {job} level {level}"
                );
                before = stats;
            }
        }
    }

    #[test]
    fn warrior_and_rogue_hit_their_hp_milestones_and_put_the_rest_in_the_main_stat() {
        let Some(rules) = creation() else { return };
        for (_, job, base) in bases(&rules).into_iter().filter(|b| b.1 <= 2) {
            let main = if job == 1 { STR } else { DEX };
            assert!(stats(base, job, 45)[HP] >= 90 && stats(base, job, 59)[HP] <= 95);
            assert!(stats(base, job, 60)[HP] >= 95);
            // HP stays at the milestone while the main stat takes the rest.
            assert_eq!(stats(base, job, 60)[HP], 95.max(base[HP]));
            let late = stats(base, job, 80);
            assert!(late[main] > 150);
            for stat in [STR, DEX].into_iter().filter(|&s| s != main) {
                assert_eq!(late[stat], base[stat]);
            }
        }
    }

    #[test]
    fn main_stat_stops_at_255_and_the_rest_goes_to_hp() {
        let late = stats([65, 65, 60, 50, 50], 1, 80);
        assert_eq!(late[STR], 255);
        assert_eq!(
            u32::from(late[HP]),
            65 + budget(80) - (255 - 65),
            "the points above the cap"
        );
    }

    /// The +8 mage robes and priest armour need more points than level 45
    /// needs (144 and 158 points; level 45 has 142): these are the real earliest levels.
    #[test]
    fn mage_and_priest_reach_the_chitin_and_shell_armour_requirements() {
        let Some(rules) = creation() else { return };
        for (_, job, base) in bases(&rules).into_iter().filter(|b| b.1 >= 3) {
            let (chitin, shell) = if job == 3 {
                ([0, 0, 0, 160, 104], [0, 0, 0, 160, 120])
            } else {
                ([104, 0, 0, 174, 0], [108, 0, 0, 190, 0])
            };
            let first = first_level_meeting(base, job, chitin).unwrap();
            assert_eq!(first, if job == 3 { 46 } else { 51 }, "job {job} chitin");
            assert!(first > 45, "level 45 has too few points (reported)");
            let robe = first_level_meeting(base, job, shell).unwrap();
            assert!(robe <= 60, "job {job} shell by 60, got {robe}");
            // After the armour: the mage splits the rest, the priest takes HP.
            let late = stats(base, job, 80);
            if job == 3 {
                assert!(late[HP] > base[HP] + 40 && late[MP] > 120);
            } else {
                assert!(late[HP] > base[HP] + 80);
                assert_eq!(late[DEX], base[DEX]);
            }
        }
    }

    #[test]
    fn skill_points_follow_the_player_rules_at_every_level_and_build() {
        for (job, spec) in [
            (1u8, ""),
            (2, "assassin"),
            (2, "archer"),
            (3, "fire"),
            (3, "lightning"),
            (3, "ice"),
            (4, "wrath"),
        ] {
            for seed in [1u64, 2, 3, 99, 12345] {
                let (main, second) = trees(job, spec);
                let mut before = [0u8; 9];
                for level in 1..=80u8 {
                    let p = skill_points(job, spec, level, seed);
                    let total: u32 = p.iter().map(|&v| u32::from(v)).sum();
                    assert_eq!(total, skill_budget(level), "{job} {spec} {level}");
                    assert!(
                        p.iter().zip(before).all(|(&v, b)| v >= b),
                        "points are never taken back"
                    );
                    for &tree in &p[5..=7] {
                        assert!(u32::from(tree) <= u32::from(level), "tree cap");
                    }
                    assert!(
                        u32::from(p[8]) <= u32::from(level.saturating_sub(60)),
                        "master tree only from 61, at most level-60"
                    );
                    assert_eq!(p[1..5], [0; 4]);
                    if job != 4 {
                        assert_eq!(p[7] * u8::from(main != 7 && second != 7), 0);
                        assert_eq!(
                            p[5] + p[6] + p[7],
                            p[main] + p[second],
                            "only the two build trees"
                        );
                    }
                    before = p;
                }
                let late = skill_points(job, spec, 80, seed);
                let end = (late[main], late[second], late[8]);
                match (job, spec) {
                    (1, _) => assert!(matches!(end, (80, 55, 7) | (80, 52, 10)), "{end:?}"),
                    (2, "archer") => assert_eq!(end, (80, 48, 14)),
                    (2, _) => assert_eq!(end, (80, 52, 10)),
                    (3, _) => assert_eq!(end, (80, 47, 15)),
                    _ => assert_eq!((end, late[7]), ((78, 60, 1), 3)),
                }
                if job == 3 {
                    let p = skill_points(job, spec, 62, seed);
                    assert_eq!((p[main], p[second]), (60, 45), "both areas at 62");
                    assert!(skill_points(job, spec, 63, seed)[8] >= 2, "master 2 at 63");
                    assert_eq!(skill_points(job, spec, 75, seed)[8], 15);
                }
            }
        }
        let both = (0..40).map(|s| skill_points(1, "", 80, s)[6]);
        assert_eq!(both.collect::<HashSet<_>>(), HashSet::from([52, 55]));
    }

    #[test]
    fn a_priest_opens_only_malice_of_the_debuff_tree_between_30_and_40() {
        for seed in 0..200u64 {
            let at = malice_level(seed);
            assert!((30..=40).contains(&at));
            assert_eq!(skill_points(4, "wrath", at - 1, seed)[7], 0);
            assert_eq!(skill_points(4, "wrath", at, seed)[7], 2);
            assert_eq!(skill_points(4, "wrath", 80, seed)[7], 3, "never more");
            let p = skill_points(4, "wrath", 80, seed);
            assert!(p[6] >= 60 && p[5] >= 20, "buff main, heal second");
        }
    }

    #[test]
    fn the_spec_odds_are_roughly_the_owners() {
        let mut rng = Rng::new(7);
        let n = 20_000;
        let mut rogue = [0u32; 2];
        let mut mage = [0u32; 3];
        for _ in 0..n {
            match roll_spec(2, &mut rng) {
                "assassin" => rogue[0] += 1,
                _ => rogue[1] += 1,
            }
            match roll_spec(3, &mut rng) {
                "fire" => mage[0] += 1,
                "lightning" => mage[1] += 1,
                _ => mage[2] += 1,
            }
        }
        let share = |c: u32| f64::from(c) * 100.0 / f64::from(n);
        assert!((share(rogue[0]) - 70.0).abs() < 2.0);
        assert!((share(mage[0]) - 80.0).abs() < 2.0);
        assert!((share(mage[1]) - 15.0).abs() < 2.0);
        assert!((share(mage[2]) - 5.0).abs() < 1.5);
    }

    fn heal(amount: u32, mana: u16, ready_at: u64) -> Skill {
        Skill {
            id: 1,
            info: SkillInfo {
                extra: 0,
                hit: None,
                kind: 3,
                mana,
                cast_ms: 1500,
                cooldown_ms: 0,
                flies: false,
                arrows: 1,
                heal: amount,
                magic: None,
                percent: 0,
            },
            ready_at,
        }
    }

    #[test]
    fn the_heal_threshold_stays_in_70_to_80_and_varies() {
        let mut rng = Rng::new(3);
        let mut seen = std::collections::HashSet::new();
        for seed in 0..50u64 {
            for _ in 0..20 {
                let t = heal_threshold(seed, &mut rng);
                assert!((70..=80).contains(&t));
                seen.insert(t);
            }
        }
        assert!(seen.len() >= 9, "natural spread");
        let own: Vec<u32> = (0..20).map(|_| heal_threshold(7, &mut rng)).collect();
        assert!(own.iter().max().unwrap() - own.iter().min().unwrap() <= 4);
    }

    #[test]
    fn the_smallest_heal_that_reaches_95_percent_is_chosen_else_the_best() {
        // 1,000 max HP at 700: 250 missing to 95 %.
        let heals = [
            heal(600, 90, 0),
            heal(260, 40, 0),
            heal(100, 10, 0),
            heal(300, 55, 0),
        ];
        assert_eq!(choose_heal(&heals, 0, 500, 700, 1000), Some(1));
        // At 400 only the 600 heal reaches 95 % (550 needed).
        assert_eq!(choose_heal(&heals, 0, 500, 400, 1000), Some(0));
        // At 100 nothing reaches it: the best heal.
        assert_eq!(choose_heal(&heals, 0, 500, 100, 1000), Some(0));
        // Without the mana for the best, the best it can afford.
        assert_eq!(choose_heal(&heals, 0, 60, 100, 1000), Some(3));
        // Recast not over: skipped; nothing ready, nothing cast.
        let busy = [heal(600, 90, 5000), heal(260, 40, 0)];
        assert_eq!(choose_heal(&busy, 100, 500, 400, 1000), Some(1));
        assert_eq!(choose_heal(&busy, 100, 10, 400, 1000), None);
        // Nearly full: even the smallest heal is the sufficient one.
        assert_eq!(choose_heal(&heals, 0, 500, 940, 1000), Some(2));
    }

    #[test]
    fn every_class_can_wield_its_starter_kit_at_level_one() {
        let Some(rules) = creation() else { return };
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let kit = [
            (1u8, vec![110110000u32, 120150000]),
            (2, vec![110110000]),
            (3, vec![180110000]),
            (4, vec![190250000, 170150000]),
        ];
        for (race, job, base) in bases(&rules) {
            let ch = character(race, 101 + u16::from(job) - 1, stats(base, job, 1));
            for id in kit.iter().find(|k| k.0 == job).map(|k| &k.1).unwrap() {
                let needs = combat.stat_needs(*id).unwrap();
                // (Only the items of the job's own kit count.)
                let own = match job {
                    1 => *id == 120150000 || *id == 110110000,
                    2 => *id == 110110000,
                    _ => true,
                };
                if own && job != 1 {
                    assert!(
                        ch.stats.iter().zip(needs).all(|(&s, n)| i32::from(s) >= n),
                        "job {job} race {race} item {id}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_armour_margin_is_five_percent() {
        assert!(significantly_better(106, 100));
        assert!(!significantly_better(105, 100));
    }

    fn catalogs() -> Option<(crate::combat::Catalog, skills::Catalog)> {
        let game = reko_common::game_dir();
        let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return None;
        }
        let mut combat = crate::combat::Catalog::load(&game, rules).ok()?;
        combat
            .load_requirement_file(include_str!("../../../data/item-requirements.json"))
            .ok()?;
        Some((combat, skills::Catalog::load(&game).ok()?))
    }

    fn character(race: u8, class: u16, stats: [u8; 5]) -> Character {
        Character {
            slot: 0,
            name: "Build".into(),
            race,
            class,
            face: 0,
            hair: 0,
            stats,
        }
    }

    #[test]
    fn bots_refuse_armour_whose_stat_requirements_they_do_not_meet() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let Some(rules) = creation() else { return };
        let base = rules.base_stats(3, 109).unwrap();
        // The +8 Crimson Robe: level 45 stats cannot wear it, level 46 ones can.
        let robe = 265001008;
        let nat = NatData {
            gear: GearPref::for_bot(3, 1),
            ..NatData::default()
        };
        let weak = character(3, 109, stats(base, 3, 45));
        assert!(nat.better_slot(&combat, robe, &weak, 45).is_none());
        assert!(combat.eligible(robe, &weak, 45).is_err());
        let strong = character(3, 109, stats(base, 3, 46));
        assert!(nat.better_slot(&combat, robe, &strong, 46).is_some());
        // Priest +8 Chitin: level 50 refused, level 51 worn.
        let base = rules
            .base_stats(2, 111)
            .or(rules.base_stats(4, 111))
            .unwrap();
        let race = if rules.base_stats(2, 111).is_some() {
            2
        } else {
            4
        };
        let priest = NatData {
            gear: GearPref::for_bot(4, 1),
            ..NatData::default()
        };
        let chitin = 285001008;
        assert!(
            priest
                .better_slot(
                    &combat,
                    chitin,
                    &character(race, 111, stats(base, 4, 50)),
                    50
                )
                .is_none()
        );
        assert!(
            priest
                .better_slot(
                    &combat,
                    chitin,
                    &character(race, 111, stats(base, 4, 51)),
                    51
                )
                .is_some()
        );
    }

    fn pref_seed(job: u8, want: impl Fn(&GearPref) -> bool) -> u64 {
        (0..1000u64)
            .find(|&s| want(&GearPref::for_bot(job, s)))
            .unwrap()
    }

    #[test]
    fn a_quest_choice_goes_to_the_class_own_kind_of_reward() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let nat = |job, archer| NatData {
            gear: GearPref {
                archer,
                ..GearPref::for_bot(job, 1)
            },
            ..NatData::default()
        };
        let (crossbow, cleaver) = (168210003, 111010003);
        assert!(nat(2, true).fits_class(&combat, crossbow));
        assert!(!nat(2, true).fits_class(&combat, cleaver));
        assert!(nat(2, false).fits_class(&combat, cleaver));
        assert!(!nat(2, false).fits_class(&combat, crossbow));
        let shield = combat
            .base_ids()
            .filter(|&id| {
                combat.equip_slot(id, 8)
                    && crate::hunt_bot::natural::power(&combat, id).0 == 0
                    && crate::hunt_bot::natural::power(&combat, id).1 > 0
            })
            .min()
            .unwrap();
        assert!(nat(4, false).fits_class(&combat, shield));
        assert!(!nat(4, false).fits_class(&combat, cleaver));
        assert!(nat(1, false).fits_class(&combat, cleaver));
    }

    #[test]
    fn an_archer_takes_a_bow_over_its_knife_and_only_a_better_bow_after() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let ch = character(2, 107, [255, 255, 255, 255, 255]);
        let mut nat = NatData {
            gear: GearPref {
                archer: true,
                ..GearPref::for_bot(2, 1)
            },
            ..NatData::default()
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        nat.equip[6] = item(110410001);
        let (weak, strong) = (168110002, 168210003);
        assert_eq!(
            nat.better_slot(&combat, weak, &ch, 47),
            Some(6),
            "a bow over a knife"
        );
        nat.equip[6] = item(strong);
        assert_eq!(
            nat.better_slot(&combat, weak, &ch, 47),
            None,
            "never a weaker bow"
        );
        nat.equip[6] = item(weak);
        assert_eq!(
            nat.better_slot(&combat, strong, &ch, 47),
            Some(6),
            "a better bow"
        );
        nat.gear.archer = false;
        assert_eq!(
            nat.better_slot(&combat, strong, &ch, 47),
            None,
            "an assassin takes none"
        );
    }

    #[test]
    fn warriors_choose_one_or_two_handed_and_priests_a_shield() {
        let n = 10_000u64;
        let prefs: Vec<GearPref> = (0..n).map(|s| GearPref::for_bot(1, s)).collect();
        let two = prefs.iter().filter(|p| p.two_handed).count() as f64 / n as f64;
        assert!((two - 0.5).abs() < 0.03);
        assert!(prefs.iter().all(|p| !p.shield));
        assert!((0..500).all(|s| GearPref::for_bot(4, s).shield));
        assert!(
            (0..500).all(|s| !GearPref::for_bot(3, s).shield && !GearPref::for_bot(2, s).shield)
        );

        let Some((combat, _)) = catalogs() else {
            return;
        };
        let ch = character(1, 105, [255, 255, 255, 255, 255]);
        let find = |kind: i32, f: &dyn Fn(&[reko_assets::CellValue]) -> bool| {
            combat.base_ids().filter(|id| id % 1000 == 0).find(|&id| {
                let (row, ext) = combat.item(id).unwrap();
                ext.is_some()
                    && integer(row, 12) == kind
                    && f(row)
                    && combat.eligible(id, &ch, 60).is_ok()
                    && combat.equip_slot(id, if kind == 2 { 8 } else { 6 })
                    && !super::super::is_staff(&combat, id)
            })
        };
        let one = find(1, &|row| integer(row, 15) > 0 && integer(row, 14) <= 1).unwrap();
        let attack = integer(combat.item(one).unwrap().0, 15);
        let both = find(3, &|row| integer(row, 15) > attack && integer(row, 14) <= 1).unwrap();
        let shield = find(2, &|row| integer(row, 22) > 0 && integer(row, 15) == 0).unwrap();
        let two_seed = pref_seed(1, |p| p.two_handed);
        let one_seed = pref_seed(1, |p| !p.two_handed);
        let wearing = |seed, id| {
            let mut nat = NatData {
                gear: GearPref::for_bot(1, seed),
                ..NatData::default()
            };
            nat.equip[6] = Item {
                id: one,
                durability: 100,
                count: 1,
                flag: 0,
            };
            nat.better_slot(&combat, id, &ch, 60)
        };
        assert_eq!(
            wearing(two_seed, both),
            Some(6),
            "a two-hander if it chose one"
        );
        // (A one-handed build takes a two-hander only when it clearly beats
        // both hands: `a_one_handed_warrior_takes_a_two_hander_that_beats_both_hands`.)
        assert_eq!(
            wearing(one_seed, shield),
            Some(8),
            "an empty hand takes a shield"
        );
        let mut big = worn_in(6, both);
        big.gear = GearPref::for_bot(1, two_seed);
        assert_eq!(
            big.better_slot(&combat, shield, &ch, 60),
            None,
            "no shield beside a two-hander"
        );
        // Taking the two-hander puts a worn shield into the bag.
        let mut nat = NatData {
            gear: GearPref::for_bot(1, two_seed),
            ..NatData::default()
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        nat.equip[6] = item(one);
        nat.equip[8] = item(shield);
        nat.bag[0] = item(both);
        assert!(nat.equip_better(&combat, &ch, 60, false));
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (both, 0));
        assert!(nat.bag.iter().any(|i| i.id == shield) && nat.bag.iter().any(|i| i.id == one));
    }

    /// One-handed weapons that fit either hand and that `ch` may wield at
    /// level 60, of one family with three different attacks, weakest first.
    fn dual_weapons(combat: &crate::combat::Catalog, ch: &Character) -> Option<[u32; 3]> {
        let mut by_family: std::collections::BTreeMap<i32, Vec<(i32, u32)>> = Default::default();
        for id in combat.base_ids().filter(|id| id % 1000 == 0) {
            let (row, ext) = combat.item(id).unwrap();
            let attack = super::natural::power(combat, id).0;
            if ext.is_none()
                || integer(row, 12) != 0
                || attack <= 0
                || combat.two_handed(id)
                || is_bow(combat, id)
                || !combat.equip_slot(id, 6)
                || !combat.equip_slot(id, 8)
                || combat.eligible(id, ch, 60).is_err()
            {
                continue;
            }
            by_family
                .entry(integer(row, 10) / 10)
                .or_default()
                .push((attack, id));
        }
        by_family.into_values().find_map(|mut list| {
            list.sort();
            list.dedup_by_key(|(attack, _)| *attack);
            (list.len() >= 3).then(|| [list[0].1, list[1].1, list[2].1])
        })
    }

    #[test]
    fn rogues_and_one_handed_warriors_hold_a_second_weapon_in_the_off_hand() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let rogue = character(1, 108, [255, 255, 255, 255, 255]);
        let Some([a, b, c]) = dual_weapons(&combat, &rogue) else {
            return;
        };
        // Two daggers: the better in the main hand, the other in the off hand.
        let mut nat = NatData {
            gear: GearPref::for_bot(2, 1).with_spec("dagger"),
            ..NatData::default()
        };
        nat.bag[0] = item(a);
        nat.bag[1] = item(b);
        assert!(nat.equip_better(&combat, &rogue, 60, false));
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, a));
        // A better one pushes the old main hand into the off hand.
        nat.bag[2] = item(c);
        assert!(nat.equip_better(&combat, &rogue, 60, false));
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (c, b));
        assert!(
            nat.bag.iter().any(|i| i.id == a),
            "the weakest stays in the bag"
        );
        // Settled: nothing swaps any more.
        assert!(!nat.equip_better(&combat, &rogue, 60, false));
        // A stronger weapon that ended up in the off hand (another family
        // than the main one) is moved to the main hand.
        nat.equip.swap(6, 8);
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, c));
        assert!(nat.equip_better(&combat, &rogue, 60, false));
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (c, b));
        assert!(!nat.equip_better(&combat, &rogue, 60, false));
        // A full bag loses nothing.
        let mut full = NatData {
            gear: GearPref::for_bot(2, 1).with_spec("dagger"),
            ..NatData::default()
        };
        full.equip[6] = item(a);
        full.bag.fill(item(0));
        full.bag[0] = item(b);
        full.equip_better(&combat, &rogue, 60, false);
        let all = |nat: &NatData| {
            let mut ids: Vec<u32> = nat.bag.iter().chain(&nat.equip).map(|i| i.id).collect();
            ids.retain(|&id| id != 0);
            ids.sort();
            ids
        };
        assert_eq!(all(&full), {
            let mut v = vec![a, b];
            v.sort();
            v
        });
        // An archer, a mage and a priest take no off-hand weapon.
        for (job, spec, class) in [(2u8, "archer", 108u16), (3, "fire", 110), (4, "", 112)] {
            let mut other = NatData {
                gear: GearPref::for_bot(job, 1).with_spec(spec),
                ..NatData::default()
            };
            other.equip[6] = item(b);
            let ch = character(1, class, [255, 255, 255, 255, 255]);
            assert_ne!(other.better_slot(&combat, a, &ch, 60), Some(8), "job {job}");
        }
        // A one-handed warrior without a shield build: a weapon in the off hand.
        let warrior = character(1, 106, [255, 255, 255, 255, 255]);
        let plain = pref_seed(1, |p| !p.two_handed);
        let mut nat = NatData {
            gear: GearPref::for_bot(1, plain),
            ..NatData::default()
        };
        nat.equip[6] = item(b);
        nat.bag[0] = item(a);
        if combat.eligible(a, &warrior, 60).is_ok() {
            assert_eq!(nat.better_slot(&combat, a, &warrior, 60), Some(8));
            assert!(nat.equip_better(&combat, &warrior, 60, false));
            assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, a));
        }
        // So does one that prefers two-handers, while it has none.
        let two = pref_seed(1, |p| p.two_handed);
        let mut nat = NatData {
            gear: GearPref::for_bot(1, two),
            ..NatData::default()
        };
        nat.equip[6] = item(b);
        assert_eq!(nat.better_slot(&combat, a, &warrior, 60), Some(8));
        // An empty hand takes a shield; it gives way to a second weapon and
        // does not come back while there is one.
        let shield = combat.base_ids().filter(|id| id % 1000 == 0).find(|&id| {
            let (row, ext) = combat.item(id).unwrap();
            ext.is_some()
                && integer(row, 12) == 2
                && integer(row, 22) > 0
                && integer(row, 15) == 0
                && combat.eligible(id, &warrior, 60).is_ok()
        });
        let Some(shield) = shield else { return };
        for seed in [plain, two] {
            let mut nat = NatData {
                gear: GearPref::for_bot(1, seed),
                ..NatData::default()
            };
            nat.equip[6] = item(b);
            nat.bag[1] = item(shield);
            assert!(nat.equip_better(&combat, &warrior, 60, false));
            assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, shield));
            assert!(!nat.equip_better(&combat, &warrior, 60, false));
            nat.bag[0] = item(a);
            assert!(nat.equip_better(&combat, &warrior, 60, false));
            assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, a));
            assert!(nat.bag.iter().any(|i| i.id == shield));
            assert!(!nat.equip_better(&combat, &warrior, 60, false));
        }
    }

    #[test]
    fn a_one_handed_warrior_takes_a_two_hander_that_beats_both_hands() {
        // Owner report: a warrior with two poor swords put a better two-hander
        // in the bank.
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let warrior = character(1, 106, [255, 255, 255, 255, 255]);
        let Some([a, b, _]) = dual_weapons(&combat, &warrior) else {
            return;
        };
        let pref = GearPref::for_bot(1, pref_seed(1, |p| !p.two_handed));
        let hands = 10 * pref.weapon_score(&combat, b) + 5 * pref.weapon_score(&combat, a);
        let big = combat
            .base_ids()
            .filter(|id| id % 1000 == 0)
            .find_map(|base| {
                (base..base + 10).find(|&id| {
                    combat.item(id).is_some_and(|(_, ext)| ext.is_some())
                        && combat.two_handed(id)
                        && combat.equip_slot(id, 6)
                        && !is_bow(&combat, id)
                        && !super::super::is_staff(&combat, id)
                        && combat.eligible(id, &warrior, 60).is_ok()
                        && significantly_better(10 * pref.weapon_score(&combat, id), hands)
                })
            });
        let Some(big) = big else { return };
        let mut nat = NatData {
            gear: pref,
            ..NatData::default()
        };
        nat.equip[6] = item(b);
        nat.equip[8] = item(a);
        nat.bag[0] = item(big);
        assert!(nat.equip_better(&combat, &warrior, 60, false));
        assert_eq!((nat.equip[6].id, nat.equip[8].id), (big, 0));
        assert!(nat.bag.iter().any(|i| i.id == a) && nat.bag.iter().any(|i| i.id == b));
        // Settled: the swords never come back.
        assert!(!nat.equip_better(&combat, &warrior, 60, false));
    }

    /// Owner report: a poison Stiletto +8 was held over a Mirage Dagger +3 that
    /// hits harder with every skill.
    #[test]
    fn a_level_60_rogue_holds_mirage_daggers_over_the_poison_stiletto_plus_eight() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let (stiletto, mirage) = (110610048, 111110043);
        let rogue = character(1, 107, [60, 110, 220, 60, 60]);
        let gear = GearPref::for_bot(2, 1)
            .with_base([60, 60, 70, 50, 50])
            .at_level(60);
        let hands = |nat: &NatData| (nat.equip[6].id, nat.equip[8].id);
        let mut nat = NatData {
            gear,
            ..NatData::default()
        };
        nat.equip[6] = item(stiletto);
        nat.equip[8] = item(stiletto);
        nat.bag[0] = item(mirage);
        assert!(nat.equip_better(&combat, &rogue, 60, false));
        assert_eq!(hands(&nat), (mirage, stiletto));
        nat.bag[1] = item(mirage);
        assert!(nat.equip_better(&combat, &rogue, 60, false));
        assert_eq!(hands(&nat), (mirage, mirage));
        assert!(!nat.equip_better(&combat, &rogue, 60, false), "settled");
    }

    /// Element damage is worth much to a beginner and little to a level 60, less
    /// where the monsters resist it, and never nothing.
    #[test]
    fn element_damage_counts_less_as_a_fighter_grows() {
        for (job, spec, base) in [
            (1, "warrior", [65, 65, 60, 50, 50]),
            (2, "assassin", [60, 60, 70, 50, 50]),
            (2, "archer", [60, 60, 70, 50, 50]),
        ] {
            let worth = |level| {
                GearPref::for_bot(job, 1)
                    .with_spec(spec)
                    .with_base(base)
                    .at_level(level)
                    .worth
            };
            let (young, grown, old) = (worth(15), worth(40), worth(60));
            for e in 0..4 {
                assert!(young[e] > grown[e] && grown[e] > old[e], "{spec} {e}");
                assert!(old[e] > 0, "{spec} {e}");
            }
            assert!(old.iter().all(|&w| w < 250), "{spec} {old:?}");
        }
    }

    /// The scores put pairs of one-handed weapons in the order of the damage the
    /// server deals with them: the pair a warrior or an assassin picks comes
    /// within 2 percent of the best one.
    #[test]
    fn the_pair_with_the_best_score_deals_the_most_damage() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        for (job, class, base, level) in [
            (1u8, 105u16, [65u8, 65, 60, 50, 50], 40u8),
            (1, 106, [65, 65, 60, 50, 50], 60),
            (2, 107, [60, 60, 70, 50, 50], 40),
            (2, 108, [60, 60, 70, 50, 50], 60),
        ] {
            let pref = GearPref::for_bot(job, 1).with_base(base).at_level(level);
            let who = character(1, class, stats(base, job, level));
            // Every usable plus 3 to 8, plain and with an element.
            let mut ids: Vec<u32> = combat
                .item_ids()
                .filter(|&base| base % 1_000 == 0)
                .flat_map(|base| [3, 5, 8, 23, 25, 28, 33, 35, 38, 43, 45, 48].map(|v| base + v))
                .filter(|&id| {
                    combat.item(id).is_some_and(|(_, ext)| ext.is_some())
                        && super::super::natural::power(&combat, id).0 > 0
                        && !combat.two_handed(id)
                        && !is_bow(&combat, id)
                        && !super::super::is_staff(&combat, id)
                        && combat.equip_slot(id, 6)
                        && combat.equip_slot(id, 8)
                        && (job == 1 || id / 10_000_000 == 11)
                        && combat.eligible(id, &who, level).is_ok()
                })
                .collect();
            ids.sort_unstable();
            ids.dedup();
            // (A spread of them keeps the test short.)
            let step = (ids.len() / 60).max(1);
            let ids: Vec<u32> = ids.into_iter().step_by(step).collect();
            assert!(ids.len() >= 10, "{class}: {} weapons", ids.len());
            let (armour, passes) = PREY[usize::from(level / 10)];
            // The mean hit: skills of the level's mean percent on its monsters.
            let percent = match (job, level) {
                (1, 60) => 190.0,
                (2, 60) => 205.0,
                _ => 150.0,
            };
            let damage = |main: u32, off: u32| {
                let mut gear = [Item::default(); 14];
                for (slot, id) in [(6, main), (8, off)] {
                    gear[slot] = Item {
                        id,
                        durability: 100,
                        count: 1,
                        flag: 0,
                    };
                }
                let progress = crate::progress::Progress {
                    level,
                    ..Default::default()
                };
                let s = combat.calculate(&who, &progress, &gear).unwrap();
                let element: f32 = s
                    .elemental
                    .iter()
                    .zip(passes)
                    .map(|(&e, p)| f32::from(e) * p / 100.0)
                    .sum();
                f32::from(s.attack) * 200.0 / (armour + 240.0) * percent / 100.0 + element
            };
            let mut best = (i32::MIN, 0.0f32);
            let mut most = 0.0f32;
            for &main in &ids {
                for &off in &ids {
                    let score =
                        10 * pref.weapon_score(&combat, main) + pref.off_hand_score(&combat, off);
                    let dealt = damage(main, off);
                    most = most.max(dealt);
                    if score > best.0 {
                        best = (score, dealt);
                    }
                }
            }
            assert!(
                best.1 >= most * 0.98,
                "{class} at {level}: {} of {most}",
                best.1
            );
        }
    }

    /// Owner report: a rogue with two Sword breakers left its quest's Cleaver
    /// in the inn, though the two together hit harder.
    #[test]
    fn a_rogue_judges_every_weapon_by_what_both_hands_add_up_to() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let (breaker, cleaver) = (110810165, 111010043);
        let rogue = character(1, 107, [60, 110, 208, 60, 60]);
        let hands = |nat: &NatData| (nat.equip[6].id, nat.equip[8].id);
        let mut nat = NatData {
            gear: GearPref::for_bot(2, 1),
            ..NatData::default()
        };
        nat.equip[6] = item(breaker);
        nat.equip[8] = item(breaker);
        nat.inn = vec![item(cleaver)];
        nat.retrieve_wearable(&combat, &rogue, 55);
        assert!(nat.equip_better(&combat, &rogue, 55, false));
        assert_eq!(hands(&nat), (cleaver, breaker));
        assert!(!nat.equip_better(&combat, &rogue, 55, false), "settled");
        let bagged = nat.bag.iter().filter(|i| i.id == breaker).count();
        assert_eq!(bagged, 1, "nothing is lost");
        // Any other weapon (a quest's, a shop's) is wanted exactly when the best
        // pair with it adds up to more, and goes into that hand.
        let pref = nat.gear;
        let total = |main: u32, off: u32| {
            10 * pref.weapon_score(&combat, main) + pref.off_hand_score(&combat, off)
        };
        let now = total(cleaver, breaker);
        let (mut left, mut right) = (0, 0);
        for id in combat.item_ids().filter(|&id| {
            id / 10_000_000 == 11
                && !combat.two_handed(id)
                && combat.equip_slot(id, 6)
                && combat.equip_slot(id, 8)
                && super::super::natural::power(&combat, id).0 > 0
                && combat.eligible(id, &rogue, 55).is_ok()
        }) {
            let main = total(id, breaker).max(total(id, cleaver));
            let off = total(cleaver, id).max(total(breaker, id));
            match nat.better_slot(&combat, id, &rogue, 55) {
                None => assert!(main.max(off) <= now, "{id}"),
                Some(slot) => {
                    assert!(main.max(off) > now, "{id}");
                    if main != off {
                        assert_eq!(slot, if main > off { 6 } else { 8 }, "{id}");
                    }
                    *(if slot == 6 { &mut right } else { &mut left }) += 1;
                }
            }
        }
        assert!(left > 0 && right > 0, "{left} {right}");
        // Whatever it carries, the hands end as the best of all pairs.
        let ids = [110810165, 111010043, 111010003, 110610167, 110410045];
        for skip in 0..ids.len() {
            let mut nat = NatData {
                gear: GearPref::for_bot(2, 1),
                ..NatData::default()
            };
            let has: Vec<u32> = (0..ids.len())
                .filter(|&i| i != skip)
                .map(|i| ids[i])
                .collect();
            for (n, &id) in has.iter().enumerate() {
                nat.bag[n] = item(id);
            }
            nat.equip_better(&combat, &rogue, 55, false);
            let pref = nat.gear;
            let total = |main: u32, off: u32| {
                10 * pref.weapon_score(&combat, main) + pref.off_hand_score(&combat, off)
            };
            let usable: Vec<u32> = has
                .into_iter()
                .filter(|&id| combat.eligible(id, &rogue, 55).is_ok())
                .collect();
            let best = usable
                .iter()
                .flat_map(|&a| usable.iter().map(move |&b| (a, b)))
                .filter(|(a, b)| a != b)
                .map(|(a, b)| total(a, b))
                .max()
                .unwrap();
            let (main, off) = hands(&nat);
            assert_eq!(total(main, off), best);
        }
    }

    /// Owner rule: a priest's weapon is the one that defends best.
    #[test]
    fn a_priest_takes_the_weapon_that_defends_best_whatever_its_attack() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let priest = character(1, 111, [255; 5]);
        let pref = GearPref::for_bot(4, 1);
        let weapons: Vec<u32> = combat
            .item_ids()
            .filter(|&id| {
                !combat.two_handed(id)
                    && !is_bow(&combat, id)
                    && combat.equip_slot(id, 6)
                    && super::super::natural::power(&combat, id).0 > 0
                    && combat.eligible(id, &priest, 60).is_ok()
            })
            .collect();
        let defends =
            |id| 15 * super::super::natural::power(&combat, id).1 + pref.stat_score(&combat, id);
        let attack = |id| super::super::natural::power(&combat, id).0;
        // One that defends clearly better and hits clearly softer.
        let (guard, blade) = weapons
            .iter()
            .flat_map(|&a| weapons.iter().map(move |&b| (a, b)))
            .find(|&(a, b)| {
                defends(a) > defends(b) + 100
                    && attack(a) + 5 < attack(b)
                    && attack(b) < attack(a) + 50
            })
            .expect("a defensive weapon and a stronger one");
        let mut nat = NatData {
            gear: pref,
            ..NatData::default()
        };
        nat.equip[6].id = blade;
        assert_eq!(nat.better_slot(&combat, guard, &priest, 60), Some(6));
        nat.equip[6].id = guard;
        assert_eq!(nat.better_slot(&combat, blade, &priest, 60), None);
    }

    #[test]
    fn a_warrior_goes_back_to_two_one_handed_weapons_that_beat_its_two_hander() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let warrior = character(1, 106, [255, 255, 255, 255, 255]);
        let usable = |two: bool| -> Vec<u32> {
            combat
                .base_ids()
                .filter(|id| id % 1000 == 0)
                .flat_map(|base| [base, base + 5])
                .filter(|&id| {
                    combat.item(id).is_some_and(|(_, ext)| ext.is_some())
                        && combat.two_handed(id) == two
                        && combat.equip_slot(id, 6)
                        && (two || combat.equip_slot(id, 8))
                        && !is_bow(&combat, id)
                        && !super::super::is_staff(&combat, id)
                        && super::super::natural::power(&combat, id).0 > 0
                        && combat.eligible(id, &warrior, 60).is_ok()
                })
                .collect()
        };
        let (ones, twos) = (usable(false), usable(true));
        for two_handed in [false, true] {
            let pref = GearPref::for_bot(1, pref_seed(1, |p| p.two_handed == two_handed));
            let score = |id| pref.weapon_score(&combat, id);
            // A two-hander stronger than either weapon, weaker than both.
            let (a, b, weak) = ones
                .iter()
                .flat_map(|&b| ones.iter().map(move |&a| (a, b)))
                .filter(|&(a, b)| score(a) < score(b))
                .find_map(|(a, b)| {
                    let hands = 10 * score(b) + pref.off_hand_score(&combat, a);
                    twos.iter()
                        .find(|&&t| {
                            score(t) > score(b) && significantly_better(hands, 10 * score(t))
                        })
                        .map(|&t| (a, b, t))
                })
                .expect("a two-hander between one weapon and the pair");
            // Both in the inn: the visit takes them out and wears them.
            let mut nat = NatData {
                gear: pref,
                ..NatData::default()
            };
            nat.equip[6] = item(weak);
            nat.inn = vec![item(a), item(b)];
            assert!(!nat.equip_better(&combat, &warrior, 60, false));
            let slots = nat
                .best_hands(
                    &combat,
                    &warrior,
                    60,
                    super::super::natural::Stores::Inn,
                    None,
                )
                .unwrap();
            assert_eq!(slots.len(), 2);
            nat.retrieve_wearable(&combat, &warrior, 60);
            assert!(nat.equip_better(&combat, &warrior, 60, false));
            assert_eq!((nat.equip[6].id, nat.equip[8].id), (b, a));
            assert!(nat.bag.iter().any(|i| i.id == weak));
            // Settled: the two-hander never comes back.
            assert!(!nat.equip_better(&combat, &warrior, 60, false));
            // One of them alone does not beat it.
            let mut nat = NatData {
                gear: pref,
                ..NatData::default()
            };
            nat.equip[6] = item(weak);
            nat.bag[0] = item(b);
            assert!(!nat.equip_better(&combat, &warrior, 60, false));
        }
    }

    /// No staff names a class, and a Wood Staff hits harder than the first sword: only a
    /// mage takes it, and a warrior that holds one goes back to its sword.
    #[test]
    fn only_a_mage_holds_a_staff() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        const STAFF: u32 = 180_110_001;
        const SWORD: u32 = 120_150_001;
        let item = |id| Item {
            id,
            count: 1,
            durability: 5000,
            ..Item::default()
        };
        let warrior = character(1, 101, [90; 5]);
        assert!(combat.eligible(STAFF, &warrior, 20).is_ok());
        for job in [1u8, 2, 4] {
            let ch = character(1, 100 + u16::from(job), [90; 5]);
            let mut nat = NatData {
                gear: GearPref::for_bot(job, 1),
                ..NatData::default()
            };
            assert_eq!(nat.better_slot(&combat, STAFF, &ch, 20), None);
            nat.bag[0] = item(STAFF);
            nat.equip_better(&combat, &ch, 20, false);
            assert_ne!(nat.equip[6].id, STAFF, "job {job}");
        }
        let mut nat = NatData {
            gear: GearPref::for_bot(1, 1),
            ..NatData::default()
        };
        nat.equip[6] = item(STAFF);
        nat.bag[0] = item(SWORD);
        assert!(nat.equip_better(&combat, &warrior, 20, false));
        assert_eq!(nat.equip[6].id, SWORD);
        assert!(nat.bag.iter().any(|i| i.id == STAFF), "nothing is lost");
        let mage = character(1, 103, [90; 5]);
        let mut nat = NatData {
            gear: GearPref::for_bot(3, 1),
            ..NatData::default()
        };
        nat.bag[0] = item(STAFF);
        assert!(nat.equip_better(&combat, &mage, 20, false));
        assert_eq!(nat.equip[6].id, STAFF);
    }

    /// Staffs a level-80 mage may wield: (id, attack, [fire, glacier, lightning]).
    fn mage_staffs(combat: &crate::combat::Catalog, ch: &Character) -> Vec<(u32, i32, [i32; 3])> {
        let mut out: Vec<(u32, i32, [i32; 3])> = Vec::new();
        for base in combat.base_ids().filter(|id| id % 1000 == 0) {
            for id in base..base + 300 {
                let Some((_, Some(ext))) = combat.item(id) else {
                    continue;
                };
                if !combat.two_handed(id)
                    || !combat.equip_slot(id, 6)
                    || is_bow(combat, id)
                    || combat.eligible(id, ch, 80).is_err()
                {
                    continue;
                }
                let entry = (
                    id,
                    super::natural::power(combat, id).0,
                    [21, 22, 23].map(|c| integer(ext, c).max(0)),
                );
                if !out.iter().any(|o| (o.1, o.2) == (entry.1, entry.2)) {
                    out.push(entry);
                }
            }
        }
        out
    }

    /// A staff the fire-main mage scores above another one that the
    /// glacier-main mage scores below it: (fire pick, glacier pick).
    fn fire_and_ice_picks(staffs: &[(u32, i32, [i32; 3])]) -> Option<(u32, u32)> {
        for a in staffs {
            for b in staffs {
                let score = |s: &(u32, i32, [i32; 3]), main: usize| {
                    let all: i32 = s.2.iter().sum();
                    s.1 + s.2[main] + (all - s.2[main]) * 9 / 10
                };
                if score(a, 0) > score(b, 0) && score(a, 1) < score(b, 1) {
                    return Some((a.0, b.0));
                }
            }
        }
        None
    }

    #[test]
    fn a_mage_takes_the_staff_with_the_most_attack_and_element_damage_together() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let ch = character(3, 109, [60, 60, 255, 255, 60]);
        let staffs = mage_staffs(&combat, &ch);
        assert!(
            !staffs.is_empty(),
            "the catalog has staffs a mage may wield"
        );
        let item = |id| Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        // Nothing in hand: any staff is taken, with no shield beside it.
        let mut bare = NatData {
            gear: GearPref::for_bot(3, 1).with_spec("fire"),
            ..NatData::default()
        };
        assert_eq!(bare.better_slot(&combat, staffs[0].0, &ch, 80), Some(6));
        bare.bag[0] = item(staffs[0].0);
        assert!(bare.equip_better(&combat, &ch, 80, false));
        assert_eq!(bare.equip[6].id, staffs[0].0);
        assert_eq!(bare.equip[8].id, 0);
        // Fire main: of two staffs alike the one with fire, the other for glacier.
        let (fire_pick, ice_pick) = fire_and_ice_picks(&staffs).expect("a fire/glacier trade-off");
        let wear = |spec: &str, worn: u32, offer: u32| {
            let nat = NatData {
                gear: GearPref::for_bot(3, 1).with_spec(spec),
                equip: {
                    let mut e = [Item::default(); 14];
                    e[6] = item(worn);
                    e
                },
                ..NatData::default()
            };
            nat.better_slot(&combat, offer, &ch, 80)
        };
        assert_eq!(wear("fire", ice_pick, fire_pick), Some(6));
        assert_eq!(wear("fire", fire_pick, ice_pick), None);
        assert_eq!(wear("ice", fire_pick, ice_pick), Some(6));
        assert_eq!(wear("ice", ice_pick, fire_pick), None);
        // Other jobs keep refusing a two-hander they did not choose.
        let priest = NatData {
            gear: GearPref::for_bot(4, 1),
            ..NatData::default()
        };
        assert_eq!(priest.better_slot(&combat, fire_pick, &ch, 80), None);
    }

    fn worn_in(slot: usize, id: u32) -> NatData {
        let mut nat = NatData::default();
        nat.equip[slot] = Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
        nat
    }

    /// The Rogue Chitin pauldron +5 (defence 110, no stats) against the Royal
    /// Knight Pauldron (defence 94, DEX 7, HP 30): the owner's report.
    #[test]
    fn a_rogue_takes_the_dex_pauldron_over_the_plain_plus_five() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let (plus5, royal) = (245001005, 245001290);
        let ch = character(1, 107, [60, 110, 180, 60, 60]);
        let mut nat = worn_in(4, plus5);
        nat.gear = GearPref::for_bot(2, 1);
        assert_eq!(nat.gear.stat_score(&combat, plus5), 0);
        assert_eq!(nat.gear.stat_score(&combat, royal), 7 * 30 + 30);
        let eligible = combat.eligible(royal, &ch, 47);
        assert!(eligible.is_ok(), "{eligible:?}");
        assert_eq!(nat.better_slot(&combat, royal, &ch, 47), Some(4));
        // Worn the other way round it is kept.
        nat.equip[4].id = royal;
        assert_eq!(nat.better_slot(&combat, plus5, &ch, 47), None);
        // A warrior values neither stat: only the defence counts, so the +5 wins.
        let mut warrior = worn_in(4, royal);
        warrior.gear = GearPref::for_bot(1, 1);
        assert!(warrior.gear.item_score(&combat, plus5) > warrior.gear.item_score(&combat, royal));
    }

    #[test]
    fn a_large_defence_gap_still_wins_over_stats() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let rogue = GearPref::for_bot(2, 1);
        // Royal pauldron (94 defence, 7 DEX, 30 HP) against a plain piece of the
        // same slot with 40 % more defence and nothing else. The stats are worth
        // about a quarter of this piece's defence, so a smaller gap does not win.
        let royal = rogue.item_score(&combat, 245001290);
        let plain = 10 * (94 * 140 / 100);
        assert!(significantly_better(plain, royal));
        assert!(!significantly_better(10 * 94, royal));
        // And the margin stops a swap back and forth.
        assert!(!significantly_better(royal, royal));
    }

    #[test]
    fn a_warrior_prefers_strength_and_a_mage_intelligence() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let (warrior, rogue, mage) = (
            GearPref::for_bot(1, 1),
            GearPref::for_bot(2, 1),
            GearPref::for_bot(3, 1),
        );
        // Accessories with a pure stat: ring 310610010 (STR 10), 310610030 (DEX
        // 10), 310610040 (INT 10).
        let (str_ring, dex_ring, int_ring) = (310610010, 310610030, 310610040);
        assert!(warrior.item_score(&combat, str_ring) > warrior.item_score(&combat, dex_ring));
        assert!(rogue.item_score(&combat, dex_ring) > rogue.item_score(&combat, str_ring));
        assert!(mage.item_score(&combat, int_ring) > mage.item_score(&combat, str_ring));
        let ch = character(1, 105, [255; 5]);
        let slots: Vec<usize> = (0..14)
            .filter(|&s| combat.equip_slot(str_ring, s))
            .collect();
        let mut nat = worn_in(slots[0], dex_ring);
        nat.gear = warrior;
        for &s in &slots {
            nat.equip[s] = nat.equip[slots[0]];
        }
        assert!(nat.better_slot(&combat, str_ring, &ch, 60).is_some());
        for &s in &slots {
            nat.equip[s].id = str_ring;
        }
        assert_eq!(nat.better_slot(&combat, dex_ring, &ch, 60), None);
    }

    #[test]
    fn a_melee_weapon_with_element_damage_beats_the_plain_one() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        // Same attack (36), the second adds element damage (+10 in all).
        let (plain, element) = (190610001, 190610041);
        let rogue = GearPref::for_bot(2, 1);
        assert!(rogue.weapon_score(&combat, element) > rogue.weapon_score(&combat, plain));
        assert_eq!(
            GearPref::for_bot(0, 1).weapon_score(&combat, element),
            GearPref::for_bot(0, 1).weapon_score(&combat, plain)
        );
    }

    /// Owner rule: a strong single arrow from afar, volleys close by.
    #[test]
    fn an_archer_shoots_one_strong_arrow_from_afar_and_volleys_close_by() {
        let Some((_, spells)) = catalogs() else {
            return;
        };
        let real = real_skills(&spells);
        let skills = |tree: u8, level: u8| {
            let mut points = [0u8; 9];
            points[5] = tree;
            kit_of(&real[&107], level, &points, true, 2).attacks
        };
        let pick = |skills: &[Skill], mana: u16, distance: f32, strong: bool| {
            let ready: Vec<usize> = (0..skills.len())
                .filter(|&i| skills[i].info.mana <= mana)
                .collect();
            archer_skill(skills, &ready, distance, strong).map(|i| skills[i].id)
        };
        let kit = skills(45, 50);
        assert!(has_volley(&kit) && !has_volley(&skills(10, 20)));
        assert_eq!(pick(&kit, 9_999, 15.0, true), Some(107540), "arc shot");
        assert_eq!(pick(&kit, 9_999, 3.0, true), Some(107515), "three arrows");
        let late = skills(55, 60);
        assert_eq!(pick(&late, 9_999, 3.0, true), Some(107555), "five arrows");
        assert_eq!(pick(&late, 9_999, 3.0, false), Some(107515), "saves mana");
        // Short of mana, or before its first volley: a single arrow.
        assert!(pick(&kit, 20, 3.0, true).is_some_and(|id| id != 107515));
        assert!(pick(&skills(10, 20), 9_999, 3.0, true).is_some());
        assert_eq!(archer_skill(&[], &[], 3.0, true), None);
    }

    /// Owner rule: main stat and health together beat a little more main stat.
    #[test]
    fn an_accessory_is_judged_by_its_main_stat_and_its_health_together() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        for (job, quest, plain) in [
            (1u8, 910_162_272u32, 330_150_006u32), // STR 5, STA 4 over STR 6
            (1, 910_154_112, 310_150_006),         // STR 4, STA 3 over STR 6
            (2, 910_155_113, 310_110_025),         // DEX 4, STA 3 over DEX 5
            (3, 910_161_271, 330_150_014),         // STA 5, CHA 4 over STA 4
        ] {
            let pref = GearPref::for_bot(job, 1);
            assert!(
                pref.item_score(&combat, quest) > pref.item_score(&combat, plain),
                "job {job}: {quest} over {plain}"
            );
        }
    }

    /// Owner rule: the stat of the job first, whatever else another one gives.
    #[test]
    fn an_accessory_with_the_main_stat_of_the_job_comes_first() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        for (job, first, other) in [
            (2u8, 310_110_023u32, 310_110_105u32), // DEX 3 over STR 5, STA 5 (Platinum)
            (2, 310_110_023, 310_150_107),         // DEX 3 over STA 10
            (2, 910_155_113, 310_110_105),         // the quest earring over Platinum
            (1, 330_110_003, 330_110_015),         // STR 3 over STA 5
            (2, 910_160_118, 340_110_022),         // STA 6, HP 50 over a mere DEX 2
            (4, 310_110_016, 310_110_025),         // a priest: STA 6 over DEX 5
        ] {
            let pref = GearPref::for_bot(job, 1);
            assert!(
                pref.item_score(&combat, first) > pref.item_score(&combat, other),
                "job {job}: {first} over {other}"
            );
        }
        // No accessory without the stat reaches those that have it.
        for job in [1u8, 2] {
            let pref = GearPref::for_bot(job, 1);
            let column = if job == 1 { 30 } else { 32 };
            for base in combat.base_ids() {
                let Some((row, _)) = combat.item(base) else {
                    continue;
                };
                if !(91..=94).contains(&integer(row, 10)) {
                    continue;
                }
                for ext in combat.extension_rows(integer(row, 1) as u8) {
                    let id = base + integer(ext, 0) as u32 % 1000;
                    if integer(ext, column) < MAIN_STAT_LEAST {
                        assert!(pref.item_score(&combat, id) < MAIN_STAT_FIRST, "{id}");
                    }
                }
            }
        }
    }

    /// Owner rule: no mix of skills; the last one opened when it is a fast one,
    /// else that one and the best fast one between its recasts.
    #[test]
    fn a_warrior_strikes_with_its_last_skill_and_the_best_fast_one_between() {
        let Some((_, mut spells)) = catalogs() else {
            return;
        };
        // (Its flat damage comes from the save.)
        spells.type1_add_damage.insert(105_560, 150);
        let real = real_skills(&spells);
        let skills = |tree: u8, level: u8| {
            let mut points = [0u8; 9];
            points[5] = tree;
            kit_of(&real[&105], level, &points, false, 1).attacks
        };
        let might = Might {
            base: 100.0,
            charisma: 0,
            swing_ms: 1_100,
        };
        let pick = |skills: &[Skill], able: &dyn Fn(&Skill) -> bool| {
            let ready: Vec<usize> = (0..skills.len()).filter(|&i| able(&skills[i])).collect();
            let id = |strong| {
                warrior_skill(skills, &ready, strong, &might).map(|p| p.map(|i| skills[i].id))
            };
            (id(true), id(false))
        };
        let hoodwink = Some(Some(105505));
        // Cleave (45 points) is fast: always it, the next hardest one without the mana.
        let cleave = skills(45, 55);
        assert_eq!(pick(&cleave, &|_| true), (Some(Some(105545)), hoodwink));
        assert_eq!(
            pick(&cleave, &|s| s.info.mana <= 120),
            (Some(Some(105525)), hoodwink)
        );
        // Thrust (55 points) hits less for more mana: Cleave stays.
        assert_eq!(pick(&skills(55, 58), &|_| true).0, Some(Some(105545)));
        // Multiple shock (40 points) recasts for 3 seconds: Carving goes between.
        let shock = skills(40, 50);
        assert_eq!(pick(&shock, &|_| true), (Some(Some(105540)), hoodwink));
        assert_eq!(
            pick(&shock, &|s| s.id != 105540),
            (Some(Some(105525)), hoodwink)
        );
        // Sword dancing (300 mana) alternates with Carving (90, double damage).
        assert_eq!(
            pick(&skills(60, 60), &|_| true),
            (Some(Some(105560)), Some(Some(105525)))
        );
        // Out of mana it swings; nothing slow is used instead.
        assert_eq!(pick(&shock, &|_| false), (Some(None), Some(None)));
        assert_eq!(pick(&shock, &|s| s.id == 105530).0, Some(None));
        // Without a fast skill yet, any will do.
        assert_eq!(pick(&skills(0, 10), &|_| true), (None, None));
        assert_eq!(warrior_skill(&[], &[], true, &might), None);
    }

    /// The other classes take the most damage for their time.
    #[test]
    fn a_bot_attacks_with_the_skill_that_does_the_most_damage_for_its_time() {
        let Some((_, mut spells)) = catalogs() else {
            return;
        };
        spells.type1_add_damage.insert(107_640, 300);
        let real = real_skills(&spells);
        let skills = |class: u16, job: u8, tree: usize, points: u8| {
            let mut all = [0u8; 9];
            all[tree] = points;
            kit_of(&real[&class], 60, &all, false, job).attacks
        };
        let might = Might {
            base: 200.0,
            charisma: 100,
            swing_ms: 1_100,
        };
        let pick = |skills: &[Skill], swings: bool, spare: bool, able: &dyn Fn(&Skill) -> bool| {
            let ready: Vec<usize> = (0..skills.len()).filter(|&i| able(&skills[i])).collect();
            best_skill(skills, &ready, &might, swings, spare).map(|i| skills[i].id)
        };
        // An assassin: Spike, then Thrust, then Cut (200 + 300) before Pierce.
        let rogue = skills(107, 2, 6, 55);
        assert_eq!(pick(&rogue, true, false, &|_| true), Some(107_655));
        assert_eq!(
            pick(&rogue, true, false, &|s| s.id < 107_655),
            Some(107_635)
        );
        assert_eq!(
            pick(&rogue, true, false, &|s| s.id < 107_655 && s.id != 107_635),
            Some(107_640)
        );
        // A skill no better than a swing is left alone, and none is no attack.
        assert_eq!(
            pick(&rogue, true, false, &|s| s.info.percent == 100
                && s.info.extra == 0),
            None
        );
        assert_eq!(pick(&rogue, true, false, &|_| false), None);
        // A mage: its strong fast spell again and again, never the beginner's
        // while it has that.
        let mage = skills(109, 3, 5, 56);
        assert_eq!(pick(&mage, false, false, &|_| true), Some(109_556));
        // A priest's every other attack costs a third of its best at most.
        let priest = skills(111, 4, 6, 51);
        let (best, spare) = (
            pick(&priest, true, false, &|_| true).unwrap(),
            pick(&priest, true, true, &|_| true),
        );
        let mana = |id: u32| priest.iter().find(|s| s.id == id).unwrap().info.mana;
        assert_eq!(best, 111_650);
        assert!(
            spare.is_some_and(|id| mana(id) * 3 <= mana(best)),
            "{spare:?}"
        );
    }

    #[test]
    fn natural_bots_use_only_opened_skills_with_the_tables_own_numbers() {
        let Some((_, spells)) = catalogs() else {
            return;
        };
        let real = real_skills(&spells);
        let list = &real[&105];
        // Warrior at level 30 with 20 attack-tree points: attack skills up to 20.
        let mut points = [0u8; 9];
        points[5] = 20;
        let kit = kit_of(list, 30, &points, false, 1);
        assert!(!kit.attacks.is_empty());
        for skill in &kit.attacks {
            let real = list.iter().find(|r| r.id == skill.id).unwrap();
            assert!(real.need <= 20, "skill {} needs {}", skill.id, real.need);
            assert!(real.branch == 0 || real.branch == 5, "only the opened tree");
            let spell = &spells.spells[&skill.id];
            assert_eq!(
                (skill.info.mana, skill.info.cast_ms, skill.info.cooldown_ms),
                (spell.mana, spell.cast_ms, spell.cooldown_ms)
            );
            assert!(skill.info.percent > 0, "the table's damage share");
        }
        assert!(kit.attacks.iter().any(|s| s.id == 105515));
        assert!(
            !kit.attacks.iter().any(|s| s.id == 105520 + 40),
            "p60 not open"
        );
        // The defence tree is not open: nothing from it.
        assert!(!list.iter().any(|r| r.branch == 6
            && r.kind == RealKind::Attack
            && kit.attacks.iter().any(|s| s.id == r.id)));
        // A mage's Fire ball: the table's 50 mana, 4.3 s recast and its damage.
        let mage = &real[&109];
        let mut points = [0u8; 9];
        points[5] = 15;
        let kit = kit_of(mage, 20, &points, false, 3);
        let ball = kit.attacks.iter().find(|s| s.id == 109515).unwrap();
        assert_eq!((ball.info.mana, ball.info.cooldown_ms), (50, 4300));
        assert!(ball.info.magic.is_some_and(|m| m.first > 0));
        assert!(
            !kit.attacks.iter().any(|s| s.id == 109527),
            "needs 27 points"
        );
        // A rogue: arrows only with a bow, blade skills only without.
        let rogue = &real[&107];
        let mut points = [0u8; 9];
        points[5] = 20;
        points[6] = 20;
        let bow = kit_of(rogue, 30, &points, true, 2);
        let blade = kit_of(rogue, 30, &points, false, 2);
        assert!(bow.attacks.iter().all(|s| s.info.kind == 2) && !bow.attacks.is_empty());
        assert!(blade.attacks.iter().all(|s| s.info.kind == 1) && !blade.attacks.is_empty());
        // A priest: opened heals and Malice only with its points.
        let priest = &real[&111];
        let mut points = [0u8; 9];
        points[5] = 12;
        let kit = kit_of(priest, 35, &points, false, 4);
        assert!(kit.malice.is_none());
        assert!(
            kit.heals
                .iter()
                .all(|h| spells.spells[&h.id].required_points <= 12)
        );
        assert!(
            kit.heals
                .windows(2)
                .all(|w| w[0].info.heal >= w[1].info.heal)
        );
        points[7] = 3;
        let kit = kit_of(priest, 35, &points, false, 4);
        let (malice, curse) = kit.malice.expect("Malice with 3 points");
        assert_eq!(malice.id, 111703);
        assert_eq!((malice.info.mana, malice.info.cooldown_ms), (40, 7400));
        assert_eq!(curse.0, 2);
    }

    #[test]
    fn the_stat_goals_are_the_item_tables_requirements() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        // (item, [STR, HP, DEX, INT, MP]) the goals in `stages` aim at.
        for (id, goal) in [
            (265001008u32, [0, 0, 0, 160, 104]),
            (275001008, [0, 0, 0, 160, 104]),
            (266001008, [0, 0, 0, 160, 120]),
            (276001008, [0, 0, 0, 160, 120]),
            (285001008, [104, 0, 0, 174, 0]),
            (295001008, [104, 0, 0, 174, 0]),
            (286001008, [108, 0, 0, 190, 0]),
            (296001008, [108, 0, 0, 190, 0]),
            (190250000, [58, 0, 0, 66, 0]),
            (170150000, [57, 0, 0, 0, 0]),
        ] {
            let needs = combat.stat_needs(id).unwrap();
            // (The starter mace's STR is the priest's first goal, 58.)
            assert_eq!(needs, goal, "item {id}");
        }
        assert!(stages(4).len() == 4 && stages(3).len() == 3);
    }

    #[test]
    fn gear_it_grows_into_within_five_levels_is_kept_not_sold() {
        let Some((combat, _)) = catalogs() else {
            return;
        };
        let Some(rules) = creation() else { return };
        let base = rules.base_stats(3, 109).unwrap();
        let robe = Item {
            id: 265001008,
            durability: 100,
            count: 1,
            flag: 0,
        };
        let at = |level: u8| {
            let ch = character(3, 109, stats(base, 3, level));
            let mut nat = NatData {
                gear: GearPref::for_bot(3, 1).with_base(base),
                ..NatData::default()
            };
            nat.bag[0] = robe;
            let sold = nat.dispose(None, &combat, &ch, level);
            (sold, nat.bag[0].id)
        };
        // Level 41: wearable at 46, within five levels: kept.
        assert_eq!(at(41), (false, robe.id));
        // Level 40: still six levels off: sold.
        assert_eq!(at(40), (true, 0));
    }

    #[test]
    fn malice_and_master_skills_come_from_the_real_table_rows() {
        let Some((_, spells)) = catalogs() else {
            return;
        };
        let real = real_skills(&spells);
        for class in [111u16, 112] {
            let mut points = [0u8; 9];
            points[7] = 3;
            let kit = kit_of(&real[&class], 35, &points, false, 4);
            let (malice, curse) = kit.malice.expect("Malice");
            assert_eq!(malice.id, u32::from(class) * 1000 + 703);
            assert_eq!(curse, (2, 75, 150), "the row's armour share and seconds");
        }
        // A master priest with 12 master points: Helis (no scroll) joins its
        // attacks, the scroll-fed Judgment does not.
        let mut points = [0u8; 9];
        points[8] = 12;
        let kit = kit_of(&real[&112], 72, &points, false, 4);
        assert!(kit.attacks.iter().any(|s| s.id == 112815));
        assert!(!kit.attacks.iter().any(|s| s.id == 112802));
        // The 70 to 80 quest skills come with the tree points, no quest:
        // Howling Sword at 70 and Hell Blade at 80 attack points.
        let mut points = [0u8; 9];
        points[5] = 70;
        let kit = kit_of(&real[&106], 70, &points, false, 1);
        assert!(kit.attacks.iter().any(|s| s.id == 106570));
        assert!(!kit.attacks.iter().any(|s| s.id == 106580));
        points[5] = 80;
        let kit = kit_of(&real[&106], 80, &points, false, 1);
        assert!(kit.attacks.iter().any(|s| s.id == 106580));
        // The mage's second master skill is opened by 2 master points at 62.
        let opened = skill_points(3, "fire", 63, 9)[8];
        assert!(opened >= 2 && spells.spells[&110802].required_points <= u16::from(opened));
        // Only the mage keeps a scroll-fed Master 2 skill (Absolute power, a
        // 30 s buff of 130 %); no other class carries one.
        let mut points = [0u8; 9];
        points[8] = 2;
        let (skill, buff) = kit_of(&real[&110], 62, &points, false, 3).power.unwrap();
        assert_eq!((skill.id, buff), (110802, (10, 130, 30)));
        assert!(kit_of(&real[&110], 62, &[0; 9], false, 3).power.is_none());
        for (class, job) in [(106u16, 1u8), (108, 2), (112, 4)] {
            points[8] = 20;
            assert!(
                kit_of(&real[&class], 80, &points, false, job)
                    .power
                    .is_none()
            );
        }
    }

    #[test]
    fn instantly_magic_and_the_party_heals_open_with_the_builds_points() {
        let Some((_, spells)) = catalogs() else {
            return;
        };
        let real = real_skills(&spells);
        let kit = |job, spec, level, class: u16| {
            kit_of(
                &real[&class],
                level,
                &skill_points(job, spec, level, 1),
                false,
                job,
            )
        };
        assert!(kit(3, "fire", 74, 110).instant.is_none());
        let mage = kit(3, "fire", 75, 210);
        let instant = mage.instant.unwrap();
        assert_eq!((instant.id, instant.info.mana), (210820, 100));
        assert_eq!(instant.info.cooldown_ms, 180_000);
        let might = Might {
            base: 100.0,
            charisma: 180,
            swing_ms: 1500,
        };
        let best = instant_spell(&mage.attacks, 4000, &might).unwrap();
        assert_eq!(mage.attacks[best].id, 210570, "incineration again");
        let poor = instant_spell(&mage.attacks, 100, &might).unwrap();
        assert!(mage.attacks[poor].info.mana <= 100);
        let ids = |level| {
            let mut ids: Vec<u32> = kit(4, "wrath", level, 112)
                .group_heals
                .iter()
                .map(|h| h.id)
                .collect();
            ids.sort_unstable();
            ids
        };
        assert!(ids(60).is_empty());
        assert_eq!(ids(80), [112557, 112560]);
        assert!(
            kit(4, "wrath", 80, 112)
                .heals
                .iter()
                .all(|h| !matches!(h.id, 112557 | 112560))
        );
    }

    #[test]
    fn a_mages_area_spells_are_the_tables_and_the_ice_ones_slow() {
        let Some((_, spells)) = catalogs() else {
            return;
        };
        let real = real_skills(&spells);
        let at = |level| {
            let points = skill_points(3, "fire", level, 1);
            let class = if level < 60 { 109 } else { 110 };
            let mut v: Vec<_> = kit_of(&real[&class], level, &points, false, 3)
                .area
                .iter()
                .map(|a| (a.skill.id % 1000, a.radius as u32, a.slow))
                .collect();
            v.sort_unstable();
            v
        };
        let fire = [(533, 8, None), (545, 15, None), (560, 15, None)];
        let ice = [(633, 8, Some((40, 15_000))), (645, 15, Some((34, 18_000)))];
        assert_eq!(at(62), [&fire[..], &ice[..]].concat(), "all by 62");
        assert_eq!(at(55), [&fire[..2], &ice[..1]].concat());
        // They are no part of the ordinary attacks.
        let points = skill_points(3, "fire", 62, 1);
        let kit = kit_of(&real[&110], 62, &points, false, 3);
        assert!(
            kit.attacks
                .iter()
                .all(|a| !matches!(a.id % 1000, 533 | 545 | 560 | 633 | 645))
        );
    }
}
