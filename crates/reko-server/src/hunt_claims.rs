//! A real player grinding a hunting spot claims it, and the bots give it up
//! (owner rule): a player who comes to grind a spot, alone or with a party,
//! gets it to themselves. Claims live in the squad only (never saved).
//!
//! The signal is real fighting: the player (alive, at the spot), alone or
//! together with the party they are in, damages within `CLAIM_WINDOW_MS`
//! either `CLAIM_LIVES` monster lives of the spot (a respawned monster is a
//! new life), or `CLAIM_SPREAD_LIVES` of them with the hits spread over
//! `CLAIM_SPREAD_MS`. In a bot party the bots' damage counts for its players.
//! While a spot is claimed no bot picks
//! it, no bot starts a monster inside it, and every bot group at it that has
//! no real player leaves after a short grace.
use super::*;
use crate::{monsters::PlayerHit, social::Hub};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Monster lives of a spot a player's group must fight to claim it at once
/// (owner rule: passing through or one kill claims nothing).
const CLAIM_LIVES: usize = 3;
/// Fewer lives claim too once the group has kept at them this long: a slow
/// or contested grinder on a small spot (never one monster, however long).
const CLAIM_SPREAD_LIVES: usize = 2;
const CLAIM_SPREAD_MS: u64 = 20_000;
/// Both rules look at the hits of this last stretch of time.
const CLAIM_WINDOW_MS: u64 = 60_000;
/// A claim ends this long after the group's last hit at the spot (owner rule:
/// a rest or a short town trip does not lose it).
pub(super) const CLAIM_HOLD_MS: u64 = 3 * 60_000;
/// It also ends when every claimant has been gone from the spot's zone (or
/// offline) this long: long enough for a relog.
pub(super) const CLAIM_AWAY_MS: u64 = 60_000;
/// Bots fight for a player of their party only while that player moved or
/// acted this recently: an idle one takes and keeps no spot through them.
pub(super) const CLAIM_IDLE_MS: u64 = 2 * 60_000;
/// How far outside a spot's radius a player still fights "right beside" it
/// (a ranged attacker's reach).
const CLAIM_REACH_M: f32 = 25.0;
/// The grace before a bot group leaves a claimed spot (owner rule: it looks
/// like a player giving way, and the player can still ask for a party).
pub(super) const LEAVE_GRACE_MS: [u64; 2] = [4_000, 20_000];
/// After its grace a group still finishes the monsters it fights, at most
/// this much longer.
const LEAVE_WAIT_MS: u64 = 45_000;
/// A group with no other spot to go to waits in town and looks again this often.
pub(super) const NO_SPOT_RETRY_MS: u64 = 60_000;
const FAREWELL: &str = "spot is yours";

/// A claimed spot as a bot's target choice sees it.
pub(super) struct Barred {
    pub area: usize,
    zone: u8,
    /// Centre and reach in decimetres.
    x: f32,
    z: f32,
    reach: f32,
    protos: Vec<u16>,
}

#[derive(Default)]
struct Claim {
    /// Names (lowercase) of the players of the claiming groups.
    holders: BTreeSet<String>,
    /// Their last hit at the spot (ms).
    last: u64,
    away_since: Option<u64>,
    /// Bots whose group has said its line for this claim.
    told: HashSet<u16>,
    /// Bot group (party, or a lone bot) -> when it may leave.
    leaving: HashMap<(bool, u32), u64>,
}

/// One player's hits on one monster life.
struct Fought {
    name: String,
    area: usize,
    /// (monster id, its life).
    life: (u16, u32),
    first: u64,
    last: u64,
}

#[derive(Default)]
pub(super) struct Claims {
    /// The hits of the last `CLAIM_WINDOW_MS`.
    recent: Vec<Fought>,
    /// Damage of bots in a player's party, by party, since the last tick.
    bot_hits: Vec<(u32, PlayerHit)>,
    spots: BTreeMap<usize, Claim>,
    /// Bots and parties with an unanswered invitation to a player.
    inviting: (HashSet<u16>, HashSet<u32>),
    /// Bots that will say the farewell line and where they stood, at the
    /// spot, as they decided to go (`Squad::say_farewells`).
    farewells: Vec<(u16, Position)>,
}

