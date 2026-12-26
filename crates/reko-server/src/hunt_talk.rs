//! What bots say in all chat (owner rule: like real players, in Turkish or
//! English). They greet, look for a priest, a party or members, praise their
//! goods in town, tell how an upgrade went and answer a few questions of a
//! player near them. Whoever takes the monsters a group is fighting is asked to
//! stop, then sworn at mildly.
//!
//! Only what a real player near them can read is said, a line now and then.

use super::humans::HEAR_M;
use super::*;
use crate::lobby::Lobby;
use crate::monsters::PlayerHit;
use crate::upgrading;

/// Small talk around one player: a line this seldom (ms).
const GAP_MS: [u64; 2] = [25_000, 70_000];
/// One bot speaks up by itself this seldom (ms).
const QUIET_MS: u64 = 6 * 60_000;
/// Who talks is this near to a player (metres).
const NEAR_M: f32 = 45.0;
/// Typing takes this long (ms).
const TYPE_MS: [u64; 2] = [1_200, 4_000];
/// Monsters a player took from a group count this long, and the group
/// complains this seldom (ms).
const STEAL_MS: u64 = 60_000;
const COMPLAIN_MS: [u64; 2] = [14_000, 30_000];
/// A monster is the group's once it has fought it this long (ms).
const OURS_MS: u64 = 1_500;
/// Results from this plus on are worth a word.
const PLUS_TOLD: u32 = 6;

/// What a player says in all chat that a bot answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heard {
    Hello,
    /// Whether the group has room.
    Room,
    /// How it goes.
    HowAreYou,
}

pub(crate) fn heard(text: &[u8]) -> Option<Heard> {
    let text = std::str::from_utf8(text).ok()?.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    match words.join(" ").trim_end_matches(['?', '!', '.', ' ']) {
        "slm" | "selam" | "sa" | "s.a" | "sea" | "merhaba" | "mrb" | "hi" | "hello" | "hey"
        | "hi all" | "selamlar" => Some(Heard::Hello),
        "yer var mi" | "yer varmi" | "yer var" | "slot full" | "slot dolu" | "slot dolu mu"
        | "slot bos mu" | "full" | "dolu" | "dolu mu" | "party full" | "pt full" | "any slot"
        | "slot" | "room" | "any room" => Some(Heard::Room),
        "nbr" | "naber" | "nasil gidiyor" | "nasilsin" | "how are you" | "how r u" | "sup"
        | "wassup" => Some(Heard::HowAreYou),
        _ => None,
    }
}

struct Thief {
    /// Lives of monsters it took lately.
    lives: Vec<(u16, u32, u64)>,
    complained: u64,
}

#[derive(Default)]
pub(super) struct Talk {
    /// Lines being typed: when, who, what.
    typing: Vec<(u64, u16, String)>,
    /// Next small talk around a player.
    next: HashMap<u16, u64>,
    /// When a bot last spoke up by itself.
    spoke: HashMap<u16, u64>,
    /// By player and group.
    thieves: HashMap<(String, u32), Thief>,
}

impl Brain {
    /// Which of the two languages it writes.
    fn turkish(&self) -> bool {
        self.seed % 5 < 3
    }

    fn group(&self) -> u32 {
        // (Parties count from one, a bot alone has its own number.)
        self.party.unwrap_or(1 << 31 | u32::from(self.id))
    }
}

fn pick<'a>(rng: &mut Rng, lines: &[&'a str]) -> &'a str {
    lines[rng.range(0, lines.len() as u64 - 1) as usize]
}

impl Squad {
    pub(super) fn say_soon(&mut self, bot: u16, text: String, now: u64) {
        let [lo, hi] = TYPE_MS;
        let at = now + self.rng.range(lo, hi);
        self.talk.typing.push((at, bot, text));
    }

