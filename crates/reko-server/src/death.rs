//! Death experience loss, delevel and the resurrection refund (PROG-01).
//!
//! Known 1453 behavior: a monster kill takes 5% of the level's maximum
//! experience (1% from a patrol guard or in the enemy homeland), a player kill
//! takes 1% only in the enemy homeland, and nothing below level 6 or in war,
//! event and arena zones. The last monster-death loss is kept so a priest
//! resurrection can return its share once; respawning or leaving the zone
//! forfeits it.
use crate::{lobby::Lobby, quest_rewards, skills, world_entry::Session};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_death_experience (
    account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
    lost INTEGER NOT NULL CHECK(lost > 0),
    PRIMARY KEY(account,slot),
    FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);",
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Killer {
    Monster { patrol: bool },
    Player,
}

/// NPC type 12 (patrol guard) takes the reduced share.
pub(crate) fn monster(kind: Option<u8>) -> Killer {
    Killer::Monster {
        patrol: kind == Some(12),
    }
}

/// Zones without death experience loss: the 1453 war-flagged zones (Bifrost,
/// battle zones, Snow War, Krowaz, Border Defence War, Chaos Dungeon, Juraid
/// and the PvP arenas), the Forgotten Temple, Delos and the Moradon arena.
pub(crate) fn exempt_zone(zone: u8) -> bool {
    matches!(
        zone,
        30 | 31 | 48 | 55 | 61..=66 | 69 | 75 | 84 | 85 | 87 | 93 | 94
    )
}

pub(crate) fn amount(level: u8, max_exp: u32, zone: u8, nation: u8, killer: Killer) -> u32 {
    if level < 6 || exempt_zone(zone) {
        return 0;
    }
    let enemy_home = matches!(zone, 1 | 2) && zone != nation;
    match killer {
        Killer::Monster { patrol } if patrol || enemy_home => max_exp / 100,
        Killer::Monster { .. } => max_exp / 20,
        Killer::Player if enemy_home => max_exp / 100,
        Killer::Player => 0,
    }
}

pub(crate) fn clear(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM character_death_experience WHERE account=?1 AND slot=?2",
        params![account, slot],
    )?;
    Ok(())
}

