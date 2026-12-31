//! Hunter-only support. Native spells supply costs, ranges, durations and visuals.
//! No player party, inventory, or persistent effect is involved.
use super::*;

pub(super) const HP: usize = 0;
const AC: usize = 1;
const WOLF: usize = 2;
const SWIFT: usize = 3;
/// A player's resistance buff (kept apart from `Supplies::buffs`: bots do not
/// cast it on each other).
const RESIST: usize = 4;
/// A rogue is not swift itself before the members this near to it (metres).
const SWIFT_NEAR_M: f32 = 40.0;

#[derive(Clone, Copy)]
struct Buff {
    id: u32,
    slot: usize,
    value: u16,
    level: u16,
    mana: u16,
    range: f32,
    cast: u64,
    duration: u64,
}
/// What a player's friendly spell does for a bot of its party.
#[derive(Clone, Copy, Debug)]
pub(super) enum Gift {
    /// HP at once, and `tick` more every two seconds, `ticks` times.
    Heal {
        id: u32,
        amount: u16,
        tick: u16,
        ticks: u64,
    },
    /// `percent`: the value is a share of the bot's maximum health.
    Buff {
        id: u32,
        slot: usize,
        value: u16,
        percent: bool,
        resist: [u16; 6],
        duration: u64,
    },
    /// Ends lasting damage.
    CureDisease,
    /// Ends stuns and slows.
    CureCurse,
}

/// The effect rows as `utility::apply_friendly` and `utility::effective` read
/// them; `None` for what a bot has no use for.
pub(super) fn gift(spell: &skills::Spell, row: &[reko_assets::CellValue]) -> Option<Gift> {
    let field = |i| crate::combat::integer(row, i).clamp(0, 32767) as u16;
    match spell.types {
        [3, 0] if field(2) == 1 => {
            let ticks = u64::from(field(5)) / 2;
            Some(Gift::Heal {
                id: spell.id,
                amount: field(3),
                tick: field(4).checked_div(ticks as u16).unwrap_or(0),
                ticks,
            })
        }
        [4, 0] => {
            let (slot, value, percent) = match field(1) {
                1 if field(10) > 0 => (HP, field(10), false),
                1 if field(11) > 100 => (HP, field(11) - 100, true),
                2 => (AC, field(6), false),
                4 => (WOLF, field(8), false),
                6 => (SWIFT, field(5), false),
                8 => (RESIST, 1, false),
                _ => return None,
            };
            (value > 0).then(|| Gift::Buff {
                id: spell.id,
                slot,
                value,
                percent,
                resist: std::array::from_fn(|i| if slot == RESIST { field(19 + i) } else { 0 }),
                duration: u64::from(field(3)) * 1000,
            })
        }
        [5, 0] => match field(1) {
            1 => Some(Gift::CureDisease),
            2 => Some(Gift::CureCurse),
            _ => None,
        },
        _ => None,
    }
}

/// A player's healing over time on a bot.
#[derive(Clone, Copy)]
struct Restore {
    id: u32,
    amount: u16,
    next: u64,
    left: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Potion {
    id: u32,
    /// The potion item that triggers the spell (natural bots drink real ones).
    item: u32,
    mp: bool,
    amount: u16,
    cooldown: u64,
    cast: u64,
}

#[derive(Default)]
pub(super) struct Book {
    buffs: HashMap<u16, Vec<Buff>>,
    drinks: Vec<Potion>,
}
impl Book {
    pub(super) fn load(catalog: &skills::Catalog) -> Self {
        let mut book = Self::default();
        for spell in catalog.spells.values() {
            let id = spell.id;
            if matches!(id,490011..=490014|490016..=490020)
                && spell.types == [3, 0]
                && spell.moral == 1
            {
                let Some(row) = catalog.effects.get(&(3, id)) else {
                    continue;
                };
                let mp = id >= 490016;
                if crate::combat::integer(row, 2) == if mp { 2 } else { 1 }
                    && crate::combat::integer(row, 3) > 0
                {
                    book.drinks.push(Potion {
                        id,
                        item: spell.use_item,
                        mp,
                        amount: crate::combat::integer(row, 3) as u16,
                        cooldown: spell.cooldown_ms.max(2000),
                        cast: spell.cast_ms,
                    });
                }
                continue;
            }
            let class = (id / 1000) as u16;
            let (slot, category, column, moral) = match (class % 100, id % 1000) {
                (11 | 12, 606 | 615 | 624 | 633 | 642 | 655) => (HP, 1, 10, 4),
                (11 | 12, 603 | 612 | 621 | 630 | 639 | 651 | 660) => (AC, 2, 6, 2),
                (7 | 8, 30) => (WOLF, 4, 8, 6),
                (7 | 8, 10) => (SWIFT, 6, 5, 2),
                _ => continue,
            };
            if spell.moral != moral || spell.types != [4, 0] || spell.required_quest != 0 {
                continue;
            }
            let Some(row) = catalog.effects.get(&(4, id)) else {
                continue;
            };
            let field = |i| crate::combat::integer(row, i).max(0) as u16;
            if field(1) != category || field(3) == 0 || field(column) == 0 {
                continue;
            }
            let range = if slot == WOLF { field(2) } else { spell.range };
            book.buffs.entry(class).or_default().push(Buff {
                id,
                slot,
                value: field(column),
                level: spell.required_points,
                mana: spell.mana,
                range: metres(f32::from(range)),
                cast: spell.cast_ms,
                duration: u64::from(field(3)) * 1000,
            });
        }
        for list in book.buffs.values_mut() {
            list.sort_by_key(|b| (b.slot, std::cmp::Reverse(b.value), b.id));
        }
        book.drinks.sort_by_key(|p| p.amount);
        book
    }

