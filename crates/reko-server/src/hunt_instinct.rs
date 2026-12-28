//! What a bot does by instinct against people (owner rule: it fights like a
//! real player). Nearly dead it runs to its friends and comes back healed, it
//! goes for whoever killed it, and hard pressed it calls the parties of its
//! nation that are near (`fields::lead_groups` sends them).

use super::fields::SIGHT_M;
use super::war::{ENEMY_M, way_down};
use super::*;

type At = (f32, f32);

/// It runs only while it was hit within this (ms).
const HIT_MS: u64 = 4_000;
/// How long it runs at most, and how long it then stands its ground (ms).
const RUN_MS: u64 = 9_000;
const NERVE_MS: u64 = 35_000;
/// An enemy this near is run from (metres); nobody this near: it is safe.
const CLOSE_M: f32 = 22.0;
const SAFE_M: f32 = 32.0;
/// Healed up to this share of its health (percent) it turns round.
const HEALED: u32 = 55;
/// Friends this near are run to, and the better the farther off the enemy.
const FRIEND_M: f32 = 65.0;
/// It remembers who killed it this long, and calls for help this often (ms).
const GRUDGE_MS: u64 = 10 * 60_000;
const CALL_MS: u64 = 45_000;
/// A call is answered while it is this fresh (ms).
const FRESH_MS: u64 = 6_000;

/// An enemy as the instinct sees it.
#[derive(Clone, Copy)]
pub(super) struct Foe {
    pub at: At,
    /// Its health in percent.
    pub health: u32,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Instinct {
    /// Who hit it last, and when.
    hit: Option<(u16, u64)>,
    /// Who killed it, where, and until when it remembers.
    grudge: Option<(u16, At, u64)>,
    runs_until: u64,
    nerve_until: u64,
    /// When it called for help.
    called: u64,
}

impl Instinct {
    pub(super) fn struck(&mut self, by: u16, now: u64) {
        self.hit = Some((by, now));
    }

    pub(super) fn killed(&mut self, by: u16, at: At, now: u64) {
        self.grudge = Some((by, at, now + GRUDGE_MS));
        self.runs_until = 0;
        self.nerve_until = 0;
    }

    /// Its killer, and where that was.
    pub(super) fn grudge(&self, now: u64) -> Option<(u16, At)> {
        self.grudge.filter(|g| now < g.2).map(|g| (g.0, g.1))
    }

    /// The one it had a grudge against is dead.
    pub(super) fn avenged(&mut self, target: u16) -> bool {
        self.grudge.take_if(|g| g.0 == target).is_some()
    }

    /// Hit within the last seconds.
    pub(super) fn hit_lately(&self, now: u64) -> bool {
        self.hit.is_some_and(|h| now < h.1 + HIT_MS)
    }

    /// Who hit it within the last seconds.
    pub(super) fn hitter(&self, now: u64) -> Option<u16> {
        self.hit.filter(|h| now < h.1 + HIT_MS).map(|h| h.0)
    }

    /// It calls the parties near for its own.
    pub(super) fn call(&mut self, now: u64) {
        self.called = now;
    }

    /// Whether the call goes out this very tick.
    pub(super) fn called_at(&self, now: u64) -> bool {
        self.called == now
    }

