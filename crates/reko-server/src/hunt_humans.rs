//! Real players meeting the bots: a few chat phrases, bot parties with
//! players, and the party-chat favours (Swift, summon, buffs).
//!
//! Real parties (`Hub::parties`) only hold players, and a hunter in one would
//! break every code path that reads a player session. So a bot party stays a
//! server-only `life::Party` and the players that joined it are kept in
//! `Hub::bot_link` (a `Link`): the hub side only queues requests, the squad
//! (`human_tick`) validates and answers them from its own thread.
use super::*;
use crate::{
    chat, party,
    social::{Player, string},
};
use std::collections::VecDeque;

/// How long a bot party invitation can be answered.
const INVITE_MS: u64 = 60_000;
/// How long a full party keeps a slot free for a player that asked for a
/// party (a same-class bot steps out); then the bot goes back.
pub(super) const MAKE_ROOM_MS: u64 = 30_000;
/// Range (metres) within which a bot answers a party request (all chat
/// itself carries 50 m; owner choice: only bots close by invite).
pub(super) const HEAR_M: u16 = 30;
/// The same player may ask for a party this often.
const PLAYER_COOLDOWN: u64 = 5_000;
/// How long the parties that invited a player are remembered for the round.
const TRIED_MS: u64 = 600_000;
/// A party answers a request this often, and a player's favour this often.
const PARTY_COOLDOWN: u64 = 6_000;
const COMMAND_COOLDOWN: u64 = 4_000;
pub(super) const FULL: usize = 8;
/// Bots hunt the monsters within this range (decimetres) of their player.
const ANCHOR: f32 = 350.0;
/// A bot that left for supplies may rejoin within this time.
pub(super) const BACK_MS: u64 = 20 * 60_000;
/// Logouts of bots in a party with a player wait at most this long (a bot
/// may overrun its play budget by it); then one bot leaves per minute.
const HOLD_EXTRA_MS: u64 = 3_600_000;
const LEAVE_GAP_MS: u64 = 60_000;
/// Players that neither move nor attack for this long lose their party.
const AFK_MS: u64 = 10 * 60_000;
/// Farther than this (decimetres) from its player, a bot walks to it.
const FOLLOW: f32 = 250.0;
const MAX_ASKS: usize = 64;
/// Whether members of these nations may share a party in `zone`: as for
/// players, only where the zone rules allow it (Moradon).
pub(super) fn nations_ok(zone: u8, a: u8, b: u8) -> bool {
    a == b || crate::zone_rules::rule(zone).party_other_nation
}

/// A solo bot's invitation is not tied to a party yet (the party is formed
/// when the player accepts). A bot's cooldown key is `SOLO_KEY | id`, apart
/// from the numbers of real parties.
const SOLO: u32 = u32::MAX;
const SOLO_KEY: u32 = 0x8000_0000;
/// A party with room is preferred to a solo bot unless the bot is nearer by
/// more than this (decimetres).
const PARTY_PREFERENCE: f32 = 150.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// All chat: "add pls", "party pls" and their variants.
    Invite,
    /// Party chat: a rogue's Swift.
    Swift,
    /// Party chat: a mage's summon.
    Teleport,
    /// Party chat: a priest's HP, defence and resistance buffs.
    Buff,
}

/// What a chat line asks the bots for. Phrases are exact (ignoring case,
/// spacing and a trailing `?`, `!` or `.`), and each belongs to one channel:
/// the party favours are never triggered from all chat.
pub(crate) fn classify(channel: u8, text: &[u8]) -> Option<Kind> {
    let text = std::str::from_utf8(text).ok()?;
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    match (channel, text.trim_end_matches(['?', '!', '.']).trim_end()) {
        (
            1,
            "add" | "add pls" | "add plz" | "add please" | "add me" | "add party" | "add pt"
            | "pls add" | "plz add" | "pt" | "pt pls" | "pt plz" | "party" | "party pls"
            | "party plz" | "party please",
        ) => Some(Kind::Invite),
        (3, "sw pls") => Some(Kind::Swift),
        (3, "444" | "44" | "tp" | "tp pls" | "tptp") => Some(Kind::Teleport),
        (3, "buff ac" | "++ac" | "+++" | "buff pls") => Some(Kind::Buff),
        _ => None,
    }
}

/// The hub side: requests of players for the squad, and the players that are
/// in a bot party.
#[derive(Default)]
pub(crate) struct Link {
    asks: Vec<(u16, Kind)>,
    /// What players said in all chat that a bot may answer.
    heard: Vec<(u16, talk::Heard)>,
    /// Invited player -> (inviting hunter, its party, expiry ms).
    invites: HashMap<u16, (u16, u32, u64)>,
    answers: Vec<(u16, bool)>,
    /// Players that left a bot party (with the party) since the last tick.
    left: Vec<(u16, u32)>,
    /// Player -> bot party.
    members: HashMap<u16, u32>,
    /// Bot party -> (hunter, level) of its bots, refreshed every tick.
    mates: HashMap<u32, Vec<(u16, u8)>>,
    /// Bot party -> next member in the loot rotation.
    rotation: HashMap<u32, usize>,
    /// Heals, buffs and cures of players for the bots of their party.
    aids: Vec<Aid>,
    /// Bot -> the buffs (bits by slot) and restores it holds, refreshed every
    /// tick for the parties with players.
    aided: HashMap<u16, (u8, Vec<u32>)>,
}

impl Link {
    /// Queues a chat line the bots may react to (the chat itself is untouched).
    pub(crate) fn ask(&mut self, player: u16, channel: u8, text: &[u8]) {
        if let Some(kind) = classify(channel, text)
            && self.asks.len() < MAX_ASKS
        {
            self.asks.push((player, kind));
        }
        if channel == 1
            && let Some(what) = talk::heard(text)
            && self.heard.len() < MAX_ASKS
        {
            self.heard.push((player, what));
        }
    }
    pub(super) fn take_heard(&mut self) -> Vec<(u16, talk::Heard)> {
        std::mem::take(&mut self.heard)
    }
    pub(crate) fn invited(&self, id: u16) -> bool {
        self.invites
            .get(&id)
            .is_some_and(|&(_, _, until)| skills::now_ms() < until)
    }
    pub(crate) fn answer(&mut self, id: u16, accept: bool) {
        if self.answers.len() < MAX_ASKS {
            self.answers.push((id, accept));
        }
    }
    pub(crate) fn in_party(&self, id: u16) -> bool {
        self.members.contains_key(&id)
    }
    pub(crate) fn party_of(&self, id: u16) -> Option<u32> {
        self.members.get(&id).copied()
    }
    /// A player leaves (or disconnects, or changes zone): everything of it goes.
    pub(crate) fn leave(&mut self, id: u16) {
        self.invites.remove(&id);
        self.answers.retain(|a| a.0 != id);
        self.asks.retain(|a| a.0 != id);
        if let Some(party) = self.members.remove(&id) {
            self.left.push((id, party));
        }
    }
    pub(crate) fn forget(&mut self, id: u16) {
        self.leave(id);
    }
    pub(crate) fn humans_of(&self, party: u32) -> Vec<u16> {
        let mut ids: Vec<u16> = self
            .members
            .iter()
            .filter(|&(_, &p)| p == party)
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        ids
    }
    /// The players of the bot party `id` is in, `id` included.
    pub(crate) fn humans_with(&self, id: u16) -> Option<Vec<u16>> {
        self.party_of(id).map(|party| self.humans_of(party))
    }
    fn party_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.members.values().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
    /// The bot party with a player in it that a hunter belongs to.
    pub(crate) fn party_of_mate(&self, hunter: u16) -> Option<u32> {
        self.mates
            .iter()
            .find(|(party, mates)| {
                mates.iter().any(|m| m.0 == hunter) && self.members.values().any(|p| p == *party)
            })
            .map(|(&party, _)| party)
    }
    /// Whether a player's spell can do something for this bot now (the rules
    /// of `utility::apply_friendly`).
    pub(crate) fn can_aid(
        &self,
        bot: u16,
        spell: &skills::Spell,
        row: &[reko_assets::CellValue],
    ) -> Result<(), &'static str> {
        let held = self.aided.get(&bot);
        match support::gift(spell, row) {
            None => Err("This effect does nothing for a bot."),
            Some(support::Gift::Buff { slot, .. })
                if held.is_some_and(|h| h.0 & 1 << slot != 0) =>
            {
                Err("A buff of this category is already active.")
            }
            Some(support::Gift::Heal { ticks, .. })
                if ticks > 0 && held.is_some_and(|h| h.1.contains(&spell.id)) =>
            {
                Err("This recovery effect is already active.")
            }
            Some(_) => Ok(()),
        }
    }
    /// Queues a paid spell of a player for a bot of its party. `double`:
    /// Critical Point doubles the heal.
    pub(crate) fn aid(
        &mut self,
        bot: u16,
        caster: u16,
        spell: &skills::Spell,
        row: &[reko_assets::CellValue],
        double: bool,
    ) {
        let Some(mut gift) = support::gift(spell, row) else {
            return;
        };
        let held = self.aided.entry(bot).or_default();
        match &mut gift {
            support::Gift::Buff { slot, .. } => held.0 |= 1 << *slot,
            support::Gift::Heal { amount, ticks, .. } => {
                if double {
                    *amount = amount.saturating_mul(2);
                }
                if *ticks > 0 {
                    held.1.push(spell.id);
                }
            }
            _ => {}
        }
        self.aids.push(Aid { bot, caster, gift });
    }
    pub(crate) fn mates_of(&self, party: u32) -> Vec<(u16, u8)> {
        self.mates.get(&party).cloned().unwrap_or_default()
    }
    /// Next member (index into players then bots) in the loot rotation.
    pub(crate) fn rotation(&self, party: u32) -> usize {
        self.rotation.get(&party).copied().unwrap_or(0)
    }
    pub(crate) fn set_rotation(&mut self, party: u32, index: usize) {
        self.rotation.insert(party, index);
    }
    /// Members and the sum of their levels, for the experience share.
    pub(crate) fn size_of(&self, party: u32, players: &HashMap<u16, Player>) -> (u32, u32) {
        let mut members = 0;
        let mut levels = 0;
        for id in self.humans_of(party) {
            if let Some(p) = players.get(&id) {
                members += 1;
                levels += u32::from(p.s.progress.level);
            }
        }
        for &(_, level) in self.mates.get(&party).into_iter().flatten() {
            members += 1;
            levels += u32::from(level);
        }
        (members, levels)
    }
    /// The bots and bot parties with an unanswered invitation (a solo bot's
    /// invitation names no party).
    pub(super) fn pending_invites(&self, now: u64) -> (HashSet<u16>, HashSet<u32>) {
        let open = self.invites.values().filter(|i| i.2 > now);
        (
            open.clone().map(|i| i.0).collect(),
            open.map(|i| i.1).filter(|&p| p != SOLO).collect(),
        )
    }
    fn busy(&self) -> bool {
        !(self.asks.is_empty()
            && self.answers.is_empty()
            && self.left.is_empty()
            && self.aids.is_empty()
            && self.members.is_empty())
    }
    #[cfg(test)]
    pub(crate) fn invites_for_test(&self, player: u16) -> Option<u16> {
        self.invites.get(&player).map(|i| i.0)
    }
    #[cfg(test)]
    pub(crate) fn invited_party_for_test(&self, player: u16) -> Option<u32> {
        self.invites.get(&player).map(|i| i.1)
    }
    #[cfg(test)]
    pub(crate) fn bot_party_for_test(&mut self, player: u16, party: u32, mates: Vec<(u16, u8)>) {
        self.members.insert(player, party);
        self.mates.insert(party, mates);
    }
    #[cfg(test)]
    pub(crate) fn join_for_test(&mut self, player: u16, party: u32) {
        self.members.insert(player, party);
    }
}