    /// The potion items of one kind (HP or MP) with what each restores,
    /// smallest first.
    pub(super) fn potions(&self, mp: bool) -> Vec<(u32, u16)> {
        self.drinks
            .iter()
            .filter(|p| p.mp == mp && p.item != 0)
            .map(|p| (p.item, p.amount))
            .collect()
    }
}

#[derive(Clone, Copy)]
struct Channel {
    spell: Buff,
    party: u32,
    target: u16,
    until: u64,
    serial: u16,
}
pub(super) struct Grant {
    pub(super) target: u16,
    caster: u16,
    spell: Buff,
    serial: u16,
}

/// Rebuilt from live channels each tick and extended immediately on cast
/// start. No reservation survives its actor, party or range.
#[derive(Default)]
pub(super) struct Reservations {
    buffs: HashSet<(u16, usize)>,
    healing: HashMap<u16, u32>,
}
impl Reservations {
    pub(super) fn reserve_heal(&mut self, target: u16, amount: u32) {
        *self.healing.entry(target).or_default() += amount;
    }
    pub(super) fn projected(&self, m: &life::Ally) -> u32 {
        u32::from(m.hp) + self.healing.get(&m.id).copied().unwrap_or(0)
    }
    fn reserve_buff(&mut self, caster: &Brain, c: Channel, group: &life::PartyInfo) {
        for m in &group.members {
            if caster.reaches(c, m) {
                self.buffs.insert((m.id, c.spell.slot));
            }
        }
    }
    pub(super) fn observe(&mut self, caster: &Brain, group: Option<&life::PartyInfo>, reach: f32) {
        if caster.hp == 0 || matches!(caster.state, State::Away | State::Dead { .. }) {
            return;
        }
        if let Some(c) = caster.supplies.channel
            && let Some(group) = group.filter(|_| caster.party == Some(c.party))
        {
            self.reserve_buff(caster, c, group);
        }
        if let Some(h) = &caster.heal
            && caster.heal_valid(h, group, reach)
        {
            let heal = caster.heal_skill(h).info.heal;
            if h.group {
                for id in caster.in_heal_reach(group, reach) {
                    self.reserve_heal(id, heal);
                }
            } else {
                self.reserve_heal(h.target, heal);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Supplies {
    pub(super) mana: u16,
    pub(super) max_mana: u16,
    regen_at: u64,
    pub(super) drink_at: u64,
    drink: Option<(Potion, u64)>,
    pub(super) buffs: [(u16, u64); 4],
    /// A player's resistance buff and its end.
    resist: ([u16; 6], u64),
    restores: Vec<Restore>,
    channel: Option<Channel>,
    pub(super) next_buff: u64,
    pub(super) progress: u64,
    pub(super) pursuit: Option<(u16, u64)>,
    pub(super) pickup: Option<(Position, u64)>,
    /// How far a natural bot has stepped up its potion grade (HP, MP).
    pub(super) tier: PotionTier,
}

/// Cost-effective potions (owner rule): a natural bot drinks the cheapest
/// grade that still matters for its pool and steps up one grade only under
/// real pressure (four drinks back to back at the potion cooldown and still
/// low), back down after `TIER_DECAY_MS` without pressure. Runtime state: it
/// starts again at the base grade after a restart.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct PotionTier {
    /// Grades above the base one, per kind (0 HP, 1 MP).
    pub(super) up: [u8; 2],
    last_drink: [u64; 2],
    chain: [u8; 2],
    pressure_at: [u64; 2],
}

/// Potions drunk and bought by natural bots: (what, level band, item) to
/// count (simulation reports).
#[cfg(test)]
pub(crate) static POTION_LOG: std::sync::Mutex<
    std::collections::BTreeMap<(&'static str, u8, u32), u64>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
pub(crate) fn log_potion(what: &'static str, level: u8, item: u32, count: u64) {
    *POTION_LOG
        .lock()
        .unwrap()
        .entry((what, level / 10 * 10, item))
        .or_default() += count;
}

/// A potion must restore at least this share (percent) of its pool to matter:
/// below it the bot would drink in a stream. With the pools of the natural
/// bots (about 1,000 HP and 1,600 MP for mages at level 30-40) this puts
/// mid levels on the third grade (Water of Grace, Potion of Sagacity); the
/// sim report prints the grade per class and level.
pub(super) const POTION_FLOOR_PERCENT: f64 = 18.0;
/// The base grade is never above the third one (index 2: Grace, Sagacity):
/// the fourth and fifth cost ten to thirty times as much per point, so they
/// are for pressure only.
const BASE_RUNG_CAP: usize = 2;
/// Priests use Potion of Sagacity from this level (their spells are mana hungry).
pub(super) const PRIEST_MP_FROM: u8 = 35;
pub(super) const PRIEST_MP_ITEM: u32 = 389018000;
/// The share of its mana a bot lacks when it drinks (it drinks below 35 %).
const WARRIOR_MP_ROOM: f64 = 0.65;
/// Back-to-back drinks that count as pressure, grades a bot may step up, and
/// how long without pressure before it steps down one grade.
const PRESSURE_CHAIN: u8 = 4;
pub(super) const MAX_TIER_UP: u8 = 1;
pub(super) const TIER_DECAY_MS: u64 = 20 * 60_000;

impl PotionTier {
    /// A drink of kind `k` starts: back-to-back drinks that leave the bot low
    /// (`low_after`: under half its pool even with this one) step the grade
    /// up; one that brings it back up ends the chain.
    fn drinking(&mut self, k: usize, now: u64, cooldown: u64, low_after: bool) {
        let streak = now.saturating_sub(self.last_drink[k]) <= cooldown + 1_500;
        self.last_drink[k] = now;
        if !low_after {
            self.chain[k] = 0;
            return;
        }
        self.chain[k] = if streak { self.chain[k] + 1 } else { 1 };
        if self.chain[k] >= PRESSURE_CHAIN {
            self.chain[k] = 0;
            self.pressure(k, now);
        }
    }
    pub(super) fn pressure(&mut self, k: usize, now: u64) {
        self.up[k] = (self.up[k] + 1).min(MAX_TIER_UP);
        self.pressure_at[k] = now;
    }
    /// Steps a grade back down after a calm period.
    fn settle(&mut self, now: u64) {
        for k in 0..2 {
            if self.up[k] > 0 && now.saturating_sub(self.pressure_at[k]) >= TIER_DECAY_MS {
                self.up[k] -= 1;
                self.pressure_at[k] = now;
            }
        }
    }
    /// A death after drinking in the last half minute is pressure on HP.
    pub(super) fn died(&mut self, now: u64) {
        if self.last_drink[0] != 0 && now.saturating_sub(self.last_drink[0]) <= 30_000 {
            self.pressure(0, now);
        }
        // (One drink counts for one death at most.)
        self.last_drink = [0; 2];
        self.chain = [0; 2];
    }
}

/// The potion grade (index into `options`, smallest restore first) a bot of
/// `job` and `level` with a pool of `pool` points wants, `up` grades above the
/// base: the cheapest per point restored among the potions that restore at
/// least `POTION_FLOOR_PERCENT` of the pool (the dearer a grade, the dearer
/// each point, so that is the smallest big enough one). A priest takes
/// Potion of Sagacity for mana from `PRIEST_MP_FROM`, a warrior as soon as
/// its pool has room for one when it drinks (owner rule), and a warrior never
/// a dearer one. `price` is the shop
/// price (0 when unknown).
pub(super) fn wanted_rung(
    options: &[(u32, u16)],
    price: &dyn Fn(u32) -> u64,
    pool: f64,
    job: u8,
    level: u8,
    mp: bool,
    up: u8,
) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    let sagacity = options
        .iter()
        .position(|(item, _)| *item == PRIEST_MP_ITEM)
        .filter(|&i| {
            mp && ((job == 4 && level >= PRIEST_MP_FROM)
                || (job == 1 && f64::from(options[i].1) <= pool * WARRIOR_MP_ROOM))
        });
    let up = if mp && job == 1 { 0 } else { up };
    let base = sagacity.unwrap_or_else(|| {
        let floor = pool * POTION_FLOOR_PERCENT / 100.0;
        let per_point = |i: usize| price(options[i].0) as f64 / f64::from(options[i].1.max(1));
        (0..options.len())
            .filter(|&i| f64::from(options[i].1) >= floor)
            .min_by(|&a, &b| per_point(a).total_cmp(&per_point(b)).then(a.cmp(&b)))
            .unwrap_or(options.len() - 1)
    });
    Some((base.min(BASE_RUNG_CAP) + usize::from(up)).min(options.len() - 1))
}

impl Supplies {
    /// Drinking or channelling a party buff.
    pub(super) fn occupied(&self) -> bool {
        self.channel.is_some() || self.drink.is_some()
    }
    pub(super) fn refund(&mut self, cost: u16) {
        self.mana = self.mana.saturating_add(cost).min(self.max_mana);
    }
    pub(super) fn new(max_mana: u16) -> Self {
        Self {
            mana: max_mana,
            max_mana,
            ..Self::default()
        }
    }
    /// A new set of supplies keeps what players gave.
    pub(super) fn keep_gifts(&mut self, old: &mut Self) {
        self.resist = old.resist;
        self.restores = std::mem::take(&mut old.restores);
    }
    /// Its buffs end now.
    pub(super) fn end_buffs(&mut self, now: u64) {
        for buff in &mut self.buffs {
            buff.1 = buff.1.min(now);
        }
        self.resist.1 = self.resist.1.min(now);
    }
    pub(super) fn cancel(&mut self) {
        self.channel = None;
        self.drink = None;
        self.pursuit = None;
        self.pickup = None;
    }
}

impl Brain {
    pub(super) fn heal_valid(
        &self,
        cast: &HealCast,
        group: Option<&life::PartyInfo>,
        reach: f32,
    ) -> bool {
        cast.target == self.id
            || (cast.party == self.party
                && group.is_some_and(|g| {
                    g.members.iter().any(|m| {
                        m.id == cast.target
                            && m.alive
                            && m.zone == self.zone
                            && (m.x - self.x).hypot(m.z - self.z) <= metres(reach)
                    })
                }))
    }
    fn reaches(&self, c: Channel, m: &life::Ally) -> bool {
        (c.spell.slot == WOLF || c.target == m.id) && self.can_buff(m, c.spell)
    }
    /// Health the active HP buff adds to `max_hp` (a refit keeps it).
    pub(super) fn hp_buff(&self) -> u16 {
        self.supplies.buffs[HP].0
    }
    pub(super) fn reset_supplies(&mut self, mp: u16) {
        self.max_hp = self.max_hp.saturating_sub(self.supplies.buffs[HP].0);
        let tier = self.supplies.tier;
        self.supplies = Supplies::new(mp);
        self.supplies.tier = tier;
    }
    pub(super) fn wolf_active(&self, now: u64) -> bool {
        self.supplies.buffs[WOLF].0 > 0 && now < self.supplies.buffs[WOLF].1
    }

    pub(super) fn covered(&self) -> u8 {
        self.supplies
            .buffs
            .iter()
            .enumerate()
            .fold(0, |bits, (slot, (value, _))| {
                bits | (u8::from(*value > 0) << slot)
            })
    }
    /// The buffs and restores it holds, for the players that care for it.
    pub(super) fn aided(&self) -> (u8, Vec<u32>) {
        let resist = u8::from(self.supplies.resist.1 > 0) << RESIST;
        (
            self.covered() | resist,
            self.supplies.restores.iter().map(|r| r.id).collect(),
        )
    }
    /// Takes a player's friendly spell (its packet is already out).
    pub(super) fn receive(&mut self, gift: Gift, caster: u16, now: u64, counters: &mut Counters) {
        match gift {
            Gift::Heal {
                id,
                amount,
                tick,
                ticks,
            } => {
                self.regain(amount);
                if ticks > 0 && !self.supplies.restores.iter().any(|r| r.id == id) {
                    self.supplies.restores.push(Restore {
                        id,
                        amount: tick,
                        next: now + 2_000,
                        left: ticks,
                    });
                }
            }
            Gift::Buff {
                slot: RESIST,
                resist,
                duration,
                ..
            } => {
                if self.supplies.resist.1 == 0 {
                    self.supplies.resist = (resist, now + duration);
                }
            }
            Gift::Buff {
                id,
                slot,
                value,
                percent,
                duration,
                ..
            } => {
                let value = if percent {
                    (u32::from(self.max_hp) * u32::from(value) / 100).min(32767) as u16
                } else {
                    value
                };
                let spell = Buff {
                    id,
                    slot,
                    value,
                    level: 0,
                    mana: 0,
                    range: 0.0,
                    cast: 0,
                    duration,
                };
                let grant = Grant {
                    target: self.id,
                    caster,
                    spell,
                    serial: 0,
                };
                self.apply_buff(grant, now, &mut Vec::new(), counters);
            }
            Gift::CureDisease => self.war_cure(true),
            Gift::CureCurse => self.war_cure(false),
        }
    }
    fn regain(&mut self, amount: u16) {
        self.hp = self.hp.saturating_add(amount).min(self.max_hp);
        self.dirty = true;
    }
    pub(super) fn expire_support(&mut self, now: u64) {
        for (slot, (value, until)) in self.supplies.buffs.iter_mut().enumerate() {
            if *value == 0 || now < *until {
                continue;
            }
            if slot == HP {
                // (Saturating: a refit recomputes the maximum with the bonus
                // kept, see `hp_buff`, but a lost bonus must never panic.)
                self.max_hp = self.max_hp.saturating_sub(*value).max(1);
                self.hp = self.hp.min(self.max_hp);
                self.dirty = true;
            }
            if slot == SWIFT {
                self.packet_due = true;
            }
            *value = 0;
        }
        if now >= self.supplies.resist.1 {
            self.supplies.resist = Default::default();
        }
        let mut restored = 0u16;
        for r in &mut self.supplies.restores {
            while r.left > 0 && now >= r.next {
                r.left -= 1;
                r.next += 2_000;
                restored = restored.saturating_add(r.amount);
            }
        }
        self.supplies.restores.retain(|r| r.left > 0);
        if self.hp > 0 && restored > 0 {
            self.regain(restored);
        }
        if self.hp > 0 && now >= self.supplies.regen_at {
            self.supplies.regen_at = now + 2000;
            let amount = self.supplies.max_mana
                / if matches!(self.state, State::Rest) {
                    10
                } else {
                    50
                }
                + 1;
            self.supplies.mana = self
                .supplies
                .mana
                .saturating_add(amount)
                .min(self.supplies.max_mana);
        }
    }
    pub(super) fn defended(&self) -> Stats {
        let mut stats = self.stats;
        stats.defence = stats.defence.saturating_add(self.supplies.buffs[AC].0);
        for (value, more) in stats.resistance.iter_mut().zip(self.supplies.resist.0) {
            *value = value.saturating_add(more);
        }
        stats
    }
    pub(super) fn speed(&self, s: &Settings) -> u16 {
        (s.walk_speed
            .saturating_mul(self.supplies.buffs[SWIFT].0.max(100))
            / 100)
            .min(90)
    }
    pub(super) fn power_percent(&self) -> u64 {
        u64::from(self.supplies.buffs[WOLF].0.max(100))
    }
    pub(super) fn apply_buff(
        &mut self,
        grant: Grant,
        now: u64,
        out: &mut Vec<Out>,
        counters: &mut Counters,
    ) {
        let b = grant.spell;
        if self.hp == 0 || self.supplies.buffs[b.slot].0 != 0 {
            return;
        }
        let mut value = b.value;
        if b.slot == HP {
            value = value.min(u16::MAX - self.max_hp);
            self.max_hp += value;
            self.hp = self.hp.saturating_add(value).min(self.max_hp);
            self.dirty = true;
        }
        if b.slot == SWIFT {
            self.packet_due = true;
        }
        self.supplies.buffs[b.slot] = (value, now + b.duration);
        match b.slot {
            HP => counters.hp_buffs += 1,
            AC => counters.armour_buffs += 1,
            WOLF => counters.wolf_recipients += 1,
            SWIFT => counters.swift_buffs += 1,
            _ => unreachable!(),
        }
        out.push(Out {
            actor: grant.caster,
            target: Some(self.id),
            packet: skill_packet(3, b.id, grant.caster, self.id, 4, grant.serial),
        });
    }
    fn mana_starved(&self) -> bool {
        !self.heals.iter().any(|h| h.info.mana <= self.supplies.mana)
    }
    fn drink(
        &mut self,
        book: &Book,
        real: bool,
        now: u64,
        out: &mut Vec<Out>,
        counters: &mut Counters,
    ) {
        let s = &mut self.supplies;
        s.tier.settle(now);
        if let Some((p, until)) = s.drink {
            if now >= until {
                s.drink = None;
                if p.mp {
                    counters.mp_potions += 1;
                    s.mana = s.mana.saturating_add(p.amount).min(s.max_mana);
                } else {
                    counters.hp_potions += 1;
                    self.hp = self.hp.saturating_add(p.amount).min(self.max_hp);
                    self.dirty = true;
                }
                out.push(Out {
                    actor: self.id,
                    target: Some(self.id),
                    packet: skill_packet(3, p.id, self.id, self.id, 3, 0),
                });
            }
            return;
        }
        if now < s.drink_at || self.cast.is_some() || self.heal.is_some() || s.channel.is_some() {
            return;
        }
        let hp = u32::from(self.hp) * 100 < u32::from(self.max_hp) * 35;
        if !hp && u32::from(s.mana) * 100 >= u32::from(s.max_mana) * 35 {
            return;
        }
        let missing = if hp {
            self.max_hp - self.hp
        } else {
            s.max_mana - s.mana
        };
        // A natural bot drinks only what it carries, the cheap grade first:
        // the wanted grade (`wanted_rung`) or the best carried one below it,
        // a dearer one only when nothing cheaper is left.
        let mp = !hp;
        let carried = |item: u32| {
            self.nat
                .as_ref()
                .filter(|_| real)
                .is_none_or(|n| item != 0 && n.bag.iter().any(|i| i.id == item && i.count > 0))
        };
        let options = book.potions(mp);
        let pool = if mp {
            f64::from(s.max_mana)
        } else {
            f64::from(self.max_hp)
        };
        let want = if self.nat.is_some() && real {
            wanted_rung(
                &options,
                &|_| 0,
                pool,
                self.job,
                self.level,
                mp,
                s.tier.up[usize::from(mp)],
            )
            .unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };
        let mut choices: Vec<&Potion> = book
            .drinks
            .iter()
            .filter(|p| p.mp == mp && carried(p.item))
            .collect();
        if want != usize::MAX {
            let amount = options.get(want).map_or(u16::MAX, |o| o.1);
            let within = choices.iter().filter(|p| p.amount <= amount).count();
            if within > 0 {
                choices.truncate(within);
            } else {
                choices.truncate(1);
            }
        }
        if let Some(&p) = choices
            .iter()
            .find(|p| p.amount >= missing)
            .or_else(|| choices.last())
            .copied()
        {
            if self.nat.is_some() && real {
                let low_after = f64::from(missing) - f64::from(p.amount) > pool * 0.5;
                s.tier.drinking(usize::from(mp), now, p.cooldown, low_after);
                #[cfg(test)]
                log_potion("drunk", self.level, p.item, 1);
            }
            s.drink_at = now + p.cooldown;
            s.drink = Some((p, now + p.cast));
            if let Some(nat) = self.nat.as_mut().filter(|_| real) {
                nat.take_item(p.item, 1);
                self.row_dirty = true;
            }
            out.push(Out {
                actor: self.id,
                target: Some(self.id),
                packet: skill_packet(1, p.id, self.id, self.id, 3, 0),
            });
        }
    }
    pub(super) fn support_step(
        &mut self,
        config: &Config,
        now: u64,
        info: Option<&life::PartyInfo>,
        acts: &mut Acts,
    ) -> bool {
        let book = &config.support;
        // Give an available priest the first chance to finish a heal.
        if self.supplies.drink.is_some()
            || self.heals.is_empty()
            || self.hp >= self.max_hp / 3
            || self.mana_starved()
            || now < self.next_heal
        {
            self.drink(
                book,
                config.economy().is_some(),
                now,
                acts.out,
                acts.counters,
            );
            if self.supplies.drink.is_some() {
                return true;
            }
        }
        if let Some(c) = self.supplies.channel {
            let valid = info.filter(|_| self.party == Some(c.party));
            if now < c.until
                && valid.is_some_and(|group| group.members.iter().any(|m| self.reaches(c, m)))
            {
                return true;
            }
            self.supplies.channel = None;
            self.supplies.next_buff = now + 1500;
            let mut sent = false;
            if let Some(group) = valid {
                for ally in &group.members {
                    if self.reaches(c, ally)
                        && !acts
                            .buffs
                            .iter()
                            .any(|g| g.target == ally.id && g.spell.slot == c.spell.slot)
                    {
                        acts.buffs.push(Grant {
                            target: ally.id,
                            caster: self.id,
                            spell: c.spell,
                            serial: c.serial,
                        });
                        sent = true;
                    }
                }
            }
            if sent && c.spell.slot == WOLF && self.natural() {
                self.wolf_paid = Some((c.spell.id, now));
            }
            if !sent {
                self.supplies.refund(c.spell.mana);
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(c.target),
                    packet: skill_end_packet(c.spell.id, self.id, c.target, -100, c.serial),
                });
            }
            return true;
        }
        let (Some(group), Some(party)) = (info, self.party) else {
            return false;
        };
        // A rogue also casts Swift on the way (owner: rogues keep their party
        // swift); the other buffs wait for a pause.
        let walking = matches!(self.state, State::Walk) && self.job == 2;
        if now < self.supplies.next_buff
            || !self.fielding()
            || !(matches!(self.state, State::Idle { .. }) || walking)
            || self.heal.is_some()
            || self.cast.is_some()
            || self.supplies.drink.is_some()
        {
            return false;
        }
        let class = class_for(self.nation, self.job, self.level);
        let Some(list) = book.buffs.get(&class) else {
            return false;
        };
        // Heal emergencies before starting another long support cast.
        if self.job == 4
            && group.members.iter().any(|m| {
                m.alive
                    && acts.reserved.projected(m) * 100
                        < u32::from(m.max_hp) * config.settings.heal_below_percent
                    && (m.x - self.x).hypot(m.z - self.z) <= metres(config.settings.heal_range_m)
            })
        {
            return false;
        }
        for &b in list {
            // A natural priest has only the buffs it opened in the buff tree.
            let opened = if self.natural() && self.job == 4 {
                u16::from(self.points[6]) >= b.level
            } else {
                b.level <= u16::from(self.level)
            };
            if !opened
                || (walking && b.slot != SWIFT)
                || b.mana > self.supplies.mana
                || (self.natural()
                    && b.slot == WOLF
                    && (self.wolf_active(now) || now < self.next_heal))
            {
                continue;
            }
            let wants = |m: &&life::Ally| {
                self.can_buff(m, b) && !acts.reserved.buffs.contains(&(m.id, b.slot))
            };
            let ally = if b.slot == SWIFT {
                self.swift_first(group, wants)
            } else {
                group.members.iter().find(wants)
            };
            if let Some(ally) = ally {
                let target = if b.slot == WOLF { self.id } else { ally.id };
                self.serial = self.serial.wrapping_add(1).max(1);
                self.supplies.mana -= b.mana;
                let channel = Channel {
                    spell: b,
                    party,
                    target,
                    until: now + b.cast,
                    serial: self.serial,
                };
                acts.reserved.reserve_buff(self, channel, group);
                self.supplies.channel = Some(channel);
                self.face(ally.x, ally.z, acts.out);
                acts.out.push(Out {
                    actor: self.id,
                    target: Some(target),
                    packet: skill_packet(1, b.id, self.id, target, 4, self.serial),
                });
                return true;
            }
        }
        false
    }
    /// Whom a rogue makes swift next: a priest first, then the nearest member,
    /// itself last. While a member near it still walks without Swift it does
    /// not run ahead of the party with its own.
    fn swift_first<'a>(
        &self,
        group: &'a life::PartyInfo,
        wants: impl Fn(&&life::Ally) -> bool,
    ) -> Option<&'a life::Ally> {
        let off = |m: &life::Ally| (m.x - self.x).hypot(m.z - self.z);
        let others = || group.members.iter().filter(|m| m.id != self.id);
        others()
            .filter(|m| wants(m))
            .min_by(|a, b| {
                (a.job != 4)
                    .cmp(&(b.job != 4))
                    .then(off(a).total_cmp(&off(b)))
            })
            .or_else(|| {
                let left = others().any(|m| {
                    m.alive
                        && !self.runs_alone()
                        && (m.hunting || m.coming)
                        && m.zone == self.zone
                        && m.covered & (1 << SWIFT) == 0
                        && off(m) <= metres(SWIFT_NEAR_M)
                });
                group
                    .members
                    .iter()
                    .find(|m| m.id == self.id && !left && wants(m))
            })
    }