pub(crate) fn pending(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<u32> {
    Ok(db
        .query_row(
            "SELECT lost FROM character_death_experience WHERE account=?1 AND slot=?2",
            params![account, slot],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

enum Delta {
    Lose(u32),
    Gain(u32),
}

/// Applies an experience change inside the caller's transaction and returns
/// the updated session; a level change also updates combat stats and the
/// HP/MP limits of `state` (current HP stays, so a dead victim stays dead).
fn change(
    tx: &Connection,
    lobby: &Lobby,
    account: &str,
    s: &Session,
    state: &mut skills::State,
    delta: Delta,
) -> anyhow::Result<Session> {
    let mut rewards = quest_rewards::State::new(tx, account, s)?;
    match delta {
        Delta::Lose(amount) => rewards.lose(amount)?,
        Delta::Gain(amount) => {
            rewards.gain(900001000, amount)?;
        }
    }
    rewards.save(tx, account, s.character.slot)?;
    let mut next = s.clone();
    next.rewards = rewards.totals;
    next.max_exp = rewards.max_exp;
    next.stat_points = rewards.stat_points;
    next.progress = rewards.progress;
    next.skills = state.clone();
    if next.progress.level != s.progress.level {
        let catalog = lobby
            .combat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing combat catalog"))?;
        crate::durability::refresh(&mut next, catalog, lobby.skills.as_ref());
        next.skills.set_limits(next.combat.hp, next.combat.mp);
        *state = next.skills.clone();
    }
    Ok(next)
}

/// Runs `f` under a savepoint so a failure leaves the death itself intact.
fn guarded(
    tx: &Connection,
    f: impl FnOnce() -> anyhow::Result<Option<Session>>,
) -> rusqlite::Result<Option<Session>> {
    tx.execute_batch("SAVEPOINT death_experience")?;
    match f() {
        Ok(next) => {
            tx.execute_batch("RELEASE death_experience")?;
            Ok(next)
        }
        Err(error) => {
            tracing::error!(%error, "death experience change failed; death kept without it");
            tx.execute_batch("ROLLBACK TO death_experience; RELEASE death_experience")?;
            Ok(None)
        }
    }
}

/// The victim's experience loss, called inside the transaction that saves the
/// death. Only a monster death keeps a refundable loss.
pub(crate) fn on_death(
    tx: &Connection,
    lobby: &Lobby,
    account: &str,
    s: &Session,
    state: &mut skills::State,
    killer: Killer,
) -> rusqlite::Result<Option<Session>> {
    guarded(tx, || {
        clear(tx, account, s.character.slot)?;
        let lost = amount(
            s.progress.level,
            s.max_exp,
            s.position.zone,
            s.character.nation(),
            killer,
        );
        if lost == 0 {
            return Ok(None);
        }
        if matches!(killer, Killer::Monster { .. }) {
            tx.execute(
                "INSERT INTO character_death_experience VALUES(?1,?2,?3)",
                params![account, s.character.slot, lost],
            )?;
        }
        let next = change(tx, lobby, account, s, state, Delta::Lose(lost))?;
        tracing::info!(character=%s.character.name,lost,level=next.progress.level,experience=next.rewards.experience,?killer,"death experience loss committed");
        Ok(Some(next))
    })
}

/// Resurrection returns `percent` of the kept loss once, inside the caller's
/// transaction; the kept loss is consumed either way.
pub(crate) fn refund(
    tx: &Connection,
    lobby: &Lobby,
    account: &str,
    s: &Session,
    state: &mut skills::State,
    percent: u32,
) -> rusqlite::Result<Option<Session>> {
    guarded(tx, || {
        let lost = pending(tx, account, s.character.slot)?;
        clear(tx, account, s.character.slot)?;
        let gain = (u64::from(lost) * u64::from(percent.min(100)) / 100) as u32;
        if gain == 0 {
            return Ok(None);
        }
        let next = change(tx, lobby, account, s, state, Delta::Gain(gain))?;
        tracing::info!(character=%s.character.name,lost,gain,"resurrection experience refund committed");
        Ok(Some(next))
    })
}

/// Copies the progress fields of an experience change onto the live session.
pub(crate) fn adopt(s: &mut Session, next: &Session) {
    s.rewards = next.rewards;
    s.max_exp = next.max_exp;
    s.stat_points = next.stat_points;
    s.progress = next.progress.clone();
    s.base_combat = next.base_combat;
    s.combat = next.combat;
}

/// Native reply: a level change resends the whole level row, otherwise only XP.
pub(crate) fn packet(level_changed: bool, s: &Session) -> Vec<u8> {
    if level_changed {
        quest_rewards::level_packet(s)
    } else {
        quest_rewards::experience_packet(s)
    }
}

/// A death committed outside a combat transaction (damage over time): apply
/// the loss in its own transaction and return the native packet.
pub(crate) fn after_death(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    killer: Killer,
) -> Option<Vec<u8>> {
    let result = (|| -> rusqlite::Result<Option<(Session, skills::State)>> {
        let db = lobby.db.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let mut state = skills::load(&tx, account, s.character.slot)?;
        if state.hp != 0 {
            return Ok(None);
        }
        let next = on_death(&tx, lobby, account, s, &mut state, killer)?;
        skills::save_in(&tx, account, s.character.slot, &state)?;
        tx.commit()?;
        Ok(next.map(|next| (next, state)))
    })();
    match result {
        Ok(Some((next, state))) => {
            let level = next.progress.level != s.progress.level;
            adopt(s, &next);
            s.skills = state;
            Some(packet(level, s))
        }
        Ok(None) => None,
        Err(error) => {
            tracing::error!(%error, "death experience persistence failed");
            None
        }
    }
}

#[cfg(test)]
#[path = "death_tests.rs"]
mod tests;
