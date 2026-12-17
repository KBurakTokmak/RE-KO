//! Persisted quest/monster XP/NP and original-table level rewards.
use crate::{combat, progress, world_entry::Session};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use tokio::net::TcpStream;
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Totals {
    pub experience: u32,
    pub loyalty: u32,
    pub monthly: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub totals: Totals,
    pub progress: progress::Progress,
    pub stat_points: u16,
    pub max_exp: u32,
    stat_total: u16,
    /// Clan contribution that applies to this member's NP gains.
    clan_rule: Option<crate::clan_fund::Rule>,
    /// NP given to the clan fund by `gain`; `save` credits it (once per state).
    contributed: u32,
}
pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("quest_rewards.sql"))
}
pub(crate) fn load(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<Totals> {
    Ok(db.query_row("SELECT experience,loyalty,monthly FROM character_quest_rewards WHERE account=?1 AND slot=?2",params![account,slot],|r|Ok(Totals{experience:r.get(0)?,loyalty:r.get(1)?,monthly:r.get(2)?})).optional()?.unwrap_or(Totals { loyalty: 300, ..Totals::default() }))
}
fn thresholds() -> anyhow::Result<BTreeMap<u8, u32>> {
    let table = reko_assets::Table::from_encrypted_bytes(&std::fs::read(
        reko_common::game_dir().join("Data/Player_experience.tbl"),
    )?)?;
    table
        .rows
        .iter()
        .map(|r| {
            Ok((
                u8::try_from(combat::integer(r, 0))?,
                u32::try_from(combat::integer(r, 1))?,
            ))
        })
        .collect()
}

pub(crate) fn verify_thresholds(db: &Connection) -> anyhow::Result<()> {
    let rates = thresholds()?;
    let mut q =
        db.prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name='LEVEL_UP'")?;
    let mut count = 0;
    for row in q.query_map([], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, String>(1)?)))? {
        let (level, data) = row?;
        let data: serde_json::Value = serde_json::from_str(&data)?;
        let amount = data["Exp"].as_str().and_then(|n| n.parse::<u32>().ok());
        anyhow::ensure!(
            rates.get(&level).copied() == amount,
            "1453 DB/client XP threshold mismatch at level {level}"
        );
        count += 1;
    }
    anyhow::ensure!(
        count == usize::from(progress::LEVEL_CAP),
        "import all 80 original LEVEL_UP rules before starting"
    );
    Ok(())
}

pub(crate) fn amounts(
    credit: &crate::monsters::ExperienceCredit,
    player_level: u8,
    xp: u32,
    np: u32,
) -> (u32, u32) {
    if credit.total_damage == 0 {
        return (0, 0);
    }
    let share =
        |value: u32| (u64::from(value) * u64::from(credit.damage)).div_ceil(credit.total_damage);
    if let Some((members, total_level)) = credit.party {
        if members == 0 || total_level == 0 {
            return (0, 0);
        }
        let difference = i32::from(credit.level) - (total_level / members) as i32;
        let modifier = match difference {
            8.. => 200,
            5.. => 150,
            2.. => 120,
            _ => 100,
        };
        let split = |value: u32, bonus: u64| {
            let base = (share(value) * modifier).div_ceil(100);
            (base * (100 + bonus * u64::from(members - 1)) * u64::from(player_level))
                .div_ceil(100 * u64::from(total_level))
                .min(u64::from(u32::MAX)) as u32
        };
        return (split(xp, 30), split(np, 20));
    }
    let difference = i16::from(credit.level) - i16::from(player_level);
    let percent = match difference {
        ..=-14 => 20,
        -13..=-8 => 50,
        -7..=-2 => 80,
        _ => 100,
    };
    (
        ((share(xp) * percent).div_ceil(100)).min(u64::from(u32::MAX)) as u32,
        share(np).min(u64::from(u32::MAX)) as u32,
    )
}

