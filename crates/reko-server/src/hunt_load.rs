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
    /// Path-search extras (pool answers and why searches found nothing).
    later_async: AtomicU64,
    misses: [AtomicU64; 4],
}

/// Why a search found no path.
#[derive(Clone, Copy)]
pub(super) enum Miss {
    /// The ends are in different walkable regions.
    Disconnected,
    /// Connected, but a search of more than `SYNC_MAX` nodes hit its cap.
    CappedLong,
    /// Connected, but a short search hit its cap (near walls).
    CappedShort,
    /// Connected and the search finished without a path.
    Other,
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
    /// A search the pool has not finished yet.
    pub(super) fn refused_async(&self) {
        self.later_async.fetch_add(1, Ordering::Relaxed);
    }
    pub(super) fn missed(&self, why: Miss) {
        self.misses[why as usize].fetch_add(1, Ordering::Relaxed);
    }
    /// Pool waits and misses: [later async, disconnected, capped long,
    /// capped short, other].
    pub(super) fn extras(&self) -> [u64; 5] {
        [
            self.later_async.load(Ordering::Relaxed),
            self.misses[0].load(Ordering::Relaxed),
            self.misses[1].load(Ordering::Relaxed),
            self.misses[2].load(Ordering::Relaxed),
            self.misses[3].load(Ordering::Relaxed),
        ]
    }
    /// Every `Later` answered so far.
    pub(super) fn later_total(&self) -> u64 {
        self.later_budget.load(Ordering::Relaxed)
            + self.later_quiet.load(Ordering::Relaxed)
            + self.later_async.load(Ordering::Relaxed)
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

/// Idle at the spot, each bot in exactly one of these (index into
/// `Activity::why`). The first four are fine (owner list): waiting for the party
/// to gather, a priest on support duty, the short beat after a kill or an
/// arrival, and every own monster of the spot dead and waiting to respawn. The
/// rest are real idling.
const WHY_PARTY: usize = 0;
const WHY_SUPPORT: usize = 1;
const WHY_READY: usize = 2;
const WHY_RESPAWN: usize = 3;
/// An eligible, reachable, unclaimed monster in view that the bot did not pick.
const WHY_FREE: usize = 4;
const WHY_CLAIMED: usize = 5;
const WHY_UNREACHABLE: usize = 6;
/// Nothing in view; spawns of the spot exist but none is inside its radius now
/// (all alive, their boxes only touch it).
const WHY_NONE_OFF: usize = 7;
/// Nothing in view and no spawn of the spot's monsters reaches its radius: the
/// spot is wrong.
const WHY_NONE_MISSING: usize = 8;
const WHY_NAMES: [&str; 9] = [
    "party",
    "support",
    "ready",
    "respawn",
    "free",
    "claimed",
    "unreachable",
    "none_off",
    "none_missing",
];

/// Killers of bots, in the order of `KILLER_NAMES`.
pub(super) const KILLED_BY_MONSTER: usize = 0;
pub(super) const KILLED_BY_BOSS: usize = 1;
pub(super) const KILLED_BY_OTHER: usize = 2;
const KILLER_NAMES: [&str; 3] = ["monster", "boss", "other"];

/// What the natural bots did at the sample (Away bots are not counted).
#[derive(Default, Debug, Clone)]
pub(super) struct Activity {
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
    /// Natural parties with a member fighting, and the distinct monsters
    /// those parties fight (focus: one each).
    pub parties_fighting: u32,
    pub party_targets: u32,
    /// Idle at the spot by reason: no eligible monster in view, all eligible
    /// ones claimed by others, eligible ones no way leads to (or avoided),
    /// and eligible free reachable ones (between two fights).
    pub idle: [u32; 4],
    /// Of those, party followers whose leader is fighting.
    pub follow: [u32; 4],
    /// The same bots by one final reason (`WHY_*`).
    pub why: [u32; 9],
    /// Bots idle with nothing near, by area (`WHY_NONE_OFF`, `WHY_NONE_MISSING`).
    pub none_by_area: HashMap<usize, u32>,
    /// Walking bots by purpose (`search::KIND_NAMES`) and the gate warps so far.
    pub walk_kinds: [u32; search::KINDS],
    pub gate_warps: u64,
}

impl Activity {
    /// Distinct monsters per fighting party (1.0 is perfect focus).
    fn targets_per_party(&self) -> f32 {
        if self.parties_fighting == 0 {
            return 0.0;
        }
        self.party_targets as f32 / self.parties_fighting as f32
    }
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
    /// Walk, search-extra and gate counters at the last report.
    walk_base: [[u64; search::KINDS]; 2],
    extra_base: [u64; 5],
    warps_base: u64,
    exhausted: u64,
    later_ticks: u64,
    last_later: u64,
    next_report: u64,
    /// Bot-minutes spent idle at a spot with none of its own monsters near, by
    /// area, since the start; and bots killed (this minute, since the start) by
    /// monster, rare boss and other.
    none_minutes: HashMap<usize, u32>,
    deaths: [u32; 3],
    deaths_total: [u64; 3],
    boss_kills: HashMap<String, u32>,
    reports: u64,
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

    /// A bot died to a killer of the given kind.
    pub(super) fn died(&mut self, kind: usize) {
        self.deaths[kind] += 1;
        self.deaths_total[kind] += 1;
    }

    /// A bot died to the named rare boss.
    pub(super) fn boss_kill(&mut self, name: String) {
        *self.boss_kills.entry(name).or_default() += 1;
    }

    /// Bots killed since the start, by killer kind (tests).
    #[cfg(test)]
    pub(super) fn deaths_total(&self) -> [u64; 3] {
        self.deaths_total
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
        config.expire_searches();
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
        let why = WHY_NAMES
            .iter()
            .zip(a.why)
            .map(|(name, n)| format!("{name} {n}"))
            .collect::<Vec<_>>()
            .join(" ");
        let deaths = KILLER_NAMES
            .iter()
            .zip(self.deaths)
            .map(|(name, n)| format!("{name} {n}"))
            .collect::<Vec<_>>()
            .join(" ");
        for (&area, &n) in &a.none_by_area {
            *self.none_minutes.entry(area).or_default() += n;
        }
        self.reports += 1;
        let mut worst: Vec<(&usize, &u32)> = self.none_minutes.iter().collect();
        worst.sort_by(|x, y| y.1.cmp(x.1).then(x.0.cmp(y.0)));
        let worst: String = worst
            .iter()
            .take(10)
            .map(|&(&area, &n)| format!("{} {n}", config.areas[area].name))
            .collect::<Vec<_>>()
            .join(", ");
        if !worst.is_empty() && self.reports.is_multiple_of(10) {
            tracing::info!(
                target: "reko_server::hunt_bot",
                spots = %worst,
                "hunting spots where bots idle with none of their monsters near (bot-minutes)"
            );
        }
        let bosses: String = {
            let mut kills: Vec<_> = self.boss_kills.iter().collect();
            kills.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            kills
                .iter()
                .take(5)
                .map(|(name, n)| format!("{name} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let town = format!(
            "visit {} transfer {} other {}",
            a.town_visit, a.town_transfer, a.town_other
        );
        let walk_now = search::walk_snapshot();
        let extras = config.searches.extras();
        let walk_text = |f: &dyn Fn(usize) -> String| {
            search::KIND_NAMES
                .iter()
                .enumerate()
                .map(|(k, name)| format!("{name} {}", f(k)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let walking_for = walk_text(&|k| a.walk_kinds[k].to_string());
        let started =
            walk_text(&|k| (walk_now[0][k].saturating_sub(self.walk_base[0][k])).to_string());
        let started_count: u64 = (0..search::KINDS)
            .map(|k| walk_now[0][k].saturating_sub(self.walk_base[0][k]))
            .sum();
        let started_m: u64 = (0..search::KINDS)
            .map(|k| walk_now[1][k].saturating_sub(self.walk_base[1][k]))
            .sum();
        let walk_avg_m = started_m.checked_div(started_count).unwrap_or(0);
        let avg_by = walk_text(&|k| {
            let n = walk_now[0][k].saturating_sub(self.walk_base[0][k]);
            (walk_now[1][k].saturating_sub(self.walk_base[1][k]) / n.max(1)).to_string()
        });
        let gate_warps = a.gate_warps.saturating_sub(self.warps_base);
        let gate_text = search::GATE_NAMES
            .iter()
            .zip(&search::GATE_N)
            .map(|(n, c)| format!("{n} {}", c.load(Ordering::Relaxed)))
            .collect::<Vec<_>>()
            .join(" ");
        let gate_text = format!(
            "{gate_text} town_commands {} town_npc_walks {} town_walks {}",
            search::TOWN_N[0].load(Ordering::Relaxed),
            search::TOWN_N[1].load(Ordering::Relaxed),
            search::TOWN_N[2].load(Ordering::Relaxed)
        );
        let misses = format!(
            "disconnected {} capped_long {} capped_short {} other {}",
            extras[1].saturating_sub(self.extra_base[1]),
            extras[2].saturating_sub(self.extra_base[2]),
            extras[3].saturating_sub(self.extra_base[3]),
            extras[4].saturating_sub(self.extra_base[4])
        );
        let later_async = extras[0].saturating_sub(self.extra_base[0]);
        self.walk_base = walk_now;
        self.extra_base = extras;
        self.warps_base = a.gate_warps;
        tracing::info!(
            target: "reko_server::hunt_bot",
            walking_for = %walking_for,
            walks_started = %started,
            walks_started_total = started_count,
            walk_avg_m = walk_avg_m,
            walk_avg_m_by = %avg_by,
            gate_warps = gate_warps,
            gate_decisions = %gate_text,
            later_async = later_async,
            search_misses = %misses,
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
            walking = a.walking,
            fighting = a.fighting,
            targets_per_fighting_party = format!("{:.2}", a.targets_per_party()),
            resting = a.resting,
            idle_at_spot = a.idle_spot,
            idle_at_spot_reason = %idle,
            idle_followers_leader_fighting = %follow,
            idle_at_spot_why = %why,
            bots_killed_by = %deaths,
            boss_kills_since_start = %bosses,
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
            "ticks {} avg {avg:.2} ms p95 {p95:.2} max {:.2} | phases: {phases} | searches {} nodes {} later budget {} quiet {} (ticks with later {}, budget exhausted {}) | simulated {} walking {} fighting {} (targets per party {:.2}) resting {} idle-at-spot {} [{idle}] followers of a fighting leader [{follow}] why [{why}] killed [{deaths}] bosses [{bosses}] none-spots [{worst}] off-area {} town-wait {} [{town}] path-wait {} dead {} stall {} | walking for [{walking_for}] started [{started}] avg {walk_avg_m} m [{avg_by}] gate warps {gate_warps} [{gate_text}] later async {later_async} misses [{misses}]",
            self.ticks,
            ms(u64::from(self.max_us)),
            d[0],
            d[1],
            d[2],
            d[3],
            self.later_ticks,
            self.exhausted,
            a.simulated(),
            a.walking,
            a.fighting,
            a.targets_per_party(),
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
        self.deaths = [0; 3];
    }
}

impl Squad {
    /// Ends the tick's timing; once a minute samples what the natural bots do
    /// and writes the load line.
    pub(super) fn tick_done(&mut self, config: &Config, world: &World, now: u64, started: Instant) {
        self.load.finish_tick(config, started);
        if self.load.next_report == 0 {
            self.load.base = config.searches.snapshot();
            self.load.extra_base = config.searches.extras();
            self.load.walk_base = search::walk_snapshot();
        }
        if !self.load.due(now) {
            return;
        }
        let activity = self.activity(config, world, now);
        self.load.report(config, &activity, now);
        self.note_long_town_idles(now);
    }

    /// Logs once each natural bot that has stood idle on a town visit for
    /// three minutes or more (a visit takes 20 to 50 s, a rest visit 3 to 8
    /// minutes), with what could hold it there.
    fn note_long_town_idles(&mut self, now: u64) {
        for b in self.brains.iter_mut() {
            let idle_visit = b.natural()
                && matches!(b.state, State::Idle { .. })
                && matches!(b.plan, Plan::Visit(_));
            if !idle_visit {
                b.town_idle_since = 0;
                b.town_idle_logged = false;
                continue;
            }
            if b.town_idle_since == 0 {
                b.town_idle_since = now;
                continue;
            }
            let limit = if b.rest_visit { 9 * 60_000 } else { 3 * 60_000 };
            if now - b.town_idle_since >= limit && !b.town_idle_logged {
                b.town_idle_logged = true;
                let until = match b.plan {
                    Plan::Visit(Some(until)) => until as i64 - now as i64,
                    _ => -1,
                };
                tracing::info!(
                    bot = b.name,
                    zone = b.zone,
                    at = ?(b.x / 10.0, b.z / 10.0),
                    idle_s = (now - b.town_idle_since) / 1000,
                    plan = ?b.plan,
                    visit_left_ms = until,
                    idle_left_ms = match b.state {
                        State::Idle { until } => until as i64 - now as i64,
                        _ => 0,
                    },
                    party = ?b.party,
                    party_rest = b.party_rest,
                    trip_member = b.trip_member,
                    rest_visit = b.rest_visit,
                    anvil_due = b.anvil_due,
                    anvil_walk = b.anvil_walk,
                    after = ?b.after,
                    hp = b.hp,
                    max_hp = b.max_hp,
                    "natural bot idle in town for minutes"
                );
            }
        }
    }

    /// Classifies the natural bots (the once-a-minute sample).
    pub(super) fn activity(&self, config: &Config, world: &World, now: u64) -> Activity {
        let s = &config.settings;
        let mut a = Activity::default();
        let mut zones: Vec<u8> = self
            .brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.zone)
            .collect();
        zones.sort_unstable();
        zones.dedup();
        let view = world.hunt_view(&zones);
        let mut by_zone: HashMap<u8, Vec<&MobView>> = HashMap::new();
        for m in &view {
            by_zone.entry(m.zone).or_default().push(m);
        }
        let spawns = world.hunt_spawns(&zones);
        // Per area: (some own spawn reaches the radius, one of them is dead).
        let mut census: HashMap<usize, (bool, bool)> = HashMap::new();
        let mut claims: HashMap<u16, u8> = HashMap::new();
        for b in &self.brains {
            if let State::Fight { mob } = b.state {
                *claims.entry(mob).or_default() += 1;
            }
        }
        a.gate_warps = self.counters.gate_warps as u64;
        let mut views = self.party_views();
        for info in views.values_mut() {
            info.set_focus(&view, None);
        }
        for info in views.values() {
            let mut targets: Vec<u16> = info
                .members
                .iter()
                .filter(|m| m.alive && m.hunting && self.brains[Self::slot(m.id)].natural())
                .filter_map(|m| m.fighting)
                .collect();
            targets.sort_unstable();
            targets.dedup();
            if !targets.is_empty() {
                a.parties_fighting += 1;
                a.party_targets += targets.len() as u32;
            }
        }
        for b in &self.brains {
            if matches!(b.state, State::Away) || !b.natural() {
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
                State::Walk => {
                    a.walking += 1;
                    let kind = if b.gate_hop.is_some() {
                        search::GATE
                    } else if b.follow_at.is_some() {
                        search::FOLLOW
                    } else {
                        b.walking_for
                    };
                    a.walk_kinds[usize::from(kind).min(search::KINDS - 1)] += 1;
                }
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
                            // The party's focus and its mates' targets are not
                            // held by the per-monster limit (`Brain::choose`).
                            let party_mob = info.is_some_and(|i| {
                                i.focus == Some(m.id)
                                    || i.members
                                        .iter()
                                        .any(|a| a.alive && a.hunting && a.fighting == Some(m.id))
                            });
                            let limit = if party_mob { u8::MAX } else { limit };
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
                    let beat = matches!(b.state, State::Idle { until } if until == b.beat_until);
                    let held = matches!(b.state, State::Idle { until } if until == b.hold_until);
                    let why = if held && b.party_wait.is_some() {
                        WHY_PARTY
                    } else if b.support_priest(info) {
                        WHY_SUPPORT
                    } else if beat {
                        WHY_READY
                    } else {
                        match reason {
                            FREE => WHY_FREE,
                            CLAIMED => WHY_CLAIMED,
                            UNREACHABLE => WHY_UNREACHABLE,
                            _ => {
                                let (near, dead) = *census
                                    .entry(b.area)
                                    .or_insert_with(|| spot_census(config, b.area, &spawns));
                                if dead {
                                    WHY_RESPAWN
                                } else if near {
                                    WHY_NONE_OFF
                                } else {
                                    WHY_NONE_MISSING
                                }
                            }
                        }
                    };
                    a.why[why] += 1;
                    if matches!(why, WHY_NONE_OFF | WHY_NONE_MISSING) {
                        *a.none_by_area.entry(b.area).or_default() += 1;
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

/// Whether some spawn of an area's monsters has its box inside the area's
/// radius, and whether one of those is dead (waiting to respawn).
fn spot_census(
    config: &Config,
    area: usize,
    spawns: &[crate::monsters::SpawnView],
) -> (bool, bool) {
    let a = &config.areas[area];
    let (cx, cz) = (a.x * 10.0, a.z * 10.0);
    let reach = a.radius * 10.0;
    let (mut near, mut dead) = (false, false);
    for sp in spawns {
        if sp.zone != a.zone
            || !a.protos.contains(&sp.prototype)
            || sp.respawn_seconds > config.settings.max_respawn_seconds
        {
            continue;
        }
        let [x0, z0, x1, z1] = sp.bounds.map(f32::from);
        let nearest = (
            cx.clamp(x0.min(x1), x0.max(x1)),
            cz.clamp(z0.min(z1), z0.max(z1)),
        );
        if (nearest.0 - cx).hypot(nearest.1 - cz) <= reach {
            near = true;
            dead |= !sp.alive;
        }
    }
    (near, dead)
}

/// Metres around a spot's radius within which a living rare boss makes bots
/// leave it.
const BOSS_MARGIN_M: f32 = 40.0;
/// A bot that left a spot because of a boss does not leave it again for this
/// long (ms), whatever the marks say.
const BOSS_LEFT_MS: u64 = 10 * 60_000;
/// A mark from the scan lasts this long unless the next scan renews it (ms):
/// it is gone a few seconds after the boss is.
const BOSS_MARK_MS: u64 = 6_000;
/// A mark from a boss hit on a bot (ms); dropped with the last living boss.
pub(super) const BOSS_HIT_MARK_MS: u64 = 60_000;
/// Members a natural party needs to fight a rare boss (owner: seven or eight
/// with a priest), and how far from the party's mean level the boss may be.
pub(super) const BOSS_PARTY: usize = 7;
const BOSS_LEVEL_GAP: u8 = 5;

/// Whether a boss is near enough a party's level to fight.
pub(super) fn boss_fits(level: u8, boss: &MobView) -> bool {
    boss.level.abs_diff(level) <= BOSS_LEVEL_GAP
}

impl Squad {
    /// The natural parties that may fight a rare boss, with their mean level:
    /// at least `BOSS_PARTY` natural members with a living priest, no player,
    /// and no member whose party was wiped by a boss before.
    pub(super) fn boss_parties(&self) -> HashMap<u32, u8> {
        self.parties
            .iter()
            .filter(|(id, p)| p.members.len() >= BOSS_PARTY && !self.held.contains(id))
            .filter_map(|(&id, p)| {
                let members: Vec<&Brain> = p
                    .members
                    .iter()
                    .map(|&m| &self.brains[Self::slot(m)])
                    .collect();
                let able = members.iter().all(|b| b.natural() && !b.boss_wiped)
                    && members.iter().any(|b| b.job == 4 && b.hp > 0);
                let mean =
                    members.iter().map(|b| u32::from(b.level)).sum::<u32>() / members.len() as u32;
                able.then(|| (id, u8::try_from(mean).unwrap_or(u8::MAX)))
            })
            .collect()
    }

    /// The boss parties after setting the jobs of party members and marking
    /// one as wiped by a boss (tests).
    #[cfg(test)]
    pub(crate) fn boss_parties_for_test(
        &mut self,
        jobs: &[(u16, u8)],
        wiped: Option<u16>,
    ) -> usize {
        for &(id, job) in jobs {
            self.brains[Self::slot(id)].job = job;
        }
        if let Some(id) = wiped {
            self.brains[Self::slot(id)].boss_wiped = true;
        }
        self.boss_parties().len()
    }
}

impl Squad {
    /// Natural bots keep away from a spot while a rare boss stands within its
    /// radius plus `BOSS_MARGIN_M` (owner: an aggressive boss is no place to
    /// hunt). The spots are marked in `boss_areas` (apart from the empty-hunt
    /// avoidance of a bot, which can overwrite its own mark; spot choice skips
    /// marked spots unless that leaves none), and every party standing at a
    /// marked spot leaves it once. A mark is gone with the boss. Bots in a
    /// player's party (anchored) are left alone. Looked at every five seconds.
    pub(super) fn avoid_bosses(&mut self, world: &World, config: &Config, now: u64) {
        if now < self.next_boss_scan {
            return;
        }
        self.next_boss_scan = now + 5_000;
        let mut zones: Vec<u8> = self
            .brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.zone)
            .collect();
        zones.sort_unstable();
        zones.dedup();
        let bosses = world.rare_bosses(&zones);
        if bosses.is_empty() {
            self.boss_areas.clear();
            return;
        }
        self.boss_areas.retain(|&(_, until)| until > now);
        for (i, a) in config.areas.iter().enumerate() {
            let near = bosses.iter().any(|(zone, x, z, _)| {
                *zone == a.zone
                    && (f32::from(*x) / 10.0 - a.x).hypot(f32::from(*z) / 10.0 - a.z)
                        <= a.radius + BOSS_MARGIN_M
            });
            if near {
                self.boss_areas.retain(|&(area, _)| area != i);
                self.boss_areas.push((i, now + BOSS_MARK_MS));
            }
        }
        if self.boss_areas.is_empty() {
            return;
        }
        // A boss party stays where every boss nearby fits its level.
        let fighters = self.boss_parties();
        let levels = if fighters.is_empty() {
            Vec::new()
        } else {
            world.boss_view(&zones)
        };
        for slot in 0..self.brains.len() {
            let b = &self.brains[slot];
            if !b.natural()
                || b.anchor.is_some()
                || b.plan != Plan::Hunt
                || matches!(b.state, State::Away | State::Dead { .. })
                || b.area >= config.areas.len()
                || !self.boss_areas.iter().any(|&(area, _)| area == b.area)
                || b.boss_left
                    .is_some_and(|(area, until)| area == b.area && until > now)
            {
                continue;
            }
            if let Some(&level) = b.party.and_then(|p| fighters.get(&p)) {
                let a = &config.areas[b.area];
                if levels
                    .iter()
                    .filter(|m| {
                        m.zone == a.zone
                            && (f32::from(m.x) / 10.0 - a.x).hypot(f32::from(m.z) / 10.0 - a.z)
                                <= a.radius + BOSS_MARGIN_M
                    })
                    .all(|m| boss_fits(level, m))
                {
                    continue;
                }
            }
            for m in self.party_slots(slot) {
                let member = &mut self.brains[m];
                member.boss_left = Some((member.area, now + BOSS_LEFT_MS));
                member.area_until = now;
                member.zone_check = 0;
                member.hunt_empty_since = None;
                if member.plan == Plan::Hunt {
                    member.interrupt(now);
                }
            }
        }
    }
}
