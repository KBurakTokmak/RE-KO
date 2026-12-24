//! Border Defence War (zone 84) under the owner rules: individual sign-up per
//! level bracket and nation, rooms of up to `room_size` against `room_size`
//! formed first-queued first, a monument per side and a kill score. Rooms run
//! side by side in zone 84 and are isolated by the session's `event_room`.
//!
//! This is part of the pure event controller; `event_runtime` feeds it player
//! presence, kills and monument deaths and applies its actions.
use super::{Action, Controller, notice};
use crate::monsters::EventTag;
use chrono::{Duration, NaiveDateTime};

pub(crate) const BDW_ZONE: u8 = 84;
pub(crate) const BDW_SOURCE: &str = "border-defence";
/// National points pseudo-item of the reward queue.
pub(crate) const NATIONAL_POINTS: u32 = 900002000;
/// Client mob rows of the side boundary stones (Karus, El Morad).
pub(crate) const MONUMENT_PROTOTYPES: [u16; 2] = [4060, 4059];
/// Client looks of the boundary-stone crystals (Karus, El Morad).
pub(crate) const MONUMENT_LOOKS: [u16; 2] = [14104, 14103];

/// Whether two sessions share a Border Defence War room. Always true outside
/// zone 84, so other zones never change.
pub(crate) fn same_room(a: &crate::world_entry::Session, b: &crate::world_entry::Session) -> bool {
    a.position.zone != BDW_ZONE || b.position.zone != BDW_ZONE || a.event_room == b.event_room
}

/// Whether an entity of `entity_room` is visible to a viewer of `viewer_room`.
/// Room 0 entities are ordinary; a room-0 viewer (operator) sees every room.
pub(crate) fn room_visible(entity_room: u16, viewer_room: u16) -> bool {
    entity_room == 0 || viewer_room == 0 || entity_room == viewer_room
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub(crate) struct Bracket {
    pub level_min: u8,
    pub level_max: u8,
    pub monument_hp: u32,
    #[serde(default)]
    pub monument_armor: u16,
    #[serde(default)]
    pub monument_resistance: u16,
    /// Winner NP of this bracket (falls back to the rule's `win_np`).
    #[serde(default)]
    pub win_np: Option<u32>,
}

/// Owner data (`BDW_RULE` row 1 and `BDW_BRACKET` rows).
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(default)]
pub(crate) struct BdwRule {
    pub signup_minutes: i64,
    /// Extra server-wide announcement this many minutes into sign-up (0: none).
    pub signup_reminder_minutes: i64,
    /// Loading time between teleport and the fight.
    pub prepare_seconds: i64,
    pub fight_minutes: i64,
    /// Delay between the result and the eviction (1453 countdown: 20 s).
    pub result_seconds: i64,
    pub room_size: usize,
    /// Owner rule: each winner still in the room gets `win_item` (one; 0 for
    /// none) and the bracket's NP; losers and draws who stayed get
    /// `participation_np`. Leavers get nothing.
    pub win_np: u32,
    pub win_item: u32,
    pub participation_np: u32,
    /// Local placement (map coordinates) of each side's monument.
    pub karus_monument: [u16; 2],
    pub elmorad_monument: [u16; 2],
    /// Native timer and result packets (disable if the client misbehaves).
    pub native_ui: bool,
    /// Owner rule: `[minutes left, percent]` steps; once the fight has at most
    /// that many minutes left, monuments keep that share of their starting
    /// armor and resistances.
    pub monument_decay: Vec<[u16; 2]>,
    #[serde(skip)]
    pub brackets: Vec<Bracket>,
}

impl Default for BdwRule {
    fn default() -> Self {
        Self {
            signup_minutes: 5,
            signup_reminder_minutes: 0,
            prepare_seconds: 30,
            fight_minutes: 20,
            result_seconds: 20,
            room_size: 8,
            win_np: 200,
            win_item: 0,
            participation_np: 50,
            karus_monument: [44, 128],
            elmorad_monument: [212, 136],
            native_ui: true,
            monument_decay: vec![[10, 75], [5, 50]],
            brackets: Vec::new(),
        }
    }
}

