//! Shared online players and reliable per-player social notifications.
use crate::{clans, lobby::Lobby, movement::Position, party, world_entry::Session};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
};
use tokio::net::TcpStream;

#[derive(Clone)]
pub(crate) struct Player {
    pub account: String,
    pub s: Session,
}
/// A sale of a natural bot's stall, already written to its rows as a delta:
/// `count` of `item` left bag slot `slot` and `cost` Noah came in.
pub(crate) struct NatSale {
    pub name: String,
    pub slot: usize,
    pub item: u32,
    pub count: u16,
    pub cost: u32,
}

/// Whether a player may see a bot: always, but for the rooms of the Border
/// Defence War (an administrator sees them all).
fn in_room_of(viewer: &Session, bot: &Session) -> bool {
    viewer.is_admin || crate::events::same_room(viewer, bot)
}

#[derive(Default)]
pub(crate) struct Hub {
    pub players: HashMap<u16, Player>,
    pub exchanges: HashMap<u16, crate::trade::Exchange>,
    pub challenges: Vec<crate::challenge::Pending>,
    pub stalls: HashMap<u16, crate::merchant::Stall>,
    /// Sales by natural bots' stalls the bot squad has not applied yet,
    /// by the seller's name (never by id: a slot can be reused).
    pub nat_sales: Vec<NatSale>,
    /// Coins a party box paid to natural bots, by name (applied by the squad
    /// like `nat_sales`, also to a bot that logged out meanwhile).
    pub nat_coins: Vec<(String, u32)>,
    /// The natural bots' national points.
    pub bot_points: crate::bot_points::Book,
    pub merchant_views: HashMap<u16, u16>,
    /// Server-only merchant bots (no socket, never in `players`, so they are
    /// not online players for counts, parties, trades, whispers or combat).
    pub bots: HashMap<u16, crate::merchant_bot::Bot>,
    /// Server-only hunting bots: the visible part of each hunter (its session);
    /// the simulation itself runs in `hunt_bot`. Like `bots`, never in `players`.
    pub hunters: HashMap<u16, crate::hunt_bot::Hunter>,
    /// Appearance only. Never grant a hunter membership in a player party.
    pub hunter_leaders: HashSet<u16>,
    /// Only the latest won kill per hunter. No real box or item is allocated.
    pub hunter_pickups: HashMap<u16, (Position, u64)>,
    pub parties: HashMap<u16, Vec<u16>>,
    pub party_invites: HashMap<u16, (u16, u64)>,
    pub party_board: crate::party_board::Board,
    /// Real players in server-only bot parties (see `hunt_humans.rs`).
    pub bot_link: crate::hunt_bot::Link,
    pub clan_invites: HashMap<u16, (u16, u16, u64)>,
    /// Invited chief -> (inviting chief, alliance id, expiry ms).
    pub alliance_invites: HashMap<u16, (u16, u16, u64)>,
    /// Clan battles, both directions (clan -> enemy clan).
    pub clan_wars: HashMap<u16, u16>,
    /// Challenged chief -> pending clan battle challenge.
    pub war_challenges: HashMap<u16, crate::clan_war::Challenge>,
    /// Enemy clan each client was last told about (absent = none).
    pub war_client: HashMap<u16, u16>,
    pub chat_mutes: HashMap<String, std::time::Instant>,
    /// Character names of the Karus and El Morad kings (empty = none).
    pub kings: [String; 2],
    whisper_targets: HashMap<u16, u16>,
    whisper_blocked: HashSet<u16>,
    disconnect_requests: HashSet<u16>,
    disconnect_sockets: HashMap<u16, std::sync::Arc<socket2::Socket>>,
    queues: HashMap<u16, Vec<Vec<u8>>>,
    pub refresh: HashSet<u16>,
    /// Admin `summon`: lowercase character name -> destination, applied by
    /// that player's own task (`gm_teleport::summoned`); dropped at login.
    pub summons: HashMap<String, Position>,
    /// Like `summons`, by a bot mage: lowercase name -> (destination, mage name).
    pub bot_summons: HashMap<String, (Position, String)>,
    /// Admin `summon` of a hunting bot: (bot id, destination), applied by
    /// the bot squad on its next tick (`hunt_bot::step`).
    pub admin_bot_summons: Vec<(u16, Position)>,
    pub skill_refresh: HashSet<u16>,
    /// Players whose level/experience another task changed in the save.
    pub progress_refresh: HashSet<u16>,
    pub periodic_sources: HashMap<(u16, u32), u16>,
    skill_notice: HashSet<u16>,
    pub transfers: HashMap<u16, Position>,
    arena_transfer_predecessors: HashMap<u16, u16>,
    pub loot_rotation: HashMap<u16, usize>,
    pub events: crate::event_runtime::Shared,
    visible: HashMap<u16, HashSet<u16>>,
    gm_public: HashSet<u16>,
    targets: HashMap<u16, u16>,
    notifiers: HashMap<u16, std::sync::Arc<tokio::sync::Notify>>,
}
pub(crate) fn near(a: Position, b: Position, meters: u16) -> bool {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dz = i64::from(a.z) - i64::from(b.z);
    a.zone == b.zone && dx * dx + dz * dz <= (i64::from(meters) * 10).pow(2)
}
pub(crate) fn death_packet(id: u16) -> [u8; 3] {
    let [low, high] = id.to_le_bytes();
    [0x11, low, high]
}
pub(crate) fn string(p: &mut Vec<u8>, value: &str) {
    p.extend((value.len() as u16).to_le_bytes());
    p.extend(value.as_bytes());
}
pub(crate) fn name(p: &[u8]) -> Option<&str> {
    let size = u16::from_le_bytes(p.get(..2)?.try_into().ok()?) as usize;
    if size == 0 || size > 20 || p.len() != size + 2 {
        return None;
    }
    let text = std::str::from_utf8(&p[2..]).ok()?;
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        .then_some(text)
}
impl Hub {
    /// Whether the character is the current king of its nation.
    pub fn is_king(&self, s: &Session) -> bool {
        self.kings
            .get(usize::from(s.character.nation()).wrapping_sub(1))
            .is_some_and(|k| !k.is_empty() && k.eq_ignore_ascii_case(&s.character.name))
    }

    pub fn notifier(&mut self, id: u16) -> std::sync::Arc<tokio::sync::Notify> {
        self.notifiers.entry(id).or_default().clone()
    }
    pub fn register_connection(
        &mut self,
        id: u16,
        socket: Option<std::sync::Arc<socket2::Socket>>,
    ) -> std::sync::Arc<tokio::sync::Notify> {
        if let Some(socket) = socket {
            self.disconnect_sockets.insert(id, socket);
        }
        self.notifier(id)
    }

    /// Remote IP address of a connected player's game socket, if known.
    pub fn peer_ip(&self, id: u16) -> Option<std::net::IpAddr> {
        let address = self.disconnect_sockets.get(&id)?.peer_addr().ok()?;
        Some(address.as_socket()?.ip())
    }

