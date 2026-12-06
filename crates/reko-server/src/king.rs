//! King system: monthly election per nation, king tax and king events.
//!
//! The native client (`WIZ_KING`, 0x78) owns every dialog; layouts and result
//! codes are documented in `docs/re/king.md`. State lives in SQLite
//! (`king.sql`); the election clock is derived from the owner schedule in
//! `king_schedule` and ticks every few seconds. Impeachment is not offered.
use crate::{lobby::Lobby, operator_chat, shops, starter, world_entry::Session};
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use rusqlite::{Connection, OptionalExtension, params};
use std::{sync::Arc, time::Duration};

pub(crate) const NONE: i64 = 0;
pub(crate) const NOMINATION: i64 = 1;
pub(crate) const PRE_ELECTION: i64 = 2;
pub(crate) const ELECTION: i64 = 3;
pub(crate) const TERM: i64 = 6;
const SENATORS: i64 = 10;
const MIN_VOTE_LEVEL: u8 = 20;
const NOMINATION_SECS: i64 = 24 * 3600;
const PRE_SECS: i64 = 3600;
const ELECTION_SECS: i64 = 24 * 3600;
const EVENT_SECS: i64 = 30 * 60;
const NOAH_UNIT: i64 = 50_000_000;
const EXP_UNIT: i64 = 30_000_000;
const WEATHER_COST: i64 = 100_000;
const COIN_CAP: i64 = 2_100_000_000;
const NPC_ELECTION: u8 = 79;
const NPC_TREASURY: u8 = 80;
const GOLD: u32 = 900_000_000;
/// The king's scepter (client item table, base 910074000 extension 311).
const KING_SCEPTER: u32 = 910_074_311;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("king.sql"))
}

fn nation_name(nation: u8) -> &'static str {
    if nation == 1 { "Karus" } else { "El Morad" }
}

/// Active king bonus events (percent, expiry in unix seconds) per nation.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Bonuses {
    noah: [(u32, i64); 2],
    exp: [(u32, i64); 2],
}

impl Bonuses {
    fn active(entry: (u32, i64), nation: u8) -> u32 {
        if (1..=2).contains(&nation) && entry.1 > Local::now().timestamp() {
            entry.0
        } else {
            0
        }
    }
    /// Extra Noah percent for players of `nation`.
    pub(crate) fn noah(&self, nation: u8) -> u32 {
        Self::active(self.noah[usize::from(nation.clamp(1, 2)) - 1], nation)
    }
    /// Extra experience percent for players of `nation`.
    pub(crate) fn exp(&self, nation: u8) -> u32 {
        Self::active(self.exp[usize::from(nation.clamp(1, 2)) - 1], nation)
    }
}

fn load_state(db: &Connection) -> rusqlite::Result<(Bonuses, [String; 2])> {
    let mut b = Bonuses::default();
    let mut names = [String::new(), String::new()];
    let mut q = db.prepare(
        "SELECT n.nation,n.noah_percent,n.noah_until,n.exp_percent,n.exp_until,COALESCE(c.name,'')
         FROM king_nations n LEFT JOIN lobby_characters c ON c.account=n.king_account AND c.slot=n.king_slot",
    )?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, usize>(0)?,
            (r.get::<_, u32>(1)?, r.get::<_, i64>(2)?),
            (r.get::<_, u32>(3)?, r.get::<_, i64>(4)?),
            r.get::<_, String>(5)?,
        ))
    })?;
    for row in rows {
        let (n, noah, exp, name) = row?;
        b.noah[n - 1] = noah;
        b.exp[n - 1] = exp;
        names[n - 1] = name;
    }
    Ok((b, names))
}

/// Publishes king names and bonuses to the online hub; players whose king flag
/// changed are re-introduced to the viewers who see them.
pub(crate) fn sync(lobby: &Lobby) {
    let Ok((bonuses, names)) = load_state(&lobby.db.lock().unwrap()) else {
        return;
    };
    *lobby.king.lock().unwrap() = bonuses;
    let mut hub = lobby.social.lock().unwrap();
    for (i, name) in names.iter().enumerate() {
        if hub.kings[i] != *name {
            let old = std::mem::replace(&mut hub.kings[i], name.clone());
            for who in [old, name.clone()] {
                if let Some(id) = (!who.is_empty()).then(|| hub.named(&who)).flatten() {
                    hub.reintroduce(id);
                }
            }
        }
    }
}

