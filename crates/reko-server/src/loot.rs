//! Authoritative six-slot corpse bundles and atomic pickup.
use crate::{
    combat, inventory, lobby::Lobby, movement::Position, skills, starter, world_entry::Session,
};
use rusqlite::{Connection, params};
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::Mutex,
};
use tokio::net::TcpStream;

pub(crate) const GOLD: u32 = 900000000;
const NORMAL_REACH_SQUARED: u64 = 24_200;
// Coordinates are in tenths of a meter.
const AUTOLOOT_REACH_SQUARED: u64 = 600 * 600;
/// The same reach in metres, for a bot's autoloot.
const AUTOLOOT_REACH_M: u16 = 60;

pub(crate) fn command(s: &mut Session, text: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(text)
        .ok()?
        .trim()
        .trim_start_matches('/');
    let mut words = text.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("autoloot") {
        return None;
    }
    let argument = words.next();
    let message = if words.next().is_some() {
        "Usage: cmd autoloot [on|off|ranged]"
    } else if argument.is_none() {
        s.autoloot = if s.autoloot.is_some() { None } else { Some(0) };
        if s.autoloot.is_some() {
            "Auto Loot enabled."
        } else {
            "Auto Loot disabled."
        }
    } else if argument
        .is_some_and(|a| a.eq_ignore_ascii_case("on") || a.eq_ignore_ascii_case("ranged"))
    {
        s.autoloot = Some(0);
        "Auto Loot enabled."
    } else if argument.is_some_and(|a| a.eq_ignore_ascii_case("off")) {
        s.autoloot = None;
        "Auto Loot disabled."
    } else {
        "Usage: cmd autoloot [on|off|ranged]"
    };
    Some(crate::chat::packet(
        7,
        s.character.nation(),
        u16::MAX,
        "",
        message.as_bytes(),
    ))
}

pub(crate) async fn auto_tick(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    now: u64,
) {
    let Some(next) = s.autoloot else {
        return;
    };
    if now < next || !s.entered || s.skills.hp == 0 {
        return;
    }
    s.autoloot = Some(now.saturating_add(1000));
    // Native service windows temporarily own the bag icons.
    if lobby.merchants.iter().any(|m| {
        (s.merchant == Some(m.id) || s.anvil.is_some_and(|(_, id, _)| id == m.id)) && m.nearby(s)
    }) {
        return;
    }
    let Some(book) = lobby.monsters.as_ref().and_then(|w| w.loot.as_ref()) else {
        return;
    };
    let candidates = {
        let inner = book.inner.lock().unwrap();
        let mut entries: Vec<_> = inner
            .bundles
            .iter()
            .filter(|(_, b)| allowed_with_range(b, s, AUTOLOOT_REACH_SQUARED))
            .flat_map(|(&id, b)| {
                b.items
                    .iter()
                    .filter(|(_, count)| *count > 0)
                    .map(move |&(item, _)| (id, item))
            })
            .collect();
        entries.sort_unstable();
        entries.truncate(32);
        entries
    };
    let mut collected = false;
    for (id, item) in candidates {
        let result = pickup_routed(
            book,
            lobby,
            account,
            s,
            (peer, AUTOLOOT_REACH_SQUARED),
            id,
            item,
        );
        if let Ok((response, changed)) = result {
            super::send_response(sock, peer, &None, &response, "AUTOLOOT_GET").await;
            if !changed.is_empty() {
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &inventory::count_packet(&changed),
                    "AUTOLOOT_ITEMS",
                )
                .await;
            }
            collected = true;
        }
    }
    s.autoloot = Some(now.saturating_add(1000));
    if collected && let Some(catalog) = &lobby.combat {
        crate::durability::refresh(s, catalog, lobby.skills.as_ref());
        crate::durability::attributes(sock, peer, s).await;
    }
}
pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("world_services.sql"))?;
    crate::starter::ensure_flag_columns(db)
}
struct Bundle {
    owners: Vec<String>,
    position: Position,
    items: Vec<(u32, u16)>,
}
/// A box of a bot party whose bots collect their turns on their own.
struct PartyBox {
    id: u32,
    party: u32,
    until: u64,
    /// Next try after a pass that took nothing, and the failed passes so far.
    retry_at: u64,
    fails: u32,
}

/// A player's bag is closed to pickups while a native service window owns it.
fn inventory_available(lobby: &Lobby, session: &Session) -> bool {
    !lobby.merchants.iter().any(|m| {
        (session.merchant == Some(m.id) || session.anvil.is_some_and(|(_, id, _)| id == m.id))
            && m.nearby(session)
    })
}