    pub fn request_disconnect(&mut self, id: u16) -> std::io::Result<bool> {
        if self.disconnect_requests.contains(&id) {
            return Ok(false);
        }
        let Some(socket) = self.disconnect_sockets.get(&id) else {
            return Ok(false);
        };
        // The duplicate shares the original TCP socket. Shutting it down also
        // releases an in-flight write, so the handler can finish its state changes.
        if let Err(error) = socket.shutdown(std::net::Shutdown::Both)
            && error.kind() != std::io::ErrorKind::NotConnected
        {
            return Err(error);
        }
        self.disconnect_requests.insert(id);
        if let Some(wake) = self.notifiers.get(&id) {
            wake.notify_one();
        }
        Ok(true)
    }
    pub(crate) fn watched_target(&self, viewer: u16) -> Option<u16> {
        self.targets.get(&viewer).copied()
    }

    pub fn watch_target(&mut self, viewer: u16, target: u16) {
        self.targets.insert(viewer, target);
    }

    pub fn notify_target_hp(&mut self, target_id: u16, exclude_viewer: u16, max_hp: u32, hp: u32) {
        let Some((_, target_pos)) = self.presence(target_id) else {
            return;
        };
        let viewers: Vec<_> = self
            .targets
            .iter()
            .filter_map(|(&viewer, &target)| {
                (viewer != exclude_viewer
                    && target == target_id
                    && self.can_see(viewer, target_id)
                    && self.players.get(&viewer).is_some_and(|p| {
                        p.s.entered
                            && !p.s.zone_loading
                            && crate::population::same_region_view(p.s.position, target_pos)
                    }))
                .then_some(viewer)
            })
            .collect();
        self.send_many(&viewers, &crate::target_hp::packet(target_id, max_hp, hp));
    }

    /// Bar update (delta 0) of a monster for the players who have it targeted
    /// and see it. Hunting bots' damage reaches nobody else: the native client
    /// prints the delta of a health packet as damage, and no real player did it.
    pub(crate) fn notify_mob_hp(&mut self, mob: u16, max_hp: u32, hp: u32) {
        let viewers: Vec<_> = self
            .targets
            .iter()
            .filter_map(|(&viewer, &target)| {
                (target == mob
                    && self.players.get(&viewer).is_some_and(|p| {
                        p.s.entered && !p.s.zone_loading && p.s.visible_entities.contains(&mob)
                    }))
                .then_some(viewer)
            })
            .collect();
        self.send_many(&viewers, &crate::target_hp::packet(mob, max_hp, hp));
    }

    /// The native anvil event belongs to the region, independently of
    /// whether a viewer currently has the upgrading character in view.
    pub(crate) fn broadcast_anvil_effect(
        &mut self,
        position: Position,
        npc: u16,
        effect: u8,
        direct: Option<u16>,
    ) {
        let mut packet = vec![0x33, 8, effect];
        packet.extend(npc.to_le_bytes());
        let viewers: Vec<_> = self
            .players
            .iter()
            .filter_map(|(&viewer, p)| {
                (Some(viewer) != direct
                    && p.s.entered
                    && !p.s.zone_loading
                    && crate::population::same_region_view(position, p.s.position))
                .then_some(viewer)
            })
            .collect();
        self.send_many(&viewers, &packet);
    }

    pub fn broadcast_visual(
        &mut self,
        actor: u16,
        target: Option<u16>,
        direct: Option<u16>,
        packet: &[u8],
    ) {
        let viewers: Vec<_> = self
            .players
            .iter()
            .filter_map(|(&viewer, p)| {
                (viewer != actor
                    && Some(viewer) != direct
                    && p.s.entered
                    && !p.s.zone_loading
                    && self
                        .visible
                        .get(&viewer)
                        .is_some_and(|ids| ids.contains(&actor))
                    && self.can_see(viewer, actor)
                    && target.is_none_or(|id| {
                        id == u16::MAX
                            || id == actor
                            || self.players.contains_key(&id) && self.can_see(viewer, id)
                            || id >= 10000 && p.s.visible_entities.contains(&id)
                            // A hunter is a target of a heal for those who see it.
                            || self.hunters.contains_key(&id)
                                && self.visible.get(&viewer).is_some_and(|ids| ids.contains(&id))
                    }))
                .then_some(viewer)
            })
            .collect();
        self.send_many(&viewers, packet);
    }

