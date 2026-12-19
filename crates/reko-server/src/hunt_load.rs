//! Load measurements of the hunting bots: tick time (average, 95th percentile
//! and maximum, split by phase), path-search counters and a once-a-minute
//! sample of what the natural bots are doing. One INFO line per minute
//! ("hunting bot load"); nothing here changes what a bot does.
use super::*;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

/// Report and sampling interval (ms).
const REPORT_MS: u64 = 60_000;

/// Phases of a tick, in the order of `PHASE_NAMES`.
pub(super) const PRE: usize = 0;
pub(super) const INTAKE: usize = 1;
pub(super) const DECIDE: usize = 2;
pub(super) const DRIFT: usize = 3;
pub(super) const VIEW: usize = 4;
pub(super) const BRAINS: usize = 5;
pub(super) const STRIKES: usize = 6;
pub(super) const PAY: usize = 7;
pub(super) const PUBLISH: usize = 8;
pub(super) const SOCIAL: usize = 9;
pub(super) const TRADE: usize = 10;
pub(super) const SAVE: usize = 11;
const PHASES: usize = 12;
const PHASE_NAMES: [&str; PHASES] = [
    "setup", "intake", "decide", "drift", "view", "brains", "strikes", "pay", "publish", "social",
    "trade", "save",
];

/// Path-search counters (relaxed atomics: a few nanoseconds per search).
#[derive(Default)]
pub(super) struct SearchStats {
    searches: AtomicU64,
    nodes: AtomicU64,
    later_budget: AtomicU64,
    later_quiet: AtomicU64,
}

impl SearchStats {
    /// A search that ran and expanded `nodes` nodes.
    pub(super) fn searched(&self, nodes: usize) {
        self.searches.fetch_add(1, Ordering::Relaxed);
        self.nodes.fetch_add(nodes as u64, Ordering::Relaxed);
    }
    /// A search refused or cut short because the tick's budget was out.
    pub(super) fn refused_budget(&self) {
        self.later_budget.fetch_add(1, Ordering::Relaxed);
    }
    /// A long search refused by `long_quiet`.
    pub(super) fn refused_quiet(&self) {
        self.later_quiet.fetch_add(1, Ordering::Relaxed);
    }
    /// Every `Later` answered so far.
    pub(super) fn later_total(&self) -> u64 {
        self.later_budget.load(Ordering::Relaxed) + self.later_quiet.load(Ordering::Relaxed)
    }
    pub(super) fn snapshot(&self) -> [u64; 4] {
        [
            self.searches.load(Ordering::Relaxed),
            self.nodes.load(Ordering::Relaxed),
            self.later_budget.load(Ordering::Relaxed),
            self.later_quiet.load(Ordering::Relaxed),
        ]
    }
}

/// Why an idle hunter at its spot has nothing to fight (index into the arrays
/// of `Activity`).
const NONE_IN_VIEW: usize = 0;
const CLAIMED: usize = 1;
const UNREACHABLE: usize = 2;
const FREE: usize = 3;

/// What the natural bots did at the sample (Away bots are not counted).
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Activity {
    /// In a zone without a player: not simulated, only drifting.
    pub drifting: u32,
    pub walking: u32,
    pub fighting: u32,
    pub resting: u32,
    /// Plan::Hunt, standing in its area, no target, not resting.
    pub idle_spot: u32,
    /// Plan::Hunt, standing outside its area (about to route back).
    pub idle_off_area: u32,
    /// Visit, transfer, shelter or logout plans standing still.
    pub town_wait: u32,
    pub town_visit: u32,
    pub town_transfer: u32,
    pub town_other: u32,
    /// Waited for a path search (`Later`) during the last two ticks.
    pub path_wait: u32,
    pub dead: u32,
    pub stall: u32,
    /// Idle at the spot by reason: no eligible monster in view, all eligible
    /// ones claimed by others, eligible ones no way leads to (or avoided),
    /// and eligible free reachable ones (between two fights).
    pub idle: [u32; 4],
    /// Of those, party followers whose leader is fighting.
    pub follow: [u32; 4],
}

impl Activity {
    fn simulated(&self) -> u32 {
        self.walking
            + self.fighting
            + self.resting
            + self.idle_spot
            + self.idle_off_area
            + self.town_wait
            + self.path_wait
            + self.dead
            + self.stall
    }
}

/// Tick timing of the current minute.
#[derive(Default)]
pub(super) struct Load {
    ticks: u64,
    micros: Vec<u32>,
    sum_us: u64,
    max_us: u32,
    phase_us: [u64; PHASES],
    base: [u64; 4],
    exhausted: u64,
    later_ticks: u64,
    last_later: u64,
    next_report: u64,
    /// Report lines (tests print them).
    #[cfg(test)]
    pub(super) lines: Vec<String>,
}

