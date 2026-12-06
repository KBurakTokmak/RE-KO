//! Native mailbox, routed through `WIZ_SHOPPING_MALL (0x6A)`.
//!
//! The 1453 client sends `[0x6A, category, sub, ...]` and issues every letter request
//! twice, once with category 5 and once with category 6. Known 1453 server behavior
//! answers category 6 only (category 5 is a no-op there), and the client's category 6
//! replies carry the layouts below. Sub-opcodes: 1 unread count, 2 list new, 3 list
//! read, 4 take attachment, 5 read, 6 send, 7 delete. Strings use an 8-bit length.
//! The client asks for the unread count once at game start, which is the login
//! notification, and the server pushes the same packet when a letter arrives.
//!
//! Rules follow known 1453 server behavior: postage 5000 Noah (10000 with an item),
//! subject 1..=31 and text 1..=128 bytes, recipient is any existing character,
//! at most 12 new and 20 read letters listed, and a letter expires after 7 days
//! unread (the native text says it returns to the sender, who keeps it another 7
//! days before it and its attachment disappear). Deliberate choices: the native
//! text caps a mailbox at 10 unread letters, a claimed attachment is listed as a
//! plain letter, and an attachment is claimed exactly once inside one transaction.
use crate::{inventory, lobby::Lobby, starter, trade, wallet, world_entry::Session};
use chrono::{Datelike, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

const UNREAD: u8 = 1;
const LIST: u8 = 2;
const HISTORY: u8 = 3;
const GET_ITEM: u8 = 4;
const READ: u8 = 5;
const SEND: u8 = 6;
const DELETE: u8 = 7;
/// Client category the server answers (the other one is ignored, as on 1453).
const CATEGORY: u8 = 6;

const FAILED: u8 = 0xff; // -1
const BOX_FULL: u8 = 0xfe; // -2
const NO_POSTAGE: u8 = 0xfd; // -3
const NO_COINS: u8 = 0xfc; // -4
const COIN_LIMIT: u8 = 0xfb; // -5
const SELF: u8 = 0xfa; // -6
const UNTRADEABLE: u8 = 0xe0; // -32
const BAD_COUNT: u8 = 0xfd; // -3 on delete

pub(crate) const POSTAGE: u32 = 5000;
pub(crate) const ITEM_POSTAGE: u32 = 10000;
const MAX_COINS: u32 = 100_000_000;
const MAX_NAME: usize = 20;
const MAX_SUBJECT: usize = 31;
const MAX_TEXT: usize = 128;
const MAX_NEW: usize = 12;
const MAX_OLD: usize = 20;
const MAILBOX_LIMIT: i64 = 10;
const DAY: i64 = 86_400;
const EXPIRY_DAYS: i64 = 7;
const MAX_DELETE: usize = 5;
const ITEM_GOLD: u32 = 900_000_000;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("letters.sql"))
}

fn now() -> i64 {
    Utc::now().timestamp()
}

/// `yyyymmdd` as the client displays it.
fn date(ts: i64) -> u32 {
    Utc.timestamp_opt(ts, 0)
        .single()
        .map_or(0, |d| d.year() as u32 * 10000 + d.month() * 100 + d.day())
}

fn reply(sub: u8, body: &[u8]) -> Vec<u8> {
    let mut p = vec![0x6a, CATEGORY, sub];
    p.extend(body);
    p
}

fn string(out: &mut Vec<u8>, bytes: &[u8]) {
    let n = bytes.len().min(255);
    out.push(n as u8);
    out.extend(&bytes[..n]);
}

/// Returns expired unread letters to their sender and drops what has outlived
/// its second week. Runs inside the caller's transaction.
pub(crate) fn sweep(tx: &Transaction, at: i64) -> rusqlite::Result<()> {
    let cutoff = at - EXPIRY_DAYS * DAY;
    tx.execute(
        "UPDATE character_letters SET
            sender=(SELECT c.name FROM lobby_characters c
                    WHERE c.account=character_letters.account AND c.slot=character_letters.slot),
            account=sender_account, slot=sender_slot,
            sender_account=account, sender_slot=slot,
            returned=1, sent_at=?1
         WHERE status=1 AND returned=0 AND sent_at<=?2 AND sender_account IS NOT NULL
           AND EXISTS(SELECT 1 FROM lobby_characters c
                      WHERE c.account=character_letters.sender_account
                        AND c.slot=character_letters.sender_slot)",
        params![at, cutoff],
    )?;
    tx.execute(
        "DELETE FROM character_letters WHERE status=1 AND sent_at<=?1",
        [cutoff],
    )?;
    Ok(())
}