impl Claims {
    pub(super) fn claimed(&self, area: usize) -> bool {
        self.spots.contains_key(&area)
    }

    /// A bot of a party with a real player damaged a monster.
    pub(super) fn bot_hit(&mut self, party: u32, hit: PlayerHit) {
        self.bot_hits.push((party, hit));
    }

    /// Nothing recorded: the whole feature costs nothing.
    fn quiet(&self) -> bool {
        self.recent.is_empty() && self.spots.is_empty()
    }

    fn barred(&self, config: &Config) -> Option<Arc<Vec<Barred>>> {
        if self.spots.is_empty() {
            return None;
        }
        Some(Arc::new(
            self.spots
                .keys()
                .map(|&i| {
                    let a = &config.areas[i];
                    Barred {
                        area: i,
                        zone: a.zone,
                        x: metres(a.x),
                        z: metres(a.z),
                        reach: metres(a.radius + SPOT_MARGIN_M),
                        protos: a.protos.clone(),
                    }
                })
                .collect(),
        ))
    }

    /// The spot a player's hit counts for: among the spots that hold this
    /// monster and have the player in or right beside them, the one the
    /// monster stands deepest in (neighbouring spots overlap, and one hit
    /// claims only one of them).
    fn spot_of(config: &Config, hit: &PlayerHit, at: (u16, u16)) -> Option<usize> {
        let off = |a: &Area, (x, z): (u16, u16)| {
            (f32::from(x) / 10.0 - a.x).hypot(f32::from(z) / 10.0 - a.z)
        };
        config
            .areas
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                a.zone == hit.zone
                    && a.protos.contains(&hit.prototype)
                    && off(a, (hit.x, hit.z)) <= a.radius + SPOT_MARGIN_M
                    && off(a, at) <= a.radius + CLAIM_REACH_M
            })
            .min_by(|(_, a), (_, b)| {
                (off(a, (hit.x, hit.z)) / a.radius).total_cmp(&(off(b, (hit.x, hit.z)) / b.radius))
            })
            .map(|(i, _)| i)
    }

    /// Whether a group's recent hits at a spot claim it.
    fn grinding(&self, area: usize, group: &BTreeSet<String>, now: u64) -> bool {
        let mut lives = HashSet::new();
        let (mut first, mut last) = (u64::MAX, 0);
        for r in self
            .recent
            .iter()
            .filter(|r| r.area == area && group.contains(&r.name))
        {
            lives.insert(r.life);
            first = first.min(r.first.max(now.saturating_sub(CLAIM_WINDOW_MS)));
            last = last.max(r.last);
        }
        lives.len() >= CLAIM_LIVES
            || lives.len() >= CLAIM_SPREAD_LIVES && last.saturating_sub(first) >= CLAIM_SPREAD_MS
    }

    /// Takes the players' new hits and ends the claims that are over.
    fn update(&mut self, config: &Config, hub: &Hub, hits: Vec<PlayerHit>, now: u64) {
        self.recent
            .retain(|r| now.saturating_sub(r.last) < CLAIM_WINDOW_MS);
        for hit in hits {
            let Some(id) = hub.named(&hit.owner) else {
                continue;
            };
            let s = &hub.players[&id].s;
            if !s.entered || s.zone_loading || s.skills.hp == 0 || s.position.zone != hit.zone {
                continue;
            }
            let Some(area) = Self::spot_of(config, &hit, (s.position.x, s.position.z)) else {
                continue;
            };
            let name = s.character.name.to_ascii_lowercase();
            // The player's group: their party, or the bot party they are in.
            let mut ids = hub.group(id);
            ids.extend(hub.bot_link.humans_with(id).unwrap_or_default());
            let group: BTreeSet<String> = ids
                .iter()
                .filter_map(|m| hub.players.get(m))
                .map(|p| p.s.character.name.to_ascii_lowercase())
                .collect();
            let life = (hit.mob, hit.life);
            match self
                .recent
                .iter_mut()
                .find(|r| r.name == name && r.area == area && r.life == life)
            {
                Some(r) => r.last = now,
                None => self.recent.push(Fought {
                    name,
                    area,
                    life,
                    first: now,
                    last: now,
                }),
            }
            let held = self
                .spots
                .get(&area)
                .is_some_and(|c| !c.holders.is_disjoint(&group));
            if held || self.grinding(area, &group, now) {
                let claim = self.spots.entry(area).or_default();
                claim.holders.extend(group);
                claim.last = now;
            }
        }
        self.spots.retain(|&area, claim| {
            let zone = config.areas[area].zone;
            let here = hub.players.values().any(|p| {
                p.s.position.zone == zone
                    && claim
                        .holders
                        .contains(&p.s.character.name.to_ascii_lowercase())
            });
            if here {
                claim.away_since = None;
            }
            let away =
                !here && now.saturating_sub(*claim.away_since.get_or_insert(now)) >= CLAIM_AWAY_MS;
            !away && now.saturating_sub(claim.last) < CLAIM_HOLD_MS
        });
    }
}