    /// Among enemies a rogue makes only itself swift (owner rule): the others,
    /// warriors above all, go at the pace of a player without Swift.
    fn runs_alone(&self) -> bool {
        self.war.is_some()
            && self
                .trip()
                .is_none_or(|t| t.zone != crate::events::TEMPLE_ZONE)
    }

    /// Swift from before ends as it goes among enemies, but a rogue's own.
    pub(super) fn drop_swift(&mut self) {
        if self.job != 2 {
            self.supplies.buffs[SWIFT] = (0, 0);
        }
    }

    fn can_buff(&self, m: &life::Ally, b: Buff) -> bool {
        m.alive
            && (m.hunting || (m.coming && b.slot == SWIFT))
            && (b.slot != SWIFT || m.id == self.id || !self.runs_alone())
            && m.zone == self.zone
            && m.covered & (1 << b.slot) == 0
            && (m.x - self.x).hypot(m.z - self.z) <= b.range
    }
}

impl Squad {
    pub(super) fn apply_paid_wolf(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        caster: u16,
        skill: u32,
        serial: u16,
        now: u64,
    ) {
        let caster_slot = Self::slot(caster);
        let b = &self.brains[caster_slot];
        let class = class_for(b.nation, b.job, b.level);
        let Some(spell) = config
            .support
            .buffs
            .get(&class)
            .and_then(|v| v.iter().find(|s| s.id == skill && s.slot == WOLF))
            .copied()
        else {
            return;
        };
        let Some(party) = b.party.and_then(|id| self.parties.get(&id)) else {
            return;
        };
        let targets: Vec<_> = party
            .members
            .iter()
            .copied()
            .filter(|&id| b.can_buff(&self.brains[Self::slot(id)].ally(), spell))
            .collect();
        let mut out = Vec::new();
        for id in targets {
            self.brains[Self::slot(id)].apply_buff(
                Grant {
                    caster,
                    target: id,
                    spell,
                    serial,
                },
                now,
                &mut out,
                &mut self.counters,
            );
        }
        for event in out {
            hub.broadcast_visual(event.actor, event.target, None, &event.packet);
        }
    }
}