struct Inner {
    party_boxes: VecDeque<PartyBox>,
    bundles: HashMap<u32, Bundle>,
    next: u32,
    rng: u64,
    nations: HashMap<String, u8>,
}
pub(crate) struct Book {
    pub social: Option<std::sync::Arc<Mutex<crate::social::Hub>>>,
    inner: Mutex<Inner>,
    monsters: HashMap<u16, (u32, u32)>,
    rules: HashMap<u32, Vec<(u8, u32, u16)>>,
    groups: HashMap<u32, Vec<u32>>,
    valid: std::collections::HashSet<u32>,
    generator: crate::loot_generation::Generator,
    levels: HashMap<u16, u8>,
}
pub(super) fn roll(seed: &mut u64, lo: u32, hi: u32) -> u32 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    lo + (*seed >> 16) as u32 % (hi - lo + 1)
}
/// Coins of a bundle: the table's base amount times `percent` (70..=100), and
/// amounts that no longer fit the client's field become 32000.
pub(crate) fn coin_amount(base: u32, percent: u32) -> u16 {
    let money = base * percent / 100;
    (if money >= 32767 { 32000 } else { money }) as u16
}
/// Chance (0..=1) that one drop slot with this table value fires: the slot
/// drops when a roll of 1..=10000 is not above the value.
pub(crate) fn slot_probability(chance: u16) -> f64 {
    f64::from(chance.min(10000)) / 10000.0
}
impl Book {
    pub fn load(db: &Connection, catalog: &combat::Catalog) -> anyhow::Result<Self> {
        let mut monsters = HashMap::new();
        for row in db
            .prepare("SELECT prototype,coins,drop_id FROM world_monster_loot")?
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        {
            let (k, v) = row?;
            monsters.insert(k, v);
        }
        let mut rules: HashMap<u32, Vec<(u8, u32, u16)>> = HashMap::new();
        for row in db
            .prepare("SELECT drop_id,slot,item,chance FROM world_drop_rules ORDER BY drop_id,slot")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        {
            let (k, s, i, p) = row?;
            rules.entry(k).or_default().push((s, i, p));
        }
        let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
        for row in db
            .prepare("SELECT group_id,item FROM world_drop_groups ORDER BY group_id,slot")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        {
            let (k, i) = row?;
            groups.entry(k).or_default().push(i);
        }
        let valid: std::collections::HashSet<u32> = catalog.item_ids().collect();
        let unsupported: std::collections::HashSet<_> = rules
            .values()
            .flatten()
            .filter(|(slot, id, _)| *slot >= 2 && *id != 0)
            .map(|(_, id, _)| *id)
            .chain(groups.values().flatten().copied().filter(|id| *id != 0))
            .filter(|id| !valid.contains(id))
            .collect();
        tracing::info!(
            monster_tables = monsters.len(),
            drop_tables = rules.len(),
            item_groups = groups.len(),
            unsupported_item_ids = unsupported.len(),
            "source loot rules loaded; unsupported client items retain no-drop probability"
        );
        let mut levels: HashMap<u16, u8> = db
            .prepare(
                "SELECT prototype,MAX(level) FROM world_spawns WHERE monster=1 GROUP BY prototype",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for row in db.prepare("SELECT rule_id,json_extract(data,'$.level') FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE'")?
            .query_map([], |r| Ok((r.get::<_, u16>(0)?, r.get::<_, u8>(1)?)))? {
            let (id, level) = row?;
            levels.entry(id).or_insert(level);
        }
        Ok(Self {
            social: None,
            inner: Mutex::new(Inner {
                party_boxes: VecDeque::new(),
                bundles: HashMap::new(),
                next: 1,
                rng: skills::now_ms(),
                nations: HashMap::new(),
            }),
            monsters,
            rules,
            groups,
            valid,
            generator: crate::loot_generation::Generator::load(db)?,
            levels,
        })
    }
    pub fn register_owner(&self, name: &str, nation: u8) {
        self.inner
            .lock()
            .unwrap()
            .nations
            .insert(name.to_ascii_lowercase(), nation);
    }
    pub fn create(
        &self,
        prototype: u16,
        npc: u16,
        position: Position,
        owner: &str,
    ) -> Option<Vec<u8>> {
        self.monsters.get(&prototype)?;
        let mut bot_party = None;
        let owners = self
            .social
            .as_ref()
            .and_then(|hub| {
                let h = hub.lock().unwrap();
                h.named(owner).map(|id| {
                    if prototype == 2690 && position.zone == 54 && h.players[&id].s.clan.id != 0 {
                        let clan = h.players[&id].s.clan.id;
                        return h
                            .players
                            .values()
                            .filter(|p| p.s.clan.id == clan && p.s.clan.fame == 1)
                            .map(|p| p.s.character.name.to_ascii_lowercase())
                            .collect();
                    }
                    let members = match h.bot_link.party_of(id) {
                        // A bot party's players share its box like a party.
                        Some(party) => {
                            if h.players[&id].s.event_room == 0
                                && !h.bot_link.mates_of(party).is_empty()
                            {
                                bot_party = Some(party);
                            }
                            h.bot_link.humans_of(party)
                        }
                        None => h.group(id),
                    };
                    members
                        .iter()
                        .filter_map(|id| h.players.get(id))
                        .map(|p| p.s.character.name.to_ascii_lowercase())
                        .collect()
                })
            })
            .unwrap_or_else(|| vec![owner.to_ascii_lowercase()]);
        let mut inner = self.inner.lock().unwrap();
        let nation = inner
            .nations
            .get(&owner.to_ascii_lowercase())
            .copied()
            .unwrap_or(0);
        let items = self.roll_bundle(&mut inner, prototype, nation);
        if items.is_empty() {
            return None;
        }
        let id = inner.next;
        inner.next = inner.next.checked_add(1)?;
        inner.bundles.insert(
            id,
            Bundle {
                owners,
                position,
                items,
            },
        );
        if let Some(party) = bot_party {
            if inner.party_boxes.len() >= 256 {
                inner.party_boxes.pop_front();
            }
            inner.party_boxes.push_back(PartyBox {
                id,
                party,
                until: skills::now_ms() + 10 * 60_000,
                retry_at: 0,
                fails: 0,
            });
        }
        let mut p = vec![0x23];
        p.extend(npc.to_le_bytes());
        p.extend(id.to_le_bytes());
        Some(p)
    }
    /// Autoloot of a box of a party with bots: every bot counts as a party
    /// member with `cmd autoloot` on. Within a tick of the drop the whole box
    /// is distributed through the ordinary rotation (one item to the next
    /// member, players and bots alike) and its coins are split by level, as
    /// when a player's own autoloot opens it, with the autoloot reach. One
    /// player of the party in reach opens the box. What cannot be taken (a
    /// full bag) stays and is tried again, and a party with a player in a
    /// trade waits for the trade to end.
    pub(crate) fn collect_bot_party_boxes(&self, lobby: &Lobby, now: u64) {
        let batch: Vec<PartyBox> = {
            let mut inner = self.inner.lock().unwrap();
            let count = inner.party_boxes.len().min(32);
            (0..count)
                .filter_map(|_| {
                    let job = inner.party_boxes.pop_front()?;
                    (now < job.until && inner.bundles.contains_key(&job.id)).then_some(job)
                })
                .collect()
        };
        for mut job in batch {
            // A party without bots anymore leaves an ordinary box.
            if lobby
                .social
                .lock()
                .unwrap()
                .bot_link
                .mates_of(job.party)
                .is_empty()
            {
                continue;
            }
            if now >= job.retry_at {
                let before = self.remaining(job.id);
                self.autoloot_box(lobby, &job);
                if self.remaining(job.id) < before {
                    job.fails = 0;
                } else {
                    // Nothing could be taken: wait longer after each failure.
                    job.retry_at = now + 5_000 * (1 << job.fails.min(4));
                    job.fails += 1;
                }
            }
            let mut inner = self.inner.lock().unwrap();
            if inner.bundles.contains_key(&job.id) && inner.party_boxes.len() < 256 {
                inner.party_boxes.push_back(job);
            }
        }
    }

    /// Entries left in a box (0 when it is gone).
    fn remaining(&self, id: u32) -> usize {
        self.inner
            .lock()
            .unwrap()
            .bundles
            .get(&id)
            .map_or(0, |b| b.items.len())
    }

    fn autoloot_box(&self, lobby: &Lobby, job: &PartyBox) {
        let (owners, position, entries) = {
            let inner = self.inner.lock().unwrap();
            let Some(b) = inner.bundles.get(&job.id) else {
                return;
            };
            let mut entries: Vec<u32> = b.items.iter().map(|&(i, _)| i).collect();
            entries.sort_by_key(|&i| i != GOLD);
            (b.owners.clone(), b.position, entries)
        };
        let coins_wait;
        let opener = {
            let h = lobby.social.lock().unwrap();
            let humans = h.bot_link.humans_of(job.party);
            // The coin split pays every player's wallet: it waits while any
            // of them is in a trade.
            coins_wait = humans.iter().any(|&id| crate::trade::busy(&h, id));
            humans
                .into_iter()
                .filter_map(|id| h.players.get(&id))
                .filter(|p| {
                    !p.s.zone_loading
                        && p.s.event_room == 0
                        && owners
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(&p.s.character.name))
                        && within(position, &p.s, AUTOLOOT_REACH_SQUARED)
                })
                .min_by_key(|p| p.s.player_id)
                .cloned()
        };
        let Some(mut opener) = opener else { return };
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let reach = (peer, AUTOLOOT_REACH_SQUARED);
        for item in entries {
            if item == GOLD && coins_wait {
                continue;
            }
            let result = if item == GOLD {
                pickup(
                    self,
                    lobby,
                    &opener.account,
                    &mut opener.s,
                    reach,
                    job.id,
                    item,
                )
            } else {
                bot_party_pickup(
                    self,
                    lobby,
                    &mut opener.s,
                    reach,
                    job.id,
                    item,
                    (job.party, true),
                )
            };
            // Only what went to the opener itself is still to be sent; a
            // bot's or another player's share was delivered on the way.
            if let Ok((response, changed)) = result
                && response.get(1) == Some(&1)
            {
                let mut h = lobby.social.lock().unwrap();
                let id = opener.s.player_id;
                h.refresh.insert(id);
                h.send(id, response);
                if !changed.is_empty() {
                    h.send(id, inventory::count_packet(&changed));
                }
            }
        }
    }

