//! Player-vs-Player combat, damage scaling, death/NP rewards and curses.
//!
//! Damage formulas and zone hostility follow supplied 1453 `GameServer/Unit.cpp`
//! (`GetDamage`, `isHostileTo`, `isInSafetyArea`), `AttackHandler.cpp`,
//! `MagicInstance.cpp` (`GetMagicDamage`, PvP /2 physical and /3 magic scaling),
//! and `User.cpp` (`HpChange`, `OnDeath`, `LoyaltyChange`).

use crate::{
    challenge, combat, lobby::Lobby, monsters, movement::Position, quest_rewards, skills,
    social::Hub, target_hp, utility, world_entry::Session,
};
use rusqlite::params;

/// Stun effect copies sent to the victim; see the stun note in `debuff_applied`.
pub(crate) const STUN_ROLLS: usize = 5;

pub(crate) const fn is_player_id(id: u16) -> bool {
    id < 10_000
}

/// A bot's lasting damage from a spell (every two seconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lasting {
    pub amount: u16,
    pub until: u64,
    /// Who cast it.
    pub by: u16,
}

/// What a player did to a fighting bot. Its health lives in the squad, which
/// applies this on its next tick; the hub's copy is lowered at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BotBlow {
    pub bot: u16,
    /// Who dealt it.
    pub by: u16,
    pub damage: u32,
    /// The blow killed it (and the kill is already credited).
    pub dead: bool,
    /// It cannot act, or walks at half its speed, until then (0: as before).
    pub stunned_until: u64,
    pub slowed_until: u64,
    pub lasting: Option<Lasting>,
}

impl BotBlow {
    fn new(bot: u16, by: u16) -> Self {
        Self {
            bot,
            by,
            damage: 0,
            dead: false,
            stunned_until: 0,
            slowed_until: 0,
            lasting: None,
        }
    }

    /// The stun or slow of a curse of this category.
    fn cursed(mut self, category: u8, until: u64) -> Self {
        match category {
            47 => self.stunned_until = until,
            6 | 40 => self.slowed_until = until,
            _ => {}
        }
        self
    }
}

/// A bot a player can fight: one in a room of the Border Defence War, or out
/// in Ardream or Ronark Land. Bots everywhere else are out of reach, whatever
/// the zone's rules.
fn fighting_bot(hub: &Hub, id: u16) -> Option<&Session> {
    hub.hunters.get(&id).map(|h| &h.session).filter(|s| {
        s.position.zone == crate::events::BDW_ZONE && s.event_room != 0
            || open_war_zone(s.position.zone)
    })
}

/// The zones where the nations fight whenever they meet.
pub(crate) const fn open_war_zone(zone: u8) -> bool {
    matches!(zone, 31 | 71 | 72)
}

/// How long the returned dead blink (the 1453 `BLINK_TIME`).
pub(crate) const BLINK_MS: u64 = 15_000;

/// The zones where they do. As in 1453 not in those where the nations always
/// fight (Ardream, Ronark Land, Bifrost).
pub(crate) const fn blinks_in(zone: u8) -> bool {
    zone == crate::events::BDW_ZONE
}

/// Whether it just came back to life: it cannot attack nor be attacked.
pub(crate) fn blinking(s: &Session, now: u64) -> bool {
    now < s.blink_until && blinks_in(s.position.zone)
}

/// Session of a player, or of a bot that can be fought.
pub(crate) fn opponent(hub: &Hub, id: u16) -> Option<&Session> {
    hub.players
        .get(&id)
        .map(|p| &p.s)
        .or_else(|| fighting_bot(hub, id))
}

fn is_bot(hub: &Hub, id: u16) -> bool {
    hub.hunters.contains_key(&id)
}

/// `Hub::can_see` for an attacker that may be a bot (its room is part of
/// `is_hostile`).
fn sees(hub: &Hub, attacker: u16, target: u16) -> bool {
    is_bot(hub, attacker) || hub.can_see(attacker, target)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Hit {
    pub damage: u32,
    pub dead: bool,
    /// Calculated damage before absorption and the remaining-HP clamp; known
    /// 1453 behavior sizes equipment wear by it, so killing hits wear fully.
    pub wear: u32,
}

fn next_rand(seed: &mut u64, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*seed >> 16) as u32) % (max + 1)
}

pub(crate) fn in_safety_area(pos: Position, nation: u8) -> bool {
    let (x, z) = (pos.x, pos.z);
    if !crate::zone_rules::rule(pos.zone).safe_areas {
        return false;
    }
    match pos.zone {
        challenge::ZONE_ARENA => challenge::in_arena_safety_area(pos),
        31 => {
            if nation == 2 {
                x > 560 && x < 1240 && z > 7000 && z < 8400
            } else {
                x > 1900 && x < 2700 && z > 8700 && z < 9700
            }
        }
        1 => nation == 1 && x > 18200 && x < 18760 && z > 1360 && z < 2120,
        2 => nation == 2 && x > 1760 && x < 2440 && z > 18200 && z < 18800,
        _ => false,
    }
}

pub(crate) fn is_hostile(hub: &Hub, caster: &Session, target: &Session) -> bool {
    if caster.player_id == target.player_id
        || !caster.entered
        || caster.zone_loading
        || caster.skills.hp == 0
        || !target.entered
        || target.zone_loading
        || target.skills.hp == 0
        || caster.position.zone != target.position.zone
        || target.is_admin
        || !crate::events::same_room(caster, target)
    {
        return false;
    }
    let now = skills::now_ms();
    if blinking(caster, now) || blinking(target, now) {
        return false;
    }
    if in_safety_area(caster.position, caster.character.nation())
        || in_safety_area(target.position, target.character.nation())
    {
        return false;
    }
    if hub.at_war(caster.clan.id, target.clan.id)
        && crate::clan_war::zone_allowed(caster.position.zone)
        && !caster.clan.allied_with(&target.clan)
        && !hub
            .party(caster.player_id)
            .is_some_and(|p| hub.party(target.player_id) == Some(p))
    {
        return true;
    }
    use crate::zone_rules::Pvp;
    match crate::zone_rules::rule(caster.position.zone).pvp {
        Pvp::None => false,
        Pvp::Everyone => {
            let same_party = hub
                .party(caster.player_id)
                .is_some_and(|p| hub.party(target.player_id) == Some(p));
            let same_clan = caster.clan.id != 0 && caster.clan.id == target.clan.id;
            !same_party && !same_clan
        }
        Pvp::OtherNation => caster.character.nation() != target.character.nation(),
        Pvp::OtherNationInvasion => {
            hub.events.gates.invasion == Some(caster.position.zone)
                && caster.character.nation() != target.character.nation()
        }
        Pvp::Runtime => match caster.position.zone {
            // Castle Siege battle: members of different clans fight in Delos.
            crate::events::DELOS if hub.events.gates.siege_battle() => {
                caster.clan.id != 0 && target.clan.id != 0 && !caster.clan.allied_with(&target.clan)
            }
            // Border Defence War: the other nation inside the same fighting room.
            crate::events::BDW_ZONE => {
                hub.events.gates.bdw_fighting(caster.event_room)
                    && caster.character.nation() != target.character.nation()
            }
            _ => false,
        },
    }
}

const ZONE_CHAOS_DUNGEON: u8 = 85;

/// Known 1453 `OnDeath` credits "kill opponent country" quests only for
/// opposing-nation kills outside the arena, the Chaos Dungeon, a running snow
/// war (zone 69; RE-KO schedules none) and Delos during the Castle Siege battle.
pub(crate) fn quest_kill_counts(
    gates: &crate::events::Gates,
    zone: u8,
    killer_nation: u8,
    victim_nation: u8,
) -> bool {
    killer_nation != victim_nation
        && !matches!(zone, challenge::ZONE_ARENA | ZONE_CHAOS_DUNGEON)
        && !(zone == crate::events::DELOS && gates.siege_battle())
}

/// Everyone in the zone reads who killed whom (owner rule).
pub(crate) fn tell_kill(hub: &mut Hub, zone: u8, killer: &str, victim: &str) {
    tracing::info!(zone, killer, victim, "a kill in an open war zone");
    let text: Vec<u8> = format!("{killer} killed {victim}.")
        .chars()
        .map(|c| c as u8)
        .collect();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && p.s.position.zone == zone)
        .map(|(&id, _)| id)
        .collect();
    if !ids.is_empty() {
        hub.send_many(&ids, &crate::operator_chat::notice(&text));
    }
}

/// An opposite-nation kill: scored inside a fighting Border Defence War room,
/// told to the zone in Ardream, Ronark Land and Bifrost.
pub(crate) fn record_kill(hub: &mut Hub, killer: &Session, victim: &Session) {
    if open_war_zone(victim.position.zone)
        && killer.position.zone == victim.position.zone
        && killer.character.nation() != victim.character.nation()
    {
        let (killer, victim, zone) = (
            killer.character.name.clone(),
            victim.character.name.clone(),
            victim.position.zone,
        );
        tell_kill(hub, zone, &killer, &victim);
        return;
    }
    if killer.position.zone == crate::events::BDW_ZONE
        && victim.position.zone == crate::events::BDW_ZONE
        && killer.event_room != 0
        && killer.event_room == victim.event_room
        && killer.character.nation() != victim.character.nation()
    {
        hub.events.bdw_kills.push(crate::events::BdwKill {
            room: killer.event_room,
            nation: killer.character.nation(),
            killer: killer.character.name.clone(),
            victim: victim.character.name.clone(),
        });
    }
}

/// Kill NP `(gain, loss)` in the killer's zone. Known 1453 defaults: Colony
/// Zone (Ronark Land) +64/-50 and Ardream +32/-25. Owner rule: a Border
/// Defence War room gives half of Ardream (+16/-12). A running war uses its
/// own values.
pub(crate) fn kill_np(
    gates: &crate::events::Gates,
    killer: &Session,
    victim: &Session,
) -> Option<(u32, u32)> {
    let zone = killer.position.zone;
    match zone {
        // Border Defence War: half of Ardream, only inside one fighting room.
        crate::events::BDW_ZONE => (killer.event_room != 0
            && killer.event_room == victim.event_room)
            .then(|| crate::zone_rules::rule(zone).np_kill)
            .flatten(),
        // Known 1453 server: Arena kills never move NP (no table value).
        _ => crate::zone_rules::rule(zone)
            .np_kill
            .or_else(|| gates.war_np(zone)),
    }
}

const MAX_PARTY_USERS: i64 = 8;

/// Known 1453 party NP share: each living member gets
/// `(3 * base - 2) / 8 + 2 * (8 - members) - 1`; the victim still loses the
/// full amount. Owner rule (exploit guard): `members` counts only online party
/// members in the killer's zone, and only they receive a share.
pub(crate) fn party_share(base: u32, members: usize) -> u32 {
    let mut share = (i64::from(base) * 3 - 2) / MAX_PARTY_USERS;
    if share > 0 {
        share += 2 * (MAX_PARTY_USERS - (members as i64).min(MAX_PARTY_USERS));
    }
    u32::try_from(share - 1).unwrap_or(0)
}

/// What a player kill changed outside the victim's own combat state.
#[derive(Default)]
pub(crate) struct KillCredit {
    /// `(player, loyalty, monthly)` after each NP change.
    loyalty: Vec<(u16, u32, u32)>,
    quest_packets: Vec<Vec<u8>>,
}

impl KillCredit {
    /// A player's part of what a kill is worth.
    pub(crate) fn pay(
        &mut self,
        tx: &rusqlite::Connection,
        id: u16,
        account: &str,
        slot: u8,
        amount: u32,
    ) -> anyhow::Result<()> {
        let mut totals = quest_rewards::load(tx, account, slot)?;
        // Known 1453 behavior: Knights clan members hand part of each gain to the fund.
        let given = crate::clan_fund::contribute(tx, account, slot, amount)?;
        totals.loyalty = totals
            .loyalty
            .saturating_add(amount - given)
            .min(2_100_000_000);
        totals.monthly = totals.monthly.saturating_add(amount).min(2_100_000_000);
        save_totals(tx, account, slot, &totals)?;
        self.loyalty.push((id, totals.loyalty, totals.monthly));
        Ok(())
    }
}

/// The points of a bot killed by a bot, or by lasting damage: it loses its
/// part now, the squad shares out what the killer won (`Squad::share_points`).
pub(crate) fn bot_fell(hub: &mut Hub, killer: &Session, victim: &Session) {
    if killer.character.nation() != victim.character.nation()
        && let Some((gain, loss)) = kill_np(&hub.events.gates, killer, victim)
        && hub.bot_points.lose(&victim.character.name, loss)
    {
        hub.bot_points.kills.push(crate::bot_points::Kill {
            killer: killer.player_id,
            gain,
        });
    }
}

fn save_totals(
    tx: &rusqlite::Connection,
    account: &str,
    slot: u8,
    t: &quest_rewards::Totals,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO character_quest_rewards VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account,slot) DO UPDATE SET experience=excluded.experience,loyalty=excluded.loyalty,monthly=excluded.monthly",
        params![account, slot, t.experience, t.loyalty, t.monthly],
    )?;
    Ok(())
}