#[cfg(test)]
impl Squad {
    pub(crate) fn wait_together(&mut self, ids: &[u16], at: Position) {
        self.force_party(ids);
        for &id in ids {
            let b = &mut self.brains[usize::from(id - HUNTER_FIRST)];
            b.x = f32::from(at.x);
            b.z = f32::from(at.z);
            b.state = State::Idle { until: u64::MAX };
            b.supplies = Supplies::new(3000);
        }
    }
    /// Fire resistance and whether anything harmful lasts on it.
    pub(crate) fn aid_state(&self, id: u16, now: u64) -> (u16, bool, bool) {
        let b = &self.brains[usize::from(id - HUNTER_FIRST)];
        let (lasting, held) = b.war_harm(now);
        (b.defended().resistance[0], lasting, held)
    }
    pub(crate) fn expire_support_for_test(&mut self, id: u16, now: u64) {
        self.brains[usize::from(id - HUNTER_FIRST)].expire_support(now);
    }
    pub(crate) fn support_state(&self, id: u16, s: &Config) -> (u16, u16, u16, u16, u64) {
        let b = &self.brains[usize::from(id - HUNTER_FIRST)];
        (
            b.supplies.mana,
            b.max_hp,
            b.defended().defence,
            b.speed(&s.settings),
            b.power_percent(),
        )
    }
}