    pub fn reset_view(&mut self, id: u16) {
        crate::merchant::close(self, id);
        if let Some(old) = self.visible.remove(&id) {
            for other in old {
                let mut p = vec![7, 2];
                p.extend(other.to_le_bytes());
                self.send(id, p);
            }
        }
        let viewers: Vec<_> = self
            .visible
            .iter_mut()
            .filter_map(|(&viewer, seen)| seen.remove(&id).then_some(viewer))
            .collect();
        for viewer in viewers {
            let mut p = vec![7, 2];
            p.extend(id.to_le_bytes());
            self.send(viewer, p);
        }
        self.targets.remove(&id);
    }
    /// Player visibility: hidden operators, and Border Defence War rooms that
    /// never see each other (operators see every room).
    pub fn can_see(&self, viewer: u16, target: u16) -> bool {
        // Merchant and hunting bots are shown to every player nearby, whatever
        // the nation; in the Border Defence War only to those of their room.
        if self.bots.contains_key(&target) || self.hunters.contains_key(&target) {
            return self.players.get(&viewer).is_some_and(|v| {
                self.hunters
                    .get(&target)
                    .is_none_or(|h| in_room_of(&v.s, &h.session))
            });
        }
        self.identity_visible(viewer, target)
            && self
                .players
                .get(&viewer)
                .zip(self.players.get(&target))
                .is_some_and(|(v, t)| {
                    v.s.is_admin || t.s.is_admin || crate::events::same_room(&v.s, &t.s)
                })
    }
    /// Operator invisibility only (whispers reach other event rooms).
    pub(crate) fn identity_visible(&self, viewer: u16, target: u16) -> bool {
        self.players
            .get(&viewer)
            .zip(self.players.get(&target))
            .is_some_and(|(v, t)| !t.s.is_admin || v.s.is_admin || self.gm_public.contains(&target))
    }
    pub fn can_see_stealthed(&self, viewer: u16, target: u16) -> bool {
        self.can_see(viewer, target)
            && self
                .players
                .get(&viewer)
                .zip(self.players.get(&target))
                .is_some_and(|(v, t)| {
                    let now = crate::skills::now_ms();
                    if viewer != target
                        && t.s.skills.buffs.get(&91).is_some_and(|b| now < b.until)
                        && crate::pvp::is_hostile(self, &v.s, &t.s)
                    {
                        v.s.skills.buffs.get(&92).is_some_and(|b| now < b.until)
                            && near(v.s.position, t.s.position, 25)
                    } else {
                        true
                    }
                })
    }
    pub fn send(&mut self, id: u16, p: Vec<u8>) {
        if matches!(p.first(), Some(0x26 | 0x3d | 0x4a)) {
            crate::trade::cancel(self, id, "Trade cancelled: inventory or Noah changed.");
        }
        if self.players.contains_key(&id) {
            self.queues.entry(id).or_default().push(p);
            if let Some(wake) = self.notifiers.get(&id) {
                wake.notify_one();
            }
        }
    }
    pub fn set_transfer(&mut self, id: u16, destination: Position) {
        self.arena_transfer_predecessors.remove(&id);
        self.transfers.insert(id, destination);
    }
    pub fn queue_transfer(&mut self, id: u16, destination: Position) {
        self.set_transfer(id, destination);
        if let Some(wake) = self.notifiers.get(&id) {
            wake.notify_one();
        }
    }
    pub fn queue_arena_transfer(&mut self, id: u16, destination: Position, first: u16) {
        self.queue_transfer(id, destination);
        self.arena_transfer_predecessors.insert(id, first);
    }
    pub fn take_transfer(&mut self, id: u16) -> (Option<Position>, Option<u16>) {
        (
            self.transfers.remove(&id),
            self.arena_transfer_predecessors.remove(&id),
        )
    }
    pub fn arena_entry_pending(&self, id: u16, zone: u8) -> bool {
        self.players
            .get(&id)
            .is_some_and(|p| p.s.position.zone != zone || p.s.zone_loading || !p.s.entered)
    }
    #[cfg(test)]
    pub fn take_queue(&mut self, id: u16) -> Vec<Vec<u8>> {
        self.queues.remove(&id).unwrap_or_default()
    }
    pub fn send_many(&mut self, ids: &[u16], p: &[u8]) {
        for &id in ids {
            self.send(id, p.to_vec());
        }
    }
    pub fn player_died(&mut self, id: u16) {
        self.send(id, death_packet(id).to_vec());
        self.announce_death(id);
    }
    /// Death side effects for everyone except the victim's own socket.
    pub fn announce_death(&mut self, id: u16) {
        self.captain_fell(id);
        let packet = death_packet(id);
        self.broadcast_visual(id, None, Some(id), &packet);
        crate::trade::cancel(self, id, "Trade cancelled: player died.");
        crate::merchant::close(self, id);
        crate::challenge::disconnect(self, id);
    }
    /// Known 1453 behavior: a dying captain keeps the rank, but the nation is
    /// told (announcement type 8) that the captain has been killed.
    fn captain_fell(&mut self, id: u16) {
        if self.display_fame(id) != crate::event_runtime::COMMAND_CAPTAIN {
            return;
        }
        let s = &self.players[&id].s;
        let nation = s.character.nation();
        let clan = if s.clan.id == 0 { "***" } else { &s.clan.name };
        let text = format!(
            "[{clan}][{}], the captain for {} has been killed",
            s.character.name,
            if nation == 1 { "Karus" } else { "El Morad" }
        );
        let packet = crate::operator_chat::announcement(text.as_bytes());
        let ids: Vec<u16> = self
            .players
            .iter()
            .filter(|(_, p)| p.s.entered && p.s.character.nation() == nation)
            .map(|(&id, _)| id)
            .collect();
        self.send_many(&ids, &packet);
    }
    pub fn party(&self, id: u16) -> Option<u16> {
        self.parties
            .iter()
            .find(|(_, v)| v.contains(&id))
            .map(|(&k, _)| k)
    }
    pub fn named(&self, name: &str) -> Option<u16> {
        self.players
            .iter()
            .find(|(_, p)| p.s.character.name.eq_ignore_ascii_case(name))
            .map(|(&id, _)| id)
    }
    pub fn group(&self, id: u16) -> Vec<u16> {
        self.party(id)
            .map(|key| self.parties[&key].clone())
            .unwrap_or_else(|| vec![id])
    }
    pub fn disconnect(&mut self, id: u16) {
        if let Some(p) = self.players.get(&id) {
            let name = p.s.character.name.to_ascii_lowercase();
            self.events.captains.remove(&name);
            self.bot_summons.remove(&name);
            if self.events.bdw_rooms.contains_key(&name) {
                // A disconnect leaves the Border Defence War match for good.
                self.events.bdw_rooms.remove(&name);
                self.events.bdw_left.push(name);
            }
        }
        self.periodic_sources
            .retain(|(target, _), source| *target != id && *source != id);
        crate::trade::cancel(self, id, "Trade cancelled: player disconnected.");
        crate::challenge::disconnect(self, id);
        crate::merchant::close(self, id);
        self.notifiers.remove(&id);
        self.disconnect_requests.remove(&id);
        self.disconnect_sockets.remove(&id);
        self.targets
            .retain(|viewer, target| *viewer != id && *target != id);
        self.whisper_targets
            .retain(|sender, recipient| *sender != id && *recipient != id);
        self.whisper_blocked.remove(&id);
        self.gm_public.remove(&id);
        self.skill_refresh.remove(&id);
        self.progress_refresh.remove(&id);
        self.skill_notice.remove(&id);
        self.take_transfer(id);
        self.bot_link.forget(id);
        party::leave(self, id, id);
        crate::party_board::remove(self, id, false);
        self.party_invites
            .retain(|target, (leader, _)| *target != id && *leader != id);
        self.clan_invites
            .retain(|target, (leader, _, _)| *target != id && *leader != id);
        self.alliance_invites
            .retain(|target, (leader, _, _)| *target != id && *leader != id);
        self.players.remove(&id);
        self.queues.remove(&id);
        self.visible.remove(&id);
        let observers: Vec<_> = self
            .visible
            .iter_mut()
            .filter_map(|(&viewer, seen)| seen.remove(&id).then_some(viewer))
            .collect();
        for viewer in observers {
            let mut p = vec![7, 2];
            p.extend(id.to_le_bytes());
            self.send(viewer, p);
        }
    }
    /// Recomputes every player's view (after bots appear or change).
    pub(crate) fn refresh_views(&mut self) {
        let players: Vec<_> = self
            .players
            .values()
            .map(|p| (p.account.clone(), p.s.clone()))
            .collect();
        for (account, session) in players {
            self.synchronize(&account, &session);
        }
    }
    pub fn synchronize(&mut self, account: &str, s: &Session) {
        let id = s.player_id;
        if !s.is_admin {
            self.gm_public.remove(&id);
        }
        let prior = self.players.insert(
            id,
            Player {
                account: account.into(),
                s: s.clone(),
            },
        );
        crate::trade::maintain(self, id);
        crate::challenge::maintain(self, id);
        crate::merchant::maintain(self, id);
        let ids: Vec<_> = self.players.keys().copied().collect();
        for viewer in ids {
            let mut now: HashSet<_> = self
                .players
                .iter()
                .filter(|(other, p)| {
                    **other != viewer
                        && self.can_see(viewer, **other)
                        && !self.players[&viewer].s.zone_loading
                        && !p.s.zone_loading
                        && crate::population::same_region_view(
                            self.players[&viewer].s.position,
                            p.s.position,
                        )
                })
                .map(|(&id, _)| id)
                .collect();
            let seen_from = &self.players[&viewer].s;
            if !seen_from.zone_loading {
                now.extend(self.bots.iter().filter_map(|(&bot, b)| {
                    crate::population::same_region_view(seen_from.position, b.session.position)
                        .then_some(bot)
                }));
                now.extend(self.hunters.iter().filter_map(|(&bot, h)| {
                    (crate::population::same_region_view(seen_from.position, h.session.position)
                        && in_room_of(seen_from, &h.session))
                    .then_some(bot)
                }));
            }
            let old = self.visible.insert(viewer, now.clone()).unwrap_or_default();
            if old != now && !self.players[&viewer].s.zone_loading {
                self.region(viewer);
            }
            for other in old.difference(&now) {
                let mut p = vec![7, 2];
                p.extend(other.to_le_bytes());
                self.send(viewer, p);
            }
            for other in now.difference(&old) {
                let p = self.user_in(*other);
                self.send(viewer, p);
            }
            if viewer != id
                && now.contains(&id)
                && old.contains(&id)
                && let Some(prior) = &prior
            {
                let appearance = prior
                    .s
                    .equipment
                    .iter()
                    .map(|item| item.id)
                    .ne(s.equipment.iter().map(|item| item.id))
                    || prior
                        .s
                        .costumes
                        .iter()
                        .map(|item| item.id)
                        .ne(s.costumes.iter().map(|item| item.id))
                    || prior.s.clan != s.clan
                    || prior.s.character.class != s.character.class
                    || prior.s.character.name != s.character.name
                    || prior.s.sitting != s.sitting
                    || (prior.s.skills.hp == 0) != (s.skills.hp == 0);
                if appearance {
                    let mut p = vec![7, 2];
                    p.extend(id.to_le_bytes());
                    self.send(viewer, p);
                    let p = self.user_in(id);
                    self.send(viewer, p);
                    crate::merchant::show_region(self, viewer, std::iter::once(id));
                    crate::party_board::show_region(self, viewer, std::iter::once(id));
                }
            }
            if old != now {
                crate::merchant::show_region(self, viewer, now.difference(&old).copied());
                crate::party_board::show_region(self, viewer, now.difference(&old).copied());
            }
        }
        if let Some(prior) = prior {
            if (prior.s.skills.hp, prior.s.skills.max_hp) != (s.skills.hp, s.skills.max_hp) {
                let viewers: Vec<_> = self
                    .targets
                    .iter()
                    .filter_map(|(&viewer, &target)| {
                        (target == id
                            && self.can_see(viewer, id)
                            && self.players.get(&viewer).is_some_and(|p| {
                                p.s.entered
                                    && !p.s.zone_loading
                                    && crate::population::same_region_view(p.s.position, s.position)
                            }))
                        .then_some(viewer)
                    })
                    .collect();
                self.send_many(
                    &viewers,
                    &crate::target_hp::packet(
                        id,
                        u32::from(s.skills.max_hp),
                        u32::from(s.skills.hp),
                    ),
                );
            }
            let members = self.group(id);
            if members.len() > 1 {
                if (
                    prior.s.skills.hp,
                    prior.s.skills.max_hp,
                    prior.s.skills.mana,
                    prior.s.skills.max_mana,
                ) != (
                    s.skills.hp,
                    s.skills.max_hp,
                    s.skills.mana,
                    s.skills.max_mana,
                ) {
                    let p = party::health(s);
                    self.send_many(&members, &p);
                }
                let (before, after) = (
                    prior.s.skills.periodic_statuses(),
                    s.skills.periodic_statuses(),
                );
                for (n, (was, now)) in before.into_iter().zip(after).enumerate() {
                    if was != now {
                        self.send_many(&members, &party::status(id, n as u8 + 1, now));
                    }
                }
                if prior.s.progress.level != s.progress.level {
                    let mut p = vec![0x2f, 7];
                    p.extend(id.to_le_bytes());
                    p.push(s.progress.level);
                    self.send_many(&members, &p);
                }
                if prior.s.character.class != s.character.class {
                    let mut p = vec![0x2f, 8];
                    p.extend(id.to_le_bytes());
                    p.extend(s.character.class.to_le_bytes());
                    self.send_many(&members, &p);
                }
            }
        }
    }
    fn region(&mut self, viewer: u16) {
        let mut ids = self.visible.get(&viewer).cloned().unwrap_or_default();
        ids.insert(viewer);
        // Large crowds still receive the individual user-in and user-out
        // packets. The client rejects a region list of 1,000 IDs or more.
        if ids.len() >= 1_000 {
            return;
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        let mut packet = vec![0x15];
        packet.extend((ids.len() as u16).to_le_bytes());
        for id in ids {
            packet.extend(id.to_le_bytes());
        }
        self.send(viewer, packet);
    }
    /// Fame byte other clients see: the war captain rank (known 1453 server
    /// behavior overrides the clan fame in memory only) or the clan fame.
    pub fn display_fame(&self, id: u16) -> u8 {
        let Some(p) = self.players.get(&id) else {
            // A bot (a natural bot may be in a clan).
            return self.bot_session(id).map_or(0, |s| s.clan.fame);
        };
        if self
            .events
            .captains
            .contains(&p.s.character.name.to_ascii_lowercase())
        {
            crate::event_runtime::COMMAND_CAPTAIN
        } else {
            p.s.clan.fame
        }
    }
    /// Native `WIZ_AUTHORITY_CHANGE`: `[0x58, 1, id:u16, fame:u8]` for the
    /// player and everyone who sees them.
    pub fn show_fame(&mut self, id: u16, fame: u8) {
        let mut packet = vec![0x58, 1];
        packet.extend(id.to_le_bytes());
        packet.push(fame);
        self.send(id, packet.clone());
        self.broadcast_visual(id, None, None, &packet);
    }
    /// Re-announces a player to every viewer that currently sees them.
    pub fn reintroduce(&mut self, id: u16) {
        let viewers: Vec<u16> = self
            .visible
            .iter()
            .filter(|(_, seen)| seen.contains(&id))
            .map(|(&v, _)| v)
            .collect();
        for viewer in viewers {
            let mut p = vec![7, 2];
            p.extend(id.to_le_bytes());
            self.send(viewer, p);
            let p = self.user_in(id);
            self.send(viewer, p);
        }
    }
    /// Session of a merchant bot or hunter.
    pub(crate) fn bot_session(&self, id: u16) -> Option<&Session> {
        self.bots
            .get(&id)
            .map(|b| &b.session)
            .or_else(|| self.hunters.get(&id).map(|h| &h.session))
    }
    /// Session of a player or a bot (for the user-in record).
    fn appearance_of(&self, id: u16) -> &Session {
        self.players
            .get(&id)
            .map(|player| &player.s)
            .or_else(|| self.bot_session(id))
            .expect("user-in of an unknown id")
    }
    /// Whether the player or bot is loading a zone, and where it stands.
    pub(crate) fn presence(&self, id: u16) -> Option<(bool, Position)> {
        self.players
            .get(&id)
            .map(|p| &p.s)
            .or_else(|| self.bot_session(id))
            .map(|s| (s.zone_loading, s.position))
    }
    /// Moves a hunter and shows or hides it for players whose view of it
    /// changed (user-in `0x07 1`, user-out `0x07 2`, region list `0x15`).
    /// `announce` also re-sends the record to viewers that keep seeing it (a
    /// respawn in view). Packets about its actions go through `broadcast_visual`.
    pub(crate) fn place_hunter(&mut self, id: u16, position: Position, announce: bool) {
        let Some(hunter) = self.hunters.get_mut(&id) else {
            return;
        };
        hunter.session.position = position;
        let bot = &self.hunters[&id].session;
        let viewers: Vec<(u16, bool)> = self
            .players
            .iter()
            .map(|(&viewer, p)| {
                (
                    viewer,
                    !p.s.zone_loading
                        && crate::population::same_region_view(p.s.position, position)
                        && in_room_of(&p.s, bot),
                )
            })
            .collect();
        for (viewer, sees) in viewers {
            let was = self
                .visible
                .get(&viewer)
                .is_some_and(|seen| seen.contains(&id));
            if sees == was && !(sees && announce) {
                continue;
            }
            if sees != was {
                let seen = self.visible.entry(viewer).or_default();
                if sees {
                    seen.insert(id);
                } else {
                    seen.remove(&id);
                }
                self.region(viewer);
            }
            if was {
                let mut gone = vec![7, 2];
                gone.extend(id.to_le_bytes());
                self.send(viewer, gone);
            }
            if sees {
                let record = self.user_in(id);
                self.send(viewer, record);
            }
        }
    }
    /// Logs a hunter out: everyone who saw it gets the user-out, and it leaves the hub.
    pub(crate) fn remove_hunter(&mut self, id: u16) {
        if !self.hunters.contains_key(&id) {
            return;
        }
        crate::merchant::close(self, id);
        // Far outside every view: the usual diff sends the user-out records.
        self.place_hunter(
            id,
            Position {
                zone: 0,
                x: u16::MAX,
                z: u16::MAX,
                y: 0,
            },
            false,
        );
        self.hunters.remove(&id);
        self.hunter_leaders.remove(&id);
        self.hunter_pickups.remove(&id);
        for seen in self.visible.values_mut() {
            seen.remove(&id);
        }
        self.targets.retain(|_, target| *target != id);
    }
    pub fn user_in(&self, id: u16) -> Vec<u8> {
        let s = self.appearance_of(id);
        let mut p = vec![7, 1];
        p.extend(id.to_le_bytes());
        p.push(s.character.name.len() as u8);
        p.extend(s.character.name.as_bytes());
        p.push(s.character.nation());
        p.extend(s.clan.id.to_le_bytes());
        p.push(self.display_fame(id));
        p.extend(s.clan.alliance.to_le_bytes());
        p.push(s.clan.name.len() as u8);
        p.extend(s.clan.name.as_bytes());
        p.extend([s.clan.grade, s.clan.ranking]);
        p.extend(s.clan.mark_version.to_le_bytes());
        p.extend(s.clan.cape.to_le_bytes());
        p.extend([s.progress.level, s.character.race]);
        p.extend(s.character.class.to_le_bytes());
        p.extend(s.position.x.to_le_bytes());
        p.extend(s.position.z.to_le_bytes());
        p.extend(s.position.y.to_le_bytes());
        p.extend([
            s.character.face,
            s.character.hair,
            if s.skills.hp == 0 {
                3
            } else if s.sitting {
                2
            } else {
                1
            },
        ]);
        p.extend(crate::transformation::appearance(s).to_le_bytes());
        p.extend([
            1,
            1,
            u8::from(self.hunter_leaders.contains(&id) || self.party(id) == Some(id)),
            0,
            0,
        ]);
        p.extend(0u16.to_le_bytes());
        // Beginner flag, king flag, then the NP rank symbol bytes.
        let king = self.is_king(s);
        p.extend([0, u8::from(king), s.np_rank[0], s.np_rank[1]]);
        // Native remote appearance order: chest, legs, head, gloves, boots, cape, hands.
        for slot in [4, 10, 1, 12, 13, 5, 6, 8] {
            let item = s.equipment[slot];
            p.extend(item.id.to_le_bytes());
            p.extend(item.durability.to_le_bytes());
            p.push(0);
        }
        for item in [s.costumes[1], s.costumes[0]] {
            p.extend(item.id.to_le_bytes());
            p.extend(item.durability.to_le_bytes());
            p.push(0);
        }
        p.push(s.position.zone);
        p
    }
    fn whisper_endpoint(&self, sender: u16, recipient: u16) -> Option<&Session> {
        let target = &self.players.get(&recipient)?.s;
        (sender != recipient
            && target.entered
            && !target.zone_loading
            && self.identity_visible(sender, recipient))
        .then_some(target)
    }

    pub fn select_whisper(&mut self, sender: u16, name: Option<&str>) -> Vec<u8> {
        // The client can send selection and message back to back. Failed selection
        // must never route the new message to the previous recipient.
        self.whisper_targets.remove(&sender);
        let mut reply = vec![0x35, 1];
        let recipient = name.and_then(|name| self.named(name));
        let target = recipient.and_then(|id| self.whisper_endpoint(sender, id));
        let blocked = recipient.is_some_and(|id| self.whisper_blocked.contains(&id));
        let status: i16 = match target {
            Some(_) if blocked => -1,
            Some(_) => 1,
            None => 0,
        };
        reply.extend(status.to_le_bytes());
        string(&mut reply, target.map_or("", |s| &s.character.name));
        if status == 1
            && let Some(recipient) = recipient
        {
            self.whisper_targets.insert(sender, recipient);
        }
        reply
    }

    pub fn whisper(&mut self, sender: u16, text: &[u8]) -> bool {
        let Some(&recipient) = self.whisper_targets.get(&sender) else {
            return false;
        };
        if self.whisper_endpoint(sender, recipient).is_none()
            || self.whisper_blocked.contains(&recipient)
        {
            return false;
        }
        let Some(source) = self.players.get(&sender).map(|p| &p.s) else {
            return false;
        };
        let packet = crate::chat::packet(
            2,
            source.character.nation(),
            sender,
            &source.character.name,
            text,
        );
        self.send(recipient, packet);
        true
    }

    pub fn set_whisper_block(&mut self, id: u16, blocked: bool) {
        if blocked {
            self.whisper_blocked.insert(id);
        } else {
            self.whisper_blocked.remove(&id);
        }
    }

    pub fn chat(&mut self, id: u16, channel: u8, text: &[u8]) -> bool {
        let s = &self.players[&id].s;
        let members = if channel == crate::chat::COMMAND_CHANNEL {
            // Known 1453 behavior: commander chat reaches every online player
            // of the nation (the sender included) and only captains may use it.
            if self.display_fame(id) != crate::event_runtime::COMMAND_CAPTAIN {
                return false;
            }
            let nation = s.character.nation();
            self.players
                .iter()
                .filter(|(_, p)| p.s.entered && p.s.character.nation() == nation)
                .map(|(&id, _)| id)
                .collect()
        } else if channel == 15 {
            if s.clan.alliance == 0 {
                return false;
            }
            self.players
                .iter()
                .filter(|(_, p)| p.s.clan.alliance == s.clan.alliance)
                .map(|(&id, _)| id)
                .collect()
        } else if channel == 3 {
            let Some(key) = self.party(id) else {
                // A player in a bot party: the other players of it hear it,
                // and the bots may react (`hunt_humans.rs`).
                let Some(mates) = self.bot_link.humans_with(id) else {
                    return false;
                };
                let p = crate::chat::packet(3, s.character.nation(), id, &s.character.name, text);
                self.send_many(&mates, &p);
                self.bot_link.ask(id, 3, text);
                return true;
            };
            self.parties[&key].clone()
        } else {
            if s.clan.id == 0 {
                return false;
            }
            self.players
                .iter()
                .filter(|(_, p)| p.s.clan.id == s.clan.id)
                .map(|(&id, _)| id)
                .collect()
        };
        let p = crate::chat::packet(channel, s.character.nation(), id, &s.character.name, text);
        self.send_many(&members, &p);
        true
    }
}
pub(crate) fn movement(lobby: &Lobby, account: &str, s: &Session, payload: &[u8]) {
    if payload.len() != 10 || payload.first() != Some(&6) {
        return;
    }
    let mut hub = lobby.social.lock().unwrap();
    hub.synchronize(account, s);
    let mut packet = vec![6];
    packet.extend(s.player_id.to_le_bytes());
    packet.extend(&payload[1..]);
    hub.broadcast_visual(s.player_id, None, None, &packet);
}
/// Minimum spacing between relayed rotate packets from one player.
const ROTATE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
/// Native rotate `[0x09, yaw:i16]` (yaw = radians x 100, so |yaw| < 2 pi x 100).
/// Stores the heading and relays `[0x09, id:u16, yaw:i16]` to players who see the
/// sender (never the sender). Returns whether the packet was relayed; excess
/// packets still update the stored heading but are not broadcast.
pub(crate) fn rotation(
    lobby: &Lobby,
    s: &mut Session,
    payload: &[u8],
    now: std::time::Instant,
) -> bool {
    if payload.len() != 3 || payload[0] != 9 || !s.entered || s.zone_loading || s.skills.hp == 0 {
        return false;
    }
    let yaw = i16::from_le_bytes([payload[1], payload[2]]);
    if !(-700..=700).contains(&yaw) {
        return false;
    }
    s.heading = yaw;
    let mut hub = lobby.social.lock().unwrap();
    if let Some(p) = hub.players.get_mut(&s.player_id) {
        p.s.heading = yaw;
    }
    if s.last_rotate
        .is_some_and(|at| now.saturating_duration_since(at) < ROTATE_INTERVAL)
    {
        return false;
    }
    s.last_rotate = Some(now);
    let mut packet = vec![9];
    packet.extend(s.player_id.to_le_bytes());
    packet.extend(yaw.to_le_bytes());
    hub.broadcast_visual(s.player_id, None, None, &packet);
    true
}
/// Minimum spacing between relayed standing emotes from one player.
const EMOTE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
/// Native user-state type 4 (standing emote): `[0x29, 4, state:u16]` from the
/// client. Known 1453 behavior accepts greetings 1-3, provokes 11-13 and the
/// extra animations 14-15, and broadcasts `[0x29, id:u16, 4, state:u32]` to the
/// region including the actor; nothing is persisted. The client plays the
/// animation only from that broadcast. Dead, sitting, stunned or frozen players
/// are ignored, observers who cannot see the actor (hidden GM) receive nothing,
/// and excess emotes are dropped. Returns whether the emote was relayed.
pub(crate) fn emote(
    lobby: &Lobby,
    s: &mut Session,
    payload: &[u8],
    now: std::time::Instant,
) -> bool {
    if payload.len() != 4 || payload[0] != 0x29 || payload[1] != 4 {
        return false;
    }
    let state = u16::from_le_bytes([payload[2], payload[3]]);
    if !matches!(state, 1..=3 | 11..=15)
        || !s.entered
        || s.zone_loading
        || s.skills.hp == 0
        || s.sitting
    {
        return false;
    }
    let ms = crate::skills::now_ms();
    if s.skills.stunned(ms) || s.skills.buffs.get(&22).is_some_and(|b| ms < b.until) {
        return false;
    }
    if s.last_emote
        .is_some_and(|at| now.saturating_duration_since(at) < EMOTE_INTERVAL)
    {
        return false;
    }
    s.last_emote = Some(now);
    let mut packet = vec![0x29];
    packet.extend(s.player_id.to_le_bytes());
    packet.push(4);
    packet.extend(u32::from(state).to_le_bytes());
    let mut hub = lobby.social.lock().unwrap();
    hub.broadcast_visual(s.player_id, None, None, &packet);
    hub.send(s.player_id, packet);
    true
}
pub(crate) async fn visibility_command(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    text: &[u8],
) -> bool {
    let Ok(text) = std::str::from_utf8(text) else {
        return false;
    };
    let mut words = text.split_whitespace();
    let Some(command) = words.next() else {
        return false;
    };
    if !command
        .trim_start_matches(['/', '+'])
        .eq_ignore_ascii_case("gmvisible")
    {
        return false;
    }
    let args: Vec<_> = words.collect();
    let result = (|| -> anyhow::Result<String> {
        s.is_admin = crate::admin::is_admin(&lobby.db.lock().unwrap(), account, s.character.slot)?;
        anyhow::ensure!(s.is_admin, "GM visibility requires an admin character.");
        anyhow::ensure!(
            s.entered && !s.zone_loading,
            "Finish loading the world first."
        );
        anyhow::ensure!(args.len() <= 1, "Usage: gmvisible on|off|status");
        let mut hub = lobby.social.lock().unwrap();
        match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("on") => {
                hub.gm_public.insert(s.player_id);
            }
            Some("off") => {
                hub.gm_public.remove(&s.player_id);
            }
            None | Some("status") => {}
            _ => anyhow::bail!("Usage: gmvisible on|off|status"),
        }
        hub.synchronize(account, s);
        Ok(if hub.gm_public.contains(&s.player_id) {
            "GM visibility: visible to nearby players."
        } else {
            "GM visibility: hidden from normal players; visible to nearby GMs."
        }
        .into())
    })();
    let message = result.unwrap_or_else(|error| format!("GM visibility: {error}"));
    let packet = crate::chat::packet(7, s.character.nation(), u16::MAX, "", message.as_bytes());
    crate::send_response(sock, peer, &None, &packet, "GM_VISIBILITY").await;
    true
}
pub(crate) fn refresh_region(lobby: &Lobby, account: &str, s: &Session) {
    let mut hub = lobby.social.lock().unwrap();
    hub.synchronize(account, s);
    let viewers: Vec<_> = hub
        .players
        .keys()
        .copied()
        .filter(|viewer| {
            !hub.players[viewer].s.zone_loading
                && (*viewer == s.player_id
                    || hub
                        .visible
                        .get(viewer)
                        .is_some_and(|ids| ids.contains(&s.player_id)))
        })
        .collect();
    for viewer in viewers {
        hub.region(viewer);
    }
}
pub(crate) fn synchronize(lobby: &Lobby, account: &str, s: &mut Session) {
    if s.entered {
        if lobby
            .social
            .lock()
            .unwrap()
            .skill_refresh
            .remove(&s.player_id)
        {
            match crate::skills::load(&lobby.db.lock().unwrap(), account, s.character.slot) {
                Ok(state) => {
                    s.skills = state;
                    crate::utility::refresh(s, lobby.skills.as_ref(), lobby.combat.as_ref());
                    lobby
                        .social
                        .lock()
                        .unwrap()
                        .skill_notice
                        .insert(s.player_id);
                }
                Err(error) => {
                    tracing::error!(%error, "remote skill state refresh failed");
                    lobby
                        .social
                        .lock()
                        .unwrap()
                        .skill_refresh
                        .insert(s.player_id);
                }
            }
        }
        if lobby
            .social
            .lock()
            .unwrap()
            .progress_refresh
            .remove(&s.player_id)
        {
            let db = lobby.db.lock().unwrap();
            let slot = s.character.slot;
            match (
                crate::progress::load(&db, account, slot),
                crate::quest_rewards::load(&db, account, slot),
                crate::stat_points::load(&db, account, slot),
            ) {
                (Ok(progress), Ok(rewards), Ok(points)) => {
                    drop(db);
                    let level = progress.level != s.progress.level;
                    s.progress = progress;
                    s.rewards = rewards;
                    s.stat_points = points;
                    if let Ok(max) = crate::quest_rewards::maximum(s.progress.level) {
                        s.max_exp = max;
                    }
                    if level && let Some(c) = &lobby.combat {
                        crate::durability::refresh(s, c, lobby.skills.as_ref());
                    }
                }
                _ => {
                    drop(db);
                    tracing::error!(character=%s.character.name,"remote progress refresh failed");
                    lobby
                        .social
                        .lock()
                        .unwrap()
                        .progress_refresh
                        .insert(s.player_id);
                }
            }
        }
        if lobby.social.lock().unwrap().refresh.remove(&s.player_id) {
            let db = lobby.db.lock().unwrap();
            match (
                crate::starter::coins(&db, account, s.character.slot),
                crate::starter::inventory(&db, account, s.character.slot),
                crate::starter::equipment(&db, account, s.character.slot),
            ) {
                (Ok(coins), Ok(bag), Ok(gear)) => {
                    s.coins = coins;
                    s.inventory = bag;
                    s.equipment = gear;
                    if let Some(c) = &lobby.combat {
                        crate::durability::refresh(s, c, lobby.skills.as_ref());
                    }
                }
                _ => {
                    tracing::error!(character=%s.character.name,"party loot refresh failed");
                    lobby.social.lock().unwrap().refresh.insert(s.player_id);
                }
            }
        }
        match clans::load(&lobby.db.lock().unwrap(), account, s.character.slot) {
            Ok(info) => {
                if info.id != 0 && info.id == s.clan.id && info.grade != s.clan.grade {
                    let mut p = vec![0x3c, 0x12, 1, 0];
                    p.extend(info.id.to_le_bytes());
                    p.extend([info.grade, 0]);
                    lobby.social.lock().unwrap().send(s.player_id, p);
                }
                s.clan = info;
            }
            Err(error) => tracing::error!(%error,"clan refresh failed"),
        }
        lobby.social.lock().unwrap().synchronize(account, s);
    }
}
pub(crate) async fn flush(sock: &mut TcpStream, peer: SocketAddr, lobby: &Lobby, s: &Session) {
    if !s.entered || s.zone_loading {
        return;
    }
    let packets = lobby
        .social
        .lock()
        .unwrap()
        .queues
        .remove(&s.player_id)
        .unwrap_or_default();
    for p in packets {
        crate::send_response(sock, peer, &None, &p, "SOCIAL_UPDATE").await;
    }
    let changed = lobby
        .social
        .lock()
        .unwrap()
        .skill_notice
        .remove(&s.player_id);
    if changed {
        for packet in [
            s.skills.hp_packet(0),
            s.skills.mana_packet(),
            crate::inventory::attributes(&s.combat, 2),
        ] {
            crate::send_response(sock, peer, &None, &packet, "REMOTE_SKILL_STATE").await;
        }
    }
}
pub(crate) struct Guard {
    pub lobby: std::sync::Arc<Lobby>,
    pub id: Option<u16>,
}
impl Guard {
    pub fn disconnect_requested(&self) -> bool {
        self.id.is_some_and(|id| {
            self.lobby
                .social
                .lock()
                .unwrap()
                .disconnect_requests
                .contains(&id)
        })
    }