fn apply_monster(
    lobby: &crate::lobby::Lobby,
    account: &str,
    s: &Session,
    credit: &crate::monsters::ExperienceCredit,
) -> anyhow::Result<Option<Session>> {
    let dx = i32::from(s.position.x) - i32::from(credit.position.x);
    let dz = i32::from(s.position.z) - i32::from(credit.position.z);
    if !s.entered
        || s.skills.hp == 0
        || s.position.zone != credit.position.zone
        || i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz) > 500 * 500
    {
        return Ok(None);
    }
    // Do not wait for shared multipliers while holding the save database.
    let rates = *lobby.rates.lock().unwrap();
    let king_exp = lobby.king.lock().unwrap().exp(s.character.nation());
    let mut db = lobby.db.lock().unwrap();
    let reward = |table: &str| -> rusqlite::Result<Option<String>> {
        db.query_row(
            "SELECT data FROM world_reference_rules WHERE table_name=?1 AND rule_id=?2",
            rusqlite::params![table, credit.prototype],
            |r| r.get(0),
        )
        .optional()
    };
    // Known 1453 server behavior: any NPC death pays the prototype's `iExp` and
    // `iLoyalty`. NPC entities read the NPC table and monsters the monster
    // table (60 ids exist in both); a prototype in only one table uses it. A
    // missing value in an NPC row means 0.
    let (monster, object) = (reward("MONSTER_REWARD")?, reward("OBJECT_NPC")?);
    let (data, npc) = match (monster, object) {
        (Some(_), Some(data)) if credit.npc => (data, true),
        (Some(data), _) => (data, false),
        (None, Some(data)) => (data, true),
        (None, None) => return Ok(None),
    };
    let data: serde_json::Value = serde_json::from_str(&data)?;
    let value = |name: &str| -> anyhow::Result<u32> {
        match data[name].as_str() {
            Some(text) => Ok(text.trim().parse()?),
            None if npc => Ok(0),
            None => anyhow::bail!("missing monster reward {name}"),
        }
    };
    let (xp, np) = amounts(credit, s.progress.level, value("iExp")?, value("iLoyalty")?);
    let catalog = lobby.skills.as_ref();
    let xp = crate::rates::gain(
        xp,
        crate::rates::buff_percent(&s.skills, catalog, crate::rates::EXP_BUFF),
        crate::costumes::bonuses(&s.costumes).experience,
        rates.exp + king_exp,
    );
    let np = crate::rates::np_gain(
        np,
        crate::rates::buff_percent(&s.skills, catalog, crate::rates::NP_BUFF),
        rates.np,
    );
    if xp == 0 && np == 0 {
        return Ok(None);
    }
    let tx = db.transaction()?;
    let mut state = State::new(&tx, account, s)?;
    state.gain(900001000, xp)?;
    state.gain(900002000, np)?;
    state.save(&tx, account, s.character.slot)?;
    let mut next = s.clone();
    next.rewards = state.totals;
    next.progress = state.progress;
    next.max_exp = state.max_exp;
    next.stat_points = state.stat_points;
    if next.progress.level != s.progress.level {
        let catalog = lobby
            .combat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing combat catalog"))?;
        crate::durability::refresh(&mut next, catalog, lobby.skills.as_ref());
        next.skills.set_limits(next.combat.hp, next.combat.mp);
        next.skills.hp = next.skills.max_hp;
        next.skills.mana = next.skills.max_mana;
        crate::skills::save_in(&tx, account, s.character.slot, &next.skills)?;
    }
    tx.commit()?;
    tracing::info!(character=%s.character.name,prototype=credit.prototype,xp,np,level=next.progress.level,experience=next.rewards.experience,"monster experience committed");
    Ok(Some(next))
}

pub(crate) async fn monster(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &crate::lobby::Lobby,
    account: &str,
    s: &mut Session,
    credit: &crate::monsters::ExperienceCredit,
) {
    match apply_monster(lobby, account, s, credit) {
        Ok(Some(next)) => {
            let level = next.progress.level != s.progress.level;
            let loyalty = next.rewards.loyalty != s.rewards.loyalty
                || next.rewards.monthly != s.rewards.monthly;
            *s = next;
            let packet = if level {
                level_packet(s)
            } else {
                experience_packet(s)
            };
            super::send_response(sock, peer, &None, &packet, "MONSTER_EXPERIENCE").await;
            if level {
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &crate::inventory::attributes(&s.combat, 2),
                    "LEVEL_ATTRIBUTES",
                )
                .await;
            }
            if loyalty {
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &loyalty_packet(s),
                    "MONSTER_NATIONAL_POINTS",
                )
                .await;
            }
        }
        Ok(None) => (),
        Err(error) => {
            tracing::error!(%error,character=%s.character.name,"monster experience persistence failed; retrying");
            if let Some(world) = &lobby.monsters {
                world.requeue_experience(&s.character.name, vec![credit.clone()]);
            }
        }
    }
}