impl Brain {
    /// Whether the monster stands in a spot a player claimed: not one to start
    /// on (a bot still defends itself, and finishes what it fights).
    pub(super) fn barred_mob(&self, mob: &MobView) -> bool {
        self.barred.as_ref().is_some_and(|spots| {
            spots.iter().any(|b| {
                b.zone == mob.zone
                    && b.protos.contains(&mob.prototype)
                    && (f32::from(mob.x) - b.x).hypot(f32::from(mob.z) - b.z) <= b.reach
            })
        })
    }

    /// Whether the bot's own spot is claimed (it is about to leave it).
    pub(super) fn yielding(&self) -> bool {
        self.anchor.is_none()
            && self
                .barred
                .as_ref()
                .is_some_and(|spots| spots.iter().any(|b| b.area == self.area))
    }
}

impl Squad {
    /// Reads the players' hits into the claims (the caller holds `social`).
    pub(super) fn update_claims(
        &mut self,
        config: &Config,
        hub: &Hub,
        mut hits: Vec<PlayerHit>,
        now: u64,
    ) {
        // The bots' damage counts for the players of their party (a healer
        // fights through them) unless the player is idle; `update` checks each
        // is alive and at the spot.
        for (party, hit) in std::mem::take(&mut self.claims.bot_hits) {
            for player in hub.bot_link.humans_of(party) {
                if self.humans.idle_ms(player, now) >= CLAIM_IDLE_MS {
                    continue;
                }
                if let Some(p) = hub.players.get(&player) {
                    hits.push(PlayerHit {
                        owner: p.s.character.name.clone(),
                        ..hit.clone()
                    });
                }
            }
        }
        if hits.is_empty() && self.claims.quiet() {
            return;
        }
        self.claims.update(config, hub, hits, now);
        self.claims.inviting = hub.bot_link.pending_invites(now);
    }

    /// Tells every bot which monsters it may not start on.
    pub(super) fn mark_barred(&mut self, config: &Config) {
        let barred = self.claims.barred(config);
        if barred.is_none() && !std::mem::take(&mut self.barred_marked) {
            return;
        }
        self.barred_marked = barred.is_some();
        for b in &mut self.brains {
            b.barred = if b.party.is_some_and(|p| self.held.contains(&p)) {
                None
            } else {
                barred.clone()
            };
        }
    }