    pub fn track(
        &mut self,
        current: Option<u16>,
        socket: Option<std::sync::Arc<socket2::Socket>>,
    ) -> Result<Option<std::sync::Arc<tokio::sync::Notify>>, ()> {
        let mut hub = self.lobby.social.lock().unwrap();
        if let Some(old) = self.id {
            if hub.disconnect_requests.contains(&old) {
                if let Some(current) = current
                    && current != old
                {
                    hub.disconnect(current);
                }
                return Err(());
            }
            hub.disconnect(old);
        }
        self.id = current;
        Ok(current.map(|id| hub.register_connection(id, socket)))
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.lobby.social.lock().unwrap().disconnect(id);
        }
    }
}

impl Hub {
    /// The best single candidate's damage: a player, or a party counted as one.
    #[cfg(test)]
    pub fn top_candidate_damage(&self, damage: &HashMap<String, u32>) -> u64 {
        self.top_candidate_damage_with_bots(damage, &[])
    }

    /// Like `top_candidate_damage`; the players of one bot party count
    /// together with the damage of that party's bots.
    pub fn top_candidate_damage_with_bots(
        &self,
        damage: &HashMap<String, u32>,
        hunters: &[(u16, u32)],
    ) -> u64 {
        let (others, bot) = self.candidates(damage, hunters);
        others.max(bot.map_or(0, |b| b.1))
    }

