//! Clan ranking by total member national points plus the clan fund.
//!
//! Known 1453 server behavior (`UPDATE_KNIGHTS_RATING`): a clan's points are
//! the sum of its members' total NP (RE-KO adds the clan fund, owner rule, so
//! donating never lowers a clan; clans of natural bots compete for the same
//! symbols with their members' own points), and the best five clans get the ranking
//! symbol 1..5 (0 = none). The known server ranks both nations in one list;
//! RE-KO ranks each nation separately (owner requirement). The ranking byte
//! travels in MYINFO and player IN after the clan grade, and changes are
//! pushed to every player as `3C 0C [count:u16, (clan:u16, grade:u8,
//! ranking:u8)*]` (native handler `006BCE90`). The native client has no UI or
//! packet for clan NP donation (no 0x3B..0x40 sender or receiver); donation is
//! a chat command (see `clan_fund`). Refreshed on the NP rank cadence (`np_ranks::tick`).
use rusqlite::Connection;
use std::collections::HashMap;

/// Ranked clans per nation.
pub(crate) const TOP: usize = 5;

/// One clan's standing after a refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    pub clan: u16,
    pub grade: u8,
    pub position: u8,
}

/// Positions 1..=5 per nation from `(clan, nation, points)`, best first; equal
/// points go to the older (lower id) clan.
pub(crate) fn positions(clans: &[(u16, u8, u64)]) -> HashMap<u16, u8> {
    let mut out = HashMap::new();
    for nation in [1, 2] {
        let mut list: Vec<_> = clans.iter().filter(|c| c.1 == nation).collect();
        list.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        for (i, c) in list.into_iter().take(TOP).enumerate() {
            out.insert(c.0, i as u8 + 1);
        }
    }
    out
}

/// Rewrites `clan_ranks` and returns the clans whose grade or ranking changed
/// (new clans count as changed). Call inside the caller's transaction.
pub(crate) fn refresh(db: &Connection) -> rusqlite::Result<Vec<Standing>> {
    // Natural bots in a clan count like players (300 without a row).
    let bots = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='natural_bot_clans'",
            [],
            |_| Ok(()),
        )
        .is_ok();
    let clans: Vec<(u16, u8, u64)> = db
        .prepare(&format!(
            "SELECT c.id,c.nation,COALESCE(SUM(CASE WHEN m.clan_id IS NULL THEN 0 ELSE COALESCE(r.loyalty,300) END),0)
             +COALESCE((SELECT balance FROM clan_funds WHERE clan_id=c.id),0){}
             FROM clans c LEFT JOIN clan_members m ON m.clan_id=c.id
             LEFT JOIN character_quest_rewards r ON r.account=m.account AND r.slot=m.slot
             GROUP BY c.id",
            if bots {
                "+COALESCE((SELECT SUM(COALESCE(p.total,300)) FROM natural_bot_clans b
                 LEFT JOIN natural_bot_points p ON p.name=b.name WHERE b.clan_id=c.id),0)"
            } else {
                ""
            }
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let old: HashMap<u16, (u8, u8)> = db
        .prepare("SELECT clan_id,grade,position FROM clan_ranks")?
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let ranks = positions(&clans);
    db.execute("DELETE FROM clan_ranks", [])?;
    let mut insert = db.prepare("INSERT INTO clan_ranks VALUES(?1,?2,?3,?4)")?;
    let mut changed = Vec::new();
    for (clan, _, points) in clans {
        let grade = crate::clans::grade_of(points);
        let position = ranks.get(&clan).copied().unwrap_or(0);
        insert.execute(rusqlite::params![clan, position, grade, points])?;
        if old.get(&clan) != Some(&(grade, position)) {
            changed.push(Standing {
                clan,
                grade,
                position,
            });
        }
    }
    changed.sort_by_key(|s| s.clan);
    Ok(changed)
}

/// Pushes changed standings to every player and flags the affected clans'
/// members to reload their clan data.
pub(crate) fn publish(hub: &mut crate::social::Hub, clans: &[Standing]) {
    let everyone: Vec<u16> = hub.players.keys().copied().collect();
    let affected: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, p)| clans.iter().any(|c| c.clan == p.s.clan.id))
        .map(|(&id, _)| id)
        .collect();
    crate::clan_alliance::flag_refresh(hub, &affected, &[]);
    for chunk in clans.chunks(200) {
        hub.send_many(&everyone, &packet(chunk));
    }
}

/// The broadcast packet for changed standings.
pub(crate) fn packet(changed: &[Standing]) -> Vec<u8> {
    let mut p = vec![0x3c, 0x0c];
    p.extend((changed.len() as u16).to_le_bytes());
    for s in changed {
        p.extend(s.clan.to_le_bytes());
        p.extend([s.grade, s.position]);
    }
    p
}
