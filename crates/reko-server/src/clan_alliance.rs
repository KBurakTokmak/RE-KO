//! Clan alliances over native `WIZ_KNIGHTS_PROCESS` (0x3C) subcodes 0x1C..0x22.
//!
//! Known 1453 server behavior: an alliance is its main clan (the alliance id
//! is the main clan's id) plus up to three more (sub clan, two mercenary
//! clans), so four clans at most. Only a promoted clan's chief creates one;
//! the main chief invites other nations-matching clan chiefs, who consent; a
//! member chief leaves, the main chief expels or, by leaving, dissolves it.
//! Members share the main clan's cape and an alliance chat (chat type 15).
//! The native client (`0053A1B0` handlers, senders `00539E00..0053AD00`,
//! `00555AF6`) sends `1C [target:u16]` (create), `1E [target:u16]` (invite),
//! `1D [accept:u8]` (answer), `1F` (leave), `20 [clan:u16]` (expel) and
//! `22 [x:u8]` (list); it never sends 0x21. There is no creation fee in the
//! known server.
use crate::{
    clans::{self, Info},
    social::Hub,
    world_entry::Session,
};
use rusqlite::{Connection, OptionalExtension, params};

/// Clans per alliance (main, sub, two mercenaries).
pub(crate) const MAX_CLANS: usize = 4;
const INVITE_MS: u64 = 60_000;
const NO_CAPE: u16 = u16::MAX;

pub(crate) fn alliance_of(db: &Connection, clan: u16) -> rusqlite::Result<Option<u16>> {
    db.query_row(
        "SELECT alliance_id FROM clan_alliance_members WHERE clan_id=?1",
        [clan],
        |r| r.get(0),
    )
    .optional()
}

/// Member clans, main first.
pub(crate) fn clans_of(db: &Connection, alliance: u16) -> rusqlite::Result<Vec<u16>> {
    db.prepare("SELECT clan_id FROM clan_alliance_members WHERE alliance_id=?1 ORDER BY slot")?
        .query_map([alliance], |r| r.get(0))?
        .collect()
}

fn own_cape(db: &Connection, clan: u16) -> u16 {
    db.query_row(
        "SELECT cape FROM clan_progress WHERE clan_id=?1",
        [clan],
        |r| r.get(0),
    )
    .unwrap_or(NO_CAPE)
}

fn clan_name(db: &Connection, clan: u16) -> String {
    db.query_row("SELECT name FROM clans WHERE id=?1", [clan], |r| r.get(0))
        .unwrap_or_default()
}

fn create_in(db: &Connection, clan: u16) -> rusqlite::Result<()> {
    db.execute("INSERT INTO clan_alliances VALUES(?1)", [clan])?;
    db.execute("INSERT INTO clan_alliance_members VALUES(?1,?1,0)", [clan])?;
    Ok(())
}

/// Adds `clan` in the first free slot. Err when the alliance is full.
fn insert_in(db: &Connection, alliance: u16, clan: u16) -> Result<(), u8> {
    let slot: Option<u8> = db
        .query_row(
            "SELECT MIN(s) FROM (SELECT 1 s UNION SELECT 2 UNION SELECT 3)
             WHERE s NOT IN (SELECT slot FROM clan_alliance_members WHERE alliance_id=?1)",
            [alliance],
            |r| r.get(0),
        )
        .map_err(|_| 0u8)?;
    let slot = slot.ok_or(8u8)?;
    db.execute(
        "INSERT INTO clan_alliance_members VALUES(?1,?2,?3)",
        params![clan, alliance, slot],
    )
    .map_err(|_| 0u8)?;
    Ok(())
}

/// Zones where the known server refuses alliance invitations (event, war and
/// player-kill zones).
fn restricted(zone: u8) -> bool {
    matches!(
        zone,
        crate::events::DELOS | crate::challenge::ZONE_ARENA | 61..=72 | 84 | 85
    )
}

fn online(h: &Hub, clans: &[u16]) -> Vec<u16> {
    h.players
        .iter()
        .filter(|(_, p)| clans.contains(&p.s.clan.id))
        .map(|(&id, _)| id)
        .collect()
}

/// Flags `ids` (except `skip`) so their own tasks reload clan, alliance and
/// cape from the database; the acting session is updated directly.
pub(crate) fn flag_refresh(h: &mut Hub, ids: &[u16], skip: &[u16]) {
    h.refresh
        .extend(ids.iter().copied().filter(|id| !skip.contains(id)));
}

fn alliance_notice(h: &mut Hub, ids: &[u16], nation: u8, text: &str) {
    let p = crate::chat::packet(15, nation, u16::MAX, "", text.as_bytes());
    h.send_many(ids, &p);
}