    /// The best damage of the candidates that are not a bot party, and the
    /// best bot party (with a player in it) as (party, damage): its players'
    /// and its bots' damage together.
    fn candidates(
        &self,
        damage: &HashMap<String, u32>,
        hunters: &[(u16, u32)],
    ) -> (u64, Option<(u32, u64)>) {
        let mut groups: HashMap<u16, u64> = HashMap::new();
        let mut best = 0u64;
        let bot_groups = self.bot_groups(damage, hunters);
        for (owner, &amount) in damage {
            if self
                .named(owner)
                .is_some_and(|id| self.bot_link.in_party(id))
            {
                continue;
            }
            match self
                .named(owner)
                .and_then(|id| self.party(id))
                .filter(|key| self.parties[key].len() > 1)
            {
                Some(leader) => *groups.entry(leader).or_default() += u64::from(amount),
                None => best = best.max(u64::from(amount)),
            }
        }
        let bot = bot_groups
            .into_iter()
            .max_by_key(|&(party, sum)| (sum, std::cmp::Reverse(party)));
        (best.max(groups.values().copied().max().unwrap_or(0)), bot)
    }

    /// Damage of each bot party with a player in it: the party's players'
    /// and its bots' (a bot party shares like a real party, so its bots'
    /// damage alone already makes the group).
    fn bot_groups(
        &self,
        damage: &HashMap<String, u32>,
        hunters: &[(u16, u32)],
    ) -> HashMap<u32, u64> {
        let mut groups: HashMap<u32, u64> = HashMap::new();
        for (owner, &amount) in damage {
            if let Some(party) = self.named(owner).and_then(|id| self.bot_link.party_of(id)) {
                *groups.entry(party).or_default() += u64::from(amount);
            }
        }
        for &(hunter, amount) in hunters {
            if let Some(party) = self.bot_link.party_of_mate(hunter) {
                *groups.entry(party).or_default() += u64::from(amount);
            }
        }
        groups
    }