    /// Moves every bot group without a real player out of the claimed spots.
    pub(super) fn yield_claimed(&mut self, config: &Config, now: u64) {
        if self.claims.spots.is_empty() {
            return;
        }
        for slot in 0..self.brains.len() {
            let b = &self.brains[slot];
            let area = b.area;
            if matches!(b.state, State::Away)
                || !self.claims.claimed(area)
                || b.room_until != 0
                || b.party.is_some_and(|p| self.parties[&p].leader != b.id)
                || self.held_party(b.party)
                || b.raid.is_some()
                // Back from supplies to a player's party: it rejoins it.
                || b.party.is_none() && b.back.is_some_and(|(p, _)| self.held.contains(&p))
                || self.regrouping(slot)
            {
                continue;
            }
            let party = b.party;
            let key = party.map_or((false, u32::from(b.id)), |p| (true, p));
            let members = self.party_slots(slot);
            let active: Vec<usize> = members
                .iter()
                .copied()
                .filter(|&m| {
                    let b = &self.brains[m];
                    b.plan == Plan::Hunt
                        && b.hp > 0
                        && !matches!(b.state, State::Dead { .. } | State::Away)
                })
                .collect();
            // An invitation or a kept slot is answered first.
            let (bots, parties) = &self.claims.inviting;
            if active.is_empty()
                || party.is_some_and(|p| parties.contains(&p) || self.humans.rooms.contains_key(&p))
                || members.iter().any(|&m| bots.contains(&self.brains[m].id))
            {
                continue;
            }
            let spot = &config.areas[area];
            let present: Vec<usize> = active
                .iter()
                .copied()
                .filter(|&m| {
                    let b = &self.brains[m];
                    b.zone == spot.zone
                        && (b.x - metres(spot.x)).hypot(b.z - metres(spot.z))
                            <= metres(spot.radius + SPOT_MARGIN_M)
                })
                .collect();
            let grace = self.rng.range(LEAVE_GRACE_MS[0], LEAVE_GRACE_MS[1]);
            let claim = self.claims.spots.get_mut(&area).expect("claimed");
            // A group on its way to the spot turns away at once.
            let at = *claim.leaving.entry(key).or_insert(if present.is_empty() {
                now
            } else {
                now + grace
            });
            if now < at
                || now < at + LEAVE_WAIT_MS
                    && present
                        .iter()
                        .any(|&m| matches!(self.brains[m].state, State::Fight { .. }))
            {
                continue;
            }
            claim.leaving.remove(&key);
            if let Some(&speaker) = present.first()
                && !members
                    .iter()
                    .any(|&m| claim.told.contains(&self.brains[m].id))
            {
                claim
                    .told
                    .extend(members.iter().map(|&m| self.brains[m].id));
                let speaker = &self.brains[speaker];
                self.claims.farewells.push((speaker.id, speaker.pos()));
            }
            self.move_off(config, &members, active[0], now);
        }
    }