/// A player's friendly spell on its way to a bot of its party.
struct Aid {
    bot: u16,
    caster: u16,
    gift: support::Gift,
}

/// One favour in progress: a bot casts one spell after another.
struct Task {
    bot: u16,
    player: u16,
    spells: VecDeque<u32>,
    at: u64,
    casting: bool,
    serial: u16,
    summon: bool,
    party: u32,
    /// Already paid (a party Wolf the bot cast for its bots): no mana, no cast.
    free: bool,
}

/// A slot a full party keeps free for a player: the bot of the player's class
/// stepped out for it and takes its old place back if the player does not join.
#[derive(Clone, Copy)]
pub(super) struct Room {
    player: u16,
    bot: u16,
    until: u64,
    /// The bot's place in the party's member list.
    index: usize,
}

/// The bot job (1 warrior, 2 rogue, 3 mage, 4 priest) of a player class.
fn job_of_class(class: u16) -> Option<u8> {
    match class % 100 {
        1 | 5 | 6 => Some(1),
        2 | 7 | 8 => Some(2),
        3 | 9 | 10 => Some(3),
        4 | 11 | 12 => Some(4),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Favours {
    /// Bot party -> the slot it keeps for a player (one per party).
    pub(super) rooms: HashMap<u32, Room>,
    tasks: Vec<Task>,
    player_cd: HashMap<u16, u64>,
    /// Favours have their own limit, so a favour never blocks an invitation.
    favour_cd: HashMap<u16, u64>,
    party_cd: HashMap<u32, u64>,
    /// Parties (and solo bots, `SOLO_KEY | id`) that already invited each
    /// player, with when the list is forgotten: repeated asks go round them.
    tried: HashMap<u16, (Vec<u32>, u64)>,
    next_health: u64,
    next_topup: u64,
    /// Players in each held party, refreshed every tick.
    counts: HashMap<u32, usize>,
    pub(super) fighters: HashSet<u32>,
    pub(super) targets: HashMap<u32, u16>,
    /// What each player's party window shows: (leader, bots) by party.
    shown: HashMap<u32, (u16, Vec<u16>)>,
    /// Last time each player moved or attacked: (zone, x, z, next attack, ms).
    activity: HashMap<u16, (u8, u16, u16, u64, u64)>,
    /// Last forced logout of a bot by party (one at a time).
    leaving: HashMap<u32, u64>,
}

#[derive(Clone, Copy)]
pub(super) enum Want {
    Swift,
    Summon,
    Hp,
    Ac,
    Resist,
    Wolf,
}

/// The best spell of a bot's class for a favour, by the skill points it needs.
pub(super) fn spell_for(catalog: &skills::Catalog, b: &Brain, want: Want) -> Option<skills::Spell> {
    let class = u32::from(class_for(b.nation, b.job, b.level));
    catalog
        .spells
        .values()
        .filter(|s| {
            s.id / 1000 == class
                // Natural bots open the 70+ quest skills by level alone (an
                // owner decision); skills fed by scroll items stay out.
                && (s.required_quest == 0 || b.natural() && s.use_item == 0)
                && s.required_points
                    <= if b.natural() && b.job == 4 {
                        // A natural priest has the buff skills its tree points opened.
                        u16::from(builds::buff_points(&b.points))
                    } else {
                        u16::from(b.level)
                    }
                && match want {
                    Want::Summon => s.types == [8, 0] && s.moral == 4,
                    _ => {
                        let category = catalog
                            .effects
                            .get(&(4, s.id))
                            .map_or(0, |row| crate::combat::integer(row, 1));
                        s.types == [4, 0]
                            && match want {
                                Want::Swift => s.moral == 2 && category == 6 && s.id % 1000 == 10,
                                Want::Wolf => s.moral == 6 && category == 4 && s.id % 1000 == 30,
                                Want::Hp => s.moral == 4 && category == 1,
                                Want::Ac => s.moral == 2 && category == 2,
                                _ => s.moral == 2 && category == 8,
                            }
                    }
                }
        })
        .max_by_key(|s| (s.required_points, s.id))
        .cloned()
}

fn alive(b: &Brain) -> bool {
    !matches!(b.state, State::Away | State::Dead { .. }) && b.hp > 0
}

/// The native party-member packet of a bot.
fn member_packet(b: &Brain) -> Vec<u8> {
    let mut p = vec![0x2f, 3];
    p.extend(b.id.to_le_bytes());
    p.push(1);
    string(&mut p, &b.name);
    p.extend(b.max_hp.to_le_bytes());
    p.extend(b.hp.to_le_bytes());
    p.push(b.level);
    p.extend(class_for(b.nation, b.job, b.level).to_le_bytes());
    p.extend(b.supplies.max_mana.to_le_bytes());
    p.extend(b.supplies.mana.to_le_bytes());
    p.push(b.nation);
    p
}

fn health_packet(b: &Brain) -> Vec<u8> {
    let mut p = vec![0x2f, 6];
    p.extend(b.id.to_le_bytes());
    for n in [b.max_hp, b.hp, b.supplies.max_mana, b.supplies.mana] {
        p.extend(n.to_le_bytes());
    }
    p
}

/// The same level rule as an invitation between players.
fn level_ok(a: u8, b: u8) -> bool {
    let (a, b) = (u32::from(a), u32::from(b));
    (b <= a * 3 / 2 && b >= a * 2 / 3) || a.abs_diff(b) <= 8
}

impl Favours {
    /// How long a player of a bot party has neither moved nor acted (0 when
    /// not followed yet).
    pub(super) fn idle_ms(&self, player: u16, now: u64) -> u64 {
        self.activity
            .get(&player)
            .map_or(0, |a| now.saturating_sub(a.4))
    }

    /// Forgets the favours asked of bots that were removed (a reset).
    pub(super) fn drop_bots(&mut self, bots: &[u16]) {
        self.tasks.retain(|t| !bots.contains(&t.bot));
        self.rooms.retain(|_, r| !bots.contains(&r.bot));
    }
}

/// How far a walking member must be from the mage to be summoned (metres).
const SUMMON_FROM_M: f32 = 100.0;

impl Squad {
    /// A natural party's mage standing at the party's spot summons the
    /// members still walking there (owner: one back from its supply trip, or
    /// the rest of a party the mage reached first), as a player's mage does:
    /// its summon skill and mana, the skill's packets, and the member appears
    /// next to it. A member is summoned at most once a minute.
    pub(super) fn party_summons(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        catalog: &skills::Catalog,
        now: u64,
    ) {
        let pids: Vec<u32> = self
            .parties
            .iter()
            .filter(|(id, p)| p.members.len() >= 2 && !self.held.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for pid in pids {
            let members: Vec<usize> = self.parties[&pid]
                .members
                .iter()
                .map(|&m| Self::slot(m))
                .collect();
            let at_spot = |b: &Brain| {
                let area = &config.areas[b.area];
                // (Beside a rare boss, which may stand well off the middle.)
                let reach = if b.raid_boss().is_some() {
                    super::raids::BOSS_REACH
                } else {
                    metres(area.radius)
                };
                (b.x - metres(area.x)).hypot(b.z - metres(area.z)) <= reach
            };
            for &m in &members {
                let walker = &self.brains[m];
                if !walker.natural()
                    || !alive(walker)
                    || walker.plan != Plan::Hunt
                    || !matches!(walker.state, State::Walk)
                    || at_spot(walker)
                    || now < walker.summon_cd
                {
                    continue;
                }
                let (zone, area, wx, wz) = (walker.zone, walker.area, walker.x, walker.z);
                let mage = members.iter().copied().find_map(|g| {
                    let b = &self.brains[g];
                    (g != m
                        && b.natural()
                        && b.job == 3
                        && alive(b)
                        && b.zone == zone
                        && b.area == area
                        && b.plan == Plan::Hunt
                        && !matches!(b.state, State::Walk)
                        && b.cast.is_none()
                        && !b.supplies.occupied()
                        && at_spot(b)
                        && (b.x - wx).hypot(b.z - wz) > metres(SUMMON_FROM_M))
                    .then(|| spell_for(catalog, b, Want::Summon))
                    .flatten()
                    .filter(|spell| spell.mana <= b.supplies.mana)
                    .map(|spell| (g, spell))
                });
                let Some((g, spell)) = mage else {
                    continue;
                };
                self.summon_member(config, hub, (g, m), &spell, now);
            }
        }
    }

    /// The mage `g` calls the party member `m` to its side.
    pub(super) fn summon_member(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        (g, m): (usize, usize),
        spell: &skills::Spell,
        now: u64,
    ) {
        let (caster, target) = (self.brains[g].id, self.brains[m].id);
        let mage = &mut self.brains[g];
        mage.supplies.mana -= spell.mana;
        mage.serial = mage.serial.wrapping_add(1).max(1);
        let serial = mage.serial;
        let (mx, mz) = (mage.x, mage.z);
        let start = skill_packet(1, spell.id, caster, target, 4, serial);
        hub.broadcast_visual(caster, Some(target), None, &start);
        let effect = skill_packet(3, spell.id, caster, target, 4, serial);
        hub.broadcast_visual(caster, Some(target), None, &effect);
        let b = &mut self.brains[m];
        b.interrupt(now);
        let offset = f32::from(u8::try_from(m % 5).unwrap_or(0)) * 6.0 - 12.0;
        b.put(config, mx + offset, mz + 10.0);
        b.seg_from = (b.x, b.z, f32::from(b.y));
        b.trip_member = false;
        b.summon_cd = now + 60_000;
        b.state = State::Idle { until: now + 1_000 };
        b.dirty = true;
        b.row_dirty = true;
        let position = b.pos();
        hub.place_hunter(target, position, true);
        self.counters.party_summons += 1;
    }

    /// Puts a level-60 mage at its spot and another member walking 300 m
    /// away, runs the party summons once; returns whether it was summoned and
    /// the member's distance to the mage after it (metres) (tests).
    #[cfg(test)]
    pub(crate) fn party_summon_for_test(
        &mut self,
        config: &Config,
        lobby: &crate::lobby::Lobby,
        mage: u16,
        walker: u16,
        now: u64,
    ) -> (bool, f32) {
        let area = config.areas[self.brains[Self::slot(mage)].area].clone();
        for (id, east, walking) in [(mage, 0.0, false), (walker, 300.0, true)] {
            let b = &mut self.brains[Self::slot(id)];
            b.area = config
                .areas
                .iter()
                .position(|a| a.name == area.name)
                .unwrap();
            b.zone = area.zone;
            b.plan = Plan::Hunt;
            b.hp = b.max_hp.max(10);
            b.put(config, metres(area.x + east), metres(area.z));
            if walking {
                b.set_path(&[(area.x, area.z)]);
                b.state = State::Walk;
            } else {
                b.job = 3;
                b.level = 60;
                b.supplies.mana = 5_000;
                b.state = State::Idle {
                    until: now + 60_000,
                };
            }
        }
        let before = self.counters.party_summons;
        let catalog = lobby.skills.as_ref().unwrap();
        self.party_summons(config, &mut lobby.social.lock().unwrap(), catalog, now);
        let (m, w) = (
            self.brains[Self::slot(mage)].at(),
            self.brains[Self::slot(walker)].at(),
        );
        (
            self.counters.party_summons > before,
            (m.0 - w.0).hypot(m.1 - w.1),
        )
    }

    /// Whether a bot party has a player in it, or is on the boss hunt (its
    /// bots then stay put).
    pub(super) fn held_party(&self, party: Option<u32>) -> bool {
        party.is_some_and(|p| self.held.contains(&p) || self.raids.holds(p) || self.war.holds(p))
    }

    /// Runs after each step with the lobby: answers the players' requests.
    pub(crate) fn human_tick(&mut self, config: &Config, lobby: &crate::lobby::Lobby, now: u64) {
        self.say_farewells(lobby);
        if let Some(catalog) = lobby.skills.as_ref() {
            self.party_summons(config, &mut lobby.social.lock().unwrap(), catalog, now);
        }
        let busy = lobby.social.lock().unwrap().bot_link.busy();
        if !busy
            && self.held.is_empty()
            && self.humans.tasks.is_empty()
            && self.humans.rooms.is_empty()
        {
            return;
        }
        // Lock order: db, then social.
        let db = (!self.humans.tasks.is_empty()).then(|| lobby.db.lock().unwrap());
        let mut hub = lobby.social.lock().unwrap();
        let hub = &mut *hub;
        let (asks, answers, left) = (
            std::mem::take(&mut hub.bot_link.asks),
            std::mem::take(&mut hub.bot_link.answers),
            std::mem::take(&mut hub.bot_link.left),
        );
        self.humans_left(hub, left);
        self.humans_aid(hub, now);
        for (player, accept) in answers {
            self.humans_answer(config, hub, player, accept, now);
        }
        self.humans_sync(hub, now);
        self.humans_rooms(hub, now);
        for (player, kind) in asks {
            match kind {
                Kind::Invite => self.humans_invite(hub, lobby, player, now),
                _ => self.humans_favour(hub, lobby, player, kind, now),
            }
        }
        self.humans_auto(config, hub, lobby, now);
        self.humans_tasks(config, hub, lobby, db.as_deref(), now);
        self.humans_rejoin(config, hub, now);
        if now >= self.humans.next_topup {
            self.humans.next_topup = now + 5_000;
            self.top_up_parties(config, now, true);
        }
        self.humans_window(hub);
        if now >= self.humans.next_health {
            self.humans.next_health = now + 2_000;
            self.humans_health(hub);
        }
        self.humans.player_cd.retain(|_, until| *until > now);
        self.humans.tried.retain(|_, (_, until)| *until > now);
        self.humans.favour_cd.retain(|_, until| *until > now);
        self.humans.party_cd.retain(|_, until| *until > now);
    }

    /// Gives the bots what the players of their party cast on them.
    fn humans_aid(&mut self, hub: &mut Hub, now: u64) {
        for aid in std::mem::take(&mut hub.bot_link.aids) {
            let b = &mut self.brains[Self::slot(aid.bot)];
            if alive(b) {
                b.receive(aid.gift, aid.caster, now, &mut self.counters);
                // The party window shows it at once.
                self.humans.next_health = 0;
            }
        }
    }

    fn humans_left(&mut self, hub: &mut Hub, left: Vec<(u16, u32)>) {
        for (player, party) in left {
            self.humans.tasks.retain(|t| t.player != player);
            if hub.players.contains_key(&player) {
                hub.send(player, vec![0x2f, 5]);
            }
            let mut p = vec![0x2f, 4];
            p.extend(player.to_le_bytes());
            let rest = hub.bot_link.humans_of(party);
            hub.send_many(&rest, &p);
        }
    }

    /// Joins an invited player when the party still has room.
    fn humans_answer(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        player: u16,
        accept: bool,
        now: u64,
    ) {
        let Some((inviter, pid, until)) = hub.bot_link.invites.remove(&player) else {
            return;
        };
        if !accept {
            return;
        }
        let mut pid = pid;
        let mut created = false;
        if pid == SOLO
            && now < until
            && let Some(slot) = inviter
                .checked_sub(HUNTER_FIRST)
                .map(usize::from)
                .filter(|&slot| slot < self.brains.len())
        {
            // A solo bot forms the party with the player it invited, if it
            // is still free and hunting.
            let b = &self.brains[slot];
            if b.party.is_none() && alive(b) && b.plan == Plan::Hunt {
                self.make_party(config, &[slot], now);
                pid = self.next_party - 1;
                created = true;
            } else if let Some(joined) = b.party {
                // It was seated in a bot party since the invitation (Moradon
                // forms them every few seconds): the player joins that one.
                pid = joined;
            }
        }
        let joined = (now < until && pid != SOLO)
            .then(|| {
                // The party that sent the invitation, through a living inviter
                // that is still in it.
                let slot = usize::from(inviter.checked_sub(HUNTER_FIRST)?);
                let inviter = self.brains.get(slot)?;
                if inviter.party != Some(pid) || !alive(inviter) {
                    return None;
                }
                let p = hub.players.get(&player)?;
                let zone = self.brains[slot].zone;
                let bots = self.parties.get(&pid)?.members.len();
                let humans = hub.bot_link.humans_of(pid).len();
                (p.s.skills.hp > 0
                    && p.s.entered
                    && !p.s.zone_loading
                    && p.s.position.zone == zone
                    && nations_ok(zone, p.s.character.nation(), self.brains[slot].nation)
                    && hub.party(player).is_none()
                    && !hub.bot_link.in_party(player)
                    && bots + humans < FULL
                    && level_ok(p.s.progress.level, self.brains[slot].level))
                .then_some(pid)
            })
            .flatten();
        let Some(pid) = joined else {
            tracing::info!(
                player,
                inviter,
                "bot party invitation accepted too late or refused"
            );
            // A party formed for this player that cannot take it ends at once.
            if created
                && hub.bot_link.humans_of(pid).is_empty()
                && let Some(p) = self.parties.get(&pid)
                && p.members.len() == 1
            {
                let slot = Self::slot(p.members[0]);
                self.leave_party(slot, now, false);
                self.brains[slot].back = None;
                self.parties.remove(&pid);
            }
            party::fail(hub, player, -1);
            return;
        };
        self.seat_player(hub, pid, player);
    }

    /// Puts a player into a bot party and shows it to its players.
    pub(super) fn seat_player(&mut self, hub: &mut Hub, pid: u32, player: u16) {
        let party = &self.parties[&pid];
        let mut order = party.members.clone();
        order.sort_by_key(|&m| m != party.leader);
        let others = hub.bot_link.humans_of(pid);
        hub.bot_link.members.insert(player, pid);
        for &bot in &order {
            hub.send(player, member_packet(&self.brains[Self::slot(bot)]));
        }
        for &other in &others {
            if let Some(p) = hub.players.get(&other) {
                let packet = party::member(&p.s);
                hub.send(player, packet);
            }
        }
        let mut everyone = others;
        everyone.push(player);
        if let Some(p) = hub.players.get(&player) {
            let packet = party::member(&p.s);
            hub.send_many(&everyone, &packet);
        }
    }

    /// Drops players that are gone, keeps the mirrors of the bots, and sets
    /// where each bot of a party with a player hunts.
    fn humans_sync(&mut self, hub: &mut Hub, now: u64) {
        let mut gone = Vec::new();
        hub.bot_link.aided.clear();
        for pid in hub.bot_link.party_ids() {
            let bots: Vec<u16> = self
                .parties
                .get(&pid)
                .map(|p| {
                    p.members
                        .iter()
                        .copied()
                        .filter(|&m| !matches!(self.brains[Self::slot(m)].state, State::Away))
                        .collect()
                })
                .unwrap_or_default();
            let zone = bots.first().map(|&m| self.brains[Self::slot(m)].zone);
            for human in hub.bot_link.humans_of(pid) {
                let here = hub.players.get(&human).is_some_and(|p| {
                    (zone == Some(p.s.position.zone)
                        && bots.iter().all(|&m| {
                            nations_ok(
                                p.s.position.zone,
                                p.s.character.nation(),
                                self.brains[Self::slot(m)].nation,
                            )
                        }))
                        || p.s.zone_loading
                        || !p.s.entered
                });
                if !here {
                    gone.push(human);
                }
            }
            let levels = bots
                .iter()
                .map(|&m| (m, self.brains[Self::slot(m)].level))
                .collect();
            hub.bot_link.mates.insert(pid, levels);
            for &m in &bots {
                let held = self.brains[Self::slot(m)].aided();
                hub.bot_link.aided.insert(m, held);
            }
        }
        // Players that stand still without fighting stop holding the bots.
        let mut seen = HashSet::new();
        for pid in hub.bot_link.party_ids() {
            for human in hub.bot_link.humans_of(pid) {
                let Some(p) = hub.players.get(&human) else {
                    continue;
                };
                let sig = (
                    p.s.position.zone,
                    p.s.position.x,
                    p.s.position.z,
                    p.s.last_action.max(p.s.next_attack),
                );
                seen.insert(human);
                let entry = self
                    .humans
                    .activity
                    .entry(human)
                    .or_insert((sig.0, sig.1, sig.2, sig.3, now));
                if (entry.0, entry.1, entry.2, entry.3) != sig {
                    *entry = (sig.0, sig.1, sig.2, sig.3, now);
                } else if now.saturating_sub(entry.4) >= AFK_MS {
                    let notice = chat::packet(
                        7,
                        p.s.character.nation(),
                        u16::MAX,
                        "",
                        b"You were removed from the bot party: inactive.",
                    );
                    hub.send(human, notice);
                    gone.push(human);
                }
            }
        }
        self.humans.activity.retain(|id, _| seen.contains(id));
        for human in gone {
            hub.bot_link.leave(human);
        }
        let left = std::mem::take(&mut hub.bot_link.left);
        self.humans_left(hub, left);
        let held: HashSet<u32> = hub.bot_link.party_ids().into_iter().collect();
        hub.bot_link.mates.retain(|p, _| held.contains(p));
        self.humans.counts = held
            .iter()
            .map(|&p| (p, hub.bot_link.humans_of(p).len()))
            .collect();
        self.held = held;
        self.humans.fighters.clear();
        self.humans.targets.clear();
        for &party in &self.held {
            for human in hub.bot_link.humans_of(party) {
                if let Some(p) = hub.players.get(&human)
                    && !matches!(p.s.character.class % 100, 4 | 11 | 12)
                {
                    self.humans.fighters.insert(party);
                    if p.s.skills.hp > 0
                        && !p.s.zone_loading
                        && let Some(target) = hub.watched_target(human)
                    {
                        self.humans.targets.entry(party).or_insert(target);
                    }
                }
            }
        }
        for b in &mut self.brains {
            b.anchor = None;
            if b.back.is_some_and(|(p, until)| {
                now >= until || !self.parties.contains_key(&p) || matches!(b.state, State::Away)
            }) {
                b.back = None;
            }
            if !b.party.is_some_and(|p| self.held.contains(&p)) {
                b.hold_since = None;
            }
        }
        for &pid in &self.held {
            let Some(party) = self.parties.get(&pid) else {
                continue;
            };
            let spot = hub
                .bot_link
                .humans_of(pid)
                .into_iter()
                .filter_map(|h| hub.players.get(&h))
                .find(|p| p.s.skills.hp > 0 && !p.s.zone_loading)
                .map(|p| {
                    (
                        p.s.position.zone,
                        f32::from(p.s.position.x),
                        f32::from(p.s.position.z),
                    )
                });
            let Some((zone, x, z)) = spot else {
                continue;
            };
            for &m in &party.members {
                let b = &mut self.brains[Self::slot(m)];
                // (In the war everyone fights where the enemy is.)
                if b.zone == zone && b.war.is_none() {
                    b.anchor = Some((x, z));
                }
            }
        }
        // A member that goes to town (supplies, a closed zone) leaves the
        // party and comes back: see `humans_rejoin`.
        let leaving: Vec<usize> = (0..self.brains.len())
            .filter(|&slot| {
                let b = &self.brains[slot];
                self.held.contains(&b.party.unwrap_or(u32::MAX)) && !b.fielding()
            })
            .collect();
        for slot in leaving {
            self.leave_party(slot, now, false);
        }
    }

    /// Players in a held party (none in a plain bot party).
    pub(super) fn humans_in(&self, party: u32) -> usize {
        // (A slot kept for a player counts as taken: no bot or merge fills it.)
        self.humans.counts.get(&party).copied().unwrap_or(0)
            + usize::from(self.humans.rooms.contains_key(&party))
    }

    /// Tops up the parties that have room: a free bot of the same zone,
    /// nation and kind (natural or seeded) that hunts at the party's spot
    /// joins, at most one per party and call, by chance. Parties with a
    /// player (`held_only`) are handled with the players' view in step; the
    /// rest with the ordinary party formation. Room counts bots and players.
    pub(super) fn top_up_parties(&mut self, config: &Config, now: u64, held_only: bool) {
        let s = &config.settings;
        let room = s.party_size[1].min(FULL);
        let ids: Vec<u32> = self.parties.keys().copied().collect();
        for pid in ids {
            if self.held.contains(&pid) != held_only || self.rng.range(0, 99) >= 35 {
                continue;
            }
            let party = &self.parties[&pid];
            if !party.members.contains(&party.leader) {
                continue;
            }
            let size = party.members.len() + self.humans_in(pid);
            let leader = &self.brains[Self::slot(party.leader)];
            if size >= room
                || !alive(leader)
                || (!held_only && (party.until <= now || self.claims.claimed(leader.area)))
            {
                continue;
            }
            let (zone, nation, natural, level, area) = (
                leader.zone,
                leader.nation,
                leader.natural(),
                leader.level,
                leader.area,
            );
            let at = (leader.x, leader.z);
            let spot = (!held_only).then_some(area);
            // A natural party takes a priest only within its priest cap.
            let no_priest = natural && self.priests_in_party(pid) >= life::priest_cap(size + 1);
            let recruit = (0..self.brains.len())
                .filter(|&slot| {
                    let b = &self.brains[slot];
                    b.party.is_none()
                        && b.back.is_none()
                        && b.party_cd <= now
                        && b.plan == Plan::Hunt
                        && alive(b)
                        && b.zone == zone
                        && nations_ok(zone, b.nation, nation)
                        && b.natural() == natural
                        && !(no_priest && b.job == 4)
                        && b.level.abs_diff(level) <= s.party_level_spread
                        && spot.map_or_else(
                            || (b.x - at.0).hypot(b.z - at.1) <= ANCHOR,
                            |area| b.area == area,
                        )
                })
                .min_by_key(|&slot| (self.brains[slot].level.abs_diff(level), slot));
            let Some(slot) = recruit else { continue };
            let (to_area, safe, until) = {
                let l = &self.brains[Self::slot(self.parties[&pid].leader)];
                (
                    l.area,
                    l.safe_here().map(<[u16]>::to_vec).unwrap_or_default(),
                    l.area_until,
                )
            };
            let id = self.brains[slot].id;
            self.parties.get_mut(&pid).expect("party").members.push(id);
            let b = &mut self.brains[slot];
            b.party = Some(pid);
            b.area = to_area;
            b.area_until = until;
            b.row_dirty = true;
            b.interrupt(now);
            if b.natural() {
                b.safe = safe;
                b.safe_area = to_area;
            }
            self.counters.parties_formed += 1;
        }
    }

    /// Bots that went for supplies return to the party of their player.
    fn humans_rejoin(&mut self, config: &Config, hub: &mut Hub, now: u64) {
        for slot in 0..self.brains.len() {
            let Some((pid, _)) = self.brains[slot].back else {
                continue;
            };
            let b = &self.brains[slot];
            let Some(party) = self.parties.get(&pid).filter(|_| self.held.contains(&pid)) else {
                continue;
            };
            let Some(leader) = party
                .members
                .contains(&party.leader)
                .then(|| Self::slot(party.leader))
            else {
                continue;
            };
            let humans = hub.bot_link.humans_of(pid).len();
            let human_zone = hub
                .bot_link
                .humans_of(pid)
                .into_iter()
                .filter_map(|h| hub.players.get(&h))
                .map(|p| p.s.position.zone)
                .next();
            if b.party.is_some()
                || b.plan != Plan::Hunt
                || !alive(b)
                || human_zone != Some(b.zone)
                || self.brains[leader].zone != b.zone
                || party.members.len() + humans + usize::from(self.humans.rooms.contains_key(&pid))
                    >= FULL
                || !nations_ok(b.zone, b.nation, self.brains[leader].nation)
            {
                continue;
            }
            let (area, safe, until) = (
                self.brains[leader].area,
                self.brains[leader]
                    .safe_here()
                    .map(<[u16]>::to_vec)
                    .unwrap_or_default(),
                self.brains[leader].area_until,
            );
            let id = self.brains[slot].id;
            self.parties.get_mut(&pid).unwrap().members.push(id);
            let b = &mut self.brains[slot];
            b.party = Some(pid);
            b.back = None;
            b.area = area;
            b.area_until = until;
            b.row_dirty = true;
            b.interrupt(now);
            if b.natural() {
                b.safe = safe;
                b.safe_area = area;
            }
            let _ = config;
        }
    }

    /// Ends the slots kept for players: released once the player joined (or
    /// the bot cannot rejoin anyway), else the bot takes its old place back
    /// when the player declined, left, died, changed zone, joined another
    /// party or did not answer in time.
    fn humans_rooms(&mut self, hub: &mut Hub, now: u64) {
        let pids: Vec<u32> = self.humans.rooms.keys().copied().collect();
        for pid in pids {
            let room = self.humans.rooms[&pid];
            let slot = Self::slot(room.bot);
            let b = &self.brains[slot];
            let joined = hub.bot_link.party_of(room.player) == Some(pid);
            let lost = !self.parties.contains_key(&pid)
                || !alive(b)
                || b.plan != Plan::Hunt
                || b.party.is_some();
            let waiting = hub
                .bot_link
                .invites
                .get(&room.player)
                .is_some_and(|i| i.1 == pid);
            let player_ok = hub.players.get(&room.player).is_some_and(|p| {
                p.s.skills.hp > 0 && p.s.entered && !p.s.zone_loading && p.s.position.zone == b.zone
            }) && hub.party(room.player).is_none()
                && hub.bot_link.party_of(room.player).is_none();
            if !(joined || lost) && now < room.until && waiting && player_ok {
                // Waits near its party and does not move to another spot.
                let b = &mut self.brains[slot];
                b.area_until = b.area_until.max(room.until);
                continue;
            }
            self.humans.rooms.remove(&pid);
            let b = &mut self.brains[slot];
            b.room_until = 0;
            b.party_cd = b.party_cd.min(now);
            if joined || lost {
                continue;
            }
            // Declined or unanswered: this party does not make room again for
            // a while, and the player is not sent back to it.
            self.humans
                .party_cd
                .insert(pid, now + MAKE_ROOM_MS.max(PARTY_COOLDOWN));
            if let Some(t) = self.humans.tried.get_mut(&room.player)
                && !t.0.contains(&pid)
            {
                t.0.push(pid);
            }
            if waiting {
                hub.bot_link.invites.remove(&room.player);
            }
            self.rejoin_old_party(pid, slot, room.index, hub, now);
        }
    }

    /// A bot that stepped out takes its old place back if the party still
    /// exists with room; otherwise it carries on solo.
    fn rejoin_old_party(&mut self, pid: u32, slot: usize, index: usize, hub: &Hub, now: u64) {
        let Some(party) = self.parties.get(&pid) else {
            return;
        };
        let Some(leader) = party
            .members
            .contains(&party.leader)
            .then(|| Self::slot(party.leader))
        else {
            return;
        };
        let b = &self.brains[slot];
        if party.members.len() + hub.bot_link.humans_of(pid).len() >= FULL
            || self.brains[leader].zone != b.zone
            || !nations_ok(b.zone, b.nation, self.brains[leader].nation)
        {
            return;
        }
        let (area, safe, until) = (
            self.brains[leader].area,
            self.brains[leader]
                .safe_here()
                .map(<[u16]>::to_vec)
                .unwrap_or_default(),
            self.brains[leader].area_until,
        );
        let id = b.id;
        let members = &mut self.parties.get_mut(&pid).expect("party").members;
        members.insert(index.min(members.len()), id);
        let b = &mut self.brains[slot];
        b.party = Some(pid);
        b.back = None;
        b.area = area;
        b.area_until = until;
        b.row_dirty = true;
        b.interrupt(now);
        if b.natural() {
            b.safe = safe;
            b.safe_area = area;
        }
    }

    /// The bot a full party can send out for a player of this class: alive,
    /// in the player's zone, not the leader, the lowest level first. None
    /// while the party already keeps a slot for someone.
    fn room_bot(&self, pid: u32, job: u8, zone: u8, now: u64) -> Option<u16> {
        let party = self.parties.get(&pid)?;
        if self.humans.rooms.contains_key(&pid) {
            return None;
        }
        party
            .members
            .iter()
            .copied()
            .filter(|&m| {
                let b = &self.brains[Self::slot(m)];
                m != party.leader
                    && b.party == Some(pid)
                    && b.job == job
                    && alive(b)
                    && b.zone == zone
                    && b.plan == Plan::Hunt
                    && !b.trip_member
                    && b.room_until <= now
            })
            .min_by_key(|&m| (self.brains[Self::slot(m)].level, m))
    }

    /// Keeps the party window of the players in step with the bots: leavers,
    /// newcomers and a new leader (the window is rebuilt, as a real party
    /// does when it changes its leader).
    fn humans_window(&mut self, hub: &mut Hub) {
        self.humans.shown.retain(|p, _| self.held.contains(p));
        for &pid in &self.held {
            let Some(party) = self.parties.get(&pid) else {
                continue;
            };
            let bots: Vec<u16> = party
                .members
                .iter()
                .copied()
                .filter(|&m| !matches!(self.brains[Self::slot(m)].state, State::Away))
                .collect();
            let humans = hub.bot_link.humans_of(pid);
            let leader = party.leader;
            let shown = self
                .humans
                .shown
                .entry(pid)
                .or_insert_with(|| (leader, bots.clone()));
            if shown.0 != leader && bots.contains(&leader) {
                hub.send_many(&humans, &[0x2f, 5]);
                let mut order = bots.clone();
                order.sort_by_key(|&m| m != leader);
                for &bot in &order {
                    hub.send_many(&humans, &member_packet(&self.brains[Self::slot(bot)]));
                }
                for &h in &humans {
                    if let Some(p) = hub.players.get(&h) {
                        let packet = party::member(&p.s);
                        hub.send_many(&humans, &packet);
                    }
                }
            } else {
                for &gone in shown.1.iter().filter(|b| !bots.contains(b)) {
                    let mut p = vec![0x2f, 4];
                    p.extend(gone.to_le_bytes());
                    hub.send_many(&humans, &p);
                }
                for &bot in bots.iter().filter(|b| !shown.1.contains(b)) {
                    hub.send_many(&humans, &member_packet(&self.brains[Self::slot(bot)]));
                }
            }
            *shown = (leader, bots);
        }
    }

    /// Whether a bot's logout waits because a player is in its party.
    pub(super) fn holds_logout(&mut self, slot: usize, now: u64) -> bool {
        // Nobody walks out of the war.
        if self.brains[slot].war.is_some() {
            return true;
        }
        let Some(pid) = self.brains[slot].party.filter(|p| self.held.contains(p)) else {
            return false;
        };
        let since = *self.brains[slot].hold_since.get_or_insert(now);
        if now.saturating_sub(since) < HOLD_EXTRA_MS {
            return true;
        }
        // Past the cap the bots leave one at a time.
        if self
            .humans
            .leaving
            .get(&pid)
            .is_some_and(|&t| now < t + LEAVE_GAP_MS)
        {
            return true;
        }
        self.humans.leaving.insert(pid, now);
        false
    }

    fn humans_health(&mut self, hub: &mut Hub) {
        for &pid in &self.held {
            let humans = hub.bot_link.humans_of(pid);
            if let Some(party) = self.parties.get(&pid) {
                for &m in &party.members {
                    hub.send_many(&humans, &health_packet(&self.brains[Self::slot(m)]));
                }
            }
            for &h in &humans {
                if let Some(p) = hub.players.get(&h) {
                    let packet = party::health(&p.s);
                    let rest: Vec<u16> = humans.iter().copied().filter(|&o| o != h).collect();
                    hub.send_many(&rest, &packet);
                }
            }
        }
    }

    pub(super) fn say_all(&self, lobby: &crate::lobby::Lobby, bot: u16, text: &str) {
        let position = self.brains[Self::slot(bot)].pos();
        self.say_from(lobby, bot, position, text);
    }

    /// All chat of a bot as heard around `position`.
    pub(super) fn say_from(
        &self,
        lobby: &crate::lobby::Lobby,
        bot: u16,
        position: Position,
        text: &str,
    ) {
        let b = &self.brains[Self::slot(bot)];
        let _ = lobby.chat.send(chat::Message {
            channel: 1,
            position,
            packet: chat::packet(1, b.nation, b.id, &b.name, text.as_bytes()),
        });
    }

    fn say_party(&self, hub: &mut Hub, party: u32, bot: u16, text: &str) {
        let b = &self.brains[Self::slot(bot)];
        let packet = chat::packet(3, b.nation, b.id, &b.name, text.as_bytes());
        let humans = hub.bot_link.humans_of(party);
        hub.send_many(&humans, &packet);
    }

    /// "add pls": the nearest bot party with room invites the player. With no
    /// such party about as near, a solo bot nearby invites instead and forms
    /// a party with the player when it is accepted. When only full parties
    /// are near, one of their bots says so.
    fn humans_invite(&mut self, hub: &mut Hub, lobby: &crate::lobby::Lobby, player: u16, now: u64) {
        let Some(p) = hub.players.get(&player) else {
            return;
        };
        let s = &p.s;
        if !s.entered
            || s.zone_loading
            || s.skills.hp == 0
            || hub.party(player).is_some()
            || hub.bot_link.in_party(player)
            || hub.bot_link.invited(player)
            || hub.party_invites.contains_key(&player)
            || self.humans.player_cd.get(&player).is_some_and(|&t| t > now)
        {
            return;
        }
        let (zone, nation, level) = (s.position.zone, s.character.nation(), s.progress.level);
        let job = job_of_class(s.character.class);
        let at = (f32::from(s.position.x), f32::from(s.position.z));
        let range = f32::from(HEAR_M) * 10.0;
        // Rooms of the Border Defence War share one map.
        let room = s.event_room;
        let here = |b: &Brain| b.zone == zone && b.war_room().is_none_or(|r| r == room);
        // (distance, party, the near bot) of every party with room, and the
        // nearest full one.
        let mut open: Vec<(f32, u32, u16)> = Vec::new();
        let mut fulls: Vec<(f32, u32, u16)> = Vec::new();
        for (&pid, party) in &self.parties {
            if self.humans.party_cd.get(&pid).is_some_and(|&t| t > now) {
                continue;
            }
            let size = party.members.len()
                + hub.bot_link.humans_of(pid).len()
                + usize::from(self.humans.rooms.contains_key(&pid));
            let near = party
                .members
                .iter()
                .filter_map(|&m| {
                    let b = &self.brains[Self::slot(m)];
                    let d = (b.x - at.0).hypot(b.z - at.1);
                    (alive(b)
                        && here(b)
                        && nations_ok(zone, b.nation, nation)
                        && d <= range
                        && level_ok(level, b.level))
                    .then_some((d, m))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((d, bot)) = near else { continue };
            if size < FULL {
                open.push((d, pid, bot));
            } else {
                fulls.push((d, pid, bot));
            }
        }
        fulls.sort_by(|a, b| a.0.total_cmp(&b.0));
        let full = fulls.first().copied();
        // Hunting bots that hear the player: when none of them is within the
        // party level rule, the nearest says why nobody invites.
        let mut matched = false;
        let mut gap: Option<(f32, u16, u8)> = None;
        for b in &self.brains {
            let d = (b.x - at.0).hypot(b.z - at.1);
            if !(alive(b)
                && b.fielding()
                && here(b)
                && nations_ok(zone, b.nation, nation)
                && d <= range)
            {
                continue;
            }
            if level_ok(level, b.level) {
                matched = true;
            } else if gap.is_none_or(|(best, ..)| d < best) {
                gap = Some((d, b.id, b.level));
            }
        }
        let gap = gap.filter(|_| !matched);
        // Free hunters that could lead a new party.
        let solo = (0..self.brains.len()).filter_map(|slot| {
            let b = &self.brains[slot];
            let d = (b.x - at.0).hypot(b.z - at.1);
            (b.party.is_none()
                && b.room_until <= now
                && b.plan == Plan::Hunt
                && alive(b)
                && b.zone == zone
                && nations_ok(zone, b.nation, nation)
                && d <= range
                && level_ok(level, b.level)
                && !self
                    .humans
                    .party_cd
                    .get(&(SOLO_KEY | u32::from(b.id)))
                    .is_some_and(|&t| t > now))
            .then_some((d, b.id))
        });
        self.humans.player_cd.insert(player, now + PLAYER_COOLDOWN);
        // Nearest first, a party ahead of a solo bot unless that bot is more
        // than `PARTY_PREFERENCE` nearer. Each ask goes to the next one the
        // player has not had an invitation from; after the last, round again.
        let mut choices: Vec<(f32, u32, u16)> = open
            .into_iter()
            .chain(solo.map(|(d, bot)| (d + PARTY_PREFERENCE, SOLO, bot)))
            .collect();
        choices.sort_by(|a, b| a.0.total_cmp(&b.0));
        let key = |&(_, pid, bot): &(f32, u32, u16)| {
            if pid == SOLO {
                SOLO_KEY | u32::from(bot)
            } else {
                pid
            }
        };
        let tried = &mut self
            .humans
            .tried
            .entry(player)
            .or_insert_with(|| (Vec::new(), 0));
        tried.1 = now + TRIED_MS;
        let pick = match choices.iter().find(|c| !tried.0.contains(&key(c))) {
            Some(c) => Some(*c),
            None if !choices.is_empty() => {
                tried.0.clear();
                choices.first().copied()
            }
            None => None,
        };
        if let Some(c) = pick {
            tried.0.push(key(&c));
        }
        if let Some((_, pid, bot)) = pick {
            let (cooldown, inviter) = if pid == SOLO {
                (SOLO_KEY | u32::from(bot), bot)
            } else {
                let party = &self.parties[&pid];
                let leader = if party.members.contains(&party.leader)
                    && alive(&self.brains[Self::slot(party.leader)])
                {
                    party.leader
                } else {
                    party.members[0]
                };
                (pid, leader)
            };
            self.humans.party_cd.insert(cooldown, now + PARTY_COOLDOWN);
            let name = self.brains[Self::slot(inviter)].name.clone();
            let mut packet = vec![0x2f, 2];
            packet.extend(inviter.to_le_bytes());
            string(&mut packet, &name);
            hub.bot_link.invites.insert(
                player,
                (inviter, pid, now.max(skills::now_ms()) + INVITE_MS),
            );
            hub.send(player, packet);
        } else if let Some((_, pid, bot)) = full {
            // A real player comes first: the bot of its class steps out for
            // a while and the party invites the player into the slot.
            let room = job.and_then(|job| {
                fulls
                    .iter()
                    .find_map(|&(_, p, _)| self.room_bot(p, job, zone, now).map(|out| (p, out)))
            });
            if let Some((rpid, out)) = room {
                self.humans.party_cd.insert(rpid, now + PARTY_COOLDOWN);
                self.make_room(hub, lobby, player, rpid, out, now);
            } else {
                self.humans.party_cd.insert(pid, now + PARTY_COOLDOWN);
                self.say_all(lobby, bot, "party full");
            }
        } else if let Some((_, bot, bot_level)) = gap
            && !self
                .humans
                .party_cd
                .get(&(SOLO_KEY | u32::from(bot)))
                .is_some_and(|&t| t > now)
        {
            self.humans
                .party_cd
                .insert(SOLO_KEY | u32::from(bot), now + PARTY_COOLDOWN);
            let text = if level < bot_level {
                "level too low"
            } else {
                "level too high"
            };
            self.say_all(lobby, bot, text);
        }
    }

    /// `out` steps out of the full party `pid` for `MAKE_ROOM_MS` and the
    /// party invites the player into the free slot.
    fn make_room(
        &mut self,
        hub: &mut Hub,
        lobby: &crate::lobby::Lobby,
        player: u16,
        pid: u32,
        out: u16,
        now: u64,
    ) {
        let until = now.max(skills::now_ms()) + MAKE_ROOM_MS;
        let slot = Self::slot(out);
        let index = self.parties[&pid]
            .members
            .iter()
            .position(|&m| m == out)
            .unwrap_or(0);
        self.say_all(lobby, out, "making room for you");
        self.leave_party(slot, now, false);
        let b = &mut self.brains[slot];
        b.back = None;
        b.room_until = until;
        b.party_cd = until;
        self.humans.rooms.insert(
            pid,
            Room {
                player,
                bot: out,
                until,
                index,
            },
        );
        let party = &self.parties[&pid];
        let inviter = if party.members.contains(&party.leader)
            && alive(&self.brains[Self::slot(party.leader)])
        {
            party.leader
        } else {
            party.members[0]
        };
        let name = self.brains[Self::slot(inviter)].name.clone();
        let mut packet = vec![0x2f, 2];
        packet.extend(inviter.to_le_bytes());
        string(&mut packet, &name);
        hub.bot_link.invites.insert(player, (inviter, pid, until));
        hub.send(player, packet);
    }

    /// Party-chat favours: Swift, a summon, or the three priest buffs.
    fn humans_favour(
        &mut self,
        hub: &mut Hub,
        lobby: &crate::lobby::Lobby,
        player: u16,
        kind: Kind,
        now: u64,
    ) {
        let Some(pid) = hub.bot_link.party_of(player) else {
            return;
        };
        let (Some(catalog), Some(party)) = (lobby.skills.as_ref(), self.parties.get(&pid)) else {
            return;
        };
        if self.humans.favour_cd.get(&player).is_some_and(|&t| t > now) {
            return;
        }
        let slots: Vec<usize> = party
            .members
            .iter()
            .map(|&m| Self::slot(m))
            .filter(|&s| {
                alive(&self.brains[s])
                    && !self.humans.tasks.iter().any(|t| t.bot == self.brains[s].id)
            })
            .collect();
        let job = match kind {
            Kind::Swift => 2,
            Kind::Teleport => 3,
            _ => 4,
        };
        let classmates: Vec<usize> = slots
            .into_iter()
            .filter(|&s| self.brains[s].job == job)
            .collect();
        if classmates.is_empty() {
            return;
        }
        // (bot, spells in the order they are cast)
        let mut able: Vec<(usize, Vec<skills::Spell>)> = Vec::new();
        for &s in &classmates {
            let b = &self.brains[s];
            let wanted: &[Want] = match kind {
                Kind::Swift => &[Want::Swift],
                Kind::Teleport => &[Want::Summon],
                _ => &[Want::Hp, Want::Ac, Want::Resist],
            };
            let mut mana = b.supplies.mana;
            let mut list = Vec::new();
            for &want in wanted {
                if let Some(spell) = spell_for(catalog, b, want)
                    && spell.mana <= mana
                {
                    mana -= spell.mana;
                    list.push(spell);
                }
            }
            if !list.is_empty() {
                able.push((s, list));
            }
        }
        self.humans.favour_cd.insert(player, now + COMMAND_COOLDOWN);
        if able.is_empty() {
            if kind == Kind::Teleport {
                let pick = classmates[self.rng.range(0, classmates.len() as u64 - 1) as usize];
                self.say_party(hub, pid, self.brains[pick].id, "no tp skill");
            }
            return;
        }
        // One bot answers: a random one, but the priest with the most skill
        // points (the highest level) for the buffs.
        let pick = if kind == Kind::Buff {
            let top = able
                .iter()
                .map(|a| self.brains[a.0].level)
                .max()
                .unwrap_or(0);
            able.retain(|a| self.brains[a.0].level == top);
            self.rng.range(0, able.len() as u64 - 1) as usize
        } else {
            self.rng.range(0, able.len() as u64 - 1) as usize
        };
        let (slot, spells) = able.swap_remove(pick);
        let bot = self.brains[slot].id;
        let Some(p) = hub.players.get(&player) else {
            return;
        };
        let b = &self.brains[slot];
        if p.s.skills.hp == 0 {
            self.say_party(hub, pid, bot, "you are dead");
            return;
        }
        let distance = (b.x - f32::from(p.s.position.x)).hypot(b.z - f32::from(p.s.position.z));
        if p.s.position.zone != b.zone
            || kind != Kind::Teleport && distance > metres(f32::from(spells[0].range))
        {
            self.say_party(hub, pid, bot, "too far");
            return;
        }
        self.brains[slot].serial = self.brains[slot].serial.wrapping_add(1).max(1);
        self.humans.tasks.push(Task {
            bot,
            player,
            spells: spells.iter().map(|s| s.id).collect(),
            at: now,
            casting: false,
            serial: self.brains[slot].serial,
            summon: kind == Kind::Teleport,
            party: pid,
            free: false,
        });
    }

    /// Natural priests of a party with players look after them like members:
    /// a hurt player is healed below the priest's own threshold with the
    /// smallest sufficient opened heal, and the HP, armour and resist buffs
    /// its buff tree opened are kept up. Each cast is a task, so it goes
    /// through the same path as a favour (range and death checks, mana,
    /// saved in a transaction, hub copy and refresh).
    fn humans_auto(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        lobby: &crate::lobby::Lobby,
        now: u64,
    ) {
        let Some(catalog) = lobby.skills.as_ref() else {
            return;
        };
        let wall = skills::now_ms();
        let held: Vec<u32> = self.held.iter().copied().collect();
        for pid in held {
            let humans = hub.bot_link.humans_of(pid);
            let Some(party) = self.parties.get(&pid) else {
                continue;
            };
            let slots: Vec<usize> = party.members.iter().map(|&m| Self::slot(m)).collect();
            for slot in slots {
                let b = &self.brains[slot];
                if !b.natural()
                    || !matches!(b.job, 2 | 4)
                    || !alive(b)
                    || b.heal.is_some()
                    || b.cast.is_some()
                    || b.supplies.occupied()
                    || now < b.next_heal
                    || self.humans.tasks.iter().any(|t| t.bot == b.id)
                {
                    continue;
                }
                let (bot, bx, bz, zone, seed) = (b.id, b.x, b.z, b.zone, b.seed);
                if b.job == 2 {
                    self.rogue_wolf(slot, hub, catalog, pid, &humans, now, wall);
                    continue;
                }
                let below = builds::heal_threshold(seed, &mut self.brains[slot].rng);
                // The players it may look after: alive, loaded, in reach, and
                // with no cast already on the way to them.
                let near: Vec<u16> = humans
                    .iter()
                    .copied()
                    .filter(|&h| !self.humans.tasks.iter().any(|t| t.player == h))
                    .filter(|&h| {
                        hub.players.get(&h).is_some_and(|p| {
                            p.s.skills.hp > 0
                                && !p.s.zone_loading
                                && p.s.position.zone == zone
                                && (bx - f32::from(p.s.position.x))
                                    .hypot(bz - f32::from(p.s.position.z))
                                    <= metres(config.settings.heal_range_m)
                        })
                    })
                    .collect();
                // The most hurt one below the threshold.
                let hurt = near
                    .iter()
                    .filter_map(|&h| {
                        let s = &hub.players[&h].s.skills;
                        let pct = u32::from(s.hp) * 100 / u32::from(s.max_hp.max(1));
                        (pct < below).then_some((pct, h, s.hp, s.max_hp))
                    })
                    .min();
                let b = &self.brains[slot];
                let mut task = None;
                if let Some((_, player, hp, max)) = hurt
                    && let Some(i) =
                        builds::choose_heal(&b.heals, now, b.supplies.mana, u32::from(hp), max)
                {
                    task = Some((player, b.heals[i].id, Some(i)));
                }
                if task.is_none() {
                    // Keep the buffs up (refreshed when about to expire); the
                    // mana of the biggest heal stays in reserve.
                    let reserve = b.heals.iter().map(|h| h.info.mana).max().unwrap_or(0);
                    'buffs: for want in [Want::Hp, Want::Ac, Want::Resist] {
                        let category = match want {
                            Want::Hp => 1u8,
                            Want::Ac => 2,
                            _ => 8,
                        };
                        let Some(spell) = spell_for(catalog, b, want) else {
                            continue;
                        };
                        if spell.mana.saturating_add(reserve) > b.supplies.mana {
                            continue;
                        }
                        for &h in &near {
                            let p = &hub.players[&h];
                            let held =
                                p.s.skills
                                    .buffs
                                    .get(&category)
                                    // The game refuses a buff while its category is active, so
                                    // a refresh waits for expiry.
                                    .is_some_and(|buff| buff.until > wall);
                            let in_range = (bx - f32::from(p.s.position.x))
                                .hypot(bz - f32::from(p.s.position.z))
                                <= metres(f32::from(spell.range.max(1)));
                            if !held && in_range {
                                task = Some((h, spell.id, None));
                                break 'buffs;
                            }
                        }
                    }
                }
                let Some((player, id, heal)) = task else {
                    continue;
                };
                let Some(spell) = catalog.spells.get(&id) else {
                    continue;
                };
                let b = &mut self.brains[slot];
                b.serial = b.serial.wrapping_add(1).max(1);
                b.next_heal = now + spell.cast_ms + 300;
                if let Some(i) = heal {
                    b.heals[i].ready_at = now + spell.cooldown_ms.max(spell.cast_ms);
                }
                let serial = b.serial;
                self.humans.tasks.push(Task {
                    bot,
                    player,
                    spells: VecDeque::from([id]),
                    at: now,
                    casting: false,
                    serial,
                    summon: false,
                    party: pid,
                    free: false,
                });
            }
        }
    }

    /// A natural rogue keeps its party Wolf up for the players of its party,
    /// like a real party cast: every living, loaded player of the party in
    /// the zone and in the spell's radius gets it, the rogue pays once. When
    /// its own cast for the bots of the party just finished, the players get
    /// that cast for free; otherwise it casts one for them.
    #[allow(clippy::too_many_arguments)]
    fn rogue_wolf(
        &mut self,
        slot: usize,
        hub: &Hub,
        catalog: &skills::Catalog,
        pid: u32,
        humans: &[u16],
        now: u64,
        wall: u64,
    ) {
        let b = &self.brains[slot];
        let (bot, bx, bz, zone) = (b.id, b.x, b.z, b.zone);
        // Only a fresh cast counts (the rogue may have had no player to serve).
        let paid = b
            .wolf_paid
            .filter(|&(_, at)| now < at + 10_000)
            .map(|(id, _)| id);
        let spell = match paid.and_then(|id| catalog.spells.get(&id)) {
            Some(spell) => Some(spell.clone()),
            None => spell_for(catalog, b, Want::Wolf),
        };
        let Some(spell) = spell else {
            self.brains[slot].wolf_paid = None;
            return;
        };
        let radius = catalog
            .effects
            .get(&(4, spell.id))
            .map_or(0, |row| crate::combat::integer(row, 2).max(0));
        let wanting: Vec<u16> = humans
            .iter()
            .copied()
            .filter(|&h| !self.humans.tasks.iter().any(|t| t.player == h))
            .filter(|&h| {
                hub.players.get(&h).is_some_and(|p| {
                    p.s.skills.hp > 0
                        && !p.s.zone_loading
                        && p.s.position.zone == zone
                        && (bx - f32::from(p.s.position.x)).hypot(bz - f32::from(p.s.position.z))
                            <= metres(radius as f32)
                        && !p
                            .s
                            .skills
                            .buffs
                            .get(&4)
                            .is_some_and(|buff| buff.until > wall)
                })
            })
            .collect();
        let b = &mut self.brains[slot];
        b.wolf_paid = None;
        let free = paid.is_some();
        if !free && b.wolf_active(now) {
            return;
        }
        let Some(&player) = wanting.first() else {
            return;
        };
        if !free && spell.mana > b.supplies.mana {
            return;
        }
        b.serial = b.serial.wrapping_add(1).max(1);
        b.next_heal = now + spell.cast_ms + 300;
        let serial = b.serial;
        self.humans.tasks.push(Task {
            bot,
            player,
            spells: VecDeque::from([spell.id]),
            // (The database is locked from the next tick on, see `human_tick`.)
            at: now + 200,
            casting: free,
            serial,
            summon: false,
            party: pid,
            free,
        });
    }

    /// A party Wolf reaches every living, loaded player of the caster's party in
    /// the zone and the spell's radius that does not hold it already; each is
    /// saved like a single buff. The caster paid once, for the whole cast.
    fn give_wolf(
        &self,
        hub: &mut Hub,
        db: Option<&rusqlite::Connection>,
        lobby: &crate::lobby::Lobby,
        spell: &skills::Spell,
        task: &Task,
    ) -> bool {
        let Some(db) = db else {
            return false;
        };
        let Some(catalog) = lobby.skills.as_ref() else {
            return false;
        };
        let radius = catalog
            .effects
            .get(&(4, spell.id))
            .map_or(0, |row| crate::combat::integer(row, 2).max(0)) as f32;
        let b = &self.brains[Self::slot(task.bot)];
        let (bx, bz, zone) = (b.x, b.z, b.zone);
        let wall = skills::now_ms();
        let targets: Vec<u16> = hub
            .bot_link
            .humans_of(task.party)
            .into_iter()
            .filter(|h| {
                hub.players.get(h).is_some_and(|p| {
                    p.s.skills.hp > 0
                        && !p.s.zone_loading
                        && p.s.position.zone == zone
                        && (bx - f32::from(p.s.position.x)).hypot(bz - f32::from(p.s.position.z))
                            <= metres(radius)
                        && !p
                            .s
                            .skills
                            .buffs
                            .get(&4)
                            .is_some_and(|buff| buff.until > wall)
                })
            })
            .collect();
        let mut any = false;
        for target in targets {
            any |= give(hub, db, lobby, spell, task.bot, target).is_ok();
        }
        any
    }

    /// Casts the favours: start (mana, cast packet), then finish after the
    /// spell's cast time with the effect on the player.
    fn humans_tasks(
        &mut self,
        config: &Config,
        hub: &mut Hub,
        lobby: &crate::lobby::Lobby,
        db: Option<&rusqlite::Connection>,
        now: u64,
    ) {
        let Some(catalog) = lobby.skills.as_ref() else {
            self.humans.tasks.clear();
            return;
        };
        let tasks = std::mem::take(&mut self.humans.tasks);
        for mut task in tasks {
            if now < task.at {
                self.humans.tasks.push(task);
                continue;
            }
            let slot = Self::slot(task.bot);
            let Some(&id) = task.spells.front() else {
                continue;
            };
            let Some(spell) = catalog.spells.get(&id) else {
                continue;
            };
            let party = self.brains[slot].party;
            let player_ok = hub.bot_link.party_of(task.player) == Some(task.party)
                && hub
                    .players
                    .get(&task.player)
                    .is_some_and(|p| p.s.skills.hp > 0 && !p.s.zone_loading);
            let b = &mut self.brains[slot];
            // A party spell reaches as far as its effect radius.
            let reach = if spell.moral == 6 {
                catalog
                    .effects
                    .get(&(4, id))
                    .map_or(0, |row| crate::combat::integer(row, 2).max(0)) as f32
            } else {
                f32::from(spell.range)
            };
            let near = hub.players.get(&task.player).is_some_and(|p| {
                p.s.position.zone == b.zone
                    && (task.summon
                        || (b.x - f32::from(p.s.position.x)).hypot(b.z - f32::from(p.s.position.z))
                            <= metres(reach) + if task.free { 0.0 } else { 30.0 })
            });
            if !alive(b) || !player_ok || !near || (spell.moral == 6 && party != Some(task.party)) {
                if task.casting && !task.free {
                    b.supplies.refund(spell.mana);
                    let end = skill_end_packet(id, task.bot, task.player, -100, task.serial);
                    hub.broadcast_visual(task.bot, Some(task.player), None, &end);
                }
                continue;
            }
            if !task.casting {
                if b.supplies.mana < spell.mana {
                    continue;
                }
                b.supplies.mana -= spell.mana;
                let start = skill_packet(1, id, task.bot, task.player, 4, task.serial);
                hub.broadcast_visual(task.bot, Some(task.player), None, &start);
                task.casting = true;
                task.at = now + spell.cast_ms.max(200);
                self.humans.tasks.push(task);
                continue;
            }
            let caster_name = b.name.clone();
            let position = hub.hunters.get(&task.bot).map(|h| h.session.position);
            let done = if task.summon {
                if let (Some(position), Some(p)) = (position, hub.players.get(&task.player)) {
                    let name = p.s.character.name.to_ascii_lowercase();
                    hub.bot_summons.insert(name, (position, caster_name));
                    let effect = skill_packet(3, id, task.bot, task.player, 4, task.serial);
                    hub.send(task.player, effect.clone());
                    hub.broadcast_visual(task.bot, Some(task.player), Some(task.player), &effect);
                    true
                } else {
                    false
                }
            } else if spell.moral == 6 {
                self.give_wolf(hub, db, lobby, spell, &task)
            } else {
                db.is_some_and(|db| give(hub, db, lobby, spell, task.bot, task.player).is_ok())
            };
            if done && spell.moral == 6 && !task.free {
                self.apply_paid_wolf(config, hub, task.bot, id, task.serial, now);
            }
            if !done && !task.free {
                self.brains[slot].supplies.refund(spell.mana);
            }
            task.spells.pop_front();
            if !task.spells.is_empty() {
                task.casting = false;
                task.at = now + 300;
                self.humans.tasks.push(task);
            } else if let Some(party) = party {
                let _ = party;
            }
        }
    }
}

/// Applies a friendly buff of a bot to a real player the way a player's own
/// friendly skill does: saved in a transaction, the hub copy and the player's
/// task refreshed, then the packets.
fn give(
    hub: &mut Hub,
    db: &rusqlite::Connection,
    lobby: &crate::lobby::Lobby,
    spell: &skills::Spell,
    caster: u16,
    target: u16,
) -> Result<(), &'static str> {
    let catalog = lobby.skills.as_ref().ok_or("Skill data unavailable.")?;
    let row = catalog
        .effects
        .get(&(spell.types[0], spell.id))
        .ok_or("Effect data unavailable.")?;
    let mut player = hub.players.get(&target).ok_or("The target left.")?.clone();
    let tx = db
        .unchecked_transaction()
        .map_err(|_| "Unable to start the buff.")?;
    let mut state = skills::load(&tx, &player.account, player.s.character.slot)
        .map_err(|_| "Unable to load the target.")?;
    if state.hp == 0 {
        return Err("The target is dead.");
    }
    crate::utility::apply_friendly(lobby, &player.s, spell, &mut state)?;
    skills::save_in(&tx, &player.account, player.s.character.slot, &state)
        .map_err(|_| "Unable to save the target.")?;
    tx.commit().map_err(|_| "Unable to commit the buff.")?;
    player.s.skills = state.clone();
    crate::utility::refresh(&mut player.s, Some(catalog), lobby.combat.as_ref());
    let mut effect = skills::effect(spell.id, caster);
    effect[8..10].copy_from_slice(&target.to_le_bytes());
    effect[12..14].copy_from_slice(&1u16.to_le_bytes());
    effect[16..18]
        .copy_from_slice(&(crate::combat::integer(row, 3).clamp(0, 32767) as u16).to_le_bytes());
    effect[20..22]
        .copy_from_slice(&(crate::combat::integer(row, 5).clamp(0, 200) as u16).to_le_bytes());
    hub.synchronize(&player.account, &player.s);
    hub.skill_refresh.insert(target);
    hub.send(target, state.hp_packet(0));
    hub.send(target, state.mana_packet());
    hub.send(target, crate::inventory::attributes(&player.s.combat, 2));
    hub.send(target, effect.clone());
    hub.broadcast_visual(caster, Some(target), Some(target), &effect);
    Ok(())
}

impl Brain {
    /// A bot far from its player walks to it (inside the zone, over the
    /// terrain). Returns whether it started walking.
    pub(super) fn follow_player(&mut self, config: &Config, now: u64) -> bool {
        let Some((x, z)) = self.anchor else {
            return false;
        };
        if (self.x - x).hypot(self.z - z) <= FOLLOW {
            return false;
        }
        let target = (x / 10.0, z / 10.0);
        let here = self.at();
        match config.find_path(self.zone, here, target, 4_000) {
            Found::Path(leg) => {
                self.walk_tag = search::FOLLOW;
                self.set_path(&leg)
            }
            Found::Later => {
                self.pause_for(now, config.settings.tick_ms);
                return true;
            }
            Found::Missing if config.terrain.has_zone(self.zone) => {
                self.pause(config, now, false);
                return true;
            }
            Found::Missing => self.set_path(&[target]),
        }
        self.state = State::Walk;
        self.packet_due = true;
        true
    }

    /// Whether a monster is close enough to the player of the party (a bot
    /// with a player in its party hunts around that player).
    pub(super) fn near_anchor(&self, mob: &MobView) -> bool {
        self.anchor
            .is_none_or(|(x, z)| (f32::from(mob.x) - x).hypot(f32::from(mob.z) - z) <= ANCHOR)
    }
}

#[cfg(test)]
impl Squad {
    pub(crate) fn held_for_test(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.held.iter().copied().collect();
        v.sort_unstable();
        v
    }
    pub(crate) fn set_nation_for_test(&mut self, id: u16, nation: u8) {
        self.brains[Self::slot(id)].nation = nation;
    }
    pub(crate) fn top_up_for_test(&mut self, config: &Config, now: u64, held_only: bool) {
        self.top_up_parties(config, now, held_only);
    }
    pub(crate) fn anchor_for_test(&self, id: u16) -> Option<(f32, f32)> {
        self.brains[Self::slot(id)].anchor
    }
    pub(crate) fn task_spells_for_test(&self) -> Vec<Vec<u32>> {
        self.humans
            .tasks
            .iter()
            .map(|t| t.spells.iter().copied().collect())
            .collect()
    }
    /// Makes a hunter a natural priest of this level with its real kit.
    pub(crate) fn natural_priest_for_test(&mut self, config: &Config, id: u16, level: u8) {
        let b = &mut self.brains[Self::slot(id)];
        b.job = 4;
        b.level = level;
        b.nat = Some(Box::default());
        b.spec = "wrath".into();
        b.points = builds::skill_points(4, &b.spec, level, b.seed);
        let class = class_for(b.nation, 4, level);
        b.refit_kit(config, class, "wrath");
        b.supplies.max_mana = 3000;
        b.supplies.mana = 3000;
    }
    /// Makes a hunter a natural rogue of this level with the party Wolf.
    pub(crate) fn natural_rogue_for_test(&mut self, id: u16, level: u8, at: Position) {
        let b = &mut self.brains[Self::slot(id)];
        b.job = 2;
        b.level = level;
        b.nat = Some(Box::default());
        b.x = f32::from(at.x);
        b.z = f32::from(at.z);
        b.supplies.max_mana = 3000;
        b.supplies.mana = 3000;
    }
    /// Pretends the rogue just finished (and paid) a party Wolf for its bots.
    pub(crate) fn wolf_paid_for_test(&mut self, id: u16, spell: u32, now: u64) {
        self.brains[Self::slot(id)].wolf_paid = Some((spell, now));
    }
    pub(crate) fn tasks_for_test(&self) -> Vec<u16> {
        self.humans.tasks.iter().map(|t| t.bot).collect()
    }
    pub(crate) fn make_for_test(&mut self, id: u16, job: u8, level: u8) {
        let b = &mut self.brains[Self::slot(id)];
        b.job = job;
        b.level = level;
        b.supplies.max_mana = 3000;
        b.supplies.mana = 3000;
    }
    /// The bot out of each party for a player, with the party (tests).
    pub(crate) fn rooms_for_test(&self) -> Vec<(u32, u16)> {
        self.humans.rooms.iter().map(|(&p, r)| (p, r.bot)).collect()
    }
    pub(crate) fn humans_in_for_test(&self, party: u32) -> usize {
        self.humans_in(party)
    }
    pub(crate) fn set_away_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].state = State::Away;
    }
    pub(crate) fn keep_parties_for_test(&mut self, now: u64) {
        self.keep_parties(now);
    }
    pub(crate) fn leave_for_test(&mut self, id: u16, now: u64) {
        self.leave_party(Self::slot(id), now, false);
    }
    pub(crate) fn back_for_test(&self, id: u16) -> bool {
        self.brains[Self::slot(id)].back.is_some()
    }
    pub(crate) fn holds_for_test(&mut self, id: u16, now: u64) -> bool {
        self.holds_logout(Self::slot(id), now)
    }
    pub(crate) fn mana_for_test(&self, id: u16) -> u16 {
        self.brains[Self::slot(id)].supplies.mana
    }
}
