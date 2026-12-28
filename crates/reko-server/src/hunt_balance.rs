//! The login director of the natural bots (part of `hunt_bot`).
//!
//! `op bots natural <n>` is the number of natural bots that should be online
//! and grinding. The characters (accounts) may outnumber it: rested ones stay
//! in the table and log in on other days. Every manage tick the director
//! compares the online bots of each level band with the band's target share
//! and logs in due accounts where a band is short, makes new level-1 accounts
//! for the Moradon band (no cap on the table: one row per character), and sends a few bots of an over-full band home. See
//! `docs/re/social.md` (natural bots) for the table and the reasoning.
use super::*;

/// Number of level bands.
pub(crate) const BANDS: usize = 7;
/// First level of each band: Moradon (below the homelands' entry level), then
/// 25-34, 35-44, 45-49, 50-59, 60-69 and 70-80.
pub(crate) const BAND_FROM: [u8; BANDS] = [1, 25, 35, 45, 50, 60, 70];
/// End-state share of the online bots of each band, in percent.
pub(crate) const SHARES: [u32; BANDS] = [6, 7, 9, 8, 30, 30, 10];
/// Counts from this size keep at least one bot in every band that has accounts.
const FLOOR_FROM: usize = 20;
/// New accounts and logins per manage tick.
const NEW_PER_TICK: usize = 2;
const LOGINS_PER_TICK: usize = 3;
/// Logins a manage tick of the bots that were online when the server
/// stopped: they come back within a minute of a restart, not over many.
const RESUME_PER_TICK: usize = 40;
/// Chance (percent) that one logout attempt of a tick goes ahead.
const LOGOUT_PERCENT: u64 = 35;

/// The band of a level.
pub(crate) fn band_of(level: u8) -> usize {
    BAND_FROM
        .iter()
        .rposition(|&from| level >= from)
        .unwrap_or(0)
}

/// How many online bots each band should have for `count` bots, given how many
/// accounts each band has (`have`). Moradon is always active (new accounts fill
/// it); any other band without an account donates its share. The donated
/// share goes to the two highest active bands above Moradon, 3 to 2 (all of it
/// to Moradon when nothing else exists), so with the best bot at level 40 the
/// 35-44 and 25-34 bands carry it. A band never gets more than its accounts
/// (the surplus moves on the same way). The result sums to `count`.
pub(crate) fn targets(count: usize, have: &[usize; BANDS]) -> [usize; BANDS] {
    let active: Vec<bool> = (0..BANDS).map(|b| b == 0 || have[b] > 0).collect();
    let total = count as f64 / 100.0;
    // A band above Moradon holds at most its accounts (its cap, in percent).
    let mut cap: [Option<f64>; BANDS] = [None; BANDS];
    let mut exact = [0.0f64; BANDS];
    for _ in 0..=BANDS {
        let mut share = [0.0f64; BANDS];
        for b in 0..BANDS {
            if active[b] {
                share[b] = cap[b].unwrap_or(f64::from(SHARES[b]));
            }
        }
        let leftover = 100.0 - share.iter().sum::<f64>();
        let receivers: Vec<usize> = (1..BANDS)
            .rev()
            .filter(|&b| active[b] && cap[b].is_none())
            .take(2)
            .collect();
        let receivers = if receivers.is_empty() {
            vec![0]
        } else {
            receivers
        };
        let weights: &[f64] = if receivers.len() == 2 {
            &[0.6, 0.4]
        } else {
            &[1.0]
        };
        for (&b, w) in receivers.iter().zip(weights) {
            share[b] += leftover * w;
        }
        let mut changed = false;
        for b in 1..BANDS {
            let room = have[b] as f64 / total.max(1e-9);
            if active[b] && cap[b].is_none() && share[b] > room + 1e-9 {
                cap[b] = Some(room);
                changed = true;
            }
        }
        exact = share;
        if !changed {
            break;
        }
    }
    // Largest remainder, so the targets add up to the count.
    let mut out = [0usize; BANDS];
    let mut rest: Vec<(f64, usize)> = Vec::new();
    for b in 0..BANDS {
        let want = exact[b] * total;
        out[b] = want.floor() as usize;
        rest.push((want - want.floor(), b));
    }
    rest.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut missing = count.saturating_sub(out.iter().sum());
    for &(_, b) in rest.iter().cycle().take(rest.len() * 2) {
        if missing == 0 {
            break;
        }
        if b == 0 || have[b] > out[b] {
            out[b] += 1;
            missing -= 1;
        }
    }
    // Every band that has accounts keeps one bot at larger counts.
    let live = (0..BANDS).filter(|&b| active[b]).count();
    if count >= FLOOR_FROM {
        for b in 0..BANDS {
            if active[b]
                && out[b] == 0
                && let Some(big) = (0..BANDS).filter(|&o| out[o] > 1).max_by_key(|&o| out[o])
                && live <= count
            {
                out[big] -= 1;
                out[b] += 1;
            }
        }
    }
    out
}