    /// Rolls the coins and items of one kill of `prototype` (a bundle's
    /// content). `nation` only steers the generated items.
    fn roll_bundle(&self, inner: &mut Inner, prototype: u16, nation: u8) -> Vec<(u32, u16)> {
        let Some(&(money, drop)) = self.monsters.get(&prototype) else {
            return Vec::new();
        };
        // Known 1453 server behavior: a bundle has no expiry. The drop time is
        // stored but never read; a bundle leaves its region only when its last
        // item is taken (or the server restarts), so bundles live until emptied.
        let mut items = Vec::new();
        let money = coin_amount(money, roll(&mut inner.rng, 70, 100));
        if money > 0 {
            items.push((GOLD, money));
        }
        if let Some(rules) = self.rules.get(&drop) {
            for &(slot, item, chance) in rules {
                if item == 0 || chance == 0 || roll(&mut inner.rng, 1, 10000) > u32::from(chance) {
                    continue;
                }
                let id = if slot < 2 {
                    if item < 100 {
                        self.generator.generate(
                            item,
                            self.levels.get(&prototype).copied().unwrap_or(0),
                            nation,
                            &mut inner.rng,
                        )
                    } else if let Some(group) = self.groups.get(&item).filter(|g| g.len() == 30) {
                        group[roll(&mut inner.rng, 0, 29) as usize]
                    } else {
                        tracing::warn!(
                            prototype,
                            group = item,
                            "unsupported procedural loot group"
                        );
                        0
                    }
                } else {
                    item
                };
                if id != 0 && self.valid.contains(&id) {
                    items.push((
                        id,
                        if slot >= 2 && (391010000..392010000).contains(&id) {
                            20
                        } else {
                            1
                        },
                    ));
                }
            }
        }
        items
    }
    /// The loot of one kill for a natural bot, which takes it at once instead
    /// of a drop box: the same rolls as `create`. Coins come as `GOLD`.
    pub(crate) fn roll_for_bot(&self, prototype: u16, nation: u8) -> Vec<(u32, u16)> {
        let mut inner = self.inner.lock().unwrap();
        self.roll_bundle(&mut inner, prototype, nation)
    }
    /// What one kill brings on average (Noah), at these item prices. The drawn
    /// equipment is sampled.
    pub(crate) fn worth(&self, prototype: u16, price: &dyn Fn(u32) -> u64) -> u64 {
        const DRAWS: u32 = 60;
        let Some(&(money, drop)) = self.monsters.get(&prototype) else {
            return 0;
        };
        let level = self.levels.get(&prototype).copied().unwrap_or(0);
        let mut seed = u64::from(prototype) + 1;
        let mut total = f64::from(coin_amount(money, 85));
        for &(slot, item, chance) in self.rules.get(&drop).into_iter().flatten() {
            if item == 0 || chance == 0 {
                continue;
            }
            let of = |id: u32| {
                if self.valid.contains(&id) {
                    price(id) as f64
                } else {
                    0.0
                }
            };
            let value = if slot >= 2 {
                of(item)
            } else if item < 100 {
                let drawn = (0..DRAWS).map(|n| {
                    let nation = 1 + (n % 2) as u8;
                    of(self.generator.generate(item, level, nation, &mut seed))
                });
                drawn.sum::<f64>() / f64::from(DRAWS)
            } else if let Some(group) = self.groups.get(&item).filter(|g| g.len() == 30) {
                group.iter().map(|&id| of(id)).sum::<f64>() / 30.0
            } else {
                0.0
            };
            total += value * slot_probability(chance);
        }
        total as u64
    }
    pub fn visible(&self, id: u32, name: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .bundles
            .get(&id)
            .is_some_and(|b| {
                b.owners
                    .iter()
                    .any(|owner| owner.eq_ignore_ascii_case(name))
            })
    }
}
#[cfg(test)]
impl Book {
    /// Kills `prototype` once with the real drop rules and picks up `item`
    /// when it dropped. Returns whether the item reached the bag.
    pub(crate) fn kill_and_loot(
        &self,
        lobby: &Lobby,
        account: &str,
        s: &mut Session,
        prototype: u16,
        item: u32,
    ) -> anyhow::Result<bool> {
        let Some(notice) = self.create(prototype, 12000, s.position, &s.character.name) else {
            return Ok(false);
        };
        let id = u32::from_le_bytes(notice[3..7].try_into()?);
        let dropped = self.inner.lock().unwrap().bundles[&id]
            .items
            .iter()
            .any(|(i, _)| *i == item);
        let peer = "127.0.0.1:1".parse()?;
        if dropped {
            pickup(
                self,
                lobby,
                account,
                s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                item,
            )?;
        }
        self.inner.lock().unwrap().bundles.remove(&id);
        Ok(dropped)
    }
}
fn allowed(bundle: &Bundle, session: &Session) -> bool {
    allowed_with_range(bundle, session, NORMAL_REACH_SQUARED)
}

fn allowed_with_range(bundle: &Bundle, session: &Session, limit: u64) -> bool {
    bundle
        .owners
        .iter()
        .any(|owner| owner.eq_ignore_ascii_case(&session.character.name))
        && within(bundle.position, session, limit)
}

