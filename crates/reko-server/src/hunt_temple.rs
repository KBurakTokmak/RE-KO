//! Natural bots in the Forgotten Temple (owner rule). While its gate is open
//! bots of its levels that hunt at an ordinary spot go in, in full parties with
//! a priest each: late, so that players find room first, and never more than
//! the temple holds. The strongest free bots of each class are asked (`strongest`):
//! a temple full of its lowest levels falls. They pay no fee (owner rule). Who was there or in the Border
//! Defence War lately stands back for others (`turns`), because both pay chests.
//!
//! Inside all of them fight the waves until the last monster is gone; nobody is
//! an enemy there, whatever the nation. Who falls is out, as a player is, and
//! loses nothing. The living get the chest (`event_runtime::reward`) and then
//! hunt on where they were.

use super::fields::{Trip, key};
use super::life::PartyInfo;
use super::war::{WORLD_IDS, Warrior};
use super::{Brain, Config, Plan, Squad, State, metres, release};
use crate::events::TEMPLE_ZONE;
use crate::lobby::Lobby;
use crate::monsters::{MobView, World};
use std::collections::HashMap;

type At = (f32, f32);

const PARTY: usize = 8;
/// Fewest of the last party that goes in.
const LEAST: usize = 5;
/// They go in this long after the gate opened (seconds): it closes after 300.
const LATE_S: [u64; 2] = [150, 190];
const RETRY_MS: u64 = 15_000;
/// The fighters of a party after its priest, by class: area spells count most
/// against waves.
const MIX: [u8; PARTY - 1] = [1, 3, 2, 3, 1, 3, 2];
/// The middle of the hall, and how far off it the parties wait (metres).
const MIDDLE: At = (126.0, 126.0);
const POST_M: f32 = 9.0;
/// A bot takes on monsters this near by itself; its leader goes to the others.
const REACH_M: f32 = 24.0;
/// Followers keep this near to their leader when they have nothing to fight.
const NEAR_M: f32 = 6.0;
/// For each seat of a class this many of its strongest bots are considered, so
/// that turns and the lot still have a choice.
const CHOICE: usize = 4;
/// Visits to an event count for this many days.
const TURN_DAYS: i64 = 5;

struct Party {
    /// Slot and name: the slot may get another bot.
    members: Vec<(usize, String)>,
    post: At,
}

#[derive(Default)]
pub(super) struct Temple {
    /// When the bots go in; none: the gate was not seen open.
    enter_at: Option<u64>,
    entered: bool,
    parties: Vec<Party>,
}

/// How often each bot was at an event of this kind lately (lowercase names).
pub(super) fn turns(lobby: &Lobby, event: &str) -> HashMap<String, u32> {
    let read = |db: &rusqlite::Connection| -> rusqlite::Result<HashMap<String, u32>> {
        db.prepare(
            "SELECT lower(name),count(*) FROM natural_bot_events
             WHERE event=?1 AND at>unixepoch()-?2*86400 GROUP BY 1",
        )?
        .query_map(rusqlite::params![event, TURN_DAYS], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect()
    };
    read(&lobby.db.lock().unwrap()).unwrap_or_else(|error| {
        tracing::warn!(%error, event, "earlier visits of the bots not read");
        HashMap::new()
    })
}

/// Notes that these bots took part in an event.
pub(super) fn note_turns(lobby: &Lobby, event: &str, names: &[&str]) {
    let write = |db: &rusqlite::Connection| -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM natural_bot_events WHERE at<unixepoch()-?1*86400",
            [TURN_DAYS],
        )?;
        for name in names {
            tx.prepare_cached("INSERT INTO natural_bot_events VALUES(?1,?2,unixepoch())")?
                .execute([name, event])?;
        }
        tx.commit()
    };
    if let Err(error) = write(&lobby.db.lock().unwrap()) {
        tracing::warn!(%error, event, "visits of the bots not saved");
    }
}