/// Bookkeeping for a player killed by another player, shared by direct hits
/// and deaths from a player's damage over time: war casualty count, Border
/// Defence War kill score, kill NP (split across the killer's party as known
/// 1453 `LoyaltyDivide` does) and "kill opponent country" quest credit. Runs
/// inside the caller's transaction while it holds the hub.
pub(crate) fn credit_kill_in(
    tx: &rusqlite::Connection,
    hub: &mut Hub,
    killer_account: &str,
    killer: &Session,
    victim_account: &str,
    victim: &Session,
) -> anyhow::Result<KillCredit> {
    let mut credit = KillCredit::default();
    let enemy = killer.character.nation() != victim.character.nation();
    if enemy
        && hub.events.gates.war_np(killer.position.zone).is_some()
        && let Some(index) = victim.character.nation().checked_sub(1)
        && let Some(count) = hub.events.deaths.get_mut(usize::from(index))
    {
        // War casualty count for status notices and kill-based results.
        *count += 1;
    }
    record_kill(hub, killer, victim);
    if enemy && let Some((gain, loss)) = kill_np(&hub.events.gates, killer, victim) {
        // A bot's points are in the hub (`bot_points`), a player's in the save.
        let bot = is_bot(hub, victim.player_id);
        let worth = bot && hub.bot_points.lose(&victim.character.name, loss);
        let mut victim_totals = if bot {
            None
        } else {
            Some(quest_rewards::load(
                tx,
                victim_account,
                victim.character.slot,
            )?)
        };
        // A victim without NP gives none (known 1453 rule).
        if victim_totals.as_ref().map_or(worth, |t| t.loyalty > 0) {
            let recipients: Vec<(u16, String, u8, u32)> = match hub.party(killer.player_id) {
                // The squad shares it out: it knows the bots' parties.
                _ if is_bot(hub, killer.player_id) || hub.bot_link.in_party(killer.player_id) => {
                    hub.bot_points.kills.push(crate::bot_points::Kill {
                        killer: killer.player_id,
                        gain,
                    });
                    Vec::new()
                }
                Some(key) => {
                    let online: Vec<&crate::social::Player> = hub.parties[&key]
                        .iter()
                        .filter_map(|id| hub.players.get(id))
                        .filter(|p| {
                            p.s.player_id == killer.player_id
                                || (p.s.entered && p.s.position.zone == killer.position.zone)
                        })
                        .collect();
                    let share = party_share(gain, online.len());
                    online
                        .into_iter()
                        .filter(|p| p.s.player_id == killer.player_id || p.s.skills.hp > 0)
                        .map(|p| {
                            let (account, slot) = if p.s.player_id == killer.player_id {
                                (killer_account.to_owned(), killer.character.slot)
                            } else {
                                (p.account.clone(), p.s.character.slot)
                            };
                            (p.s.player_id, account, slot, share)
                        })
                        .collect()
                }
                None => vec![(
                    killer.player_id,
                    killer_account.to_owned(),
                    killer.character.slot,
                    gain,
                )],
            };
            for (id, account, slot, amount) in recipients {
                if amount == 0 {
                    continue;
                }
                credit.pay(tx, id, &account, slot, amount)?;
            }
            if let Some(totals) = victim_totals.as_mut() {
                totals.loyalty = totals.loyalty.saturating_sub(loss);
                save_totals(tx, victim_account, victim.character.slot, totals)?;
                credit
                    .loyalty
                    .push((victim.player_id, totals.loyalty, totals.monthly));
            }
        }
    }
    // Opposing-nation kills advance "kill opponent country" quests.
    // A failed credit never undoes the kill.
    if !is_bot(hub, killer.player_id)
        && quest_kill_counts(
            &hub.events.gates,
            victim.position.zone,
            killer.character.nation(),
            victim.character.nation(),
        )
    {
        // A savepoint keeps partial counter writes from committing with the kill.
        tx.execute_batch("SAVEPOINT pvp_quest_credit")?;
        match crate::quests::player_kill(
            tx,
            killer_account,
            killer.character.slot,
            victim.character.nation(),
        ) {
            Ok(packets) => {
                tx.execute_batch("RELEASE pvp_quest_credit")?;
                credit.quest_packets = packets;
            }
            Err(error) => {
                tracing::error!(%error, "PvP quest progress could not be saved");
                tx.execute_batch("ROLLBACK TO pvp_quest_credit; RELEASE pvp_quest_credit")?;
            }
        }
    }
    Ok(credit)
}

/// Sends a committed kill credit: loyalty packets to every changed player
/// (their hub copies are updated and their own tasks reload progress) and
/// quest progress to the killer.
pub(crate) fn apply_kill_credit(hub: &mut Hub, killer: u16, credit: KillCredit) {
    for (id, loyalty, monthly) in credit.loyalty {
        if let Some(p) = hub.players.get_mut(&id) {
            p.s.rewards.loyalty = loyalty;
            p.s.rewards.monthly = monthly;
        }
        hub.progress_refresh.insert(id);
        hub.send(id, loyalty_packet(loyalty, monthly));
    }
    for packet in credit.quest_packets {
        hub.send(killer, packet);
    }
}

/// A death by a player's damage over time is that player's kill (1453
/// `OnDeath` credits whoever dealt the final tick): the same bookkeeping as a
/// direct hit, while the killer is still online in the victim's zone. The
/// caller holds no locks.
pub(crate) fn credit_periodic_kill(
    lobby: &Lobby,
    killer: u16,
    victim_account: &str,
    victim: &Session,
) {
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    let bot = fighting_bot(&hub, killer).map(|s| crate::social::Player {
        account: String::new(),
        s: s.clone(),
    });
    let Some(source) = hub
        .players
        .get(&killer)
        .cloned()
        .or(bot)
        .filter(|p| p.s.position.zone == victim.position.zone)
    else {
        return;
    };
    let result = (|| -> anyhow::Result<KillCredit> {
        let tx = db.transaction()?;
        let credit = credit_kill_in(
            &tx,
            &mut hub,
            &source.account,
            &source.s,
            victim_account,
            victim,
        )?;
        tx.commit()?;
        Ok(credit)
    })();
    match result {
        Ok(credit) => apply_kill_credit(&mut hub, killer, credit),
        Err(error) => tracing::error!(%error, "PvP kill credit could not be saved"),
    }
}

fn distance_meters(a: Position, b: Position) -> f32 {
    f32::from(a.x.abs_diff(b.x)).hypot(f32::from(a.z.abs_diff(b.z))) / 10.0
}

fn pvp_distance_meters(
    caster: &Session,
    origin: Position,
    target: &Session,
    use_segment: bool,
    now: std::time::Instant,
) -> f32 {
    let caster_curr = caster.movement.current_position(origin, now);
    let target_curr = target.movement.current_position(target.position, now);
    let mut best = distance_meters(origin, target.position)
        .min(distance_meters(caster_curr, target_curr))
        .min(distance_meters(origin, target_curr))
        .min(distance_meters(caster_curr, target.position));
    if use_segment {
        let caster_seg = caster.movement.combat_position(origin, target_curr, now);
        let target_seg = target
            .movement
            .combat_position(target.position, caster_curr, now);
        best = best.min(distance_meters(caster_seg, target_seg));
    }
    best
}

/// Whether the caster sees the target and may attack it.
#[cfg(test)]
pub(crate) fn can_target(lobby: &Lobby, caster: &Session, target_id: u16) -> bool {
    if !is_player_id(target_id) {
        return false;
    }
    let hub = lobby.social.lock().unwrap();
    hub.can_see(caster.player_id, target_id)
        && opponent(&hub, target_id).is_some_and(|t| is_hostile(&hub, caster, t))
}

pub(crate) fn validate_target(
    lobby: &Lobby,
    caster: &Session,
    target_id: u16,
    origin: Position,
    range: f32,
) -> Result<(), &'static str> {
    if !is_player_id(target_id) {
        return Err("Unknown combat target.");
    }
    let hub = lobby.social.lock().unwrap();
    let target = opponent(&hub, target_id).ok_or("Unknown combat target.")?;
    if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, target) {
        return Err("You cannot attack this player here.");
    }
    if pvp_distance_meters(caster, origin, target, false, std::time::Instant::now()) > range + 4.5 {
        return Err("The target is too far away.");
    }
    Ok(())
}

pub(crate) fn area_targets(
    lobby: &Lobby,
    caster: &Session,
    center: Position,
    radius: f32,
) -> Vec<u16> {
    let now = std::time::Instant::now();
    let hub = lobby.social.lock().unwrap();
    let bots = hub
        .hunters
        .keys()
        .filter_map(|&id| Some((id, fighting_bot(&hub, id)?)));
    hub.players
        .iter()
        .map(|(&id, player)| (id, &player.s))
        .chain(bots)
        .filter_map(|(id, target)| {
            let target_curr = target.movement.current_position(target.position, now);
            let dist =
                distance_meters(center, target.position).min(distance_meters(center, target_curr));
            (hub.can_see(caster.player_id, id)
                && is_hostile(&hub, caster, target)
                && dist <= radius + 4.5)
                .then_some(id)
        })
        .collect()
}

/// Accuracy numerator of a basic (R) attack: Concentration never misses
/// (`INFINITY`) and Illusion scales the hit rate to 30%.
pub(crate) fn basic_accuracy(caster: &Session) -> f32 {
    let now = skills::now_ms();
    match caster.skills.buffs.get(&9).filter(|b| now < b.until) {
        Some(b) if matches!(b.skill, 108775 | 208775) => f32::INFINITY,
        Some(b) if matches!(b.skill, 108630 | 208630) => caster.combat.hit_rate * 0.30,
        _ => caster.combat.hit_rate,
    }
}

/// Known 1453 `Unit::GetHitRate`: whether a roll at this hit/evasion ratio lands.
pub(crate) fn hit_rate_tier(ratio: f32, seed: &mut u64) -> bool {
    if ratio.is_infinite() {
        return true;
    }
    let success = if ratio >= 5.0 {
        9800
    } else if ratio >= 3.0 {
        9600
    } else if ratio >= 2.0 {
        9400
    } else if ratio >= 1.25 {
        9200
    } else if ratio >= 0.8 {
        9000
    } else if ratio >= 0.5 {
        8000
    } else if ratio >= 0.33 {
        7000
    } else if ratio >= 0.2 {
        6000
    } else {
        5000
    };
    next_rand(seed, 9999) < success
}

/// Known 1453 `Unit::GetDamage` skill roll. A non-relative skill lands when a
/// 0-100 roll is below its table rate; a relative one rolls the caster's hit
/// rate against the target's evasion scaled by `rate / 100` (Concentration
/// never misses, Illusion's reduction is already in `accuracy`). Missing
/// accuracy or evasion data keeps the relative roll a hit.
pub(crate) fn skill_lands(
    hit: monsters::SkillHit,
    accuracy: Option<f32>,
    evasion: Option<f32>,
    seed: &mut u64,
) -> bool {
    if !hit.relative {
        return next_rand(seed, 100) < u32::from(hit.rate);
    }
    let (Some(accuracy), Some(evasion)) = (accuracy, evasion) else {
        return true;
    };
    if accuracy.is_infinite() {
        return true;
    }
    hit_rate_tier(
        accuracy / evasion.max(0.001) * f32::from(hit.rate) / 100.0,
        seed,
    )
}

pub(crate) fn compute_damage(
    caster: &Session,
    target: &Session,
    target_hp: u16,
    attack: &monsters::Attack,
    seed: &mut u64,
) -> u32 {
    if attack.drain_percent > 0 {
        return (u32::from(target_hp) * u32::from(attack.drain_percent) / 100).max(1);
    }
    let now = skills::now_ms();
    let mut total = 0u32;
    // Known 1453 equipment elemental bonus, reduced by the target's matching
    // resistance (fire, ice, lightning, poison).
    let resist = target.combat.resistance;
    let elemental = crate::combat::elemental_bonus(
        caster.combat.elemental,
        [resist[0], resist[1], resist[2], resist[5]],
    );

    if attack.attack > 0 {
        let ac = u32::from(target.combat.defence);
        // 1453 Unit.cpp:254: Rogue Critical Point (category 19) doubles physical AP in PvP (players only).
        let cp_mult = if caster.skills.buffs.get(&19).is_some_and(|b| now < b.until) {
            2u32
        } else {
            1u32
        };
        let eff_attack = u32::from(attack.attack).saturating_mul(cp_mult);
        // 1453 Unit.cpp:244,268: temp_ap = attack * 100; temp_hit_B = (temp_ap * 200 / 100) / (ac + 240)
        let temp_hit_b = eff_attack * 200 / (ac + 240);
        let acc_buff = caster.skills.buffs.get(&9).filter(|b| now < b.until);
        let concentration = acc_buff.is_some_and(|b| matches!(b.skill, 108775 | 208775));
        let illusion = acc_buff.is_some_and(|b| matches!(b.skill, 108630 | 208630));
        let hit_ok = if let Some(skill_hit) = attack.hit {
            skill_lands(
                skill_hit,
                Some(basic_accuracy(caster)),
                Some(target.combat.evasion),
                seed,
            )
        } else if concentration {
            true
        } else if illusion {
            let ratio = caster.combat.hit_rate / target.combat.evasion.max(0.001) * 0.30;
            hit_rate_tier(ratio, seed)
        } else if attack.skill {
            true
        } else {
            let ratio = caster.combat.hit_rate / target.combat.evasion.max(0.001);
            hit_rate_tier(ratio, seed)
        };
        // A missed skill roll loses the physical part only; the flat bonus and
        // elemental part still land (known 1453 `GetDamage` / `ExecuteType1`).
        let skill_missed = attack.hit.is_some() && !hit_ok;
        if hit_ok || skill_missed {
            let phys = if skill_missed {
                0
            } else if attack.skill {
                let temp_hit = if attack.arrow && attack.penetrate {
                    eff_attack * u32::from(attack.percent) / 100
                } else {
                    temp_hit_b * u32::from(attack.percent) / 100
                };
                let rand = next_rand(seed, temp_hit);
                if attack.arrow {
                    ((temp_hit as f32 * 0.6) + rand as f32 + 0.99) as u32
                } else {
                    ((temp_hit as f32) + 0.3 * rand as f32 + 0.99) as u32
                }
            } else {
                let rand = next_rand(seed, temp_hit_b);
                (0.85 * temp_hit_b as f32 + 0.30 * rand as f32) as u32
            };
            let extra = u32::from(attack.extra)
                / if matches!(caster.position.zone, 61..=69) {
                    2
                } else {
                    3
                };
            // Unit::GetDamage halves physical damage before ExecuteType1 adds its flat bonus.
            total = total
                // The elemental bonus joins before the halving.
                .saturating_add(if skill_missed {
                    phys.saturating_add(elemental) / 2
                } else {
                    (phys.saturating_add(elemental) / 2).max(1)
                })
                .saturating_add(extra);
        }
    }

    if let Some(magic) = attack.magic
        && magic.first > 0
    {
        let mut elem_dmg = if magic.raw_first {
            u32::from(magic.first)
        } else {
            let resist = if magic.element >= 1 && magic.element <= 6 {
                u32::from(target.combat.resistance[usize::from(magic.element - 1)])
            } else {
                0
            };
            let scaled = u32::from(magic.first) * u32::from(magic.charisma) / 186;
            let base = 230 * scaled / (resist + 250);
            let rand = next_rand(seed, base);
            let mut raw = (0.85 * base as f32 + 0.30 * rand as f32) as u32;
            raw = raw.saturating_add(u32::from(magic.charisma.saturating_sub(86)));
            raw = raw.saturating_add(u32::from(magic.bonus));
            // The equipment elemental bonus joins a hit once: on its physical
            // part when there is one, otherwise here.
            if attack.attack == 0 {
                raw = raw.saturating_add(elemental);
            }
            // 1453 MagicInstance.cpp:2743-2744: PvP magic damage is divided by 3.
            (raw / 3).max(1)
        };
        // 1453 MagicProcess.cpp:456: Priest Elysian Web (category 27) reduces incoming magic damage by 30%.
        if target.skills.buffs.get(&27).is_some_and(|b| now < b.until) {
            elem_dmg = (elem_dmg * 70 / 100).max(1);
        }
        total = total.saturating_add(elem_dmg);
    }

    total.min(32767)
}