/// Whether the player is alive, in the game and within `limit` of `at`.
fn within(at: Position, session: &Session, limit: u64) -> bool {
    session.entered
        && session.skills.hp > 0
        && at.zone == session.position.zone
        && u64::from(at.x.abs_diff(session.position.x)).pow(2)
            + u64::from(at.z.abs_diff(session.position.z)).pow(2)
            <= limit
}
type Pickup = (Vec<u8>, Vec<(usize, starter::Item)>);
fn pickup(
    book: &Book,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    (peer, reach_squared): (SocketAddr, u64),
    id: u32,
    item: u32,
) -> anyhow::Result<Pickup> {
    let coin_rate = lobby.rates.lock().unwrap().coin;
    let king_noah = *lobby.king.lock().unwrap();
    let mut inner = book.inner.lock().unwrap();
    let b = inner
        .bundles
        .get_mut(&id)
        .ok_or_else(|| anyhow::anyhow!("unknown bundle"))?;
    anyhow::ensure!(
        allowed_with_range(b, session, reach_squared),
        "loot ownership/range/life mismatch"
    );
    let index = b
        .items
        .iter()
        .position(|(i, c)| *i == item && *c > 0)
        .ok_or_else(|| anyhow::anyhow!("item no longer in bundle"))?;
    let count = b.items[index].1;
    let bundle_at = b.position;
    if item == GOLD
        && (b.owners.len() > 1
            || lobby
                .social
                .lock()
                .unwrap()
                .bot_link
                .in_party(session.player_id))
    {
        // Coins are split like a real party's: by level over every member
        // (players and bots); the bots of a bot party are members too.
        let (group, bots) = {
            let h = lobby.social.lock().unwrap();
            if let Some(party) = h.bot_link.party_of(session.player_id) {
                let humans = h
                    .bot_link
                    .humans_of(party)
                    .into_iter()
                    .filter_map(|id| Some((id, h.players.get(&id)?.clone())))
                    .collect::<Vec<_>>();
                let bots = h
                    .bot_link
                    .mates_of(party)
                    .into_iter()
                    .filter_map(|(bot, level)| {
                        let session = &h.hunters.get(&bot)?.session;
                        Some((bot, level, session.position))
                    })
                    .collect::<Vec<_>>();
                (humans, bots)
            } else if h.party(session.player_id).is_some() {
                let group = h
                    .group(session.player_id)
                    .into_iter()
                    .map(|id| (id, h.players[&id].clone()))
                    .collect::<Vec<_>>();
                (group, Vec::new())
            } else {
                (Vec::new(), Vec::new())
            }
        };
        if group.len() + bots.len() > 1 {
            let total_levels: u32 = group
                .iter()
                .map(|(_, p)| u32::from(p.s.progress.level))
                .chain(bots.iter().map(|b| u32::from(b.1)))
                .sum::<u32>()
                .max(1);
            let db = lobby.db.lock().unwrap();
            let tx = db.unchecked_transaction()?;
            let mut updates = Vec::new();
            for (id, player) in group {
                if !allowed_with_range(b, &player.s, reach_squared) {
                    continue;
                }
                let amount = u32::from(count) * u32::from(player.s.progress.level) / total_levels;
                let amount = crate::rates::gain(
                    amount,
                    crate::rates::buff_percent(
                        &player.s.skills,
                        lobby.skills.as_ref(),
                        crate::rates::NOAH_BUFF,
                    ),
                    crate::costumes::bonuses(&player.s.costumes).coins,
                    coin_rate + king_noah.noah(player.s.character.nation()),
                );
                let before = starter::coins(&tx, &player.account, player.s.character.slot)?;
                let after = before
                    .checked_add(amount)
                    .filter(|v| *v <= 2100000000)
                    .ok_or_else(|| anyhow::anyhow!("party coin limit"))?;
                anyhow::ensure!(
                    tx.execute(
                        "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                        params![player.account, player.s.character.slot, after]
                    )? == 1,
                    "party wallet missing"
                );
                let mut response = vec![0x26, 1, 255];
                response.extend(GOLD.to_le_bytes());
                response.extend((amount.min(u32::from(u16::MAX)) as u16).to_le_bytes());
                response.extend(after.to_le_bytes());
                updates.push((id, after, response));
            }
            anyhow::ensure!(!updates.is_empty(), "no eligible party loot members");
            tx.commit()?;
            drop(db);
            b.items.remove(index);
            if b.items.is_empty() {
                inner.bundles.remove(&id);
            }
            let mut own = None;
            let mut hub = lobby.social.lock().unwrap();
            for (bot, level, at) in bots {
                let dx = u64::from(bundle_at.x.abs_diff(at.x));
                let dz = u64::from(bundle_at.z.abs_diff(at.z));
                if at.zone != bundle_at.zone || dx * dx + dz * dz > reach_squared {
                    continue;
                }
                // A natural bot is paid by its name, so a logout cannot lose
                // the coins; a seeded bot's share simply goes.
                let share = u32::from(count) * u32::from(level) / total_levels;
                if bot >= crate::bots::NATURAL_FIRST
                    && share > 0
                    && let Some(h) = hub.hunters.get(&bot)
                {
                    let name = h.session.character.name.clone();
                    hub.nat_coins.push((name, share));
                }
            }
            for (target, coins, packet) in updates {
                if target == session.player_id {
                    session.coins = coins;
                    own = Some(packet);
                } else {
                    hub.refresh.insert(target);
                    hub.send(target, packet);
                }
            }
            return Ok((
                own.ok_or_else(|| anyhow::anyhow!("looter no longer eligible"))?,
                Vec::new(),
            ));
        }
    }
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction()?;
    let mut coins = starter::coins(&tx, account, session.character.slot)?;
    let mut changed = Vec::new();
    let mut bag = starter::inventory(&tx, account, session.character.slot)?;
    let mut position = 255u8;
    let total;
    if item == GOLD {
        let amount = crate::rates::gain(
            u32::from(count),
            crate::rates::buff_percent(
                &session.skills,
                lobby.skills.as_ref(),
                crate::rates::NOAH_BUFF,
            ),
            crate::costumes::bonuses(&session.costumes).coins,
            coin_rate + king_noah.noah(session.character.nation()),
        );
        total = amount.min(u32::from(u16::MAX)) as u16;
        coins = coins
            .checked_add(amount)
            .filter(|v| *v <= 2100000000)
            .ok_or_else(|| anyhow::anyhow!("coin limit"))?;
        anyhow::ensure!(
            tx.execute(
                "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                params![account, session.character.slot, coins],
            )? == 1,
            "wallet missing"
        );
    } else {
        let catalog = lobby
            .combat
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("item catalog unavailable"))?;
        let (base, extension) = catalog
            .item(item)
            .ok_or_else(|| anyhow::anyhow!("unknown item"))?;
        let extension = extension.ok_or_else(|| anyhow::anyhow!("unknown item extension"))?;
        let stackable = combat::integer(base, 23) != 0;
        let pos = bag
            .iter()
            .position(|i| {
                stackable
                    && i.id == item
                    && !i.sealed()
                    && u32::from(i.count) + u32::from(count) <= 9999
            })
            .or_else(|| bag.iter().position(|i| i.id == 0))
            .ok_or_else(|| anyhow::anyhow!("inventory full"))?;
        if bag[pos].id == 0 {
            bag[pos] = starter::Item {
                flag: 0,
                id: item,
                count: 0,
                durability: (combat::integer(base, 19) + combat::integer(extension, 12))
                    .clamp(0, 65535) as u16,
            };
        }
        bag[pos].count = bag[pos]
            .count
            .checked_add(count)
            .filter(|v| *v <= 9999)
            .ok_or_else(|| anyhow::anyhow!("stack limit"))?;
        let weight = u32::from(catalog.bag_weight(&bag))
            + u32::from(
                catalog
                    .calculate(&session.character, &session.progress, &session.equipment)?
                    .weight,
            );
        anyhow::ensure!(
            weight <= u32::from(session.combat.max_weight),
            "weight limit"
        );
        tx.execute("INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(account,slot,inventory_slot) DO UPDATE SET item_id=excluded.item_id,durability=excluded.durability,count=excluded.count",params![account,session.character.slot,pos,item,bag[pos].durability,bag[pos].count])?;
        position = pos as u8;
        total = bag[pos].count;
        changed.push((pos, bag[pos]));
    }
    tx.commit()?;
    b.items.remove(index);
    if b.items.is_empty() {
        inner.bundles.remove(&id);
    }
    session.inventory = bag;
    session.coins = coins;
    let mut response = vec![0x26, 1, position];
    response.extend(item.to_le_bytes());
    response.extend(total.to_le_bytes());
    response.extend(coins.to_le_bytes());
    tracing::info!(%peer,bundle=id,item,count,coins,"loot pickup committed");
    drop(db);
    drop(inner);
    if item != GOLD {
        crate::unique_notice::announce(
            lobby,
            (&session.character.name, session.position.zone),
            item,
            "monster",
        );
    }
    Ok((response, changed))
}
fn pickup_routed(
    book: &Book,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    (peer, reach_squared): (SocketAddr, u64),
    id: u32,
    item: u32,
) -> anyhow::Result<Pickup> {
    if item == GOLD {
        return pickup(book, lobby, account, s, (peer, reach_squared), id, item);
    }
    let bot_party = lobby.social.lock().unwrap().bot_link.party_of(s.player_id);
    if let Some(party) = bot_party {
        return bot_party_pickup(
            book,
            lobby,
            s,
            (peer, reach_squared),
            id,
            item,
            (party, false),
        );
    }
    let owners = {
        let inner = book.inner.lock().unwrap();
        let bundle = inner
            .bundles
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("unknown bundle"))?;
        anyhow::ensure!(
            allowed_with_range(bundle, s, reach_squared),
            "loot ownership/range/life mismatch"
        );
        bundle.owners.clone()
    };
    let group = {
        let mut h = lobby.social.lock().unwrap();
        let Some(leader) = h
            .party(s.player_id)
            .filter(|leader| h.parties[leader].len() > 1)
        else {
            drop(h);
            return pickup(book, lobby, account, s, (peer, reach_squared), id, item);
        };
        let mut ids = h.group(s.player_id);
        let offset = *h.loot_rotation.entry(leader).or_default() % ids.len();
        ids.rotate_left(offset);
        ids.into_iter()
            .filter(|id| {
                owners
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&h.players[id].s.character.name))
            })
            .map(|id| (leader, id, h.players[&id].clone()))
            .collect::<Vec<_>>()
    };
    for (leader, target, mut player) in group {
        match pickup(
            book,
            lobby,
            &player.account,
            &mut player.s,
            (peer, reach_squared),
            id,
            item,
        ) {
            Ok((mut response, changed)) => {
                let mut h = lobby.social.lock().unwrap();
                if let Some(index) = h
                    .parties
                    .get(&leader)
                    .and_then(|ids| ids.iter().position(|id| *id == target))
                {
                    h.loot_rotation.insert(leader, index + 1);
                }
                let mut notice = vec![0x26, 3];
                notice.extend(id.to_le_bytes());
                notice.extend(item.to_le_bytes());
                crate::social::string(&mut notice, &player.s.character.name);
                let ids = h.group(s.player_id);
                h.send_many(&ids, &notice);
                if target == s.player_id {
                    *s = player.s;
                    return Ok((response, changed));
                }
                response[1] = 5;
                response.splice(2..2, id.to_le_bytes());
                h.send(target, response);
                if !changed.is_empty() {
                    h.send(target, inventory::count_packet(&changed));
                }
                if let Some(catalog) = &lobby.combat {
                    crate::durability::refresh(&mut player.s, catalog, lobby.skills.as_ref());
                    h.send(target, inventory::attributes(&player.s.combat, 2));
                }
                h.refresh.insert(target);
                return Ok((vec![0x26, 4], Vec::new()));
            }
            Err(error) => tracing::debug!(%error,target,"party loot recipient unavailable"),
        }
    }
    anyhow::bail!("no eligible party item recipient")
}

enum Member {
    Human(u16),
    Bot(u16),
}

/// The members of a bot party that may take an item of a box dropped at
/// `position` for `owners`, in rotation order (with their index there). With
/// `autoloot` only bots that are alive and out of events count, within the
/// autoloot reach instead of the click's.
fn rotation_order(
    hub: &crate::social::Hub,
    party: u32,
    owners: &[String],
    position: Position,
    autoloot: bool,
) -> Vec<(usize, Member)> {
    let mut members: Vec<(usize, Member)> = hub
        .bot_link
        .humans_of(party)
        .into_iter()
        .map(Member::Human)
        .chain(
            hub.bot_link
                .mates_of(party)
                .into_iter()
                .map(|(bot, _)| Member::Bot(bot)),
        )
        .enumerate()
        .collect();
    if members.is_empty() {
        return members;
    }
    let offset = hub.bot_link.rotation(party) % members.len();
    members.rotate_left(offset);
    members
        .into_iter()
        .filter(|(_, member)| match *member {
            Member::Human(target) => hub.players.get(&target).is_some_and(|p| {
                owners
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&p.s.character.name))
            }),
            Member::Bot(bot) => hub.hunters.get(&bot).is_some_and(|h| {
                if autoloot {
                    h.session.skills.hp > 0
                        && h.session.event_room == 0
                        && crate::social::near(h.session.position, position, AUTOLOOT_REACH_M)
                } else {
                    crate::social::near(h.session.position, position, 50)
                }
            }),
        })
        .collect()
}