    /// Whether it calls for help right now.
    pub(super) fn calls(&self, now: u64) -> bool {
        self.called != 0 && now < self.called + FRESH_MS
    }
}

fn apart(a: At, b: At) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl Brain {
    fn health_percent(&self) -> u32 {
        u32::from(self.hp) * 100 / u32::from(self.max_hp).max(1)
    }

    pub(super) fn grudge(&self, now: u64) -> Option<u16> {
        Some(self.war.as_ref()?.instinct.grudge(now)?.0)
    }

    /// The share of its health at which it runs: people differ, and some never
    /// do.
    fn nerve(&self) -> u32 {
        match self.seed % 7 {
            0 => 0,
            n => 16 + 3 * n as u32,
        }
    }

    /// Calls for help when it is hit by more than it and its friends can take.
    pub(super) fn call_for_help(&mut self, foes: usize, friends: usize, now: u64) {
        let weak = self.health_percent() < 45;
        let Some(i) = self.war.as_mut().map(|w| &mut w.instinct) else {
            return;
        };
        if i.hit.is_some_and(|h| now < h.1 + HIT_MS)
            && now >= i.called + CALL_MS
            && (foes > friends + 1 || weak && foes > 0)
        {
            i.called = now;
        }
    }

    /// Runs from the enemy when it is nearly dead. True while it does.
    pub(super) fn runs_away(
        &mut self,
        config: &Config,
        foes: &[Foe],
        claims: &mut HashMap<u16, u8>,
        now: u64,
    ) -> bool {
        let (me, health, nerve) = (self.at(), self.health_percent(), self.nerve());
        let Some(war) = self.war.as_ref() else {
            return false;
        };
        let i = &war.instinct;
        let near = foes
            .iter()
            .map(|f| apart(f.at, me))
            .min_by(f32::total_cmp)
            .unwrap_or(f32::MAX);
        if now < i.runs_until {
            if near > SAFE_M || health >= HEALED {
                if let Some(w) = self.war.as_mut() {
                    w.instinct.runs_until = 0;
                }
                self.pause_for(now, 0);
                self.packet_due = true;
                return false;
            }
        } else {
            let hit = i.hit.is_some_and(|h| now < h.1 + HIT_MS);
            if !hit || now < i.nerve_until || health >= nerve || near > CLOSE_M {
                return false;
            }
            // (One lone enemy that is worse off is finished instead.)
            let mut close = foes.iter().filter(|f| apart(f.at, me) <= CLOSE_M);
            if let (Some(one), None) = (close.next(), close.next())
                && one.health <= health
            {
                return false;
            }
        }
        let Some(to) = self.refuge(config, foes, near) else {
            return false;
        };
        let runs = now < self.war.as_ref().map_or(0, |w| w.instinct.runs_until);
        if !runs {
            if let State::Fight { mob } = self.state {
                release(claims, mob);
            }
            self.supplies.pursuit = None;
            self.pause_for(now, 0);
        }
        if !self.run_to(config, to, now) || self.path.is_empty() {
            // (Arrived, or no way yet: it fights rather than stands there.)
            if runs && let Some(w) = self.war.as_mut() {
                w.instinct.runs_until = 0;
            }
            return false;
        }
        if !runs && let Some(w) = self.war.as_mut() {
            w.instinct.runs_until = now + RUN_MS;
            w.instinct.nerve_until = now + NERVE_MS;
        }
        true
    }

    /// Where it is safer: beside friends who stand farther from the enemy
    /// than it does, else (out in a zone) towards its own town.
    fn refuge(&self, config: &Config, foes: &[Foe], near: f32) -> Option<At> {
        let (me, war) = (self.at(), self.war.as_ref()?);
        let open = |p: At| match &war.trip {
            Some(t) => config.terrain.connected(t.zone, me, p),
            None => matches!(way_down(&config.terrain, me, p), Some(None)),
        };
        let safety = |p: At| {
            foes.iter()
                .map(|f| apart(f.at, p))
                .min_by(f32::total_cmp)
                .unwrap_or(SAFE_M)
                .min(SAFE_M)
        };
        war.friends
            .iter()
            .filter(|f| f.0 != self.id && apart(f.1, me) <= FRIEND_M)
            .map(|f| (safety(f.1), f.1))
            .filter(|f| f.0 >= near + 8.0 && open(f.1))
            .max_by(|a, b| {
                let worth = |f: &(f32, At)| f.0 - 0.4 * apart(f.1, me);
                worth(a).total_cmp(&worth(b))
            })
            .map(|f| f.1)
            .or_else(|| {
                let home = war.home_start();
                (war.trip.is_some() && apart(home, me) > 25.0).then_some(home)
            })
    }

    fn run_to(&mut self, config: &Config, to: At, now: u64) -> bool {
        if self.trip().is_some() {
            return self.roam_to(config, to, 3.0, now);
        }
        let kept = self
            .follow_at
            .is_some_and(|at| apart((at.0 / 10.0, at.1 / 10.0), to) <= 6.0);
        if matches!(self.state, State::Walk) && !self.path.is_empty() && kept {
            return true;
        }
        if apart(self.at(), to) <= 3.0 {
            return false;
        }
        let Found::Path(leg) = config.find_path(self.zone, self.at(), to, 4_000) else {
            return false;
        };
        self.set_path(&leg);
        self.state = State::Walk;
        self.follow_at = Some((to.0 * 10.0, to.1 * 10.0));
        self.packet_due = true;
        true
    }

    /// The enemies it sees, for its instinct.
    pub(super) fn foes_in(&self, view: &[&MobView]) -> Vec<Foe> {
        let me = self.at();
        view.iter()
            .filter(|m| m.id < war::WORLD_IDS && m.hp > 0)
            .map(|m| Foe {
                at: (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0),
                health: (u64::from(m.hp) * 100 / u64::from(m.max_hp.max(1))) as u32,
            })
            .filter(|f| apart(f.at, me) <= SIGHT_M.max(ENEMY_M))
            .collect()
    }
}

#[cfg(test)]
impl Squad {
    /// A bot of a war hit by `by`, at this share of its health, with one friend
    /// far from the enemy: whether it runs, and where it ends its way.
    pub(crate) fn flight_for_test(
        &mut self,
        config: &Config,
        bot: u16,
        seed: u64,
        percent: u16,
        foes: &[(At, u32)],
        now: u64,
    ) -> Option<At> {
        let b = &mut self.brains[Self::slot(bot)];
        b.seed = seed as _;
        let me = b.at();
        let mut war = war::Warrior::new(1, (b.x, b.z), (b.zone, b.x, b.z), None);
        war.friends = vec![(1, (me.0 - 30.0, me.1))].into();
        war.instinct.struck(2, now);
        b.war = Some(war);
        b.hp = (u32::from(b.max_hp) * u32::from(percent) / 100).max(1) as u16;
        b.pause_for(now, 0);
        let foes: Vec<Foe> = foes
            .iter()
            .map(|f| Foe {
                at: (me.0 + f.0.0, me.1 + f.0.1),
                health: f.1,
            })
            .collect();
        let mut claims = HashMap::new();
        let runs = b.runs_away(config, &foes, &mut claims, now);
        let to = b
            .path
            .last()
            .map(|&p| (p.0 / 10.0 - me.0, p.1 / 10.0 - me.1));
        b.war = None;
        b.path.clear();
        b.pause_for(now, 0);
        to.filter(|_| runs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_killer_is_remembered_until_it_is_dead_or_long_ago() {
        let mut i = Instinct::default();
        i.killed(7, (1.0, 2.0), 1_000);
        assert_eq!(i.grudge(2_000), Some((7, (1.0, 2.0))));
        assert_eq!(i.grudge(1_000 + GRUDGE_MS), None);
        assert!(!i.avenged(8));
        assert!(i.avenged(7));
        assert_eq!(i.grudge(2_000), None);
    }
}