impl Load {
    /// Adds the time since `mark` to a phase and moves the mark.
    pub(super) fn lap(&mut self, phase: usize, mark: &mut Instant) {
        let now = Instant::now();
        self.phase_us[phase] += now.duration_since(*mark).as_micros() as u64;
        *mark = now;
    }

    /// Ticks counted this minute (tests).
    #[cfg(test)]
    pub(super) fn ticks(&self) -> u64 {
        self.ticks
    }

    fn finish_tick(&mut self, config: &Config, started: Instant) {
        let us = started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
        self.micros.push(us);
        self.sum_us += u64::from(us);
        self.max_us = self.max_us.max(us);
        self.ticks += 1;
        if config.search_budget.load(Ordering::Relaxed) == 0 {
            self.exhausted += 1;
        }
        let later = config.searches.later_total();
        if later != self.last_later {
            self.later_ticks += 1;
            self.last_later = later;
        }
    }

    fn due(&mut self, now: u64) -> bool {
        if self.next_report == 0 {
            self.next_report = now + REPORT_MS;
            return false;
        }
        now >= self.next_report
    }

    fn report(&mut self, config: &Config, a: &Activity, now: u64) {
        self.next_report = now + REPORT_MS;
        self.micros.sort_unstable();
        let n = self.micros.len();
        let ms = |us: u64| us as f64 / 1000.0;
        let avg = if n == 0 {
            0.0
        } else {
            ms(self.sum_us) / n as f64
        };
        let p95 = n.checked_sub(1).map_or(0.0, |last| {
            ms(u64::from(
                self.micros[((n * 95).div_ceil(100)).saturating_sub(1).min(last)],
            ))
        });
        let now_stats = config.searches.snapshot();
        let d: Vec<u64> = now_stats
            .iter()
            .zip(self.base)
            .map(|(a, b)| a.saturating_sub(b))
            .collect();
        let phases: String = PHASE_NAMES
            .iter()
            .zip(self.phase_us)
            .map(|(name, us)| format!("{name} {:.2}", ms(us) / self.ticks.max(1) as f64))
            .collect::<Vec<_>>()
            .join(", ");
        let idle = format!(
            "none {} claimed {} unreachable {} free {}",
            a.idle[NONE_IN_VIEW], a.idle[CLAIMED], a.idle[UNREACHABLE], a.idle[FREE]
        );
        let follow = format!(
            "none {} claimed {} unreachable {} free {}",
            a.follow[NONE_IN_VIEW], a.follow[CLAIMED], a.follow[UNREACHABLE], a.follow[FREE]
        );
        let town = format!(
            "visit {} transfer {} other {}",
            a.town_visit, a.town_transfer, a.town_other
        );
        tracing::info!(
            target: "reko_server::hunt_bot",
            ticks = self.ticks,
            avg_ms = format!("{avg:.2}"),
            p95_ms = format!("{p95:.2}"),
            max_ms = format!("{:.2}", ms(u64::from(self.max_us))),
            phase_avg_ms = %phases,
            searches = d[0],
            nodes = d[1],
            later_budget = d[2],
            later_quiet = d[3],
            ticks_with_later = self.later_ticks,
            ticks_budget_exhausted = self.exhausted,
            natural_simulated = a.simulated(),
            natural_drifting = a.drifting,
            walking = a.walking,
            fighting = a.fighting,
            resting = a.resting,
            idle_at_spot = a.idle_spot,
            idle_at_spot_reason = %idle,
            idle_followers_leader_fighting = %follow,
            idle_off_area = a.idle_off_area,
            town_wait = a.town_wait,
            town_wait_plan = %town,
            path_wait = a.path_wait,
            dead = a.dead,
            at_stall = a.stall,
            "hunting bot load"
        );
        #[cfg(test)]
        self.lines.push(format!(
            "ticks {} avg {avg:.2} ms p95 {p95:.2} max {:.2} | phases: {phases} | searches {} nodes {} later budget {} quiet {} (ticks with later {}, budget exhausted {}) | simulated {} drifting {} walking {} fighting {} resting {} idle-at-spot {} [{idle}] followers of a fighting leader [{follow}] off-area {} town-wait {} [{town}] path-wait {} dead {} stall {}",
            self.ticks,
            ms(u64::from(self.max_us)),
            d[0],
            d[1],
            d[2],
            d[3],
            self.later_ticks,
            self.exhausted,
            a.simulated(),
            a.drifting,
            a.walking,
            a.fighting,
            a.resting,
            a.idle_spot,
            a.idle_off_area,
            a.town_wait,
            a.path_wait,
            a.dead,
            a.stall
        ));
        self.ticks = 0;
        self.micros.clear();
        self.sum_us = 0;
        self.max_us = 0;
        self.phase_us = [0; PHASES];
        self.base = now_stats;
        self.exhausted = 0;
        self.later_ticks = 0;
    }
}

