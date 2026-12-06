//! Clan national point (NP) fund: automatic contribution, `donate`, refunds.
//!
//! Known 1453 server behavior: in a promoted clan whose point method is
//! "auto" (0, the default) a member who gains NP hands over a small part of
//! that gain to the clan fund (1 NP for up to 5 members, rising by one per
//! further 5 members to 7 above 30), and the member's donated total grows by
//! the same amount. Members can also donate NP directly; the member must keep
//! at least `MIN_NP_TO_DONATE`. Whoever leaves or is removed gets 30% of their
//! donated total back and the fund loses it.
//!
//! Owner rules: only Knights clans (rank 2, the only promoted type the native
//! client knows) take part; the native client has no donation window, so
//! donation, the list and the point method are chat commands (`donate`,
//! `donations`, `clancontribution`, slash optional); monthly NP is never reduced; the fund is
//! only stored, and it counts towards the clan grade and ranking.
use crate::{
    clans,
    lobby::Lobby,
    operator_chat::notice,
    quest_rewards::{self, Totals},
    social::Hub,
    world_entry::Session,
};
use rusqlite::{Connection, OptionalExtension, params};

/// A donor keeps at least this many NP.
pub(crate) const MIN_NP_TO_DONATE: u32 = 1000;
/// Share of the donated total returned when a member leaves (percent).
const REFUND_PERCENT: u64 = 30;
const NP_MAX: u32 = 2_100_000_000;
/// `clan_progress.rank` of a Knights (promoted) clan.
const KNIGHTS_RANK: u8 = 2;
/// Lines of `/donations` before the rest is summarised.
const LIST_LINES: usize = 10;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("clan_fund.sql"))
}

/// NP taken from each gain by member count (known 1453 server table).
pub(crate) fn per_gain(members: u32) -> u32 {
    match members {
        0..=5 => 1,
        6..=10 => 2,
        11..=15 => 3,
        16..=20 => 4,
        21..=25 => 5,
        26..=30 => 6,
        _ => 7,
    }
}

/// Automatic contribution that applies to one member's gains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub clan: u16,
    pub per_gain: u32,
}

impl Rule {
    /// The part of `gain` that goes to the fund; never more than the gain.
    pub(crate) fn take(&self, gain: u32) -> u32 {
        gain.min(self.per_gain)
    }
}

fn missing_table(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(_, Some(m)) if m.starts_with("no such table"))
}