fn change_packet(sub: u8, alliance: u16, clan: u16, cape: u16) -> Vec<u8> {
    let mut p = vec![0x3c, sub, 1];
    for v in [alliance, clan, cape] {
        p.extend(v.to_le_bytes());
    }
    p
}

/// What a clan lost when it left, was expelled from or disbanded out of an
/// alliance.
pub(crate) struct Detached {
    alliance: u16,
    dissolved: bool,
    clan: u16,
    name: String,
    /// Clans that remain (every former member when the alliance dissolved).
    others: Vec<u16>,
    capes: Vec<(u16, u16)>,
}

/// Removes `clan` from its alliance inside the caller's transaction; the main
/// clan's departure dissolves the whole alliance.
pub(crate) fn detach(db: &Connection, clan: u16) -> rusqlite::Result<Option<Detached>> {
    let Some(alliance) = alliance_of(db, clan)? else {
        return Ok(None);
    };
    let all = clans_of(db, alliance)?;
    let dissolved = alliance == clan;
    let others: Vec<u16> = all.iter().copied().filter(|c| *c != clan).collect();
    let capes = all.iter().map(|c| (*c, own_cape(db, *c))).collect();
    let name = clan_name(db, clan);
    if dissolved {
        db.execute(
            "DELETE FROM clan_alliance_members WHERE alliance_id=?1",
            [alliance],
        )?;
        db.execute("DELETE FROM clan_alliances WHERE main_clan=?1", [alliance])?;
    } else {
        db.execute("DELETE FROM clan_alliance_members WHERE clan_id=?1", [clan])?;
    }
    Ok(Some(Detached {
        alliance,
        dissolved,
        clan,
        name,
        others,
        capes,
    }))
}

/// Tells every online member of the affected clans. `sub` is 0x1F (leave) or
/// 0x20 (expel); `extra` are sessions whose hub copy may be stale.
pub(crate) fn announce(h: &mut Hub, d: &Detached, sub: u8, nation: u8, extra: &[u16]) {
    let mut every = d.others.clone();
    every.push(d.clan);
    let mut ids = online(h, &every);
    flag_refresh(h, &ids, extra);
    for e in extra {
        if !ids.contains(e) {
            ids.push(*e);
        }
    }
    if d.dissolved {
        for (clan, cape) in &d.capes {
            let members = online(h, &[*clan]);
            h.send_many(&members, &change_packet(sub, d.alliance, *clan, *cape));
        }
        alliance_notice(
            h,
            &ids,
            nation,
            &format!("The alliance with the Knights {} has been canceled", d.name),
        );
    } else {
        let cape = d
            .capes
            .iter()
            .find(|(c, _)| *c == d.clan)
            .map_or(NO_CAPE, |c| c.1);
        let packet = change_packet(sub, d.alliance, d.clan, cape);
        h.send_many(&ids, &packet);
        let text = if sub == 0x20 {
            format!("The alliance with the Knights {} has been canceled", d.name)
        } else {
            format!("The Knights {} has left the confederacy.", d.name)
        };
        alliance_notice(h, &ids, nation, &text);
    }
}

fn require_chief(s: &Session) -> Result<(), u8> {
    if s.clan.id == 0 {
        return Err(7);
    }
    if s.clan.fame != 1 || s.clan.rank != 2 {
        return Err(6);
    }
    Ok(())
}

