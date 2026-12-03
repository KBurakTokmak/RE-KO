//! Native party board (`WIZ_PARTY_BBS`, 0x4F): players seeking a party and
//! party leaders seeking members. Runtime state only; a listing never outlives
//! its owner's session, zone or party situation.
//!
//! Client requests (`[0x4F, sub, ...]`): `1` register as an individual
//! (`u8 length` + message), `2` cancel, `4`/`5` leader posts or updates the
//! party's wanted message (`i32`, `u16 length`, message), `6` remove my entry,
//! `0x0B` list (`u16 page`, `u8 type`, `u8 zone`, `u8 level band`), `8` invite
//! a listed player (`u16 length`, name), `9`/`0x0A` decline/accept a board
//! invitation (`u16 length`, inviter name). Replies carry `[0x4F, sub, 1]`;
//! `0x0B` is followed by twelve fixed records and `i16 page, i16 total`.
//! Seeking players are announced with `WIZ_STATE_CHANGE` (0x29) type 2.
use crate::{
    social::{Hub, name, string},
    world_entry::Session,
};
use std::collections::HashMap;

const PAGE: usize = 12;
const MAX_MESSAGE: usize = 40;

#[derive(Default)]
pub(crate) struct Board {
    listings: HashMap<u16, String>,
}

impl Board {
    #[cfg(test)]
    pub fn contains(&self, id: u16) -> bool {
        self.listings.contains_key(&id)
    }
}

fn state(id: u16, value: u32) -> Vec<u8> {
    let mut p = vec![0x29];
    p.extend(id.to_le_bytes());
    p.push(2);
    p.extend(value.to_le_bytes());
    p
}

fn announce(h: &mut Hub, id: u16, value: u32) {
    let Some(position) = h.players.get(&id).map(|p| p.s.position) else {
        return;
    };
    let packet = state(id, value);
    let viewers: Vec<_> = h
        .players
        .iter()
        .filter(|(other, p)| {
            **other == id
                || (crate::population::same_region_view(position, p.s.position)
                    && h.can_see(**other, id))
        })
        .map(|(&other, _)| other)
        .collect();
    h.send_many(&viewers, &packet);
}

/// Drop a listing. `notify` also clears the head text for nearby viewers.
pub(crate) fn remove(h: &mut Hub, id: u16, notify: bool) -> bool {
    let removed = h.party_board.listings.remove(&id).is_some();
    if removed && notify {
        announce(h, id, 1);
    }
    removed
}

/// A player joined a party as a member: they stop seeking one.
pub(crate) fn joined(h: &mut Hub, id: u16) {
    remove(h, id, true);
}

/// Leadership moved: the wanted message follows the new leader.
pub(crate) fn transfer(h: &mut Hub, from: u16, to: u16) {
    if let Some(message) = h.party_board.listings.remove(&from) {
        announce(h, from, 1);
        h.party_board.listings.insert(to, message);
        announce(h, to, 2);
    }
}

/// Seekers entering a viewer's region show their head text there as well.
pub(crate) fn show_region(h: &mut Hub, viewer: u16, ids: impl Iterator<Item = u16>) {
    for id in ids {
        if h.party_board.listings.contains_key(&id) {
            h.send(viewer, state(id, 2));
        }
    }
}

fn reply(h: &mut Hub, id: u16, sub: u8, ok: bool) {
    h.send(id, vec![0x4f, sub, u8::from(ok)]);
}

fn message(bytes: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    text.chars()
        .scan(0, |len, c| {
            *len += c.len_utf8();
            (*len <= MAX_MESSAGE).then_some(c)
        })
        .collect()
}

fn level_ok(viewer: &Session, other: &Session) -> bool {
    let (a, b) = (
        u32::from(viewer.progress.level),
        u32::from(other.progress.level),
    );
    (viewer.clan.id != 0 && viewer.clan.id == other.clan.id)
        || (b <= a * 3 / 2 && b >= a * 2 / 3)
        || a.abs_diff(b) <= 8
}