/// An item of a box that belongs to a party of players and bots: the next
/// member in the rotation takes it (like a real party). A player gets it in
/// the bag; a bot takes it away (a natural bot puts it in its bag).
fn bot_party_pickup(
    book: &Book,
    lobby: &Lobby,
    s: &mut Session,
    (peer, reach_squared): (SocketAddr, u64),
    id: u32,
    item: u32,
    (party, autoloot): (u32, bool),
) -> anyhow::Result<Pickup> {
    let (owners, position) = {
        let inner = book.inner.lock().unwrap();
        let bundle = inner
            .bundles
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("unknown bundle"))?;
        anyhow::ensure!(
            allowed_with_range(bundle, s, reach_squared),
            "loot ownership/range/life mismatch"
        );
        (bundle.owners.clone(), bundle.position)
    };
    let order = {
        let h = lobby.social.lock().unwrap();
        anyhow::ensure!(
            !h.bot_link.humans_of(party).is_empty() || !h.bot_link.mates_of(party).is_empty(),
            "no party members"
        );
        rotation_order(&h, party, &owners, position, autoloot)
    };
    for (index, member) in order {
        match member {
            Member::Human(target) => {
                let Some(mut player) = lobby.social.lock().unwrap().players.get(&target).cloned()
                else {
                    continue;
                };
                // Bot autoloot never writes into a bag that a trade or a
                // shop or anvil window owns: the next member gets the item.
                if autoloot
                    && (crate::trade::busy(&lobby.social.lock().unwrap(), target)
                        || !inventory_available(lobby, &player.s))
                {
                    continue;
                }
                match pickup(
                    book,
                    lobby,
                    &player.account,
                    &mut player.s,
                    (peer, reach_squared),
                    id,
                    item,
                ) {
                    Ok((mut response, changed)) => {
                        let mut h = lobby.social.lock().unwrap();
                        h.bot_link.set_rotation(party, index + 1);
                        let mut notice = vec![0x26, 3];
                        notice.extend(id.to_le_bytes());
                        notice.extend(item.to_le_bytes());
                        crate::social::string(&mut notice, &player.s.character.name);
                        let mut ids = h.bot_link.humans_of(party);
                        ids.retain(|id| !autoloot || !crate::trade::busy(&h, *id));
                        h.send_many(&ids, &notice);
                        if target == s.player_id {
                            *s = player.s;
                            return Ok((response, changed));
                        }
                        h.refresh.insert(target);
                        response[1] = 5;
                        response.splice(2..2, id.to_le_bytes());
                        h.send(target, response);
                        if !changed.is_empty() {
                            h.send(target, inventory::count_packet(&changed));
                        }
                        if let Some(catalog) = &lobby.combat {
                            crate::durability::refresh(
                                &mut player.s,
                                catalog,
                                lobby.skills.as_ref(),
                            );
                            h.send(target, inventory::attributes(&player.s.combat, 2));
                        }
                        return Ok((vec![0x26, 4], Vec::new()));
                    }
                    Err(error) => {
                        tracing::debug!(%error,target,"bot party loot recipient unavailable");
                    }
                }
            }
            Member::Bot(bot) => {
                bot_takes(book, lobby, (party, index), bot, (id, item), autoloot)?;
                return Ok((vec![0x26, 4], Vec::new()));
            }
        }
    }
    anyhow::bail!("no eligible party item recipient")
}

/// A bot of `party` takes `item` of the box `id` away: a natural bot puts it
/// in its bag. `autoloot` is the bot's own pick-up, which does not disturb a
/// player in the middle of a trade and needs no visual walk to the box.
fn bot_takes(
    book: &Book,
    lobby: &Lobby,
    (party, index): (u32, usize),
    bot: u16,
    (id, item): (u32, u32),
    autoloot: bool,
) -> anyhow::Result<()> {
    let (count, position) = {
        let mut inner = book.inner.lock().unwrap();
        let Some(bundle) = inner.bundles.get_mut(&id) else {
            anyhow::bail!("unknown bundle");
        };
        let position = bundle.position;
        if autoloot {
            let hub = lobby.social.lock().unwrap();
            anyhow::ensure!(
                hub.bot_link.party_of_mate(bot) == Some(party)
                    && hub.hunters.get(&bot).is_some_and(|h| {
                        h.session.skills.hp > 0
                            && h.session.event_room == 0
                            && crate::social::near(h.session.position, position, AUTOLOOT_REACH_M)
                    }),
                "bot loot recipient left",
            );
        }
        let Some(at) = bundle.items.iter().position(|(i, c)| *i == item && *c > 0) else {
            anyhow::bail!("item no longer in bundle");
        };
        let (_, count) = bundle.items.remove(at);
        if bundle.items.is_empty() {
            inner.bundles.remove(&id);
        }
        (count, position)
    };
    let mut h = lobby.social.lock().unwrap();
    h.bot_link.set_rotation(party, index + 1);
    if !autoloot {
        h.hunter_pickups
            .insert(bot, (position, skills::now_ms() + 8_000));
    }
    let name = h
        .hunters
        .get(&bot)
        .map(|b| b.session.character.name.clone())
        .unwrap_or_default();
    let mut notice = vec![0x26, 3];
    notice.extend(id.to_le_bytes());
    notice.extend(item.to_le_bytes());
    crate::social::string(&mut notice, &name);
    let mut ids = h.bot_link.humans_of(party);
    ids.retain(|id| !autoloot || !crate::trade::busy(&h, *id));
    h.send_many(&ids, &notice);
    drop(h);
    if let Some(world) = &lobby.monsters {
        world.give_natural_loot(bot, vec![(item, count)]);
    }
    Ok(())
}