/// Applies pending quest kills to the save; returns their progress packets.
/// Kills whose save fails are requeued for the next drain.
pub(crate) fn quest_kills(lobby: &crate::lobby::Lobby, account: &str, s: &Session) -> Vec<Vec<u8>> {
    let Some(world) = &lobby.monsters else {
        return Vec::new();
    };
    let mut packets = Vec::new();
    let mut failed = Vec::new();
    for prototype in world.take_quest_kills(&s.character.name) {
        match crate::quests::kill(
            &lobby.db.lock().unwrap(),
            account,
            s.character.slot,
            prototype,
        ) {
            Ok(progress) => packets.extend(progress),
            Err(error) => {
                tracing::error!(%error,character=%s.character.name,prototype,"quest kill progress could not be saved; retrying");
                failed.push(prototype);
            }
        }
    }
    world.requeue_quest_kills(&s.character.name, failed);
    packets
}

/// Logout: applies the character's pending experience and quest kills before
/// the final save, so a clean logout never loses credit. Kills that still
/// fail stay queued and [`settle_offline`] writes them to the save later.
pub(crate) fn settle_logout(lobby: &crate::lobby::Lobby, account: &str, s: &mut Session) {
    let Some(world) = &lobby.monsters else {
        return;
    };
    for credit in world.take_experience(&s.character.name) {
        match apply_monster(lobby, account, s, &credit) {
            Ok(Some(next)) => *s = next,
            Ok(None) => (),
            Err(error) => {
                tracing::error!(%error,character=%s.character.name,"monster experience at logout could not be saved")
            }
        }
    }
    quest_kills(lobby, account, s);
}