#[cfg(test)]
impl Squad {
    pub(crate) fn check_shared_support(&mut self, config: &Config, job: u8) {
        let ids = [
            HUNTER_FIRST,
            HUNTER_FIRST + 1,
            HUNTER_FIRST + 2,
            HUNTER_FIRST + 3,
        ];
        let at = self.brains[0].pos();
        self.wait_together(&ids, at);
        for b in &mut self.brains {
            b.job = job;
            b.level = 40;
            b.hp = 1000;
            b.max_hp = 1000;
            b.heals.clear();
        }
        let group = self.party_views().into_values().next().unwrap();
        let mut acts = Acts {
            out: &mut Vec::new(),
            strikes: &mut Vec::new(),
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut Default::default(),
            counters: &mut Default::default(),
        };
        for b in &mut self.brains[..2] {
            assert!(b.support_step(config, 500, Some(&group), &mut acts));
        }
        let first = self.brains[0].supplies.channel.unwrap();
        let second = self.brains[1].supplies.channel.unwrap();
        if job == 2 {
            assert_eq!(first.spell.slot, WOLF);
            assert_eq!(second.spell.slot, SWIFT);
        } else {
            assert_eq!(first.spell.slot, HP);
            assert_eq!(second.spell.slot, HP);
            assert_ne!(first.target, second.target);
        }
        // On the next tick a fresh observer still sees the pending cast.
        let mut reserved = Reservations::default();
        reserved.observe(&self.brains[0], Some(&group), 20.0);
        assert!(reserved.buffs.contains(&(first.target, first.spell.slot)));
        for b in &mut self.brains[..2] {
            assert!(b.support_step(config, 2500, Some(&group), &mut acts));
        }
        assert_eq!(acts.buffs.len(), if job == 2 { 5 } else { 2 });
        assert_eq!(
            acts.buffs
                .iter()
                .map(|g| (g.target, g.spell.slot))
                .collect::<HashSet<_>>()
                .len(),
            acts.buffs.len()
        );
        // Start a fresh cast. Invalidating party membership must release it
        // immediately, before another caster decides what to cast.
        let b = &mut self.brains[0];
        b.supplies = Supplies::new(3000);
        *acts.reserved = Reservations::default();
        acts.buffs.clear();
        assert!(b.support_step(config, 3000, Some(&group), &mut acts));
        b.party = None;
        let mut released = Reservations::default();
        released.observe(b, None, 20.0);
        assert!(released.buffs.is_empty());
        assert!(b.support_step(config, 3500, None, &mut acts));
        assert!(b.supplies.channel.is_none());
        assert!(acts.buffs.is_empty());
        assert_eq!(b.supplies.mana, 3000);
        assert_eq!(acts.out.last().unwrap().packet[1], 4);
    }