impl BdwRule {
    fn bracket(&self, level: u8) -> Option<usize> {
        self.brackets
            .iter()
            .position(|b| (b.level_min..=b.level_max).contains(&level))
    }
    fn levels(&self) -> String {
        self.brackets
            .iter()
            .map(|b| format!("{}-{}", b.level_min, b.level_max))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Parses the rule row and bracket rows (in bracket order).
pub(crate) fn parse_rule<'a>(
    rule: &str,
    brackets: impl IntoIterator<Item = &'a str>,
) -> anyhow::Result<BdwRule> {
    let mut rule: BdwRule = serde_json::from_str(rule)?;
    for text in brackets {
        rule.brackets.push(serde_json::from_str(text)?);
    }
    anyhow::ensure!(
        rule.signup_minutes >= 1
            && (0..rule.signup_minutes).contains(&rule.signup_reminder_minutes)
            && rule.prepare_seconds >= 10
            && rule.fight_minutes >= 1
            && rule.result_seconds >= 0
            && (1..=8).contains(&rule.room_size)
            && rule
                .monument_decay
                .iter()
                .all(|[_, percent]| (1..=100).contains(percent))
            && !rule.brackets.is_empty(),
        "invalid Border Defence War rule"
    );
    for (i, b) in rule.brackets.iter().enumerate() {
        anyhow::ensure!(
            b.level_min >= 1
                && b.level_min <= b.level_max
                && b.level_max <= 83
                && b.monument_hp > 0,
            "invalid Border Defence War bracket {}",
            i + 1
        );
        anyhow::ensure!(
            rule.brackets[..i]
                .iter()
                .all(|o| b.level_max < o.level_min || b.level_min > o.level_max),
            "overlapping Border Defence War bracket {}",
            i + 1
        );
    }
    Ok(rule)
}

/// Karus and El Morad members of one room.
pub(crate) type Pairing<T> = (Vec<T>, Vec<T>);

/// Forms rooms first-queued first: each room takes `n = min(karus, elmorad,
/// size)` from both sides until one side is exhausted. Returns the rooms and
/// the unmatched players.
pub(crate) fn form_rooms<T: Clone>(
    karus: &[T],
    elmorad: &[T],
    size: usize,
) -> (Vec<Pairing<T>>, Vec<T>) {
    let (mut k, mut e) = (karus, elmorad);
    let mut rooms = Vec::new();
    loop {
        let n = k.len().min(e.len()).min(size);
        if n == 0 {
            break;
        }
        rooms.push((k[..n].to_vec(), e[..n].to_vec()));
        k = &k[n..];
        e = &e[n..];
    }
    (rooms, k.iter().chain(e).cloned().collect())
}

/// Zones whose own activity a sign-up or room assignment must not interrupt:
/// Forgotten Temple, the Arena, the war zones, the Snow War, the suppression
/// dungeons, the Chaos Dungeon, zone 84 itself and Delos while a Castle Siege
/// runs. Only players in other (ordinary) zones sign up or enter a room.
pub(crate) fn protected_zone(zone: u8, siege: bool) -> bool {
    matches!(
        zone,
        super::TEMPLE_ZONE | 48 | 61..=64 | 69 | 81..=83 | 85 | BDW_ZONE
    ) || (zone == super::DELOS && siege)
}

/// One online player as seen by the event tick.
#[derive(Clone, Debug)]
pub(crate) struct Presence {
    pub key: String,
    pub zone: u8,
    pub room: u16,
    pub level: u8,
    /// Alive, entered and not loading: able to be moved into a room.
    pub ready: bool,
}

#[derive(Clone, Debug)]
struct Signup {
    key: String,
    name: String,
    nation: u8,
    bracket: usize,
    priest: bool,
    /// A natural bot (`bdw_set_bots`): it fills the rooms up behind the players.
    bot: bool,
}

/// A natural bot that takes part.
#[derive(Clone, Debug)]
pub(crate) struct BotSignup {
    pub name: String,
    pub nation: u8,
    pub level: u8,
    pub priest: bool,
}

/// One bracket during sign-up: its levels and the players queued per nation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Wanted {
    pub level: [u8; 2],
    pub players: [usize; 2],
}

