//! Hunter-only support. Native spells supply costs, ranges, durations and visuals.
//! No player party, inventory, or persistent effect is involved.
use super::*;

const HP: usize = 0;
const AC: usize = 1;
const WOLF: usize = 2;
const SWIFT: usize = 3;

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
#[derive(Clone, Copy)]
struct Potion {
    id: u32,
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
            if matches!(id,490011..=490014|490017..=490020)
                && spell.types == [3, 0]
                && spell.moral == 1
            {
                let Some(row) = catalog.effects.get(&(3, id)) else {
                    continue;
                };
                let mp = id >= 490017;
                if crate::combat::integer(row, 2) == if mp { 2 } else { 1 }
                    && crate::combat::integer(row, 3) > 0
                {
                    book.drinks.push(Potion {
                        id,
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

#[derive(Default)]
pub(super) struct Supplies {
    pub(super) mana: u16,
    max_mana: u16,
    regen_at: u64,
    pub(super) drink_at: u64,
    drink: Option<(Potion, u64)>,
    buffs: [(u16, u64); 4],
    channel: Option<Channel>,
    next_buff: u64,
    pub(super) progress: u64,
    pub(super) pursuit: Option<(u16, u64)>,
    pub(super) pickup: Option<(Position, u64)>,
}
impl Supplies {
    pub(super) fn new(max_mana: u16) -> Self {
        Self {
            mana: max_mana,
            max_mana,
            ..Self::default()
        }
    }
    pub(super) fn cancel(&mut self) {
        self.channel = None;
        self.drink = None;
        self.pursuit = None;
        self.pickup = None;
    }
}

impl Brain {
    pub(super) fn reset_supplies(&mut self, mp: u16) {
        self.max_hp = self.max_hp.saturating_sub(self.supplies.buffs[HP].0);
        self.supplies = Supplies::new(mp);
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
    pub(super) fn expire_support(&mut self, now: u64) {
        for (slot, (value, until)) in self.supplies.buffs.iter_mut().enumerate() {
            if *value == 0 || now < *until {
                continue;
            }
            if slot == HP {
                self.max_hp -= *value;
                self.hp = self.hp.min(self.max_hp);
                self.dirty = true;
            }
            if slot == SWIFT {
                self.packet_due = true;
            }
            *value = 0;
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
    pub(super) fn apply_buff(&mut self, grant: Grant, now: u64, out: &mut Vec<Out>) {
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
        out.push(Out {
            actor: grant.caster,
            target: Some(self.id),
            packet: skill_packet(3, b.id, grant.caster, self.id, 4, grant.serial),
        });
    }
    fn mana_starved(&self) -> bool {
        !self.heals.iter().any(|h| h.info.mana <= self.supplies.mana)
    }
    fn drink(&mut self, book: &Book, now: u64, out: &mut Vec<Out>) {
        let s = &mut self.supplies;
        if let Some((p, until)) = s.drink {
            if now >= until {
                s.drink = None;
                if p.mp {
                    s.mana = s.mana.saturating_add(p.amount).min(s.max_mana);
                } else {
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
        let mut choices = book.drinks.iter().filter(|p| p.mp != hp);
        if let Some(&p) = choices
            .clone()
            .find(|p| p.amount >= missing)
            .or_else(|| choices.next_back())
        {
            s.drink_at = now + p.cooldown;
            s.drink = Some((p, now + p.cast));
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
            self.drink(book, now, acts.out);
            if self.supplies.drink.is_some() {
                return true;
            }
        }
        if let Some(c) = self.supplies.channel {
            if now < c.until {
                return true;
            }
            self.supplies.channel = None;
            self.supplies.next_buff = now + 1500;
            let mut sent = false;
            if let Some(group) = info.filter(|_| self.party == Some(c.party)) {
                for ally in &group.members {
                    if (c.spell.slot == WOLF || ally.id == c.target)
                        && self.can_buff(ally, c.spell)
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
            if !sent {
                self.supplies.mana = self
                    .supplies
                    .mana
                    .saturating_add(c.spell.mana)
                    .min(self.supplies.max_mana);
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
        if now < self.supplies.next_buff
            || self.plan != Plan::Hunt
            || !matches!(self.state, State::Idle { .. })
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
                    && u32::from(m.hp) * 100
                        < u32::from(m.max_hp) * config.settings.heal_below_percent
                    && (m.x - self.x).hypot(m.z - self.z) <= metres(config.settings.heal_range_m)
            })
        {
            return false;
        }
        for &b in list {
            if b.level > u16::from(self.level) || b.mana > self.supplies.mana {
                continue;
            }
            if let Some(ally) = group.members.iter().find(|m| self.can_buff(m, b)) {
                let target = if b.slot == WOLF { self.id } else { ally.id };
                self.serial = self.serial.wrapping_add(1).max(1);
                self.supplies.mana -= b.mana;
                self.supplies.channel = Some(Channel {
                    spell: b,
                    party,
                    target,
                    until: now + b.cast,
                    serial: self.serial,
                });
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
    fn can_buff(&self, m: &life::Ally, b: Buff) -> bool {
        m.alive
            && m.hunting
            && m.zone == self.zone
            && m.covered & (1 << b.slot) == 0
            && (m.x - self.x).hypot(m.z - self.z) <= b.range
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
mod tests {
    use super::*;

    #[test]
    fn drinks_share_a_timer_and_cannot_restore_dead_hunters() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
        assert_eq!(book.drinks.len(), 8);
        let mut b = Brain::vacant(HUNTER_FIRST);
        b.max_hp = 500;
        b.hp = 100;
        b.supplies = Supplies::new(1000);
        b.supplies.mana = 10;
        let mut out = Vec::new();
        b.drink(&book, 0, &mut out);
        assert_eq!(b.hp, 100);
        b.drink(&book, 500, &mut out);
        assert_eq!(b.hp, 500);
        b.drink(&book, 1999, &mut out);
        assert_eq!(out.len(), 2);
        b.drink(&book, 2000, &mut out);
        b.drink(&book, 2500, &mut out);
        assert_eq!(b.supplies.mana, 1000);
        assert_eq!(out.len(), 4);
        b.hp = 1;
        b.drink(&book, 4000, &mut out);
        b.hp = 0;
        b.reset_supplies(1000);
        assert!(b.supplies.drink.is_none());
        assert_eq!(b.hp, 0);
    }
    #[test]
    fn hp_and_armour_expire_once_and_never_stack() {
        let Ok(catalog) = skills::Catalog::load(&reko_common::game_dir()) else {
            return;
        };
        let book = Book::load(&catalog);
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