    pub(crate) fn check_shared_heals(&mut self, config: &Config) {
        let ids = [
            HUNTER_FIRST,
            HUNTER_FIRST + 1,
            HUNTER_FIRST + 2,
            HUNTER_FIRST + 3,
        ];
        let at = self.brains[0].pos();
        self.wait_together(&ids, at);
        for b in &mut self.brains {
            b.job = 4;
            b.level = 40;
            b.hp = 1000;
            b.max_hp = 1000;
            b.heals = [111536, 111527]
                .into_iter()
                .map(|id| Skill {
                    id,
                    info: config.info[&id],
                    ready_at: 0,
                })
                .collect();
        }
        let big = self.brains[0].heals[0].info.heal;
        let small = self.brains[0].heals[1].info.heal;
        assert!(big > small);
        for b in &mut self.brains[2..4] {
            b.max_hp = small as u16;
            b.hp = 1;
        }
        let mut group = self.party_views().into_values().next().unwrap();
        let mut reserved = Reservations::default();
        for (i, b) in self.brains[..2].iter_mut().enumerate() {
            assert!(b.start_heal(config, Some(&group), 0, &mut reserved));
            let h = b.heal.as_ref().unwrap();
            assert_eq!(h.target, ids[2 + i]);
            assert_eq!(h.skill, 1, "use the smaller sufficient heal first");
            b.heal = None;
        }
        // A much larger deficit needs two priests. Release the first claim
        // if it is interrupted, the target moves away, or the priest dies.
        group.members[2].max_hp = (big * 3) as u16;
        group.members[3].hp = group.members[3].max_hp;
        let mut pending = Reservations::default();
        for b in &mut self.brains[..2] {
            assert!(b.start_heal(config, Some(&group), 100, &mut pending));
            assert_eq!(b.heal.as_ref().unwrap().target, ids[2]);
            assert_eq!(b.heal.as_ref().unwrap().skill, 0);
        }
        let b = &mut self.brains[0];
        let mut valid = Reservations::default();
        valid.observe(b, Some(&group), 20.0);
        assert_eq!(valid.healing[&ids[2]], big);
        group.members[2].x += 500.0;
        let mut released = Reservations::default();
        released.observe(b, Some(&group), 20.0);
        assert!(released.healing.is_empty());
        let paid = b.supplies.mana;
        let cost = b.heals[b.heal.as_ref().unwrap().skill].info.mana;
        let mut acts = Acts {
            out: &mut Vec::new(),
            strikes: &mut Vec::new(),
            curses: &mut Vec::new(),
            skill_hits: &mut HashSet::new(),
            heals: &mut Vec::new(),
            buffs: &mut Vec::new(),
            reserved: &mut released,
            counters: &mut Default::default(),
        };
        assert!(!b.heal_step(config, Some(&group), 101, &mut acts));
        assert_eq!(b.supplies.mana, paid + cost);
        assert!(b.heal.is_none() && acts.heals.is_empty());
        assert_eq!(acts.out.last().unwrap().packet[1], 4);
        group.members[2].x -= 500.0;
        let b = &mut self.brains[1];
        b.hp = 0;
        released.observe(b, Some(&group), 20.0);
        assert!(released.healing.is_empty());
    }
}

