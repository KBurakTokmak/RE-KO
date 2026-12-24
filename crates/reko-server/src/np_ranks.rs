//! National point (NP) rank symbols, the monthly NP reset and the knight
//! clerk's daily stipend.
//!
//! Known 1453 server behavior keeps two per-nation rank tables: the top
//! players by total NP (`knights` rank) and by monthly NP (`personal` rank),
//! excluding staff. The world-entry and user-info packets carry both rank
//! bytes, with -1 meaning unranked. The native client draws one symbol: the
//! better (lower) rank, ties going to total NP. The owner requires total NP
//! to win whenever a player holds a top-100 total rank, so the server then
//! sends the monthly byte as unranked. Ranks refresh every five minutes and
//! at startup; a player sees a changed symbol after logging in again.
//! Natural bots (`bot_points`) are ranked with the players, once they have won points.
use crate::{lobby::Lobby, quest_rewards};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// The rank byte for "no rank" (1453 `int8(-1)`).
pub(crate) const UNRANKED: u8 = 0xFF;
/// Ranks shown and paid per nation and NP type.
pub(crate) const TOP: usize = 100;
/// Minutes that must pass between two stipends of the same kind (1453
/// `DAILY_OPERATIONS_MINUTE`, compared with "greater than").
const STIPEND_MINUTES: i64 = 1440;
/// Ranks are recomputed every this many server ticks.
const RECOMPUTE_TICKS: u32 = 5;
const TICK: Duration = Duration::from_secs(60);

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS character_np_ranks (
            account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
            overall INTEGER CHECK(overall BETWEEN 1 AND 100),
            monthly INTEGER CHECK(monthly BETWEEN 1 AND 100),
            PRIMARY KEY(account,slot),
            FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS character_np_stipends (
            account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
            monthly INTEGER NOT NULL CHECK(monthly IN (0,1)),
            claimed_at INTEGER NOT NULL,
            PRIMARY KEY(account,slot,monthly),
            FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS world_np_monthly_reset (
            id INTEGER PRIMARY KEY CHECK(id=1), month TEXT NOT NULL);",
    )
}

/// One ranking candidate.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub account: String,
    pub slot: u8,
    pub name: String,
    pub nation: u8,
    pub loyalty: u32,
    pub monthly: u32,
}

/// `(overall, monthly)` ranks, each 1..=100 within the player's nation.
pub(crate) type Ranks = (Option<u8>, Option<u8>);

/// Ranks each nation separately by total and by monthly NP. Players without
/// points of a type are not ranked for it; equal points keep a strict order by
/// character name so the table is stable between refreshes.
pub(crate) fn rank(entries: &[Entry]) -> BTreeMap<(String, u8), Ranks> {
    let mut out: BTreeMap<(String, u8), Ranks> = BTreeMap::new();
    for nation in [1, 2] {
        for monthly in [false, true] {
            let points = |e: &Entry| if monthly { e.monthly } else { e.loyalty };
            let mut list: Vec<&Entry> = entries
                .iter()
                .filter(|e| e.nation == nation && points(e) > 0)
                .collect();
            list.sort_by(|a, b| {
                points(b)
                    .cmp(&points(a))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            for (i, e) in list.into_iter().take(TOP).enumerate() {
                let slot = out.entry((e.account.to_lowercase(), e.slot)).or_default();
                let rank = Some(i as u8 + 1);
                if monthly {
                    slot.1 = rank;
                } else {
                    slot.0 = rank;
                }
            }
        }
    }
    out
}

/// The slot number of a bot's entry (its account is the bot's name).
const BOT_SLOT: u8 = u8::MAX;

/// The two rank bytes sent to the client, total NP first. A total rank hides
/// the monthly one (owner precedence rule).
pub(crate) fn symbol_bytes((overall, monthly): Ranks) -> [u8; 2] {
    match (overall, monthly) {
        (Some(r), _) => [r, UNRANKED],
        (None, Some(m)) => [UNRANKED, m],
        (None, None) => [UNRANKED, UNRANKED],
    }
}

fn candidates(db: &Connection) -> rusqlite::Result<Vec<Entry>> {
    db.prepare(
        "SELECT c.account,c.slot,c.name,c.race,COALESCE(r.loyalty,300),COALESCE(r.monthly,0)
        FROM lobby_characters c
        LEFT JOIN character_quest_rewards r ON r.account=c.account AND r.slot=c.slot
        LEFT JOIN character_privileges p ON p.account=c.account AND p.slot=c.slot
        WHERE COALESCE(p.is_admin,0)=0",
    )?
    .query_map([], |r| {
        Ok(Entry {
            account: r.get(0)?,
            slot: r.get(1)?,
            name: r.get(2)?,
            nation: if r.get::<_, u8>(3)? < 10 { 1 } else { 2 },
            loyalty: r.get(4)?,
            monthly: r.get(5)?,
        })
    })?
    .collect()
}

/// The natural bots that won points: those with no more than a new character's
/// 300 are not ranked by their total, or the first names of the alphabet would
/// fill the table.
fn bot_candidates(db: &Connection) -> rusqlite::Result<Vec<Entry>> {
    db.prepare(
        "SELECT p.name,b.nation,p.total,p.monthly
        FROM natural_bot_points p JOIN natural_bots b ON b.name=p.name",
    )?
    .query_map([], |r| {
        let (name, total): (String, u32) = (r.get(0)?, r.get(2)?);
        Ok(Entry {
            account: name.clone(),
            slot: BOT_SLOT,
            name,
            nation: r.get(1)?,
            loyalty: if total > crate::bot_points::START {
                total
            } else {
                0
            },
            monthly: r.get(3)?,
        })
    })?
    .collect()
}

/// The saved ranks of the natural bots, by lower-case name.
fn bot_ranks(db: &Connection) -> rusqlite::Result<HashMap<String, Ranks>> {
    db.prepare(
        "SELECT name,overall_rank,monthly_rank FROM natural_bot_points
        WHERE overall_rank IS NOT NULL OR monthly_rank IS NOT NULL",
    )?
    .query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?.to_ascii_lowercase(),
            (r.get(1)?, r.get(2)?),
        ))
    })?
    .collect()
}