pub(crate) fn periodic_tick_amount(
    target: &Session,
    magic: monsters::MagicDamage,
) -> Option<(i16, u64)> {
    if magic.over_time == 0 || magic.duration == 0 {
        return None;
    }
    let duration_ms = u64::from(magic.duration) * 1000;
    let ticks = (u32::from(magic.duration) / 2).max(1);
    let total = if magic.raw_over_time {
        u32::from(magic.over_time)
    } else {
        let resist = if magic.element >= 1 && magic.element <= 6 {
            u32::from(target.combat.resistance[usize::from(magic.element - 1)])
        } else {
            0
        };
        let scaled = u32::from(magic.over_time) * u32::from(magic.charisma) / 186;
        (230 * scaled / (resist + 250)) / 3
    };
    let per_tick = (total / ticks).clamp(1, 32767) as i16;
    Some((-per_tick, duration_ms))
}

pub(crate) fn loyalty_packet(loyalty: u32, monthly: u32) -> Vec<u8> {
    let mut p = vec![0x2a, 1];
    p.extend(loyalty.to_le_bytes());
    p.extend(monthly.to_le_bytes());
    p
}

pub(crate) fn user_look_change(player_id: u16, slot: u8, item_id: u32, durability: u16) -> Vec<u8> {
    let mut p = vec![0x2d];
    p.extend(player_id.to_le_bytes());
    p.push(slot);
    p.extend(item_id.to_le_bytes());
    p.extend(durability.to_le_bytes());
    p
}

fn is_shield(catalog: Option<&combat::Catalog>, item_id: u32) -> bool {
    catalog
        .and_then(|c| c.item(item_id))
        .is_some_and(|(base, _)| combat::integer(base, 10) / 10 == 6)
}

/// Owner requirement: Mage 75 Armor reflects flat unreduced 2000 damage in PvP.
const MAGE_ARMOR_FLAT_DAMAGE: u16 = 2000;