pub(crate) fn unread(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<u8> {
    let count: i64 = db.query_row(
        "SELECT count(*) FROM character_letters WHERE account=?1 AND slot=?2 AND status=1",
        params![account, slot],
        |r| r.get(0),
    )?;
    Ok(count.min(255) as u8)
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }
    fn u32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_at_checked(4)?;
        self.0 = rest;
        Some(u32::from_le_bytes(head.try_into().ok()?))
    }
    fn string(&mut self) -> Option<&'a [u8]> {
        let n = usize::from(self.byte()?);
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
}

type Row = (
    u32,
    u8,
    Vec<u8>,
    String,
    u32,
    u16,
    u32,
    bool,
    i64,
    Option<i64>,
);

fn list(db: &mut Connection, account: &str, slot: u8, sub: u8) -> rusqlite::Result<Vec<u8>> {
    let at = now();
    let tx = db.transaction()?;
    sweep(&tx, at)?;
    tx.commit()?;
    let history = sub == HISTORY;
    let sql = if history {
        "SELECT id,status,subject,sender,item_id,item_count,coins,claimed,sent_at,read_at FROM character_letters
         WHERE account=?1 AND slot=?2 AND status=2 ORDER BY coalesce(read_at,sent_at) DESC,id DESC LIMIT ?3"
    } else {
        "SELECT id,status,subject,sender,item_id,item_count,coins,claimed,sent_at,read_at FROM character_letters
         WHERE account=?1 AND slot=?2 AND status=1 ORDER BY id LIMIT ?3"
    };
    let limit = if history { MAX_OLD } else { MAX_NEW };
    let mut statement = db.prepare(sql)?;
    let rows = statement
        .query_map(params![account, slot, limit as i64], |r| {
            Ok::<Row, _>((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut body = vec![1, rows.len() as u8];
    for (id, status, subject, sender, item, count, coins, claimed, sent, read) in rows {
        body.extend(id.to_le_bytes());
        body.push(status);
        string(&mut body, &subject);
        string(&mut body, sender.as_bytes());
        let attached = !claimed && (item != 0 || coins != 0);
        body.push(if attached { 2 } else { 1 });
        if attached {
            body.extend(item.to_le_bytes());
            body.extend(count.to_le_bytes());
            body.extend(coins.to_le_bytes());
        }
        let (shown, days) = if history {
            let read = read.unwrap_or(sent);
            (date(read), (at / DAY - read / DAY).max(0))
        } else {
            (
                date(sent),
                ((sent + EXPIRY_DAYS * DAY) / DAY - at / DAY).max(0),
            )
        };
        body.extend(shown.to_le_bytes());
        body.push(days.min(255) as u8);
    }
    Ok(reply(sub, &body))
}

fn read(db: &mut Connection, account: &str, slot: u8, id: u32) -> rusqlite::Result<Vec<u8>> {
    let at = now();
    let tx = db.transaction()?;
    sweep(&tx, at)?;
    let found = tx
        .query_row(
            "SELECT body,(item_id<>0 OR coins<>0) AND claimed=0 FROM character_letters
             WHERE id=?1 AND account=?2 AND slot=?3",
            params![id, account, slot],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?;
    let Some((text, attached)) = found else {
        tx.commit()?;
        return Ok(reply(READ, &[0]));
    };
    // Known 1453 behavior: only a plain letter turns "read"; an attachment keeps
    // the letter new until it is taken.
    tx.execute(
        "UPDATE character_letters SET read_at=coalesce(read_at,?4), status=CASE WHEN ?5 THEN status ELSE 2 END
         WHERE id=?1 AND account=?2 AND slot=?3",
        params![id, account, slot, at, attached],
    )?;
    tx.commit()?;
    let mut body = vec![1];
    body.extend(id.to_le_bytes());
    string(&mut body, &text);
    Ok(reply(READ, &body))
}

fn delete(db: &mut Connection, account: &str, slot: u8, ids: &[u32]) -> rusqlite::Result<Vec<u8>> {
    let tx = db.transaction()?;
    for id in ids {
        tx.execute(
            "DELETE FROM character_letters WHERE id=?1 AND account=?2 AND slot=?3",
            params![id, account, slot],
        )?;
    }
    tx.commit()?;
    let mut body = vec![ids.len() as u8];
    for id in ids {
        body.extend(id.to_le_bytes());
    }
    Ok(reply(DELETE, &body))
}

/// Carried weight in `bag` (unsaturated bag sum, as the trade path computes it)
/// minus the limit; positive means overweight.
fn excess_weight(lobby: &Lobby, s: &Session, bag: &[starter::Item; 28]) -> anyhow::Result<i64> {
    let c = lobby
        .combat
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("item catalog unavailable"))?;
    let mut weight = i64::from(c.calculate(&s.character, &s.progress, &s.equipment)?.weight);
    for item in bag.iter().filter(|i| i.id != 0) {
        let (row, _) = c
            .item(item.id)
            .ok_or_else(|| anyhow::anyhow!("unknown inventory item"))?;
        weight += i64::from(crate::combat::integer(row, 18).max(0)) * i64::from(item.count);
    }
    Ok(weight - i64::from(s.combat.max_weight))
}

/// Whether the carried weight exceeds the limit.
pub(crate) fn overweight(
    lobby: &Lobby,
    s: &Session,
    bag: &[starter::Item; 28],
) -> anyhow::Result<bool> {
    Ok(excess_weight(lobby, s, bag)? > 0)
}

pub(crate) fn write_bag(
    tx: &Transaction,
    account: &str,
    slot: u8,
    before: &[starter::Item; 28],
    after: &[starter::Item; 28],
    coins: u32,
) -> rusqlite::Result<()> {
    for (index, (old, new)) in before.iter().zip(after).enumerate() {
        if old == new {
            continue;
        }
        if new.id == 0 {
            tx.execute(
                "DELETE FROM character_inventory WHERE account=?1 AND slot=?2 AND inventory_slot=?3",
                params![account, slot, index],
            )?;
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count,flag)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![account, slot, index, new.id, new.durability, new.count, new.flag],
            )?;
        }
    }
    let changed = tx.execute(
        "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
        params![account, slot, coins],
    )?;
    if changed != 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed));
    }
    Ok(())
}