    /// Notes the monsters players take from the bots.
    pub(super) fn note_thieves(&mut self, hub: &Hub, hits: &[PlayerHit], now: u64) {
        for hit in hits {
            let Some(player) = hub.named(&hit.owner) else {
                continue;
            };
            // (Who hunts with bots takes nothing from them.)
            if hub.bot_link.in_party(player) {
                continue;
            }
            let robbed = self.brains.iter().find(|b| {
                b.zone == hit.zone
                    && b.natural()
                    && b.war.is_none()
                    && matches!(b.state, State::Fight { mob } if mob == hit.mob)
                    && b.supplies
                        .pursuit
                        .is_some_and(|(id, since)| id == hit.mob && now >= since + OURS_MS)
            });
            let Some(group) = robbed.map(Brain::group) else {
                continue;
            };
            let key = (hit.owner.to_ascii_lowercase(), group);
            let thief = self.talk.thieves.entry(key).or_insert(Thief {
                lives: Vec::new(),
                complained: 0,
            });
            thief.lives.retain(|l| now < l.2 + STEAL_MS);
            if !thief
                .lives
                .iter()
                .any(|l| (l.0, l.1) == (hit.mob, hit.life))
            {
                thief.lives.push((hit.mob, hit.life, now));
            }
        }
    }

    pub(crate) fn talk_tick(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        let catalog = lobby.combat.as_ref();
        self.complain(now);
        let (players, questions) = {
            let mut hub = lobby.social.lock().unwrap();
            let players: Vec<(u16, Position, u16)> = hub
                .players
                .values()
                .filter(|p| p.s.entered && !p.s.zone_loading)
                .map(|p| (p.s.player_id, p.s.position, p.s.event_room))
                .collect();
            (players, hub.bot_link.take_heard())
        };
        for (player, what) in questions {
            if let Some(&(_, at, room)) = players.iter().find(|p| p.0 == player) {
                self.answer(at, room, what, now);
            }
        }
        self.talk
            .next
            .retain(|id, _| players.iter().any(|p| p.0 == *id));
        for &(id, at, room) in &players {
            let [lo, hi] = GAP_MS;
            let wait = self.rng.range(lo, hi);
            let due = *self.talk.next.entry(id).or_insert(now + wait);
            if now >= due {
                self.talk.next.insert(id, now + wait);
                self.small_talk(config, catalog, at, room, now);
            }
        }
        self.talk.spoke.retain(|_, at| now < *at + QUIET_MS);
        let typing = std::mem::take(&mut self.talk.typing);
        for (at, bot, text) in typing {
            let b = &self.brains[Self::slot(bot)];
            if matches!(b.state, State::Away) {
                continue;
            }
            if now >= at {
                self.say_all(lobby, bot, &text);
            } else {
                self.talk.typing.push((at, bot, text));
            }
        }
    }

    /// The living natural bots near a place, the nearest first.
    fn talkers(&self, at: Position, room: u16, reach: f32) -> Vec<usize> {
        let off = |b: &Brain| (b.x - f32::from(at.x)).hypot(b.z - f32::from(at.z)) / 10.0;
        let mut list: Vec<usize> = (0..self.brains.len())
            .filter(|&i| {
                let b = &self.brains[i];
                b.natural()
                    && b.zone == at.zone
                    && b.war_room().is_none_or(|r| r == room)
                    && b.hp > 0
                    && !matches!(b.state, State::Away | State::Dead { .. })
                    && off(b) <= reach
            })
            .collect();
        list.sort_by(|&a, &b| off(&self.brains[a]).total_cmp(&off(&self.brains[b])));
        list
    }

    fn answer(&mut self, at: Position, room: u16, what: Heard, now: u64) {
        let near = self.talkers(at, room, f32::from(HEAR_M));
        let Some(&slot) = near.first() else {
            return;
        };
        let b = &self.brains[slot];
        let (id, tr) = (b.id, b.turkish());
        let line = match (what, tr) {
            (Heard::Hello, true) => pick(&mut self.rng, &["slm", "as", "selam", "as kardes"]),
            (Heard::Hello, false) => pick(&mut self.rng, &["hi", "hey", "hello", "yo"]),
            (Heard::HowAreYou, true) => pick(
                &mut self.rng,
                &["iyi senden", "iyidir kasiyoz", "ayni iste"],
            ),
            (Heard::HowAreYou, false) => pick(&mut self.rng, &["fine u", "good", "grinding"]),
            (Heard::Room, _) => {
                let count = b
                    .party
                    .and_then(|p| self.parties.get(&p))
                    .map_or(1, |p| p.members.len())
                    + usize::from(self.held_party(b.party));
                match (count >= humans::FULL, tr) {
                    (true, true) => pick(&mut self.rng, &["full", "dolu", "full kardes"]),
                    (true, false) => pick(&mut self.rng, &["full", "full sry", "no slot"]),
                    (false, true) => pick(&mut self.rng, &["var add pls yaz", "yer var add yaz"]),
                    (false, false) => pick(&mut self.rng, &["yes say add pls", "yep, add pls"]),
                }
            }
        };
        self.say_soon(id, line.to_owned(), now);
    }