    /// The player a box belongs to when a bot party out-damaged every other
    /// candidate: its top hitter, else its first living player.
    pub fn bot_party_owner(
        &self,
        damage: &HashMap<String, u32>,
        hunters: &[(u16, u32)],
    ) -> Option<String> {
        let (others, (party, sum)) = {
            let (others, bot) = self.candidates(damage, hunters);
            (others, bot?)
        };
        if sum <= others {
            return None;
        }
        let humans = self.bot_link.humans_of(party);
        damage
            .iter()
            .filter(|(name, _)| self.named(name).is_some_and(|id| humans.contains(&id)))
            .max_by_key(|(_, d)| **d)
            .map(|(name, _)| name.clone())
            .or_else(|| {
                humans
                    .iter()
                    .filter_map(|id| self.players.get(id))
                    .find(|p| p.s.skills.hp > 0)
                    .map(|p| p.s.character.name.clone())
            })
    }

    #[cfg(test)]
    pub fn death(
        &self,
        prototype: u16,
        level: u8,
        position: Position,
        damage: &HashMap<String, u32>,
        hunter_damage: u64,
    ) -> (
        Vec<(String, crate::monsters::ExperienceCredit)>,
        Vec<String>,
    ) {
        self.death_with_bots(prototype, level, position, damage, hunter_damage, &[])
    }