/// A player's hit on a fighting bot: the damage of `hit_player`, but the bot
/// has no save. Its squad gets the blow and the hub's copy shows it at once.
fn hit_bot(
    db: &mut rusqlite::Connection,
    hub: &mut Hub,
    (account, caster): (&str, &Session),
    id: u16,
    attack: &monsters::Attack,
    debuff: Option<(u8, u32, u64)>,
    now: u64,
) -> Result<Hit, &'static str> {
    let victim = fighting_bot(hub, id)
        .cloned()
        .ok_or("The target is no longer online.")?;
    if !sees(hub, caster.player_id, id) || !is_hostile(hub, caster, &victim) {
        return Err("You cannot attack this player here.");
    }
    let mut seed = now
        .wrapping_mul(6364136223846793005)
        .wrapping_add(u64::from(caster.player_id))
        .wrapping_add(u64::from(id) << 16);
    let hp = victim.skills.hp;
    let raw = compute_damage(caster, &victim, hp, attack, &mut seed);
    let damage =
        u32::from(utility::damage_received(raw.min(65535) as u16, &victim)).min(u32::from(hp));
    let left = hp - damage as u16;
    let dead = left == 0;
    let mut blow = BotBlow::new(id, caster.player_id);
    blow.damage = damage;
    blow.dead = dead;
    if !dead && (attack.attack == 0 || damage > 0) {
        blow.lasting = attack
            .magic
            .and_then(|m| periodic_tick_amount(&victim, m))
            .map(|(amount, ms)| Lasting {
                amount: amount.unsigned_abs(),
                until: now + ms,
                by: caster.player_id,
            });
    }
    if let Some((category, _, ms)) = debuff.filter(|_| !dead && damage > 0) {
        blow = blow.cursed(category, now + ms);
    }
    let credit = if dead {
        let saved = (|| -> anyhow::Result<KillCredit> {
            let tx = db.transaction()?;
            let credit = credit_kill_in(&tx, hub, account, caster, "", &victim)?;
            tx.commit()?;
            Ok(credit)
        })();
        saved.unwrap_or_else(|error| {
            tracing::error!(%error, "PvP kill credit could not be saved");
            KillCredit::default()
        })
    } else {
        KillCredit::default()
    };
    if let Some(h) = hub.hunters.get_mut(&id) {
        h.session.skills.hp = left;
    }
    hub.events.bot_blows.push(blow);
    let max_hp = u32::from(victim.skills.max_hp);
    let mut packet = target_hp::packet(id, max_hp, u32::from(left));
    packet[12..14].copy_from_slice(&(-(damage.min(32767) as i16)).to_le_bytes());
    hub.send(caster.player_id, packet);
    hub.notify_target_hp(id, caster.player_id, max_hp, u32::from(left));
    apply_kill_credit(hub, caster.player_id, credit);
    Ok(Hit {
        damage,
        dead,
        wear: raw,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_player(
    lobby: &Lobby,
    attacker_account: &str,
    caster: &Session,
    target_id: u16,
    attack: monsters::Attack,
    use_movement_segment: bool,
    debuff: Option<(u8, u32, u64)>,
    charge: impl FnOnce() -> Result<(), &'static str>,
) -> Result<Hit, &'static str> {
    if !is_player_id(target_id) {
        return Err("Unknown combat target.");
    }
    let now = skills::now_ms();
    // Phase 1: pre-validate hostility and range before spending caster resources.
    {
        let hub = lobby.social.lock().unwrap();
        let target = opponent(&hub, target_id).ok_or("Unknown combat target.")?;
        if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, target) {
            return Err("You cannot attack this player here.");
        }
        let max_range = if attack.skill {
            attack.range + 4.5
        } else {
            // Basic R melee reach against another player with movement-sync headroom.
            ((attack.range + 1.0) * 1.25).max(4.5) + 1.5
        };
        if pvp_distance_meters(
            caster,
            attack.position,
            target,
            use_movement_segment,
            std::time::Instant::now(),
        ) > max_range
        {
            return Err("The target is too far away.");
        }
    }

    // Phase 2: commit caster resources (mana/arrows/cooldowns) before locking db+social together.
    charge()?;

    // Phase 3: lock `db` before `social` (deadlock-free order) and apply damage atomically.
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    if fighting_bot(&hub, target_id).is_some() {
        return hit_bot(
            &mut db,
            &mut hub,
            (attacker_account, caster),
            target_id,
            &attack,
            debuff,
            now,
        );
    }
    let bot_attacks = is_bot(&hub, caster.player_id);
    let Some(target_player) = hub.players.get(&target_id).cloned() else {
        return Err("The target is no longer online.");
    };
    if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, &target_player.s) {
        return Err("You cannot attack this player here.");
    }

    let mut seed = now
        .wrapping_mul(6364136223846793005)
        .wrapping_add(u64::from(caster.player_id))
        .wrapping_add(u64::from(target_id) << 16);

    struct ReflectOutcome {
        caster_next: skills::State,
        armor: bool,
        damage: u32,
        dead: bool,
        experience: Option<Session>,
        credit: KillCredit,
    }

    struct HitOutcome {
        next: skills::State,
        actual: u32,
        dead: bool,
        mana_changed: bool,
        stealth_broken: bool,
        periodic_key: Option<u32>,
        debuff_applied: Option<(u8, u32, u64)>,
        reflected: Option<ReflectOutcome>,
        credit: KillCredit,
        experience: Option<Session>,
        armor_wear: Option<crate::durability::Worn>,
        raw_damage: u32,
        returned: u32,
        armor: bool,
    }

    let result = (|| -> anyhow::Result<HitOutcome> {
        let tx = db.transaction()?;
        let mut next = skills::load(&tx, &target_player.account, target_player.s.character.slot)?;
        if next.hp == 0 {
            anyhow::bail!("The target is already dead.");
        }
        let raw_damage = compute_damage(caster, &target_player.s, next.hp, &attack, &mut seed);
        let before_mana = next.mana;
        let absorbed = utility::damage_received(
            utility::absorb_damage_public(
                &mut next,
                raw_damage.min(65535) as u16,
                lobby.skills.as_ref(),
            ),
            &target_player.s,
        );
        let actual = u32::from(absorbed).min(u32::from(next.hp));
        next.hp = next.hp.saturating_sub(absorbed);
        let dead = next.hp == 0;
        let mana_changed = next.mana != before_mana;
        let stealth_broken = actual > 0 && next.buffs.remove(&91).is_some();

        // Equipment mirror returns a share of the damage taken; Mage Armor adds its flat hit.
        let mirror = if actual > 0 {
            crate::combat::mirror_share(actual, target_player.s.combat.mirror)
        } else {
            0
        };
        let armor = actual > 0 && next.buffs.get(&25).is_some_and(|b| now < b.until);
        if armor {
            next.buffs.remove(&25);
        }
        // (A bot has no save: its squad applies what comes back to it.)
        let returned = if bot_attacks {
            u32::from(mirror)
                + if armor {
                    u32::from(MAGE_ARMOR_FLAT_DAMAGE)
                } else {
                    0
                }
        } else {
            0
        };
        let mut reflected = if !bot_attacks && (armor || mirror > 0) {
            let mut caster_next = skills::load(&tx, attacker_account, caster.character.slot)?;
            if caster_next.hp > 0 {
                let reflect = if armor { MAGE_ARMOR_FLAT_DAMAGE } else { 0 }.saturating_add(mirror);
                let caster_actual = u32::from(reflect).min(u32::from(caster_next.hp));
                caster_next.hp = caster_next.hp.saturating_sub(reflect);
                let caster_dead = caster_next.hp == 0;
                let mut experience = None;
                if caster_dead {
                    crate::travel::clear_zone_effects(&mut caster_next, lobby.skills.as_ref());
                    // A reflection kill is the armor owner's player kill.
                    experience = crate::death::on_death(
                        &tx,
                        lobby,
                        attacker_account,
                        caster,
                        &mut caster_next,
                        crate::death::Killer::Player,
                    )?;
                }
                skills::save_in(&tx, attacker_account, caster.character.slot, &caster_next)?;
                Some(ReflectOutcome {
                    caster_next,
                    armor,
                    damage: caster_actual,
                    dead: caster_dead,
                    experience,
                    credit: KillCredit::default(),
                })
            } else {
                None
            }
        } else {
            None
        };

        let mut debuff_applied = None;
        let mut periodic_key = None;
        if dead {
            crate::travel::clear_zone_effects(&mut next, lobby.skills.as_ref());
        } else {
            if let Some(magic) = attack.magic
                && (attack.attack == 0 || actual > 0)
                && let Some((tick_amt, duration_ms)) = periodic_tick_amount(&target_player.s, magic)
            {
                periodic_key = next.track_periodic_damage(
                    magic.element,
                    skills::Periodic {
                        amount: tick_amt,
                        next: now + 2000,
                        until: now + duration_ms,
                    },
                );
            }
            if let Some((cat, skill_id, duration_ms)) = debuff
                && actual > 0
                && !next.buffs.get(&29).is_some_and(|b| now < b.until)
                && !next.buffs.get(&30).is_some_and(|b| now < b.until)
                && !(matches!(skill_id, 105520 | 106520 | 205520 | 206520)
                    && next.slowed(lobby.skills.as_ref(), now))
            {
                // Known 1453: enemy-cast slow and stun on a player roll the
                // resistance formula (Cold Wave cold, other speed/stun
                // lightning). Shock Stun keeps its fixed owner-approved stun.
                let resisted = if matches!(cat, 6 | 40 | 47) && !matches!(skill_id, 106820 | 206820)
                {
                    let index = if cat == 40 { 1 } else { 2 };
                    let resistance = target_player.s.combat.resistance[index];
                    crate::npc_magic::control_resisted(resistance, |max| next_rand(&mut seed, max))
                } else {
                    false
                };
                if !resisted {
                    crate::travel::suspend_scroll_for_debuff(
                        &mut next,
                        cat,
                        now,
                        lobby.skills.as_ref(),
                    );
                    next.buffs.insert(
                        cat,
                        skills::Buff {
                            skill: skill_id,
                            until: now + duration_ms,
                        },
                    );
                    debuff_applied = Some((cat, skill_id, duration_ms));
                }
            }
        }

        let experience = if dead {
            crate::death::on_death(
                &tx,
                lobby,
                &target_player.account,
                &target_player.s,
                &mut next,
                crate::death::Killer::Player,
            )?
        } else {
            None
        };
        // Known 1453 behavior: basic attacks (not skills) wear the victim's
        // armour by the calculated damage, not the HP actually removed.
        let armor_wear = match lobby.combat.as_ref() {
            Some(catalog) if raw_damage > 0 && !attack.skill && attack.magic.is_none() => {
                crate::durability::defence_in(
                    &tx,
                    &target_player.account,
                    target_player.s.character.slot,
                    catalog,
                    raw_damage.min(65535) as u16,
                )?
            }
            _ => None,
        };
        skills::save_in(
            &tx,
            &target_player.account,
            target_player.s.character.slot,
            &next,
        )?;

        let credit = if dead {
            credit_kill_in(
                &tx,
                &mut hub,
                attacker_account,
                caster,
                &target_player.account,
                &target_player.s,
            )?
        } else {
            KillCredit::default()
        };
        // The same kill bookkeeping for an attacker killed by Mage Armor,
        // credited to the armor owner.
        if let Some(refl) = reflected.as_mut().filter(|r| r.dead) {
            refl.credit = credit_kill_in(
                &tx,
                &mut hub,
                &target_player.account,
                &target_player.s,
                attacker_account,
                caster,
            )?;
        }

        tx.commit()?;
        Ok(HitOutcome {
            experience,
            armor_wear,
            raw_damage,
            credit,
            next,
            actual,
            dead,
            mana_changed,
            stealth_broken,
            periodic_key,
            debuff_applied,
            reflected,
            returned,
            armor,
        })
    })();

    let HitOutcome {
        next,
        actual,
        dead,
        mana_changed,
        stealth_broken,
        periodic_key,
        debuff_applied,
        reflected,
        credit,
        experience,
        armor_wear,
        raw_damage,
        returned,
        armor,
    } = match result {
        Ok(ok) => ok,
        Err(_) => return Err("The target is unavailable."),
    };

    hub.skill_refresh.insert(target_id);
    if let Some(p) = hub.players.get_mut(&target_id) {
        p.s.skills = next.clone();
    }

    // Victim HP (and MP if Mana Shield absorbed damage)
    hub.send(target_id, next.hp_packet_from(caster.player_id));
    if let Some(crate::durability::Worn {
        gear,
        packets,
        looks,
    }) = armor_wear
    {
        for packet in packets {
            hub.send(target_id, packet);
        }
        crate::durability::broadcast_looks(&mut hub, target_id, &gear, &looks);
        if let Some(catalog) = lobby.combat.as_ref() {
            let mut worn = target_player.s.clone();
            worn.equipment = gear;
            worn.skills = next.clone();
            crate::durability::refresh(&mut worn, catalog, lobby.skills.as_ref());
            if (worn.combat.attack, worn.combat.defence)
                != (
                    target_player.s.combat.attack,
                    target_player.s.combat.defence,
                )
            {
                hub.send(target_id, crate::inventory::attributes(&worn.combat, 2));
            }
            if let Some(p) = hub.players.get_mut(&target_id) {
                p.s.equipment = worn.equipment;
                p.s.base_combat = worn.base_combat;
                p.s.combat = worn.combat;
            }
        }
        hub.refresh.insert(target_id);
    }
    if mana_changed {
        hub.send(target_id, next.mana_packet());
    }
    if let Some(key) = periodic_key {
        hub.periodic_sources
            .insert((target_id, key), caster.player_id);
        hub.send(target_id, vec![0x5e, 2, skills::damage_status(key), 1]);
    }
    if let Some((category, skill_id, duration_ms)) = debuff_applied {
        let mut effect = skills::effect(skill_id, caster.player_id);
        effect[8..10].copy_from_slice(&target_id.to_le_bytes());
        effect[12..14].copy_from_slice(&1u16.to_le_bytes());
        let duration_s = (duration_ms / 1000).min(32767) as u16;
        effect[16..18].copy_from_slice(&duration_s.to_le_bytes());
        if let Some(row) = lobby
            .skills
            .as_ref()
            .and_then(|c| c.effects.get(&(4, skill_id)))
        {
            let speed = combat::integer(row, 5).clamp(0, 200) as u16;
            effect[20..22].copy_from_slice(&speed.to_le_bytes());
        }
        // The 1453 client freezes itself only if its own roll on this effect
        // succeeds (Shock Stun: 50%). Each extra copy is another roll, so
        // STUN_ROLLS copies make the client agree with the server's stun (about
        // 97% for Shock Stun; less for mage lightning, whose client roll is
        // lower); if it still moves, the server stun ends (0x06).
        let copies = if category == 47 { STUN_ROLLS } else { 1 };
        for _ in 1..copies {
            hub.send(target_id, effect.clone());
        }
        hub.send(target_id, effect);
        if category == 20 {
            hub.send(target_id, vec![0x5e, 2, 4, 1]);
        }
        if matches!(category, 6 | 40 | 47) {
            hub.send(target_id, vec![0x5e, 2, 3, 1]);
        }
        if category == 47 {
            let mut stop_pkt = vec![0x06];
            stop_pkt.extend(target_id.to_le_bytes());
            stop_pkt.extend(target_player.s.position.x.to_le_bytes());
            stop_pkt.extend(target_player.s.position.z.to_le_bytes());
            stop_pkt.extend(target_player.s.position.y.to_le_bytes());
            stop_pkt.extend(0u16.to_le_bytes());
            stop_pkt.push(0);
            hub.broadcast_visual(target_id, None, None, &stop_pkt);
        }
    }
    if stealth_broken {
        hub.send(target_id, vec![0x31, 5, 91]);
        crate::magic::visibility(lobby, &target_player.s, false);
    }
    if returned > 0 {
        if armor {
            hub.send(target_id, vec![0x31, 5, 25]);
        }
        let mut blow = BotBlow::new(caster.player_id, target_id);
        blow.damage = returned;
        hub.events.bot_blows.push(blow);
    }
    if let Some(refl) = reflected {
        if refl.armor {
            hub.send(target_id, vec![0x31, 5, 25]);
        }
        hub.skill_refresh.insert(caster.player_id);
        if let Some(p) = hub.players.get_mut(&caster.player_id) {
            p.s.skills = refl.caster_next.clone();
        }
        hub.send(caster.player_id, refl.caster_next.hp_packet_from(target_id));
        let refl_delta = -(refl.damage.min(32767) as i16);
        let mut target_refl_hp = target_hp::packet(
            caster.player_id,
            u32::from(refl.caster_next.max_hp),
            u32::from(refl.caster_next.hp),
        );
        target_refl_hp[12..14].copy_from_slice(&refl_delta.to_le_bytes());
        hub.send(target_id, target_refl_hp);
        hub.notify_target_hp(
            caster.player_id,
            target_id,
            u32::from(refl.caster_next.max_hp),
            u32::from(refl.caster_next.hp),
        );
        if refl.dead {
            hub.player_died(caster.player_id);
        }
        if let Some(changed) = refl.experience {
            let level = changed.progress.level != caster.progress.level;
            if let Some(p) = hub.players.get_mut(&caster.player_id) {
                crate::death::adopt(&mut p.s, &changed);
            }
            hub.progress_refresh.insert(caster.player_id);
            hub.send(caster.player_id, crate::death::packet(level, &changed));
        }
        apply_kill_credit(&mut hub, target_id, refl.credit);
    }

    // TargetHP bar & personal damage log for attacker; delta 0 for bystanders
    let delta = -(actual.min(32767) as i16);
    let mut attacker_hp_pkt =
        target_hp::packet(target_id, u32::from(next.max_hp), u32::from(next.hp));
    attacker_hp_pkt[12..14].copy_from_slice(&delta.to_le_bytes());
    hub.send(caster.player_id, attacker_hp_pkt);
    hub.notify_target_hp(
        target_id,
        caster.player_id,
        u32::from(next.max_hp),
        u32::from(next.hp),
    );

    if dead {
        hub.player_died(target_id);
    }
    if let Some(changed) = experience {
        let level = changed.progress.level != target_player.s.progress.level;
        if let Some(p) = hub.players.get_mut(&target_id) {
            crate::death::adopt(&mut p.s, &changed);
        }
        hub.progress_refresh.insert(target_id);
        hub.send(target_id, crate::death::packet(level, &changed));
    }
    apply_kill_credit(&mut hub, caster.player_id, credit);

    Ok(Hit {
        damage: actual,
        dead,
        wear: raw_damage,
    })
}

/// Known 1453 server share of curses a Curse Refraction holder sends back.
const CURSE_REFLECT_PERCENT: u32 = 25;

enum CurseOutcome {
    Applied(Box<(skills::State, combat::Stats, bool)>),
    Blocked,
    Reflect,
}

/// Writes one curse into `victim`'s save. Counter Curse blocks it; Curse
/// Refraction blocks it too, but when `reflect_roll` (0-99) falls below the
/// reflect share and reflection is allowed the caller must send it back.
#[allow(clippy::too_many_arguments)]
fn apply_curse(
    lobby: &Lobby,
    db: &mut rusqlite::Connection,
    victim: &crate::social::Player,
    category: u8,
    skill_id: u32,
    duration_ms: u64,
    now: u64,
    reflect_roll: Option<u32>,
) -> anyhow::Result<CurseOutcome> {
    let tx = db.transaction()?;
    let mut next = skills::load(&tx, &victim.account, victim.s.character.slot)?;
    if next.hp == 0 {
        anyhow::bail!("The target is dead.");
    }
    if next.buffs.get(&30).is_some_and(|b| now < b.until)
        && reflect_roll.is_some_and(|roll| roll < CURSE_REFLECT_PERCENT)
    {
        return Ok(CurseOutcome::Reflect);
    }
    if next.buffs.get(&29).is_some_and(|b| now < b.until)
        || next.buffs.get(&30).is_some_and(|b| now < b.until)
    {
        return Ok(CurseOutcome::Blocked);
    }
    crate::travel::suspend_scroll_for_debuff(&mut next, category, now, lobby.skills.as_ref());
    next.buffs.insert(
        category,
        skills::Buff {
            skill: skill_id,
            until: now + duration_ms,
        },
    );
    // Source Marking, and the area selection of Smoke Screen (known 1453 area
    // Type 4 casts strip enemy-nation stealth), expose the target.
    let stealth_broken = matches!(category, 20 | 26) && next.buffs.remove(&91).is_some();
    let stats = utility::effective(
        &victim.s,
        &next,
        lobby.skills.as_ref(),
        lobby.combat.as_ref(),
    );
    if matches!(category, 1 | 7) {
        next.set_limits(stats.hp, stats.mp);
    }
    skills::save_in(&tx, &victim.account, victim.s.character.slot, &next)?;
    tx.commit()?;
    Ok(CurseOutcome::Applied(Box::new((
        next,
        stats,
        stealth_broken,
    ))))
}

