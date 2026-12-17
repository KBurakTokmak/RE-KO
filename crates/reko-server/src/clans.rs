//! Nation-specific persistent clans and original membership packets.
use crate::{
    lobby::Lobby,
    social::{Hub, name, near, string},
    world_entry::Session,
};
use rusqlite::{Connection, OptionalExtension, params};
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    pub id: u16,
    pub name: String,
    pub fame: u8,
    pub grade: u8,
    pub rank: u8,
    pub cape: u16,
    /// Alliance id (the main clan's id), 0 when not allied.
    pub alliance: u16,
    /// Top-five clan ranking symbol (1..=5), 0 when unranked.
    pub ranking: u8,
    pub mark_version: u16,
}
impl Info {
    /// Same clan or same alliance (known 1453 `CheckAlliance`).
    pub(crate) fn allied_with(&self, other: &Info) -> bool {
        self.id != 0
            && (self.id == other.id || (self.alliance != 0 && self.alliance == other.alliance))
    }
}
/// Real creation rules: level, Noah cost and the member limit.
pub(crate) const CREATE_LEVEL: u8 = 20;
pub(crate) const CREATE_COST: u32 = 500_000;
pub(crate) const MAX_MEMBERS: u16 = 36;

/// The id range of a nation's clans (Karus 1 to 15000, El Morad above).
pub(crate) fn id_range(nation: u8) -> (u16, u16) {
    if nation == 1 {
        (0, 14999)
    } else {
        (15000, 30000)
    }
}

/// A valid clan name: 1 to 20 printable ASCII characters, no outer spaces.
pub(crate) fn valid_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 20
        && text.trim() == text
        && text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// What others see when a clan is founded (`3C 01`).
pub(crate) fn create_packet(player: u16, clan: u16, name: &str, coins: u32) -> Vec<u8> {
    let mut p = vec![0x3c, 1, 1];
    p.extend(player.to_le_bytes());
    p.extend(clan.to_le_bytes());
    string(&mut p, name);
    p.extend([5, 0]);
    p.extend(coins.to_le_bytes());
    p
}

/// What others see when a member joins (`3C 02`).
pub(crate) fn join_packet(player: u16, info: &Info) -> Vec<u8> {
    let mut p = role_packet(2, player, info.id, info.fame);
    p.extend([info.rank]);
    for v in [info.alliance, info.cape, 0] {
        p.extend(v.to_le_bytes());
    }
    string(&mut p, &info.name);
    p.extend([info.grade, info.ranking]);
    p
}

/// A member left or the clan ended (`3C 03`).
pub(crate) fn leave_packet(player: u16) -> Vec<u8> {
    role_packet(3, player, 0, 0)
}