#[cfg(test)]
impl Squad {
    /// Pools and the base potion grade per class and level band of the
    /// natural bots (simulation report).
    pub(crate) fn potion_report_for_test(&self, config: &Config) -> Vec<String> {
        let book = &config.support;
        let mut rows: std::collections::BTreeMap<(u8, u8), Vec<(f64, f64)>> = Default::default();
        for b in self.brains.iter().filter(|b| b.natural() && b.hp > 0) {
            rows.entry((b.job, b.level / 10 * 10))
                .or_default()
                .push((f64::from(b.max_hp), f64::from(b.supplies.max_mana)));
        }
        let mut lines = Vec::new();
        for ((job, band), pools) in rows {
            let n = pools.len() as f64;
            let hp = pools.iter().map(|p| p.0).sum::<f64>() / n;
            let mp = pools.iter().map(|p| p.1).sum::<f64>() / n;
            let grade = |mp_kind: bool, pool: f64, level: u8| {
                let options = book.potions(mp_kind);
                wanted_rung(&options, &|_| 0, pool, job, level, mp_kind, 0)
                    .map_or(0, |i| options[i].0)
            };
            lines.push(format!(
                "POTIONS job {job} level {band}+: {} bots, avg HP {hp:.0} -> {}, avg MP {mp:.0} -> {}",
                pools.len(),
                grade(false, hp, band + 5),
                grade(true, mp, band + 5)
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_hp_buff_expiring_after_a_refit_lowered_the_maximum_never_panics() {
        let mut b = Brain::vacant(HUNTER_FIRST);
        b.supplies = Supplies::new(100);
        // A refit recomputed the maximum below the buff's bonus.
        b.supplies.buffs[HP] = (400, 1_000);
        b.max_hp = 300;
        b.hp = 300;
        assert_eq!(b.hp_buff(), 400);
        b.expire_support(2_000);
        assert_eq!((b.max_hp, b.hp), (1, 1));
        assert_eq!(b.hp_buff(), 0);
    }

    const LIFE: u32 = 389011000;
    const LOVE: u32 = 389012000;
    const GRACE: u32 = 389013000;
    const FAVORS: u32 = 389014000;
    const SPIRIT: u32 = 389016000;
    const INTELLIGENCE: u32 = 389017000;
    const SAGACITY: u32 = 389018000;
    const WISDOM: u32 = 389019000;

    #[test]
    fn the_wanted_grade_is_the_cheapest_that_matters_and_steps_up_only_on_request() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        let item = |mp: bool, pool: f64, job: u8, level: u8, up: u8| {
            let options = book.potions(mp);
            wanted_rung(&options, &|_| 0, pool, job, level, mp, up).map(|i| options[i].0)
        };
        // A warrior's HP: Life for a small pool, Love, then Grace from about
        // 1,000 points, and never Favors on its own however big the pool.
        assert_eq!(item(false, 300.0, 1, 10, 0), Some(LIFE));
        assert_eq!(item(false, 640.0, 1, 25, 0), Some(LOVE));
        assert_eq!(item(false, 1275.0, 1, 46, 0), Some(GRACE));
        assert_eq!(item(false, 9000.0, 1, 80, 0), Some(GRACE));
        assert_eq!(item(false, 1275.0, 1, 46, 1), Some(FAVORS));
        assert_eq!(item(false, 1275.0, 1, 46, 2), Some(FAVORS), "the top grade");
        // Mana: Intelligence for a rogue, Sagacity for a mage's big pool.
        assert_eq!(item(true, 60.0, 2, 5, 0), Some(SPIRIT));
        assert_eq!(item(true, 680.0, 2, 33, 0), Some(INTELLIGENCE));
        assert_eq!(item(true, 2194.0, 3, 45, 0), Some(SAGACITY));
        assert_eq!(item(true, 2194.0, 3, 45, 1), Some(WISDOM));
        // A priest takes Sagacity from level 35 whatever its pool, Wisdom
        // only on pressure; below that level the pool decides.
        assert_eq!(item(true, 700.0, 4, 34, 0), Some(INTELLIGENCE));
        assert_eq!(item(true, 700.0, 4, 35, 0), Some(SAGACITY));
        assert_eq!(item(true, 700.0, 4, 35, 1), Some(WISDOM));
        // Without prices the order of the grades decides, with them the
        // cheapest point among the grades big enough.
        let options = book.potions(false);
        let dear_life = |i: u32| if i == LIFE { 10_000 } else { 100 };
        assert_eq!(
            wanted_rung(&options, &dear_life, 300.0, 1, 10, false, 0).map(|i| options[i].0),
            Some(GRACE),
            "the price per point decides among the grades big enough (then the cap)"
        );
    }

    #[test]
    fn pressure_steps_a_grade_up_and_a_calm_period_steps_it_back_down() {
        let mut tier = PotionTier::default();
        // Drinks a cooldown apart (slow) are not pressure.
        for n in 0..6 {
            tier.drinking(0, n * 10_000, 2_000, true);
        }
        assert_eq!(tier.up, [0, 0]);
        // Four back to back and still low are.
        for n in 0..4 {
            tier.drinking(0, 100_000 + n * 2_000, 2_000, true);
        }
        assert_eq!(tier.up, [1, 0]);
        // The chain starts over: four more step up again, to the limit.
        for n in 0..12 {
            tier.drinking(0, 200_000 + n * 2_000, 2_000, true);
        }
        assert_eq!(tier.up[0], MAX_TIER_UP);
        let at = 300_000;
        tier.pressure(0, at);
        tier.settle(at + TIER_DECAY_MS - 1);
        assert_eq!(tier.up[0], MAX_TIER_UP);
        tier.settle(at + TIER_DECAY_MS);
        assert_eq!(tier.up[0], MAX_TIER_UP - 1);
        tier.settle(at + 2 * TIER_DECAY_MS);
        assert_eq!(tier.up[0], 0);
        // A death right after drinking is pressure on health, one without is not.
        let mut dead = PotionTier::default();
        dead.drinking(0, 1_000, 2_000, true);
        dead.died(20_000);
        assert_eq!(dead.up, [1, 0]);
        let mut sudden = PotionTier::default();
        sudden.died(20_000);
        assert_eq!(sudden.up, [0, 0]);
        // One drink counts for one death at most.
        dead.settle(20_000 + TIER_DECAY_MS);
        dead.died(21_000 + TIER_DECAY_MS);
        assert_eq!(dead.up, [0, 0], "the second death had no drink of its own");
        // Drinks that bring the pool back over half are no pressure, however
        // fast they come (a caster spending mana as it casts).
        let mut caster = PotionTier::default();
        for n in 0..12 {
            caster.drinking(1, n * 2_000, 2_000, false);
        }
        assert_eq!(caster.up, [0, 0]);
    }

    #[test]
    fn a_natural_bot_drinks_the_cheap_grade_first_and_the_dear_one_on_pressure() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        let bot = |up: u8, carried: &[(u32, u16)]| {
            let mut b = Brain::vacant(HUNTER_FIRST);
            b.job = 1;
            b.level = 46;
            b.max_hp = 1275;
            b.hp = 100;
            b.supplies = Supplies::new(100);
            b.supplies.mana = 100;
            b.supplies.tier.up[0] = up;
            b.nat = Some(Box::default());
            let nat = b.nat.as_mut().unwrap();
            for (slot, &(id, count)) in carried.iter().enumerate() {
                nat.bag[slot] = crate::starter::Item {
                    id,
                    durability: 1,
                    count,
                    flag: 0,
                };
            }
            b
        };
        let drunk = |mut b: Brain| {
            let mut counters = Counters::default();
            b.drink(&book, true, 0, &mut Vec::new(), &mut counters);
            b.supplies.drink.map(|(p, _)| p.item)
        };
        let both = [(FAVORS, 5), (GRACE, 5)];
        assert_eq!(drunk(bot(0, &both)), Some(GRACE), "the cheap grade first");
        assert_eq!(drunk(bot(1, &both)), Some(FAVORS), "pressure: the dear one");
        assert_eq!(
            drunk(bot(0, &[(FAVORS, 5)])),
            Some(FAVORS),
            "nothing cheaper left"
        );
        assert_eq!(drunk(bot(0, &[(LIFE, 5), (GRACE, 5)])), Some(GRACE));
        assert_eq!(drunk(bot(0, &[])), None);
    }

    #[test]
    fn drinks_share_a_timer_and_cannot_restore_dead_hunters() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        let mut counters = Counters::default();
        assert_eq!(book.drinks.len(), 9);
        let mut b = Brain::vacant(HUNTER_FIRST);
        b.max_hp = 500;
        b.hp = 100;
        b.supplies = Supplies::new(1000);
        b.supplies.mana = 10;
        let mut out = Vec::new();
        b.drink(&book, false, 0, &mut out, &mut counters);
        assert_eq!(b.hp, 100);
        b.drink(&book, false, 500, &mut out, &mut counters);
        assert_eq!(b.hp, 500);
        b.drink(&book, false, 1999, &mut out, &mut counters);
        assert_eq!(out.len(), 2);
        b.drink(&book, false, 2000, &mut out, &mut counters);
        b.drink(&book, false, 2500, &mut out, &mut counters);
        assert_eq!(b.supplies.mana, 1000);
        assert_eq!(out.len(), 4);
        assert_eq!((counters.hp_potions, counters.mp_potions), (1, 1));
        b.hp = 1;
        b.drink(&book, false, 4000, &mut out, &mut counters);
        b.hp = 0;
        b.reset_supplies(1000);
        assert!(b.supplies.drink.is_none());
        assert_eq!(b.hp, 0);
    }
    #[test]
    fn natural_bots_drink_only_potions_they_carry_one_per_drink() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        let hp = book.potions(false);
        assert!(hp.len() >= 4 && hp.iter().all(|(item, _)| item / 1_000_000 == 389));
        assert!(!book.potions(true).is_empty());
        let (item, _) = hp[0];
        let mut counters = Counters::default();
        let mut b = Brain::vacant(HUNTER_FIRST);
        b.max_hp = 500;
        b.hp = 100;
        b.supplies = Supplies::new(1000);
        b.supplies.mana = 1000;
        b.nat = Some(Box::default());
        let mut out = Vec::new();
        // Nothing carried: no drink (the seeded hunters' free supply is gone).
        b.drink(&book, true, 0, &mut out, &mut counters);
        assert!(b.supplies.drink.is_none() && out.is_empty());
        b.nat.as_mut().unwrap().bag[3] = crate::starter::Item {
            id: item,
            durability: 1,
            count: 2,
            flag: 0,
        };
        b.drink(&book, true, 0, &mut out, &mut counters);
        assert!(b.supplies.drink.is_some());
        assert_eq!(b.nat.as_ref().unwrap().count_of(item), 1, "one is used");
        assert!(b.nat.as_ref().unwrap().items_dirty);
    }
    #[test]
    fn hp_and_armour_expire_once_and_never_stack() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        let mut counters = Counters::default();
        let mut b = Brain::vacant(HUNTER_FIRST);
        b.hp = 100;
        b.max_hp = 150;
        let mut out = Vec::new();
        for id in [111606, 111603, 111606] {
            let spell = *book.buffs[&111].iter().find(|s| s.id == id).unwrap();
            b.apply_buff(
                Grant {
                    target: b.id,
                    caster: b.id,
                    serial: 1,
                    spell,
                },
                10,
                &mut out,
                &mut counters,
            );
        }
        assert_eq!(
            (b.hp, b.max_hp, b.defended().defence),
            (160, 210, b.stats.defence + 20)
        );
        assert_eq!(out.len(), 2);
        b.expire_support(600009);
        assert_eq!(b.max_hp, 210);
        b.expire_support(600010);
        b.expire_support(600011);
        assert_eq!(
            (b.hp, b.max_hp, b.defended().defence),
            (150, 150, b.stats.defence)
        );
    }
}