/// The ids left for bots that do not grind when `wanted` natural bots grind.
pub(crate) fn rest_cap(wanted: usize) -> usize {
    bots::NATURAL_MAX
        .saturating_sub(wanted)
        .min(bots::NATURAL_REST_MAX)
}

impl Squad {
    /// Whether a benched account may play now: today's budget is not used up
    /// and the play window of its own day is still open. An account of an
    /// earlier day starts a fresh budget at login, not yet rolled, so it is
    /// judged against the shortest budget: it logs in only while the day has
    /// run less than that, minus a session.
    fn rested(ident: &Identity, now: u64) -> bool {
        ident.nat.as_ref().is_some_and(|n| {
            // (A budget below the shortest is an old row: `new_day` raises it
            // at login, so it is judged like an unrolled day.)
            if n.day == n.today(now) && n.budget_ms >= natural::BUDGET_HOURS[0] * 3_600_000 {
                n.left_ms() >= natural::MIN_SESSION_MS
                    && n.window_left(now) >= natural::MIN_SESSION_MS
            } else {
                natural::window_open_for_new_day(n.offset, now)
            }
        })
    }

    /// `rested` for tests.
    #[cfg(test)]
    pub(crate) fn rested_for_test(ident: &Identity, now: u64) -> bool {
        Self::rested(ident, now)
    }