/// The contribution rule of a member, `None` outside Knights clans or when the
/// chief switched the point method off.
pub(crate) fn rule_for(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<Option<Rule>> {
    let row = db
        .query_row(
            "SELECT m.clan_id,COALESCE(p.rank,1),COALESCE(f.auto_contribution,1),
            (SELECT count(*) FROM clan_members WHERE clan_id=m.clan_id)
            FROM clan_members m LEFT JOIN clan_progress p ON p.clan_id=m.clan_id
            LEFT JOIN clan_funds f ON f.clan_id=m.clan_id
            WHERE m.account=?1 AND m.slot=?2",
            params![account, slot],
            |r| {
                Ok((
                    r.get::<_, u16>(0)?,
                    r.get::<_, u8>(1)?,
                    r.get::<_, u8>(2)?,
                    r.get::<_, u32>(3)?,
                ))
            },
        )
        .optional();
    match row {
        Ok(Some((clan, rank, auto, members))) if rank == KNIGHTS_RANK && auto == 1 => {
            Ok(Some(Rule {
                clan,
                per_gain: per_gain(members),
            }))
        }
        Ok(_) => Ok(None),
        Err(e) if missing_table(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Adds `amount` to the clan fund and the member's donated total.
pub(crate) fn credit(
    db: &Connection,
    clan: u16,
    account: &str,
    slot: u8,
    amount: u32,
) -> rusqlite::Result<()> {
    if amount == 0 {
        return Ok(());
    }
    db.execute(
        "INSERT INTO clan_funds(clan_id,balance) VALUES(?1,MIN(?2,?3))
        ON CONFLICT(clan_id) DO UPDATE SET balance=MIN(balance+?2,?3)",
        params![clan, amount, NP_MAX],
    )?;
    db.execute(
        "INSERT INTO clan_donations VALUES(?1,?2,?3,MIN(?4,?5))
        ON CONFLICT(account,slot) DO UPDATE SET donated=MIN(donated+?4,?5),clan_id=excluded.clan_id",
        params![account, slot, clan, amount, NP_MAX],
    )?;
    Ok(())
}

/// Takes the contribution out of one NP `gain` and credits the fund; returns
/// the amount taken (0 outside Knights clans). The caller keeps the rest.
pub(crate) fn contribute(
    db: &Connection,
    account: &str,
    slot: u8,
    gain: u32,
) -> rusqlite::Result<u32> {
    let Some(rule) = rule_for(db, account, slot)? else {
        return Ok(0);
    };
    let taken = rule.take(gain);
    credit(db, rule.clan, account, slot, taken)?;
    Ok(taken)
}

pub(crate) fn balance(db: &Connection, clan: u16) -> rusqlite::Result<u32> {
    Ok(db
        .query_row(
            "SELECT balance FROM clan_funds WHERE clan_id=?1",
            [clan],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn save_np(db: &Connection, account: &str, slot: u8, t: &Totals) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO character_quest_rewards VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account,slot) DO UPDATE SET experience=excluded.experience,loyalty=excluded.loyalty,monthly=excluded.monthly",
        params![account, slot, t.experience, t.loyalty, t.monthly],
    )?;
    Ok(())
}

/// Why a donation was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    NoClan,
    NotKnights,
    Amount,
    TooMuch,
    KeepMinimum,
}

impl Refusal {
    fn text(&self) -> String {
        match self {
            Refusal::NoClan => "You are not in a clan.".into(),
            Refusal::NotKnights => "Only Knights clans have a clan fund.".into(),
            Refusal::Amount => "Usage: cmd donate <NP>".into(),
            Refusal::TooMuch => "You do not have that many NP.".into(),
            Refusal::KeepMinimum => format!("You must keep at least {MIN_NP_TO_DONATE} NP."),
        }
    }
}

/// A committed donation: new NP totals and fund.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Donated {
    pub totals: Totals,
    pub fund: u32,
}

/// Moves `amount` NP from a member to the fund in one transaction. Monthly NP
/// stays unchanged. A refused donation changes nothing.
pub(crate) fn donate(
    db: &Connection,
    account: &str,
    slot: u8,
    amount: u32,
) -> Result<Result<Donated, Refusal>, rusqlite::Error> {
    let tx = db.unchecked_transaction()?;
    let info = clans::load(&tx, account, slot)?;
    if info.id == 0 {
        return Ok(Err(Refusal::NoClan));
    }
    if info.rank != KNIGHTS_RANK {
        return Ok(Err(Refusal::NotKnights));
    }
    if amount == 0 {
        return Ok(Err(Refusal::Amount));
    }
    let mut totals = quest_rewards::load(&tx, account, slot)?;
    if amount > totals.loyalty {
        return Ok(Err(Refusal::TooMuch));
    }
    if totals.loyalty - amount < MIN_NP_TO_DONATE {
        return Ok(Err(Refusal::KeepMinimum));
    }
    totals.loyalty -= amount;
    save_np(&tx, account, slot, &totals)?;
    credit(&tx, info.id, account, slot, amount)?;
    let fund = balance(&tx, info.id)?;
    tx.commit()?;
    Ok(Ok(Donated { totals, fund }))
}

/// NP returned to a member who left or was removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refund {
    pub account: String,
    pub slot: u8,
    pub amount: u32,
    pub totals: Totals,
}

/// Settles a leaving member: 30% of the donated total goes to their NP (saved
/// even when they are offline) and comes out of the fund, and the record is
/// removed. Call inside the transaction that removes the membership.
pub(crate) fn refund_member(
    tx: &Connection,
    clan: u16,
    account: &str,
    slot: u8,
) -> rusqlite::Result<Option<Refund>> {
    let donated: Option<u64> = tx
        .query_row(
            "SELECT donated FROM clan_donations WHERE account=?1 AND slot=?2",
            params![account, slot],
            |r| r.get(0),
        )
        .optional()?;
    let Some(donated) = donated else {
        return Ok(None);
    };
    tx.execute(
        "DELETE FROM clan_donations WHERE account=?1 AND slot=?2",
        params![account, slot],
    )?;
    let mut totals = quest_rewards::load(tx, account, slot)?;
    // Only what the member can still hold leaves the fund.
    let amount = u32::try_from(donated * REFUND_PERCENT / 100)
        .unwrap_or(NP_MAX)
        .min(NP_MAX.saturating_sub(totals.loyalty));
    if amount == 0 {
        return Ok(None);
    }
    tx.execute(
        "UPDATE clan_funds SET balance=MAX(balance-?2,0) WHERE clan_id=?1",
        params![clan, amount],
    )?;
    totals.loyalty += amount;
    save_np(tx, account, slot, &totals)?;
    Ok(Some(Refund {
        account: account.to_owned(),
        slot,
        amount,
        totals,
    }))
}

/// Refunds every current member of a clan (disband); call before deleting them.
pub(crate) fn refund_all(tx: &Connection, clan: u16) -> rusqlite::Result<Vec<Refund>> {
    let members: Vec<(String, u8)> = tx
        .prepare("SELECT account,slot FROM clan_members WHERE clan_id=?1")?
        .query_map([clan], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (account, slot) in members {
        out.extend(refund_member(tx, clan, &account, slot)?);
    }
    Ok(out)
}

/// Shows committed refunds to online members: the hub copy changes, the NP
/// packet goes out, and everyone but the acting session (updated directly)
/// reloads their own save so their task cannot overwrite the refund.
pub(crate) fn apply_refunds(h: &mut Hub, mut own: Option<&mut Session>, refunds: &[Refund]) {
    for r in refunds {
        let Some(id) = h
            .players
            .iter()
            .find(|(_, p)| {
                p.account.eq_ignore_ascii_case(&r.account) && p.s.character.slot == r.slot
            })
            .map(|(&id, _)| id)
        else {
            continue;
        };
        if let Some(p) = h.players.get_mut(&id) {
            p.s.rewards.loyalty = r.totals.loyalty;
            p.s.rewards.monthly = r.totals.monthly;
        }
        match own.as_deref_mut() {
            Some(s) if s.player_id == id => {
                s.rewards.loyalty = r.totals.loyalty;
                s.rewards.monthly = r.totals.monthly;
            }
            _ => {
                h.progress_refresh.insert(id);
            }
        }
        h.send(
            id,
            crate::pvp::loyalty_packet(r.totals.loyalty, r.totals.monthly),
        );
    }
}

/// `donate <NP>`, `donations` and `clancontribution [on|off]` (slash optional). Returns the
/// packets for the sender, or `None` when the text is another command.
pub(crate) fn command(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    text: &[u8],
) -> Option<Vec<Vec<u8>>> {
    let text = std::str::from_utf8(text).ok()?.trim();
    // Bare or slashed: the native client keeps unknown slash commands locally.
    let text = text.strip_prefix('/').unwrap_or(text);
    let mut words = text.split_whitespace();
    let name = words.next()?.to_ascii_lowercase();
    let args: Vec<&str> = words.collect();
    let reply = |t: &str| Some(vec![notice(t.as_bytes())]);
    match name.as_str() {
        "donate" => {
            let amount = match args.as_slice() {
                [n] => n.parse::<u32>().unwrap_or(0),
                _ => 0,
            };
            if s.skills.hp == 0 || s.zone_loading {
                return reply("You cannot donate now.");
            }
            let db = lobby.db.lock().unwrap();
            match donate(&db, account, s.character.slot, amount) {
                Ok(Ok(done)) => {
                    s.rewards = done.totals;
                    // Lock order: database, then social hub.
                    let mut hub = lobby.social.lock().unwrap();
                    if let Some(p) = hub.players.get_mut(&s.player_id) {
                        p.s.rewards.loyalty = done.totals.loyalty;
                    }
                    drop(hub);
                    publish_standings(lobby, &db);
                    Some(vec![
                        crate::quest_rewards::loyalty_packet(s),
                        notice(
                            format!(
                                "Donated {amount} NP. You have {} NP; clan fund: {} NP.",
                                done.totals.loyalty, done.fund
                            )
                            .as_bytes(),
                        ),
                    ])
                }
                Ok(Err(refusal)) => reply(&refusal.text()),
                Err(error) => {
                    tracing::error!(%error, "clan donation failed");
                    reply("The donation could not be saved.")
                }
            }
        }
        "donations" if args.is_empty() => {
            let db = lobby.db.lock().unwrap();
            Some(list(&db, account, s.character.slot))
        }
        "clancontribution" if args.len() <= 1 => {
            let db = lobby.db.lock().unwrap();
            reply(&set_method(&db, account, s.character.slot, args.first()))
        }
        "donations" | "clancontribution" => reply("Invalid command usage."),
        _ => None,
    }
}

/// Re-ranks clans after the fund changed and tells the players.
fn publish_standings(lobby: &Lobby, db: &Connection) {
    match db
        .unchecked_transaction()
        .and_then(|tx| crate::clan_ranking::refresh(&tx).and_then(|c| tx.commit().map(|_| c)))
    {
        Ok(changed) if !changed.is_empty() => {
            let mut hub = lobby.social.lock().unwrap();
            crate::clan_ranking::publish(&mut hub, &changed);
        }
        Ok(_) => {}
        Err(error) => tracing::error!(%error, "clan ranking refresh failed"),
    }
}

fn list(db: &Connection, account: &str, slot: u8) -> Vec<Vec<u8>> {
    let info = match clans::load(db, account, slot) {
        Ok(i) => i,
        Err(_) => return vec![notice(b"The clan could not be read.")],
    };
    if info.id == 0 {
        return vec![notice(b"You are not in a clan.")];
    }
    if info.rank != KNIGHTS_RANK {
        return vec![notice(b"Only Knights clans have a clan fund.")];
    }
    let rows = db
        .prepare(
            "SELECT c.name,COALESCE(d.donated,0) FROM clan_members m
            JOIN lobby_characters c USING(account,slot)
            LEFT JOIN clan_donations d USING(account,slot)
            WHERE m.clan_id=?1 ORDER BY COALESCE(d.donated,0) DESC,c.name",
        )
        .and_then(|mut q| {
            q.query_map([info.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        });
    let Ok(rows) = rows else {
        return vec![notice(b"The clan could not be read.")];
    };
    let auto: bool = db
        .query_row(
            "SELECT COALESCE((SELECT auto_contribution FROM clan_funds WHERE clan_id=?1),1)",
            [info.id],
            |r| r.get(0),
        )
        .unwrap_or(true);
    let fund = balance(db, info.id).unwrap_or(0);
    let mut out = vec![notice(
        format!(
            "Clan fund: {fund} NP. Contribution: {}.",
            if auto { "auto" } else { "off" }
        )
        .as_bytes(),
    )];
    for (name, donated) in rows.iter().take(LIST_LINES) {
        out.push(notice(format!("{name}: {donated} NP").as_bytes()));
    }
    if rows.len() > LIST_LINES {
        out.push(notice(
            format!("...and {} more members.", rows.len() - LIST_LINES).as_bytes(),
        ));
    }
    out
}

fn set_method(db: &Connection, account: &str, slot: u8, arg: Option<&&str>) -> String {
    let info = match clans::load(db, account, slot) {
        Ok(i) => i,
        Err(_) => return "The clan could not be read.".into(),
    };
    if info.id == 0 {
        return "You are not in a clan.".into();
    }
    if info.rank != KNIGHTS_RANK {
        return "Only Knights clans have a clan fund.".into();
    }
    let current: bool = db
        .query_row(
            "SELECT COALESCE((SELECT auto_contribution FROM clan_funds WHERE clan_id=?1),1)",
            [info.id],
            |r| r.get(0),
        )
        .unwrap_or(true);
    let wanted = match arg.map(|a| a.to_ascii_lowercase()).as_deref() {
        None => {
            return format!(
                "Automatic contribution is {}. Chief: cmd clancontribution on|off",
                if current { "on" } else { "off" }
            );
        }
        Some("on") => true,
        Some("off") => false,
        Some(_) => return "Usage: cmd clancontribution on|off".into(),
    };
    if info.fame != 1 {
        return "Only the clan chief can change the contribution.".into();
    }
    match db.execute(
        "INSERT INTO clan_funds(clan_id,auto_contribution) VALUES(?1,?2)
        ON CONFLICT(clan_id) DO UPDATE SET auto_contribution=excluded.auto_contribution",
        params![info.id, wanted],
    ) {
        Ok(_) => format!(
            "Automatic contribution is now {}.",
            if wanted { "on" } else { "off" }
        ),
        Err(error) => {
            tracing::error!(%error, "clan contribution method failed");
            "The setting could not be saved.".into()
        }
    }
}