#[cfg(test)]
mod swift_tests {
    use super::*;

    #[test]
    fn a_rogue_makes_its_party_swift_before_itself_the_priest_first() {
        let member = |id: u16, job: u8, x: f32, swift: bool| {
            let mut b = Brain::vacant(id);
            b.job = job;
            b.hp = 100;
            b.max_hp = 100;
            b.x = x;
            b.zone = 1;
            b.state = State::Idle { until: 0 };
            b.supplies.buffs[SWIFT].0 = if swift { 150 } else { 0 };
            let mut ally = b.ally();
            ally.covered = if swift { 1 << SWIFT } else { 0 };
            ally
        };
        let mut rogue = Brain::vacant(1);
        rogue.zone = 1;
        let next = |members: Vec<life::Ally>| {
            let group = life::PartyInfo {
                leader: 1,
                members,
                human_fighter: false,
                human_target: None,
                focus: None,
                mages: None,
                disguised: None,
            };
            let near = |m: &&life::Ally| m.x <= 100.0 && m.covered & (1 << SWIFT) == 0;
            rogue.swift_first(&group, near).map(|m| m.id)
        };
        let me = member(1, 2, 0.0, false);
        let all =
            |warrior, priest| vec![me, member(2, 1, 20.0, warrior), member(3, 4, 60.0, priest)];
        assert_eq!(next(all(false, false)), Some(3), "the priest");
        assert_eq!(next(all(false, true)), Some(2));
        assert_eq!(next(all(true, true)), Some(1), "itself last");
        // One a little out of reach: it waits with its own.
        assert_eq!(next(vec![me, member(2, 1, 300.0, false)]), None);
        assert_eq!(next(vec![me, member(2, 1, 900.0, false)]), Some(1));
    }

    /// Owner rule: among enemies warriors run at a player's ordinary pace; only
    /// a rogue makes itself swift there.
    #[test]
    fn among_enemies_only_the_rogue_is_swift() {
        let swift = Buff {
            id: 107_010,
            slot: SWIFT,
            value: 150,
            level: 10,
            mana: 1,
            range: 500.0,
            cast: 0,
            duration: 600_000,
        };
        let at_war = |b: &mut Brain| {
            b.war = Some(war::Warrior::new(1, (0.0, 0.0), (1, 0.0, 0.0), None));
        };
        let someone = |id: u16, job: u8| {
            let mut b = Brain::vacant(id);
            (b.job, b.hp, b.max_hp, b.zone) = (job, 100, 100, 1);
            b.state = State::Idle { until: 0 };
            b
        };
        let (mut rogue, mut warrior) = (someone(1, 2), someone(2, 1));
        let ally = |b: &Brain| {
            let mut a = b.ally();
            (a.alive, a.hunting, a.covered) = (true, true, 0);
            a
        };
        assert!(rogue.can_buff(&ally(&warrior), swift), "at its spot");
        at_war(&mut rogue);
        assert!(!rogue.can_buff(&ally(&warrior), swift));
        assert!(rogue.can_buff(&ally(&rogue), swift), "itself");
        // What they have from before ends as they go there.
        for b in [&mut rogue, &mut warrior] {
            b.supplies.buffs[SWIFT] = (150, u64::MAX);
            b.drop_swift();
        }
        assert_eq!(rogue.supplies.buffs[SWIFT].0, 150);
        assert_eq!(warrior.supplies.buffs[SWIFT].0, 0);
    }
}

/// Counts for the simulation, one look per call: natural bots of a party with a
/// living priest in the zone, how they stand and fall while it is far off.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Escort {
    fights: usize,
    alone: usize,
    deaths: usize,
    alone_deaths: usize,
    walkers: usize,
    swift: usize,
    dead: HashSet<u16>,
    apart: HashSet<u16>,
}

#[cfg(test)]
impl Squad {
    pub(crate) fn escort_for_test(&self, config: &Config, e: &mut Escort) {
        for party in self.parties.values() {
            let all: Vec<&Brain> = party
                .members
                .iter()
                .map(|&m| &self.brains[Self::slot(m)])
                .collect();
            if !all.iter().all(|b| b.natural()) {
                continue;
            }
            for b in all.iter().filter(|b| b.job != 4) {
                let healer = all
                    .iter()
                    .filter(|p| {
                        p.job == 4
                            && p.hp > 0
                            && p.zone == b.zone
                            && matches!(p.plan, Plan::Hunt | Plan::Visit(_))
                    })
                    .map(|p| (p.x - b.x).hypot(p.z - b.z))
                    .min_by(f32::total_cmp);
                let dead = matches!(b.state, State::Dead { .. });
                if dead {
                    if e.dead.insert(b.id) && healer.is_some() {
                        e.deaths += 1;
                        e.alone_deaths += usize::from(e.apart.contains(&b.id));
                    }
                    continue;
                }
                e.dead.remove(&b.id);
                e.apart.remove(&b.id);
                if healer.is_some_and(|d| d > metres(40.0)) {
                    e.apart.insert(b.id);
                }
                if b.plan != Plan::Hunt {
                    continue;
                }
                let area = &config.areas[b.area];
                let near = (b.x - metres(area.x)).hypot(b.z - metres(area.z))
                    <= metres(area.radius + SPOT_MARGIN_M);
                if near && healer.is_some() && matches!(b.state, State::Fight { .. }) {
                    e.fights += 1;
                    e.alone += usize::from(e.apart.contains(&b.id));
                }
                if matches!(b.state, State::Walk) && !near && all.iter().any(|r| r.job == 2) {
                    e.walkers += 1;
                    e.swift += usize::from(b.supplies.buffs[SWIFT].0 > 0);
                }
            }
        }
    }
}

#[cfg(test)]
impl std::fmt::Display for Escort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "fighting {} with the priest over 40 m off {} | deaths {} of them so {} | walking {} swift {}",
            self.fights, self.alone, self.deaths, self.alone_deaths, self.walkers, self.swift
        )
    }
}
