//! National points of the natural bots (owner rule: as a player's).
//!
//! A bot has no character row, so its points live in the runtime table
//! `natural_bot_points` and, while the server runs, in `Hub::bot_points`: the
//! hub's copy counts and is written with the bots' rows. A bot starts with the
//! 300 points of a new character, wins points for a kill, loses them when an
//! enemy kills it and gives none once it has none left. `np_ranks` ranks the
//! bots together with the players.
use crate::{
    lobby::Lobby,
    np_ranks::{self, Ranks},
    world_entry::Session,
};
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

/// What a new character has.
pub(crate) const START: u32 = 300;
const MOST: u32 = 2_100_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Points {
    pub name: String,
    pub total: u32,
    pub monthly: u32,
    pub ranks: Ranks,
    /// When it last took the clerk's stipend for its total and monthly rank
    /// (Unix seconds).
    pub claimed: [i64; 2],
}

/// A kill whose points the bot squad still hands out: the killer (a bot, or a
/// player in a bots' party) and what the kill is worth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Kill {
    pub killer: u16,
    pub gain: u32,
}

#[derive(Default)]
pub(crate) struct Book {
    points: HashMap<String, Points>,
    dirty: HashSet<String>,
    pub kills: Vec<Kill>,
}

impl Book {
    pub fn get(&self, name: &str) -> Option<&Points> {
        self.points.get(&name.to_ascii_lowercase())
    }

    pub fn total(&self, name: &str) -> u32 {
        self.get(name).map_or(START, |p| p.total)
    }

    fn change(&mut self, name: &str, edit: impl FnOnce(&mut Points)) {
        let key = name.to_ascii_lowercase();
        let points = self.points.entry(key.clone()).or_insert_with(|| Points {
            name: name.to_owned(),
            total: START,
            monthly: 0,
            ranks: (None, None),
            claimed: [0; 2],
        });
        edit(points);
        self.dirty.insert(key);
    }

    pub fn earn(&mut self, name: &str, amount: u32) {
        self.change(name, |p| {
            p.total = p.total.saturating_add(amount).min(MOST);
            p.monthly = p.monthly.saturating_add(amount).min(MOST);
        });
    }

    /// An enemy killed the bot. Whether the kill is worth points: a victim
    /// without any gives none (as a player).
    pub fn lose(&mut self, name: &str, amount: u32) -> bool {
        if self.total(name) == 0 {
            return false;
        }
        self.change(name, |p| p.total = p.total.saturating_sub(amount));
        true
    }

    /// The Noah a Knight Clerk pays the bot now for its ranks, each kind once
    /// in more than 1440 minutes.
    pub fn stipend(&mut self, name: &str, now: i64) -> u32 {
        let Some(p) = self.get(name) else {
            return 0;
        };
        let mut claimed = p.claimed;
        let mut pay = 0;
        for (rank, at) in [p.ranks.0, p.ranks.1].into_iter().zip(&mut claimed) {
            if let Some(rank) = rank
                && np_ranks::stipend_due(*at, now)
            {
                pay += np_ranks::stipend(rank);
                *at = now;
            }
        }
        if pay > 0 {
            self.change(name, |p| p.claimed = claimed);
        }
        pay
    }

    /// The name symbol of a bot that enters the world.
    pub fn mark(&self, session: &mut Session) {
        session.np_rank = np_ranks::symbol_bytes(
            self.get(&session.character.name)
                .map_or((None, None), |p| p.ranks),
        );
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Reads the saved points (before any bot is in the world).
    pub fn load(&mut self, db: &Connection) -> rusqlite::Result<()> {
        self.clear();
        let mut query = db.prepare(
            "SELECT name,total,monthly,overall_rank,monthly_rank,overall_claim,monthly_claim
             FROM natural_bot_points",
        )?;
        for row in query.query_map([], |r| {
            Ok(Points {
                name: r.get(0)?,
                total: r.get(1)?,
                monthly: r.get(2)?,
                ranks: (r.get(3)?, r.get(4)?),
                claimed: [r.get(5)?, r.get(6)?],
            })
        })? {
            let row = row?;
            self.points.insert(row.name.to_ascii_lowercase(), row);
        }
        Ok(())
    }
}

/// Writes the points that changed. The caller holds the database (lock order:
/// database, then social hub).
pub(crate) fn flush(lobby: &Lobby, db: &Connection) -> rusqlite::Result<()> {
    let rows: Vec<Points> = {
        let mut hub = lobby.social.lock().unwrap();
        let book = &mut hub.bot_points;
        std::mem::take(&mut book.dirty)
            .iter()
            .filter_map(|key| book.points.get(key).cloned())
            .collect()
    };
    if rows.is_empty() {
        return Ok(());
    }
    let written = (|| {
        let tx = db.unchecked_transaction()?;
        let mut put = tx.prepare(
            "INSERT INTO natural_bot_points(name,total,monthly,overall_claim,monthly_claim)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(name) DO UPDATE SET total=excluded.total,
             monthly=excluded.monthly,overall_claim=excluded.overall_claim,
             monthly_claim=excluded.monthly_claim",
        )?;
        for p in &rows {
            put.execute(params![
                p.name,
                p.total,
                p.monthly,
                p.claimed[0],
                p.claimed[1]
            ])?;
        }
        drop(put);
        tx.commit()
    })();
    if written.is_err() {
        // They are tried again with the next rows.
        let mut hub = lobby.social.lock().unwrap();
        let keys = rows.iter().map(|p| p.name.to_ascii_lowercase());
        hub.bot_points.dirty.extend(keys);
    }
    written
}

/// Takes over the ranks `np_ranks::refresh` saved, and the monthly reset. The
/// symbols show to everybody who sees the bot from then on.
pub(crate) fn apply_ranks(
    hub: &mut crate::social::Hub,
    ranks: &HashMap<String, Ranks>,
    reset: bool,
) {
    for (key, p) in &mut hub.bot_points.points {
        p.ranks = ranks.get(key).copied().unwrap_or_default();
        if reset {
            p.monthly = 0;
        }
    }
    let (book, hunters) = (&hub.bot_points, &mut hub.hunters);
    for hunter in hunters.values_mut() {
        book.mark(&mut hunter.session);
    }
}