/// Commits the new bag and wallet to the session and returns the packets that
/// bring the client in line.
pub(crate) fn apply(
    lobby: &Lobby,
    session: &mut Session,
    bag: [starter::Item; 28],
    coins: u32,
) -> Vec<Vec<u8>> {
    let (before, coins_before) = (session.inventory, session.coins);
    session.inventory = bag;
    session.coins = coins;
    let mut out = Vec::new();
    if let Some(items) = inventory::reward_packet(&before, &bag) {
        out.push(items);
    }
    if coins_before != coins {
        out.push(wallet::change(coins_before, coins));
    }
    if let Some(catalog) = lobby.combat.as_ref()
        && let Ok(mut base) =
            catalog.calculate(&session.character, &session.progress, &session.equipment)
    {
        base.weight = base
            .weight
            .saturating_add(catalog.bag_weight(&session.inventory));
        session.base_combat = base;
        crate::utility::refresh(session, lobby.skills.as_ref(), lobby.combat.as_ref());
        let mut p = vec![0x54];
        p.extend(session.combat.weight.to_le_bytes());
        out.push(p);
    }
    out
}

/// Places as much of the attachment as fits (`room` is the most units the weight
/// limit allows): onto matching stacks first, then into free slots, at most
/// `limit` per stack. Returns the units placed.
fn place(
    bag: &mut [starter::Item; 28],
    item: starter::Item,
    stackable: bool,
    limit: u16,
    room: u32,
) -> u16 {
    if !stackable {
        // A non-stacking item is never split: it moves whole into one free slot.
        if u32::from(item.count) > room {
            return 0;
        }
        let Some(free) = bag.iter().position(|i| i.id == 0) else {
            return 0;
        };
        bag[free] = item;
        return item.count;
    }
    let mut left = u32::from(item.count).min(room);
    let mut placed = 0u32;
    {
        for held in bag.iter_mut().filter(|i| {
            i.id == item.id && i.durability == item.durability && i.count < limit && !i.sealed()
        }) {
            let add = left.min(u32::from(limit - held.count));
            held.count += add as u16;
            left -= add;
            placed += add;
        }
    }
    let per_slot = u32::from(limit);
    while left > 0 {
        let Some(free) = bag.iter().position(|i| i.id == 0) else {
            break;
        };
        let add = left.min(per_slot);
        bag[free] = starter::Item {
            count: add as u16,
            ..item
        };
        left -= add;
        placed += add;
    }
    placed as u16
}