    /// Sends a group to another spot by the ordinary rules; with none to go
    /// to, it waits in town and looks again in `NO_SPOT_RETRY_MS`.
    fn move_off(&mut self, config: &Config, members: &[usize], head: usize, now: u64) {
        let (zone, nation, current, natural) = {
            let b = &self.brains[head];
            (b.zone, b.nation, b.area, b.natural())
        };
        let levels = members.iter().map(|&m| self.brains[m].level);
        let (lo, hi) = (levels.clone().min().unwrap_or(1), levels.max().unwrap_or(1));
        let mut occ = self.occupancy_of(config, natural);
        for &m in members {
            occ[self.brains[m].area] = occ[self.brains[m].area].saturating_sub(1);
        }
        let mut safe = None;
        let mut fallback = false;
        let pick = if natural {
            for &m in members {
                self.brains[m].clear_recovered_spots(config);
            }
            let zones = self.party_zones(members, zone, now);
            // (The ordinary fallbacks may offer a band far above the group:
            // it waits rather than walking there to die.)
            let level = (members
                .iter()
                .map(|&m| u32::from(self.brains[m].level))
                .sum::<u32>()
                / members.len() as u32) as u8;
            let within = |area: usize| {
                config.areas[area].level[0] <= level.saturating_add(NATURAL_LEVEL_ABOVE)
            };
            let mut spot = self.best_spot(config, nation, &zones, members, &occ);
            if spot.is_none() {
                spot = self
                    .fallback_spot(config, nation, &[zone], members, &occ)
                    .filter(|c| within(c.area));
                fallback = spot.is_some();
            }
            // A lone bot may go to another of its zones.
            if spot.is_none() && members.len() == 1 {
                let other = Self::natural_zones(nation, level)
                    .into_iter()
                    .filter(|&z| z != zone)
                    .find(|&z| {
                        self.best_spot(config, nation, &[z], members, &occ)
                            .is_some()
                    });
                if let Some(to) = other {
                    self.set_plan(head, Plan::Transfer, now);
                    let b = &mut self.brains[head];
                    b.transfer_to = to;
                    b.after = None;
                    return;
                }
            }
            if let Some(c) = &spot
                && config.areas[c.area].zone != zone
            {
                let (area, safe) = (c.area, c.safe.clone());
                // (A walking member would be left out of the regrouping.)
                for &m in members {
                    if self.brains[m].plan == Plan::Hunt
                        && matches!(self.brains[m].state, State::Walk)
                    {
                        self.brains[m].interrupt(now);
                    }
                }
                self.regroup_to(config, members, area, safe, now);
                return;
            }
            safe = spot.as_ref().map(|c| c.safe.clone());
            spot.map(|c| c.area).or_else(|| {
                let claims = &self.claims;
                let near = config
                    .closest_area(zone, nation, lo, &occ, &|i| claims.claimed(i))
                    .filter(|&i| within(i));
                fallback = near.is_some();
                near
            })
        } else {
            self.pick_area(
                config,
                zone,
                nation,
                (lo, hi),
                members.len(),
                Some(current),
                &occ,
                false,
            )
        };
        let Some(area) = pick else {
            for &m in members {
                let b = &self.brains[m];
                if b.plan == Plan::Hunt
                    && b.hp > 0
                    && !matches!(b.state, State::Dead { .. } | State::Away)
                {
                    self.set_plan(m, Plan::Visit(None), now);
                    self.brains[m].yield_retry = now + NO_SPOT_RETRY_MS;
                }
            }
            return;
        };
        if let Some(safe) = &safe {
            self.settle(members, safe, area);
        }
        let [a, z] = config.settings.area_minutes;
        let until = now + self.rng.range(a, z) * 60_000;
        for &m in members {
            let b = &mut self.brains[m];
            b.area = area;
            b.area_until = until;
            b.fallback_area = fallback;
            b.hunt_empty_since = None;
            b.row_dirty = true;
            // (A member in town or on a trip walks there when it is done.)
            if b.plan == Plan::Hunt && !b.anvil_walk && !b.field_visit {
                b.interrupt(now);
            }
        }
        self.counters.area_changes += 1;
    }

    /// The line a group says as it gives a spot up (no other lock held).
    pub(super) fn say_farewells(&mut self, lobby: &crate::lobby::Lobby) {
        for (bot, spot) in std::mem::take(&mut self.claims.farewells) {
            self.say_from(lobby, bot, spot, FAREWELL);
        }
    }

    /// Stands a bot in the middle of its area with nothing else in mind and no
    /// area change due (tests).
    #[cfg(test)]
    pub(crate) fn settle_at_for_test(&mut self, config: &Config, id: u16, area: usize, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.area = area;
        let area = &config.areas[b.area];
        b.interrupt(now);
        b.put(config, metres(area.x), metres(area.z));
        b.area_until = u64::MAX;
    }

    #[cfg(test)]
    pub(crate) fn claim_holders_for_test(&self, area: usize) -> Vec<String> {
        self.claims.spots[&area].holders.iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn claimed_for_test(&self) -> Vec<usize> {
        self.claims.spots.keys().copied().collect()
    }
}