    /// The natural bots' head count per level band: keeps `op bots natural`
    /// online (see the module note). Accounts are made, logged in and sent
    /// home so the online levels follow `SHARES`.
    pub(super) fn balance_natural(
        &mut self,
        config: &Config,
        deps: &Deps,
        now: u64,
        added: &mut Vec<(u16, Session)>,
    ) {
        let wanted = config.natural_wanted();
        if wanted == 0 {
            // Online bots stop by themselves (not allowed to play).
            self.nat_allowed.clear();
            return;
        }
        // One pass over the bench (and one over the online bots): accounts and
        // due accounts per band, and the Moradon accounts about to log in.
        let mut have = [0usize; BANDS];
        let mut online = [0usize; BANDS];
        let (mut grinding, mut present) = (0usize, 0usize);
        for b in &self.brains {
            if !b.natural() || matches!(b.state, State::Away) {
                continue;
            }
            have[band_of(b.level)] += 1;
            present += 1;
            // Bots leaving, standing at a stall or on their way to Moradon for
            // one are not grinding.
            if !matches!(b.plan, Plan::Logout | Plan::Stall(_)) && !b.stall_trip && !b.rest_visit {
                online[band_of(b.level)] += 1;
                grinding += 1;
            }
        }
        let soon = now + 11 * 60_000;
        let mut pending = 0usize;
        let mut accounts = self
            .brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .count();
        for i in &self.nat_bench {
            let band = band_of(i.level);
            accounts += 1;
            // A band is capped by the accounts that can play today: one whose
            // day's budget is spent (or that rests until tomorrow) cannot fill
            // a place, so counting it would leave the band short for good.
            let rested = Self::rested(i, now);
            if rested {
                have[band] += 1;
            }
            if band == 0 && i.next_login <= soon && rested {
                pending += 1;
            }
        }
        // Every account may play while the count is above 0. The set is only
        // rebuilt when the number of accounts differs from it (a restart, a
        // test hook); new accounts are added to it as they are made.
        if self.nat_allowed.len() != accounts {
            self.nat_allowed = self
                .brains
                .iter()
                .filter(|b| b.natural() && !matches!(b.state, State::Away))
                .map(|b| b.name.to_ascii_lowercase())
                .chain(self.nat_bench.iter().map(|i| i.name.to_ascii_lowercase()))
                .collect();
        }
        let want = targets(wanted, &have);
        let mut budget = LOGINS_PER_TICK;
        // A bot whose stall was still open at a restart stands at it again.
        let mut index = 0;
        while index < self.nat_bench.len() && budget > 0 {
            let stalled = self.nat_bench[index]
                .nat
                .as_ref()
                .and_then(|n| n.stall.as_ref())
                .is_some_and(|s| s.until > now);
            // Resting bots may fill only the ids the grinders leave free.
            let room =
                present < bots::NATURAL_MAX && present - grinding < Self::natural_rest_cap(config);
            if stalled && room {
                // The day's budget rolls over here too (a restart may have
                // brought the stall back on a later day); only this row is
                // marked, never the whole bench.
                let mut day_rng = Rng::new(self.rng.next());
                if let Some(nat) = self.nat_bench[index].nat.as_mut()
                    && nat.new_day(now, &mut day_rng)
                {
                    self.nat_bench[index].dirty = true;
                }
            }
            if stalled
                && room
                && let Some(session) = self.login_natural(config, deps, index, now)
            {
                added.push(session);
                present += 1;
                budget -= 1;
                continue;
            }
            index += 1;
        }
        // The bots that were online when the server stopped come back first,
        // quickly (their saved place), up to the online target.
        let mut quick = RESUME_PER_TICK;
        let mut index = 0;
        while index < self.nat_bench.len()
            && quick > 0
            && grinding < wanted
            && present < bots::NATURAL_MAX
        {
            let ident = &self.nat_bench[index];
            // (An open stall is the stall pass's; a failed login waits for
            // its `next_login` like any other.)
            let stalled = ident
                .nat
                .as_ref()
                .and_then(|n| n.stall.as_ref())
                .is_some_and(|s| s.until > now);
            if !ident.resume || stalled || ident.next_login > now || !Self::rested(ident, now) {
                index += 1;
                continue;
            }
            if !self
                .brains
                .iter()
                .skip(HUNTER_MAX)
                .any(|b| matches!(b.state, State::Away))
            {
                break;
            }
            let band = band_of(ident.level);
            // Its day's budget starts now when the day changed (a restart
            // overnight), as for the other logins.
            let mut day_rng = Rng::new(self.rng.next());
            if let Some(nat) = self.nat_bench[index].nat.as_mut()
                && nat.new_day(now, &mut day_rng)
            {
                self.nat_bench[index].dirty = true;
            }
            match self.login_natural(config, deps, index, now) {
                Some(session) => {
                    added.push(session);
                    online[band] += 1;
                    grinding += 1;
                    present += 1;
                    quick -= 1;
                }
                None => index += 1,
            }
        }
        // New level-1 characters (one per account, no cap on the table) while
        // Moradon is short and none rests there or is about to log in.
        let mut short = want[0].saturating_sub(online[0] + pending);
        let mut made = 0;
        while short > 0 && made < NEW_PER_TICK {
            let Some(ident) = self.new_natural(config, deps, now) else {
                break;
            };
            self.nat_allowed.insert(ident.name.to_ascii_lowercase());
            self.nat_bench.push(ident);
            made += 1;
            short -= 1;
        }
        // Logins into the bands that are short, at random by their shortage.
        // The due accounts are listed once; the list is read again only after
        // a login, which shifts the bench.
        let mut due: Option<[Vec<usize>; BANDS]> = None;
        while budget > 0 && grinding < wanted && present < bots::NATURAL_MAX {
            let lists = due.get_or_insert_with(|| {
                let mut lists: [Vec<usize>; BANDS] = Default::default();
                for (i, ident) in self.nat_bench.iter().enumerate() {
                    if ident.next_login <= now && Self::rested(ident, now) {
                        lists[band_of(ident.level)].push(i);
                    }
                }
                lists
            });
            let shortage = |b: usize| want[b].saturating_sub(online[b]);
            let mut weights: Vec<(usize, u64)> = (0..BANDS)
                .filter(|&b| !lists[b].is_empty() && shortage(b) > 0)
                .map(|b| (b, shortage(b) as u64))
                .collect();
            if weights.is_empty() {
                // Nothing rests where it is short: any band that is not
                // already comfortably full takes the free place.
                weights = (0..BANDS)
                    .filter(|&b| !lists[b].is_empty() && online[b] < Self::band_limit(want[b]))
                    .map(|b| (b, 1))
                    .collect();
            }
            let total: u64 = weights.iter().map(|w| w.1).sum();
            if total == 0 {
                break;
            }
            let mut roll = self.rng.range(1, total);
            let band = weights
                .iter()
                .find(|w| {
                    if roll <= w.1 {
                        true
                    } else {
                        roll -= w.1;
                        false
                    }
                })
                .map_or(weights[0].0, |w| w.0);
            // (Those at the level cap first: they are to be at every event.)
            let top: Vec<usize> = lists[band]
                .iter()
                .copied()
                .filter(|&i| self.nat_bench[i].level >= super::veterans::TOP)
                .collect();
            let among = if top.is_empty() { &lists[band] } else { &top };
            let at = among[self.rng.range(0, among.len() as u64 - 1) as usize];
            budget -= 1;
            // Its day's budget starts now when the day changed (rows of
            // benched accounts are never rewritten just for a new day).
            let mut day_rng = Rng::new(self.rng.next());
            if let Some(nat) = self.nat_bench[at].nat.as_mut()
                && nat.new_day(now, &mut day_rng)
            {
                self.nat_bench[at].dirty = true;
            }
            if let Some(session) = self.login_natural(config, deps, at, now) {
                added.push(session);
                online[band] += 1;
                grinding += 1;
                present += 1;
                due = None;
            } else {
                // Not logged in (no room or no area): drop it from this tick's list.
                if let Some(lists) = due.as_mut() {
                    lists[band].retain(|&i| i != at);
                }
            }
        }
        self.send_extra_home(config, now, wanted, &want, &mut online, grinding);
    }