fn take(
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    id: u32,
) -> anyhow::Result<(Vec<Vec<u8>>, bool)> {
    let slot = session.character.slot;
    let at = now();
    let mut db = lobby.db.lock().unwrap();
    let tx = db.transaction()?;
    sweep(&tx, at)?;
    let letter = tx
        .query_row(
            "SELECT item_id,item_count,item_durability,coins FROM character_letters
             WHERE id=?1 AND account=?2 AND slot=?3 AND claimed=0 AND (item_id<>0 OR coins<>0)",
            params![id, account, slot],
            |r| {
                Ok((
                    starter::Item {
                        flag: 0,
                        id: r.get(0)?,
                        count: r.get(1)?,
                        durability: r.get(2)?,
                    },
                    r.get::<_, u32>(3)?,
                ))
            },
        )
        .optional()?;
    let (item, coins) = letter.ok_or_else(|| anyhow::anyhow!("nothing to take"))?;
    let before = starter::inventory(&tx, account, slot)?;
    let wallet_before = starter::coins(&tx, account, slot)?;
    let mut bag = before;
    let mut remaining = 0u16;
    if item.id != 0 {
        let catalog = lobby
            .combat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("item catalog unavailable"))?;
        let stackable = trade::tradable(catalog, item.id)?;
        // Known 1453 behavior refuses the whole stack when it does not fit. Owner
        // rule: take as many units as fit (slots, stack cap and weight) and leave the
        // rest in the letter; refuse only when not even one unit fits.
        let unit = i64::from(
            crate::combat::integer(
                catalog
                    .item(item.id)
                    .ok_or_else(|| anyhow::anyhow!("unknown letter item"))?
                    .0,
                18,
            )
            .max(0),
        );
        let slack = -excess_weight(lobby, session, &bag)?;
        let room = if unit == 0 {
            u32::MAX
        } else {
            u32::try_from((slack / unit).max(0)).unwrap_or(u32::MAX)
        };
        let placed = place(
            &mut bag,
            item,
            stackable,
            trade::stack_limit(catalog, item.id),
            room,
        );
        anyhow::ensure!(placed > 0, "nothing fits");
        anyhow::ensure!(!overweight(lobby, session, &bag)?, "weight limit exceeded");
        remaining = item.count - placed;
    }
    let total = wallet_before
        .checked_add(coins)
        .filter(|n| *n <= trade::COIN_MAX)
        .ok_or_else(|| anyhow::anyhow!("Noah limit exceeded"))?;
    write_bag(&tx, account, slot, &before, &bag, total)?;
    // A partial take keeps the letter open with the remaining count (the Noah, if
    // any, is paid with the first take); a complete take claims it.
    let changed = tx.execute(
        "UPDATE character_letters SET claimed=(?5=0),status=CASE WHEN ?5=0 THEN 2 ELSE status END,
            item_count=?5, coins=CASE WHEN ?5=0 THEN coins ELSE 0 END,
            read_at=coalesce(read_at,?4)
         WHERE id=?1 AND account=?2 AND slot=?3 AND claimed=0 AND item_count=?6",
        params![id, account, slot, at, remaining, item.count],
    )?;
    anyhow::ensure!(changed == 1, "already taken");
    tx.commit()?;
    drop(db);
    Ok((apply(lobby, session, bag, total), remaining > 0))
}

struct Outgoing<'a> {
    to: &'a [u8],
    subject: &'a [u8],
    text: &'a [u8],
    kind: u8,
    item: u32,
    slot: u8,
    coins: u32,
}