pub(crate) fn handle(
    db: &Connection,
    h: &mut Hub,
    s: &mut Session,
    sub: u8,
    args: &[u8],
) -> Result<(), u8> {
    if s.skills.hp == 0 || s.zone_loading {
        return Err(3);
    }
    let nation = s.character.nation();
    match sub {
        0x1c => {
            require_chief(s)?;
            if s.clan.alliance != 0 {
                return Err(5);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
            create_in(&tx, s.clan.id).map_err(|_| 0u8)?;
            tx.commit().map_err(|_| 0u8)?;
            s.clan.alliance = s.clan.id;
            let mut p = vec![0x3c, 0x1c, 1];
            p.extend(s.clan.id.to_le_bytes());
            h.send(s.player_id, p);
        }
        0x1e if args.len() == 2 => {
            require_chief(s)?;
            if s.clan.alliance != 0 && s.clan.alliance != s.clan.id {
                return Err(6);
            }
            let target = u16::from_le_bytes([args[0], args[1]]);
            let other = &h.players.get(&target).ok_or(2u8)?.s;
            if target == s.player_id || other.clan.id == 0 || other.clan.fame != 1 {
                return Err(5);
            }
            if other.skills.hp == 0 {
                return Err(3);
            }
            if other.character.nation() != nation
                || restricted(other.position.zone)
                || restricted(s.position.zone)
            {
                return Err(4);
            }
            if h.alliance_invites.contains_key(&target) {
                return Err(2);
            }
            // Revalidate the target's clan against the database.
            let account = h.players[&target].account.clone();
            let slot = h.players[&target].s.character.slot;
            let info = clans::load(db, &account, slot).map_err(|_| 0u8)?;
            if info.id == 0 || info.fame != 1 || info.alliance != 0 {
                return Err(5);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
            let created = s.clan.alliance == 0;
            if created {
                create_in(&tx, s.clan.id).map_err(|_| 0u8)?;
            } else if clans_of(&tx, s.clan.id).map_err(|_| 0u8)?.len() >= MAX_CLANS {
                return Err(8);
            }
            tx.commit().map_err(|_| 0u8)?;
            if created {
                s.clan.alliance = s.clan.id;
                let mut p = vec![0x3c, 0x1c, 1];
                p.extend(s.clan.id.to_le_bytes());
                h.send(s.player_id, p);
            }
            let mut p = vec![0x3c, 0x1d, 1, s.clan.name.len() as u8];
            p.extend(s.clan.name.as_bytes());
            h.send(target, p);
            h.alliance_invites.insert(
                target,
                (s.player_id, s.clan.id, crate::skills::now_ms() + INVITE_MS),
            );
        }
        0x1d if args.len() == 1 => {
            let Some((inviter, alliance, until)) = h.alliance_invites.remove(&s.player_id) else {
                return Err(6);
            };
            if args[0] != 1 {
                return Ok(());
            }
            if crate::skills::now_ms() >= until {
                return Err(6);
            }
            if s.clan.id == 0 || s.clan.fame != 1 || s.clan.alliance != 0 {
                return Err(5);
            }
            let actor = h.players.get(&inviter).ok_or(2u8)?;
            let (account, slot) = (actor.account.clone(), actor.s.character.slot);
            if actor.s.character.nation() != nation || actor.s.skills.hp == 0 {
                return Err(4);
            }
            let boss: Info = clans::load(db, &account, slot).map_err(|_| 0u8)?;
            if boss.id != alliance || boss.alliance != alliance || boss.fame != 1 {
                return Err(6);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
            insert_in(&tx, alliance, s.clan.id)?;
            let members = clans_of(&tx, alliance).map_err(|_| 0u8)?;
            tx.commit().map_err(|_| 0u8)?;
            s.clan.alliance = alliance;
            s.clan.cape = own_cape(db, alliance);
            let mut ids = online(h, &members);
            if !ids.contains(&s.player_id) {
                ids.push(s.player_id);
            }
            flag_refresh(h, &ids, &[s.player_id]);
            h.send_many(&ids, &change_packet(0x1e, alliance, s.clan.id, s.clan.cape));
            alliance_notice(
                h,
                &ids,
                nation,
                &format!("The Knights {} has entered the confederacy.", s.clan.name),
            );
        }
        0x1f if args.is_empty() => {
            if s.clan.id == 0 || s.clan.fame != 1 {
                return Err(6);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
            let d = detach(&tx, s.clan.id).map_err(|_| 0u8)?.ok_or(5u8)?;
            tx.commit().map_err(|_| 0u8)?;
            announce(h, &d, 0x1f, nation, &[s.player_id]);
            s.clan.alliance = 0;
            s.clan.cape = own_cape(db, s.clan.id);
        }
        0x20 if args.len() == 2 => {
            if s.clan.id == 0 || s.clan.fame != 1 || s.clan.alliance != s.clan.id {
                return Err(6);
            }
            let target = u16::from_le_bytes([args[0], args[1]]);
            if target == s.clan.id || alliance_of(db, target).map_err(|_| 0u8)? != Some(s.clan.id) {
                return Err(5);
            }
            let tx = db.unchecked_transaction().map_err(|_| 0u8)?;
            let d = detach(&tx, target).map_err(|_| 0u8)?.ok_or(5u8)?;
            tx.commit().map_err(|_| 0u8)?;
            announce(h, &d, 0x20, nation, &[s.player_id]);
        }
        0x22 => {
            if s.clan.id == 0 {
                return Ok(());
            }
            let list = match alliance_of(db, s.clan.id).map_err(|_| 0u8)? {
                Some(a) => clans_of(db, a).map_err(|_| 0u8)?,
                None => Vec::new(),
            };
            let mut p = vec![0x3c, 0x22, list.len() as u8];
            for clan in list {
                p.extend(clan.to_le_bytes());
                let name = clan_name(db, clan);
                p.push(name.len() as u8);
                p.extend(name.as_bytes());
                p.push(1);
            }
            h.send(s.player_id, p);
        }
        _ => return Err(6),
    }
    Ok(())
}