pub(crate) async fn handle(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    p: &[u8],
) {
    let Some(book) = lobby.monsters.as_ref().and_then(|w| w.loot.as_ref()) else {
        return;
    };
    if p.len() < 5 {
        return;
    }
    let id = u32::from_le_bytes(p[1..5].try_into().unwrap());
    if p[0] == 0x24 {
        let mut response = vec![0x24];
        {
            let inner = book.inner.lock().unwrap();
            let Some(b) = inner.bundles.get(&id).filter(|b| allowed(b, session)) else {
                return;
            };
            for index in 0..6 {
                let (item, count) = b.items.get(index).copied().unwrap_or_default();
                response.extend(item.to_le_bytes());
                response.extend(count.to_le_bytes());
            }
        }
        super::send_response(sock, peer, &None, &response, "LOOT_OPEN").await;
        return;
    }
    if p.len() != 9 {
        return;
    }
    let item = u32::from_le_bytes(p[5..9].try_into().unwrap());
    let result = pickup_routed(
        book,
        lobby,
        account,
        session,
        (peer, NORMAL_REACH_SQUARED),
        id,
        item,
    );
    match result {
        Ok((response, changed)) => {
            super::send_response(sock, peer, &None, &response, "LOOT_GET").await;
            if !changed.is_empty() {
                super::send_response(
                    sock,
                    peer,
                    &None,
                    &inventory::count_packet(&changed),
                    "LOOT_ITEMS",
                )
                .await;
            }
            if let Some(c) = lobby.combat.as_ref() {
                crate::durability::refresh(session, c, lobby.skills.as_ref());
                crate::durability::attributes(sock, peer, session).await;
            }
        }
        Err(e) => {
            tracing::info!(%peer,%e,"loot refused");
            // With every bag slot occupied, the client's generic failure can
            // write through a stale loot slot. Result 7 reports a full bag safely.
            let status = if session.inventory.iter().all(|slot| slot.id != 0) {
                7
            } else {
                0
            };
            super::send_response(sock, peer, &None, &[0x26, status], "LOOT_FAILED").await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_wolf_group_accepts_all_four_plus_eight_weapons_without_filtering_the_staff() {
        let Some((lobby, s)) = crate::world_service_tests::setup() else {
            return;
        };
        let ids = [125310048u32, 160100048, 180110508, 140210048];
        let prototypes = [500u16, 501, 502, 550, 551, 552];
        {
            let db = lobby.db.lock().unwrap();
            for proto in prototypes {
                db.execute(
                    "INSERT INTO world_monster_loot VALUES (?1,0,?1)",
                    rusqlite::params![proto],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO world_drop_rules VALUES (?1,0,180,1000)",
                    rusqlite::params![proto],
                )
                .unwrap();
            }
            // Only the source entries relevant to this regression; other entries
            // retain empty probability so this is not a replacement loot table.
            for slot in 0..30 {
                let item = match slot {
                    0 => ids[0],
                    1 => ids[1],
                    2 => ids[2],
                    3 | 4 => ids[3],
                    _ => 0,
                };
                db.execute(
                    "INSERT INTO world_drop_groups VALUES (180,?1,?2)",
                    rusqlite::params![slot, item],
                )
                .unwrap();
            }
        }
        let book = Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        assert!(ids.iter().all(|id| book.valid.contains(id)));
        book.inner.lock().unwrap().rng = 1234567;
        let mut counts = HashMap::<u32, u32>::new();
        for n in 0..60000 {
            if let Some(packet) =
                book.create(prototypes[n % 6], 12000, s.position, &s.character.name)
            {
                let bundle = u32::from_le_bytes(packet[3..7].try_into().unwrap());
                for (id, _) in book
                    .inner
                    .lock()
                    .unwrap()
                    .bundles
                    .remove(&bundle)
                    .unwrap()
                    .items
                {
                    *counts.entry(id).or_default() += 1;
                }
            }
        }
        for id in ids {
            assert!(
                counts[&id] > 100 && counts[&id] < 600,
                "valid native drop {id}: {}",
                counts[&id]
            );
        }
        assert!(
            counts[&ids[3]] > counts[&ids[0]] && counts[&ids[3]] > counts[&ids[2]],
            "Maul has two group entries"
        );
    }
    #[tokio::test]
    async fn autoloot_toggles_and_keeps_ownership_range_capacity_and_single_pickup() {
        let Some((mut lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let book = std::sync::Arc::new(
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap(),
        );
        let mut world = crate::monsters::World::load(&reko_common::game_dir()).unwrap();
        world.loot = Some(book.clone());
        lobby.monsters = Some(std::sync::Arc::new(world));
        {
            let mut inner = book.inner.lock().unwrap();
            for (id, owner, offset, item) in [
                (1, s.character.name.as_str(), 0, 389014000),
                (2, "SomeoneElse", 0, 389014000),
                (3, s.character.name.as_str(), 1000, 389014000),
                (5, s.character.name.as_str(), 600, 389014000),
                (6, s.character.name.as_str(), 601, 389014000),
                (7, "SomeoneElse", 300, 389014000),
            ] {
                let mut position = s.position;
                position.x += offset;
                inner.bundles.insert(
                    id,
                    Bundle {
                        owners: vec![owner.into()],
                        position,
                        items: vec![(item, 1)],
                    },
                );
            }
            let distant = inner.bundles[&5].position;
            inner.bundles.insert(
                8,
                Bundle {
                    owners: vec![s.character.name.clone(), "PartyMate".into()],
                    position: distant,
                    items: vec![(389014000, 1)],
                },
            );
            inner.bundles.insert(
                9,
                Bundle {
                    owners: vec![s.character.name.clone()],
                    position: crate::movement::Position {
                        zone: s.position.zone.wrapping_add(1),
                        ..distant
                    },
                    items: vec![(389014000, 1)],
                },
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        auto_tick(&mut socket, peer, &lobby, "test", &mut s, 1000).await;
        assert!(s.inventory.iter().all(|i| i.id == 0));
        let remote_peer = "192.0.2.1:1234".parse().unwrap();
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "test",
                &mut s,
                (remote_peer, NORMAL_REACH_SQUARED),
                5,
                389014000
            )
            .is_err()
        );
        let reply = command(&mut s, b"/autoloot").unwrap();
        assert!(reply.ends_with(b"Auto Loot enabled."));
        auto_tick(&mut socket, remote_peer, &lobby, "test", &mut s, 1000).await;
        assert_eq!(s.inventory[0].id, 389014000);
        auto_tick(&mut socket, remote_peer, &lobby, "test", &mut s, 2000).await;
        assert_eq!(s.inventory[0].count, 3);
        {
            let inner = book.inner.lock().unwrap();
            for id in [1, 5, 8] {
                assert!(!inner.bundles.contains_key(&id));
            }
            for id in [2, 3, 6, 7, 9] {
                assert_eq!(inner.bundles[&id].items[0].1, 1);
            }
        }
        command(&mut s, b"autoloot off");
        assert!(s.autoloot.is_none());
        command(&mut s, b"autoloot on extra");
        assert!(s.autoloot.is_none());
        {
            let db = lobby.db.lock().unwrap();
            db.execute("DELETE FROM character_inventory", []).unwrap();
            for pos in 0..28 {
                db.execute(
                    "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,?1,110110001,4000,1)",
                    [pos],
                )
                .unwrap();
            }
            s.inventory = starter::inventory(&db, "test", 0).unwrap();
            book.inner.lock().unwrap().bundles.insert(
                4,
                Bundle {
                    owners: vec![s.character.name.clone()],
                    position: s.position,
                    items: vec![(389014000, 1)],
                },
            );
        }
        command(&mut s, b"/autoloot on");
        auto_tick(&mut socket, peer, &lobby, "test", &mut s, 3000).await;
        assert_eq!(book.inner.lock().unwrap().bundles[&4].items[0].1, 1);
        assert!(s.inventory.iter().all(|i| i.id == 110110001));

        // Manual coin pickup after another player or Auto Loot took the gold.
        use tokio::io::AsyncReadExt;
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        let mut stale_gold = vec![0x26];
        stale_gold.extend(4u32.to_le_bytes());
        stale_gold.extend(GOLD.to_le_bytes());
        let coins = s.coins;
        for (status, first_slot) in [(7, s.inventory[0]), (0, starter::Item::default())] {
            s.inventory[0] = first_slot;
            handle(&mut socket, peer, &lobby, "test", &mut s, &stale_gold).await;
            let mut frame = [0; 8];
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                client.read_exact(&mut frame),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(frame, [0xaa, 0x55, 2, 0, 0x26, status, 0x55, 0xaa]);
            assert_eq!(s.coins, coins);
            assert_eq!(s.inventory[0], first_slot);
            assert_eq!(book.inner.lock().unwrap().bundles[&4].items[0].1, 1);
        }
    }
    #[test]
    fn caitharos_key_belongs_to_the_clan_chief_without_party_rotation() {
        let Some((lobby, mut chief)) = crate::world_service_tests::setup() else {
            return;
        };
        let mut member = crate::social::tests::player(&lobby, "TrialMate", 1, 80);
        {
            let db = lobby.db.lock().unwrap();
            db.execute_batch(
                "INSERT INTO clans VALUES (1,'KeyClan',1);
                INSERT INTO clan_members VALUES ('test',0,1,1),('TrialMate',0,1,4);
                INSERT INTO world_monster_loot VALUES (2690,0,2690);
                INSERT INTO world_drop_rules VALUES (2690,2,910045000,10000);",
            )
            .unwrap();
        }
        chief.position.zone = 54;
        member.position = chief.position;
        crate::social::synchronize(&lobby, "test", &mut chief);
        crate::social::synchronize(&lobby, "TrialMate", &mut member);
        lobby
            .social
            .lock()
            .unwrap()
            .parties
            .insert(member.player_id, vec![member.player_id, chief.player_id]);
        let mut book =
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        book.social = Some(lobby.social.clone());
        let p = book
            .create(2690, 12000, chief.position, &member.character.name)
            .unwrap();
        let id = u32::from_le_bytes(p[3..7].try_into().unwrap());
        assert!(book.visible(id, &chief.character.name));
        assert!(!book.visible(id, &member.character.name));
        let peer = "127.0.0.1:1".parse().unwrap();
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "TrialMate",
                &mut member,
                (peer, NORMAL_REACH_SQUARED),
                id,
                910045000
            )
            .is_err()
        );
        pickup_routed(
            &book,
            &lobby,
            "test",
            &mut chief,
            (peer, NORMAL_REACH_SQUARED),
            id,
            910045000,
        )
        .unwrap();
        assert_eq!(chief.inventory[0].id, 910045000);
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "test",
                &mut chief,
                (peer, NORMAL_REACH_SQUARED),
                id,
                910045000
            )
            .is_err()
        );
    }
    /// Items of the test kind in a player's bag.
    fn held(player: &Session) -> u32 {
        player
            .inventory
            .iter()
            .filter(|i| i.id == 389014000)
            .map(|i| u32::from(i.count))
            .sum()
    }

    /// A player and a bot of one party, with a box of coins and `extra`
    /// more items of the same kind, dropped for the player.
    fn autoloot_scene(bot_distance: u16, extra: usize) -> Option<(Lobby, Session, Book, u32, u16)> {
        let (lobby, mut player) = crate::world_service_tests::setup()?;
        crate::social::synchronize(&lobby, "test", &mut player);
        let mut bot_session = crate::social::tests::player(&lobby, "AutoLootBot", 1, 80);
        let at = player.position;
        bot_session.position = Position {
            x: at.x + bot_distance,
            ..at
        };
        let bot = crate::bots::NATURAL_FIRST;
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.hunters.insert(
                bot,
                crate::hunt_bot::Hunter {
                    session: bot_session,
                },
            );
            hub.bot_link
                .bot_party_for_test(player.player_id, 1, vec![(bot, 80)]);
        }
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_monster_loot VALUES (100,1000,1)", [])
                .unwrap();
            db.execute(
                "INSERT INTO world_drop_rules VALUES(1,2,389014000,10000)",
                [],
            )
            .unwrap();
        }
        let mut book =
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        book.social = Some(lobby.social.clone());
        let packet = book.create(100, 12000, at, &player.character.name).unwrap();
        let id = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        for _ in 0..extra {
            book.inner
                .lock()
                .unwrap()
                .bundles
                .get_mut(&id)
                .unwrap()
                .items
                .push((389014000, 1));
        }
        Some((lobby, player, book, id, bot))
    }

    #[test]
    fn a_party_with_a_bot_is_looted_at_once_through_the_rotation_and_the_coin_split() {
        // The bot stands 55 m away, beyond a click's reach but within autoloot.
        let Some((lobby, mut player, book, id, _bot)) = autoloot_scene(550, 2) else {
            return;
        };
        let coins = player.coins;
        let bag = held(&player);
        book.collect_bot_party_boxes(&lobby, skills::now_ms());
        assert!(
            !book.inner.lock().unwrap().bundles.contains_key(&id),
            "no box is left waiting"
        );
        crate::social::synchronize(&lobby, "test", &mut player);
        assert!(player.coins > coins, "the coins are split at once");
        // Three items rotate player, bot, player: the player holds two.
        assert_eq!(held(&player), bag + 2);
        let hub = lobby.social.lock().unwrap();
        assert_eq!(hub.bot_link.rotation(1), 1, "player, bot, player");
        assert_eq!(hub.nat_coins.len(), 1, "the natural bot is paid by name");
        assert!(hub.hunter_pickups.is_empty(), "no walk to the box");
    }

    #[test]
    fn a_bot_out_of_autoloot_reach_is_skipped_and_the_player_gets_everything() {
        let Some((lobby, mut player, book, id, _bot)) = autoloot_scene(700, 1) else {
            return;
        };
        let bag = held(&player);
        book.collect_bot_party_boxes(&lobby, skills::now_ms());
        assert!(!book.inner.lock().unwrap().bundles.contains_key(&id));
        crate::social::synchronize(&lobby, "test", &mut player);
        assert_eq!(held(&player), bag + 2, "both items to the player");
        assert!(lobby.social.lock().unwrap().nat_coins.is_empty());
    }

    #[test]
    fn a_trading_player_is_skipped_per_item_and_coins_wait_with_a_growing_backoff() {
        let Some((lobby, mut player, book, id, _bot)) = autoloot_scene(100, 1) else {
            return;
        };
        let outsider = crate::social::tests::player(&lobby, "AutoLootOutsider", 1, 80);
        {
            let mut hub = lobby.social.lock().unwrap();
            crate::trade::start_for_test(&mut hub, outsider.player_id, player.player_id);
        }
        let now = skills::now_ms();
        book.collect_bot_party_boxes(&lobby, now);
        {
            // The bot takes both items, the player's bag and wallet are untouched.
            let inner = book.inner.lock().unwrap();
            let items = &inner.bundles[&id].items;
            assert_eq!(items.len(), 1, "only the coins wait");
            assert_eq!(items[0].0, GOLD);
        }
        // A pass that takes nothing backs the retry off, and grows.
        let retry = |book: &Book| book.inner.lock().unwrap().party_boxes[0].retry_at;
        let t1 = now + 1_000;
        book.collect_bot_party_boxes(&lobby, t1);
        let first = retry(&book);
        assert!(first >= t1 + 5_000);
        book.collect_bot_party_boxes(&lobby, t1 + 1_000);
        assert_eq!(retry(&book), first, "no retry before the backoff ends");
        book.collect_bot_party_boxes(&lobby, first);
        assert!(retry(&book) >= first + 10_000, "the wait doubles");
        lobby.social.lock().unwrap().exchanges.clear();
        let later = retry(&book);
        book.collect_bot_party_boxes(&lobby, later);
        assert!(
            !book.inner.lock().unwrap().bundles.contains_key(&id),
            "the coins are split once the trade ends"
        );
        crate::social::synchronize(&lobby, "test", &mut player);
    }

    #[test]
    fn a_box_whose_bots_left_is_an_ordinary_box_and_other_boxes_are_untouched() {
        let Some((lobby, mut player, book, id, _bot)) = autoloot_scene(100, 1) else {
            return;
        };
        lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .bot_party_for_test(player.player_id, 1, Vec::new());
        book.collect_bot_party_boxes(&lobby, skills::now_ms());
        assert_eq!(book.inner.lock().unwrap().bundles[&id].items.len(), 3);
        assert!(book.inner.lock().unwrap().party_boxes.is_empty());
        // A box of a player without a bot party is never touched.
        lobby
            .social
            .lock()
            .unwrap()
            .bot_link
            .leave(player.player_id);
        let packet = book
            .create(100, 12000, player.position, &player.character.name)
            .unwrap();
        let own = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        book.collect_bot_party_boxes(&lobby, skills::now_ms());
        assert!(book.inner.lock().unwrap().bundles.contains_key(&own));
        crate::social::synchronize(&lobby, "test", &mut player);
    }

    #[test]
    fn bot_party_coins_split_by_level_over_players_and_bots_like_a_real_party() {
        let Some((lobby, mut a)) = crate::world_service_tests::setup() else {
            return;
        };
        crate::social::synchronize(&lobby, "test", &mut a);
        let mut b = crate::social::tests::player(&lobby, "CoinMate", 1, 80);
        let natural = crate::bots::NATURAL_FIRST + 3;
        let seeded = crate::bots::NATURAL_FIRST - 5;
        let natural_session = crate::social::tests::player(&lobby, "CoinNatural", 1, 80);
        let seeded_session = crate::social::tests::player(&lobby, "CoinSeeded", 1, 80);
        {
            let mut hub = lobby.social.lock().unwrap();
            for (id, mut session) in [(natural, natural_session), (seeded, seeded_session)] {
                session.position = a.position;
                hub.hunters.insert(id, crate::hunt_bot::Hunter { session });
            }
            hub.bot_link
                .bot_party_for_test(a.player_id, 1, vec![(natural, 80), (seeded, 80)]);
            hub.bot_link.join_for_test(b.player_id, 1);
        }
        let level = lobby.social.lock().unwrap().players[&a.player_id]
            .s
            .progress
            .level;
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_monster_loot VALUES (100,1000,1)", [])
                .unwrap();
            db.execute(
                "INSERT INTO world_drop_rules VALUES(1,2,389014000,10000)",
                [],
            )
            .unwrap();
        }
        let mut book =
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        book.social = Some(lobby.social.clone());
        let packet = book
            .create(100, 12000, a.position, &a.character.name)
            .unwrap();
        let id = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        assert!(
            book.visible(id, &b.character.name),
            "the second player owns it"
        );
        let count = u32::from(book.inner.lock().unwrap().bundles[&id].items[0].1);
        let peer = "127.0.0.1:1".parse().unwrap();
        let before = a.coins;
        pickup_routed(
            &book,
            &lobby,
            "test",
            &mut a,
            (peer, NORMAL_REACH_SQUARED),
            id,
            GOLD,
        )
        .unwrap();
        // Two players and two bots: each share is level / total of the coins.
        let total = u32::from(level) + 80 + 80 + 80;
        assert_eq!(a.coins - before, count * u32::from(level) / total);
        crate::social::synchronize(&lobby, "CoinMate", &mut b);
        assert_eq!(b.coins - 1_000_000, count * 80 / total, "the second player");
        let hub = lobby.social.lock().unwrap();
        assert_eq!(
            hub.nat_coins,
            vec![("CoinNatural".to_string(), count * 80 / total)],
            "a natural bot is paid by name, a seeded bot's share is dropped"
        );
    }
    #[test]
    fn a_bot_party_box_rotates_between_its_players_and_bots_and_excludes_outsiders() {
        let Some((lobby, mut a)) = crate::world_service_tests::setup() else {
            return;
        };
        crate::social::synchronize(&lobby, "test", &mut a);
        let mut outsider = crate::social::tests::player(&lobby, "LootOutsider", 1, 80);
        let bot = crate::bots::NATURAL_FIRST + 3;
        let bot_session = crate::social::tests::player(&lobby, "RotBot", 1, 80);
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.hunters.insert(
                bot,
                crate::hunt_bot::Hunter {
                    session: bot_session,
                },
            );
            hub.hunters.get_mut(&bot).unwrap().session.position = a.position;
            hub.bot_link
                .bot_party_for_test(a.player_id, 1, vec![(bot, 80)]);
        }
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_monster_loot VALUES (100,1000,1)", [])
                .unwrap();
            db.execute(
                "INSERT INTO world_drop_rules VALUES(1,2,389014000,10000)",
                [],
            )
            .unwrap();
        }
        let mut book =
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        book.social = Some(lobby.social.clone());
        let packet = book
            .create(100, 12000, a.position, &a.character.name)
            .unwrap();
        let id = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        assert!(book.visible(id, &a.character.name));
        assert!(!book.visible(id, &outsider.character.name), "no outsider");
        book.inner
            .lock()
            .unwrap()
            .bundles
            .get_mut(&id)
            .unwrap()
            .items
            .push((389014000, 1));
        let peer = "127.0.0.1:1".parse().unwrap();
        let take = |a: &mut Session| {
            pickup_routed(
                &book,
                &lobby,
                "test",
                a,
                (peer, NORMAL_REACH_SQUARED),
                id,
                389014000,
            )
        };
        let items = |book: &Book| {
            book.inner.lock().unwrap().bundles[&id]
                .items
                .iter()
                .filter(|i| i.0 == 389014000)
                .count()
        };
        assert_eq!(items(&book), 2);
        take(&mut a).unwrap();
        assert_eq!(items(&book), 1, "the player takes the first");
        assert_eq!(lobby.social.lock().unwrap().bot_link.rotation(1), 1);
        let bag = a.inventory.iter().filter(|i| i.id == 389014000).count();
        take(&mut a).unwrap();
        assert_eq!(
            a.inventory.iter().filter(|i| i.id == 389014000).count(),
            bag,
            "the second goes to the bot, not the bag"
        );
        let hub = lobby.social.lock().unwrap();
        assert!(hub.hunter_pickups.contains_key(&bot), "the bot picked up");
        assert_eq!(hub.bot_link.rotation(1), 2);
        drop(hub);
        assert_eq!(items(&book), 0);
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "LootOutsider",
                &mut outsider,
                (peer, NORMAL_REACH_SQUARED),
                id,
                389014000
            )
            .is_err()
        );
    }
    #[test]
    fn party_loot_is_owned_atomic_level_weighted_and_rotates_items_without_touching_solo_rules() {
        let Some((lobby, mut a)) = crate::world_service_tests::setup() else {
            return;
        };
        crate::social::synchronize(&lobby, "test", &mut a);
        let mut b = crate::social::tests::player(&lobby, "LootMate", 1, 80);
        let mut outsider = crate::social::tests::player(&lobby, "LootOutsider", 1, 80);
        lobby
            .social
            .lock()
            .unwrap()
            .parties
            .insert(a.player_id, vec![a.player_id, b.player_id]);
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_monster_loot VALUES (100,1000,1)", [])
                .unwrap();
            db.execute(
                "INSERT INTO world_drop_rules VALUES(1,2,389014000,10000)",
                [],
            )
            .unwrap();
        }
        let mut book =
            Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        book.social = Some(lobby.social.clone());
        let packet = book
            .create(100, 12000, a.position, &a.character.name)
            .unwrap();
        let id = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        assert!(book.visible(id, &b.character.name));
        assert!(!book.visible(id, &outsider.character.name));
        let count = book.inner.lock().unwrap().bundles[&id].items[0].1;
        let peer = "127.0.0.1:1".parse().unwrap();
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "LootOutsider",
                &mut outsider,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        lobby.db.lock().unwrap().execute_batch("CREATE TRIGGER fail_party_coin BEFORE UPDATE ON character_wallets WHEN NEW.account='LootMate' BEGIN SELECT RAISE(ABORT,'test');END;").unwrap();
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "test",
                &mut a,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        assert_eq!(
            starter::coins(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
            1000000
        );
        assert_eq!(book.inner.lock().unwrap().bundles[&id].items[0].1, count);
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_party_coin;")
            .unwrap();
        pickup_routed(
            &book,
            &lobby,
            "test",
            &mut a,
            (peer, NORMAL_REACH_SQUARED),
            id,
            GOLD,
        )
        .unwrap();
        crate::social::synchronize(&lobby, "LootMate", &mut b);
        assert_eq!(a.coins, 1000000 + u32::from(count) / 2);
        assert_eq!(b.coins, a.coins);
        pickup_routed(
            &book,
            &lobby,
            "test",
            &mut a,
            (peer, NORMAL_REACH_SQUARED),
            id,
            389014000,
        )
        .unwrap();
        assert_eq!(a.inventory[0].id, 389014000);
        let packet = book
            .create(100, 12000, a.position, &a.character.name)
            .unwrap();
        let next = u32::from_le_bytes(packet[3..7].try_into().unwrap());
        book.inner
            .lock()
            .unwrap()
            .bundles
            .get_mut(&next)
            .unwrap()
            .position
            .x += 600;
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "test",
                &mut a,
                (peer, NORMAL_REACH_SQUARED),
                next,
                389014000
            )
            .is_err()
        );
        let (reply, _) = pickup_routed(
            &book,
            &lobby,
            "test",
            &mut a,
            (peer, AUTOLOOT_REACH_SQUARED),
            next,
            389014000,
        )
        .unwrap();
        assert_eq!(reply, [0x26, 4]);
        crate::social::synchronize(&lobby, "LootMate", &mut b);
        assert_eq!(b.inventory[0].id, 389014000);
        assert_eq!(a.inventory[0].count, 1);
        assert!(
            pickup_routed(
                &book,
                &lobby,
                "LootMate",
                &mut b,
                (peer, NORMAL_REACH_SQUARED),
                next,
                389014000
            )
            .is_err()
        );
    }

    #[test]
    fn permanent_costume_noah_bonus_is_pickup_only_and_never_replayed() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        s.costumes = [
            starter::Item {
                flag: 0,
                id: 508013321,
                durability: 3000,
                count: 1,
            },
            starter::Item {
                flag: 0,
                id: 508011444,
                durability: 3000,
                count: 1,
            },
        ];
        lobby
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO world_monster_loot VALUES(100,1000,0)", [])
            .unwrap();
        let book = Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        let notification = book
            .create(100, 12000, s.position, &s.character.name)
            .unwrap();
        let id = u32::from_le_bytes(notification[3..7].try_into().unwrap());
        let base = book.inner.lock().unwrap().bundles[&id].items[0].1;
        let expected = u32::from(base) * 109 / 100;
        let peer = "127.0.0.1:1".parse().unwrap();
        let (reply, _) = pickup(
            &book,
            &lobby,
            "test",
            &mut s,
            (peer, NORMAL_REACH_SQUARED),
            id,
            GOLD,
        )
        .unwrap();
        assert_eq!(s.coins, 1000000 + expected);
        assert_eq!(
            u16::from_le_bytes(reply[7..9].try_into().unwrap()) as u32,
            expected
        );
        assert_eq!(
            starter::coins(&lobby.db.lock().unwrap(), "test", 0).unwrap(),
            s.coins
        );
        assert!(
            pickup(
                &book,
                &lobby,
                "test",
                &mut s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        assert_eq!(s.coins, 1000000 + expected);
    }
    #[test]
    fn independent_drop_rolls_atomic_pickup_ownership_and_replay() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        {
            let db = lobby.db.lock().unwrap();
            db.execute("INSERT INTO world_monster_loot VALUES (100,1000,1)", [])
                .unwrap();
            db.execute(
                "INSERT INTO world_drop_rules VALUES (1,2,389014000,10000),(1,3,389020000,0)",
                [],
            )
            .unwrap();
        }
        let book = Book::load(&lobby.db.lock().unwrap(), lobby.combat.as_ref().unwrap()).unwrap();
        let notification = book
            .create(100, 12000, s.position, &s.character.name)
            .unwrap();
        assert_eq!(notification.len(), 7);
        let id = u32::from_le_bytes(notification[3..7].try_into().unwrap());
        let money = book.inner.lock().unwrap().bundles[&id].items[0].1;
        assert!((700..=1000).contains(&money));
        assert_eq!(book.inner.lock().unwrap().bundles[&id].items.len(), 2);
        let peer = "127.0.0.1:1".parse().unwrap();
        s.character.name = "Thief".into();
        assert!(
            pickup(
                &book,
                &lobby,
                "test",
                &mut s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        s.character.name = "ServiceTest".into();
        s.position.x += 200;
        assert!(
            pickup(
                &book,
                &lobby,
                "test",
                &mut s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        s.position.x -= 200;
        let (reply, _) = pickup(
            &book,
            &lobby,
            "test",
            &mut s,
            (peer, NORMAL_REACH_SQUARED),
            id,
            GOLD,
        )
        .unwrap();
        assert_eq!(reply.len(), 13);
        assert_eq!(s.coins, 1000000 + u32::from(money));
        assert!(
            pickup(
                &book,
                &lobby,
                "test",
                &mut s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                GOLD
            )
            .is_err()
        );
        {
            let db = lobby.db.lock().unwrap();
            for pos in 0..28 {
                db.execute(
                    "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,?1,110110001,4000,1)",
                    [pos],
                )
                .unwrap();
            }
        }
        assert!(
            pickup(
                &book,
                &lobby,
                "test",
                &mut s,
                (peer, NORMAL_REACH_SQUARED),
                id,
                389014000
            )
            .is_err()
        );
        assert_eq!(
            book.inner.lock().unwrap().bundles[&id].items,
            vec![(389014000, 1)]
        );
        lobby
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM character_inventory WHERE inventory_slot=0", [])
            .unwrap();
        let (reply, _) = pickup(
            &book,
            &lobby,
            "test",
            &mut s,
            (peer, NORMAL_REACH_SQUARED),
            id,
            389014000,
        )
        .unwrap();
        assert_eq!(reply.len(), 13);
        assert!(!book.visible(id, &s.character.name));
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[0].id,
            389014000
        );
    }
}