/// A member's rank changed (`3C 10`).
pub(crate) fn fame_packet(player: u16, clan: u16, fame: u8) -> Vec<u8> {
    role_packet(0x10, player, clan, fame)
}

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("clans.sql"))?;
    db.execute_batch(include_str!("clan_marks.sql"))?;
    crate::clan_fund::initialize(db)
}
pub(crate) fn load(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<Info> {
    Ok(db.query_row("SELECT c.id,c.name,m.fame,COALESCE(p.rank,1),COALESCE(ap.cape,p.cape,65535),
        (SELECT COALESCE(SUM(COALESCE(r.loyalty,300)),0) FROM clan_members members
         LEFT JOIN character_quest_rewards r USING(account,slot) WHERE members.clan_id=c.id)
         +COALESCE((SELECT balance FROM clan_funds WHERE clan_id=c.id),0),
        COALESCE(am.alliance_id,0),COALESCE(k.position,0),COALESCE(cm.version,0)
        FROM clan_members m JOIN clans c ON c.id=m.clan_id LEFT JOIN clan_progress p ON p.clan_id=c.id
        LEFT JOIN clan_alliance_members am ON am.clan_id=c.id
        LEFT JOIN clan_progress ap ON ap.clan_id=am.alliance_id
        LEFT JOIN clan_ranks k ON k.clan_id=c.id
        LEFT JOIN clan_marks cm ON cm.clan_id=c.id
        WHERE m.account=?1 AND m.slot=?2",params![account,slot],|r|Ok(Info{id:r.get(0)?,name:r.get(1)?,fame:r.get(2)?,rank:r.get(3)?,cape:r.get(4)?,grade:grade(r.get(5)?),alliance:r.get(6)?,ranking:r.get(7)?,mark_version:r.get(8)?})).optional()?.unwrap_or_default())
}
pub(crate) fn grade_of(points: u64) -> u8 {
    grade(points)
}
fn grade(points: u64) -> u8 {
    match points {
        720000.. => 1,
        360000.. => 2,
        144000.. => 3,
        77000.. => 4,
        _ => 5,
    }
}
fn member_count(db: &Connection, id: u16) -> Result<u16, u8> {
    db.query_row(
        "SELECT count(*) FROM clan_members WHERE clan_id=?1",
        [id],
        |r| r.get(0),
    )
    .map_err(|_| 0)
}
fn members(h: &Hub, clan: u16) -> Vec<u16> {
    h.players
        .iter()
        .filter(|(_, p)| p.s.clan.id == clan)
        .map(|(&id, _)| id)
        .collect()
}
fn changed(h: &mut Hub, s: &Session, packet: Vec<u8>) {
    let ids = h
        .players
        .iter()
        .filter(|(id, p)| {
            **id == s.player_id || crate::population::same_region_view(p.s.position, s.position)
        })
        .map(|(&id, _)| id)
        .collect::<Vec<_>>();
    h.send_many(&ids, &packet);
}
fn role_packet(sub: u8, id: u16, clan: u16, fame: u8) -> Vec<u8> {
    let mut p = vec![0x3c, sub, 1];
    p.extend(id.to_le_bytes());
    p.extend(clan.to_le_bytes());
    p.push(fame);
    p
}
fn roster(db: &Connection, h: &Hub, s: &Session) -> Result<Vec<u8>, u8> {
    if s.clan.id == 0 {
        return Err(7);
    }
    let mut q=db.prepare("SELECT c.name,m.fame,COALESCE(p.level,1),c.class FROM clan_members m JOIN lobby_characters c USING(account,slot) LEFT JOIN character_progress p USING(account,slot) WHERE m.clan_id=?1 ORDER BY m.fame,c.name").map_err(|_|0)?;
    let rows = q
        .query_map([s.clan.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u8>(1)?,
                r.get::<_, u8>(2)?,
                r.get::<_, u16>(3)?,
            ))
        })
        .map_err(|_| 0)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| 0)?;
    let mut p = vec![0x3c, 0x0d, 1];
    let count = rows.len() as u16;
    let online = rows.iter().filter(|r| h.named(&r.0).is_some()).count() as u16;
    for n in [0, online, count, count] {
        p.extend(n.to_le_bytes());
    }
    for (name_, fame, level, class) in rows {
        string(&mut p, &name_);
        p.extend([fame, level]);
        p.extend(class.to_le_bytes());
        p.push(u8::from(h.named(&name_).is_some()));
    }
    let size = (p.len() - 5) as u16;
    p[3..5].copy_from_slice(&size.to_le_bytes());
    Ok(p)
}
fn apply(
    db: &Connection,
    h: &mut Hub,
    account: &str,
    s: &mut Session,
    sub: u8,
    args: &[u8],
) -> Result<(), u8> {
    if matches!(sub, 0x19 | 0x1a | 0x23 | 0x25) {
        crate::clan_marks::handle(db, h, account, s, sub, args);
        return Ok(());
    }
    if s.skills.hp == 0 || s.zone_loading {
        return Err(3);
    }
    s.clan = load(db, account, s.character.slot).map_err(|_| 0)?;
    match sub {
        1 => {
            if s.clan.id != 0 {
                return Err(5);
            }
            if s.position.zone != s.character.nation() {
                return Err(9);
            }
            if s.progress.level < CREATE_LEVEL {
                return Err(2);
            }
            let Some(text) = args
                .get(..2)
                .and_then(|v| v.try_into().ok())
                .map(u16::from_le_bytes)
                .filter(|n| usize::from(*n) + 2 == args.len())
                .and_then(|_| std::str::from_utf8(&args[2..]).ok())
            else {
                return Err(3);
            };
            if !valid_name(text) {
                return Err(3);
            }
            let tx = db.unchecked_transaction().map_err(|_| 1)?;
            let duplicate: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clans WHERE name=?1)",
                    [text],
                    |r| r.get(0),
                )
                .map_err(|_| 1)?;
            if duplicate {
                return Err(3);
            }
            let nation = s.character.nation();
            let (minimum, maximum) = id_range(nation);
            let id: u16 = tx
                .query_row(
                    "SELECT COALESCE(MAX(id),?2)+1 FROM clans WHERE nation=?1",
                    params![nation, minimum],
                    |r| r.get(0),
                )
                .map_err(|_| 6)?;
            if id > maximum {
                return Err(6);
            }
            let before = crate::starter::coins(&tx, account, s.character.slot).map_err(|_| 1)?;
            if before < CREATE_COST {
                return Err(4);
            }
            tx.execute(
                "INSERT INTO clans VALUES(?1,?2,?3)",
                params![id, text, nation],
            )
            .map_err(|_| 1)?;
            tx.execute(
                "INSERT INTO clan_members VALUES(?1,?2,?3,1)",
                params![account, s.character.slot, id],
            )
            .map_err(|_| 1)?;
            if tx.execute("UPDATE character_wallets SET coins=coins-?3 WHERE account=?1 AND slot=?2 AND coins>=?3",params![account,s.character.slot,CREATE_COST]).map_err(|_|1)?!=1{return Err(4);}
            tx.commit().map_err(|_| 1)?;
            s.coins = before - CREATE_COST;
            s.clan = Info {
                id,
                name: text.into(),
                fame: 1,
                grade: 5,
                rank: 1,
                cape: u16::MAX,
                alliance: 0,
                ranking: 0,
                mark_version: 0,
            };
            let p = create_packet(s.player_id, id, text, s.coins);
            changed(h, s, p);
        }
        2 if args.len() == 2 => {
            if s.clan.id == 0 || !matches!(s.clan.fame, 1 | 2) {
                return Err(6);
            }
            let target = u16::from_le_bytes(args.try_into().unwrap());
            let other = &h.players.get(&target).ok_or(2)?.s;
            if target == s.player_id {
                return Err(9);
            }
            if other.skills.hp == 0 {
                return Err(3);
            }
            if other.character.nation() != s.character.nation() {
                return Err(4);
            }
            if load(db, &h.players[&target].account, other.character.slot)
                .map_err(|_| 0)?
                .id
                != 0
            {
                return Err(5);
            }
            if !near(s.position, other.position, 50) || h.clan_invites.contains_key(&target) {
                return Err(2);
            }
            if member_count(db, s.clan.id)? >= MAX_MEMBERS {
                return Err(8);
            }
            let mut p = vec![0x3c, 0x11, 1];
            p.extend(s.player_id.to_le_bytes());
            p.extend(s.clan.id.to_le_bytes());
            string(&mut p, &s.clan.name);
            h.send(target, p);
            h.clan_invites.insert(
                target,
                (s.player_id, s.clan.id, crate::skills::now_ms() + 60000),
            );
        }
        0x11 if args.len() == 5 => {
            let leader = u16::from_le_bytes(args[1..3].try_into().unwrap());
            let clan = u16::from_le_bytes(args[3..5].try_into().unwrap());
            let Some((inviter, invited_clan, until)) = h.clan_invites.get(&s.player_id).copied()
            else {
                return Err(6);
            };
            if inviter != leader || invited_clan != clan || crate::skills::now_ms() >= until {
                return Err(6);
            }
            h.clan_invites.remove(&s.player_id);
            if args[0] != 1 {
                h.send(leader, vec![0x3c, 2, 11]);
                return Ok(());
            }
            if s.clan.id != 0 {
                return Err(5);
            }
            let actor = h.players.get(&leader).ok_or(2)?;
            let info = load(db, &actor.account, actor.s.character.slot).map_err(|_| 0)?;
            if info.id != clan || !matches!(info.fame, 1 | 2) {
                return Err(6);
            }
            if actor.s.character.nation() != s.character.nation() {
                return Err(4);
            }
            if !near(actor.s.position, s.position, 50) || actor.s.skills.hp == 0 {
                return Err(3);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0)?;
            if member_count(&tx, clan)? >= MAX_MEMBERS {
                return Err(8);
            }
            tx.execute(
                "INSERT INTO clan_members VALUES(?1,?2,?3,4)",
                params![account, s.character.slot, clan],
            )
            .map_err(|_| 0)?;
            tx.commit().map_err(|_| 0)?;
            s.clan = Info { fame: 4, ..info };
            let p = join_packet(s.player_id, &s.clan);
            changed(h, s, p);
        }
        3 if args.is_empty() => {
            if s.clan.id == 0 {
                return Err(10);
            }
            if s.clan.fame == 1 {
                return disband(db, h, account, s);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0)?;
            let refund = crate::clan_fund::refund_member(&tx, s.clan.id, account, s.character.slot)
                .map_err(|_| 0)?;
            tx.execute(
                "DELETE FROM clan_members WHERE account=?1 AND slot=?2",
                params![account, s.character.slot],
            )
            .map_err(|_| 0)?;
            tx.commit().map_err(|_| 0)?;
            crate::clan_fund::apply_refunds(h, Some(s), refund.as_slice());
            s.clan = Info::default();
            changed(h, s, role_packet(3, s.player_id, 0, 0));
        }
        5 if args.is_empty() => return disband(db, h, account, s),
        0x0d if args.is_empty() => {
            let p = roster(db, h, s)?;
            h.send(s.player_id, p);
        }
        4 | 6 | 7 | 8 | 9 | 10 | 11 => {
            if s.clan.id == 0 || s.clan.fame != 1 {
                return Err(6);
            }
            let target_name = name(args).ok_or(2)?;
            let row:Option<(String,u8,u8)>=db.query_row("SELECT m.account,m.slot,m.fame FROM clan_members m JOIN lobby_characters c USING(account,slot) WHERE m.clan_id=?1 AND c.name=?2",params![s.clan.id,target_name],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|_|0)?;
            let (target_account, slot, _fame) = row.ok_or(10)?;
            if target_account.eq_ignore_ascii_case(account) && slot == s.character.slot {
                return Err(9);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0)?;
            let fame = match sub {
                4 | 7 => 0,
                6 => 5,
                8 => 3,
                9 => 1,
                10 => 2,
                _ => 6,
            };
            if sub == 10 {
                let count: u8 = tx
                    .query_row(
                        "SELECT count(*) FROM clan_members WHERE clan_id=?1 AND fame=2",
                        [s.clan.id],
                        |r| r.get(0),
                    )
                    .map_err(|_| 0)?;
                if count >= 3 {
                    return Err(8);
                }
            }
            let mut refunds = Vec::new();
            if fame == 0 {
                refunds.extend(
                    crate::clan_fund::refund_member(&tx, s.clan.id, &target_account, slot)
                        .map_err(|_| 0)?,
                );
                tx.execute(
                    "DELETE FROM clan_members WHERE account=?1 AND slot=?2",
                    params![target_account, slot],
                )
                .map_err(|_| 0)?;
            } else {
                if sub == 9 {
                    tx.execute(
                        "UPDATE clan_members SET fame=2 WHERE account=?1 AND slot=?2",
                        params![account, s.character.slot],
                    )
                    .map_err(|_| 0)?;
                }
                tx.execute(
                    "UPDATE clan_members SET fame=?3 WHERE account=?1 AND slot=?2",
                    params![target_account, slot, fame],
                )
                .map_err(|_| 0)?;
            }
            tx.commit().map_err(|_| 0)?;
            crate::clan_fund::apply_refunds(h, Some(s), &refunds);
            if sub == 9 {
                s.clan.fame = 2;
                changed(h, s, fame_packet(s.player_id, s.clan.id, 2));
            }
            if let Some(target) = h.named(target_name) {
                let other = h.players[&target].s.clone();
                changed(
                    h,
                    &other,
                    role_packet(
                        if sub == 4 { 4 } else { 0x10 },
                        target,
                        if fame == 0 { 0 } else { s.clan.id },
                        fame,
                    ),
                );
            } else {
                let p = roster(db, h, s)?;
                h.send(s.player_id, p);
            }
        }
        0x13..=0x15 => return crate::clan_war::handle(db, h, s, sub, args),
        0x1c..=0x20 | 0x22 => return crate::clan_alliance::handle(db, h, s, sub, args),
        _ => return Err(6),
    }
    Ok(())
}
fn disband(db: &Connection, h: &mut Hub, account: &str, s: &mut Session) -> Result<(), u8> {
    if s.clan.id == 0 || s.clan.fame != 1 {
        return Err(6);
    }
    let tx = db.unchecked_transaction().map_err(|_| 0)?;
    let ids = members(h, s.clan.id);
    // Known 1453 behavior: every member, online or not, gets 30% of their
    // donated NP back when the clan is disbanded.
    let refunds = crate::clan_fund::refund_all(&tx, s.clan.id).map_err(|_| 0u8)?;
    let detached = crate::clan_alliance::detach(&tx, s.clan.id).map_err(|_| 0u8)?;
    tx.execute("DELETE FROM clan_members WHERE clan_id=?1", [s.clan.id])
        .map_err(|_| 0)?;
    tx.execute("DELETE FROM clans WHERE id=?1", [s.clan.id])
        .map_err(|_| 0)?;
    tx.commit().map_err(|_| 0)?;
    crate::clan_fund::apply_refunds(h, Some(s), &refunds);
    crate::clan_war::forget(h, s.clan.id);
    h.clan_invites.retain(|_, (_, clan, _)| *clan != s.clan.id);
    h.alliance_invites
        .retain(|_, (_, alliance, _)| *alliance != s.clan.id);
    if let Some(d) = &detached {
        crate::clan_alliance::announce(h, d, 0x1f, s.character.nation(), &[]);
    }
    crate::clan_alliance::flag_refresh(h, &ids, &[s.player_id]);
    for id in ids {
        let other = h.players[&id].s.clone();
        changed(h, &other, role_packet(3, id, 0, 0));
        h.send(id, vec![0x3c, 5, 1]);
    }
    s.clan = load(db, account, s.character.slot).map_err(|_| 0)?;
    Ok(())
}
pub(crate) fn process(lobby: &Lobby, account: &str, s: &mut Session, p: &[u8]) {
    let Some((&sub, args)) = p.get(1..).and_then(|v| v.split_first()) else {
        return;
    };
    let db = lobby.db.lock().unwrap();
    let mut h = lobby.social.lock().unwrap();
    h.clan_invites
        .retain(|_, (_, _, until)| crate::skills::now_ms() < *until);
    if let Err(code) = apply(&db, &mut h, account, s, sub, args) {
        let packet = match sub {
            0x11 | 0x1e => vec![0x3c, 2, code],
            0x1c => vec![0x3c, 0x1c, 0],
            _ => vec![0x3c, sub, code],
        };
        h.send(s.player_id, packet);
    }
}