    /// The most a band may hold before its bots are sent home whatever else
    /// happens: its target and a fifth. Logins that fill a band nobody is
    /// short in stop below this limit, so the two never fight.
    fn band_limit(want: usize) -> usize {
        want + want / 5
    }

    /// Sends a few bots of the over-full bands home once the places are all
    /// taken (the online count has reached the count). A band above its limit
    /// (`band_limit`) always sends some; a band merely above its target sends
    /// as many as the bands that are short need, counting only accounts that
    /// are due to log in now (Moradon's new characters once due). A random few a tick, of
    /// three random bots of the band the one whose session ends first, never
    /// one in a party with a player and never one already leaving.
    fn send_extra_home(
        &mut self,
        config: &Config,
        now: u64,
        wanted: usize,
        want: &[usize; BANDS],
        online: &mut [usize; BANDS],
        grinding: usize,
    ) {
        if grinding < wanted {
            return;
        }
        let mut due = [0usize; BANDS];
        for i in &self.nat_bench {
            if i.next_login <= now && Self::rested(i, now) {
                due[band_of(i.level)] += 1;
            }
        }
        // Only places a due account can take right now count: Moradon's new
        // characters log in up to ten minutes after they are made, and a
        // place freed for them earlier would go to another band and be
        // thinned again (churn).
        let mut need: usize = (0..BANDS)
            .map(|b| want[b].saturating_sub(online[b]).min(due[b]))
            .sum();
        let hard =
            |b: usize, online: &[usize; BANDS]| online[b].saturating_sub(Self::band_limit(want[b]));
        let soft = |b: usize, online: &[usize; BANDS]| online[b].saturating_sub(want[b]);
        if (0..BANDS).all(|b| hard(b, online) == 0) && need == 0 {
            return;
        }
        let mut candidates: [Vec<usize>; BANDS] = Default::default();
        for (slot, b) in self.brains.iter().enumerate() {
            if b.natural()
                && !matches!(b.state, State::Away)
                && b.plan == Plan::Hunt
                && !b.stall_trip
                && b.nat.is_some()
                && !self.held_party(b.party)
                && !self.mage_party(b.party)
                && b.raid.is_none()
            {
                candidates[band_of(b.level)].push(slot);
            }
        }
        let total: usize = (0..BANDS).map(|b| soft(b, online)).sum();
        let attempts = (2 + total / 50).min(8);
        for _ in 0..attempts {
            if self.rng.range(1, 100) > LOGOUT_PERCENT {
                continue;
            }
            let over_limit = (0..BANDS).any(|b| hard(b, online) > 0 && !candidates[b].is_empty());
            let weights: Vec<(usize, usize)> = (0..BANDS)
                .filter(|&b| !candidates[b].is_empty())
                .map(|b| {
                    (
                        b,
                        if over_limit {
                            hard(b, online)
                        } else {
                            soft(b, online)
                        },
                    )
                })
                .filter(|w| w.1 > 0)
                .collect();
            if weights.is_empty() || (!over_limit && need == 0) {
                return;
            }
            let sum: usize = weights.iter().map(|w| w.1).sum();
            let mut roll = self.rng.range(1, sum as u64) as usize;
            let band = weights
                .iter()
                .find(|w| {
                    if roll <= w.1 {
                        true
                    } else {
                        roll -= w.1;
                        false
                    }
                })
                .map_or(weights[0].0, |w| w.0);
            // Of three random candidates, the one whose session ends first.
            let mut best: Option<usize> = None;
            for _ in 0..3 {
                let at = self.rng.range(0, candidates[band].len() as u64 - 1) as usize;
                if best.is_none_or(|k| {
                    self.brains[candidates[band][at]].session_end
                        < self.brains[candidates[band][k]].session_end
                }) {
                    best = Some(at);
                }
            }
            let slot = candidates[band].swap_remove(best.unwrap_or(0));
            self.natural_logout(config, slot, now);
            if self.brains[slot].plan != Plan::Hunt {
                online[band] -= 1;
                if !over_limit {
                    need -= 1;
                }
            }
        }
    }