    /// A word to those who took monsters from a group.
    fn complain(&mut self, now: u64) {
        let mut lines = Vec::new();
        self.talk.thieves.retain(|_, t| {
            t.lives.retain(|l| now < l.2 + STEAL_MS);
            !t.lives.is_empty()
        });
        for ((_, group), t) in &mut self.talk.thieves {
            let taken = t.lives.len();
            if now < t.complained {
                continue;
            }
            let Some(b) = self
                .brains
                .iter()
                .filter(|b| b.natural() && b.group() == *group && b.hp > 0)
                .find(|b| matches!(b.state, State::Fight { .. }))
            else {
                continue;
            };
            let [lo, hi] = COMPLAIN_MS;
            t.complained = now + self.rng.range(lo, hi);
            let line = match (taken, b.turkish()) {
                (1, true) => pick(&mut self.rng, &["ks atma", "bizim o", "slot dolu kardes"]),
                (1, false) => pick(&mut self.rng, &["no ks pls", "dont ks", "slot taken"]),
                (2..=3, true) => pick(
                    &mut self.rng,
                    &["ks atma lan", "ks atma oc", "git baska slota aq"],
                ),
                (2..=3, false) => pick(
                    &mut self.rng,
                    &["stop ks noob", "wtf stop ks", "go other slot idiot"],
                ),
                (_, true) => pick(
                    &mut self.rng,
                    &["ks atma oc", "ksci oc", "yeter lan ks atma"],
                ),
                (_, false) => pick(
                    &mut self.rng,
                    &["fkn ks noob", "ks noob go away", "stop ks sob"],
                ),
            };
            lines.push((b.id, line));
        }
        for (bot, line) in lines {
            self.say_soon(bot, line.to_owned(), now);
        }
    }

    /// Somebody near a player has something to say.
    fn small_talk(
        &mut self,
        config: &Config,
        catalog: Option<&Catalog>,
        at: Position,
        room: u16,
        now: u64,
    ) {
        let mut near = self.talkers(at, room, NEAR_M);
        near.retain(|&i| !self.talk.spoke.contains_key(&self.brains[i].id));
        if near.is_empty() {
            return;
        }
        let slot = near[self.rng.range(0, near.len() as u64 - 1) as usize];
        let Some(line) = self.own_line(config, catalog, slot) else {
            return;
        };
        let id = self.brains[slot].id;
        self.talk.spoke.insert(id, now);
        self.say_soon(id, line, now);
    }

    fn own_line(
        &mut self,
        config: &Config,
        catalog: Option<&Catalog>,
        slot: usize,
    ) -> Option<String> {
        let b = &self.brains[slot];
        let tr = b.turkish();
        if let Some(nat) = b.nat.as_ref().filter(|n| n.stall.is_some()) {
            let lines = nat.stall_lines();
            let (_, item, _) = lines.first()?;
            let name = upgrading::item_name(catalog?, item.id, "")?;
            return Some(if tr {
                format!("satilik {name} pazarimda")
            } else {
                format!("selling {name} check my stall")
            });
        }
        if b.war.is_some() {
            return None;
        }
        let spot = spot_name(&config.areas[b.area].name);
        if b.plan != Plan::Hunt || self.held_party(b.party) {
            let talk: &[&str] = if tr {
                &["slm", "cok lag var", "kim ronarka geliyo", "npc nerde ya"]
            } else {
                &["hi all", "brb", "anyone ronark later", "need noah lol"]
            };
            return Some(pick(&mut self.rng, talk).to_owned());
        }
        let party = b.party.and_then(|p| self.parties.get(&p));
        match party {
            Some(p) => {
                let jobs: Vec<u8> = p
                    .members
                    .iter()
                    .map(|&m| self.brains[Self::slot(m)].job)
                    .collect();
                if !jobs.contains(&4) {
                    return Some(if tr {
                        format!("priest lazim {spot}")
                    } else {
                        format!("need priest {spot}")
                    });
                }
                if jobs.len() < humans::FULL {
                    let free = humans::FULL - jobs.len();
                    return Some(if tr {
                        format!("{spot} {free} kisi lazim add pls yazin")
                    } else {
                        format!("{spot} need {free} more say add pls")
                    });
                }
                let talk: &[&str] = if tr {
                    &["guzel slot", "drop yok ya", "exp iyi burda", "pot bitiyo"]
                } else {
                    &["nice exp", "no drop today", "low on pots", "good slot"]
                };
                Some(pick(&mut self.rng, talk).to_owned())
            }
            None => Some(
                match (b.job, tr) {
                    (4, true) => pick(&mut self.rng, &["priest pt ariyor", "pt var mi priestim"]),
                    (4, false) => pick(&mut self.rng, &["priest lfp", "priest looking for pt"]),
                    (_, true) => pick(&mut self.rng, &["pt var mi", "pt ariyorum", "drop yok ya"]),
                    (_, false) => pick(&mut self.rng, &["any pt", "lfp", "no drop today"]),
                }
                .to_owned(),
            ),
        }
    }