    /// Experience credits and quest kills of one dead monster. `hunters` is
    /// each hunter's damage: the players of a bot party share with its bots.
    pub fn death_with_bots(
        &self,
        prototype: u16,
        level: u8,
        position: Position,
        damage: &HashMap<String, u32>,
        hunter_damage: u64,
        hunters: &[(u16, u32)],
    ) -> (
        Vec<(String, crate::monsters::ExperienceCredit)>,
        Vec<String>,
    ) {
        // Hunting bots share the damage but are never credited: their part of
        // the total is simply lost to everyone.
        let total_damage = damage.values().map(|&n| u64::from(n)).sum::<u64>() + hunter_damage;
        let mut credits = Vec::new();
        let mut groups: HashMap<u16, u64> = HashMap::new();
        let bot_groups = self.bot_groups(damage, hunters);
        for (owner, &amount) in damage {
            if self
                .named(owner)
                .is_some_and(|id| self.bot_link.in_party(id))
            {
                continue;
            } else if let Some(leader) = self
                .named(owner)
                .and_then(|id| self.party(id))
                .filter(|key| self.parties[key].len() > 1)
            {
                *groups.entry(leader).or_default() += u64::from(amount);
            } else if amount > 0 {
                credits.push((
                    owner.clone(),
                    crate::monsters::ExperienceCredit {
                        party: None,
                        prototype,
                        level,
                        position,
                        damage: amount,
                        total_damage,
                        npc: false,
                    },
                ));
            }
        }
        for (leader, amount) in groups {
            let party = &self.parties[&leader];
            let members = party.len() as u32;
            let total_level = party
                .iter()
                .map(|id| u32::from(self.players[id].s.progress.level))
                .sum();
            for id in party {
                let s = &self.players[id].s;
                if s.skills.hp > 0 && !s.zone_loading && near(s.position, position, 50) {
                    credits.push((
                        s.character.name.clone(),
                        crate::monsters::ExperienceCredit {
                            party: Some((members, total_level)),
                            prototype,
                            level,
                            position,
                            damage: amount.min(u64::from(u32::MAX)) as u32,
                            total_damage,
                            npc: false,
                        },
                    ));
                }
            }
        }
        for (party, amount) in bot_groups {
            let (members, total_level) = self.bot_link.size_of(party, &self.players);
            for id in self.bot_link.humans_of(party) {
                let Some(p) = self.players.get(&id) else {
                    continue;
                };
                let s = &p.s;
                if s.skills.hp > 0 && !s.zone_loading && near(s.position, position, 50) {
                    credits.push((
                        s.character.name.clone(),
                        crate::monsters::ExperienceCredit {
                            party: Some((members, total_level)),
                            prototype,
                            level,
                            position,
                            damage: amount.min(u64::from(u32::MAX)) as u32,
                            total_damage,
                            npc: false,
                        },
                    ));
                }
            }
        }
        let mut kills =
            damage
                .iter()
                .max_by_key(|(_, n)| *n)
                .map_or_else(Vec::new, |(owner, _)| {
                    if let Some(party) = self.named(owner).and_then(|id| self.bot_link.party_of(id))
                    {
                        self.bot_link
                            .humans_of(party)
                            .into_iter()
                            .filter_map(|id| {
                                let s = &self.players.get(&id)?.s;
                                (s.skills.hp > 0
                                    && !s.zone_loading
                                    && near(s.position, position, 50))
                                .then(|| s.character.name.clone())
                            })
                            .collect()
                    } else if let Some(id) =
                        self.named(owner).filter(|id| self.party(*id).is_some())
                    {
                        self.group(id)
                            .into_iter()
                            .filter_map(|id| {
                                let s = &self.players[&id].s;
                                (s.skills.hp > 0
                                    && !s.zone_loading
                                    && near(s.position, position, 50))
                                .then(|| s.character.name.clone())
                            })
                            .collect()
                    } else {
                        vec![owner.clone()]
                    }
                });
        if damage.is_empty()
            && let Some(party) = hunters
                .iter()
                .max_by_key(|&&(id, d)| (d, std::cmp::Reverse(id)))
                .and_then(|&(id, _)| self.bot_link.party_of_mate(id))
        {
            // Only bots hit: the quest kill goes to the players of the top
            // hitter's bot party in range, as a real party's members near
            // the top hitter get it.
            kills = self
                .bot_link
                .humans_of(party)
                .into_iter()
                .filter_map(|id| {
                    let s = &self.players.get(&id)?.s;
                    (s.skills.hp > 0 && !s.zone_loading && near(s.position, position, 50))
                        .then(|| s.character.name.clone())
                })
                .collect();
        }
        (credits, kills)
    }
}

#[cfg(test)]
#[path = "social_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "clan_alliance_tests.rs"]
mod alliance_tests;

#[cfg(test)]
#[path = "clan_war_tests.rs"]
mod war_tests;

#[cfg(test)]
#[path = "clan_fund_tests.rs"]
mod fund_tests;