fn parse_send(rest: &[u8]) -> Option<Outgoing<'_>> {
    let mut c = Cursor(rest);
    let to = c.string()?;
    let subject = c.string()?;
    let kind = c.byte()?;
    let (mut item, mut slot, mut coins) = (0, 0, 0);
    match kind {
        1 => {}
        2 => {
            item = c.u32()?;
            slot = c.byte()?;
            coins = c.u32()?;
        }
        _ => return None,
    }
    let text = c.string()?;
    c.0.is_empty().then_some(Outgoing {
        to,
        subject,
        text,
        kind,
        item,
        slot,
        coins,
    })
}

type Sent = ((String, u8, String), [starter::Item; 28], u32);

/// Result code and the packets to send before it.
fn send(lobby: &Lobby, account: &str, session: &mut Session, rest: &[u8]) -> (u8, Vec<Vec<u8>>) {
    let Some(m) = parse_send(rest) else {
        return (FAILED, vec![]);
    };
    if m.to.is_empty()
        || m.to.len() > MAX_NAME
        || m.subject.is_empty()
        || m.subject.len() > MAX_SUBJECT
        || m.text.is_empty()
        || m.text.len() > MAX_TEXT
        || (m.kind == 2 && m.item == 0 && m.coins == 0)
        || session.skills.hp == 0
    {
        return (FAILED, vec![]);
    }
    let to = String::from_utf8_lossy(m.to).into_owned();
    if to.eq_ignore_ascii_case(&session.character.name) {
        return (SELF, vec![]);
    }
    if m.coins > MAX_COINS {
        return (COIN_LIMIT, vec![]);
    }
    let postage = if m.item != 0 { ITEM_POSTAGE } else { POSTAGE };
    if session.coins < postage {
        return (NO_POSTAGE, vec![]);
    }
    if u64::from(session.coins) < u64::from(postage) + u64::from(m.coins) {
        return (NO_COINS, vec![]);
    }
    let slot = session.character.slot;
    let at = now();
    let mut db = lobby.db.lock().unwrap();
    let outcome = (|| -> anyhow::Result<Result<Sent, u8>> {
        let tx = db.transaction()?;
        sweep(&tx, at)?;
        let target: Option<(String, u8, String)> = tx
            .query_row(
                "SELECT account,slot,name FROM lobby_characters WHERE name=?1 COLLATE NOCASE",
                [&to],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some(target) = target else {
            return Ok(Err(FAILED));
        };
        if target.0.eq_ignore_ascii_case(account) && target.1 == slot {
            return Ok(Err(SELF));
        }
        let waiting: i64 = tx.query_row(
            "SELECT count(*) FROM character_letters WHERE account=?1 AND slot=?2 AND status=1",
            params![target.0, target.1],
            |r| r.get(0),
        )?;
        if waiting >= MAILBOX_LIMIT {
            return Ok(Err(BOX_FULL));
        }
        // The save, not the session, is authoritative for the wallet and the bag.
        let wallet_now = starter::coins(&tx, account, slot)?;
        if u64::from(wallet_now) < u64::from(postage) + u64::from(m.coins) {
            return Ok(Err(NO_COINS));
        }
        let before = starter::inventory(&tx, account, slot)?;
        let mut bag = before;
        let mut attached = starter::Item::default();
        if m.item != 0 {
            let Some(catalog) = lobby.combat.as_ref() else {
                return Ok(Err(FAILED));
            };
            let Some(held) = bag.get_mut(usize::from(m.slot)).filter(|i| i.id == m.item) else {
                return Ok(Err(FAILED));
            };
            // Known 1453 behavior: sealed items cannot be mailed.
            if m.item >= ITEM_GOLD || held.sealed() || trade::tradable(catalog, m.item).is_err() {
                return Ok(Err(UNTRADEABLE));
            }
            attached = std::mem::take(held);
        }
        let balance = wallet_now - postage - m.coins;
        write_bag(&tx, account, slot, &before, &bag, balance)?;
        tx.execute(
            "INSERT INTO character_letters(account,slot,sender,sender_account,sender_slot,subject,body,
                item_id,item_count,item_durability,coins,sent_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                target.0,
                target.1,
                session.character.name,
                account,
                slot,
                m.subject,
                m.text,
                attached.id,
                attached.count,
                attached.durability,
                m.coins,
                at
            ],
        )?;
        tx.commit()?;
        Ok(Ok((target, bag, balance)))
    })();
    drop(db);
    match outcome {
        Ok(Ok(((target_account, target_slot, name), bag, balance))) => {
            let packets = apply(lobby, session, bag, balance);
            notify(lobby, &target_account, target_slot, &name);
            (1, packets)
        }
        Ok(Err(code)) => (code, vec![]),
        Err(error) => {
            tracing::warn!(account, %error, "letter send failed");
            (FAILED, vec![])
        }
    }
}