fn list(h: &mut Hub, id: u16, args: &[u8]) {
    let Some(viewer) = h.players.get(&id).map(|p| p.s.clone()) else {
        return;
    };
    let page = args
        .get(..2)
        .map_or(0, |v| i16::from_le_bytes([v[0], v[1]]).max(0)) as usize;
    let kind = args.get(2).copied().unwrap_or(0);
    let zone = args.get(3).copied().unwrap_or(0);
    let band = args.get(4).copied().unwrap_or(0);
    let mut ids: Vec<_> = h.party_board.listings.keys().copied().collect();
    ids.sort_unstable();
    let rows: Vec<_> = ids
        .into_iter()
        .filter_map(|other| {
            let s = &h.players.get(&other)?.s;
            let leader = h.party(other) == Some(other);
            let nation_ok = s.character.nation() == viewer.character.nation()
                || (s.position.zone == viewer.position.zone
                    && crate::zone_rules::rule(viewer.position.zone).party_other_nation);
            let listed_kind = if leader { 3 } else { 2 };
            (other == id
                || (h.can_see(id, other)
                    && !s.zone_loading
                    && nation_ok
                    && level_ok(&viewer, s)
                    && (!matches!(kind, 2 | 3) || kind == listed_kind)
                    && (zone == 0 || s.position.zone == zone)
                    && (band == 0
                        || (band <= 8
                            && (u32::from(band - 1) * 10 + 1..=u32::from(band) * 10)
                                .contains(&u32::from(s.progress.level))))))
            .then(|| {
                let mut row = Vec::new();
                string(&mut row, &s.character.name);
                row.extend(u32::from(s.character.class).to_le_bytes());
                row.push(s.progress.level);
                row.push(listed_kind);
                let text = h.party_board.listings[&other].as_bytes();
                row.push(text.len() as u8);
                row.extend(text);
                row.push(s.position.zone);
                row.push(if leader {
                    h.parties[&other].len() as u8
                } else {
                    0
                });
                row.push(s.character.nation());
                row
            })
        })
        .collect();
    let total = rows.len();
    let mut packet = vec![0x4f, 0x0b, 1];
    for n in page * PAGE..(page + 1) * PAGE {
        match rows.get(n) {
            Some(row) => packet.extend(row),
            None => packet.extend([0; 12]),
        }
    }
    packet.extend((page as i16).to_le_bytes());
    packet.extend((total as i16).to_le_bytes());
    h.send(id, packet);
}

fn invite(h: &mut Hub, id: u16, args: &[u8]) {
    let Some(target) = name(args).and_then(|n| h.named(n)) else {
        crate::party::fail(h, id, -1);
        return;
    };
    // Parties form through the ordinary create/invite rules; only the prompt
    // the invitee sees differs.
    let sub = if h.party(id).is_some() { 3 } else { 1 };
    crate::party::invite(h, id, target, sub, crate::skills::now_ms(), true);
}

pub(crate) fn process(h: &mut Hub, id: u16, p: &[u8]) {
    let Some((&sub, args)) = p.get(1..).and_then(|v| v.split_first()) else {
        return;
    };
    let Some(s) = h.players.get(&id).map(|p| &p.s) else {
        return;
    };
    if !s.entered || s.zone_loading || s.skills.hp == 0 {
        if matches!(sub, 1 | 2 | 4 | 5 | 6) {
            reply(h, id, sub, false);
        }
        return;
    }
    match sub {
        1 => {
            let text = args
                .split_first()
                .map(|(&n, rest)| message(&rest[..rest.len().min(usize::from(n))]))
                .unwrap_or_default();
            if h.party(id).is_some() || h.party_board.listings.contains_key(&id) {
                reply(h, id, sub, false);
                return;
            }
            h.party_board.listings.insert(id, text);
            announce(h, id, 2);
            reply(h, id, sub, true);
        }
        2 | 6 => {
            let ok = remove(h, id, true);
            reply(h, id, sub, ok || sub == 2);
        }
        4 | 5 => {
            // The leading i32 selects the wanted class group; the 1453 board
            // lists the leader's own record, so it is not stored.
            let text = args
                .get(4..)
                .and_then(|v| {
                    let n = usize::from(u16::from_le_bytes([*v.first()?, *v.get(1)?]));
                    v.get(2..2 + n.min(v.len().saturating_sub(2)))
                })
                .map(message)
                .unwrap_or_default();
            if h.party(id) != Some(id) {
                reply(h, id, sub, false);
                return;
            }
            let fresh = h.party_board.listings.insert(id, text).is_none();
            if fresh {
                announce(h, id, 2);
            }
            reply(h, id, sub, true);
        }
        0x0b => list(h, id, args),
        8 => invite(h, id, args),
        9 | 0x0a => {
            let Some(inviter) = name(args).and_then(|n| h.named(n)) else {
                return;
            };
            if h.party_invites.get(&id).map(|(leader, _)| *leader) != Some(inviter) {
                return;
            }
            crate::party::process(h, id, &[0x2f, 2, u8::from(sub == 0x0a)]);
        }
        _ => {}
    }
}