/// First schedule instant strictly after `after` (unix seconds).
fn occurrence(day: u32, hour: u32, minute: u32, after: i64) -> i64 {
    let a = Local
        .timestamp_opt(after, 0)
        .single()
        .unwrap_or_else(Local::now);
    let (mut y, mut m) = (a.year(), a.month());
    for _ in 0..30 {
        if let Some(t) = NaiveDate::from_ymd_opt(y, m, day)
            .and_then(|d| d.and_hms_opt(hour, minute, 0))
            .and_then(|d| Local.from_local_datetime(&d).earliest())
            && t.timestamp() > after
        {
            return t.timestamp();
        }
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    after + 30 * 86400
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Announcement (top of screen) or notice to a nation.
    Nation {
        nation: u8,
        text: String,
        announce: bool,
    },
    /// Announcement to one online character.
    To { name: String, text: String },
}

fn announce(nation: u8, text: impl Into<String>) -> Effect {
    Effect::Nation {
        nation,
        text: text.into(),
        announce: true,
    }
}

fn phase_of(db: &Connection, nation: u8) -> rusqlite::Result<(i64, i64)> {
    db.query_row(
        "SELECT phase,election_at FROM king_nations WHERE nation=?1",
        [nation],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

fn schedule(db: &Connection, nation: u8) -> rusqlite::Result<(bool, u32, u32, u32)> {
    db.query_row(
        "SELECT enabled,day,hour,minute FROM king_schedule WHERE nation=?1",
        [nation],
        |r| Ok((r.get::<_, i64>(0)? != 0, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

fn clear_lists(db: &Connection, nation: u8) -> rusqlite::Result<()> {
    for table in ["king_senators", "king_candidates", "king_resigned"] {
        db.execute(&format!("DELETE FROM {table} WHERE nation=?1"), [nation])?;
    }
    db.execute("DELETE FROM king_ballots WHERE nation=?1", [nation])?;
    Ok(())
}

fn enter_nomination(db: &Connection, nation: u8, at: i64) -> rusqlite::Result<Vec<Effect>> {
    clear_lists(db, nation)?;
    db.execute(
        "UPDATE king_nations SET phase=?2,election_at=?3 WHERE nation=?1",
        params![nation, NOMINATION, at],
    )?;
    // Senators: chiefs of the best clans of the nation by clan points.
    db.execute(
        "INSERT OR IGNORE INTO king_senators(nation,name,clan_id)
         SELECT ?1,ch.name,c.id FROM clan_ranks r JOIN clans c ON c.id=r.clan_id AND c.nation=?1
         JOIN clan_members m ON m.clan_id=c.id AND m.fame=1
         JOIN lobby_characters ch ON ch.account=m.account AND ch.slot=m.slot
         ORDER BY r.points DESC,c.id LIMIT ?2",
        params![nation, SENATORS],
    )?;
    let mut out = vec![announce(nation, "Please nominate a King.")];
    let mut q = db.prepare("SELECT name FROM king_senators WHERE nation=?1")?;
    for name in q.query_map([nation], |r| r.get::<_, String>(0))? {
        let name = name?;
        out.push(Effect::To {
            text: format!("User {name} can nominate a King. Please nominate a King."),
            name,
        });
    }
    Ok(out)
}

fn finish(db: &Connection, nation: u8) -> rusqlite::Result<Vec<Effect>> {
    let top: Option<(String, i64)> = db
        .query_row(
            "SELECT name,votes FROM king_candidates WHERE nation=?1 ORDER BY votes DESC,rowid LIMIT 1",
            [nation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let total: i64 = db.query_row(
        "SELECT COALESCE(SUM(votes),0) FROM king_candidates WHERE nation=?1",
        [nation],
        |r| r.get(0),
    )?;
    let mut out = Vec::new();
    if let Some((name, votes)) = top.filter(|(_, v)| *v > 0) {
        let who: Option<(String, u8, String)> = db
            .query_row(
                "SELECT account,slot,name FROM lobby_characters WHERE name=?1",
                [&name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((account, slot, name)) = who {
            db.execute(
                "UPDATE king_nations SET king_account=?2,king_slot=?3 WHERE nation=?1",
                params![nation, account, slot],
            )?;
            out.push(announce(
                nation,
                format!(
                    "{}(percent) of the vote was won by {name} to become a King.",
                    votes * 100 / total.max(1)
                ),
            ));
            out.push(announce(nation, "A new King has been appointed."));
        }
    }
    clear_lists(db, nation)?;
    db.execute(
        "UPDATE king_nations SET phase=?2,election_at=0 WHERE nation=?1",
        params![nation, TERM],
    )?;
    Ok(out)
}

/// Advances one nation by at most one phase. `force` is the operator path and
/// ignores the clock. Notices for transitions long overdue are dropped.
pub(crate) fn step(
    db: &Connection,
    nation: u8,
    now: i64,
    force: bool,
) -> rusqlite::Result<Vec<Effect>> {
    let (phase, at) = phase_of(db, nation)?;
    let (enabled, day, hour, minute) = schedule(db, nation)?;
    let late = |boundary: i64| !force && now > boundary + 300;
    let mut out = match phase {
        NONE | TERM => {
            if !enabled && !force {
                return Ok(Vec::new());
            }
            let t = if force {
                now + NOMINATION_SECS + PRE_SECS
            } else {
                occurrence(day, hour, minute, now)
            };
            if force || now >= t - NOMINATION_SECS - PRE_SECS {
                let fx = enter_nomination(db, nation, t)?;
                if late(t - NOMINATION_SECS - PRE_SECS) {
                    Vec::new()
                } else {
                    fx
                }
            } else {
                Vec::new()
            }
        }
        NOMINATION => {
            let at = if force { at.min(now + PRE_SECS) } else { at };
            if force || now >= at - PRE_SECS {
                db.execute(
                    "UPDATE king_nations SET phase=?2,election_at=?3 WHERE nation=?1",
                    params![nation, PRE_ELECTION, at],
                )?;
                if late(at - PRE_SECS) {
                    Vec::new()
                } else {
                    vec![announce(nation, "The period for nomination has ended.")]
                }
            } else {
                Vec::new()
            }
        }
        PRE_ELECTION => {
            let at = if force { at.min(now) } else { at };
            if force || now >= at {
                db.execute(
                    "UPDATE king_nations SET phase=?2,election_at=?3 WHERE nation=?1",
                    params![nation, ELECTION, at],
                )?;
                if late(at) {
                    Vec::new()
                } else {
                    vec![announce(
                        nation,
                        "Election is in progress for selecting a King.",
                    )]
                }
            } else {
                Vec::new()
            }
        }
        ELECTION => {
            if force || now >= at + ELECTION_SECS {
                let fx = finish(db, nation)?;
                if late(at + ELECTION_SECS) {
                    Vec::new()
                } else {
                    fx
                }
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };
    // Bonus events end after 30 minutes.
    for (kind, percent, until, text) in [
        (
            "noah",
            "noah_percent",
            "noah_until",
            "The increased item drop rate event has ended.",
        ),
        (
            "exp",
            "exp_percent",
            "exp_until",
            "The increased experience point event has ended.",
        ),
    ] {
        let _ = kind;
        let ended = db.execute(
            &format!(
                "UPDATE king_nations SET {percent}=0,{until}=0 WHERE nation=?1 AND {until}>0 AND {until}<=?2"
            ),
            params![nation, now],
        )?;
        if ended > 0 {
            out.push(announce(nation, text));
        }
    }
    Ok(out)
}

fn tick(db: &Connection, now: i64) -> rusqlite::Result<Vec<Effect>> {
    let tx = db.unchecked_transaction()?;
    let mut out = Vec::new();
    for nation in [1u8, 2] {
        for _ in 0..4 {
            let before = phase_of(&tx, nation)?;
            out.extend(step(&tx, nation, now, false)?);
            if phase_of(&tx, nation)?.0 == before.0 {
                break;
            }
        }
    }
    tx.commit()?;
    Ok(out)
}

fn to_players(lobby: &Lobby, packet: &[u8], filter: impl Fn(&Session) -> bool) {
    let mut hub = lobby.social.lock().unwrap();
    let ids: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && filter(&p.s))
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&ids, packet);
}

pub(crate) fn apply(lobby: &Lobby, effects: Vec<Effect>) {
    for effect in effects {
        match effect {
            Effect::Nation {
                nation,
                text,
                announce,
            } => {
                if announce {
                    let packet = operator_chat::announcement(text.as_bytes());
                    to_players(lobby, &packet, |s| s.character.nation() == nation);
                } else {
                    crate::event_runtime::notice(lobby, None, Some(nation), &text);
                }
            }
            Effect::To { name, text } => {
                let mut hub = lobby.social.lock().unwrap();
                if let Some(id) = hub.named(&name) {
                    hub.send(id, operator_chat::announcement(text.as_bytes()));
                }
            }
        }
    }
}

pub(crate) fn tick_once(lobby: &Lobby) {
    let effects = tick(&lobby.db.lock().unwrap(), Local::now().timestamp());
    match effects {
        Ok(effects) => apply(lobby, effects),
        Err(error) => tracing::error!(%error, "king tick failed"),
    }
    sync(lobby);
}

pub(crate) async fn run(lobby: Arc<Lobby>) {
    sync(&lobby);
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        tick_once(&lobby);
    }
}

// ---- tariff hooks used by shops and the zone ability packet -----------------

/// Raw client tariff of a nation homeland zone (10 plus the king's 0-10 rate).
pub(crate) fn homeland_tariff(db: &Connection, zone: u8) -> Option<u16> {
    if !(1..=2).contains(&zone) {
        return None;
    }
    db.query_row(
        "SELECT tariff FROM king_nations WHERE nation=?1",
        [zone],
        |r| r.get::<_, u16>(0),
    )
    .ok()
    .map(|t| 10 + t)
}

/// Credits a purchase surcharge to the king's tax pool and treasury.
pub(crate) fn credit_tax(db: &Connection, zone: u8, tax: u64) -> anyhow::Result<()> {
    if tax == 0 || !(1..=2).contains(&zone) {
        return Ok(());
    }
    let tax = i64::try_from(tax)?;
    let rows = db.execute(
        "UPDATE king_nations SET territory_tax=territory_tax+?2,treasury=treasury+?2 WHERE nation=?1",
        params![zone, tax],
    )?;
    anyhow::ensure!(rows == 1, "missing king nation");
    Ok(())
}

// ---- packets -------------------------------------------------------------------

fn code(path: &[u8], value: i16) -> Vec<u8> {
    let mut p = vec![0x78];
    p.extend(path);
    p.extend(value.to_le_bytes());
    p
}

fn name_arg(bytes: &[u8]) -> Option<String> {
    (1..=20)
        .contains(&bytes.len())
        .then(|| {
            bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        })
        .filter(|ok| *ok)
        .map(|_| bytes.iter().map(|b| char::from(*b)).collect())
}

/// `[len:u8][bytes]` that fills the rest of the payload.
fn short_string(rest: &[u8]) -> Option<&[u8]> {
    let (&len, text) = rest.split_first()?;
    (usize::from(len) == text.len()).then_some(text)
}

fn near(lobby: &Lobby, s: &Session, kind: u8) -> bool {
    lobby
        .merchants
        .iter()
        .any(|m: &shops::Merchant| m.kind == kind && m.nearby(s))
}

fn is_king(db: &Connection, account: &str, s: &Session) -> bool {
    db.query_row(
        "SELECT 1 FROM king_nations WHERE nation=?1 AND king_account=?2 AND king_slot=?3",
        params![s.character.nation(), account, s.character.slot],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn king_name(db: &Connection, nation: u8) -> String {
    db.query_row(
        "SELECT COALESCE(c.name,'') FROM king_nations n LEFT JOIN lobby_characters c
         ON c.account=n.king_account AND c.slot=n.king_slot WHERE n.nation=?1",
        [nation],
        |r| r.get(0),
    )
    .unwrap_or_default()
}

/// Reply to the click on an election official (79) or chamberlain (80).
pub(crate) fn open(lobby: &Lobby, account: &str, s: &Session, kind: u8) -> Vec<Vec<u8>> {
    let nation = s.character.nation();
    let db = lobby.db.lock().unwrap();
    if kind == NPC_ELECTION {
        let name = king_name(&db, nation);
        let mut p = vec![0x78, 5, name.len() as u8];
        p.extend(name.as_bytes());
        return vec![p];
    }
    let row: rusqlite::Result<(i64, i64)> = db.query_row(
        "SELECT territory_tax,treasury FROM king_nations WHERE nation=?1",
        [nation],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    let Ok((tax, treasury)) = row else {
        return Vec::new();
    };
    let mut p = vec![0x78, 3, 1];
    p.extend(if is_king(&db, account, s) { 1i16 } else { 2 }.to_le_bytes());
    p.extend(u32::try_from(tax).unwrap_or(u32::MAX).to_le_bytes());
    p.extend(u32::try_from(treasury).unwrap_or(u32::MAX).to_le_bytes());
    vec![p]
}

pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    payload: &[u8],
) -> Vec<Vec<u8>> {
    if !(s.entered && !s.zone_loading && s.skills.hp > 0)
        || payload.len() < 3
        || !(1..=2).contains(&s.character.nation())
    {
        return Vec::new();
    }
    let (sub, rest) = (payload[2], &payload[3..]);
    match payload[1] {
        1 => election(lobby, account, s, sub, rest),
        2 if matches!(sub, 8 | 9) && rest.is_empty() => vec![code(&[2, sub], -1)],
        3 => tax(lobby, account, s, sub, rest),
        4 => event(lobby, account, s, sub, rest),
        _ => Vec::new(),
    }
}

fn election(lobby: &Lobby, account: &str, s: &mut Session, sub: u8, rest: &[u8]) -> Vec<Vec<u8>> {
    let nation = s.character.nation();
    let me = s.character.name.clone();
    let db = lobby.db.lock().unwrap();
    let Ok((phase, at)) = phase_of(&db, nation) else {
        return Vec::new();
    };
    match sub {
        1 if rest.is_empty() => {
            let t = if (NOMINATION..=ELECTION).contains(&phase) {
                at
            } else {
                let (_, d, h, m) = schedule(&db, nation).unwrap_or((true, 8, 0, 0));
                occurrence(d, h, m, Local::now().timestamp())
            };
            let dt = Local
                .timestamp_opt(t, 0)
                .single()
                .unwrap_or_else(Local::now);
            vec![vec![
                0x78,
                1,
                1,
                1,
                dt.month() as u8,
                dt.day() as u8,
                dt.hour() as u8,
                dt.minute() as u8,
            ]]
        }
        2 if near(lobby, s, NPC_ELECTION) => {
            let Some(nominee) = short_string(rest).and_then(name_arg) else {
                return Vec::new();
            };
            let reply = |c: i16| vec![code(&[1, 2], c)];
            if phase != NOMINATION {
                return reply(-2);
            }
            let unused: Option<i64> = db
                .query_row(
                    "SELECT used FROM king_senators WHERE nation=?1 AND name=?2",
                    params![nation, me],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            if unused != Some(0) {
                return reply(-3);
            }
            let who: Option<(String, u8, String, u8)> = db
                .query_row(
                    "SELECT account,slot,name,race FROM lobby_characters WHERE name=?1",
                    [&nominee],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((acc, slot, canon, race)) = who else {
                return reply(-1);
            };
            if (if race < 10 { 1 } else { 2 }) != nation {
                return reply(-4);
            }
            let taken: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM king_candidates WHERE nation=?1 AND name=?2)
                     OR EXISTS(SELECT 1 FROM king_resigned WHERE nation=?1 AND name=?2)",
                    params![nation, canon],
                    |r| r.get(0),
                )
                .unwrap_or(true);
            if taken {
                return reply(-5);
            }
            let clan: i64 = db
                .query_row(
                    "SELECT clan_id FROM clan_members WHERE account=?1 AND slot=?2",
                    params![acc, slot],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(0);
            let saved = db.unchecked_transaction().and_then(|tx| {
                tx.execute(
                    "INSERT INTO king_candidates(nation,name,clan_id) VALUES(?1,?2,?3)",
                    params![nation, canon, clan],
                )?;
                tx.execute(
                    "UPDATE king_senators SET used=1 WHERE nation=?1 AND name=?2",
                    params![nation, me],
                )?;
                tx.commit()
            });
            drop(db);
            if saved.is_err() {
                return reply(-5);
            }
            crate::event_runtime::notice(
                lobby,
                None,
                Some(nation),
                &format!("{me} has nominated {canon} as a King."),
            );
            reply(1)
        }
        3 => board(lobby, &db, s, phase, rest),
        4 if near(lobby, s, NPC_ELECTION) => poll(&db, account, s, phase, rest),
        5 if rest.is_empty() && near(lobby, s, NPC_ELECTION) => {
            let reply = |c: i16| vec![code(&[1, 5], c)];
            if phase != NOMINATION {
                return reply(-2);
            }
            let removed = db
                .execute(
                    "DELETE FROM king_candidates WHERE nation=?1 AND name=?2",
                    params![nation, me],
                )
                .unwrap_or(0);
            if removed == 0 {
                return reply(-3);
            }
            let _ = db.execute(
                "INSERT OR IGNORE INTO king_resigned(nation,name) VALUES(?1,?2)",
                params![nation, me],
            );
            reply(1)
        }
        _ => Vec::new(),
    }
}

fn board(lobby: &Lobby, db: &Connection, s: &Session, phase: i64, rest: &[u8]) -> Vec<Vec<u8>> {
    let nation = s.character.nation();
    let open = (NOMINATION..=ELECTION).contains(&phase);
    match rest.first() {
        Some(1) if rest.len() >= 3 && near(lobby, s, NPC_ELECTION) => {
            let reply = |c: i16| vec![code(&[1, 3, 1], c)];
            let len = usize::from(u16::from_le_bytes([rest[1], rest[2]]));
            let text = &rest[3..];
            if !open {
                return reply(-1);
            }
            if text.len() != len || len == 0 || len > 480 {
                return reply(-2);
            }
            let changed = db
                .execute(
                    "UPDATE king_candidates SET notice=?3 WHERE nation=?1 AND name=?2",
                    params![nation, s.character.name, text],
                )
                .unwrap_or(0);
            reply(if changed == 1 { 1 } else { -3 })
        }
        Some(2) if rest.len() >= 2 => {
            let sub = rest[1];
            let path = [1, 3, 2, sub];
            if !open {
                return vec![code(&path, -1)];
            }
            if sub == 1 && rest.len() == 2 {
                let names: Vec<String> = db
                    .prepare("SELECT name FROM king_candidates WHERE nation=?1 ORDER BY rowid")
                    .and_then(|mut q| {
                        q.query_map([nation], |r| r.get(0))?
                            .collect::<Result<_, _>>()
                    })
                    .unwrap_or_default();
                let mut p = code(&path, 1);
                p.push(names.len().min(255) as u8);
                for n in names.iter().take(255) {
                    p.push(n.len() as u8);
                    p.extend(n.as_bytes());
                }
                vec![p]
            } else if sub == 2 {
                let Some(name) = short_string(&rest[2..]).and_then(name_arg) else {
                    return Vec::new();
                };
                let notice: Option<Vec<u8>> = db
                    .query_row(
                        "SELECT notice FROM king_candidates WHERE nation=?1 AND name=?2",
                        params![nation, name],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                match notice {
                    None => vec![code(&path, -1)],
                    Some(n) if n.is_empty() => vec![code(&path, -2)],
                    Some(n) => {
                        let mut p = code(&path, 1);
                        p.extend((n.len() as u16).to_le_bytes());
                        p.extend(n);
                        vec![p]
                    }
                }
            } else {
                Vec::new()
            }
        }
        Some(5) if rest.len() == 1 => vec![code(&[1, 3, 5], if open { 1 } else { -1 })],
        _ => Vec::new(),
    }
}

fn poll(db: &Connection, account: &str, s: &Session, phase: i64, rest: &[u8]) -> Vec<Vec<u8>> {
    let nation = s.character.nation();
    match rest.first() {
        Some(1) if rest.len() == 1 => {
            let path = [1, 4, 1];
            if phase != ELECTION {
                return vec![code(&path, -1)];
            }
            let rows: Vec<(String, String)> = db
                .prepare(
                    "SELECT k.name,COALESCE(c.name,'') FROM king_candidates k
                     LEFT JOIN clans c ON c.id=k.clan_id WHERE k.nation=?1 ORDER BY k.rowid",
                )
                .and_then(|mut q| {
                    q.query_map([nation], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<Result<_, _>>()
                })
                .unwrap_or_default();
            let mut p = code(&path, 1);
            p.push(rows.len().min(255) as u8);
            for (name, clan) in rows.iter().take(255) {
                for text in [name, clan] {
                    p.push(text.len() as u8);
                    p.extend(text.as_bytes());
                }
            }
            vec![p]
        }
        Some(2) => {
            let reply = |c: i16| vec![code(&[1, 4, 2], c)];
            let Some(name) = short_string(&rest[1..]).and_then(name_arg) else {
                return Vec::new();
            };
            if phase != ELECTION {
                return reply(-1);
            }
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM king_candidates WHERE nation=?1 AND name=?2)",
                    params![nation, name],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if !exists {
                return reply(-2);
            }
            if s.progress.level < MIN_VOTE_LEVEL {
                return reply(-4);
            }
            let voted = db.unchecked_transaction().and_then(|tx| {
                let n = tx.execute(
                    "INSERT OR IGNORE INTO king_ballots(account,nation,candidate) VALUES(?1,?2,?3)",
                    params![account, nation, name],
                )?;
                if n == 1 {
                    tx.execute(
                        "UPDATE king_candidates SET votes=votes+1 WHERE nation=?1 AND name=?2",
                        params![nation, name],
                    )?;
                }
                tx.commit()?;
                Ok(n)
            });
            reply(match voted {
                Ok(1) => 1,
                _ => -3,
            })
        }
        _ => Vec::new(),
    }
}

fn tax(lobby: &Lobby, account: &str, s: &mut Session, sub: u8, rest: &[u8]) -> Vec<Vec<u8>> {
    if !matches!(sub, 2 | 3 | 4 | 5 | 7) || !near(lobby, s, NPC_TREASURY) {
        return Vec::new();
    }
    let nation = s.character.nation();
    let db = lobby.db.lock().unwrap();
    if !is_king(&db, account, s) {
        return vec![code(&[3, sub], -1)];
    }
    match (sub, rest) {
        (3, []) => {
            let t: u8 = db
                .query_row(
                    "SELECT tariff FROM king_nations WHERE nation=?1",
                    [nation],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let mut p = code(&[3, 3], 1);
            p.push(t);
            vec![p]
        }
        (4, [rate]) => {
            if *rate > 10 {
                return vec![code(&[3, 4], -2)];
            }
            if db
                .execute(
                    "UPDATE king_nations SET tariff=?2 WHERE nation=?1",
                    params![nation, rate],
                )
                .is_err()
            {
                return Vec::new();
            }
            drop(db);
            let mut p = code(&[3, 4], 1);
            p.extend([*rate, nation]);
            let me = s.player_id;
            // Others only matter while standing in the homeland the rate covers.
            to_players(lobby, &p, |o| {
                o.character.nation() == nation && o.position.zone == nation && o.player_id != me
            });
            vec![p]
        }
        (2, []) => {
            let slot = s.character.slot;
            let result = db.unchecked_transaction().and_then(|tx| {
                // Tax income is also part of the treasury, so only what the treasury
                // still holds can be withdrawn; both pools drop by that amount.
                let tax: i64 = tx.query_row(
                    "SELECT MIN(territory_tax,treasury) FROM king_nations WHERE nation=?1",
                    [nation],
                    |r| r.get(0),
                )?;
                let coins = i64::from(starter::coins(&tx, account, slot)?);
                if coins + tax > COIN_CAP {
                    return Ok(None);
                }
                tx.execute(
                    "UPDATE king_nations SET territory_tax=0,treasury=treasury-?2 WHERE nation=?1",
                    params![nation, tax],
                )?;
                tx.execute(
                    "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                    params![account, slot, coins + tax],
                )?;
                tx.commit()?;
                Ok(Some((coins + tax, tax)))
            });
            match result {
                Ok(Some((coins, tax))) => {
                    s.coins = coins as u32;
                    let mut p = code(&[3, 2], 1);
                    p.extend((coins as u32).to_le_bytes());
                    p.extend((tax as u32).to_le_bytes());
                    vec![p]
                }
                _ => vec![code(&[3, 2], -2)],
            }
        }
        (5, []) => {
            // Tribute: nothing feeds it, so there is never anything to pay.
            let mut p = code(&[3, 5], 1);
            p.extend(0u32.to_le_bytes());
            p.extend(s.coins.to_le_bytes());
            vec![p]
        }
        (7, []) => scepter(lobby, &db, account, s),
        _ => Vec::new(),
    }
}

/// `78 03 07`: hands the king one scepter. Known 1453 behavior: -1 when one is
/// already carried, -2 without a free slot, else the item is given. The known
/// server calls its give routine twice, which is a duplicate-item bug, so one
/// scepter is given here; overweight also answers -2. Only the bag is checked
/// (a stored or equipped scepter is not tracked, as on 1453).
fn scepter(lobby: &Lobby, db: &Connection, account: &str, s: &mut Session) -> Vec<Vec<u8>> {
    let slot = s.character.slot;
    let Some(catalog) = lobby.combat.as_ref() else {
        return vec![code(&[3, 7], -2)];
    };
    let Some(durability) = catalog.item(KING_SCEPTER).map(|(row, ext)| {
        (crate::combat::integer(row, 19) + ext.map_or(0, |e| crate::combat::integer(e, 12)))
            .clamp(0, i32::from(u16::MAX)) as u16
    }) else {
        return vec![code(&[3, 7], -2)];
    };
    let given = db.unchecked_transaction().and_then(|tx| {
        let before = starter::inventory(&tx, account, slot)?;
        if before.iter().any(|i| i.id == KING_SCEPTER) {
            return Ok(Err(-1));
        }
        let mut bag = before;
        let Some(free) = bag.iter().position(|i| i.id == 0) else {
            return Ok(Err(-2));
        };
        bag[free] = starter::Item {
            flag: 0,
            id: KING_SCEPTER,
            durability,
            count: 1,
        };
        if crate::letters::overweight(lobby, s, &bag).unwrap_or(true) {
            return Ok(Err(-2));
        }
        let coins = starter::coins(&tx, account, slot)?;
        crate::letters::write_bag(&tx, account, slot, &before, &bag, coins)?;
        tx.commit()?;
        Ok(Ok((bag, coins)))
    });
    match given {
        Ok(Ok((bag, coins))) => {
            let mut out = crate::letters::apply(lobby, s, bag, coins);
            out.push(code(&[3, 7], 1));
            out
        }
        Ok(Err(c)) => vec![code(&[3, 7], c)],
        Err(_) => vec![code(&[3, 7], -2)],
    }
}

fn event(lobby: &Lobby, account: &str, s: &mut Session, sub: u8, rest: &[u8]) -> Vec<Vec<u8>> {
    if !(1..=6).contains(&sub) {
        return Vec::new();
    }
    let nation = s.character.nation();
    let db = lobby.db.lock().unwrap();
    if !is_king(&db, account, s) {
        return vec![code(&[4, sub], -1)];
    }
    let reply = |c: i16| vec![code(&[4, sub], c)];
    let spend = |cost: i64| {
        db.execute(
            "UPDATE king_nations SET treasury=treasury-?2 WHERE nation=?1 AND treasury>=?2",
            params![nation, cost],
        )
        .unwrap_or(0)
            == 1
    };
    let now = Local::now().timestamp();
    let who = nation_name(nation);
    match (sub, rest) {
        (1 | 2, [amount]) => {
            let (ok, unit, percent, until, text) = if sub == 1 {
                (
                    (1..=3).contains(amount),
                    NOAH_UNIT,
                    "noah_percent",
                    "noah_until",
                    "increased item drop rate",
                )
            } else {
                (
                    matches!(amount, 10 | 30 | 50),
                    EXP_UNIT,
                    "exp_percent",
                    "exp_until",
                    "increased experience point",
                )
            };
            if !ok {
                return Vec::new();
            }
            let cost = unit * i64::from(*amount);
            let done = db.unchecked_transaction().and_then(|tx| {
                let n = tx.execute(
                    &format!(
                        "UPDATE king_nations SET treasury=treasury-?2,{percent}=?3,{until}=?4
                         WHERE nation=?1 AND treasury>=?2"
                    ),
                    params![nation, cost, amount, now + EVENT_SECS],
                )?;
                tx.commit()?;
                Ok(n)
            });
            if done.ok() != Some(1) {
                return reply(-3);
            }
            drop(db);
            sync(lobby);
            apply(
                lobby,
                vec![announce(
                    nation,
                    format!("The {who} King has initiated the {amount} (percent) {text} event."),
                )],
            );
            Vec::new()
        }
        (3, r) => {
            // Known 1453 behavior silently ignores amount 0, which leaves the client
            // without any answer for a mistyped `/Prize <name> <amount>`; every
            // invalid request is answered -2 here instead.
            let Some((&[a, b, c, d], tail)) = r.split_first_chunk::<4>() else {
                return reply(-2);
            };
            let coins = i64::from(u32::from_le_bytes([a, b, c, d]));
            let Some(name) = short_string(tail).and_then(name_arg) else {
                return reply(-2);
            };
            if coins == 0 {
                return reply(-2);
            }
            let target = {
                let hub = lobby.social.lock().unwrap();
                hub.named(&name).and_then(|id| {
                    hub.players.get(&id).map(|p| {
                        (
                            id,
                            p.account.clone(),
                            p.s.character.slot,
                            p.s.character.nation(),
                            p.s.character.name.clone(),
                        )
                    })
                })
            };
            let Some((id, tacc, tslot, tnation, tname)) = target.filter(|t| t.3 == nation) else {
                return reply(-2);
            };
            let treasury: i64 = db
                .query_row(
                    "SELECT treasury FROM king_nations WHERE nation=?1",
                    [nation],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if treasury < coins {
                return reply(-4);
            }
            let paid = db.unchecked_transaction().and_then(|tx| {
                let have = i64::from(starter::coins(&tx, &tacc, tslot)?);
                if have + coins > COIN_CAP {
                    return Ok(None);
                }
                tx.execute(
                    "UPDATE king_nations SET treasury=treasury-?2 WHERE nation=?1",
                    params![nation, coins],
                )?;
                tx.execute(
                    "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                    params![tacc, tslot, have + coins],
                )?;
                tx.commit()?;
                Ok(Some(have + coins))
            });
            let Ok(Some(after)) = paid else {
                return reply(-3);
            };
            drop(db);
            let mut gold = vec![0x26, 1, 255];
            gold.extend(GOLD.to_le_bytes());
            gold.extend((coins.min(65535) as u16).to_le_bytes());
            gold.extend((after as u32).to_le_bytes());
            let mut out = Vec::new();
            if id == s.player_id {
                s.coins = after as u32;
                out.push(gold);
            } else {
                let mut hub = lobby.social.lock().unwrap();
                if let Some(p) = hub.players.get_mut(&id) {
                    p.s.coins = after as u32;
                }
                hub.refresh.insert(id);
                hub.send(id, gold);
            }
            let _ = tnation;
            apply(
                lobby,
                vec![announce(
                    nation,
                    format!("The {who} King has awarded {tname} {coins} coins as a reward."),
                )],
            );
            out
        }
        (5, [kind, amount]) if (1..=3).contains(kind) && (1..=100).contains(amount) => {
            if !spend(WEATHER_COST) {
                return reply(-3);
            }
            drop(db);
            lobby
                .sky
                .lock()
                .unwrap()
                .set_king_weather(*kind, *amount, &Local::now());
            let text = match kind {
                1 => "cleared the weather",
                2 => "summoned the rain clouds",
                _ => "summoned the snow storm",
            };
            apply(
                lobby,
                vec![announce(nation, format!("The {who} King has {text}."))],
            );
            Vec::new()
        }
        (6, r) => {
            let Some(text) = short_string(r).filter(|t| (1..=256).contains(&t.len())) else {
                return Vec::new();
            };
            drop(db);
            let mut p = code(&[4, 6], 1);
            p.push(text.len() as u8);
            p.extend(text);
            to_players(lobby, &p, |o| o.character.nation() == nation);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

// ---- operator commands -----------------------------------------------------------

fn nations(word: Option<&str>) -> Option<Vec<u8>> {
    match word {
        None | Some("all") => Some(vec![1, 2]),
        Some("karus" | "1") => Some(vec![1]),
        Some("elmorad" | "2") => Some(vec![2]),
        _ => None,
    }
}

const USAGE: &str = "Use op king status|start|advance|stop [karus|elmorad], crown <karus|elmorad> <name>, dethrone <karus|elmorad>, fund <karus|elmorad> <coins>.";

/// `op king ...`: start, step or cancel an election, appoint or remove a king.
pub(crate) fn command(lobby: &Lobby, args: &str) -> Vec<String> {
    let mut words = args.split_ascii_whitespace();
    let verb = words.next().unwrap_or("status");
    let first = words.next();
    let now = Local::now().timestamp();
    let mut effects = Vec::new();
    let lines = {
        let db = lobby.db.lock().unwrap();
        match verb {
            "status" => [1u8, 2]
                .iter()
                .map(|&n| {
                    let (phase, at) = phase_of(&db, n).unwrap_or((0, 0));
                    let row: (i64, i64, i64, i64) = db
                        .query_row(
                            "SELECT tariff,territory_tax,treasury,(SELECT COUNT(*) FROM king_candidates WHERE nation=?1) FROM king_nations WHERE nation=?1",
                            [n],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                        )
                        .unwrap_or_default();
                    format!(
                        "{}: phase {phase} election_at {at}, king '{}', tariff {}%, tax {}, treasury {}, candidates {}.",
                        nation_name(n),
                        king_name(&db, n),
                        row.0, row.1, row.2, row.3
                    )
                })
                .collect(),
            "start" | "advance" | "stop" => {
                let Some(list) = nations(first) else {
                    return vec![USAGE.into()];
                };
                let mut lines = Vec::new();
                for n in list {
                    let (phase, _) = phase_of(&db, n).unwrap_or((0, 0));
                    let result = match verb {
                        "stop" => clear_lists(&db, n)
                            .and_then(|_| {
                                db.execute(
                                    "UPDATE king_nations SET phase=0,election_at=0 WHERE nation=?1",
                                    [n],
                                )
                            })
                            .map(|_| Vec::new()),
                        "start" if phase != NONE && phase != TERM => {
                            lines.push(format!("{}: an election is already running.", nation_name(n)));
                            continue;
                        }
                        _ => db.unchecked_transaction().and_then(|tx| {
                            let fx = step(&tx, n, now, true)?;
                            tx.commit()?;
                            Ok(fx)
                        }),
                    };
                    match result {
                        Ok(fx) => {
                            effects.extend(fx);
                            lines.push(format!("{}: phase {}.", nation_name(n), phase_of(&db, n).map_or(-1, |p| p.0)));
                        }
                        Err(e) => lines.push(format!("{}: failed ({e}).", nation_name(n))),
                    }
                }
                lines
            }
            "crown" => {
                let (Some(list), Some(name)) = (nations(first).filter(|l| l.len() == 1), words.next()) else {
                    return vec![USAGE.into()];
                };
                let n = list[0];
                let who: Option<(String, u8, u8)> = db
                    .query_row(
                        "SELECT account,slot,race FROM lobby_characters WHERE name=?1",
                        [name],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();
                match who.filter(|w| (if w.2 < 10 { 1 } else { 2 }) == n) {
                    Some((acc, slot, _)) => {
                        let _ = db.execute(
                            "UPDATE king_nations SET king_account=?2,king_slot=?3 WHERE nation=?1",
                            params![n, acc, slot],
                        );
                        vec![format!("{name} is now King of {}.", nation_name(n))]
                    }
                    None => vec!["No such character of that nation.".into()],
                }
            }
            "dethrone" => {
                let Some(list) = nations(first).filter(|l| l.len() == 1) else {
                    return vec![USAGE.into()];
                };
                let _ = db.execute(
                    "UPDATE king_nations SET king_account=NULL,king_slot=NULL WHERE nation=?1",
                    [list[0]],
                );
                vec![format!("{} has no King.", nation_name(list[0]))]
            }
            "fund" => {
                let (Some(list), Some(amount)) = (
                    nations(first).filter(|l| l.len() == 1),
                    words.next().and_then(|a| a.parse::<i64>().ok()).filter(|a| (1..=COIN_CAP * 4).contains(a)),
                ) else {
                    return vec![USAGE.into()];
                };
                let _ = db.execute(
                    "UPDATE king_nations SET treasury=treasury+?2 WHERE nation=?1",
                    params![list[0], amount],
                );
                vec![format!("Added {amount} coins to the {} treasury.", nation_name(list[0]))]
            }
            _ => vec![USAGE.into()],
        }
    };
    apply(lobby, effects);
    sync(lobby);
    lines
}

pub(crate) async fn handle(
    sock: &mut tokio::net::TcpStream,
    peer: std::net::SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) {
    for packet in process(lobby, account, session, payload) {
        crate::send_response(sock, peer, &None, &packet, "KING").await;
    }
}