/// Known 1453 area Type 4 casts strip the stealth of every enemy-nation player
/// they select, whatever the curse category or whether it then lands.
pub(crate) fn strip_area_stealth(lobby: &Lobby, targets: &[u16]) {
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    for &id in targets {
        let Some(player) = hub.players.get(&id).cloned() else {
            continue;
        };
        if !player.s.skills.buffs.contains_key(&91) {
            continue;
        }
        let stripped = (|| -> rusqlite::Result<Option<skills::State>> {
            let tx = db.transaction()?;
            let mut next = skills::load(&tx, &player.account, player.s.character.slot)?;
            if next.buffs.remove(&91).is_none() {
                return Ok(None);
            }
            skills::save_in(&tx, &player.account, player.s.character.slot, &next)?;
            tx.commit()?;
            Ok(Some(next))
        })();
        if let Ok(Some(next)) = stripped {
            hub.skill_refresh.insert(id);
            if let Some(p) = hub.players.get_mut(&id) {
                p.s.skills = next;
            }
            hub.send(id, vec![0x31, 5, 91]);
            crate::magic::visibility(lobby, &player.s, false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn curse_player(
    lobby: &Lobby,
    caster: &Session,
    target_id: u16,
    origin: Position,
    range: f32,
    category: u8,
    skill_id: u32,
    duration_ms: u64,
    charge: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let mut seed = skills::now_ms() ^ (u64::from(target_id) << 32) ^ u64::from(caster.player_id);
    let roll = next_rand(&mut seed, 99);
    curse_player_roll(
        lobby,
        caster,
        target_id,
        origin,
        range,
        category,
        skill_id,
        duration_ms,
        roll,
        charge,
    )
}

/// `reflect_roll` is the 0-99 Curse Refraction roll: known 1453 server
/// behavior reflects the whole curse onto the caster 25% of the time and blocks
/// it otherwise. A caster protected by Counter Curse or Curse Refraction blocks
/// the reflected curse, so it is never reflected twice.
#[allow(clippy::too_many_arguments)]
pub(crate) fn curse_player_roll(
    lobby: &Lobby,
    caster: &Session,
    target_id: u16,
    origin: Position,
    range: f32,
    category: u8,
    skill_id: u32,
    duration_ms: u64,
    reflect_roll: u32,
    charge: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if !is_player_id(target_id) {
        return Err("Unknown combat target.");
    }
    {
        let hub = lobby.social.lock().unwrap();
        let target = opponent(&hub, target_id).ok_or("Unknown combat target.")?;
        if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, target) {
            return Err("You cannot curse this player here.");
        }
        if pvp_distance_meters(caster, origin, target, false, std::time::Instant::now())
            > range + 4.5
        {
            return Err("The target is too far away.");
        }
    }
    charge()?;

    let now = skills::now_ms();
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    if fighting_bot(&hub, target_id).is_some() {
        // (Stuns and slows hold a bot; the other curses do nothing to it.)
        hub.events
            .bot_blows
            .push(BotBlow::new(target_id, caster.player_id).cursed(category, now + duration_ms));
        return Ok(());
    }
    let Some(target_player) = hub.players.get(&target_id).cloned() else {
        return Err("The target is no longer online.");
    };
    if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, &target_player.s) {
        return Err("You cannot curse this player here.");
    }
    let mut victim_id = target_id;
    let mut victim = target_player;
    let mut result = apply_curse(
        lobby,
        &mut db,
        &victim,
        category,
        skill_id,
        duration_ms,
        now,
        Some(reflect_roll),
    );
    if matches!(result, Ok(CurseOutcome::Reflect)) {
        // The caster becomes the target; a protected caster just blocks it.
        let Some(own) = hub.players.get(&caster.player_id).cloned() else {
            return Ok(());
        };
        victim_id = caster.player_id;
        victim = own;
        result = apply_curse(
            lobby,
            &mut db,
            &victim,
            category,
            skill_id,
            duration_ms,
            now,
            None,
        );
    }

    let Ok(applied) = result else {
        return Err("Unable to apply curse.");
    };
    if let CurseOutcome::Applied(applied) = applied {
        let (next, stats, stealth_broken) = *applied;
        let target_id = victim_id;
        let target_player = victim;
        hub.skill_refresh.insert(target_id);
        if let Some(p) = hub.players.get_mut(&target_id) {
            p.s.skills = next.clone();
            p.s.combat = stats;
        }
        let mut effect = skills::effect(skill_id, caster.player_id);
        effect[8..10].copy_from_slice(&target_id.to_le_bytes());
        effect[12..14].copy_from_slice(&1u16.to_le_bytes());
        let duration_s = (duration_ms / 1000).min(32767) as u16;
        effect[16..18].copy_from_slice(&duration_s.to_le_bytes());
        hub.send(target_id, effect);
        hub.send(target_id, next.hp_packet(0));
        hub.send(target_id, crate::inventory::attributes(&stats, 2));
        if stealth_broken {
            hub.send(target_id, vec![0x31, 5, 91]);
            crate::magic::visibility(lobby, &target_player.s, false);
        }
        if category == 32 {
            let rh = user_look_change(target_id, 6, 0, 0);
            hub.broadcast_visual(target_id, None, Some(target_id), &rh);
            hub.send(target_id, rh);
            let lh_item = target_player.s.equipment[8];
            if lh_item.id != 0 && !is_shield(lobby.combat.as_ref(), lh_item.id) {
                let lh = user_look_change(target_id, 8, 0, 0);
                hub.broadcast_visual(target_id, None, Some(target_id), &lh);
                hub.send(target_id, lh);
            }
        }
    }
    Ok(())
}

pub(crate) fn drain_player_mana(
    lobby: &Lobby,
    caster: &Session,
    target_id: u16,
    origin: Position,
    range: f32,
    amount: u16,
    charge: impl FnOnce() -> Result<(), &'static str>,
) -> Result<u32, &'static str> {
    if !is_player_id(target_id) {
        return Err("Unknown combat target.");
    }
    {
        let hub = lobby.social.lock().unwrap();
        let target = opponent(&hub, target_id).ok_or("Unknown combat target.")?;
        if !sees(&hub, caster.player_id, target_id) || !is_hostile(&hub, caster, target) {
            return Err("You cannot attack this player here.");
        }
        if pvp_distance_meters(caster, origin, target, false, std::time::Instant::now())
            > range + 4.5
        {
            return Err("The target is too far away.");
        }
    }
    charge()?;
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    if fighting_bot(&hub, target_id).is_some() {
        return Ok(0);
    }
    let Some(target_player) = hub.players.get(&target_id).cloned() else {
        return Err("The target is no longer online.");
    };
    let result = (|| -> anyhow::Result<(skills::State, u32)> {
        let tx = db.transaction()?;
        let mut next = skills::load(&tx, &target_player.account, target_player.s.character.slot)?;
        if next.hp == 0 {
            anyhow::bail!("The target is dead.");
        }
        let before = next.mana;
        next.mana = next.mana.saturating_sub(amount);
        let drained = u32::from(before - next.mana);
        skills::save_in(
            &tx,
            &target_player.account,
            target_player.s.character.slot,
            &next,
        )?;
        tx.commit()?;
        Ok((next, drained))
    })();
    let Ok((next, drained)) = result else {
        return Err("Unable to drain target mana.");
    };
    hub.skill_refresh.insert(target_id);
    if let Some(p) = hub.players.get_mut(&target_id) {
        p.s.skills = next.clone();
    }
    hub.send(target_id, next.mana_packet());
    Ok(drained)
}

/// Exceed Break uses the supplied 1453 50% roll and the original tooltip's
/// armor-only 1,000 durability amount.
pub(crate) fn break_armor(lobby: &Lobby, target_id: u16, amount: u16) {
    break_armor_on_roll(lobby, target_id, amount, skills::now_ms());
}

/// Armor slots: helmet(1), pauldron(4), pads(10), gauntlets(12), boots(13).
const ARMOR_SLOTS: [usize; 5] = [1, 4, 10, 12, 13];

fn break_armor_on_roll(lobby: &Lobby, target_id: u16, amount: u16, roll: u64) {
    if !is_player_id(target_id) || roll.is_multiple_of(2) {
        return;
    }
    wear_armor(lobby, target_id, amount, |gear| {
        let equipped: Vec<usize> = ARMOR_SLOTS
            .into_iter()
            .filter(|&s| gear[s].id != 0 && gear[s].durability > 0)
            .collect();
        if equipped.is_empty() {
            return Vec::new();
        }
        vec![equipped[(roll as usize / 2) % equipped.len()]]
    });
}

/// Known 1453 acid items (`ItemWoreOut(ACID_ALL)`): every worn, unbroken
/// armor piece loses `amount` durability.
pub(crate) fn acid_armor(lobby: &Lobby, target_id: u16, amount: u16) {
    if !is_player_id(target_id) {
        return;
    }
    wear_armor(lobby, target_id, amount, |gear| {
        ARMOR_SLOTS
            .into_iter()
            .filter(|&s| gear[s].id != 0 && gear[s].durability > 0)
            .collect()
    });
}

/// Reduces the durability of the armor slots picked by `select`, saving the
/// target's gear atomically and refreshing looks, attributes and durability.
fn wear_armor(
    lobby: &Lobby,
    target_id: u16,
    amount: u16,
    select: impl FnOnce(&[crate::starter::Item]) -> Vec<usize>,
) {
    let mut db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    let Some(target_player) = hub.players.get(&target_id).cloned() else {
        return;
    };
    let Ok(tx) = db.transaction() else {
        return;
    };
    let Ok(mut gear) =
        crate::starter::equipment(&tx, &target_player.account, target_player.s.character.slot)
    else {
        return;
    };
    let slots = select(&gear);
    if slots.is_empty() {
        return;
    }
    let before = gear;
    let mut worn = Vec::new();
    for slot in slots {
        let next_dur = gear[slot].durability.saturating_sub(amount);
        if tx
            .execute(
                "UPDATE character_equipment SET durability=?1 WHERE account=?2 AND slot=?3 AND equipment_slot=?4 AND item_id=?5",
                params![next_dur, &target_player.account, target_player.s.character.slot, slot as u8, gear[slot].id],
            )
            .is_ok_and(|rows| rows == 1)
        {
            gear[slot].durability = next_dur;
            worn.push((slot, next_dur));
        } else {
            return;
        }
    }
    if tx.commit().is_err() {
        return;
    }
    if let Some(items) = lobby.combat.as_ref() {
        let looks = crate::durability::look_changes(items, &before, &gear);
        crate::durability::broadcast_looks(&mut hub, target_id, &gear, &looks);
    }
    let attr_pkt = hub.players.get_mut(&target_id).map(|p| {
        p.s.equipment = gear;
        if let Some(items) = lobby.combat.as_ref()
            && let Ok(mut base) = items.calculate(&p.s.character, &p.s.progress, &p.s.equipment)
        {
            base.weight = base.weight.saturating_add(items.bag_weight(&p.s.inventory));
            p.s.base_combat = base;
        }
        p.s.combat = utility::effective(
            &p.s,
            &p.s.skills,
            lobby.skills.as_ref(),
            lobby.combat.as_ref(),
        );
        crate::inventory::attributes(&p.s.combat, 2)
    });
    if let Some(pkt) = attr_pkt {
        hub.send(target_id, pkt);
    }
    hub.refresh.insert(target_id);
    for (slot, durability) in worn {
        let mut dur_pkt = vec![0x38, slot as u8];
        dur_pkt.extend(durability.to_le_bytes());
        hub.send(target_id, dur_pkt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        characters::{Character, CreationRules},
        social,
        world_entry::Bootstrap,
    };
    use rusqlite::Connection;
    use std::sync::Arc;

    fn test_lobby() -> Arc<Lobby> {
        Arc::new(
            Lobby::new(
                Connection::open_in_memory().unwrap(),
                CreationRules::fixture(),
                Bootstrap { next_level_exp: 50 },
            )
            .unwrap(),
        )
    }

    fn spawn(
        lobby: &Lobby,
        account: &str,
        name: &str,
        nation: u8,
        zone: u8,
        x: u16,
        z: u16,
    ) -> Session {
        let (race, class) = if nation == 1 { (1, 106) } else { (11, 206) };
        let ch = Character {
            slot: 0,
            name: name.into(),
            race,
            class,
            face: 0,
            hair: 0,
            stats: [60; 5],
        };
        {
            let mut db = lobby.db.lock().unwrap();
            crate::characters::ensure_account(&db, account).unwrap();
            crate::characters::set_nation(&db, account, nation).unwrap();
            assert_eq!(crate::characters::create(&mut db, account, &ch).unwrap(), 0);
        }
        let mut s = Session::new(ch).unwrap();
        s.entered = true;
        s.position = Position { zone, x, z, y: 0 };
        s.skills.hp = 500;
        s.skills.max_hp = 500;
        s.combat.attack = 1000;
        s.combat.defence = 200;
        s.combat.hit_rate = 100.0;
        s.combat.evasion = 10.0;
        s.combat.range = 2.0;
        skills::save(&lobby.db.lock().unwrap(), account, 0, &s.skills).unwrap();
        social::synchronize(lobby, account, &mut s);
        s
    }

    #[test]
    fn skill_rolls_follow_known_hit_types() {
        let hit = |rate, relative| monsters::SkillHit { rate, relative };
        let mut seed = 7u64;
        let landed = |h, acc, ev, seed: &mut u64| {
            (0..1000).filter(|_| skill_lands(h, acc, ev, seed)).count()
        };
        // Non-relative: the table percentage, ignoring accuracy and evasion.
        assert_eq!(landed(hit(0, false), Some(1e6), Some(1.0), &mut seed), 0);
        assert_eq!(
            landed(hit(101, false), Some(0.0), Some(1e6), &mut seed),
            1000
        );
        let half = landed(hit(50, false), None, None, &mut seed);
        assert!((400..=600).contains(&half), "{half}");
        // Relative: Concentration (infinite accuracy) and missing data always land.
        assert_eq!(
            landed(hit(0, true), Some(f32::INFINITY), Some(5.0), &mut seed),
            1000
        );
        assert_eq!(landed(hit(100, true), None, Some(5.0), &mut seed), 1000);
        // Strong evasion lowers the chance to the 50% floor tier; high accuracy rarely misses.
        let floor = landed(hit(100, true), Some(1.0), Some(1000.0), &mut seed);
        assert!((400..=600).contains(&floor), "{floor}");
        assert!(landed(hit(100, true), Some(1000.0), Some(1.0), &mut seed) > 950);
        // The skill's own rate scales the ratio.
        assert!(landed(hit(10, true), Some(1.0), Some(1.0), &mut seed) < 700);
    }

    #[test]
    fn area_curse_selection_strips_enemy_stealth_and_notifies_observers() {
        let lobby = test_lobby();
        let _caster = spawn(&lobby, "sa", "StealthCaster", 1, 71, 5000, 5000);
        let mut b = spawn(&lobby, "sb", "StealthVictim", 2, 71, 5005, 5000);
        b.skills.buffs.insert(
            91,
            skills::Buff {
                skill: 107725,
                until: skills::now_ms() + 60_000,
            },
        );
        skills::save(&lobby.db.lock().unwrap(), "sb", 0, &b.skills).unwrap();
        social::synchronize(&lobby, "sb", &mut b);
        let _ = lobby.social.lock().unwrap().take_queue(b.player_id);
        strip_area_stealth(&lobby, &[b.player_id]);
        assert!(
            !skills::load(&lobby.db.lock().unwrap(), "sb", 0)
                .unwrap()
                .buffs
                .contains_key(&91)
        );
        {
            let hub = lobby.social.lock().unwrap();
            assert!(!hub.players[&b.player_id].s.skills.buffs.contains_key(&91));
            assert!(hub.skill_refresh.contains(&b.player_id));
        }
        let q = lobby.social.lock().unwrap().take_queue(b.player_id);
        assert!(q.contains(&vec![0x31, 5, 91]));
        // Repeating, or naming an unknown player, is harmless.
        strip_area_stealth(&lobby, &[b.player_id, 9999]);
    }

    #[test]
    fn killing_basic_hit_wears_armour_by_calculated_damage_and_shows_damaged_look() {
        let game = reko_common::game_dir();
        let rules = std::path::Path::new("../../logs/reference-coefficients.csv");
        if !game.join("Data/item_org_us.tbl").exists() || !rules.exists() {
            return;
        }
        let mut lobby = Lobby::new(
            Connection::open_in_memory().unwrap(),
            CreationRules::fixture(),
            Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        lobby.combat = Some(crate::combat::Catalog::load(&game, rules).unwrap());
        let mut a = spawn(&lobby, "wa", "WearAttacker", 1, 71, 5000, 5000);
        // Concentration never misses, so the 1453 hit roll cannot skip the kill.
        a.skills.buffs.insert(
            9,
            skills::Buff {
                skill: 108775,
                until: skills::now_ms() + 60_000,
            },
        );
        let b = spawn(&lobby, "wd", "WearDefender", 2, 71, 5010, 5000);
        let catalog = lobby.combat.as_ref().unwrap();
        let cap = 201003001;
        let max = crate::durability::maximum(catalog, cap).unwrap();
        // Lowest durability still drawn normally: any wear shows soft dust.
        let normal = (u32::from(max) * 71).div_ceil(100) as u16;
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('wd',0,1,?1,?2)",
                params![cap, normal],
            )
            .unwrap();
            let mut state = skills::load(&db, "wd", 0).unwrap();
            state.hp = 1;
            skills::save(&db, "wd", 0, &state).unwrap();
        }
        let _ = lobby.social.lock().unwrap().take_queue(a.player_id);
        let attack = monsters::Attack {
            position: a.position,
            range: 20.0,
            attack: 1000,
            percent: 100,
            extra: 0,
            skill: false,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let hit = hit_player(&lobby, "wa", &a, b.player_id, attack, true, None, || Ok(())).unwrap();
        assert!(
            hit.dead && hit.damage == 1,
            "the killing hit removes the last HP"
        );
        // Known 1453 behavior: wear uses the calculated damage, not the 1 HP removed.
        let worn = (f64::from(hit.wear) / 10.0).sqrt() as u16;
        assert!(
            worn >= 1,
            "calculated damage {} must wear the armour",
            hit.wear
        );
        let gear = crate::starter::equipment(&lobby.db.lock().unwrap(), "wd", 0).unwrap();
        assert_eq!(gear[1].durability, normal - worn);
        let durability = gear[1].durability;
        let aq = lobby.social.lock().unwrap().take_queue(a.player_id);
        assert!(
            aq.contains(&user_look_change(b.player_id, 1, cap, durability)),
            "nearby players see the damaged helmet"
        );
        let bq = lobby.social.lock().unwrap().take_queue(b.player_id);
        assert!(
            !bq.iter().any(|p| p.first() == Some(&0x2d)),
            "the native client ignores its own look change; it is not sent"
        );
    }

    #[test]
    fn binding_deals_raw_table_damage_to_hostile_players_only() {
        let lobby = test_lobby();
        let a = spawn(&lobby, "ba", "BindAttacker", 1, 71, 5000, 5000);
        let b = spawn(&lobby, "bd", "BindDefender", 2, 71, 5005, 5000);
        let c = spawn(&lobby, "bf", "BindFriend", 1, 71, 5005, 5001);
        let attack = crate::magic::provoke_damage(a.position, 22.0);
        let hit = hit_player(
            &lobby,
            "ba",
            &a,
            b.player_id,
            attack,
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(hit.damage, 10);
        assert!(!hit.dead);
        let attack = crate::magic::provoke_damage(a.position, 22.0);
        assert!(
            hit_player(
                &lobby,
                "ba",
                &a,
                c.player_id,
                attack,
                false,
                None,
                || Ok(())
            )
            .is_err()
        );
    }

    #[test]
    fn curse_refraction_reflects_a_quarter_of_curses_and_blocks_the_rest() {
        let lobby = test_lobby();
        let a = spawn(&lobby, "ca", "CurseCaster", 1, 71, 5000, 5000);
        let b = spawn(&lobby, "cb", "CurseHolder", 2, 71, 5005, 5000);
        let protect = |account: &str, id: u16, category: u8| {
            let db = lobby.db.lock().unwrap();
            let mut state = skills::load(&db, account, 0).unwrap();
            state.buffs.insert(
                category,
                skills::Buff {
                    skill: 112688,
                    until: skills::now_ms() + 60_000,
                },
            );
            skills::save(&db, account, 0, &state).unwrap();
            lobby
                .social
                .lock()
                .unwrap()
                .players
                .get_mut(&id)
                .unwrap()
                .s
                .skills = state;
        };
        let has = |account: &str, category: u8| {
            let db = lobby.db.lock().unwrap();
            skills::load(&db, account, 0)
                .unwrap()
                .buffs
                .contains_key(&category)
        };
        protect("cb", b.player_id, 30);
        let cast = |roll: u32| {
            curse_player_roll(
                &lobby,
                &a,
                b.player_id,
                a.position,
                10.0,
                2,
                112703,
                5000,
                roll,
                || Ok(()),
            )
            .unwrap();
        };
        // Roll 25-99: blocked, nothing lands on either side.
        cast(25);
        assert!(!has("cb", 2) && !has("ca", 2));
        // Roll 0-24: the whole curse lands on the caster, not the holder.
        cast(24);
        assert!(has("ca", 2) && !has("cb", 2));
        assert!(
            lobby.social.lock().unwrap().players[&a.player_id]
                .s
                .skills
                .buffs
                .contains_key(&2)
        );
        // A caster holding Curse Refraction (or Counter Curse) blocks the
        // reflected curse: never reflected twice.
        {
            let db = lobby.db.lock().unwrap();
            let mut state = skills::load(&db, "ca", 0).unwrap();
            state.buffs.clear();
            skills::save(&db, "ca", 0, &state).unwrap();
        }
        protect("ca", a.player_id, 30);
        cast(0);
        assert!(!has("ca", 2) && !has("cb", 2));
    }

    #[test]
    fn exceed_break_roll_updates_the_persisted_armor_and_native_durability_packet() {
        let lobby = test_lobby();
        let defender = spawn(&lobby, "armor", "ArmorTarget", 2, 48, 1900, 1900);
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('armor',0,4,210001008,3500)",
                [],
            )
            .unwrap();
        break_armor_on_roll(&lobby, defender.player_id, 1000, 0);
        break_armor_on_roll(&lobby, defender.player_id, 1000, 1);
        let gear = crate::starter::equipment(&lobby.db.lock().unwrap(), "armor", 0).unwrap();
        assert_eq!(gear[4].durability, 2500);
        let packets = lobby.social.lock().unwrap().take_queue(defender.player_id);
        assert!(packets.contains(&vec![0x38, 4, 0xc4, 0x09]));
    }

    #[test]
    fn acid_wears_every_unbroken_armor_piece_and_skips_weapons_and_broken_gear() {
        let lobby = test_lobby();
        let defender = spawn(&lobby, "acid", "AcidTarget", 2, 48, 1900, 1900);
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('acid',0,4,210001008,3500);
                 INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('acid',0,1,210001008,500);
                 INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('acid',0,10,210001008,0);
                 INSERT INTO character_equipment(account,slot,equipment_slot,item_id,durability) VALUES ('acid',0,6,110110001,900);",
            )
            .unwrap();
        acid_armor(&lobby, defender.player_id, 2000);
        let gear = crate::starter::equipment(&lobby.db.lock().unwrap(), "acid", 0).unwrap();
        assert_eq!(gear[4].durability, 1500);
        assert_eq!(gear[1].durability, 0, "saturates at zero");
        assert_eq!(gear[10].durability, 0);
        assert_eq!(gear[6].durability, 900, "weapons are untouched");
        let packets = lobby.social.lock().unwrap().take_queue(defender.player_id);
        assert!(packets.contains(&vec![0x38, 4, 0xdc, 0x05]));
        assert!(packets.contains(&vec![0x38, 1, 0, 0]));
        assert!(!packets.iter().any(|p| p.starts_with(&[0x38, 10])));
        // Monsters and unknown ids are ignored.
        acid_armor(&lobby, 10000, 2000);
    }

    #[test]
    fn blooding_uses_its_full_duration_total_and_poison_arrows_have_distinct_ticks() {
        let lobby = test_lobby();
        let target = spawn(&lobby, "victim", "Target", 2, 48, 1900, 1900);
        let mut magic = monsters::MagicDamage {
            element: 4,
            first: 0,
            over_time: 1000,
            duration: 20,
            charisma: 60,
            bonus: 0,
            raw_over_time: true,
            raw_first: false,
        };
        assert_eq!(periodic_tick_amount(&target, magic), Some((-100, 20_000)));
        magic.element = 6;
        magic.raw_over_time = false;
        let amounts: Vec<_> = [232, 463, 691]
            .into_iter()
            .map(|amount| {
                magic.over_time = amount;
                periodic_tick_amount(&target, magic).unwrap().0
            })
            .collect();
        assert!(amounts.windows(2).all(|two| two[0] > two[1]));
        let mut state = skills::State::default();
        for amount in amounts {
            let key = state
                .track_periodic_damage(
                    6,
                    skills::Periodic {
                        amount,
                        next: 2000,
                        until: 20_000,
                    },
                )
                .unwrap();
            assert_eq!(skills::damage_status(key), 2);
        }
        assert_eq!(state.tick_periodic(2000).len(), 3);
    }

    #[test]
    fn party_np_share_follows_the_1453_divide_formula() {
        assert_eq!(party_share(64, 2), 34);
        assert_eq!(party_share(64, 8), 22);
        assert_eq!(party_share(32, 2), 22);
        assert_eq!(party_share(32, 8), 10);
        assert_eq!(party_share(16, 3), 14);
        assert_eq!(party_share(0, 2), 0);
    }

    fn loyalty(lobby: &Lobby, account: &str) -> u32 {
        quest_rewards::load(&lobby.db.lock().unwrap(), account, 0)
            .unwrap()
            .loyalty
    }

    #[test]
    fn periodic_kills_credit_zone_np_party_shares_and_bdw_like_direct_kills() {
        let lobby = test_lobby();
        // Ardream solo kill by damage over time: +32 / -25.
        let k = spawn(&lobby, "ark", "ArKiller", 1, 72, 5000, 5000);
        let v = spawn(&lobby, "arv", "ArVictim", 2, 72, 5010, 5000);
        credit_periodic_kill(&lobby, k.player_id, "arv", &v);
        assert_eq!((loyalty(&lobby, "ark"), loyalty(&lobby, "arv")), (332, 275));
        {
            let hub = lobby.social.lock().unwrap();
            assert_eq!(hub.players[&k.player_id].s.rewards.loyalty, 332);
            assert!(hub.progress_refresh.contains(&k.player_id));
            assert!(hub.progress_refresh.contains(&v.player_id));
        }
        // A killer who left the victim's zone is no longer credited.
        let mut gone = v.clone();
        gone.position.zone = 71;
        credit_periodic_kill(&lobby, k.player_id, "arv", &gone);
        assert_eq!(loyalty(&lobby, "ark"), 332);

        // Colony Zone party: the three members in the killer's zone count
        // (base 64 -> 32 each); the dead one gets nothing, a member in another
        // zone neither counts nor shares, and the victim loses the full 50.
        let pk = spawn(&lobby, "pk", "PartyKiller", 1, 71, 5000, 5000);
        let near = spawn(&lobby, "pnear", "PartyNear", 1, 71, 4000, 4000);
        let far = spawn(&lobby, "pfar", "PartyFar", 1, 21, 3000, 3000);
        let mut dead = spawn(&lobby, "pdead", "PartyDead", 1, 71, 5000, 5000);
        dead.skills.hp = 0;
        social::synchronize(&lobby, "pdead", &mut dead);
        let pv = spawn(&lobby, "pv", "PartyVictim", 2, 71, 5010, 5000);
        lobby.social.lock().unwrap().parties.insert(
            pk.player_id,
            vec![pk.player_id, near.player_id, far.player_id, dead.player_id],
        );
        credit_periodic_kill(&lobby, pk.player_id, "pv", &pv);
        assert_eq!(
            ["pk", "pnear", "pfar", "pdead", "pv"].map(|a| loyalty(&lobby, a)),
            [332, 332, 300, 300, 250]
        );
        {
            let hub = lobby.social.lock().unwrap();
            assert!(hub.progress_refresh.contains(&near.player_id));
            assert!(!hub.progress_refresh.contains(&far.player_id));
        }

        // Border Defence War room: half of Ardream (+16 / -12) and the kill score.
        let mut bk = spawn(&lobby, "bk", "BdwKiller", 1, 84, 100, 100);
        let mut bv = spawn(&lobby, "bv", "BdwVictim", 2, 84, 110, 100);
        bk.event_room = 3;
        bv.event_room = 3;
        social::synchronize(&lobby, "bk", &mut bk);
        social::synchronize(&lobby, "bv", &mut bv);
        credit_periodic_kill(&lobby, bk.player_id, "bv", &bv);
        assert_eq!((loyalty(&lobby, "bk"), loyalty(&lobby, "bv")), (316, 288));
        assert_eq!(
            lobby.social.lock().unwrap().events.bdw_kills,
            [crate::events::BdwKill {
                room: 3,
                nation: 1,
                killer: "BdwKiller".into(),
                victim: "BdwVictim".into(),
            }]
        );

        // A victim without NP gives none.
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE character_quest_rewards SET loyalty=0 WHERE account='bv'",
                [],
            )
            .unwrap();
        credit_periodic_kill(&lobby, bk.player_id, "bv", &bv);
        assert_eq!((loyalty(&lobby, "bk"), loyalty(&lobby, "bv")), (316, 0));
    }

    /// A bot's session as the hub holds it.
    fn bot(lobby: &Lobby, like: &Session, id: u16, room: u16, x: u16) -> Session {
        let mut s = like.clone();
        s.player_id = id;
        s.character.name = format!("Bot{id}");
        s.position.x = x;
        s.event_room = room;
        s.skills.hp = 500;
        s.skills.max_hp = 500;
        let session = s.clone();
        let mut hub = lobby.social.lock().unwrap();
        hub.hunters.insert(id, crate::hunt_bot::Hunter { session });
        s
    }

    #[test]
    fn players_fight_bots_in_their_room_of_the_war_and_in_the_open_war_zones() {
        let lobby = test_lobby();
        let mut k = spawn(&lobby, "wk", "WarKarus", 1, 84, 1000, 1000);
        let mut e = spawn(&lobby, "we", "WarElmo", 2, 84, 1010, 1000);
        for (account, s) in [("wk", &mut k), ("we", &mut e)] {
            s.event_room = 3;
            // Concentration: the hits land.
            s.skills.buffs.insert(
                9,
                skills::Buff {
                    skill: 108775,
                    until: skills::now_ms() + 60_000,
                },
            );
            skills::save(&lobby.db.lock().unwrap(), account, 0, &s.skills).unwrap();
            social::synchronize(&lobby, account, s);
        }
        let near = bot(&lobby, &e, 8600, 3, 1015);
        let _other_room = bot(&lobby, &e, 8601, 4, 1015);
        let friend = bot(&lobby, &k, 8602, 3, 1005);
        let mut outside = bot(&lobby, &e, 8603, 3, 1015);
        outside.position.zone = 71;
        let gone = outside.position;
        lobby
            .social
            .lock()
            .unwrap()
            .hunters
            .get_mut(&8603)
            .unwrap()
            .session
            .position = gone;
        assert!(!can_target(&lobby, &k, near.player_id), "not fighting yet");
        lobby.social.lock().unwrap().events.gates.bdw = Some(crate::events::BdwGate {
            signup: false,
            fighting: vec![3, 4],
        });
        let hittable: Vec<u16> = [8600, 8601, 8602, 8603]
            .into_iter()
            .filter(|&id| can_target(&lobby, &k, id))
            .collect();
        assert_eq!(hittable, [8600]);
        let mut area = area_targets(&lobby, &k, k.position, 20.0);
        area.sort_unstable();
        assert_eq!(area, [e.player_id, 8600]);
        // Room 4's bot is not even shown.
        {
            let hub = lobby.social.lock().unwrap();
            assert!(hub.can_see(k.player_id, 8600) && !hub.can_see(k.player_id, 8601));
        }
        // Bots are fought in Ardream and Ronark Land, and nowhere else.
        let mut away = k.clone();
        away.event_room = 0;
        for (zone, fought) in [(71, true), (72, true), (1, false), (2, false), (21, false)] {
            away.position.zone = zone;
            let mut hub = lobby.social.lock().unwrap();
            let bot = &mut hub.hunters.get_mut(&8603).unwrap().session;
            bot.position.zone = zone;
            bot.event_room = 0;
            let bot = bot.clone();
            if fought {
                // A kill there is no score of the war.
                record_kill(&mut hub, &away, &bot);
                assert!(hub.events.bdw_kills.is_empty());
            }
            drop(hub);
            assert_eq!(can_target(&lobby, &away, 8603), fought, "zone {zone}");
        }

        // The player's hits lower the bot's shown health and reach its squad.
        let mut damage = 0;
        let mut dead = false;
        for _ in 0..50 {
            let hit = hit_player(
                &lobby,
                "wk",
                &k,
                8600,
                poke(k.position),
                false,
                None,
                || Ok(()),
            )
            .unwrap();
            damage += hit.damage;
            dead = hit.dead;
            if dead {
                break;
            }
        }
        assert!(dead);
        assert_eq!(damage, 500);
        {
            let mut hub = lobby.social.lock().unwrap();
            assert_eq!(hub.hunters[&8600].session.skills.hp, 0);
            let blows = std::mem::take(&mut hub.events.bot_blows);
            assert_eq!(blows.iter().map(|b| b.damage).sum::<u32>(), 500);
            assert!(blows.last().unwrap().dead);
            let kills = std::mem::take(&mut hub.events.bdw_kills);
            assert_eq!(kills.len(), 1);
            assert_eq!((kills[0].room, kills[0].nation), (3, 1));
        }
        // National points for a bot as for a player.
        assert_eq!(loyalty(&lobby, "wk"), 316);
        assert_eq!(
            lobby.social.lock().unwrap().bot_points.total("Bot8600"),
            288
        );
        assert!(
            hit_player(
                &lobby,
                "wk",
                &k,
                8600,
                poke(k.position),
                false,
                None,
                || Ok(())
            )
            .is_err(),
            "a dead bot is no target"
        );
        // A stun and a slow hold a bot, on its own clock.
        let live = bot(&lobby, &e, 8600, 3, 1015);
        let now = skills::now_ms();
        curse_player(
            &lobby,
            &k,
            live.player_id,
            k.position,
            20.0,
            47,
            1,
            3_000,
            || Ok(()),
        )
        .unwrap();
        let held = lobby.social.lock().unwrap().events.bot_blows.pop().unwrap();
        assert!(held.stunned_until >= now + 3_000 && held.damage == 0);

        // A bot kills a player: the room scores, the player pays, the bots'
        // squad gets the points to share out.
        let accounts = |lobby: &Lobby| -> i64 {
            let db = lobby.db.lock().unwrap();
            db.query_row("SELECT count(*) FROM character_quest_rewards", [], |r| {
                r.get(0)
            })
            .unwrap()
        };
        let before = accounts(&lobby);
        let mut dead = false;
        for _ in 0..50 {
            dead = hit_player(
                &lobby,
                "",
                &live,
                k.player_id,
                poke(live.position),
                false,
                None,
                || Ok(()),
            )
            .unwrap()
            .dead;
            if dead {
                break;
            }
        }
        assert!(dead);
        {
            let hub = lobby.social.lock().unwrap();
            let kills = &hub.events.bdw_kills;
            assert_eq!(kills.len(), 1);
            assert_eq!((kills[0].room, kills[0].nation), (3, 2));
            let won = crate::bot_points::Kill {
                killer: 8600,
                gain: 16,
            };
            assert_eq!(hub.bot_points.kills, [won]);
        }
        assert_eq!(loyalty(&lobby, "wk"), 316 - 12);
        assert_eq!(accounts(&lobby), before);

        // Between bots; one without points left gives none.
        let mut hub = lobby.social.lock().unwrap();
        hub.bot_points.kills.clear();
        for _ in 0..26 {
            bot_fell(&mut hub, &friend, &live);
        }
        assert_eq!(hub.bot_points.total("Bot8600"), 0);
        assert_eq!(hub.bot_points.kills.len(), 24, "288 points, 12 a death");
        bot_fell(&mut hub, &k, &friend);
        assert_eq!(hub.bot_points.total("Bot8602"), 300, "the same nation");
    }

    fn poke(position: Position) -> monsters::Attack {
        monsters::Attack {
            position,
            range: 20.0,
            attack: 200,
            percent: 100,
            extra: 0,
            skill: true,
            drain_percent: 0,
            arrow: true,
            penetrate: false,
            hit: None,
            magic: None,
        }
    }

    #[test]
    fn a_landed_stun_sends_the_victim_several_client_stun_rolls_and_other_curses_one() {
        let lobby = test_lobby();
        let mut a = spawn(&lobby, "ssatk", "StunAttacker", 1, 71, 5000, 5000);
        // Concentration never misses, so the hit (and its debuff) always lands.
        a.skills.buffs.insert(
            9,
            skills::Buff {
                skill: 108775,
                until: skills::now_ms() + 60_000,
            },
        );
        let b = spawn(&lobby, "ssdef", "StunDefender", 2, 71, 5010, 5000);
        let effects = |skill: u32| {
            lobby
                .social
                .lock()
                .unwrap()
                .take_queue(b.player_id)
                .iter()
                .filter(|p| p.len() > 10 && p[..2] == [0x31, 3] && p[2..6] == skill.to_le_bytes())
                .count()
        };
        let _ = effects(0);
        let stun = Some((47, 206820, 3000));
        hit_player(
            &lobby,
            "ssatk",
            &a,
            b.player_id,
            poke(a.position),
            false,
            stun,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(effects(206820), STUN_ROLLS);
        assert!(
            lobby.social.lock().unwrap().players[&b.player_id]
                .s
                .skills
                .stunned(skills::now_ms())
        );
        let blind = Some((20, 208780, 10_000));
        hit_player(
            &lobby,
            "ssatk",
            &a,
            b.player_id,
            poke(a.position),
            false,
            blind,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(effects(208780), 1, "only stuns are repeated");
    }

    #[test]
    fn equipment_mirror_reflects_a_share_and_a_reflection_kill_is_credited() {
        let lobby = test_lobby();
        let a = spawn(&lobby, "mratk", "MirrAttacker", 1, 71, 5000, 5000);
        let b = spawn(&lobby, "mrdef", "MirrDefender", 2, 71, 5010, 5000);
        {
            let db = lobby.db.lock().unwrap();
            let mut def_state = skills::load(&db, "mrdef", 0).unwrap();
            def_state.max_hp = 30_000;
            def_state.hp = 30_000;
            skills::save(&db, "mrdef", 0, &def_state).unwrap();
        }
        lobby
            .social
            .lock()
            .unwrap()
            .players
            .get_mut(&b.player_id)
            .unwrap()
            .s
            .combat
            .mirror = 10;
        let hit = hit_player(
            &lobby,
            "mratk",
            &a,
            b.player_id,
            poke(a.position),
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert!(hit.damage > 20 && !hit.dead);
        let share = (hit.damage * 10 / 100) as u16;
        assert_eq!(
            skills::load(&lobby.db.lock().unwrap(), "mratk", 0)
                .unwrap()
                .hp,
            500 - share
        );
        // A reflection kill is the mirror wearer's player kill.
        {
            let db = lobby.db.lock().unwrap();
            let mut st = skills::load(&db, "mratk", 0).unwrap();
            st.hp = 1;
            skills::save(&db, "mratk", 0, &st).unwrap();
        }
        let hit = hit_player(
            &lobby,
            "mratk",
            &a,
            b.player_id,
            poke(a.position),
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert!(hit.damage > 0);
        let db = lobby.db.lock().unwrap();
        assert_eq!(skills::load(&db, "mratk", 0).unwrap().hp, 0);
        assert_eq!(quest_rewards::load(&db, "mrdef", 0).unwrap().loyalty, 364);
    }

    #[test]
    fn equipment_elemental_bonus_is_resisted_and_halved_in_pvp() {
        let lobby = test_lobby();
        let mut a = spawn(&lobby, "elatk", "ElAttacker", 1, 71, 5000, 5000);
        let mut b = spawn(&lobby, "eldef", "ElDefender", 2, 71, 5010, 5000);
        let attack = poke(a.position);
        let base = compute_damage(&a, &b, 500, &attack, &mut 7);
        a.combat.elemental = [100, 0, 0, 40];
        // 100 fire + 40 poison, halved with the physical hit.
        let full = compute_damage(&a, &b, 500, &attack, &mut 7);
        assert!(full.abs_diff(base + 70) <= 1, "{base} {full}");
        // Fire resistance 100 halves the fire share: 50 + 40, halved.
        b.combat.resistance = [100, 0, 0, 0, 0, 0];
        let resisted = compute_damage(&a, &b, 500, &attack, &mut 7);
        assert!(resisted.abs_diff(base + 45) <= 1, "{base} {resisted}");
        // Poison resistance sits in the last wire slot.
        b.combat.resistance = [0, 0, 0, 0, 0, 200];
        let poisoned = compute_damage(&a, &b, 500, &attack, &mut 7);
        assert!(poisoned.abs_diff(base + 50) <= 1, "{base} {poisoned}");
    }

    #[test]
    fn mage_armor_reflection_kill_is_the_armor_owners_player_kill() {
        let lobby = test_lobby();
        let a = spawn(&lobby, "ratk", "ReflAttacker", 1, 71, 5000, 5000);
        let b = spawn(&lobby, "rdef", "ReflDefender", 2, 71, 5010, 5000);
        {
            let db = lobby.db.lock().unwrap();
            let mut def_state = skills::load(&db, "rdef", 0).unwrap();
            def_state.max_hp = 30_000;
            def_state.hp = 30_000;
            def_state.buffs.insert(
                25,
                skills::Buff {
                    skill: 110573,
                    until: skills::now_ms() + 60_000,
                },
            );
            skills::save(&db, "rdef", 0, &def_state).unwrap();
        }
        let poke = monsters::Attack {
            position: a.position,
            range: 20.0,
            attack: 200,
            percent: 100,
            extra: 10,
            skill: true,
            drain_percent: 0,
            arrow: true,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let hit = hit_player(
            &lobby,
            "ratk",
            &a,
            b.player_id,
            poke,
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert!(hit.damage > 0 && !hit.dead);
        let db = lobby.db.lock().unwrap();
        assert_eq!(skills::load(&db, "ratk", 0).unwrap().hp, 0);
        // Colony Zone kill NP goes to the armor owner, the attacker loses 50.
        assert_eq!(quest_rewards::load(&db, "rdef", 0).unwrap().loyalty, 364);
        assert_eq!(quest_rewards::load(&db, "ratk", 0).unwrap().loyalty, 250);
        drop(db);
        let hub = lobby.social.lock().unwrap();
        assert_eq!(hub.players[&b.player_id].s.rewards.loyalty, 364);
        assert!(hub.progress_refresh.contains(&a.player_id));
    }

    #[test]
    fn arena_safety_blocks_pvp_while_arena_pits_and_cz_apply_damage_death_and_np() {
        let lobby = test_lobby();
        let mut k = spawn(&lobby, "k1", "KarusWar", 1, 48, 1300, 1150);
        let e = spawn(&lobby, "e1", "ElmoWar", 2, 48, 1310, 1150);

        let make_atk = |pos| monsters::Attack {
            position: pos,
            range: 2.0,
            attack: 1000,
            percent: 300,
            extra: 0,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        // Inside Arena 48 center safety lobby -> refused!
        assert!(
            hit_player(
                &lobby,
                "k1",
                &k,
                e.player_id,
                make_atk(k.position),
                false,
                None,
                || Ok(())
            )
            .is_err()
        );

        // Move both into Arena 48 fighting pit (outside safety lobby) -> PvP damage lands!
        k.position = Position {
            zone: 48,
            x: 1900,
            z: 1900,
            y: 0,
        };
        social::synchronize(&lobby, "k1", &mut k);
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.players.get_mut(&e.player_id).unwrap().s.position = Position {
                zone: 48,
                x: 1910,
                z: 1900,
                y: 0,
            };
        }
        // Karus kill-opponent quest 438 counts El Morad (nation 2) victims.
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch(
                r#"INSERT INTO world_reference_rules VALUES('QUEST_MONSTER',438,'{"sNum1a":"2","sCount1":"30"}');
                INSERT INTO character_quests VALUES('k1',0,438,1);"#,
            )
            .unwrap();
        let hit = hit_player(
            &lobby,
            "k1",
            &k,
            e.player_id,
            make_atk(k.position),
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert!(
            hit.damage >= 400,
            "expected realistic PvP skill damage, got {}",
            hit.damage
        );
        let saved_hp = skills::load(&lobby.db.lock().unwrap(), "e1", 0).unwrap().hp;
        assert_eq!(u32::from(saved_hp), 500u32.saturating_sub(hit.damage));

        if !hit.dead {
            let finish = hit_player(
                &lobby,
                "k1",
                &k,
                e.player_id,
                make_atk(k.position),
                false,
                None,
                || Ok(()),
            )
            .unwrap();
            assert!(finish.dead);
        }
        // 1453 never credits arena deaths to kill-opponent quests.
        assert_eq!(
            crate::quests::counts(&lobby.db.lock().unwrap(), "k1", 0, 438).unwrap(),
            [0; 4]
        );

        // Colony Zone (71) kill awards +64 NP to killer and -50 NP to victim,
        // clears ordinary buffs, and preserves item-backed scroll buffs.
        let cz_k = spawn(&lobby, "czk", "CzKiller", 1, 71, 5000, 5000);
        let cz_e = spawn(&lobby, "cze", "CzVictim", 2, 71, 5010, 5000);
        {
            let db = lobby.db.lock().unwrap();
            let mut state = skills::load(&db, "cze", 0).unwrap();
            let now = skills::now_ms();
            state.buffs.insert(
                6,
                skills::Buff {
                    skill: 108725,
                    until: now + 60_000,
                },
            );
            state.buffs.insert(
                1,
                skills::Buff {
                    skill: 500024,
                    until: now + 600_000,
                },
            );
            skills::save(&db, "cze", 0, &state).unwrap();
            db.execute("INSERT INTO character_quests VALUES('czk',0,438,1)", [])
                .unwrap();
        }
        let lethal = monsters::Attack {
            position: cz_k.position,
            range: 2.0,
            attack: 5000,
            percent: 600,
            extra: 2000,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let kill = hit_player(
            &lobby,
            "czk",
            &cz_k,
            cz_e.player_id,
            lethal,
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        assert!(kill.dead);
        let db = lobby.db.lock().unwrap();
        assert_eq!(quest_rewards::load(&db, "czk", 0).unwrap().loyalty, 364);
        assert_eq!(quest_rewards::load(&db, "cze", 0).unwrap().loyalty, 250);
        assert_eq!(
            crate::quests::counts(&db, "czk", 0, 438).unwrap(),
            [1, 0, 0, 0]
        );
        let victim_after = skills::load(&db, "cze", 0).unwrap();
        assert!(!victim_after.buffs.contains_key(&6));
        assert_eq!(
            victim_after.buffs.get(&1).map(|b| b.skill),
            Some(500024),
            "item-backed scroll buff must survive PvP death"
        );
    }

    #[test]
    fn pvp_hit_breaks_stealth_and_armor_cancel_broadcasts_look_change() {
        let lobby = Lobby::new(
            rusqlite::Connection::open_in_memory().unwrap(),
            CreationRules::fixture(),
            Bootstrap { next_level_exp: 50 },
        )
        .unwrap();
        let a = spawn(&lobby, "atk", "Attacker", 1, 71, 5000, 5000);
        let b = spawn(&lobby, "def", "Defender", 2, 71, 5010, 5000);
        {
            let db = lobby.db.lock().unwrap();
            let mut state = skills::load(&db, "def", 0).unwrap();
            state.buffs.insert(
                91,
                skills::Buff {
                    skill: 108700,
                    until: skills::now_ms() + 60_000,
                },
            );
            skills::save(&db, "def", 0, &state).unwrap();
        }
        // Non-lethal Blinding Strafe hit breaks stealth and sends Type 4 blind effect to defender
        let make_poke = || monsters::Attack {
            position: a.position,
            range: 20.0,
            attack: 200,
            percent: 100,
            extra: 10,
            skill: true,
            drain_percent: 0,
            arrow: true,
            penetrate: false,
            hit: None,
            magic: None,
        };
        let hit = hit_player(
            &lobby,
            "atk",
            &a,
            b.player_id,
            make_poke(),
            false,
            Some((21, 108580, 3000)),
            || Ok(()),
        )
        .unwrap();
        assert!(hit.damage > 0 && !hit.dead);
        {
            let db = lobby.db.lock().unwrap();
            let def_state = skills::load(&db, "def", 0).unwrap();
            assert!(!def_state.buffs.contains_key(&91));
            assert_eq!(def_state.buffs.get(&21).map(|b| b.skill), Some(108580));
            let q = lobby.social.lock().unwrap().take_queue(b.player_id);
            assert!(
                q.contains(&vec![0x31, 5, 91]),
                "damaged stealthed victim must receive stealth-removal packet"
            );
            assert!(
                q.iter().any(|p| p.len() >= 18
                    && p[0] == 0x31
                    && p[1] == 3
                    && u32::from_le_bytes([p[2], p[3], p[4], p[5]]) == 108580
                    && u16::from_le_bytes([p[12], p[13]]) == 1),
                "victim must receive Type 4 blind buff effect packet"
            );
        }
        // Mage 75 Armor (category 25) reflects flat unreduced 2000 damage back to attacker
        {
            let db = lobby.db.lock().unwrap();
            let mut atk_state = skills::load(&db, "atk", 0).unwrap();
            atk_state.max_hp = 5000;
            atk_state.hp = 5000;
            skills::save(&db, "atk", 0, &atk_state).unwrap();
            let mut def_state = skills::load(&db, "def", 0).unwrap();
            def_state.buffs.insert(
                25,
                skills::Buff {
                    skill: 110573,
                    until: skills::now_ms() + 60_000,
                },
            );
            skills::save(&db, "def", 0, &def_state).unwrap();
        }
        hit_player(
            &lobby,
            "atk",
            &a,
            b.player_id,
            make_poke(),
            false,
            None,
            || Ok(()),
        )
        .unwrap();
        {
            let db = lobby.db.lock().unwrap();
            assert_eq!(
                skills::load(&db, "atk", 0).unwrap().hp,
                3000,
                "Mage 75 Armor must reflect flat unreduced 2000 damage"
            );
            assert!(!skills::load(&db, "def", 0).unwrap().buffs.contains_key(&25));
        }
        // Armor Cancellation (category 32) broadcasts WIZ_USERLOOK_CHANGE (0x2D) to nearby attacker
        let _ = lobby.social.lock().unwrap().take_queue(a.player_id);
        curse_player(
            &lobby,
            &a,
            b.player_id,
            a.position,
            10.0,
            32,
            108820,
            3000,
            || Ok(()),
        )
        .unwrap();
        let aq = lobby.social.lock().unwrap().take_queue(a.player_id);
        assert!(
            aq.contains(&user_look_change(b.player_id, 6, 0, 0)),
            "attacker must receive WIZ_USERLOOK_CHANGE (0x2D) for disarmed right hand"
        );

        // Speed+ scroll (category 6) is suspended under a slow debuff and reinstated on expiry
        let now = skills::now_ms();
        let mut s = skills::State::default();
        s.buffs.insert(
            6,
            skills::Buff {
                skill: 500024,
                until: now + 600_000,
            },
        );
        crate::travel::suspend_scroll_for_debuff(&mut s, 6, now, None);
        s.buffs.insert(
            6,
            skills::Buff {
                skill: 108535,
                until: now + 5_000,
            },
        );
        assert_eq!(s.buffs.get(&6).map(|b| b.skill), Some(108535));
        assert_eq!(s.buffs.get(&106).map(|b| b.skill), Some(500024));
        let expired = s.expire(now + 6_000);
        assert_eq!(expired, vec![6]);
        let restored = crate::travel::restore_suspended_scroll(&mut s, 6, now + 6_000);
        assert_eq!(restored.map(|b| b.skill), Some(500024));
        assert_eq!(s.buffs.get(&6).map(|b| b.skill), Some(500024));
    }

    #[test]
    fn smoke_screen_omits_blind_status_aura_and_staff_element_boosts_meteor_pvp_damage() {
        let Some((mut lobby, mut mage)) = crate::world_service_tests::setup() else {
            return;
        };
        let game = reko_common::game_dir();
        if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
            return;
        }
        lobby.skills = Some(skills::Catalog::load(&game).unwrap());
        mage.character.class = 110;
        mage.character.stats[4] = 163;
        mage.progress.level = 80;
        // Arena 48 fighting pit; the Judge lobby around (130, 120) refuses PvP.
        mage.position = Position {
            zone: 48,
            x: 1900,
            z: 1900,
            y: 0,
        };
        mage.equipment[6] = crate::starter::Item {
            flag: 0,
            id: 189101308,
            durability: 13500,
            count: 1,
        };
        mage.skills.set_limits(5000, 5000);
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &mage.skills).unwrap();
        social::synchronize(&lobby, "test", &mut mage);

        let mut rogue = spawn(&lobby, "rogue_def", "RogueTarget", 2, 48, 1905, 1900);
        rogue.combat.resistance = [40; 6];
        let _ = lobby.social.lock().unwrap().take_queue(rogue.player_id);

        curse_player(
            &lobby,
            &mage,
            rogue.player_id,
            mage.position,
            20.0,
            20,
            108780,
            5000,
            || Ok(()),
        )
        .unwrap();
        let rq = lobby.social.lock().unwrap().take_queue(rogue.player_id);
        assert!(
            !rq.contains(&vec![0x5e, 2, 4, 1]),
            "Smoke Screen (category 20) must not emit USER_STATUS_BLIND (purple aura)"
        );

        let row = lobby
            .skills
            .as_ref()
            .unwrap()
            .effects
            .get(&(3, 110571))
            .unwrap();
        let magic = crate::mage::damage(&mage, &lobby, row);
        let attack = monsters::Attack {
            position: mage.position,
            range: 45.0,
            attack: 0,
            percent: 0,
            extra: 0,
            skill: true,
            drain_percent: 0,
            arrow: false,
            penetrate: false,
            hit: None,
            magic: Some(magic),
        };
        let mut seed = 1u64;
        let dmg = compute_damage(&mage, &rogue, 5000, &attack, &mut seed);
        assert!(
            dmg >= 650,
            "lv80 Meteor with Wreath of Erenion(+8) must deal >=650 PvP damage (got {dmg})"
        );
    }
}