/// Credit of characters who are not online (a damage-over-time kill after
/// logout, or kills requeued at logout). Quest kills are written straight to
/// the save; experience is dropped, as 1453 gives it only to players present
/// near the kill. Failed saves stay queued (bounded) for the next pass.
pub(crate) fn settle_offline(lobby: &crate::lobby::Lobby) {
    let Some(world) = &lobby.monsters else {
        return;
    };
    let owners = world.pending_owners();
    if owners.is_empty() {
        return;
    }
    let offline: Vec<String> = {
        let hub = lobby.social.lock().unwrap();
        owners
            .into_iter()
            .filter(|name| hub.named(name).is_none())
            .collect()
    };
    for name in offline {
        let dropped = world.take_experience(&name).len();
        if dropped > 0 {
            tracing::info!(character=%name,dropped,"experience credit of an offline character dropped");
        }
        let kills = world.take_quest_kills(&name);
        if kills.is_empty() {
            continue;
        }
        let mut failed = Vec::new();
        {
            let db = lobby.db.lock().unwrap();
            let owner = db
                .query_row(
                    "SELECT account,slot FROM lobby_characters WHERE name=?1",
                    [&name],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?)),
                )
                .optional();
            match owner {
                Ok(Some((account, slot))) => {
                    for prototype in kills {
                        if let Err(error) = crate::quests::kill(&db, &account, slot, prototype) {
                            tracing::error!(%error,character=%name,prototype,"offline quest kill could not be saved; retrying");
                            failed.push(prototype);
                        }
                    }
                }
                Ok(None) => {
                    tracing::warn!(character=%name,"quest kills of a deleted character dropped")
                }
                Err(error) => {
                    tracing::error!(%error,character=%name,"offline quest kill owner lookup failed; retrying");
                    failed = kills;
                }
            }
        }
        world.requeue_quest_kills(&name, failed);
    }
}
pub(crate) fn maximum(level: u8) -> anyhow::Result<u32> {
    thresholds()?
        .get(&level)
        .copied()
        .filter(|n| *n > 0)
        .ok_or_else(|| anyhow::anyhow!("missing original experience threshold"))
}
impl State {
    pub fn new(db: &Connection, account: &str, s: &Session) -> rusqlite::Result<Self> {
        Ok(Self {
            totals: load(db, account, s.character.slot)?,
            progress: s.progress.clone(),
            stat_points: s.stat_points,
            max_exp: s.max_exp,
            stat_total: s.character.stats.iter().map(|v| u16::from(*v)).sum(),
            clan_rule: crate::clan_fund::rule_for(db, account, s.character.slot)?,
            contributed: 0,
        })
    }
    /// Pseudo-items applied by `gain` (experience and national points).
    pub fn handles(&self, id: u32) -> bool {
        matches!(id, 900001000 | 900002000 | 900003000)
    }
    pub fn gain(&mut self, id: u32, amount: u32) -> anyhow::Result<bool> {
        match id {
            900001000 => self.experience(amount, &thresholds()?)?,
            900002000 | 900003000 => {
                // Known 1453 behavior: a Knights clan member hands part of each
                // gain to the clan fund; monthly NP is not reduced.
                let given = self.clan_rule.map_or(0, |r| r.take(amount));
                self.contributed = self.contributed.saturating_add(given);
                self.totals.loyalty = self
                    .totals
                    .loyalty
                    .saturating_add(amount - given)
                    .min(2100000000);
                self.totals.monthly = self.totals.monthly.saturating_add(amount).min(2100000000);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn experience(&mut self, amount: u32, rates: &BTreeMap<u8, u32>) -> anyhow::Result<()> {
        let mut xp = u64::from(self.totals.experience) + u64::from(amount);
        loop {
            self.max_exp = *rates
                .get(&self.progress.level)
                .filter(|n| **n > 0)
                .ok_or_else(|| anyhow::anyhow!("missing original experience threshold"))?;
            if xp < u64::from(self.max_exp) {
                break;
            }
            if self.progress.level >= progress::LEVEL_CAP {
                xp = u64::from(self.max_exp);
                break;
            }
            xp -= u64::from(self.max_exp);
            self.progress.level += 1;
            let level = u16::from(self.progress.level);
            if self.stat_total + self.stat_points < 297 + 3 * level + 2 * level.saturating_sub(60) {
                self.stat_points = self
                    .stat_points
                    .saturating_add(if level > 60 { 5 } else { 3 });
            }
            if level >= 10
                && self
                    .progress
                    .points
                    .iter()
                    .map(|v| u16::from(*v))
                    .sum::<u16>()
                    < 2 * (level - 9)
            {
                self.progress.points[0] = self.progress.points[0].saturating_add(2);
            }
        }
        self.totals.experience = u32::try_from(xp)?;
        Ok(())
    }
    /// Death experience loss: below zero the level drops and the remainder
    /// comes off the previous level's maximum, as known 1453 behavior does.
    /// Stat and skill points stay; the level-up budget check stops a regain.
    pub fn lose(&mut self, amount: u32) -> anyhow::Result<()> {
        let mut xp = i64::from(self.totals.experience) - i64::from(amount);
        if xp < 0 {
            let rates = thresholds()?;
            while xp < 0 && self.progress.level > 1 {
                self.progress.level -= 1;
                self.max_exp = *rates
                    .get(&self.progress.level)
                    .filter(|n| **n > 0)
                    .ok_or_else(|| anyhow::anyhow!("missing original experience threshold"))?;
                xp += i64::from(self.max_exp);
            }
        }
        self.totals.experience = u32::try_from(xp.max(0))?;
        Ok(())
    }
    pub fn save(&self, db: &Connection, account: &str, slot: u8) -> rusqlite::Result<()> {
        db.execute("INSERT INTO character_quest_rewards VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account,slot) DO UPDATE SET experience=excluded.experience,loyalty=excluded.loyalty,monthly=excluded.monthly",params![account,slot,self.totals.experience,self.totals.loyalty,self.totals.monthly])?;
        if let Some(rule) = self.clan_rule {
            crate::clan_fund::credit(db, rule.clan, account, slot, self.contributed)?;
        }
        progress::save(db, account, slot, &self.progress)?;
        db.execute("INSERT INTO character_stat_points VALUES(?1,?2,?3) ON CONFLICT(account,slot) DO UPDATE SET remaining=excluded.remaining",params![account,slot,self.stat_points])?;
        Ok(())
    }
}
pub(crate) fn experience_packet(s: &Session) -> Vec<u8> {
    let mut p = vec![0x1a, 0];
    p.extend(s.rewards.experience.to_le_bytes());
    p
}
pub(crate) fn loyalty_packet(s: &Session) -> Vec<u8> {
    let mut p = vec![0x2a, 1];
    p.extend(s.rewards.loyalty.to_le_bytes());
    p.extend(s.rewards.monthly.to_le_bytes());
    p
}
pub(crate) fn level_packet(s: &Session) -> Vec<u8> {
    let mut p = vec![0x1b];
    p.extend(s.player_id.to_le_bytes());
    p.push(s.progress.level);
    p.extend(s.stat_points.to_le_bytes());
    p.push(s.progress.points[0]);
    p.extend(s.max_exp.to_le_bytes());
    p.extend(s.rewards.experience.to_le_bytes());
    for v in [
        s.skills.max_hp,
        s.skills.hp,
        s.skills.max_mana,
        s.skills.mana,
        s.combat.max_weight,
        s.combat.weight,
    ] {
        p.extend(v.to_le_bytes());
    }
    p
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn party_xp_uses_group_damage_bonus_level_weighting_and_no_solo_low_level_penalty() {
        let mut c = crate::monsters::ExperienceCredit {
            party: Some((2, 160)),
            prototype: 100,
            level: 6,
            position: crate::movement::Position::default(),
            damage: 90,
            total_damage: 100,
            npc: false,
        };
        assert_eq!(amounts(&c, 80, 1000, 100), (585, 54));
        c.party = None;
        assert_eq!(amounts(&c, 80, 1000, 100), (180, 90));
        c.party = Some((2, 100));
        c.level = 58;
        c.damage = 100;
        assert_eq!(amounts(&c, 60, 1000, 100), (1560, 144));
        assert_eq!(amounts(&c, 40, 1000, 100), (1040, 96));
    }

    #[test]
    fn new_characters_start_with_300_np_without_resetting_spent_or_monthly_points() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::characters::initialize(&db).unwrap();
        initialize(&db).unwrap();
        crate::characters::ensure_account(&db, "leveltest").unwrap();
        crate::characters::set_nation(&db, "leveltest", 1).unwrap();
        let insert = || {
            db.execute(
                "INSERT INTO lobby_characters VALUES('leveltest',0,'LevelTest',2,102,0,0,?1)",
                [[60u8; 5].as_slice()],
            )
            .unwrap()
        };
        insert();
        assert_eq!(
            load(&db, "leveltest", 0).unwrap(),
            Totals {
                experience: 0,
                loyalty: 300,
                monthly: 0
            }
        );
        db.execute(
            "UPDATE character_quest_rewards SET experience=42,loyalty=17,monthly=9",
            [],
        )
        .unwrap();
        initialize(&db).unwrap();
        assert_eq!(
            load(&db, "leveltest", 0).unwrap(),
            Totals {
                experience: 42,
                loyalty: 17,
                monthly: 9
            }
        );
        db.execute("DELETE FROM lobby_characters WHERE account='leveltest'", [])
            .unwrap();
        insert();
        assert_eq!(
            load(&db, "leveltest", 0).unwrap(),
            Totals {
                experience: 0,
                loyalty: 300,
                monthly: 0
            }
        );
    }
    #[test]
    fn monster_shares_modifiers_range_and_persistence() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let mut credit = crate::monsters::ExperienceCredit {
            party: None,
            prototype: 100,
            level: 6,
            position: s.position,
            damage: 32,
            total_damage: 32,
            npc: false,
        };
        assert_eq!(amounts(&credit, 6, 593, 7), (593, 7));
        assert_eq!(amounts(&credit, 8, 593, 7), (475, 7));
        assert_eq!(amounts(&credit, 14, 593, 7), (297, 7));
        assert_eq!(amounts(&credit, 20, 593, 7), (119, 7));
        credit.damage = 1;
        assert_eq!(amounts(&credit, 6, 593, 7), (19, 1));
        credit.damage = 32;
        s.entered = true;
        s.progress.level = 1;
        s.progress.points = [0; 9];
        s.stat_points = 0;
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES('MONSTER_REWARD',100,?1)",
                [r#"{"iExp":"593","iLoyalty":"0"}"#],
            )
            .unwrap();
        }
        s.skills.hp = 0;
        assert!(
            apply_monster(&lobby, "test", &s, &credit)
                .unwrap()
                .is_none()
        );
        s.skills.hp = 1;
        credit.position.zone = s.position.zone + 1;
        assert!(
            apply_monster(&lobby, "test", &s, &credit)
                .unwrap()
                .is_none()
        );
        credit.position = s.position;
        credit.position.x += 501;
        assert!(
            apply_monster(&lobby, "test", &s, &credit)
                .unwrap()
                .is_none()
        );
        credit.position = s.position;
        let next = apply_monster(&lobby, "test", &s, &credit).unwrap().unwrap();
        assert_eq!((next.progress.level, next.rewards.experience), (4, 253));
        assert_eq!(next.skills.hp, next.skills.max_hp);
        assert_eq!(next.skills.mana, next.skills.max_mana);
        let db = lobby.db.lock().unwrap();
        assert_eq!(load(&db, "test", s.character.slot).unwrap(), next.rewards);
        assert_eq!(
            progress::load(&db, "test", s.character.slot).unwrap(),
            next.progress
        );
    }
    #[test]
    fn npc_prototype_pays_its_k_npc_xp_and_np_split_by_damage_share() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.progress.level = 60;
        s.entered = true;
        s.skills.hp = 1;
        let credit = |damage| crate::monsters::ExperienceCredit {
            party: None,
            prototype: 15001,
            level: 60,
            position: s.position,
            damage,
            total_damage: 100,
            npc: false,
        };
        // No reward row for the prototype in either table: nothing is paid.
        assert!(
            apply_monster(&lobby, "test", &s, &credit(30))
                .unwrap()
                .is_none()
        );
        {
            let db = lobby.db.lock().unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES('OBJECT_NPC',15001,?1)",
                [r#"{"sSid":"15001","iExp":"1000","iLoyalty":"500"}"#],
            )
            .unwrap();
            // An NPC row without reward fields pays nothing instead of failing.
            db.execute(
                "INSERT INTO world_reference_rules VALUES('OBJECT_NPC',15002,?1)",
                [r#"{"sSid":"15002"}"#],
            )
            .unwrap();
        }
        let before = load(&lobby.db.lock().unwrap(), "test", s.character.slot).unwrap();
        let next = apply_monster(&lobby, "test", &s, &credit(30))
            .unwrap()
            .unwrap();
        assert_eq!(next.rewards.loyalty, before.loyalty + 150);
        assert_eq!(next.rewards.experience, before.experience + 300);
        let mut other = credit(70);
        other.prototype = 15002;
        assert!(apply_monster(&lobby, "test", &s, &other).unwrap().is_none());
        // MONSTER_REWARD still wins over an NPC row with the same id.
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO world_reference_rules VALUES('MONSTER_REWARD',15001,?1)",
                [r#"{"iExp":"0","iLoyalty":"10"}"#],
            )
            .unwrap();
        let next = apply_monster(&lobby, "test", &s, &credit(100))
            .unwrap()
            .unwrap();
        // The first kill was committed: its 150 NP plus the 10 NP row.
        assert_eq!(next.rewards.loyalty, before.loyalty + 150 + 10);
        // The same id in both tables: an NPC entity reads the NPC table.
        let mut npc = credit(100);
        npc.npc = true;
        let again = apply_monster(&lobby, "test", &s, &npc).unwrap().unwrap();
        assert_eq!(again.rewards.loyalty, before.loyalty + 150 + 10 + 500);
    }
    #[test]
    fn costume_experience_stacks_for_monsters_and_leaves_quest_rewards_unmodified() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.progress.level = 60;
        s.costumes = [
            crate::starter::Item {
                flag: 0,
                id: 508013320,
                durability: 3000,
                count: 1,
            },
            crate::starter::Item {
                flag: 0,
                id: 508011443,
                durability: 3000,
                count: 1,
            },
        ];
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO world_reference_rules VALUES('MONSTER_REWARD',100,?1)",
                [r#"{"iExp":"10000","iLoyalty":"7"}"#],
            )
            .unwrap();
        let credit = crate::monsters::ExperienceCredit {
            party: None,
            prototype: 100,
            level: 60,
            position: s.position,
            damage: 10,
            total_damage: 10,
            npc: false,
        };
        let next = apply_monster(&lobby, "test", &s, &credit).unwrap().unwrap();
        assert_eq!(next.rewards.experience, 10600);
        assert_eq!(next.rewards.loyalty, 307);
        let db = lobby.db.lock().unwrap();
        assert_eq!(load(&db, "test", 0).unwrap(), next.rewards);
        let mut quest = State::new(&db, "test", &next).unwrap();
        quest.gain(900001000, 10000).unwrap();
        assert_eq!(quest.totals.experience, 20600);
    }
    #[test]
    fn thresholds_level_rewards_cap_and_reload() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.progress.level = 1;
        s.progress.points = [0; 9];
        s.stat_points = 0;
        let db = lobby.db.lock().unwrap();
        let mut state = State::new(&db, "test", &s).unwrap();
        let rates = thresholds().unwrap();
        state.experience(50, &rates).unwrap();
        assert_eq!((state.progress.level, state.totals.experience), (2, 0));
        assert_eq!(state.stat_points, 0);
        state.stat_total = 297;
        state.progress.level = 9;
        state.totals.experience = 0;
        state.experience(rates[&9], &rates).unwrap();
        assert_eq!(
            (
                state.progress.level,
                state.progress.points[0],
                state.stat_points
            ),
            (10, 2, 3)
        );
        state.progress.level = 80;
        state.totals.experience = 0;
        state.experience(u32::MAX, &rates).unwrap();
        assert_eq!(
            (state.progress.level, state.totals.experience),
            (80, rates[&80])
        );
        state.gain(900002000, 50).unwrap();
        state.save(&db, "test", 0).unwrap();
        assert_eq!(load(&db, "test", 0).unwrap(), state.totals);
        assert_eq!(progress::load(&db, "test", 0).unwrap(), state.progress);
    }
    #[test]
    fn pending_quest_kills_retry_on_failure_and_survive_logout_and_offline() {
        let game = reko_common::game_dir();
        if !game.join("Data/NPC_Looks.tbl").exists() {
            return;
        }
        let mut lobby = crate::social::tests::lobby();
        let mut world = crate::monsters::World::load(&game).unwrap();
        world.social = Some(lobby.social.clone());
        lobby.monsters = Some(std::sync::Arc::new(world));
        let mut s = crate::social::tests::player(&lobby, "QuestKeep", 1, 30);
        let db = |sql: &str| lobby.db.lock().unwrap().execute_batch(sql).unwrap();
        db(
            r#"INSERT INTO world_reference_rules VALUES('QUEST_MONSTER',101,'{"sNum1a":"700","sCount1":"9"}');
              INSERT INTO character_quests VALUES('QuestKeep',0,101,1);"#,
        );
        let world = lobby.monsters.clone().unwrap();
        let count =
            || crate::quests::counts(&lobby.db.lock().unwrap(), "QuestKeep", 0, 101).unwrap()[0];
        // A failed save keeps the credit for the next drain.
        db("ALTER TABLE character_quest_kills RENAME TO held_kills");
        world.requeue_quest_kills("QuestKeep", vec![700]);
        assert!(quest_kills(&lobby, "QuestKeep", &s).is_empty());
        assert_eq!(world.pending_owners(), ["QuestKeep"]);
        db("ALTER TABLE held_kills RENAME TO character_quest_kills");
        assert!(!quest_kills(&lobby, "QuestKeep", &s).is_empty());
        assert_eq!(count(), 1);
        // A clean logout applies what is still pending.
        world.requeue_quest_kills("QuestKeep", vec![700]);
        settle_logout(&lobby, "QuestKeep", &mut s);
        assert_eq!(count(), 2);
        assert!(world.pending_owners().is_empty());
        // Credit arriving while offline goes straight to the save; offline
        // experience is dropped.
        world.requeue_quest_kills("QuestKeep", vec![700, 700]);
        world.requeue_experience(
            "QuestKeep",
            vec![crate::monsters::ExperienceCredit {
                party: None,
                prototype: 700,
                level: 30,
                position: s.position,
                damage: 1,
                total_damage: 1,
                npc: false,
            }],
        );
        settle_offline(&lobby);
        assert_eq!(count(), 2, "online owners are left to their session");
        lobby.social.lock().unwrap().disconnect(s.player_id);
        settle_offline(&lobby);
        assert_eq!(count(), 4);
        assert!(world.pending_owners().is_empty());
        // Persistent failures stay bounded.
        world.requeue_quest_kills("Nobody", vec![1; 300]);
        assert_eq!(world.take_quest_kills("Nobody").len(), 256);
    }
}