/// Pushes the unread-letter alarm to a recipient who is online.
fn notify(lobby: &Lobby, account: &str, slot: u8, name: &str) {
    let count = unread(&lobby.db.lock().unwrap(), account, slot).unwrap_or(1);
    let mut hub = lobby.social.lock().unwrap();
    let online = hub.named(name).filter(|id| {
        hub.players
            .get(id)
            .is_some_and(|p| p.s.entered && p.s.character.slot == slot)
    });
    if let Some(id) = online {
        hub.send(id, reply(UNREAD, &[count.max(1)]));
    }
}

fn busy(lobby: &Lobby, id: u16) -> bool {
    let hub = lobby.social.lock().unwrap();
    trade::busy(&hub, id) || crate::merchant::busy(&hub, id)
}

/// Handles one client packet and returns the replies to send.
pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) -> Vec<Vec<u8>> {
    let [0x6a, category, sub, rest @ ..] = payload else {
        return Vec::new();
    };
    // Category 5 duplicates every request and is answered by nobody on 1453.
    if *category != CATEGORY || !session.entered || session.zone_loading {
        return Vec::new();
    }
    let slot = session.character.slot;
    let result = (|| -> anyhow::Result<Vec<Vec<u8>>> {
        Ok(match *sub {
            UNREAD if rest.is_empty() => {
                let mut db = lobby.db.lock().unwrap();
                let tx = db.transaction()?;
                sweep(&tx, now())?;
                tx.commit()?;
                vec![reply(UNREAD, &[unread(&db, account, slot)?])]
            }
            LIST | HISTORY if rest.is_empty() => {
                vec![list(&mut lobby.db.lock().unwrap(), account, slot, *sub)?]
            }
            READ | GET_ITEM => {
                let mut c = Cursor(rest);
                let (Some(id), true) = (c.u32(), c.0.is_empty()) else {
                    return Ok(Vec::new());
                };
                if *sub == READ {
                    vec![read(&mut lobby.db.lock().unwrap(), account, slot, id)?]
                } else {
                    let mut out = Vec::new();
                    let mut partial = false;
                    let code = if busy(lobby, session.player_id) {
                        FAILED
                    } else {
                        match take(lobby, account, session, id) {
                            Ok((packets, rest)) => {
                                out = packets;
                                partial = rest;
                                1
                            }
                            Err(error) => {
                                tracing::info!(account, %error, "letter attachment refused");
                                FAILED
                            }
                        }
                    };
                    out.push(reply(GET_ITEM, &[code]));
                    // After a partial take, resend the list (after the reply) so the
                    // client shows the remaining count; a failure here is cosmetic.
                    if partial {
                        let slot = session.character.slot;
                        if let Ok(p) = list(&mut lobby.db.lock().unwrap(), account, slot, LIST) {
                            out.push(p);
                        }
                    }
                    out
                }
            }
            SEND => {
                let (code, mut out) = if busy(lobby, session.player_id) {
                    (FAILED, vec![])
                } else {
                    send(lobby, account, session, rest)
                };
                out.push(reply(SEND, &[code]));
                out
            }
            DELETE => {
                let mut c = Cursor(rest);
                let Some(count) = c.byte().map(usize::from) else {
                    return Ok(Vec::new());
                };
                if count > MAX_DELETE {
                    return Ok(vec![reply(DELETE, &[BAD_COUNT])]);
                }
                let mut ids = Vec::new();
                for _ in 0..count {
                    match c.u32() {
                        Some(id) => ids.push(id),
                        None => return Ok(Vec::new()),
                    }
                }
                vec![delete(&mut lobby.db.lock().unwrap(), account, slot, &ids)?]
            }
            _ => Vec::new(),
        })
    })();
    result.unwrap_or_else(|error| {
        tracing::warn!(account, %error, "letter request failed");
        Vec::new()
    })
}

#[cfg(test)]
#[path = "letters_tests.rs"]
mod tests;