/// The order in which bots are asked: who was there least often first, then by
/// a lot that holds for one event (`seed`).
pub(super) fn turn_key(turns: &HashMap<String, u32>, name: &str, seed: u64) -> (u32, u64) {
    let name = name.to_ascii_lowercase();
    // (FNV-1a with a last mix: near names must not stay near.)
    let mut lot = name
        .bytes()
        .chain(seed.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    lot = (lot ^ (lot >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (turns.get(&name).copied().unwrap_or(0), lot ^ (lot >> 29))
}

/// Keeps the highest levels of a list of (level, bot): `least` of them, and all
/// others of the lowest level that is kept.
fn strongest(list: &mut Vec<(u8, usize)>, least: usize) {
    list.sort_by_key(|b| std::cmp::Reverse(b.0));
    if let Some(&(cut, _)) = least.checked_sub(1).and_then(|n| list.get(n)) {
        list.retain(|b| b.0 >= cut);
    }
}

fn apart(a: At, b: At) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn place(m: &MobView) -> At {
    (f32::from(m.x) / 10.0, f32::from(m.z) / 10.0)
}

impl Brain {
    /// Chooses what it does in the temple: a priest keeps to the fighters, the
    /// others take the nearest monster, together where they can.
    pub(super) fn temple_pick(
        &mut self,
        config: &Config,
        view: &[&MobView],
        claims: &mut HashMap<u16, u8>,
        now: u64,
        info: Option<&PartyInfo>,
        trip: &Trip,
    ) {
        if self.support_priest(info) {
            self.keep_by(config, info, trip, now);
            return;
        }
        let me = self.at();
        let current = match self.state {
            State::Fight { mob } => Some(mob),
            _ => None,
        };
        let avoided = self.avoid.filter(|a| now < a.1).map(|a| a.0);
        let ours = |id: u16| info.is_some_and(|i| i.members.iter().any(|m| m.id == id && m.alive));
        let target = view
            .iter()
            .filter(|m| m.id >= WORLD_IDS && m.hp > 0 && Some(m.id) != avoided)
            .filter(|m| apart(place(m), me) <= REACH_M)
            .filter(|m| config.terrain.connected(TEMPLE_ZONE, me, place(m)))
            .map(|m| {
                let mates = claims.get(&m.id).copied().unwrap_or(0).min(4);
                let mut score = apart(place(m), me) - 1.5 * f32::from(mates);
                // (What is nearly dead goes first: every blow less counts.)
                score += 8.0 * m.hp as f32 / m.max_hp.max(1) as f32;
                if m.chasing.is_some_and(|id| id == self.id || ours(id)) {
                    score -= 5.0;
                }
                if current == Some(m.id) {
                    score -= 9.0;
                }
                (score, m.id)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id);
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
            release(claims, old);
            self.supplies.pursuit = None;
            self.pause_for(now, 0);
        }
        if matches!(self.state, State::Rest)
            || matches!(self.state, State::Idle { until } if now < until)
        {
            return;
        }
        let monsters = view.iter().any(|m| m.id >= WORLD_IDS && m.hp > 0);
        if !monsters
            && u32::from(self.hp) * 100
                < u32::from(self.max_hp) * config.settings.rest_below_percent
        {
            self.pause_for(now, 0);
            self.packet_due = true;
            self.state = State::Rest;
            return;
        }
        let (to, near) = trip
            .lead_place()
            .map_or((trip.goal(), 5.0), |p| (p, NEAR_M));
        if !matches!(self.state, State::Walk) && apart(me, to) <= near + 3.0 {
            return;
        }
        if !self.roam_to(config, to, near, now) {
            self.roam_to(config, MIDDLE, near, now);
        }
    }
}

impl Squad {
    /// One look at the temple before the bots act: who goes in, where each
    /// party goes, and who is out.
    pub(crate) fn temple_tick(&mut self, world: &World, config: &Config, lobby: &Lobby, now: u64) {
        let gate = lobby.social.lock().unwrap().events.gates.temple.clone();
        let Some(gate) = gate else {
            self.temple.enter_at = None;
            self.temple.entered = false;
            if !self.temple.parties.is_empty() {
                self.leave_temple(config, lobby, now, true);
            }
            return;
        };
        if gate.entry_open && !self.temple.entered {
            let [lo, hi] = LATE_S;
            let at = *self
                .temple
                .enter_at
                .get_or_insert_with(|| now + self.rng.range(lo, hi) * 1_000);
            if now >= at {
                // (Seats that stay free are offered again while it is open.)
                self.temple.entered = !self.enter_temple(config, lobby, &gate, now);
                self.temple.enter_at = Some(now + RETRY_MS);
            }
        }
        if self.temple.parties.is_empty() {
            return;
        }
        self.leave_temple(config, lobby, now, false);
        self.lead_temple(world);
    }

    /// Fills the temple up with parties. `false`: it is full.
    fn enter_temple(
        &mut self,
        config: &Config,
        lobby: &Lobby,
        gate: &crate::events::TempleGate,
        now: u64,
    ) -> bool {
        if !config.terrain.has_zone(TEMPLE_ZONE) || config.economy().is_none() {
            return false;
        }
        let start = lobby.db.lock().unwrap().query_row(
            "SELECT karus_x,karus_z FROM world_town_starts WHERE zone=?1",
            [TEMPLE_ZONE],
            |r| Ok((r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32)),
        );
        let Ok(start) = start else {
            return false;
        };
        let players = lobby
            .social
            .lock()
            .unwrap()
            .players
            .values()
            .filter(|p| p.s.position.zone == TEMPLE_ZONE)
            .count();
        let inside: usize = self.temple.parties.iter().map(|p| p.members.len()).sum();
        let mut seats = usize::from(gate.capacity).saturating_sub(players + inside);
        if seats < LEAST {
            return false;
        }
        let turns = turns(lobby, "temple");
        let seed = self.rng.next();
        let level = [gate.level_min, gate.level_max];
        // By nation: priests and fighters, those whose turn it is first among the
        // strongest of their class.
        let parties = seats.div_ceil(2 * PARTY);
        let mut free = [1u8, 2].map(|nation| {
            let mut list: Vec<usize> = Vec::new();
            for job in 1..=4u8 {
                let mut of: Vec<(u8, usize)> = (0..self.brains.len())
                    .filter(|&i| self.brains[i].nation == nation && self.brains[i].job == job)
                    .filter(|&i| self.may_roam(config, i, u64::MAX / 2, level, now))
                    .map(|i| (self.brains[i].level, i))
                    .collect();
                let seats = MIX.iter().filter(|&&j| j == job).count().max(1);
                strongest(&mut of, seats * parties * CHOICE);
                list.extend(of.into_iter().map(|b| b.1));
            }
            list.sort_by_key(|&i| turn_key(&turns, &self.brains[i].name, seed));
            let (priests, fighters): (Vec<usize>, Vec<usize>) =
                list.into_iter().partition(|&i| self.brains[i].job == 4);
            (priests, fighters)
        });
        let mut sides = [0usize; 2];
        let mut picked: Vec<Vec<usize>> = Vec::new();
        while seats >= LEAST {
            // The nation with fewer inside, if it still has a party.
            let mut order = [0, 1];
            order.sort_by_key(|&n| (sides[n], usize::from(seed & 1 == 0) ^ n));
            let Some(n) = order
                .into_iter()
                .find(|&n| !free[n].0.is_empty() && free[n].1.len() + 1 >= LEAST)
            else {
                break;
            };
            let (priests, fighters) = &mut free[n];
            let mut party = vec![priests.remove(0)];
            for job in MIX.into_iter().take(seats - 1) {
                let at = fighters.iter().position(|&i| self.brains[i].job == job);
                if fighters.is_empty() {
                    break;
                }
                party.push(fighters.remove(at.unwrap_or(0)));
            }
            seats -= party.len();
            sides[n] += party.len();
            picked.push(party);
        }
        if picked.is_empty() {
            return true;
        }
        let before = self.temple.parties.len();
        let count = (before + picked.len()).max(4);
        for (n, members) in picked.into_iter().enumerate() {
            let turn = std::f32::consts::TAU * (before + n) as f32 / count as f32;
            let post = (
                MIDDLE.0 + POST_M * turn.cos(),
                MIDDLE.1 + POST_M * turn.sin(),
            );
            for &slot in &members {
                self.leave_party(slot, now, false);
                let b = &mut self.brains[slot];
                b.shop_in_town(config, lobby, true, now);
                self.set_plan(slot, Plan::War, now);
                let b = &mut self.brains[slot];
                b.back = None;
                b.after = None;
                b.avoid = None;
                b.supplies.pickup = None;
                let own = config
                    .terrain
                    .spot_near(TEMPLE_ZONE, start, 6.0, MIDDLE, &mut b.rng)
                    .unwrap_or(start);
                b.war = Some(Warrior::new(
                    key(TEMPLE_ZONE),
                    (metres(own.0), metres(own.1)),
                    (b.zone, b.x, b.z),
                    Some(Trip::inside(TEMPLE_ZONE, post, b.level)),
                ));
                b.left_claims = true;
                b.war_respawn(config, now);
                b.supplies.next_buff = now + b.rng.range(4_000, 9_000);
                let wait = b.rng.range(500, 6_000);
                b.pause_for(now, wait);
                b.row_dirty = true;
            }
            self.seat_side(&members, now);
            self.temple.parties.push(Party {
                members: members
                    .iter()
                    .map(|&i| (i, self.brains[i].name.clone()))
                    .collect(),
                post,
            });
        }
        self.war.busy = true;
        let names: Vec<&str> = self
            .temple
            .parties
            .iter()
            .skip(before)
            .flat_map(|p| p.members.iter().map(|m| m.1.as_str()))
            .collect();
        note_turns(lobby, "temple", &names);
        tracing::info!(
            karus = sides[0],
            elmorad = sides[1],
            parties = self.temple.parties.len() - before,
            players,
            levels = ?self.temple_levels(before),
            "natural bots enter the Forgotten Temple"
        );
        let mut hub = lobby.social.lock().unwrap();
        for b in &self.brains {
            if b.trip().is_some_and(|t| t.zone == TEMPLE_ZONE) {
                hub.place_hunter(b.id, b.pos(), true);
            }
        }
        true
    }

    /// How many of each level are in the parties from this one on.
    fn temple_levels(&self, from: usize) -> std::collections::BTreeMap<u8, u32> {
        let mut levels = std::collections::BTreeMap::new();
        for (slot, _) in self
            .temple
            .parties
            .iter()
            .skip(from)
            .flat_map(|p| &p.members)
        {
            *levels.entry(self.brains[*slot].level).or_default() += 1;
        }
        levels
    }

    /// Takes out who fell, everybody when the temple is over (`all`).
    fn leave_temple(&mut self, config: &Config, lobby: &Lobby, now: u64, all: bool) {
        let mut leaving = Vec::new();
        for p in &mut self.temple.parties {
            let brains = &self.brains;
            p.members.retain(|(slot, name)| {
                let b = &brains[*slot];
                if b.name != *name || b.trip().is_none_or(|t| t.zone != TEMPLE_ZONE) {
                    return false;
                }
                let out = all || matches!(b.state, State::Dead { until } if now >= until);
                if out {
                    leaving.push(*slot);
                }
                !out
            });
        }
        self.temple.parties.retain(|p| !p.members.is_empty());
        if leaving.is_empty() {
            return;
        }
        tracing::info!(
            bots = leaving.len(),
            over = all,
            "natural bots leave the Forgotten Temple"
        );
        self.send_home(config, lobby, &leaving, now);
    }

    /// Tells every party where to go: its leader to the nearest monster, or to
    /// its post in the middle between the waves.
    fn lead_temple(&mut self, world: &World) {
        let monsters = world.hunt_view(&[TEMPLE_ZONE]);
        for p in &self.temple.parties {
            let up = |i: usize| self.brains[i].hp > 0;
            let lead = p
                .members
                .iter()
                .map(|m| m.0)
                .filter(|&i| up(i))
                .min_by_key(|&i| self.brains[i].job == 4);
            let Some(lead) = lead else {
                continue;
            };
            let (id, at) = (self.brains[lead].id, self.brains[lead].at());
            let goal = monsters
                .iter()
                .filter(|m| m.hp > 0)
                .map(place)
                // (Together near the middle rather than each to its own corner.)
                .min_by(|&a, &b| {
                    let far = |p: At| apart(p, at) + 0.5 * apart(p, MIDDLE);
                    far(a).total_cmp(&far(b))
                })
                .unwrap_or(p.post);
            for &(slot, _) in &p.members {
                if let Some(t) = self.brains[slot].war.as_mut().and_then(|w| w.trip.as_mut()) {
                    t.follow(goal, (slot != lead).then_some((id, at)));
                }
            }
        }
    }
}

#[cfg(test)]
impl Squad {
    /// Who is in the temple: living bots, and a line for each party.
    pub(crate) fn temple_report_for_test(&self) -> (usize, Vec<String>) {
        let inside = |i: usize| self.brains[i].hp > 0;
        let lines = self.temple.parties.iter().map(|p| {
            let of: Vec<String> = p
                .members
                .iter()
                .map(|&(i, _)| {
                    let b = &self.brains[i];
                    format!(
                        "n{} j{} l{} hp{} r{} {}%/{}% {}",
                        b.nation,
                        b.job,
                        b.level,
                        b.max_hp,
                        b.stats.resistance[3],
                        u32::from(b.hp) * 100 / u32::from(b.max_hp).max(1),
                        u32::from(b.supplies.mana) * 100 / u32::from(b.supplies.max_mana).max(1),
                        match b.state {
                            State::Fight { .. } => "fights",
                            State::Walk => "walks",
                            State::Dead { .. } => "dead",
                            State::Rest => "rests",
                            _ => "stands",
                        }
                    )
                })
                .collect();
            of.join(" | ")
        });
        let alive = self
            .temple
            .parties
            .iter()
            .flat_map(|p| &p.members)
            .filter(|m| inside(m.0))
            .count();
        (alive, lines.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strongest_are_asked_with_all_of_the_last_level() {
        let levels = [60, 63, 61, 62, 60, 62, 62, 61, 60];
        let list = || -> Vec<(u8, usize)> { levels.into_iter().zip(0..).collect() };
        let kept = |least: usize| {
            let mut l = list();
            strongest(&mut l, least);
            l.iter().map(|b| b.0).collect::<Vec<u8>>()
        };
        assert_eq!(kept(1), [63]);
        assert_eq!(kept(2), [63, 62, 62, 62]);
        assert_eq!(kept(5), [63, 62, 62, 62, 61, 61]);
        assert_eq!(kept(50).len(), 9, "too few: all of them may go");
    }

    #[test]
    fn those_who_were_not_there_lately_come_first_and_the_lot_changes() {
        let turns = HashMap::from([("ayla".to_owned(), 2u32), ("bora".to_owned(), 1)]);
        let names: Vec<String> = (0..40).map(|n| format!("Bot{n}")).collect();
        let order = |seed: u64| {
            let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
            all.extend(["Ayla", "BORA"]);
            all.sort_by_key(|n| turn_key(&turns, n, seed));
            all
        };
        let (a, b) = (order(1), order(2));
        assert_eq!(a, order(1), "it holds during one event");
        assert_eq!(&a[40..], ["BORA", "Ayla"]);
        assert_eq!(&b[40..], ["BORA", "Ayla"]);
        let same = a[..10].iter().filter(|n| b[..10].contains(n)).count();
        assert!(same <= 6, "other bots at the next one: {same} of 10");
    }
}