impl Squad {
    /// Ends the tick's timing; once a minute samples what the natural bots do
    /// and writes the load line.
    pub(super) fn tick_done(&mut self, config: &Config, world: &World, now: u64, started: Instant) {
        self.load.finish_tick(config, started);
        if self.load.next_report == 0 {
            self.load.base = config.searches.snapshot();
        }
        if !self.load.due(now) {
            return;
        }
        let activity = self.activity(config, world, now);
        self.load.report(config, &activity, now);
    }

    /// Classifies the natural bots (the once-a-minute sample).
    pub(super) fn activity(&self, config: &Config, world: &World, now: u64) -> Activity {
        let s = &config.settings;
        let mut a = Activity::default();
        let mut zones: Vec<u8> = self
            .brains
            .iter()
            .filter(|b| b.was_active && b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.zone)
            .collect();
        zones.sort_unstable();
        zones.dedup();
        let view = world.hunt_view(&zones);
        let mut by_zone: HashMap<u8, Vec<&MobView>> = HashMap::new();
        for m in &view {
            by_zone.entry(m.zone).or_default().push(m);
        }
        let mut claims: HashMap<u16, u8> = HashMap::new();
        for b in &self.brains {
            if let State::Fight { mob } = b.state {
                *claims.entry(mob).or_default() += 1;
            }
        }
        let views = self.party_views();
        for b in &self.brains {
            if matches!(b.state, State::Away) || !b.natural() {
                continue;
            }
            if !b.was_active {
                a.drifting += 1;
                continue;
            }
            if matches!(b.state, State::Dead { .. }) {
                a.dead += 1;
                continue;
            }
            if matches!(b.plan, Plan::Stall(_)) && !b.stall_walk {
                a.stall += 1;
                continue;
            }
            if b.path_wait_at != 0 && now.saturating_sub(b.path_wait_at) <= 2 * s.tick_ms {
                a.path_wait += 1;
                continue;
            }
            match b.state {
                State::Fight { .. } => a.fighting += 1,
                State::Rest => a.resting += 1,
                State::Walk => a.walking += 1,
                State::Idle { .. } if b.plan == Plan::Hunt => {
                    let area = &config.areas[b.area];
                    let inside =
                        (b.x - metres(area.x)).hypot(b.z - metres(area.z)) <= metres(area.radius);
                    if !inside {
                        a.idle_off_area += 1;
                        continue;
                    }
                    a.idle_spot += 1;
                    let info = b.party.and_then(|p| views.get(&p));
                    let leader = info
                        .filter(|i| i.leader != b.id)
                        .and_then(|i| i.leader().copied())
                        .filter(|l| l.alive && l.zone == b.zone && l.hunting);
                    let limit = if info.is_some() {
                        s.party_bots_per_mob - 1
                    } else {
                        s.max_bots_per_mob
                    };
                    let mobs = by_zone.get(&b.zone).map_or(&[][..], Vec::as_slice);
                    let near_leader = |m: &MobView| {
                        b.anchor.is_some()
                            || leader.is_none_or(|l| {
                                (f32::from(m.x) - l.x).hypot(f32::from(m.z) - l.z) <= 250.0
                            })
                    };
                    let any = mobs
                        .iter()
                        .any(|m| b.eligible(config, m, &claims, u8::MAX) && near_leader(m));
                    let avoided = b.avoid.filter(|(_, until)| now < *until).map(|(id, _)| id);
                    let open: Vec<&&MobView> = mobs
                        .iter()
                        .filter(|m| {
                            Some(m.id) != avoided
                                && b.eligible(config, m, &claims, limit)
                                && near_leader(m)
                        })
                        .collect();
                    let here = b.at();
                    let reason = if !any {
                        NONE_IN_VIEW
                    } else if open.is_empty() {
                        CLAIMED
                    } else if open.iter().any(|m| {
                        config.terrain.connected(
                            b.zone,
                            here,
                            (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0),
                        )
                    }) {
                        FREE
                    } else {
                        UNREACHABLE
                    };
                    a.idle[reason] += 1;
                    if leader.is_some_and(|l| l.fighting.is_some()) {
                        a.follow[reason] += 1;
                    }
                }
                State::Idle { .. } => {
                    a.town_wait += 1;
                    match b.plan {
                        Plan::Visit(_) => a.town_visit += 1,
                        Plan::Transfer => a.town_transfer += 1,
                        _ => a.town_other += 1,
                    }
                }
                State::Dead { .. } | State::Away => {}
            }
        }
        a
    }
}