/// Rewrites the rank snapshot. Call inside the caller's transaction.
pub(crate) fn refresh(db: &Connection) -> rusqlite::Result<usize> {
    let mut entries = candidates(db)?;
    entries.extend(bot_candidates(db)?);
    let ranks = rank(&entries);
    db.execute("DELETE FROM character_np_ranks", [])?;
    let mut insert = db.prepare(
        "INSERT INTO character_np_ranks(account,slot,overall,monthly) VALUES(?1,?2,?3,?4)",
    )?;
    db.execute(
        "UPDATE natural_bot_points SET overall_rank=NULL,monthly_rank=NULL
        WHERE overall_rank IS NOT NULL OR monthly_rank IS NOT NULL",
        [],
    )?;
    let mut mark =
        db.prepare("UPDATE natural_bot_points SET overall_rank=?2,monthly_rank=?3 WHERE name=?1")?;
    for ((account, slot), (overall, monthly)) in &ranks {
        if *slot == BOT_SLOT {
            mark.execute(params![account, overall, monthly])?;
            continue;
        }
        insert.execute(params![account, slot, overall, monthly])?;
    }
    Ok(ranks.len())
}

pub(crate) fn load(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<Ranks> {
    Ok(db
        .query_row(
            "SELECT overall,monthly FROM character_np_ranks WHERE account=?1 AND slot=?2",
            params![account, slot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default())
}

/// "YYYY-MM" of a server-local time.
pub(crate) fn month_key(now: chrono::NaiveDateTime) -> String {
    now.format("%Y-%m").to_string()
}

/// Clears every character's monthly NP once per calendar month. The first
/// run on a save only records the month, so an upgrade never wipes the month
/// in progress. Call inside the caller's transaction.
pub(crate) fn reset_monthly_if_due(db: &Connection, month: &str) -> rusqlite::Result<bool> {
    let last: Option<String> = db
        .query_row(
            "SELECT month FROM world_np_monthly_reset WHERE id=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    db.execute(
        "INSERT INTO world_np_monthly_reset(id,month) VALUES(1,?1)
        ON CONFLICT(id) DO UPDATE SET month=excluded.month",
        [month],
    )?;
    match last {
        Some(last) if last != month => {
            db.execute(
                "UPDATE character_quest_rewards SET monthly=0 WHERE monthly>0",
                [],
            )?;
            db.execute(
                "UPDATE natural_bot_points SET monthly=0 WHERE monthly>0",
                [],
            )?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// 1453 knight stipend by rank (the same table for total and monthly NP).
pub(crate) fn stipend(rank: u8) -> u32 {
    match rank {
        1 => 1_000_000,
        2..=4 => 700_000,
        5..=10 => 500_000,
        11..=40 => 300_000,
        41..=100 => 200_000,
        _ => 0,
    }
}

/// Whether a stipend taken at `last` can be taken again.
pub(crate) fn stipend_due(last: i64, now: i64) -> bool {
    (now - last) / 60 > STIPEND_MINUTES
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    NoRank,
    AlreadyTaken,
    Granted(u32),
}

impl Claim {
    /// The value the clerk script receives (1453 `GetRankReward`).
    pub fn code(&self) -> u8 {
        match self {
            Claim::NoRank => 0,
            Claim::Granted(_) => 1,
            Claim::AlreadyTaken => 2,
        }
    }
}

/// Records a stipend claim when the character's current rank pays one and
/// the previous claim of that kind is more than 1440 minutes old. The caller
/// pays the coins in the same transaction.
pub(crate) fn claim(
    db: &Connection,
    account: &str,
    slot: u8,
    monthly: bool,
    now: i64,
) -> rusqlite::Result<Claim> {
    let (overall, month) = load(db, account, slot)?;
    let amount = (if monthly { month } else { overall }).map_or(0, stipend);
    if amount == 0 {
        return Ok(Claim::NoRank);
    }
    let last: Option<i64> = db
        .query_row(
            "SELECT claimed_at FROM character_np_stipends WHERE account=?1 AND slot=?2 AND monthly=?3",
            params![account, slot, monthly],
            |r| r.get(0),
        )
        .optional()?;
    if last.is_some_and(|last| !stipend_due(last, now)) {
        return Ok(Claim::AlreadyTaken);
    }
    db.execute(
        "INSERT INTO character_np_stipends VALUES(?1,?2,?3,?4)
        ON CONFLICT(account,slot,monthly) DO UPDATE SET claimed_at=excluded.claimed_at",
        params![account, slot, monthly, now],
    )?;
    Ok(Claim::Granted(amount))
}

/// One server pass: the monthly reset when due and, when asked or after a
/// reset, a rank refresh. A reset updates online players' hub copies, makes
/// their own tasks reload NP and sends the loyalty packet.
pub(crate) fn tick(
    lobby: &Lobby,
    now: chrono::NaiveDateTime,
    recompute: bool,
) -> anyhow::Result<bool> {
    let db = lobby.db.lock().unwrap();
    crate::bot_points::flush(lobby, &db)?;
    let tx = db.unchecked_transaction()?;
    let reset = reset_monthly_if_due(&tx, &month_key(now))?;
    let mut clans = Vec::new();
    if reset || recompute {
        refresh(&tx)?;
        clans = crate::clan_ranking::refresh(&tx)?;
    }
    let bots = (reset || recompute).then(|| bot_ranks(&tx)).transpose()?;
    tx.commit()?;
    if let Some(bots) = bots {
        // Lock order: database, then social hub.
        crate::bot_points::apply_ranks(&mut lobby.social.lock().unwrap(), &bots, reset);
    }
    if !clans.is_empty() {
        // Lock order: database, then social hub.
        let mut hub = lobby.social.lock().unwrap();
        crate::clan_ranking::publish(&mut hub, &clans);
    }
    if reset {
        tracing::info!(month = %month_key(now), "monthly national points reset");
        // Lock order: database, then social hub.
        let mut hub = lobby.social.lock().unwrap();
        let online: Vec<_> = hub
            .players
            .iter()
            .map(|(&id, p)| (id, p.account.clone(), p.s.character.slot))
            .collect();
        for (id, account, slot) in online {
            let totals = quest_rewards::load(&db, &account, slot)?;
            if let Some(p) = hub.players.get_mut(&id) {
                p.s.rewards = totals;
            }
            hub.progress_refresh.insert(id);
            hub.send(
                id,
                crate::pvp::loyalty_packet(totals.loyalty, totals.monthly),
            );
        }
    }
    Ok(reset)
}

pub(crate) async fn run(lobby: std::sync::Arc<Lobby>) {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks = 0u32;
    loop {
        interval.tick().await;
        let recompute = ticks.is_multiple_of(RECOMPUTE_TICKS);
        ticks = ticks.wrapping_add(1);
        if let Err(error) = tick(&lobby, chrono::Local::now().naive_local(), recompute) {
            tracing::error!(%error, "national point ranking failed");
        }
    }
}