    /// Most natural bots that may be online without grinding (leaving, on the
    /// way to a stall, or standing at one): the ids that the wanted count of
    /// grinders leaves free, so resting bots never keep a grinder from logging in.
    pub(super) fn natural_rest_cap(config: &Config) -> usize {
        rest_cap(config.natural_wanted())
    }

    /// Whether a natural bot is online without grinding (as `balance_natural` counts).
    pub(super) fn natural_resting(b: &Brain) -> bool {
        b.natural()
            && !matches!(b.state, State::Away)
            && (matches!(b.plan, Plan::Logout | Plan::Stall(_)) || b.stall_trip || b.rest_visit)
    }

    /// Whether one more natural bot may rest at a stall (see `natural_rest_cap`).
    fn natural_stall_room(&self, config: &Config) -> bool {
        self.brains
            .iter()
            .skip(HUNTER_MAX)
            .filter(|b| Self::natural_resting(b))
            .count()
            < Self::natural_rest_cap(config)
    }

    /// A natural bot's own logout. One that has goods and is not in Moradon
    /// may first travel to Moradon to stand at a stall there (stalls are in
    /// Moradon only); the others walk to the town of their zone and leave.
    ///
    /// A bot whose day's play time is spent always stands as a merchant for
    /// its rest (until its next day); another one does so by chance. Either
    /// way the walk to Moradon only starts while there is room: the bots that
    /// do not grind may hold at most `NATURAL_MAX` minus the wanted count of
    /// the ids, so they can never keep a grinder from logging in.
    pub(super) fn natural_logout(&mut self, config: &Config, slot: usize, now: u64) {
        let room = self.natural_stall_room(config);
        let b = &self.brains[slot];
        let spent = b.nat.as_ref().is_some_and(|n| n.spent(now));
        let trip = b.zone != 21
            && room
            && (spent || now >= b.transfer_cd)
            && !self.held_party(b.party)
            && config.economy().is_some()
            && b.nat.as_ref().is_some_and(|n| {
                n.stall.is_none() && n.bag.iter().any(|i| i.id != 0 && !economy::is_supply(i.id))
            })
            // Stalls are the day's rest only (owner): a break between two
            // sessions of the day is a short logout, no stall.
            && spent;
        if !trip {
            // A spent bot first does its town business (selling, other
            // stalls, the anvil) as a visit, then logs out; one with goods
            // stands at a stall (`rest_visit`).
            if spent && config.economy().is_some() && !self.holds_logout(slot, now) {
                self.leave_party(slot, now, false);
                self.brains[slot].rest_visit = true;
                self.set_plan(slot, Plan::Visit(None), now);
                return;
            }
            self.start_logout(slot, false, now);
            return;
        }
        self.leave_party(slot, now, false);
        self.set_plan(slot, Plan::Transfer, now);
        let b = &mut self.brains[slot];
        b.transfer_to = 21;
        b.after = None;
        b.stall_trip = true;
        b.rest_visit = spent;
    }
}

#[cfg(test)]
impl Squad {
    /// A natural bot's own logout decision (tests).
    pub(crate) fn natural_logout_for_test(&mut self, config: &Config, id: u16, now: u64) {
        self.natural_logout(config, Self::slot(id), now);
    }

    /// Adds a new level-1 account to the bench (tests).
    pub(crate) fn make_natural_for_test(&mut self, config: &Config, deps: &Deps, now: u64) -> bool {
        match self.new_natural(config, deps, now) {
            Some(ident) => {
                self.nat_bench.push(ident);
                true
            }
            None => false,
        }
    }

    /// Edits every benched account (tests).
    pub(crate) fn bench_edit_for_test(&mut self, mut edit: impl FnMut(usize, &mut Identity)) {
        for (i, ident) in self.nat_bench.iter_mut().enumerate() {
            edit(i, ident);
        }
    }
}