    /// A word on how an upgrade at the anvil went.
    pub(super) fn tell_upgrade(&mut self, bot: u16, plus: u32, ok: bool, now: u64) {
        if plus < PLUS_TOLD || self.rng.range(1, 100) > 60 {
            return;
        }
        let line = match (ok, self.brains[Self::slot(bot)].turkish()) {
            (true, true) => format!("+{plus} geldi"),
            (true, false) => format!("yes +{plus}"),
            (false, true) => pick(&mut self.rng, &["yandi ya", "yandi gitti", "of yandi"]).into(),
            (false, false) => pick(&mut self.rng, &["burned", "rip item", "burned again"]).into(),
        };
        self.say_soon(bot, line, now);
    }

    /// A call for help is also heard.
    pub(super) fn tell_calls(&mut self, now: u64) {
        let calling: Vec<(u16, bool)> = self
            .brains
            .iter()
            .filter(|b| {
                b.war
                    .as_ref()
                    .is_some_and(|w| b.hp > 0 && w.instinct.called_at(now))
            })
            .map(|b| (b.id, b.turkish()))
            .collect();
        for (id, tr) in calling {
            if self.rng.range(1, 100) <= 35 {
                let lines: &[&str] = if tr {
                    &["yardim", "yardim gelin", "burdalar gelin"]
                } else {
                    &["help", "help here", "enemies here"]
                };
                let line = pick(&mut self.rng, lines).to_owned();
                self.say_soon(id, line, now);
            }
        }
    }
}

/// A spot as players call it: without its number.
fn spot_name(name: &str) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|w| !w.chars().all(|c| c.is_ascii_digit()) && w.len() > 1)
        .collect();
    words.join(" ").to_lowercase()
}

#[cfg(test)]
impl Squad {
    /// A player hits the monster this bot fights: what the bots then type.
    pub(crate) fn rob_for_test(&mut self, hub: &Hub, bot: u16, hit: PlayerHit, now: u64) {
        let b = &mut self.brains[Self::slot(bot)];
        b.state = State::Fight { mob: hit.mob };
        b.supplies.pursuit = Some((hit.mob, now - 5_000));
        self.note_thieves(hub, &[hit], now);
        self.complain(now);
    }

    /// What a bot at this place (tenths of a metre) fights after waiting so
    /// long for its party, and whether it still waits.
    pub(crate) fn beside_for_test(
        &mut self,
        config: &Config,
        (bot, x, z): (u16, f32, f32),
        view: &[&MobView],
        waited: u64,
        now: u64,
    ) -> (Option<u16>, bool) {
        let b = &mut self.brains[Self::slot(bot)];
        (b.x, b.z) = (x, z);
        b.beside_for_test(config, view, waited, now)
    }

    /// The lines being typed: who and what.
    pub(crate) fn typing_for_test(&self) -> Vec<(u16, String)> {
        let list = self.talk.typing.iter();
        list.map(|t| (t.1, t.2.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_words_of_players_are_understood() {
        assert_eq!(heard(b"  SLM "), Some(Heard::Hello));
        assert_eq!(heard(b"yer var mi?"), Some(Heard::Room));
        assert_eq!(heard(b"nbr"), Some(Heard::HowAreYou));
        assert_eq!(heard(b"slm satilik raptor"), None);
        assert_eq!(heard(b"add pls"), None, "that asks for an invitation");
        assert_eq!(heard(&[0xff, 0xfe]), None);
        assert_eq!(spot_name("Luferson Harpy 2 A"), "luferson harpy");
    }
}