/// The queue order of one side: as queued without bots. With bots the players
/// come first, and every room is led by a priest while there are any, so no
/// party goes without one (owner rule).
fn seat(side: Vec<Signup>, size: usize) -> Vec<Signup> {
    if !side.iter().any(|s| s.bot) {
        return side;
    }
    let total = side.len();
    let (players, bots): (Vec<_>, Vec<_>) = side.into_iter().partition(|s| !s.bot);
    let rooms = total.div_ceil(size.max(1));
    // Priests beyond the leaders are spread over the rooms too.
    let mut leaders = Vec::new();
    let mut spare = Vec::new();
    let mut rest = Vec::new();
    for s in players.into_iter().chain(bots) {
        match (s.priest, s.bot) {
            (true, _) if leaders.len() < rooms => leaders.push(s),
            (true, true) => spare.push(s),
            _ => rest.push(s),
        }
    }
    let share = spare.len().div_ceil(rooms.max(1));
    let mut spare = spare.into_iter();
    let mut leaders = leaders.into_iter();
    let mut rest = rest.into_iter();
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        let end = (out.len() + size.max(1)).min(total);
        out.extend(leaders.next());
        let healers = (end - out.len()).min(share);
        out.extend(spare.by_ref().take(healers));
        while out.len() < end {
            match rest
                .next()
                .or_else(|| spare.next())
                .or_else(|| leaders.next())
            {
                Some(s) => out.push(s),
                None => return out,
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
struct Member {
    key: String,
    name: String,
    nation: u8,
    arrived: bool,
    active: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Prepare { fight_at: NaiveDateTime },
    Fight { end_at: NaiveDateTime },
    Finished { release_at: NaiveDateTime },
    Released,
}

/// A player or bot killed by one of the other nation inside a room.
#[derive(Clone, Debug, PartialEq)]
pub struct BdwKill {
    pub room: u16,
    /// The killer's nation.
    pub nation: u8,
    pub killer: String,
    pub victim: String,
}

#[derive(Clone, Debug)]
struct Room {
    id: u16,
    bracket: usize,
    members: Vec<Member>,
    /// Monument entity and the nation it belongs to.
    monuments: Vec<(u16, u8)>,
    /// Kills scored by Karus and El Morad.
    kills: [u32; 2],
    /// Minutes left when the score was last told.
    told: i64,
    phase: Phase,
    /// Current monument defence share (see `BdwRule::monument_decay`).
    defence_percent: u16,
}

impl Room {
    fn active(&self, nation: u8) -> usize {
        self.members
            .iter()
            .filter(|m| m.active && m.nation == nation)
            .count()
    }
    fn active_keys(&self, nation: Option<u8>) -> Vec<String> {
        self.members
            .iter()
            .filter(|m| m.active && nation.is_none_or(|n| m.nation == n))
            .map(|m| m.key.clone())
            .collect()
    }
    fn score(&self) -> String {
        format!("(Karus) {} : {} (El Morad)", self.kills[0], self.kills[1])
    }
    fn running(&self) -> bool {
        matches!(self.phase, Phase::Prepare { .. } | Phase::Fight { .. })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Bdw {
    rule: BdwRule,
    signup_until: Option<NaiveDateTime>,
    /// Pending mid-sign-up announcement.
    remind_at: Option<NaiveDateTime>,
    queue: Vec<Signup>,
    rooms: Vec<Room>,
    /// Queued players able to enter a room (sampled before each tick).
    ready: std::collections::HashSet<String>,
}

/// Zone policy published to sessions: rooms whose fight is running.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BdwGate {
    pub signup: bool,
    pub fighting: Vec<u16>,
}

fn nation_name(nation: u8) -> &'static str {
    super::nation_name(nation)
}

impl Controller {
    pub(super) fn bdw_gate(&self) -> Option<BdwGate> {
        self.bdw.as_ref().map(|b| BdwGate {
            signup: b.signup_until.is_some(),
            fighting: b
                .rooms
                .iter()
                .filter(|r| matches!(r.phase, Phase::Fight { .. }))
                .map(|r| r.id)
                .collect(),
        })
    }

    pub fn start_bdw(&mut self, now: NaiveDateTime) -> Result<(), String> {
        if self.bdw.is_some() {
            return Err("The Border Defence War is already running.".into());
        }
        let rule = self.bdw_rule.clone().ok_or(
            "Border Defence War rules are not imported; run the database update.".to_owned(),
        )?;
        self.push(super::announce(format!(
            "Border Defence War sign-up is open for {} minutes (levels {}). Type cmd bdw to join or leave.",
            rule.signup_minutes,
            rule.levels()
        )));
        self.bdw = Some(Bdw {
            signup_until: Some(now + Duration::minutes(rule.signup_minutes)),
            remind_at: (rule.signup_reminder_minutes > 0)
                .then(|| now + Duration::minutes(rule.signup_reminder_minutes)),
            rule,
            queue: Vec::new(),
            rooms: Vec::new(),
            ready: Default::default(),
        });
        Ok(())
    }

    /// Player chat command: joins or leaves the sign-up queue.
    #[allow(clippy::too_many_arguments)]
    pub fn bdw_toggle(
        &mut self,
        key: &str,
        name: &str,
        nation: u8,
        level: u8,
        admin: bool,
        zone: u8,
        alive: bool,
    ) -> String {
        let siege = self.siege.is_some();
        let Some(bdw) = self.bdw.as_mut().filter(|b| b.signup_until.is_some()) else {
            return "Border Defence War sign-up is not open.".into();
        };
        if let Some(index) = bdw.queue.iter().position(|s| s.key == key) {
            bdw.queue.remove(index);
            return "You left the Border Defence War queue.".into();
        }
        if admin {
            return "Administrators cannot join the Border Defence War.".into();
        }
        if !matches!(nation, 1 | 2) || !alive || protected_zone(zone, siege) {
            return "You cannot sign up for the Border Defence War right now.".into();
        }
        let Some(bracket) = bdw.rule.bracket(level) else {
            return format!(
                "Your level does not qualify for the Border Defence War (levels {}).",
                bdw.rule.levels()
            );
        };
        bdw.queue.push(Signup {
            key: key.to_owned(),
            name: name.to_owned(),
            nation,
            bracket,
            priest: false,
            bot: false,
        });
        let b = &bdw.rule.brackets[bracket];
        let count = |n: u8| {
            bdw.queue
                .iter()
                .filter(|s| s.bracket == bracket && s.nation == n)
                .count()
        };
        format!(
            "You joined the Border Defence War queue for levels {}-{} (Karus {} : {} El Morad). Type cmd bdw again to leave.",
            b.level_min,
            b.level_max,
            count(1),
            count(2)
        )
    }

    /// The queued player is a priest: its room needs no other one.
    pub fn bdw_mark_priest(&mut self, key: &str) {
        if let Some(s) = self
            .bdw
            .as_mut()
            .and_then(|b| b.queue.iter_mut().find(|s| s.key == key))
        {
            s.priest = true;
        }
    }

    /// The brackets while sign-up is open, and the size of a room.
    pub fn bdw_wanted(&self) -> Option<(usize, Vec<Wanted>)> {
        if self.bot_pvp_off {
            return None;
        }
        let bdw = self.bdw.as_ref().filter(|b| b.signup_until.is_some())?;
        let wanted = bdw.rule.brackets.iter().enumerate().map(|(i, b)| Wanted {
            level: [b.level_min, b.level_max],
            players: [1, 2].map(|n| {
                bdw.queue
                    .iter()
                    .filter(|s| !s.bot && s.bracket == i && s.nation == n)
                    .count()
            }),
        });
        Some((bdw.rule.room_size, wanted.collect()))
    }

    /// The bots signed up from now on (in place of those before).
    pub fn bdw_set_bots(&mut self, bots: &[BotSignup]) {
        let bots = if self.bot_pvp_off { &[] } else { bots };
        let Some(bdw) = self.bdw.as_mut().filter(|b| b.signup_until.is_some()) else {
            return;
        };
        bdw.queue.retain(|s| !s.bot);
        for bot in bots {
            if let Some(bracket) = bdw.rule.bracket(bot.level) {
                bdw.queue.push(Signup {
                    key: bot.name.to_ascii_lowercase(),
                    name: bot.name.clone(),
                    nation: bot.nation,
                    bracket,
                    priest: bot.priest,
                    bot: true,
                });
            }
        }
    }

    /// Online players, and names that left (disconnect or relog), sampled
    /// before each tick.
    pub fn bdw_observe(&mut self, present: &[Presence], left: &[String]) {
        let siege = self.siege.is_some();
        let Some(bdw) = self.bdw.as_mut() else {
            return;
        };
        let online = |key: &str| {
            (!left.iter().any(|l| l == key))
                .then(|| present.iter().find(|p| p.key == key))
                .flatten()
        };
        bdw.queue.retain(|s| online(&s.key).is_some());
        // The bracket follows the current level until sign-up closes (this
        // runs before the closing tick); a level outside every bracket leaves.
        let mut tells = Vec::new();
        let rule = &bdw.rule;
        bdw.queue.retain_mut(|s| {
            let Some(level) = online(&s.key).map(|p| p.level) else {
                return true;
            };
            match rule.bracket(level) {
                Some(bracket) if bracket == s.bracket => true,
                Some(bracket) => {
                    s.bracket = bracket;
                    let b = &rule.brackets[bracket];
                    tells.push(Action::BdwTell {
                        names: vec![s.key.clone()],
                        text: format!(
                            "Your level changed: you are now queued for levels {}-{}.",
                            b.level_min, b.level_max
                        ),
                    });
                    true
                }
                None => {
                    tells.push(Action::BdwTell {
                        names: vec![s.key.clone()],
                        text: format!(
                            "Your level no longer qualifies for the Border Defence War (levels {}); you left the queue.",
                            rule.levels()
                        ),
                    });
                    false
                }
            }
        });
        // Formation only takes players who can be moved right now.
        bdw.ready = present
            .iter()
            .filter(|p| p.ready && !protected_zone(p.zone, siege) && !left.contains(&p.key))
            .map(|p| p.key.clone())
            .collect();
        let mut released = Vec::new();
        let mut notices = Vec::new();
        for room in bdw.rooms.iter_mut().filter(|r| r.running()) {
            for m in room.members.iter_mut().filter(|m| m.active) {
                let out = match online(&m.key) {
                    None => true,
                    Some(p) if p.zone == BDW_ZONE && p.room == room.id => {
                        m.arrived = true;
                        false
                    }
                    Some(_) => m.arrived,
                };
                if out {
                    m.active = false;
                    released.push(m.key.clone());
                    notices.push((room.id, format!("{} left the battle.", m.name)));
                }
            }
        }
        self.actions.extend(tells);
        if !released.is_empty() {
            self.push(Action::BdwRelease { names: released });
        }
        for (room, text) in notices {
            self.push(Action::BdwRoomNotice { room, text });
        }
    }

    /// An opposite-nation player kill inside a room.
    /// The room reads who killed whom; the score follows once a minute.
    pub fn bdw_kill(&mut self, kill: BdwKill) {
        let BdwKill {
            room,
            nation: killer_nation,
            killer,
            victim,
        } = kill;
        let Some(r) = self.bdw.as_mut().and_then(|b| {
            b.rooms
                .iter_mut()
                .find(|r| r.id == room && matches!(r.phase, Phase::Fight { .. }))
        }) else {
            return;
        };
        let Some(index) = killer_nation.checked_sub(1).filter(|i| *i < 2) else {
            return;
        };
        r.kills[usize::from(index)] += 1;
        let text = format!("{killer} killed {victim}.");
        self.push(Action::BdwRoomNotice { room, text });
    }

    /// Entity IDs of the monuments spawned for a room.
    pub fn bdw_set_monuments(&mut self, room: u16, monuments: &[(u16, u8)]) {
        if let Some(r) = self
            .bdw
            .as_mut()
            .and_then(|b| b.rooms.iter_mut().find(|r| r.id == room))
        {
            r.monuments = monuments.to_vec();
        }
    }

    /// A monument died: its enemy wins the room at once.
    pub fn bdw_monument_destroyed(&mut self, entity: u16, now: NaiveDateTime) {
        let Some((room, nation)) = self.bdw.as_ref().and_then(|b| {
            b.rooms.iter().find_map(|r| {
                matches!(r.phase, Phase::Fight { .. })
                    .then(|| r.monuments.iter().find(|(id, _)| *id == entity))
                    .flatten()
                    .map(|(_, nation)| (r.id, *nation))
            })
        }) else {
            return;
        };
        let winner = 3 - nation;
        self.bdw_finish(
            room,
            Some(winner),
            &format!(
                "{} destroyed the {} monument",
                nation_name(winner),
                nation_name(nation)
            ),
            now,
        );
    }

    fn bdw_finish(&mut self, room: u16, winner: Option<u8>, reason: &str, now: NaiveDateTime) {
        let Some(bdw) = self.bdw.as_mut() else {
            return;
        };
        let rule = bdw.rule.clone();
        let Some(r) = bdw.rooms.iter_mut().find(|r| r.id == room && r.running()) else {
            return;
        };
        r.phase = Phase::Finished {
            release_at: now + Duration::seconds(rule.result_seconds),
        };
        let score = r.score();
        let everyone = r.active_keys(None);
        // A side that never arrived gives no victory bonus (no free wins).
        let contested = [1, 2]
            .iter()
            .all(|n| r.members.iter().any(|m| m.nation == *n && m.arrived));
        // A room where a side never arrived (for example a client that failed
        // to load the map) is cancelled: no winner, no rewards.
        if !contested {
            self.log.push(format!(
                "Border Defence War room {room} cancelled ({reason}): a side never arrived"
            ));
            self.push(Action::BdwRoomNotice {
                room,
                text: "The Border Defence War was cancelled: the other side could not enter."
                    .into(),
            });
            self.push(Action::BdwDespawnRoom { room });
            return;
        }
        let winners = winner.map(|n| r.active_keys(Some(n))).unwrap_or_default();
        let others: Vec<String> = everyone
            .iter()
            .filter(|k| !winners.contains(k))
            .cloned()
            .collect();
        let win_np = rule.brackets[r.bracket].win_np.unwrap_or(rule.win_np);
        let mut actions = vec![
            Action::BdwRoomNotice {
                room,
                text: match winner {
                    Some(n) => format!(
                        "{} wins the Border Defence War: {reason}. {score}",
                        nation_name(n)
                    ),
                    None => format!("The Border Defence War ended in a draw: {reason}. {score}"),
                },
            },
            Action::BdwResult {
                room,
                winner,
                native: rule.native_ui,
            },
            Action::BdwDespawnRoom { room },
        ];
        // Owner rule: only players still in the room count; winners get the
        // chest and bracket NP, losers and draws the participation NP.
        let mut reward = |names: Vec<String>, item: u32, np: u32| {
            let items: Vec<(u32, u32)> = [(item, 1), (NATIONAL_POINTS, np)]
                .into_iter()
                .filter(|(id, count)| *id != 0 && *count != 0)
                .collect();
            if !items.is_empty() && !names.is_empty() {
                actions.push(Action::BdwReward { room, names, items });
            }
        };
        reward(winners, rule.win_item, win_np);
        reward(others, 0, rule.participation_np);
        self.log.push(format!(
            "Border Defence War room {room} result: {} ({reason}), {score}",
            winner.map_or("draw", nation_name)
        ));
        self.actions.extend(actions);
    }

    pub(super) fn tick_bdw(&mut self, now: NaiveDateTime) {
        let Some(mut bdw) = self.bdw.take() else {
            return;
        };
        let rule = bdw.rule.clone();
        let mut pending = Vec::new();
        if let (Some(at), Some(until)) = (bdw.remind_at, bdw.signup_until)
            && now >= at
        {
            bdw.remind_at = None;
            let left = (until - now).num_seconds().max(0);
            if left > 0 {
                let minutes = (left + 59) / 60;
                pending.push(super::announce(format!(
                    "Border Defence War sign-up closes in {minutes} minute{} (levels {}). Type cmd bdw to join.",
                    if minutes == 1 { "" } else { "s" },
                    rule.levels()
                )));
            }
        }
        if bdw.signup_until.is_some_and(|t| now >= t) {
            bdw.signup_until = None;
            bdw.remind_at = None;
            for (index, bracket) in rule.brackets.iter().enumerate() {
                let side = |n: u8| -> Vec<Signup> {
                    bdw.queue
                        .iter()
                        .filter(|s| {
                            s.bracket == index && s.nation == n && bdw.ready.contains(&s.key)
                        })
                        .cloned()
                        .collect()
                };
                let (rooms, leftover) = form_rooms(
                    &seat(side(1), rule.room_size),
                    &seat(side(2), rule.room_size),
                    rule.room_size,
                );
                // Players who could not be moved at the close (busy in another
                // activity, dead or loading) are dropped, never pulled out.
                let busy: Vec<String> = bdw
                    .queue
                    .iter()
                    .filter(|s| s.bracket == index && !bdw.ready.contains(&s.key))
                    .map(|s| s.key.clone())
                    .collect();
                if !busy.is_empty() {
                    pending.push(Action::BdwTell {
                        names: busy,
                        text: "You could not enter the Border Defence War (busy in another activity, dead or loading) and left the queue.".into(),
                    });
                }
                for (karus, elmorad) in rooms {
                    self.next_room = self.next_room.checked_add(1).unwrap_or(1);
                    let id = self.next_room;
                    let n = karus.len();
                    let members: Vec<Member> = karus
                        .into_iter()
                        .chain(elmorad)
                        .map(|s| Member {
                            key: s.key,
                            name: s.name,
                            nation: s.nation,
                            arrived: false,
                            active: true,
                        })
                        .collect();
                    let names: Vec<String> = members.iter().map(|m| m.key.clone()).collect();
                    pending.push(Action::BdwAssign {
                        room: id,
                        names: names.clone(),
                    });
                    pending.push(Action::BdwTell {
                        names,
                        text: format!(
                            "Border Defence War room {id} (levels {}-{}, {n} vs {n}): the battle starts in {} seconds.",
                            bracket.level_min, bracket.level_max, rule.prepare_seconds
                        ),
                    });
                    // Monuments stand from the room's start, so players see
                    // them while walking out of their start area; they can
                    // only be damaged once the fight runs (see `bdw_fighting`).
                    pending.push(Action::BdwSpawn {
                        room: id,
                        hp: bracket.monument_hp,
                        armor: bracket.monument_armor,
                        resistance: bracket.monument_resistance,
                        level: bracket.level_max,
                        karus: rule.karus_monument,
                        elmorad: rule.elmorad_monument,
                    });
                    bdw.rooms.push(Room {
                        id,
                        bracket: index,
                        members,
                        monuments: Vec::new(),
                        kills: [0; 2],
                        told: rule.fight_minutes,
                        defence_percent: 100,
                        phase: Phase::Prepare {
                            fight_at: now + Duration::seconds(rule.prepare_seconds),
                        },
                    });
                }
                if !leftover.is_empty() {
                    pending.push(Action::BdwTell {
                        names: leftover.into_iter().map(|s| s.key).collect(),
                        text: "No Border Defence War opponent was available for you this time. Nothing was charged.".into(),
                    });
                }
            }
            bdw.queue.clear();
            if bdw.rooms.is_empty() {
                pending.push(notice(
                    "The Border Defence War was cancelled: not enough players signed up.",
                ));
            } else {
                pending.push(notice(format!(
                    "Border Defence War sign-up closed: {} battle room(s) formed.",
                    bdw.rooms.len()
                )));
            }
        }
        let mut finished = Vec::new();
        for room in &mut bdw.rooms {
            let sides = [room.active(1), room.active(2)];
            match room.phase.clone() {
                Phase::Prepare { fight_at } if now >= fight_at => {
                    // Players who never arrived (dead, offline or still loading
                    // elsewhere) are out of the match.
                    let mut late = Vec::new();
                    for m in room.members.iter_mut().filter(|m| m.active && !m.arrived) {
                        m.active = false;
                        late.push(m.key.clone());
                    }
                    if !late.is_empty() {
                        pending.push(Action::BdwRelease { names: late });
                    }
                    room.phase = Phase::Fight {
                        end_at: now + Duration::minutes(rule.fight_minutes),
                    };
                    pending.push(Action::BdwRoomNotice {
                        room: room.id,
                        text: format!(
                            "The Border Defence War has begun! Destroy the enemy monument or score more kills within {} minutes.",
                            rule.fight_minutes
                        ),
                    });
                    pending.push(Action::BdwTimer {
                        room: room.id,
                        seconds: (rule.fight_minutes * 60).clamp(0, 65535) as u16,
                        native: rule.native_ui,
                    });
                    let sides = [room.active(1), room.active(2)];
                    if sides.contains(&0) {
                        finished.push((room.id, side_result(sides), "a side is empty"));
                    }
                }
                Phase::Prepare { .. } if sides.contains(&0) => {
                    finished.push((room.id, side_result(sides), "a side is empty"));
                }
                Phase::Fight { .. } if sides.contains(&0) => {
                    finished.push((room.id, side_result(sides), "a side is empty"));
                }
                Phase::Fight { end_at } if now >= end_at => {
                    let winner = super::compare(u64::from(room.kills[0]), u64::from(room.kills[1]));
                    finished.push((room.id, winner, "time is up"));
                }
                Phase::Fight { end_at } => {
                    let left = end_at - now;
                    let minutes = (left.num_seconds() + 59) / 60;
                    if minutes < room.told {
                        room.told = minutes;
                        pending.push(Action::BdwRoomNotice {
                            room: room.id,
                            text: format!(
                                "Border Defence War score: {}, {minutes} minute(s) left.",
                                room.score()
                            ),
                        });
                    }
                    let percent = rule
                        .monument_decay
                        .iter()
                        .filter(|[minutes, _]| left <= Duration::minutes(i64::from(*minutes)))
                        .map(|[_, percent]| *percent)
                        .min()
                        .unwrap_or(100);
                    if percent < room.defence_percent {
                        room.defence_percent = percent;
                        pending.push(Action::BdwDefence {
                            room: room.id,
                            percent,
                        });
                        pending.push(Action::BdwRoomNotice {
                            room: room.id,
                            text: format!(
                                "The monuments weaken: their defence drops to {percent}% with {} minute(s) left.",
                                (left.num_seconds() + 59) / 60
                            ),
                        });
                    }
                }
                Phase::Finished { release_at } if now >= release_at => {
                    room.phase = Phase::Released;
                    let names = room.active_keys(None);
                    if !names.is_empty() {
                        pending.push(Action::BdwRelease { names });
                    }
                }
                _ => {}
            }
        }
        let done =
            bdw.signup_until.is_none() && bdw.rooms.iter().all(|r| r.phase == Phase::Released);
        self.bdw = Some(bdw);
        self.actions.extend(pending);
        for (room, winner, reason) in finished {
            self.bdw_finish(room, winner, reason, now);
        }
        if done {
            self.bdw = None;
            self.push(Action::Despawn(EventTag::Bdw));
        }
    }

    pub(super) fn stop_bdw(&mut self) {
        let Some(bdw) = self.bdw.take() else {
            return;
        };
        let names: Vec<String> = bdw
            .rooms
            .iter()
            .filter(|r| r.phase != Phase::Released)
            .flat_map(|r| r.active_keys(None))
            .collect();
        if !names.is_empty() {
            self.push(Action::BdwRelease { names });
        }
        self.push(Action::Despawn(EventTag::Bdw));
    }

    pub(crate) fn advance_bdw(&mut self, now: NaiveDateTime) -> Result<String, String> {
        let bdw = self
            .bdw
            .as_mut()
            .ok_or("The Border Defence War is not running.")?;
        if bdw.signup_until.is_some() {
            bdw.signup_until = Some(now);
            return Ok("Sign-up closed; rooms form on the next tick.".into());
        }
        let mut prepared = false;
        for room in &mut bdw.rooms {
            if let Phase::Prepare { fight_at } = &mut room.phase {
                *fight_at = now;
                prepared = true;
            }
        }
        if prepared {
            return Ok("Battles start on the next tick.".into());
        }
        let mut fighting = false;
        for room in &mut bdw.rooms {
            if let Phase::Fight { end_at } = &mut room.phase {
                *end_at = now;
                fighting = true;
            }
        }
        if fighting {
            return Ok("Battles are decided by kills on the next tick.".into());
        }
        Err("Every Border Defence War room is already finished.".into())
    }

    /// `op event result bdw <room> karus|elmorad|draw`.
    pub(super) fn bdw_admin_result(
        &mut self,
        room: Option<&str>,
        side: Option<&str>,
        now: NaiveDateTime,
    ) -> Result<String, String> {
        let usage = "Use op event result bdw <room> karus|elmorad|draw.";
        let room: u16 = room.and_then(|r| r.parse().ok()).ok_or(usage)?;
        let winner = match side.map(str::to_ascii_lowercase).as_deref() {
            Some("karus") => Some(1),
            Some("elmorad") => Some(2),
            Some("draw") => None,
            _ => return Err(usage.into()),
        };
        let running = self
            .bdw
            .as_ref()
            .is_some_and(|b| b.rooms.iter().any(|r| r.id == room && r.running()));
        if !running {
            return Err(format!("Border Defence War room {room} is not running."));
        }
        self.bdw_finish(room, winner, "decided by an operator", now);
        Ok(format!("Border Defence War room {room} result applied."))
    }

    pub(crate) fn bdw_status(&self, now: NaiveDateTime, lines: &mut Vec<String>) {
        let Some(bdw) = &self.bdw else {
            return;
        };
        if let Some(until) = bdw.signup_until {
            let queues = bdw
                .rule
                .brackets
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let count = |n: u8| {
                        bdw.queue
                            .iter()
                            .filter(|s| s.bracket == i && s.nation == n)
                            .count()
                    };
                    format!(
                        "{}-{} K{}/E{}",
                        b.level_min,
                        b.level_max,
                        count(1),
                        count(2)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!(
                "Border Defence War: sign-up, {} s left, queue {queues}.",
                (until - now).num_seconds()
            ));
        }
        for r in &bdw.rooms {
            let b = &bdw.rule.brackets[r.bracket];
            let phase = match r.phase {
                Phase::Prepare { fight_at } => {
                    format!("preparing, {} s", (fight_at - now).num_seconds())
                }
                Phase::Fight { end_at } => {
                    format!(
                        "fight, {} s left, monument defence {}%",
                        (end_at - now).num_seconds(),
                        r.defence_percent
                    )
                }
                Phase::Finished { .. } => "finished".into(),
                Phase::Released => "closed".into(),
            };
            lines.push(format!(
                "BDW room {} ({}-{}): {phase}, players K{}/E{}, kills {}:{}.",
                r.id,
                b.level_min,
                b.level_max,
                r.active(1),
                r.active(2),
                r.kills[0],
                r.kills[1]
            ));
        }
    }
}

/// Result when a side is empty: the other side wins; both empty is a draw.
fn side_result(sides: [usize; 2]) -> Option<u8> {
    match sides {
        [0, 0] => None,
        [0, _] => Some(2),
        _ => Some(1),
    }
}

#[cfg(test)]
#[path = "bdw_tests.rs"]
mod tests;
