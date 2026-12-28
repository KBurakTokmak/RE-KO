//! Natural bots (part of `hunt_bot`): server-only characters that live like a
//! new player. They start at level 1 with the ordinary starter kit and Noah,
//! and have only what they earn: experience by the player rules (damage share,
//! level penalty, party split, server rate), loot and Noah from the real drop
//! tables, the player's death experience loss, and gear they loot and are
//! allowed to wear. Level, experience, Noah, bag and worn items are kept in
//! the runtime tables `natural_bots` and `natural_bot_items` (never part of
//! the world template). They share the movement, combat, party and support
//! code of the seeded hunters in `hunt_bot.rs`; the differences live here.
//!
//! The economy (shops, inn, upgrades, stalls) is in `hunt_economy.rs`; clans and
//! chat (later tiers) hook into the `nat_bench` identities.
use super::*;
use crate::combat::integer;
use crate::loot::GOLD;
use crate::monsters::{NaturalCredit, NaturalLoot};
use crate::starter::Item;
use rusqlite::params;

/// Share of a party fight's swings a priest with Malice casts it on instead.
const MALICE_PERCENT: u64 = 15;
pub(super) const SQL: &str = include_str!("hunt_natural.sql");
/// Slots of the inn (8 pages of 24), as the real inn.
pub(super) const INN_SLOTS: usize = 192;
/// Level cap of a natural bot (the level table has 80 rows).
pub(super) const MAX_LEVEL: u8 = 80;
pub(crate) const DAY_MS: u64 = 86_400_000;
/// A natural bot plays this many hours a day at most (random per bot and day).
/// The budget is also a window of the bot's own day: it plays only in the first
/// that many hours after its day starts (`day_offset`), and rests, standing as
/// an AFK merchant when it has goods, until its next day. With more accounts
/// than online places a bot is often benched, so a played-hours counter alone
/// would never run out and nobody would ever stand at a stall.
/// The breaks between its 3 to 4 sessions fall inside the window; the rest
/// of the day (7 to 9 h) is its rest.
pub(crate) const BUDGET_HOURS: [u64; 2] = [15, 17];
/// Minutes of one login session (it ends earlier when the day's budget does).
pub(crate) const SESSION_MINUTES: [u64; 2] = [180, 360];
/// Minutes between two sessions of one day.
const RELOGIN_MINUTES: [u64; 2] = [10, 30];
/// A bot whose budget is spent comes back at the start of its own next day,
/// plus up to this many minutes.
pub(crate) const NEXT_DAY_JITTER_MINUTES: u64 = 30;

/// Less play time than this left in a day is no session: the bot rests.
pub(super) const MIN_SESSION_MS: u64 = 10 * 60_000;

#[cfg(test)]
thread_local! {
    /// Tests build bots at arbitrary clock times, where the name-hash day
    /// offset would put some of them outside their play window at random:
    /// the window is ignored unless a test turns it on (`use_play_window`).
    pub(crate) static WINDOW_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Whether the play window is ignored (tests only, see `WINDOW_OFF`).
pub(super) fn window_off() -> bool {
    #[cfg(test)]
    if WINDOW_OFF.with(std::cell::Cell::get) {
        return true;
    }
    false
}

/// Whether a bot whose own day starts at `offset` may begin a day of play at
/// `now`: its day has run less than the shortest budget, less a session.
pub(super) fn window_open_for_new_day(offset: u64, now: u64) -> bool {
    window_off() || (now + offset) % DAY_MS + MIN_SESSION_MS <= BUDGET_HOURS[0] * 3_600_000
}

/// Turns the play window on for the calling test thread (see `WINDOW_OFF`).
#[cfg(test)]
pub(crate) fn use_play_window() {
    WINDOW_OFF.with(|w| w.set(false));
}

/// The offset of a bot's day from the UTC day (ms, below `DAY_MS`): a stable
/// hash of its name (FNV-1a, then an avalanche step), so the bots' days start
/// spread evenly over the 24 hours and never change between runs.
pub(crate) fn day_offset(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.to_ascii_lowercase().bytes() {
        h = (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    h % DAY_MS
}
/// Share of the area changes of a homeland bot that go to Moradon through the gate first.
const TRIP_PERCENT: u64 = 6;
/// Minutes such a bot stays in Moradon.
const TRIP_MINUTES: [u64; 2] = [1, 2];
/// Level a bot may take a Moradon trip from (a homeland needs 25).
const TRIP_FROM_LEVEL: u8 = 25;
/// Used bag slots from which a bot walks to a town to sell.
const CROWDED: usize = 24;
/// Size of the parties natural bots form when their level has party-only
/// spots (`Area::min_party`, 4 from level 40 on, 6 at the top); the other
/// parties follow `party_size`. The smallest size rolled is the party the
/// level's spots need (`Config::party_need`).
pub(super) const BIG_PARTY: [usize; 2] = [4, 8];
/// How long a regrouping party waits for its last member (ms).
const REGROUP_WAIT_MS: u64 = 15 * 60_000;
/// Minutes between two looks at whether a shop sells gear it would wear.
const GEAR_CHECK_MINUTES: u64 = 15;
/// Minutes a bot stays where it arrived before it considers another zone.
pub(super) const ZONE_STAY_MINUTES: u64 = 45;
/// Deaths in one spot after which a bot stays away until it has earned the
/// experience those deaths cost back.
const BAN_DEATHS: u8 = 2;
/// A death that costs no experience (below level 6) still counts; its spot
/// reopens after the bot earns a fifth of the level's experience (at least this
/// much).
const FREE_DEATH_RECOVERY: u64 = 5;
const MIN_FREE_RECOVERY: u64 = 50;
/// Spawns a bot keeps busy: kills take seconds and respawns half a minute, so
/// one monster each leaves most of them waiting.
const MOBS_PER_BOT: f64 = 3.0;
/// Monsters a spot needs for each group hunting it (owner rule): an empty
/// spot takes any one group, a party of eight on five monsters included (the
/// spots are made for that; a hard spot may need only three), and a second
/// group only joins a spot of six monsters or more.
pub(super) const MOBS_PER_GROUP: u32 = 3;

/// Whether a spot of `mobs` monsters (0: unknown) with `groups` hunting
/// groups on it admits one more group.
fn spot_fits(mobs: u32, groups: usize) -> bool {
    mobs == 0 || groups == 0 || mobs as usize >= (groups + 1) * MOBS_PER_GROUP as usize
}
/// Owner target share (percent) of the natural bots per job: warrior, rogue,
/// mage, priest. A new character takes the job furthest below it.
const JOB_TARGET: [i64; 4] = [25, 33, 23, 19];

/// The jobs (1 warrior .. 4 priest), the one whose share of `counts` (natural
/// bots per job, logged in or not) is furthest below `JOB_TARGET` first; equal
/// shortfalls are ordered by `jitter`.
fn jobs_by_shortfall(counts: [usize; 4], jitter: u64) -> [u8; 4] {
    let total = counts.iter().sum::<usize>() as i64;
    let mut jobs = [1u8, 2, 3, 4];
    jobs.sort_by_key(|&job| {
        let at = usize::from(job) - 1;
        // Target minus actual share, scaled by the total (integers).
        let shortfall = JOB_TARGET[at] * total.max(1) - counts[at] as i64 * 100;
        (
            std::cmp::Reverse(shortfall),
            (jitter ^ u64::from(job).wrapping_mul(0x9E37_79B9)) % 1013,
        )
    });
    jobs
}

/// Largest wallet (as for players).
/// The least a plain piece of armour is worth, in percent of the worn one's score, to
/// be worn for the stat scroll it can still take.
const PLAIN_PERCENT: i32 = 70;
/// Armour is changed for a piece this much better (percent). Shell and Complete
/// armour is only a little stronger than the Chitin and Crimson of the same plus.
const ARMOUR_PERCENT: i64 = 3;

pub(super) const MAX_COINS: u32 = 2_100_000_000;

/// One attempt at an anvil.
#[derive(Clone, Debug)]
pub(crate) struct AnvilResult {
    pub origin: u32,
    pub target: u32,
    pub ok: bool,
    pub scroll: u32,
    pub cost: u32,
    /// Where the scroll came from.
    pub source: String,
}

/// What a natural bot owns besides its level and experience.
#[derive(Clone, Debug, Default)]
pub(crate) struct NatData {
    /// Bag and inn items its character may wear now or within five levels, as the
    /// last `equip_better` saw them: the spare pieces the anvil may risk
    /// (owner: never the worn ones). Never stored in the save.
    pub spares: Vec<u32>,
    /// The accessory it collects copies of to compound them (0: none).
    pub compound: u32,
    /// The stat scrolls that cannot fail on a plain piece of armour, as (scroll, result)
    /// (`Economy::alterations`, shared by all bots); empty without a market.
    /// Never saved.
    pub enchants: std::sync::Arc<HashMap<u32, Vec<(u32, u32)>>>,
    /// Actual attempts for anvil effects, announcements and the item log;
    /// never stored with the bot.
    pub anvil_results: Vec<AnvilResult>,
    /// Uniques got and not announced yet, with where they came from; never
    /// stored with the bot.
    pub new_uniques: Vec<(u32, &'static str)>,
    /// The active quests whose reward is a gear upgrade for it (`gear_quest`),
    /// as noted at login and at each town visit. Until then (`gear_known`)
    /// keeping a quest counts every quest that pays gear, while the spot
    /// choice counts none (`gear_targets`). Never saved.
    pub gear_quests: Vec<u16>,
    pub gear_known: bool,
    /// The monsters it may hunt for a gear-upgrade quest: `Brain::huntable` and
    /// those of spots whose band ended up to `GEAR_QUEST_OVER` levels below it.
    pub gear_huntable: Vec<u16>,
    pub coins: u32,
    pub bag: [Item; 28],
    pub equip: [Item; 14],
    /// The bot's own day number (`(now + offset) / DAY_MS`) the budget below
    /// belongs to.
    pub day: u64,
    /// Where the bot's day starts relative to the UTC day (`day_offset` of its
    /// name); derived at load and creation, never saved.
    pub offset: u64,
    /// Time the bot may play on that day (ms).
    pub budget_ms: u64,
    pub played_ms: u64,
    /// The bag or the worn items changed since the rows were last written.
    pub items_dirty: bool,
    /// Spots where it died (see `SpotRec`).
    pub spots: Vec<SpotRec>,
    /// The inn (192 slots once used; empty until the first visit).
    pub inn: Vec<Item>,
    pub inn_dirty: bool,
    /// Offline merchant mode: until when it stands at a stall, and the price
    /// of each listed bag slot.
    pub stall: Option<StallRec>,
    /// The server has shops (arrows are real); set by `fit`, not saved.
    pub real: bool,
    /// Its quests: accepted ones (state 1), finished one-time ones (2) and
    /// re-offered ones (4), as a player's quest states.
    pub quests: Vec<quests::BotQuest>,
    pub quests_dirty: bool,
    /// Items its active quests still need, with how many (that many are never
    /// sold or stored) and the
    /// monsters that count or drop for them (not saved; see `quests::refresh`).
    pub keep: Vec<(u32, u32)>,
    pub targets: Vec<u16>,
    /// Its weapon, shield and bonus preferences (set when the bot is built).
    pub gear: builds::GearPref,
    /// Pieces an upgrade took off since the last town visit (not saved): the
    /// visit puts the valuable ones in the inn instead of selling them.
    pub replaced: Vec<u32>,
}

/// A natural bot's stall: when it ends and, for each listed bag slot, the item
/// that was priced there and its unit price.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StallRec {
    pub until: u64,
    pub prices: Vec<(usize, u32, u32)>,
}

impl StallRec {
    pub(super) fn prices_text(&self) -> String {
        self.prices
            .iter()
            .map(|(slot, item, price)| format!("{slot}:{item}:{price}"))
            .collect::<Vec<_>>()
            .join(";")
    }

    pub(super) fn from_row(until: u64, text: &str) -> Option<Self> {
        (until > 0).then(|| Self {
            until,
            prices: text
                .split(';')
                .filter_map(|p| {
                    let mut parts = p.split(':');
                    Some((
                        parts.next()?.parse().ok()?,
                        parts.next()?.parse().ok()?,
                        parts.next()?.parse().ok()?,
                    ))
                })
                .collect(),
        })
    }
}

/// Deaths of one bot in one hunting spot. After `BAN_DEATHS` the spot is
/// closed to it until its total experience is back to `before`, what it had
/// before the first of those deaths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpotRec {
    pub area: String,
    pub deaths: u8,
    pub before: u64,
}

impl NatData {
    /// `area|deaths|before` records joined by `;` (area names hold neither).
    pub(super) fn spots_text(&self) -> String {
        self.spots
            .iter()
            .map(|s| format!("{}|{}|{}", s.area, s.deaths, s.before))
            .collect::<Vec<_>>()
            .join(";")
    }

    pub(super) fn spots_from(text: &str) -> Vec<SpotRec> {
        text.split(';')
            .filter_map(|part| {
                let mut f = part.split('|');
                Some(SpotRec {
                    area: f.next().filter(|a| !a.is_empty())?.to_owned(),
                    deaths: f.next()?.parse().ok()?,
                    before: f.next()?.parse().ok()?,
                })
            })
            .collect()
    }
}

// ---- Tables --------------------------------------------------------------

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(SQL)
}

/// Reads the saved natural bots. A row that cannot be used is skipped with a
/// warning and stays in the table (a character is never deleted by a load).
pub(super) fn load(
    db: &Connection,
    config: &Config,
    creation: &CreationRules,
    taken: &HashSet<String>,
) -> anyhow::Result<Vec<Identity>> {
    const OUTDATED: &str = "the natural bot tables are out of date: stop the server, back up the save and run `python scripts/database_manager.py update` (migrations 056-natural-economy, 057-natural-quests and 058-natural-clans)";
    let Ok(mut query) = db.prepare(
        "SELECT name,nation,race,job,spec,face,hair,level,xp,coins,seed,zone,area,x,z,online,
                next_login,session_end,born,play_day,play_budget_ms,played_ms,spots,stall_until,stall_prices
         FROM natural_bots ORDER BY name",
    ) else {
        anyhow::bail!(OUTDATED);
    };
    let Ok(items) = db.prepare(
        "SELECT place,slot,item_id,durability,count,flag FROM natural_bot_items WHERE name=?1",
    ) else {
        anyhow::bail!(OUTDATED);
    };
    let mut items = items;
    if db
        .prepare("SELECT slot,item_id,durability,count,flag FROM natural_bot_inn LIMIT 0")
        .is_err()
        || db
            .prepare("SELECT name,clan_id,fame FROM natural_bot_clans LIMIT 0")
            .is_err()
        || db
            .prepare("SELECT a,b,seconds FROM natural_bot_pals LIMIT 0")
            .is_err()
    {
        anyhow::bail!(OUTDATED);
    }
    let Ok(mut quest_rows) = db.prepare(
        "SELECT quest,state,c1,c2,c3,c4 FROM natural_bot_quests WHERE name=?1 ORDER BY quest",
    ) else {
        anyhow::bail!(OUTDATED);
    };
    let Ok(rows) = query.query_map([], |r| {
        let ms = |i: usize| -> rusqlite::Result<u64> {
            Ok(u64::try_from(r.get::<_, i64>(i)?).unwrap_or(0))
        };
        Ok(Identity {
            name: r.get(0)?,
            nation: r.get(1)?,
            race: r.get(2)?,
            job: r.get(3)?,
            spec: r.get(4)?,
            face: r.get(5)?,
            hair: r.get(6)?,
            level: r.get(7)?,
            xp: ms(8)?,
            seed: r.get::<_, i64>(10)? as u64,
            zone: r.get(11)?,
            area: r.get(12)?,
            x: r.get(13)?,
            z: r.get(14)?,
            resume: r.get::<_, i64>(15)? != 0,
            next_login: ms(16)?,
            session_end: ms(17)?,
            born: ms(18)?,
            dirty: false,
            nat: Some(Box::new(NatData {
                coins: u32::try_from(r.get::<_, i64>(9)?).unwrap_or(0),
                day: ms(19)?,
                offset: super::veterans::day_offset(&r.get::<_, String>(0)?, r.get(7)?),
                budget_ms: ms(20)?,
                played_ms: ms(21)?,
                spots: NatData::spots_from(&r.get::<_, String>(22)?),
                stall: StallRec::from_row(ms(23)?, &r.get::<_, String>(24)?),
                ..NatData::default()
            })),
        })
    }) else {
        anyhow::bail!(OUTDATED);
    };
    let mut good = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        let Ok(mut ident) = row else {
            tracing::warn!("a natural_bots row could not be read and is skipped");
            continue;
        };
        let lower = ident.name.to_ascii_lowercase();
        let fault = if taken.contains(&lower) {
            Some("a character uses the name")
        } else if !seen.insert(lower) {
            Some("repeated name")
        } else if !(4..=20).contains(&ident.name.len())
            || !crate::characters::valid_name_chars(ident.name.as_bytes())
        {
            Some("invalid name")
        } else if !matches!(ident.nation, 1 | 2)
            || !(1..=4).contains(&ident.job)
            || !life::valid_spec(ident.job, &ident.spec)
            || ident.face > 2
            || ident.hair > 2
            || ident.level == 0
            || ident.level > MAX_LEVEL
            || !ident.x.is_finite()
            || !ident.z.is_finite()
            || creation
                .base_stats(ident.race, class_for(ident.nation, ident.job, ident.level))
                .is_none()
            || !config.areas.iter().any(|a| a.zone == ident.zone)
        {
            Some("invalid values")
        } else {
            None
        };
        if let Some(why) = fault {
            tracing::warn!(name = %ident.name, why, "natural_bots row skipped");
            continue;
        }
        if let Some(nat) = ident.nat.as_mut() {
            let Ok(found) = items.query_map([&ident.name], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, usize>(1)?,
                    Item {
                        id: r.get(2)?,
                        durability: r.get(3)?,
                        count: r.get(4)?,
                        flag: r.get(5)?,
                    },
                ))
            }) else {
                continue;
            };
            for (place, slot, item) in found.flatten() {
                match (place.as_str(), slot) {
                    ("bag", 0..28) => nat.bag[slot] = item,
                    ("equip", 0..14) => nat.equip[slot] = Item { count: 1, ..item },
                    _ => {}
                }
            }
            if let Ok(found) = quest_rows.query_map([&ident.name], |r| {
                Ok(quests::BotQuest {
                    flag: r.get(0)?,
                    state: r.get(1)?,
                    counts: [r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                })
            }) {
                nat.quests = found.flatten().collect();
            }
            if let Ok(mut inn) = db.prepare_cached(
                "SELECT slot,item_id,durability,count,flag FROM natural_bot_inn WHERE name=?1",
            ) {
                // (The inn of a bot that never used it stays empty: it is
                // allocated on the first visit, so a large table stays small.)
                if let Ok(rows) = inn.query_map([&ident.name], |r| {
                    Ok((
                        r.get::<_, usize>(0)?,
                        Item {
                            id: r.get(1)?,
                            durability: r.get(2)?,
                            count: r.get(3)?,
                            flag: r.get(4)?,
                        },
                    ))
                }) {
                    for (slot, item) in rows.flatten() {
                        if slot < INN_SLOTS {
                            nat.inn.resize(INN_SLOTS, Item::default());
                            nat.inn[slot] = item;
                        }
                    }
                }
            }
        }
        good.push(ident);
    }
    Ok(good)
}

/// One of the tables with several rows a bot. Only the rows that differ from the
/// saved ones are written: the players wait while thousands of bots are saved.
struct Rows<'a, const N: usize> {
    read: rusqlite::Statement<'a>,
    put: rusqlite::Statement<'a>,
    drop: rusqlite::Statement<'a>,
}

/// Where a row is (0 the bag, 1 worn; else 0) and its slot or quest.
type RowKey = (i64, i64);

impl<'a> Rows<'a, 4> {
    fn items(db: &'a Connection) -> rusqlite::Result<Self> {
        Ok(Self {
            read: db.prepare(
                "SELECT place='equip',slot,item_id,durability,count,flag
                 FROM natural_bot_items WHERE name=?1",
            )?,
            put: db.prepare(
                "INSERT INTO natural_bot_items(name,place,slot,item_id,durability,count,flag)
                 VALUES (?1,iif(?2,'equip','bag'),?3,?4,?5,?6,?7)
                 ON CONFLICT(name,place,slot) DO UPDATE
                 SET item_id=?4,durability=?5,count=?6,flag=?7",
            )?,
            drop: db.prepare(
                "DELETE FROM natural_bot_items
                 WHERE name=?1 AND place=iif(?2,'equip','bag') AND slot=?3",
            )?,
        })
    }

    fn inn(db: &'a Connection) -> rusqlite::Result<Self> {
        Ok(Self {
            read: db.prepare(
                "SELECT 0,slot,item_id,durability,count,flag FROM natural_bot_inn WHERE name=?1",
            )?,
            put: db.prepare(
                "INSERT INTO natural_bot_inn(name,slot,item_id,durability,count,flag)
                 SELECT ?1,?3,?4,?5,?6,?7 WHERE ?2=0
                 ON CONFLICT(name,slot) DO UPDATE
                 SET item_id=?4,durability=?5,count=?6,flag=?7",
            )?,
            drop: db.prepare("DELETE FROM natural_bot_inn WHERE name=?1 AND ?2=0 AND slot=?3")?,
        })
    }
}

impl<'a> Rows<'a, 5> {
    fn quests(db: &'a Connection) -> rusqlite::Result<Self> {
        Ok(Self {
            read: db.prepare(
                "SELECT 0,quest,state,c1,c2,c3,c4 FROM natural_bot_quests WHERE name=?1",
            )?,
            put: db.prepare(
                "INSERT INTO natural_bot_quests(name,quest,state,c1,c2,c3,c4)
                 SELECT ?1,?3,?4,?5,?6,?7,?8 WHERE ?2=0
                 ON CONFLICT(name,quest) DO UPDATE SET state=?4,c1=?5,c2=?6,c3=?7,c4=?8",
            )?,
            drop: db
                .prepare("DELETE FROM natural_bot_quests WHERE name=?1 AND ?2=0 AND quest=?3")?,
        })
    }
}

impl<const N: usize> Rows<'_, N> {
    /// Makes the bot's saved rows these.
    fn write(
        &mut self,
        name: &str,
        new: impl Iterator<Item = (RowKey, [i64; N])>,
    ) -> rusqlite::Result<()> {
        let mut old: HashMap<RowKey, [i64; N]> = HashMap::new();
        let mut rows = self.read.query([name])?;
        while let Some(row) = rows.next()? {
            let mut what = [0; N];
            for (n, v) in what.iter_mut().enumerate() {
                *v = row.get(n + 2)?;
            }
            old.insert((row.get(0)?, row.get(1)?), what);
        }
        drop(rows);
        for (key, what) in new {
            if old.remove(&key) == Some(what) {
                continue;
            }
            self.put.raw_bind_parameter(1, name)?;
            for (n, v) in [key.0, key.1].iter().chain(&what).enumerate() {
                self.put.raw_bind_parameter(n + 2, v)?;
            }
            self.put.raw_execute()?;
        }
        for (place, slot) in old.into_keys() {
            self.drop.execute(params![name, place, slot])?;
        }
        Ok(())
    }
}

/// Writes natural bots (one transaction owned by the caller); `online` is
/// whether the bot is in the world now (what the admin tool shows, and whom a
/// restart brings back first).
pub(super) fn save(
    tx: &Connection,
    rows: &[(&Identity, bool)],
    stamp: i64,
) -> rusqlite::Result<()> {
    let mut upsert = tx.prepare(
        "INSERT INTO natural_bots(name,nation,race,class,job,spec,face,hair,level,xp,coins,seed,
            zone,area,x,z,online,next_login,session_end,born,play_day,play_budget_ms,played_ms,
            updated_at,spots,stall_until,stall_prices)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,
            ?23,?24,?25,?26,?27)
         ON CONFLICT(name) DO UPDATE SET nation=?2,race=?3,class=?4,job=?5,spec=?6,face=?7,
            hair=?8,level=?9,xp=?10,coins=?11,seed=?12,zone=?13,area=?14,x=?15,z=?16,online=?17,
            next_login=?18,session_end=?19,born=?20,play_day=?21,play_budget_ms=?22,
            played_ms=?23,updated_at=?24,spots=?25,stall_until=?26,stall_prices=?27",
    )?;
    let mut items = Rows::items(tx)?;
    let mut inn = Rows::inn(tx)?;
    let mut quests = Rows::quests(tx)?;
    let big = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    for &(i, online) in rows {
        let Some(nat) = i.nat.as_deref() else {
            continue;
        };
        upsert.execute(params![
            i.name,
            i.nation,
            i.race,
            class_for(i.nation, i.job, i.level),
            i.job,
            i.spec,
            i.face,
            i.hair,
            i.level,
            big(i.xp),
            nat.coins,
            i.seed as i64,
            i.zone,
            i.area,
            f64::from(i.x),
            f64::from(i.z),
            i64::from(online),
            big(i.next_login),
            big(i.session_end),
            big(i.born),
            big(nat.day),
            big(nat.budget_ms),
            big(nat.played_ms),
            stamp,
            nat.spots_text(),
            big(nat.stall.as_ref().map_or(0, |s| s.until)),
            nat.stall
                .as_ref()
                .map(StallRec::prices_text)
                .unwrap_or_default(),
        ])?;
        let stored = |place: i64, slot: usize, it: &Item, count: u16| {
            let what = [
                i64::from(it.id),
                i64::from(it.durability),
                i64::from(count),
                i64::from(it.flag),
            ];
            ((place, slot as i64), what)
        };
        let held = |it: &(usize, &Item)| it.1.id != 0;
        if nat.inn_dirty {
            let new = nat.inn.iter().enumerate().filter(held);
            inn.write(&i.name, new.map(|(n, it)| stored(0, n, it, it.count)))?;
        }
        if nat.quests_dirty {
            let new = nat.quests.iter().map(|q| {
                let [a, b, c, d] = q.counts.map(i64::from);
                ((0, i64::from(q.flag)), [i64::from(q.state), a, b, c, d])
            });
            quests.write(&i.name, new)?;
        }
        if nat.items_dirty {
            let bag = nat.bag.iter().enumerate().filter(held);
            let worn = nat.equip.iter().enumerate().filter(held);
            let new = bag
                .map(|(n, it)| stored(0, n, it, it.count))
                .chain(worn.map(|(n, it)| stored(1, n, it, 1)));
            items.write(&i.name, new)?;
        }
    }
    Ok(())
}

// ---- Items ---------------------------------------------------------------

/// Attack and defence an item adds (the same columns the stat calculation reads).
/// The build a natural bot fights with: a rogue of the archer build shoots
/// only with a bow worn, otherwise it fights as an assassin.
pub(super) fn effective_spec(catalog: &Catalog, nat: &NatData, job: u8, spec: &str) -> String {
    if job == 2 && spec == "archer" {
        // (With shops in the world a bow needs arrows: out of them it fights
        // as an assassin until it has bought more.)
        let bow = (is_bow(catalog, nat.equip[6].id) || is_bow(catalog, nat.equip[8].id))
            && (!nat.real || nat.arrows() > 0);
        return if bow { "archer" } else { "assassin" }.into();
    }
    spec.to_owned()
}

pub(crate) fn power(catalog: &Catalog, id: u32) -> (i32, i32) {
    let Some((base, ext)) = catalog.item(id) else {
        return (0, 0);
    };
    let extra = |column| ext.map_or(0, |row| integer(row, column).max(0));
    (
        integer(base, 15).max(0) + extra(8),
        integer(base, 22).max(0) + extra(14),
    )
}

/// Which stored items `NatData::best_hands` looks at next to the worn ones: none,
/// the bag's, or the bag's and the inn's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stores {
    Worn,
    Bag,
    Inn,
}

/// Where a weapon `NatData::best_hands` chose is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Held {
    Worn(usize),
    Bag(usize),
    Inn(usize),
    New,
}

/// The weapon family of an item (its kind without the grade digit).
pub(super) fn family(catalog: &Catalog, id: u32) -> i32 {
    catalog
        .item(id)
        .map_or(-1, |(base, _)| integer(base, 10) / 10)
}

/// The least share of its monsters a quest spot must offer to hold a bot.
const QUEST_SPOT_SHARE: f64 = 0.3;
/// How many levels above a spot's band a group may be whose members all have a
/// gear-upgrade quest there.
pub(super) const GEAR_QUEST_OVER: u8 = 20;

/// The worn slots that break the rules of the worn set, in the order they
/// should be taken off (one at a time: ask again after each):
/// - an item in a slot the item table does not allow for it;
/// - a bow in anything but the archer build's hands;
/// - a staff in the hands of anybody but a mage;
/// - a bow or two-handed weapon with anything in the other hand (the bow wins
///   for an archer, else the stronger of two two-handers; a shield or one-hander
///   never sits beside one);
/// - a weapon in the left hand of a mage or priest.
///
/// `job` is the build's job (0: unknown, no job rules).
pub(crate) fn hand_conflicts(
    catalog: &Catalog,
    equip: &[Item; 14],
    job: u8,
    archer: bool,
) -> Vec<usize> {
    let known = |id: u32| id != 0 && catalog.item(id).is_some_and(|(_, ext)| ext.is_some());
    for (slot, item) in equip.iter().enumerate() {
        let id = item.id;
        if known(id) && !catalog.equip_slot(id, slot) {
            return vec![slot];
        }
    }
    let (main, off) = (equip[6].id, equip[8].id);
    for slot in [6usize, 8] {
        let id = equip[slot].id;
        if known(id) && is_bow(catalog, id) && !archer {
            return vec![slot];
        }
        if known(id) && !matches!(job, 0 | 3) && is_staff(catalog, id) {
            return vec![slot];
        }
    }
    let big = |id: u32| known(id) && catalog.two_handed(id);
    if known(main) && known(off) && (big(main) || big(off)) {
        let keep_main = match (big(main), big(off)) {
            (true, false) => true,
            (false, true) => false,
            _ if is_bow(catalog, main) != is_bow(catalog, off) => is_bow(catalog, main),
            _ => power(catalog, main).0 >= power(catalog, off).0,
        };
        return vec![if keep_main { 8 } else { 6 }];
    }
    if matches!(job, 3 | 4) && known(off) && power(catalog, off).0 > 0 {
        return vec![8];
    }
    Vec::new()
}

impl NatData {
    /// A new character: the starter kit and Noah, nothing else.
    pub(super) fn starter(kit: Vec<(u8, Item)>, name: &str, now: u64, rng: &mut Rng) -> Self {
        let mut nat = Self {
            offset: day_offset(name),
            coins: crate::starter::STARTER_COINS,
            items_dirty: true,
            ..Self::default()
        };
        for (slot, item) in kit {
            if let Some(entry) = nat.equip.get_mut(usize::from(slot)) {
                *entry = item;
            }
        }
        nat.new_day(now, rng);
        nat
    }

    /// Starts today's budget when the day changed (returns whether it did).
    pub(super) fn new_day(&mut self, now: u64, rng: &mut Rng) -> bool {
        let today = self.today(now);
        let [lo, hi] = BUDGET_HOURS;
        if self.day == today && self.budget_ms >= lo * 3_600_000 {
            return false;
        }
        // A budget from before the longer play days (and, before the days were
        // per bot, a UTC day number): raised today, the hours played kept, so
        // an upgrade neither wipes nor doubles the day.
        // (Budgets are never below `lo` now, so a smaller one is an old row.)
        let legacy_today = self.day == now / DAY_MS;
        if (self.day == today || legacy_today)
            && self.budget_ms > 0
            && self.budget_ms < lo * 3_600_000
        {
            self.day = today;
            self.budget_ms = rng.range(lo * 3_600_000, hi * 3_600_000);
            return false;
        }
        self.day = today;
        self.played_ms = 0;
        self.budget_ms = rng.range(lo * 3_600_000, hi * 3_600_000);
        true
    }

    pub(super) fn left_ms(&self) -> u64 {
        self.budget_ms.saturating_sub(self.played_ms)
    }

    /// The bot's own day number at `now`.
    pub(super) fn today(&self, now: u64) -> u64 {
        (now + self.offset) / DAY_MS
    }

    /// When the bot's next day starts after `now` (ms).
    pub(super) fn next_day_start(&self, now: u64) -> u64 {
        (self.today(now) + 1) * DAY_MS - self.offset
    }

    /// How long the bot's own day has run at `now` (ms).
    pub(super) fn day_elapsed(&self, now: u64) -> u64 {
        (now + self.offset) % DAY_MS
    }

    /// What is left of today's play window (the first `budget_ms` of the bot's
    /// own day). A bot whose stored day is not today has a new day coming (a
    /// full window).
    pub(super) fn window_left(&self, now: u64) -> u64 {
        if window_off() {
            return u64::MAX;
        }
        if self.day != self.today(now) {
            return self.budget_ms.max(BUDGET_HOURS[0] * 3_600_000);
        }
        self.budget_ms.saturating_sub(self.day_elapsed(now))
    }

    /// Whether its play of today is over (it rests until its next day): too
    /// little play time (`MIN_SESSION_MS`) or too little of the day's play
    /// window is left for a session.
    pub(super) fn spent(&self, now: u64) -> bool {
        self.day == self.today(now)
            && self.budget_ms > 0
            && (self.left_ms() < MIN_SESSION_MS || self.window_left(now) < MIN_SESSION_MS)
    }

    /// Puts coins and items in the bag the way a pickup does (stacks, free
    /// slot, weight limit). Returns whether an item entered the bag.
    pub(super) fn receive(
        &mut self,
        catalog: &Catalog,
        weight: (u32, u32),
        items: &[(u32, u16)],
        coin_percent: u32,
    ) -> (bool, bool) {
        let (mut bagged, mut full) = (false, false);
        for &(id, count) in items {
            if id == GOLD {
                let add = crate::rates::gain(u32::from(count), 100, 0, coin_percent);
                self.coins = self.coins.saturating_add(add).min(MAX_COINS);
                continue;
            }
            let Some((base, Some(ext))) = catalog.item(id) else {
                continue;
            };
            let stackable = integer(base, 23) != 0;
            let slot = self
                .bag
                .iter()
                .position(|i| {
                    stackable
                        && i.id == id
                        && !i.sealed()
                        && u32::from(i.count) + u32::from(count) <= 9999
                })
                .or_else(|| self.bag.iter().position(|i| i.id == 0));
            let Some(slot) = slot else {
                full = true;
                continue;
            };
            let mut bag = self.bag;
            if bag[slot].id == 0 {
                bag[slot] = Item {
                    flag: 0,
                    id,
                    count: 0,
                    durability: (integer(base, 19) + integer(ext, 12)).clamp(0, 65535) as u16,
                };
            }
            bag[slot].count += count;
            if u32::from(catalog.bag_weight(&bag)) + weight.0 > weight.1 {
                continue;
            }
            self.bag = bag;
            self.items_dirty = true;
            bagged = true;
        }
        (bagged, full)
    }

    /// The score a piece of armour is chosen by: that of its best result with a
    /// stat scroll that cannot fail (the bot reads it on the worn piece once it has
    /// the Noah), or its own.
    fn wear_score(&self, catalog: &Catalog, id: u32) -> i32 {
        self.enchants
            .get(&id)
            .into_iter()
            .flatten()
            .map(|&(_, result)| self.gear.item_score(catalog, result))
            .fold(self.gear.item_score(catalog, id), i32::max)
    }

    /// Whether a piece of armour takes the place of the worn one.
    fn armour_beats(&self, catalog: &Catalog, id: u32, worn: u32) -> bool {
        i64::from(self.wear_score(catalog, id)) * 100
            > i64::from(self.wear_score(catalog, worn)) * (100 + ARMOUR_PERCENT)
            && self.gear.item_score(catalog, id) * 100
                >= self.gear.item_score(catalog, worn) * PLAIN_PERCENT
    }

    /// What a piece is worth beside another of its kind: armour with the stat scroll
    /// that cannot fail, as the worn one mostly has read it already.
    pub(super) fn spare_score(&self, catalog: &Catalog, id: u32) -> i32 {
        let (attack, armour) = power(catalog, id);
        if self.gear.job == 0 || attack > 0 || armour == 0 {
            self.upgrade_score(catalog, id)
        } else {
            self.wear_score(catalog, id)
        }
    }

    /// Whether it would change the worn item for this one of the same slot, by the
    /// margins of `better_slot`.
    pub(super) fn takes_over(&self, catalog: &Catalog, id: u32, worn: u32) -> bool {
        let (attack, armour) = power(catalog, id);
        if self.gear.job == 0 || attack > 0 || armour == 0 {
            self.upgrade_score(catalog, id) > self.upgrade_score(catalog, worn)
        } else if catalog.equip_slot(id, 8) {
            builds::significantly_better(
                self.gear.item_score(catalog, id),
                self.gear.item_score(catalog, worn),
            )
        } else {
            self.armour_beats(catalog, id, worn)
        }
    }

    /// The worn slot an item would take: one it may wear and that beats what
    /// is there (armour and shields by defence plus the job's stat bonuses, a
    /// weapon of the same family by attack plus element damage, a mage's
    /// weapon by attack plus main element damage, an empty slot by anything
    /// fitting).
    pub(super) fn better_slot(
        &self,
        catalog: &Catalog,
        id: u32,
        character: &Character,
        level: u8,
    ) -> Option<usize> {
        let pref = self.gear;
        let two = catalog.two_handed(id);
        // An archer's bow (any bow it may use when it has none, else one that
        // beats the bow it holds): so shops, quest rewards and stalls offer
        // it bows too, not only the loot `take_bow` finds in its bag.
        if is_bow(catalog, id) {
            if !pref.archer || catalog.eligible(id, character, level).is_err() {
                return None;
            }
            let held = [6usize, 8]
                .into_iter()
                .find(|&s| is_bow(catalog, self.equip[s].id));
            if let Some(s) = held {
                let score = pref.weapon_score(catalog, id);
                if score <= pref.weapon_score(catalog, self.equip[s].id) {
                    return None;
                }
                if catalog.equip_slot(id, s) {
                    return Some(s);
                }
            }
            return [6usize, 8].into_iter().find(|&s| catalog.equip_slot(id, s));
        }
        // A two-handed weapon only by a
        // warrior (one that chose one-handed weapons too, when it beats both
        // hands) or by a mage (its staff).
        let mage = pref.job == 3;
        // A staff is a mage's weapon (owner), though none names a class
        // and the first ones hit harder than a warrior's first sword.
        if !mage && pref.job != 0 && is_staff(catalog, id) {
            return None;
        }
        if (two && !((pref.job == 1 || mage) && !is_bow(catalog, id)))
            || catalog.eligible(id, character, level).is_err()
        {
            return None;
        }
        let (attack, armour) = power(catalog, id);
        let score = pref.weapon_score(catalog, id);
        // A one-handed weapon is judged by what both hands hit for with it: next
        // to either weapon it holds, or, when it holds a two-hander, next to
        // the others it has stored.
        if !two && attack > 0 && self.dual_wields() {
            let from = if catalog.two_handed(self.equip[6].id) {
                Stores::Inn
            } else {
                Stores::Worn
            };
            return self
                .best_hands(catalog, character, level, from, Some(id))?
                .iter()
                .position(|h| *h == Held::New)
                .map(|n| [6, 8][n]);
        }
        (0..14)
            .filter(|&s| catalog.equip_slot(id, s))
            .find(|&slot| {
                let worn = self.equip[slot];
                match slot {
                    // Right hand: the same kind of weapon with more attack; a
                    // two-handed warrior takes a two-handed weapon over any one-handed.
                    // A mage's weapon is the one with the most attack plus main
                    // element damage, of any kind it may wield.
                    // A priest's: the one that defends best (owner), by defence
                    // and its stats, its attack only between equals.
                    6 if pref.job == 4 => {
                        attack > 0
                            && (worn.id == 0
                                || pref.item_score(catalog, id) > pref.item_score(catalog, worn.id))
                    }
                    6 if mage => worn.id == 0 || score > pref.weapon_score(catalog, worn.id),
                    // A warrior's two-hander: over another two-hander by more
                    // attack (any kind of weapon); over one-handed weapons
                    // when it beats what both hands hold together (owner: two
                    // poor swords give way to a better two-hander), by the
                    // margin unless the build prefers two-handers. The way
                    // back is `best_hands`.
                    6 if two => {
                        if worn.id != 0 && catalog.two_handed(worn.id) {
                            score > pref.weapon_score(catalog, worn.id)
                        } else {
                            let hands = self.hands_score(catalog);
                            worn.id == 0
                                || (pref.two_handed && 10 * score > hands)
                                || builds::significantly_better(10 * score, hands)
                        }
                    }
                    6 => {
                        if (pref.job == 1 && pref.two_handed && catalog.two_handed(worn.id))
                            || catalog.two_handed(self.equip[8].id)
                        {
                            return false;
                        }
                        if worn.id == 0 {
                            return pref.job != 0 && attack > 0;
                        }
                        // One weapon alone never replaces a two-hander here:
                        // `best_hands` weighs both hands.
                        if pref.job == 1 && catalog.two_handed(worn.id) {
                            return false;
                        }
                        // A warrior swings any kind of weapon; a rogue keeps
                        // to its daggers' kind.
                        score > pref.weapon_score(catalog, worn.id)
                            && (pref.job == 1 || family(catalog, id) == family(catalog, worn.id))
                    }
                    // Left hand: a shield (defence, no attack), for a build that
                    // carries one, never beside a two-hander. A warrior takes one
                    // only into an empty hand: a second weapon goes first.
                    8 if attack == 0 => {
                        armour > 0
                            && (pref.job <= 1 || pref.shield)
                            && !catalog.two_handed(self.equip[6].id)
                            && (worn.id == 0
                                || if power(catalog, worn.id).0 > 0 {
                                    pref.job != 1
                                } else if pref.job == 0 {
                                    armour > power(catalog, worn.id).1
                                } else {
                                    // A shield like armour: defence plus the
                                    // job's stats, by the margin.
                                    builds::significantly_better(
                                        pref.item_score(catalog, id),
                                        pref.item_score(catalog, worn.id),
                                    )
                                })
                    }
                    // Left hand, a weapon: a rogue (not an archer) or a warrior
                    // without a two-hander holds a second one-handed weapon beside the main one
                    // (never a bow or two-hander), replaced by a better weapon and
                    // by a shield (for a shield build), never by a worse weapon.
                    8 => {
                        let main = self.equip[6].id;
                        !two && !is_bow(catalog, id)
                            && (pref.job == 1 || (pref.job == 2 && !pref.archer))
                            && main != 0
                            && !catalog.two_handed(main)
                            && !is_bow(catalog, main)
                            && (worn.id == 0
                                || (power(catalog, worn.id).0 > 0
                                    && !is_bow(catalog, worn.id)
                                    && score > pref.weapon_score(catalog, worn.id)))
                    }
                    _ if pref.job == 0 => worn.id == 0 || armour > power(catalog, worn.id).1,
                    // An accessory: what the job values most.
                    _ if attack == 0 && armour == 0 => {
                        worn.id == 0
                            || pref.item_score(catalog, id) > pref.item_score(catalog, worn.id)
                    }
                    // Armour: defence plus the job's stat bonuses, those a sure
                    // scroll still adds too (owner: a plain Chitin +5 is worn, not
                    // sold), and the new piece must beat the worn one by the
                    // margin and not be much weaker until that scroll is read.
                    _ => worn.id == 0 || self.armour_beats(catalog, id, worn.id),
                }
            })
    }

    /// What both hands hold is worth, in the units of `item_score`: the main
    /// weapon, half the off-hand weapon (or a shield's whole score).
    fn hands_score(&self, catalog: &Catalog) -> i32 {
        let pref = self.gear;
        let (main, off) = (self.equip[6].id, self.equip[8].id);
        let main = if main == 0 {
            0
        } else {
            10 * pref.weapon_score(catalog, main)
        };
        let off = match off {
            0 => 0,
            id if power(catalog, id).0 > 0 => pref.off_hand_score(catalog, id),
            // (A warrior's hands go by attack: a shield counts nothing.)
            _ if pref.job == 1 => 0,
            id => pref.item_score(catalog, id),
        };
        main + off
    }

    /// Whether the bot fights with a weapon in each hand (or may): a warrior or
    /// a rogue, but not an archer.
    pub(super) fn dual_wields(&self) -> bool {
        let pref = self.gear;
        pref.job == 1 || (pref.job == 2 && !pref.archer)
    }

    /// The one-handed weapons (main hand, then the off hand if there is one)
    /// that together hit harder than what the hands hold now: strictly, or by
    /// the margin when they hold a two-hander. Chosen among the worn ones, those
    /// `from` adds (bag, inn) and `new`, an item it does not have yet.
    pub(super) fn best_hands(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        from: Stores,
        new: Option<u32>,
    ) -> Option<Vec<Held>> {
        if !self.dual_wields() {
            return None;
        }
        let pref = self.gear;
        let worn_main = self.equip[6].id;
        let two = catalog.two_handed(worn_main);
        let usable = |i: &Item| {
            i.id != 0
                && i.count == 1
                && !i.sealed()
                && catalog.eligible(i.id, character, level).is_ok()
        };
        let bag: &[Item] = if from == Stores::Worn { &[] } else { &self.bag };
        let inn: &[Item] = if from == Stores::Inn { &self.inn } else { &[] };
        let weapons: Vec<(Held, u32)> = [6usize, 8]
            .into_iter()
            .map(|s| (Held::Worn(s), self.equip[s].id))
            .chain(
                bag.iter()
                    .enumerate()
                    .filter(|(_, i)| usable(i))
                    .map(|(n, i)| (Held::Bag(n), i.id)),
            )
            .chain(
                inn.iter()
                    .enumerate()
                    .filter(|(_, i)| usable(i))
                    .map(|(n, i)| (Held::Inn(n), i.id)),
            )
            .chain(new.map(|id| (Held::New, id)))
            .filter(|&(_, id)| {
                id != 0
                    && !catalog.two_handed(id)
                    && !is_bow(catalog, id)
                    && power(catalog, id).0 > 0
            })
            .collect();
        // A warrior's main hand takes any kind of weapon, a rogue's keeps to its
        // daggers' kind.
        let main_fits = |id: u32| {
            catalog.equip_slot(id, 6)
                && (pref.job == 1
                    || worn_main == 0
                    || family(catalog, id) == family(catalog, worn_main))
        };
        let current = self.hands_score(catalog);
        let mut best: Option<(i32, Vec<Held>)> = None;
        for &(main, id) in weapons.iter().filter(|w| main_fits(w.1)) {
            let mut score = 10 * pref.weapon_score(catalog, id);
            let mut hands = vec![main];
            let mut off: Option<(i32, Held)> = None;
            for &(held, id) in &weapons {
                if held != main && catalog.equip_slot(id, 8) {
                    let adds = pref.off_hand_score(catalog, id);
                    if off.is_none_or(|o| adds > o.0) {
                        off = Some((adds, held));
                    }
                }
            }
            if let Some((adds, held)) = off {
                score += adds;
                hands.push(held);
            }
            if best.as_ref().is_none_or(|b| score > b.0) {
                best = Some((score, hands));
            }
        }
        best.filter(|b| {
            if two {
                builds::significantly_better(b.0, current)
            } else {
                b.0 > current
            }
        })
        .map(|b| b.1)
    }

    /// Whether a warrior that holds a two-hander has no better one-handed
    /// weapon than this one: it is kept until a second one makes the pair
    /// (one of several equal ones, not all of them).
    pub(super) fn keeps_partner(
        &self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        if !catalog.two_handed(self.equip[6].id) || !self.dual_wields() {
            return false;
        }
        let score = |id: u32| {
            (id != 0
                && !catalog.two_handed(id)
                && !is_bow(catalog, id)
                && power(catalog, id).0 > 0
                && catalog.equip_slot(id, 6)
                && catalog.eligible(id, character, level).is_ok())
            .then(|| self.gear.weapon_score(catalog, id))
        };
        score(id).is_some_and(|own| {
            self.bag
                .iter()
                .chain(&self.inn)
                .filter_map(|i| score(i.id))
                .filter(|&other| other >= own)
                .count()
                <= 1
        })
    }

    /// Puts the best pair of the worn and carried one-handed weapons into the
    /// hands (`best_hands`), what it replaces into the bag.
    fn arrange_hands(&mut self, catalog: &Catalog, character: &Character, level: u8) -> bool {
        let Some(hands) = self.best_hands(catalog, character, level, Stores::Bag, None) else {
            return false;
        };
        let before = [self.equip[6], self.equip[8]];
        // (At least one weapon comes out of the bag or only the hands change
        // places; a second one taken off needs a free place more.)
        let from_bag = hands.iter().filter(|h| matches!(h, Held::Bag(_))).count();
        let off = before
            .iter()
            .zip([6usize, 8])
            .filter(|(i, s)| i.id != 0 && !hands.contains(&Held::Worn(*s)))
            .count();
        if off > from_bag + self.bag.iter().filter(|i| i.id == 0).count() {
            return false;
        }
        let chosen: Vec<Item> = hands
            .iter()
            .map(|h| match *h {
                Held::Worn(s) => self.equip[s],
                Held::Bag(n) => std::mem::take(&mut self.bag[n]),
                Held::Inn(_) | Held::New => Item::default(),
            })
            .collect();
        for (slot, item) in [6usize, 8].into_iter().zip(before) {
            if item.id != 0 && !hands.contains(&Held::Worn(slot)) {
                self.replaced.push(item.id);
                self.put_away(item);
            }
        }
        self.equip[6] = chosen[0];
        self.equip[8] = chosen.get(1).copied().unwrap_or_default();
        true
    }

    /// Wears every item of the bag that the character may wear and that beats
    /// what it wears (`better_slot`: the job's gear score), an empty slot by
    /// anything fitting. Returns whether anything changed.
    pub(crate) fn equip_better(
        &mut self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        archer: bool,
    ) -> bool {
        let mut changed = self.enforce_hands(catalog, archer);
        changed |= self.take_bow(catalog, character, level, archer);
        for _ in 0..40 {
            let mut swap: Option<(usize, usize)> = None;
            for (index, item) in self.bag.iter().enumerate() {
                if item.id == 0 || item.sealed() || item.count != 1 {
                    continue;
                }
                // (`arrange_hands` below.)
                if self.dual_wields()
                    && !catalog.two_handed(item.id)
                    && power(catalog, item.id).0 > 0
                {
                    continue;
                }
                if let Some(slot) = self.better_slot(catalog, item.id, character, level) {
                    swap = Some((index, slot));
                    break;
                }
            }
            let Some((index, slot)) = swap else {
                break;
            };
            if slot == 6 && catalog.two_handed(self.bag[index].id) && self.equip[8].id != 0 {
                // A two-hander leaves the shield in the bag.
                let Some(free) = self.bag.iter().position(|i| i.id == 0) else {
                    break;
                };
                self.bag[free] = Item {
                    count: 1,
                    ..self.equip[8]
                };
                self.equip[8] = Item::default();
            }
            let worn = self.equip[slot];
            self.equip[slot] = Item {
                count: 1,
                ..self.bag[index]
            };
            self.bag[index] = if worn.id == 0 {
                Item::default()
            } else {
                self.replaced.push(worn.id);
                Item { count: 1, ..worn }
            };
            changed = true;
        }
        // One-handed weapons are chosen as a pair, not one by one.
        changed |= self.arrange_hands(catalog, character, level);
        // The stronger of two one-handed weapons belongs in the main hand
        // (the off hand counts half): a better weapon of another family
        // could only take the off hand.
        let (main, off) = (self.equip[6], self.equip[8]);
        if !self.dual_wields()
            && main.id != 0
            && off.id != 0
            && power(catalog, off.id).0 > 0
            && catalog.equip_slot(off.id, 6)
            && catalog.equip_slot(main.id, 8)
            && self.gear.weapon_score(catalog, off.id) > self.gear.weapon_score(catalog, main.id)
        {
            self.equip.swap(6, 8);
            changed = true;
        }
        // The one place every wearing path ends: whatever was put on, the
        // hands stay valid.
        changed |= self.enforce_hands(catalog, archer);
        let pref = self.gear;
        self.spares = self
            .bag
            .iter()
            .chain(self.inn.iter())
            .filter(|i| i.id != 0 && i.count == 1 && !i.sealed())
            .filter(|i| {
                catalog.eligible(i.id, character, level).is_ok()
                    || pref.grows_into(catalog, character, level, i.id)
            })
            .map(|i| i.id)
            .collect();
        self.items_dirty |= changed;
        changed
    }

    /// Puts a displaced item in the bag, else the inn. False when neither has room.
    fn put_away(&mut self, item: Item) -> bool {
        if let Some(free) = self.bag.iter().position(|i| i.id == 0) {
            self.bag[free] = Item { count: 1, ..item };
            return true;
        }
        if self.inn.len() < INN_SLOTS {
            self.inn.resize(INN_SLOTS, Item::default());
        }
        let Some(free) = self.inn.iter().position(|i| i.id == 0) else {
            return false;
        };
        self.inn[free] = Item { count: 1, ..item };
        self.inn_dirty = true;
        true
    }

    /// The hand rules every worn set obeys (see `hand_conflicts`): the items
    /// that break them go to the bag, or the inn when the bag is full, never
    /// lost or duplicated (an item with nowhere to go stays and is tried
    /// again at the next refit). Returns whether anything moved.
    pub(crate) fn enforce_hands(&mut self, catalog: &Catalog, archer: bool) -> bool {
        let mut changed = false;
        for _ in 0..14 {
            let Some(&slot) = hand_conflicts(catalog, &self.equip, self.gear.job, archer).first()
            else {
                break;
            };
            let item = self.equip[slot];
            if !self.put_away(item) {
                break;
            }
            self.equip[slot] = Item::default();
            changed = true;
        }
        self.items_dirty |= changed;
        changed
    }

    /// Puts what the character can no longer wear (its stats are the real
    /// ones) into the bag. Returns whether anything moved.
    pub(super) fn strip_ineligible(
        &mut self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
    ) -> bool {
        if self.gear.job == 0 {
            return false;
        }
        let mut changed = false;
        for slot in 0..14 {
            let worn = self.equip[slot];
            if worn.id == 0 || catalog.eligible(worn.id, character, level).is_ok() {
                continue;
            }
            if let Some(free) = self.bag.iter().position(|i| i.id == 0) {
                self.bag[free] = Item { count: 1, ..worn };
                self.equip[slot] = Item::default();
                changed = true;
            }
        }
        self.items_dirty |= changed;
        changed
    }

    /// A rogue of the archer build wears a bow it carries (and may use) when
    /// it has none on, the way a player switches to one.
    fn take_bow(
        &mut self,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        archer: bool,
    ) -> bool {
        if !archer || is_bow(catalog, self.equip[6].id) || is_bow(catalog, self.equip[8].id) {
            return false;
        }
        let Some((index, slot)) = self.bag.iter().enumerate().find_map(|(i, item)| {
            if item.id == 0
                || item.sealed()
                || item.count != 1
                || !is_bow(catalog, item.id)
                || catalog.eligible(item.id, character, level).is_err()
            {
                return None;
            }
            [6usize, 8]
                .into_iter()
                .find(|&slot| catalog.equip_slot(item.id, slot))
                .map(|slot| (i, slot))
        }) else {
            return false;
        };
        let worn = self.equip[slot];
        self.equip[slot] = Item {
            count: 1,
            ..self.bag[index]
        };
        self.bag[index] = if worn.id == 0 {
            Item::default()
        } else {
            Item { count: 1, ..worn }
        };
        self.items_dirty = true;
        true
    }

    pub(super) fn used_slots(&self) -> usize {
        self.bag.iter().filter(|i| i.id != 0).count()
    }
}

// ---- Brain ---------------------------------------------------------------

impl Brain {
    pub(super) fn natural(&self) -> bool {
        self.nat.is_some()
    }

    /// The share of a monster's hit it takes, by its master points.
    pub(super) fn received_percent(&self) -> u32 {
        crate::utility::master_received_percent(
            class_for(self.nation, self.job, self.level),
            self.points[8],
        )
    }

    /// The character as its session holds it (race, class and stats of its
    /// build at this level), to test what it may wear. `None` while its base
    /// stats are unknown: nothing is thrown away then.
    fn litter_character(&self) -> Option<Character> {
        let base = self.nat.as_ref()?.gear.base;
        (base != [0; 5]).then(|| Character {
            slot: 0,
            name: self.name.clone(),
            race: self.race,
            class: class_for(self.nation, self.job, self.level),
            face: 0,
            hair: 0,
            stats: builds::stats(base, self.job, self.level),
        })
    }

    /// A natural bot without potions (or arrows) it needs.
    pub(super) fn unsupplied(&self, config: &Config) -> bool {
        config.economy().is_some()
            && self.nat.as_ref().is_some_and(|n| {
                n.unsupplied(
                    &config.support,
                    self.job,
                    self.job == 2 && self.spec == "archer",
                )
            })
    }

    /// The swing of a natural bot: its real attack and hit rate, rolled by the
    /// world with the player rules (`percent` is the skill's share of a hit).
    pub(super) fn strike_power(&self, percent: u64) -> Option<crate::monsters::Power> {
        self.strike_power_spell(percent, None)
    }

    /// The power of an attack skill, with the table's own hit roll and flat
    /// damage; the arrows of a volley are rolled one by one.
    pub(super) fn skill_power(
        &self,
        percent: u64,
        info: &SkillInfo,
        now: u64,
    ) -> Option<crate::monsters::Power> {
        let mut power = self.spell_power(percent, info.magic, now)?;
        power.extra = info.extra;
        power.hit = info.hit;
        if info.kind == 2 {
            power.arrows = info.arrows.max(1);
        }
        Some(power)
    }

    /// What its hits come to on `target` (see `builds::Might`).
    pub(super) fn might(&self, target: &MobView) -> builds::Might {
        builds::Might {
            base: f32::from(self.stats.attack) * 200.0 / (target.defence + 240) as f32
                * self.power_percent() as f32
                / 100.0,
            charisma: self.charisma.saturating_add(self.stats.bonus_stats[4]),
            swing_ms: self.stats.delay_ms.clamp(500, 3_000),
        }
    }

    /// Whether it would drink now if it were not drawing or casting: a bot
    /// that shoots without a break leaves room for it.
    pub(super) fn thirsty(&self) -> bool {
        u32::from(self.hp) * 100 < u32::from(self.max_hp) * 35
            || u32::from(self.supplies.mana) * 100 < u32::from(self.supplies.max_mana) * 35
    }

    /// The same for a spell cast: with the spell's table damage its hit is
    /// rolled by the player magic formula with the bot's charisma.
    pub(super) fn strike_power_spell(
        &self,
        percent: u64,
        spell: Option<crate::monsters::MagicDamage>,
    ) -> Option<crate::monsters::Power> {
        self.nat.as_ref()?;
        Some(crate::monsters::Power {
            attack: self.stats.attack.max(1),
            elemental: self.stats.elemental,
            accuracy: self.stats.hit_rate,
            percent: (percent * self.power_percent() / 100).clamp(1, 1000) as u16,
            arrows: 0,
            extra: 0,
            hit: None,
            magic: spell.map(|m| crate::monsters::MagicDamage {
                charisma: self.charisma.saturating_add(self.stats.bonus_stats[4]),
                ..m
            }),
        })
    }

    /// Notes a death in the spot it hunts: the second one closes the spot
    /// until the experience is back (see `SpotRec`).
    fn note_death(&mut self, config: &Config, total: u64, lost: u32) {
        if self.plan != Plan::Hunt {
            return;
        }
        let name = config.areas[self.area].name.clone();
        let need = config
            .thresholds
            .get(usize::from(self.level))
            .copied()
            .unwrap_or(0);
        // The experience to earn back: what the death costs (already gone from
        // the total by then), or for a free death a fifth of the level.
        let target = if lost == 0 {
            total.saturating_add((need / FREE_DEATH_RECOVERY).max(MIN_FREE_RECOVERY))
        } else {
            total
        };
        let Some(nat) = self.nat.as_mut() else {
            return;
        };
        match nat.spots.iter_mut().find(|s| s.area == name) {
            // Recovered since the last death: a fresh count.
            Some(rec) if total >= rec.before => {
                *rec = SpotRec {
                    area: name,
                    deaths: 1,
                    before: target,
                };
            }
            Some(rec) => rec.deaths = rec.deaths.saturating_add(1),
            None => nat.spots.push(SpotRec {
                area: name,
                deaths: 1,
                before: target,
            }),
        }
        self.row_dirty = true;
    }

    /// Whether the spot is closed to this bot: it died `BAN_DEATHS` times
    /// there and has not earned back what the deaths cost.
    pub(super) fn banned_from(&self, config: &Config, area: &str) -> bool {
        self.nat.as_ref().is_some_and(|nat| {
            nat.spots.iter().any(|s| {
                s.area == area
                    && s.deaths >= BAN_DEATHS
                    && config.total_xp(self.level, self.xp) < s.before
            })
        })
    }

    /// Forgets the spots whose loss is earned back.
    pub(super) fn clear_recovered_spots(&mut self, config: &Config) {
        let total = config.total_xp(self.level, self.xp);
        if let Some(nat) = self.nat.as_mut() {
            let before = nat.spots.len();
            nat.spots.retain(|s| total < s.before);
            if nat.spots.len() != before {
                self.row_dirty = true;
            }
        }
    }

    /// Takes experience away like a player's death does (a monster kill: 5 %
    /// of the level's maximum, nothing below level 6 or in war and event
    /// zones, 1 % in the enemy homeland); the level drops when it runs out.
    pub(super) fn lose_on_death(&mut self, config: &Config) {
        let total = config.total_xp(self.level, self.xp);
        let max_exp = config
            .thresholds
            .get(usize::from(self.level))
            .copied()
            .unwrap_or(0);
        let lost = crate::death::amount(
            self.level,
            u32::try_from(max_exp).unwrap_or(u32::MAX),
            self.zone,
            self.nation,
            crate::death::Killer::Monster { patrol: false },
        );
        // A death that costs nothing still counts toward a ban: the spot
        // reopens after a share of the level's experience is earned.
        self.note_death(config, total, lost);
        #[cfg(test)]
        {
            let mut log = super::SPOT_LOG.lock().unwrap();
            let row = log
                .entry((self.spot_for_test(config), self.level))
                .or_default();
            row[0] += 1.0;
            row[1] += f64::from(lost);
        }
        if lost == 0 {
            return;
        }
        let mut xp = i64::try_from(self.xp).unwrap_or(i64::MAX) - i64::from(lost);
        while xp < 0 && self.level > 1 {
            self.level -= 1;
            let need = config
                .thresholds
                .get(usize::from(self.level))
                .copied()
                .unwrap_or(0);
            if need == 0 {
                break;
            }
            xp += i64::try_from(need).unwrap_or(i64::MAX);
            self.leveled = true;
        }
        self.xp = u64::try_from(xp.max(0)).unwrap_or(0);
        self.xp_frac = 0.0;
        self.row_dirty = true;
    }
}

/// Wears and sells for a natural bot, then rebuilds the mirror session's
/// gear, stats and limits (HP keeps its share). Returns whether the look
/// (worn item ids) changed.
pub(super) fn fit(
    config: &Config,
    catalog: &Catalog,
    brain: &mut Brain,
    session: &mut Session,
    now: u64,
) -> anyhow::Result<bool> {
    if brain.nat.is_none() {
        return Ok(false);
    }
    let before: Vec<u32> = session.equipment.iter().map(|i| i.id).collect();
    // The shops, the inn and the anvil are in towns: a visit on arrival (or
    // the walk to log out), never out in the field.
    if std::mem::take(&mut brain.sell_requested) {
        if brain.field_visit {
            // At a shop NPC in the field: supplies only.
            economy::supply_visit(config, catalog, brain, false, now);
        } else {
            economy::town_visit(config, catalog, brain, &session.character, now);
        }
    }
    let pool = economy::Pool::of(brain);
    let who = brain.who();
    let Some(nat) = brain.nat.as_mut() else {
        return Ok(false);
    };
    nat.real = config.economy().is_some();
    if let Some(econ) = config.economy() {
        nat.enchants = econ.enchants();
    }
    if let Some(book) = config.quests() {
        nat.refresh_quests(book, brain.job, brain.nation);
    }
    nat.gear = builds::GearPref::for_bot(brain.job, brain.seed)
        .with_spec(&brain.spec)
        .with_base(nat.gear.base)
        .at_level(brain.level);
    nat.strip_ineligible(catalog, &session.character, brain.level);
    nat.grant_master_scroll(catalog, brain.job, brain.level);
    let held: Vec<u32> = nat.equip.iter().map(|i| i.id).collect();
    nat.equip_better(
        catalog,
        &session.character,
        brain.level,
        brain.job == 2 && brain.spec == "archer",
    );
    if nat
        .equip
        .iter()
        .any(|i| matches!(i.id / 100_000_000, 1 | 2) && !held.contains(&i.id))
    {
        // It just put on another weapon or piece of armour (bought from a
        // stall, looted): the anvil is worth a look now, not after the back-off
        // of an earlier visit.
        brain.anvil_backoff = 0;
        brain.gear_check = 0;
    }
    // Which quests pay an upgrade is known from the login on, not only after
    // the first town visit (`gear_targets` lets only those past a full spot).
    if !nat.gear_known
        && let Some(book) = config.quests()
    {
        nat.note_gear_quests(config.economy(), book, catalog, &session.character, &who);
    }
    // A shop of a town it may be in sells a piece it would wear and it can
    // pay for: a town trip is due (looked at every 15 minutes at most; Eslant
    // has no shops).
    if now >= brain.gear_check
        && let Some(econ) = config.economy()
    {
        brain.gear_check = now + GEAR_CHECK_MINUTES * 60_000;
        let here = if matches!(brain.zone, 11 | 12) {
            21
        } else {
            brain.zone
        };
        let allowed = Squad::natural_zones(brain.nation, brain.level);
        let mut towns = vec![here];
        towns.extend(
            allowed
                .iter()
                .copied()
                .filter(|z| matches!(z, 1 | 2 | 21) && *z != here),
        );
        // After an anvil trip that tried nothing, a few checks pass without one.
        let backing_off = economy::take_anvil_backoff(&mut brain.anvil_backoff);
        brain.gear_due = towns
            .into_iter()
            .find(|&town| nat.gear_wanted(econ, catalog, &session.character, brain.level, town))
            // Gear it wears that it can upgrade and pay: to the town of an
            // anvil a player could use, if it may be there. The check is the
            // arrival's: what the town's shops take of its Noah first (the
            // potions and arrows it lacks), then the cap and the reserve.
            .or_else(|| {
                let mut anvils = econ.anvil_zones();
                anvils.retain(|z| *z == here || allowed.contains(z));
                anvils.sort_by_key(|&z| z != here);
                nat.anvil_trip(
                    econ,
                    catalog,
                    &config.support,
                    &pool,
                    brain.level,
                    &anvils,
                    backing_off,
                )
            })
            // Chests or fragments to open in Moradon.
            .or_else(|| {
                let town = prizes::PRIZE_TOWN;
                ((here == town || allowed.contains(&town)) && nat.prizes_wait()).then_some(town)
            });
    }
    session.equipment = nat.equip;
    session.inventory = nat.bag;
    session.coins = nat.coins;
    let fighting = effective_spec(catalog, nat, brain.job, &brain.spec);
    let role = role_of(brain.job, &fighting);
    if role != brain.role {
        // A bow was taken up (or lost): the carried skills follow.
        brain.role = role;
        brain.cast = None;
        let class = class_for(brain.nation, brain.job, brain.level);
        brain.refit_kit(config, class, &fighting);
    }
    let after: Vec<u32> = session.equipment.iter().map(|i| i.id).collect();
    let stats = catalog.calculate(&session.character, &session.progress, &session.equipment)?;
    let share = f64::from(brain.hp) / f64::from(brain.max_hp.max(1));
    session.skills.set_limits(stats.hp.max(50), stats.mp);
    brain.stats = stats;
    // The active HP buff stays on top of the new maximum; its expiry takes
    // it off again.
    brain.max_hp = session.skills.max_hp.saturating_add(brain.hp_buff());
    if brain.hp > 0 {
        brain.hp = ((f64::from(brain.max_hp) * share).round() as u16).clamp(1, brain.max_hp);
    }
    session.skills.hp = brain.hp;
    brain.dirty = true;
    brain.row_dirty = true;
    Ok(before != after)
}

// ---- Config --------------------------------------------------------------

impl Config {
    /// Most bots of a population in one area (natural bots have their own, higher
    /// limit and are counted apart from the seeded hunters).
    pub(super) fn area_cap(&self, natural: bool) -> usize {
        if natural {
            self.settings.natural_per_area
        } else {
            self.settings.max_per_area
        }
    }

    /// How far a level is from an area's band (0 inside it).
    fn band_gap(area: &Area, level: u8) -> u8 {
        area.level[0]
            .saturating_sub(level)
            .max(level.saturating_sub(area.level[1]))
    }

    /// Whether a natural bot of this nation and level is inside the band of a
    /// spot only a big party may choose (it then looks for a big party).
    pub(crate) fn party_only_band(&self, nation: u8, level: u8) -> bool {
        self.areas.iter().any(|a| {
            a.min_party >= BIG_PARTY[0]
                && !a.mages
                && a.open(nation, true)
                && a.level[0] <= level
                && level <= a.level[1]
                && level >= crate::zone_rules::rule(a.zone).min_level
        })
    }

    /// The party size the party-only spots of a level need: the smallest
    /// `min_party` (at least `BIG_PARTY[0]`) of the open spots whose band holds
    /// the level.
    pub(crate) fn party_need(&self, nation: u8, level: u8) -> usize {
        self.areas
            .iter()
            .filter(|a| {
                a.min_party >= BIG_PARTY[0]
                    && a.open(nation, true)
                    && a.level[0] <= level
                    && level <= a.level[1]
                    && level >= crate::zone_rules::rule(a.zone).min_level
            })
            .map(|a| a.min_party)
            .min()
            .unwrap_or(BIG_PARTY[0])
    }

    /// The zone to log a natural bot of this level in when `best_zone` has no
    /// suited area at all: the one (among those its level may enter) holding
    /// the area closest to its level. No level is ever left without a place.
    pub(super) fn login_zone(&self, nation: u8, level: u8, current: u8) -> Option<u8> {
        if let Some(zone) = self.best_zone(nation, level, current) {
            return Some(zone);
        }
        [10 + nation, nation, 21]
            .into_iter()
            .filter(|&zone| level >= crate::zone_rules::rule(zone).min_level)
            .filter_map(|zone| {
                self.areas
                    .iter()
                    .filter(|a| a.zone == zone && a.open(nation, true) && a.min_party <= 1)
                    .map(|a| Self::band_gap(a, level))
                    .min()
                    .map(|gap| (gap, zone))
            })
            .min()
            .map(|(_, zone)| zone)
    }

    /// The closest area of a zone to a level (room first), for a bot that no
    /// suited area has room for or none suits.
    pub(super) fn closest_area(
        &self,
        zone: u8,
        nation: u8,
        level: u8,
        occ: &[usize],
        skip: &dyn Fn(usize) -> bool,
    ) -> Option<usize> {
        let mut options: Vec<(u8, bool, usize)> = self
            .areas
            .iter()
            .enumerate()
            .filter(|(_, a)| a.zone == zone && a.open(nation, true) && a.min_party <= 1)
            .filter(|(i, _)| !skip(*i))
            .filter(|(i, _)| {
                !self.terrain.has_zone(zone) || !self.route_to_area(*i, nation).is_empty()
            })
            .map(|(i, a)| (Self::band_gap(a, level), occ[i] >= self.area_cap(true), i))
            .collect();
        options.sort();
        options.first().map(|&(_, _, i)| i)
    }

    /// Sets the administrator's natural bot count (`op bots natural`).
    pub(crate) fn set_natural_wanted(&self, count: usize) {
        self.natural_wanted
            .store(count, std::sync::atomic::Ordering::Relaxed);
    }

    /// Asks the hunting loop to wipe every natural bot (`op bots natural reset`).
    pub(crate) fn request_natural_reset(&self) {
        self.natural_reset
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a reset was asked for since the last call (clears the request).
    pub(crate) fn take_natural_reset(&self) -> bool {
        self.natural_reset
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// The natural bot count asked for, at most the id range.
    pub(crate) fn natural_wanted(&self) -> usize {
        self.natural_wanted
            .load(std::sync::atomic::Ordering::Relaxed)
            .min(bots::NATURAL_WANTED_MAX)
    }

    /// The zone a natural bot of this nation and level belongs in: Eslant from
    /// its entry level, the homeland from 25, Moradon below that, each only
    /// when an area there suits the level. A bot already in a zone stays while
    /// the area is within five levels of it (entering needs the area's own
    /// level), so one death level-down never flips it back and forth.
    pub(super) fn best_zone(&self, nation: u8, level: u8, current: u8) -> Option<u8> {
        [10 + nation, nation, 21].into_iter().find(|&zone| {
            let ahead = if zone == current { 5 } else { 0 };
            level >= crate::zone_rules::rule(zone).min_level
                && self.areas.iter().any(|a| {
                    a.zone == zone
                        && a.open(nation, true)
                        && a.min_party <= 1
                        && level.saturating_add(ahead) >= a.level[0]
                        && level <= a.level[1].saturating_add(self.settings.outgrown_above)
                })
        })
    }
}

// ---- Squad ---------------------------------------------------------------

/// A party that moved to another zone (to a spot only a big party may
/// choose): the members walk there one by one and form the party again.
pub(super) struct Regroup {
    /// Slot and name of each member (a slot may be taken by another bot).
    pub members: Vec<(usize, String)>,
    pub zone: u8,
    pub area: usize,
    pub safe: Vec<u16>,
    pub deadline: u64,
}

/// What a kill gave one group of natural bots.
struct Group {
    prototype: u16,
    level: u8,
    position: crate::movement::Position,
    total: u64,
    party: Option<u32>,
    damage: u32,
    bots: Vec<usize>,
    /// One of its bots did the most damage: the kill counts for quests.
    top: bool,
}

/// How far from its zone's town start a natural bot still counts as in town
/// (Moradon's market lies about 55 m from it) and may shop where it stands.
pub(super) const TOWN_SHOP_RADIUS_M: f32 = 80.0;

impl Squad {
    /// Turns the damage shares of dead monsters into experience with the
    /// player rules: a solo bot gets its share, a party the group's share
    /// split by level with the party bonus, for members within 50 m.
    pub(super) fn credit_natural(
        &mut self,
        config: &Config,
        deps: &Deps,
        credits: Vec<NaturalCredit>,
    ) {
        let mut groups: Vec<Group> = Vec::new();
        for c in credits {
            let slot = Self::slot(c.bot);
            let Some(b) = self.brains.get(slot) else {
                continue;
            };
            if !b.natural() || matches!(b.state, State::Away) {
                continue;
            }
            let party = b.party;
            let found = groups.iter_mut().find(|g| {
                party.is_some()
                    && g.party == party
                    && g.prototype == c.prototype
                    && g.position == c.position
                    && g.total == c.total_damage
            });
            match found {
                Some(g) => {
                    g.damage = g.damage.saturating_add(c.damage);
                    g.bots.push(slot);
                    g.top |= c.top;
                }
                None => groups.push(Group {
                    prototype: c.prototype,
                    level: c.level,
                    position: c.position,
                    total: c.total_damage,
                    party,
                    damage: c.damage,
                    bots: vec![slot],
                    top: c.top,
                }),
            }
        }
        for g in groups {
            let reward = config.rewards.get(&g.prototype).copied().unwrap_or(0);
            let (receivers, shape) = match g.party.and_then(|p| self.parties.get(&p)) {
                Some(party) if party.members.len() > 1 => {
                    let total_level: u32 = party
                        .members
                        .iter()
                        .map(|&m| u32::from(self.brains[Self::slot(m)].level))
                        .sum();
                    let near: Vec<usize> = party
                        .members
                        .iter()
                        .map(|&m| Self::slot(m))
                        .filter(|&m| {
                            let b = &self.brains[m];
                            b.hp > 0
                                && !matches!(b.state, State::Dead { .. } | State::Away)
                                && b.zone == g.position.zone
                                && (b.x - f32::from(g.position.x))
                                    .hypot(b.z - f32::from(g.position.z))
                                    <= 500.0
                        })
                        .collect();
                    (near, Some((party.members.len() as u32, total_level)))
                }
                _ => (g.bots.clone(), None),
            };
            for slot in receivers {
                let credit = crate::monsters::ExperienceCredit {
                    party: shape,
                    prototype: g.prototype,
                    level: g.level,
                    position: g.position,
                    damage: g.damage,
                    total_damage: g.total,
                    npc: false,
                };
                let (xp, _) =
                    crate::quest_rewards::amounts(&credit, self.brains[slot].level, reward, 0);
                let xp = crate::rates::gain(xp, 100, 0, deps.exp_percent);
                self.add_xp(config, slot, f64::from(xp));
                if g.top {
                    self.quest_kill(config, slot, g.prototype);
                }
            }
        }
    }

    /// Gives natural bots the loot they won; a bot that got an item is refitted
    /// (worn, sold, stats) with its session at the end of the tick.
    pub(super) fn deliver_loot(&mut self, config: &Config, deps: &Deps, loots: Vec<NaturalLoot>) {
        for loot in loots {
            let slot = Self::slot(loot.bot);
            if self
                .brains
                .get(slot)
                .is_some_and(|b| b.natural() && !matches!(b.state, State::Away))
            {
                if loot.taken {
                    self.distribute(config, deps, slot, &loot.items);
                    continue;
                }
                let (coins, items): (Vec<_>, Vec<_>) =
                    loot.items.iter().partition(|&&(id, _)| id == GOLD);
                if !coins.is_empty() {
                    self.distribute(config, deps, slot, &coins);
                }
                for item in items {
                    let taker = self.loot_taker(slot, item.0);
                    self.distribute(config, deps, taker, &[item]);
                }
            }
        }
    }

    /// The party of every natural bot that has one.
    pub(super) fn natural_parties(&self) -> HashMap<u16, u32> {
        self.brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .filter_map(|b| Some((b.id, b.party?)))
            .collect()
    }

    /// Who of the winner's party gets an item, whoever did the damage (a mage's
    /// area spells would win nearly everything): the members near with room for it
    /// take turns, and a fragment goes to the one with the fewest.
    fn loot_taker(&mut self, winner: usize, id: u32) -> usize {
        let Some(party) = self.brains[winner].party else {
            return winner;
        };
        let last = self.parties.get(&party).map_or(0, |p| p.looted);
        let fragment = prizes::is_fragment(id);
        let (x, z) = (self.brains[winner].x, self.brains[winner].z);
        let taker = self
            .party_slots(winner)
            .into_iter()
            .filter_map(|m| {
                let b = &self.brains[m];
                let bag = &b.nat.as_ref()?.bag;
                let near = (b.x - x).hypot(b.z - z) <= 500.0;
                let room = bag.iter().any(|i| i.id == 0 || fragment && i.id == id);
                let held: u32 = bag
                    .iter()
                    .filter(|i| fragment && prizes::is_fragment(i.id))
                    .map(|i| u32::from(i.count))
                    .sum();
                (near && room).then_some((held, b.id <= last, b.id, m))
            })
            .min();
        let Some((_, _, id, slot)) = taker else {
            return winner;
        };
        if !fragment && let Some(party) = self.parties.get_mut(&party) {
            party.looted = id;
        }
        slot
    }

    /// The members of the party of a natural bot (just itself without one):
    /// present, alive and in the same zone.
    pub(super) fn party_slots(&self, slot: usize) -> Vec<usize> {
        let b = &self.brains[slot];
        let Some(party) = b.party.and_then(|p| self.parties.get(&p)) else {
            return vec![slot];
        };
        let members: Vec<usize> = party
            .members
            .iter()
            .map(|&m| Self::slot(m))
            .filter(|&m| {
                self.brains.get(m).is_some_and(|o| {
                    o.natural()
                        && o.hp > 0
                        && !matches!(o.state, State::Dead { .. } | State::Away)
                        && o.zone == b.zone
                })
            })
            .collect();
        if members.contains(&slot) {
            members
        } else {
            vec![slot]
        }
    }

    /// Hands out the loot of one kill the way players share it: the items go
    /// to the winner, and the coins are split by level between the party
    /// members of the zone (the whole amount to a bot alone).
    ///
    /// Junk the winner would bin like a player (`NatData::is_litter`) is
    /// thrown away instead of bagged: no slot, no coins, no refit.
    fn distribute(&mut self, config: &Config, deps: &Deps, winner: usize, items: &[(u32, u16)]) {
        let members = self.party_slots(winner);
        let total_levels: u32 = members
            .iter()
            .map(|&m| u32::from(self.brains[m].level))
            .sum::<u32>()
            .max(1);
        let coins: u32 = items
            .iter()
            .filter(|(id, _)| *id == GOLD)
            .map(|&(_, n)| u32::from(n))
            .sum();
        for &m in &members {
            let b = &mut self.brains[m];
            let share = if members.len() > 1 {
                coins * u32::from(b.level) / total_levels
            } else {
                coins
            };
            let mut mine: Vec<(u32, u16)> = Vec::new();
            if share > 0 {
                mine.push((GOLD, share.min(u32::from(u16::MAX)) as u16));
            }
            if m == winner {
                let wearer = items
                    .iter()
                    .any(|&(id, _)| id != GOLD)
                    .then(|| b.litter_character())
                    .flatten();
                let (level, econ) = (b.level, config.economy());
                let nat = b.nat.as_ref();
                mine.extend(items.iter().copied().filter(|&(id, _)| {
                    id != GOLD
                        && !wearer
                            .as_ref()
                            .zip(nat)
                            .is_some_and(|(c, n)| n.is_litter(econ, deps.catalog, c, level, id))
                }));
            }
            if mine.is_empty() {
                continue;
            }
            let weight = (u32::from(b.stats.weight), u32::from(b.stats.max_weight));
            let Some(nat) = b.nat.as_mut() else {
                continue;
            };
            let held: Vec<(u32, usize)> = mine
                .iter()
                .filter(|&&(id, _)| id != GOLD && crate::unique_notice::is_unique(deps.catalog, id))
                .map(|&(id, _)| (id, nat.bag.iter().filter(|i| i.id == id).count()))
                .collect();
            let (bagged, _full) = nat.receive(deps.catalog, weight, &mine, deps.coin_percent);
            for (id, before) in held {
                if nat.bag.iter().filter(|i| i.id == id).count() > before {
                    nat.new_uniques.push((id, "monster"));
                }
            }
            b.row_dirty = true;
            b.refit |= bagged;
        }
    }

    /// Counts today's play and starts a new day's budget at the bot's own
    /// day start (`day_offset`).
    pub(super) fn natural_clock(&mut self, now: u64, dt: u64) {
        for b in self
            .brains
            .iter_mut()
            .filter(|b| !matches!(b.state, State::Away))
        {
            let Some(nat) = b.nat.as_mut() else {
                continue;
            };
            if matches!(b.plan, Plan::Stall(_)) {
                // Standing at a stall is not play time.
                continue;
            }
            let minute = nat.played_ms / 60_000;
            nat.played_ms = nat.played_ms.saturating_add(dt);
            let mut rng = Rng::new(b.rng.next());
            if nat.new_day(now, &mut rng) || nat.played_ms / 60_000 != minute {
                b.row_dirty = true;
            }
        }
    }

    /// Plan changes of a natural bot hunting: the end of its day or session,
    /// the administrator's lower head count, the zone its level belongs in
    /// (through the gates) and now and then a trip to Moradon.
    pub(super) fn decide_natural(&mut self, config: &Config, slot: usize, now: u64) {
        // A bot that stepped out of its party for a player waits where it is
        // (it is not a lone bot: no town trip, stranding or zone move) until
        // `humans_rooms` releases it, which is at most a tick after the wait.
        // On a boss hunt nothing else is decided (`hunt_raids.rs`).
        if self.brains[slot].room_until != 0 || self.brains[slot].raid.is_some() {
            return;
        }
        if self.brains[slot]
            .hunt_avoid_area
            .is_some_and(|(_, until)| now >= until)
        {
            self.brains[slot].hunt_avoid_area = None;
        }
        // Quests are looked at every 20 s at most: a town trip for a finished
        // one (whatever town its NPC is in) and a visit to take new ones.
        if now >= self.brains[slot].quest_eval {
            self.refresh_huntable(config, slot, now);
            self.brains[slot].drop_stale_quests(config);
            // The gear check is periodic, not only at a refit.
            if now >= self.brains[slot].gear_check && config.economy().is_some() {
                self.brains[slot].refit = true;
            }
            // A party hunts what any of its members' quests ask for.
            let members = self.party_slots(slot);
            let safe = self.brains[slot]
                .safe_here()
                .map(<[u16]>::to_vec)
                .unwrap_or_default();
            self.brains[slot].party_focus = if members.len() > 1 {
                self.group_focus(&members, &safe).unwrap_or_default()
            } else {
                Vec::new()
            };
        }
        let (offer_due, trip) = {
            let b = &mut self.brains[slot];
            if now >= b.quest_eval {
                b.quest_eval = now + 20_000;
                (b.quest_due(config, now), b.quest_trip(config, now))
            } else {
                (false, None)
            }
        };
        // Alone at a spot only a bigger party may choose (its party ended):
        // it need not wait before another zone.
        let stranded = config
            .areas
            .get(self.brains[slot].area)
            .is_some_and(|a| a.min_party > self.party_slots(slot).len())
            && !self.regrouping(slot);
        let (
            stop,
            halted,
            level,
            zone,
            wait,
            follower,
            area_over,
            alone,
            crowded,
            restock,
            bag_full,
        ) = {
            let b = &self.brains[slot];
            let Some(nat) = b.nat.as_ref() else {
                return;
            };
            let allowed = self.nat_allowed.contains(&b.name.to_ascii_lowercase());
            (
                nat.played_ms >= nat.budget_ms
                    || now >= b.session_end
                    || !allowed
                    || nat.spent(now),
                !allowed,
                b.level,
                b.zone,
                now < b.transfer_cd && !stranded,
                b.party.is_some_and(|p| self.parties[&p].leader != b.id),
                now >= b.area_until,
                b.party.is_none(),
                nat.used_slots() >= CROWDED || offer_due,
                now >= b.supply_check && nat.coins >= 300 && b.unsupplied(config),
                nat.used_slots() >= CROWDED,
            )
        };
        if stop {
            // (A bot that stops may stand as a merchant: see `economy::town_visit`.)
            // An administrator's stop (count 0) logs out where it is: no stall trip.
            if halted {
                self.start_logout(slot, false, now);
            } else {
                self.natural_logout(config, slot, now);
            }
            return;
        }
        // Without potions (or arrows) and with Noah to buy them it leaves its
        // party and goes to a shop, even as a follower.
        // A finished quest sends it to its NPC's town, from a party too.
        if let Some(target) = trip
            && !wait
            && matches!(self.brains[slot].plan, Plan::Hunt)
        {
            if target == zone {
                self.party_trip(config, slot, now);
            } else {
                self.leave_party(slot, now, false);
                self.set_plan(slot, Plan::Transfer, now);
                let b = &mut self.brains[slot];
                b.transfer_to = target;
                b.after = Some(zone);
            }
            return;
        }
        // A quest of Eslant it has not: it walks to the NPC and back.
        if alone
            && !wait
            && matches!(zone, 1 | 2 | 21)
            && matches!(self.brains[slot].plan, Plan::Hunt)
            && self.brains[slot].eslant_due(config, now)
        {
            self.set_plan(slot, Plan::Transfer, now);
            let b = &mut self.brains[slot];
            b.transfer_to = 10 + b.nation;
            b.after = Some(zone);
            return;
        }
        // A shop sells gear it would wear and it has the Noah: to that town
        // (its homeland's, once it may enter), alone only.
        if let Some(town) = self.brains[slot].gear_due
            && !wait
            && alone
            && matches!(self.brains[slot].plan, Plan::Hunt)
            && zone != 11
            && zone != 12
        {
            self.brains[slot].gear_due = None;
            let b = &self.brains[slot];
            let in_town = config.route(zone, b.nation).is_none_or(|route| {
                let (sx, sz) = config.start_of(route);
                let (x, z) = b.at();
                (x - sx).hypot(z - sz) <= TOWN_SHOP_RADIUS_M
            });
            if town == zone && in_town {
                // In that town (the market included): the shops are visited
                // where it stands (the next refit runs the visit).
                let b = &mut self.brains[slot];
                b.sell_requested = true;
                b.refit = true;
            } else if town == zone {
                // Out in the fields of that zone: to the town first, never
                // shopping in the field (`go_town` visits in place when no
                // way leads there, so the plan cannot stall).
                self.set_plan(slot, Plan::Visit(None), now);
            } else {
                self.set_plan(slot, Plan::Transfer, now);
                let b = &mut self.brains[slot];
                b.transfer_to = town;
                b.after = Some(zone);
            }
            return;
        }
        if restock && !wait && matches!(self.brains[slot].plan, Plan::Hunt) {
            if zone == 11 || zone == 12 {
                self.leave_party(slot, now, false);
                self.set_plan(slot, Plan::Transfer, now);
                let b = &mut self.brains[slot];
                b.transfer_to = 21;
                b.after = Some(zone);
            } else {
                self.party_trip(config, slot, now);
            }
            return;
        }
        // A full bag in a party is emptied the same way: only this member
        // goes (or the whole party, see `party_trip`).
        if bag_full
            && !alone
            && !wait
            && zone != 11
            && zone != 12
            && matches!(self.brains[slot].plan, Plan::Hunt)
            && !self.held_party(self.brains[slot].party)
            && now >= self.brains[slot].bag_check
        {
            // At most one such trip in ten minutes: what a visit cannot sell
            // (kept items, a full inn) must not send the party back at once.
            self.brains[slot].bag_check = now + 10 * 60_000;
            self.party_trip(config, slot, now);
            return;
        }
        // With a player in its party it stays where the player hunts.
        if wait || follower || self.held_party(self.brains[slot].party) {
            return;
        }
        let best = if now < self.brains[slot].zone_check {
            Some(zone)
        } else {
            self.brains[slot].zone_check = now + 60_000;
            self.natural_zone(config, slot)
        };
        let go = match best {
            Some(best) if best != zone => Some((best, None)),
            _ if crowded
                && alone
                && now >= self.brains[slot].bag_check
                && !matches!(self.brains[slot].plan, Plan::Visit(_)) =>
            {
                // A full bag is emptied at an NPC in a town: the town of its
                // zone, or Moradon for a bot in Eslant (which has none). At
                // most every 10 minutes: a bag the visit cannot empty never
                // keeps the bot in town.
                self.brains[slot].bag_check = now + 10 * 60_000;
                if zone == 11 || zone == 12 {
                    Some((21, Some(zone)))
                } else {
                    self.set_plan(slot, Plan::Visit(None), now);
                    return;
                }
            }
            _ if area_over
                && alone
                && zone != 21
                && level >= TRIP_FROM_LEVEL
                && self.rng.range(1, 100) <= TRIP_PERCENT =>
            {
                Some((21, Some(zone)))
            }
            _ => None,
        };
        let Some((to, after)) = go else {
            return;
        };
        self.leave_party(slot, now, false);
        self.set_plan(slot, Plan::Transfer, now);
        let b = &mut self.brains[slot];
        b.transfer_to = to;
        b.after = after;
    }

    /// A natural bot's trip to town in its own zone (supplies, a full bag, a
    /// finished quest). Without a party, or in a party with a player, it
    /// leaves the party as before. In a natural party it keeps its place:
    /// when enough members stay at the spot (at least the spot's `min_party`
    /// when it has one, or more than half of the party) only it goes, with the town command
    /// judged for itself alone, and walks or gates back to the party;
    /// otherwise the whole party goes, refreshes and returns together.
    /// Members already on a visit or trip do not count as staying, so two
    /// trips in one tick cannot both rely on the other one.
    pub(super) fn party_trip(&mut self, config: &Config, slot: usize, now: u64) {
        let Some(pid) = self.brains[slot].party else {
            self.set_plan(slot, Plan::Visit(None), now);
            return;
        };
        let Some(party) = self.parties.get(&pid) else {
            self.leave_party(slot, now, false);
            self.set_plan(slot, Plan::Visit(None), now);
            return;
        };
        let members: Vec<u16> = party.members.clone();
        if self.held_party(Some(pid))
            || members
                .iter()
                .any(|&m| !self.brains[Self::slot(m)].natural())
        {
            self.leave_party(slot, now, false);
            self.set_plan(slot, Plan::Visit(None), now);
            return;
        }
        let id = self.brains[slot].id;
        let zone = self.brains[slot].zone;
        let staying = members
            .iter()
            .filter(|&&m| {
                let o = &self.brains[Self::slot(m)];
                m != id
                    && o.plan == Plan::Hunt
                    && !o.trip_member
                    && o.hp > 0
                    && !matches!(o.state, State::Dead { .. } | State::Away)
                    && o.zone == zone
            })
            .count();
        let min_party = config
            .areas
            .get(self.brains[slot].area)
            .map_or(1, |a| a.min_party);
        // Owner rule: the party goes on while the spot's minimum holds
        // (`min_party` above one) or most of the party stays.
        let enough = (min_party > 1 && staying >= min_party) || staying * 2 > members.len();
        if enough {
            // Only this member goes; if it led, the lead passes on.
            self.brains[slot].trip_member = true;
            if self.parties[&pid].leader == id {
                let next = members
                    .iter()
                    .copied()
                    .filter(|&m| {
                        let o = &self.brains[Self::slot(m)];
                        m != id
                            && o.plan == Plan::Hunt
                            && !o.trip_member
                            && o.hp > 0
                            && !matches!(o.state, State::Dead { .. } | State::Away)
                    })
                    .min_by_key(|&m| (self.brains[Self::slot(m)].job == 4, m));
                if let Some(next) = next
                    && let Some(party) = self.parties.get_mut(&pid)
                {
                    party.leader = next;
                }
            }
            self.set_plan(slot, Plan::Visit(None), now);
            return;
        }
        // Too few would stay: all go, and come back together.
        for m in members {
            let o = Self::slot(m);
            if o == slot || self.brains[o].plan == Plan::Hunt {
                self.set_plan(o, Plan::Visit(None), now);
            }
        }
    }

    /// A natural bot that finished its walk to the gate zone: it appears at the
    /// start of the destination (or, with `after`, stays a while first).
    pub(super) fn natural_arrival(
        &mut self,
        config: &Config,
        slot: usize,
        zone: u8,
        now: u64,
    ) -> bool {
        let walk_out = std::mem::take(&mut self.brains[slot].stall_trip);
        let (nation, level, trip) = {
            let b = &self.brains[slot];
            (b.nation, b.level, b.after.is_some())
        };
        let occ = self.occupancy_of(config, true);
        // A party's spot is where it gathers again.
        let name = self.brains[slot].name.clone();
        let planned = self
            .regroups
            .iter()
            .find(|r| r.zone == zone && r.members.iter().any(|(s, n)| *s == slot && *n == name))
            .filter(|r| !self.claims.claimed(r.area))
            .map(|r| (r.area, r.safe.clone()));
        let spot = if planned.is_some() {
            None
        } else {
            self.best_spot(config, nation, &[zone], &[slot], &occ)
                .or_else(|| self.fallback_spot(config, nation, &[zone], &[slot], &occ))
        };
        if let Some(spot) = &spot {
            self.settle(&[slot], &spot.safe, spot.area);
        }
        if let Some((area, safe)) = &planned {
            self.settle(&[slot], safe, *area);
        }
        let mut area = planned
            .map(|p| p.0)
            .or_else(|| spot.map(|c| c.area))
            .or_else(|| self.pick_area(config, zone, nation, (level, level), 1, None, &occ, true));
        if area.is_none() && (trip || walk_out) {
            // In Moradon above its areas: any area will do as a place to stand.
            area = config
                .areas
                .iter()
                .position(|a| a.zone == zone && a.open(nation, true));
        }
        let Some(area) = area else {
            let from = self.brains[slot].zone;
            if from == 21 && zone != nation && Self::natural_zones(nation, level).contains(&nation)
            {
                // Back from a trip to Eslant, whose spots take parties only: on to
                // its homeland, where it finds a spot and a party.
                self.set_plan(slot, Plan::Transfer, now);
                let b = &mut self.brains[slot];
                b.transfer_to = nation;
                b.after = None;
                b.stall_trip = false;
                return false;
            }
            let b = &mut self.brains[slot];
            b.transfer_cd = now + 10 * 60_000;
            b.after = None;
            b.plan = Plan::Hunt;
            // No way to Moradon: no stall trip (a spent bot then logs out
            // where it is, `natural_logout`).
            b.stall_trip = false;
            b.interrupt(now);
            return false;
        };
        let route = config.route(zone, nation).expect("route of a checked area");
        let mut rng = Rng::new(self.rng.next());
        let (mx, mz) = free_spot(config, route, &mut Vec::new(), &mut rng);
        let [lo, hi] = config.settings.area_minutes;
        let until = now + rng.range(lo, hi) * 60_000;
        let id = self.brains[slot].id;
        let brain = &mut self.brains[slot];
        // A zone change ends the zone's effects but, as for a player, leaves
        // health and mana where they were.
        let (hp, mana) = (brain.hp, brain.supplies.mana);
        brain.reset_supplies(brain.stats.mp);
        brain.supplies.mana = mana.min(brain.supplies.max_mana);
        brain.zone = zone;
        brain.area = area;
        // An empty-hunt count from the old zone says nothing about this one.
        brain.hunt_empty_since = None;
        brain.interrupt(now);
        brain.put(config, metres(mx), metres(mz));
        brain.seg_from = (brain.x, brain.z, f32::from(brain.y));
        brain.hp = hp.clamp(1, brain.max_hp.max(1));
        brain.respawned = true;
        brain.was_active = false;
        brain.area_until = until;
        // Stay a while before thinking of another zone.
        brain.transfer_cd = now + ZONE_STAY_MINUTES * 60_000;
        brain.state = State::Idle {
            until: now + rng.range(1_000, 6_000),
        };
        brain.sold_at_exit = false;
        brain.plan = if walk_out {
            brain.stall_trip = true;
            // A spent bot does its town business first (`rest_visit`).
            if brain.rest_visit {
                Plan::Visit(None)
            } else {
                Plan::Logout
            }
        } else if trip {
            let [lo, hi] = TRIP_MINUTES;
            Plan::Visit(Some(now + rng.range(lo, hi) * 60_000))
        } else {
            Plan::Hunt
        };
        // Arriving is a town: what the bot does not need is sold (tier 2: shops).
        brain.sell_requested = true;
        brain.refit = true;
        brain.row_dirty = true;
        self.forget.push(id);
        self.counters.transfers += 1;
        true
    }

    /// A natural bot's logout: it goes to the bench of natural bots, never away.
    pub(super) fn finish_natural_logout(&mut self, config: &Config, slot: usize, now: u64) {
        let brain = &self.brains[slot];
        let mut ident = brain.identity(config);
        let id = brain.id;
        self.leave_party(slot, now, false);
        self.forget.push(id);
        self.purge.push(id);
        self.urgent = true;
        self.brains[slot].state = State::Away;
        self.brains[slot].plan = Plan::Hunt;
        self.brains[slot].retire = false;
        self.brains[slot].parked = false;
        self.brains[slot].nat = None;
        self.brains[slot].anvil_due = false;
        self.brains[slot].stall_trip = false;
        self.brains[slot].rest_visit = false;
        self.brains[slot].sold_at_exit = false;
        self.counters.logouts += 1;
        let mut rng = Rng::new(self.rng.next());
        if let Some(nat) = ident.nat.as_mut() {
            nat.stall = None;
            let rolled = nat.new_day(now, &mut rng);
            ident.next_login = if nat.spent(now) {
                // Its own next day plus a little jitter.
                nat.next_day_start(now) + rng.range(0, NEXT_DAY_JITTER_MINUTES * 60_000)
            } else if rolled {
                // A rest stall that ended in the new day: the jitter was in
                // the stall's length, so it plays again now.
                now
            } else {
                let [lo, hi] = RELOGIN_MINUTES;
                now + rng.range(lo, hi) * 60_000
            };
        }
        ident.resume = false;
        ident.dirty = true;
        self.nat_bench.push(ident);
    }

    /// Carries out a requested natural bot reset (the loop calls this every
    /// tick, before anything else of the tick touches the bots).
    pub(crate) fn run_reset(&mut self, config: &Config, lobby: &Lobby, now: u64) {
        if !config.take_natural_reset() {
            return;
        }
        // db, then social; no World call is made while they are held.
        let db = lobby.db.lock().unwrap();
        let mut hub = lobby.social.lock().unwrap();
        match self.reset_natural(&db, &mut hub, now) {
            Ok(count) => tracing::info!(count, "natural bots reset"),
            Err(error) => tracing::error!(%error, "natural bot reset failed"),
        }
    }

    /// Wipes every natural bot as if their accounts were deleted
    /// (`op bots natural reset`): online ones leave at once (stall closed,
    /// party left, removed from the view like a logout), benched ones are
    /// forgotten, the `natural_*` rows and the clans the bots formed (unless a
    /// player belongs to one) are deleted in one transaction, and their names
    /// are released. Nothing changes when the transaction fails. Returns how
    /// many characters were removed. Lock order: `db`, then `social`; the
    /// world is told through `forget`/`purge` by the tick that follows, with
    /// no lock held.
    pub(crate) fn reset_natural(
        &mut self,
        db: &rusqlite::Connection,
        hub: &mut Hub,
        now: u64,
    ) -> rusqlite::Result<usize> {
        let tx = db.unchecked_transaction()?;
        for table in [
            "natural_bot_items",
            "natural_bot_inn",
            "natural_bot_quests",
            "natural_bot_pals",
            "natural_bot_points",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        // The clans cascade to their progress, ranking, mark and alliance rows.
        tx.execute(
            "DELETE FROM clans WHERE id IN (SELECT clan_id FROM natural_bot_clans)
             AND NOT EXISTS (SELECT 1 FROM clan_members m WHERE m.clan_id=clans.id)",
            [],
        )?;
        tx.execute("DELETE FROM natural_bot_clans", [])?;
        let saved = tx.execute("DELETE FROM natural_bots", [])?;
        tx.commit()?;
        let mut names: Vec<String> = Vec::new();
        let mut reset_ids: Vec<u16> = Vec::new();
        for slot in 0..self.brains.len() {
            if matches!(self.brains[slot].state, State::Away) || !self.brains[slot].natural() {
                continue;
            }
            let id = self.brains[slot].id;
            reset_ids.push(id);
            names.push(self.brains[slot].name.clone());
            self.leave_party(slot, now, false);
            hub.remove_hunter(id);
            self.forget.push(id);
            self.purge.push(id);
            let b = &mut self.brains[slot];
            b.state = State::Away;
            b.plan = Plan::Hunt;
            b.retire = false;
            b.parked = false;
            b.nat = None;
            b.stall_trip = false;
            b.sold_at_exit = false;
            b.stall_open = false;
            b.stall_flushed = false;
            b.stall_pick = false;
            b.row_dirty = false;
            b.done = None;
            b.clan = 0;
        }
        self.humans.drop_bots(&reset_ids);
        names.extend(self.nat_bench.drain(..).map(|i| i.name));
        for name in &names {
            crate::bots::release(name);
            self.names.remove(&name.to_ascii_lowercase());
        }
        self.nat_allowed.clear();
        self.upgrade_notices.clear();
        self.item_log.clear();
        self.clans = clanning::Book::default();
        // Sales and coins queued for stalls that are gone.
        hub.nat_sales.clear();
        hub.nat_coins.clear();
        hub.bot_points.clear();
        Ok(names.len().max(saved))
    }

    /// A new level-1 character of the nation that has fewer natural bots.
    pub(super) fn new_natural(
        &mut self,
        config: &Config,
        deps: &Deps,
        now: u64,
    ) -> Option<Identity> {
        let starters = deps.starters?;
        let mut count = [0usize; 2];
        for (nation, _) in self
            .brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| (b.nation, ()))
            .chain(self.nat_bench.iter().map(|i| (i.nation, ())))
        {
            count[usize::from(nation) - 1] += 1;
        }
        let nation = match count[0].cmp(&count[1]) {
            std::cmp::Ordering::Less => 1,
            std::cmp::Ordering::Greater => 2,
            std::cmp::Ordering::Equal => self.rng.range(1, 2) as u8,
        };
        let mut rng = Rng::new(self.rng.next());
        let area = config
            .areas
            .iter()
            .position(|a| a.zone == 21 && a.natural && a.open(nation, true))?;
        // The job furthest below the owner target (of all natural bots, logged
        // in or not); the race is weighted among the looks of that job. A job
        // the nation has no valid look for, or kit of, gives way to the next.
        let mut jobs = [0usize; 4];
        for job in self
            .brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.job)
            .chain(self.nat_bench.iter().map(|i| i.job))
        {
            if (1..=4).contains(&job) {
                jobs[usize::from(job) - 1] += 1;
            }
        }
        let order = jobs_by_shortfall(jobs, rng.next());
        let mut job_at = 0;
        for _ in 0..12 {
            let name = nickname(&mut rng, &config.names, &self.names)?;
            // A new account whose own day is already past its play window
            // could not log in until its next day (`Squad::rested`), and
            // Moradon would stay short: another name is tried.
            if !window_open_for_new_day(day_offset(&name), now) {
                continue;
            }
            let job = order[job_at % 4];
            let looks: Vec<&Look> = config
                .looks
                .iter()
                .filter(|l| l.nation == nation && l.job == job)
                .collect();
            let Some(look) = weighted_look(&looks, &mut rng) else {
                job_at += 1;
                continue;
            };
            let class = class_for(nation, look.job, 1);
            if deps.creation.base_stats(look.race, class).is_none() {
                job_at += 1;
                continue;
            }
            let Ok(kit) = starters.kit(class) else {
                job_at += 1;
                continue;
            };
            let spec = match look.job {
                1 => "",
                2 => builds::roll_spec(2, &mut rng),
                3 => builds::roll_spec(3, &mut rng),
                _ => *rng.pick(&["smite", "wrath"]).unwrap_or(&"smite"),
            };
            let a = &config.areas[area];
            let ident = Identity {
                name: name.clone(),
                nation,
                race: look.race,
                job: look.job,
                spec: spec.to_owned(),
                face: rng.range(0, 2) as u8,
                hair: rng.range(0, 2) as u8,
                level: 1,
                xp: 0,
                seed: rng.next(),
                zone: 21,
                area: a.name.clone(),
                x: a.x,
                z: a.z,
                next_login: now + rng.range(0, 10 * 60_000),
                session_end: 0,
                born: now,
                resume: false,
                dirty: true,
                nat: Some(Box::new(NatData::starter(kit, &name, now, &mut rng))),
            };
            reserve(&name);
            self.names.insert(name.to_ascii_lowercase());
            return Some(ident);
        }
        None
    }

    /// Logs the bench entry at `index` in: where it logged out, or in the zone
    /// its level belongs in when that one has no room.
    pub(super) fn login_natural(
        &mut self,
        config: &Config,
        deps: &Deps,
        index: usize,
        now: u64,
    ) -> Option<(u16, Session)> {
        let slot = (HUNTER_MAX..self.brains.len())
            .find(|&i| matches!(self.brains[i].state, State::Away))?;
        let id = HUNTER_FIRST + slot as u16;
        let occ = self.occupancy_of(config, true);
        let mut ident = self.nat_bench[index].clone();
        let nation = ident.nation;
        let level = ident.level;
        let saved = config
            .areas
            .iter()
            .position(|a| a.name == ident.area)
            .filter(|&a| {
                let area = &config.areas[a];
                config.suits(area, level)
                    && !self.claims.claimed(a)
                    && area.open(nation, true)
                    && occ[a] < config.area_cap(true)
            });
        // Natural stalls stand in Moradon only: an old saved one elsewhere is
        // dropped (the bot keeps its goods).
        if ident.zone != 21
            && let Some(nat) = ident.nat.as_mut()
        {
            nat.stall = None;
        }
        // A bot whose stall is open stands again in the town it stood in.
        let stalled = ident
            .nat
            .as_ref()
            .and_then(|n| n.stall.as_ref())
            .is_some_and(|s| s.until > now)
            && ident.zone == 21;
        let zone = if stalled {
            ident.zone
        } else {
            config
                .login_zone(nation, level, ident.zone)
                .unwrap_or(ident.zone)
        };
        let area = saved
            .filter(|&a| config.areas[a].zone == zone)
            .or_else(|| self.pick_area(config, zone, nation, (level, level), 1, None, &occ, true))
            .or_else(|| {
                config.closest_area(zone, nation, level, &occ, &|i| self.claims.claimed(i))
            });
        let Some(area) = area else {
            // No area anywhere for it (a data fault): try again much later
            // instead of every manage tick. (Claimed spots open again soon.)
            if config
                .closest_area(zone, nation, level, &occ, &|_| false)
                .is_some()
            {
                self.nat_bench[index].next_login = now + claims::NO_SPOT_RETRY_MS;
                return None;
            }
            tracing::warn!(name = %ident.name, level, "no hunting area for a natural bot");
            self.nat_bench[index].next_login = now + 10 * 60_000;
            return None;
        };
        let mut rng = Rng::new(self.rng.next());
        let nat = ident.nat.as_mut()?;
        let [lo, hi] = SESSION_MINUTES;
        let length = rng.range(lo, hi) * 60_000;
        ident.session_end = now
            + length
                .min(nat.left_ms())
                .min(nat.window_left(now))
                .max(60_000);
        if ident.born == 0 {
            ident.born = now;
        }
        let mut spots = Vec::new();
        let place = if (ident.resume || stalled) && ident.zone == config.areas[area].zone {
            Place::Saved
        } else {
            Place::Town(&mut spots)
        };
        match realize(
            config,
            deps.catalog,
            deps.creation,
            &ident,
            area,
            id,
            place,
            now,
            &mut rng,
        ) {
            Ok((mut session, mut brain)) => {
                self.nat_bench.remove(index);
                session.clan = self.clan_info_of(&brain.name);
                brain.clan = session.clan.id;
                let stall = brain
                    .nat
                    .as_ref()
                    .and_then(|n| n.stall.as_ref())
                    .map(|s| s.until)
                    .filter(|&until| until > now);
                if let Some(until) = stall {
                    brain.plan = Plan::Stall(until);
                    brain.stall_open = true;
                    brain.sold_at_exit = true;
                    // A restored stall stays only where its saved place
                    // complies (wall clearance, ring, three metres from the
                    // others); `place_stall` decides, else it is placed anew.
                    brain.stall_pick = brain.zone == 21;
                    brain.stall_restore = brain.zone == 21;
                } else if let Some(nat) = brain.nat.as_mut() {
                    nat.stall = None;
                }
                if let (Some(book), Some(nat)) = (config.quests(), brain.nat.as_mut()) {
                    nat.refresh_quests(book, brain.job, brain.nation);
                }
                if !self.profiles.is_empty() {
                    // Weigh its spot with its real strength at once.
                    brain.area_until = now;
                }
                // A saved set is looked at again at every login (hands, fit).
                brain.refit = true;
                self.brains[slot] = brain;
                self.counters.logins += 1;
                Some((id, session))
            }
            Err(error) => {
                tracing::warn!(%error, name = %ident.name, "a natural bot cannot log in");
                self.nat_bench[index].next_login = now + 10 * 60_000;
                None
            }
        }
    }
}

impl Brain {
    /// Absolute power adds its damage share of the caster's charisma to every
    /// spell hit while it lasts (as the player rule in `mage::damage`).
    pub(super) fn spell_power(
        &self,
        percent: u64,
        spell: Option<crate::monsters::MagicDamage>,
        now: u64,
    ) -> Option<crate::monsters::Power> {
        let mut power = self.strike_power_spell(percent, spell)?;
        if now < self.power_until
            && self.zone == self.power_zone
            && let (Some(magic), Some((_, (_, share, _)))) = (power.magic.as_mut(), self.power)
        {
            magic.bonus = magic.bonus.saturating_add(
                (u32::from(share.saturating_sub(100)) * u32::from(magic.charisma) / 100).min(32767)
                    as u16,
            );
        }
        Some(power)
    }

    /// A natural mage that has opened Absolute power (Master 2) keeps it up
    /// while it fights, like a player: the scroll must be in the bag (never
    /// consumed) and every cast uses up one Stone of Mage; without a stone,
    /// or the scroll, the skill is skipped. It also keeps a quarter of its
    /// mana for its spells. Returns whether it cast.
    pub(super) fn cast_power(&mut self, now: u64, acts: &mut Acts) -> bool {
        let Some((skill, (_, _, seconds))) = self.power else {
            return false;
        };
        if self.job != 3
            || self.power_at > now
            || (now < self.power_until && self.zone == self.power_zone)
            || self.supplies.mana < skill.info.mana
            || u32::from(self.supplies.mana - skill.info.mana) * 4
                < u32::from(self.supplies.max_mana)
        {
            return false;
        }
        let Some(nat) = self.nat.as_mut() else {
            return false;
        };
        if nat.count_of(economy::MASTER_SCROLL) == 0 || !nat.take_item(economy::MAGE_STONE, 1) {
            return false;
        }
        self.supplies.mana -= skill.info.mana;
        self.power_at = now + skill.info.cooldown_ms.max(skill.info.cast_ms);
        self.power_until = now + seconds * 1000;
        self.power_zone = self.zone;
        self.next_swing = now + skill.info.cast_ms.max(500);
        self.serial = self.serial.wrapping_add(1).max(1);
        for stage in [1u8, 3] {
            acts.out.push(Out {
                actor: self.id,
                target: Some(self.id),
                packet: skill_packet(stage, skill.id, self.id, self.id, 4, self.serial),
            });
        }
        true
    }

    /// A natural mage with Instantly Magic casts it right after its hardest
    /// spell went on recast: that spell follows a second time at once (`attack`).
    /// It needs the mana for both. Returns whether it cast.
    pub(super) fn cast_instant(&mut self, target: &MobView, now: u64, acts: &mut Acts) -> bool {
        let Some(skill) = self.instant.filter(|_| self.job == 3) else {
            return false;
        };
        if now < self.instant_at || now < self.instant_until {
            return false;
        }
        let might = self.might(target);
        let hardest = builds::instant_spell(&self.skills, u16::MAX, &might)
            .map(|i| self.skills[i])
            .filter(|s| s.info.cooldown_ms >= 10_000 && s.ready_at > now + 2_000);
        let Some(hardest) = hardest.filter(|s| {
            u32::from(s.info.mana) + u32::from(skill.info.mana) <= u32::from(self.supplies.mana)
        }) else {
            return false;
        };
        // (Not on a monster that is as good as dead.)
        if (target.hp as f32) < might.damage(&hardest.info) / 4.0 {
            return false;
        }
        self.supplies.mana -= skill.info.mana;
        self.instant_at = now + skill.info.cooldown_ms;
        self.instant_until = now + skill.info.cooldown_ms;
        self.next_swing = now + skill.info.cast_ms.max(500);
        self.serial = self.serial.wrapping_add(1).max(1);
        for stage in [1u8, 3] {
            acts.out.push(Out {
                actor: self.id,
                target: Some(self.id),
                packet: skill_packet(stage, skill.id, self.id, self.id, 4, self.serial),
            });
        }
        true
    }

    /// A natural priest in a party that has opened Malice casts it on its
    /// target from time to time, by the table's mana, cast time and recast
    /// time. Returns whether it cast.
    pub(super) fn cast_malice(
        &mut self,
        target: u16,
        now: u64,
        distance: f32,
        acts: &mut Acts,
    ) -> bool {
        let Some((skill, (category, percent, seconds))) = self.malice else {
            return false;
        };
        // (Curses on players and their bots are not worked out.)
        if self.war.is_some() {
            return false;
        }
        if self.party.is_none()
            || self.malice_at > now
            || self
                .malice_target
                .is_some_and(|(id, until)| id == target && now < until)
            || skill.info.mana > self.supplies.mana
            || distance > 12.0
            || self.rng.range(1, 100) > MALICE_PERCENT
        {
            return false;
        }
        self.supplies.mana -= skill.info.mana;
        self.malice_at = now + skill.info.cooldown_ms.max(skill.info.cast_ms);
        self.malice_target = Some((target, now + seconds * 1000));
        self.next_swing = now + skill.info.cast_ms.max(500);
        self.serial = self.serial.wrapping_add(1).max(1);
        for stage in [1u8, 3] {
            acts.out.push(Out {
                actor: self.id,
                target: Some(target),
                packet: skill_packet(stage, skill.id, self.id, target, 4, self.serial),
            });
        }
        acts.curses.push((
            self.id,
            target,
            crate::monsters::Curse {
                category,
                percent,
                duration_ms: seconds * 1000,
            },
            self.pos(),
        ));
        true
    }

    /// Takes the skills the bot has opened (its tree points, class and bow) from
    /// the skill table, with the table's own mana, cast time and recast time.
    pub(super) fn refit_kit(&mut self, config: &Config, class: u16, fighting: &str) {
        let archer = self.job == 2 && fighting == "archer";
        let mut kit = builds::kit(config, class, self.level, &self.points, archer, self.job);
        for spell in &mut kit.area {
            if let Some(old) = self
                .area_spells
                .iter()
                .find(|o| o.skill.id == spell.skill.id)
            {
                spell.skill.ready_at = old.skill.ready_at;
            }
        }
        let heals = kit.heals.iter_mut().chain(kit.group_heals.iter_mut());
        for skill in kit.attacks.iter_mut().chain(heals) {
            if let Some(old) = self
                .skills
                .iter()
                .chain(&self.heals)
                .chain(&self.group_heals)
                .find(|old| old.id == skill.id)
            {
                skill.ready_at = old.ready_at;
            }
        }
        self.skills = kit.attacks;
        self.heals = kit.heals;
        self.malice = kit.malice;
        self.power = kit.power;
        self.instant = kit.instant;
        self.group_heals = kit.group_heals;
        self.area_spells = kit.area;
    }
}

/// A natural bot's attack skills deal damage at once: a spell with only a
/// damage-over-time part (no direct damage, whose first hit would roll a
/// physical blow) is left out. Heals stay.
#[cfg(test)]
pub(super) fn direct_damage_only(skills: &mut Vec<Skill>) {
    skills.retain(|s| {
        s.info.kind != 3 || s.info.heal > 0 || s.info.magic.is_some_and(|m| m.first > 0)
    });
}

// ---- Choosing a spot -----------------------------------------------------

/// One kind of monster an area holds, as the world shows it.
#[derive(Clone, Debug)]
pub(crate) struct PoolMob {
    pub proto: u16,
    /// Spawns of it inside the area and seconds to respawn.
    pub count: u32,
}

/// What a natural bot fights with, as numbers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fighter {
    pub level: u8,
    pub attack: f64,
    /// A spell's damage per cast (0 for a non-caster).
    pub spell: f64,
}

impl Config {
    /// Experience from level 1 up to this level and `xp` into it.
    pub(crate) fn total_xp(&self, level: u8, xp: u64) -> u64 {
        (1..level)
            .map(|l| self.thresholds.get(usize::from(l)).copied().unwrap_or(0))
            .fold(xp, u64::saturating_add)
    }
}

impl Brain {
    /// This bot's strength in numbers.
    pub(super) fn fighter(&self) -> Fighter {
        let power = self.power_percent() as f64 / 100.0;
        let charisma = f64::from(self.charisma.saturating_add(self.stats.bonus_stats[4]));
        let spell = self
            .skills
            .iter()
            .filter_map(|s| s.info.magic)
            .filter(|m| m.first > 0)
            .map(|m| f64::from(m.first) * charisma / 186.0 * 230.0 / 250.0 * power)
            .fold(0.0, f64::max);
        Fighter {
            level: self.level,
            attack: f64::from(self.stats.attack.max(1)) * power,
            spell,
        }
    }
}

/// A spot a group may hunt in: its area, what it is worth an hour and the
/// monsters of it that are safe.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub area: usize,
    pub safe: Vec<u16>,
    /// Spawns of the safe kinds in the area (0 before the world is read).
    pub mobs: u32,
    /// Members whose active quests want a safe monster of the area.
    pub wanted: usize,
    /// Of those, the members whose quest there pays a gear upgrade. Only when
    /// it is every member (a quest party, or a solo bot with the quest) may
    /// the group join a full spot.
    pub gear_wanted: usize,
    /// A quest spot (`Area::quest`) not every member has the quest of: taken
    /// only when no ordinary spot has room.
    pub overflow: bool,
}

/// Simulation: big parties hunt only where the spot's name holds one of
/// `SIM_ONLY` (`|` between).
#[cfg(test)]
fn sim_only(name: &str) -> bool {
    std::env::var("SIM_ONLY").map_or(true, |v| v.split('|').any(|v| name.contains(v)))
}
#[cfg(not(test))]
fn sim_only(_: &str) -> bool {
    true
}

/// Whether two bots (or parties) belong in one party by their gear-upgrade
/// quests (owner rule: those with the quest form a quest party and hunt until
/// it is done, the others form their own): both hold none, or they share a
/// monster the quests want.
pub(super) fn quest_kin(a: &[u16], b: &[u16]) -> bool {
    if a.is_empty() || b.is_empty() {
        return a.is_empty() && b.is_empty();
    }
    a.iter().any(|t| b.contains(t))
}

impl Squad {
    /// The monsters wanted by the bot's active gear-upgrade quests (none for a
    /// bot without a quest, or before its gear notes are made).
    pub(super) fn gear_of(&self, config: &Config, slot: usize) -> Vec<u16> {
        let b = &self.brains[slot];
        match (b.nat.as_ref(), config.quests()) {
            (Some(n), Some(book)) if !n.targets.is_empty() => n.gear_targets(book, b.job, b.nation),
            _ => Vec::new(),
        }
    }

    /// Whether a member still needs a monster of the area for a gear quest.
    pub(super) fn quest_wanted_at(&self, config: &Config, members: &[usize], area: usize) -> bool {
        let protos = &config.areas[area].protos;
        members
            .iter()
            .any(|&m| self.gear_of(config, m).iter().any(|t| protos.contains(t)))
    }

    fn group_fighters(&self, members: &[usize]) -> Vec<Fighter> {
        let mixed = members.iter().any(|&m| self.brains[m].job != 4);
        members
            .iter()
            .map(|&m| {
                let b = &self.brains[m];
                let mut fighter = b.fighter();
                if mixed && b.job == 4 {
                    fighter.attack = 0.0;
                    fighter.spell = 0.0;
                }
                fighter
            })
            .collect()
    }

    /// Reads the monsters of every natural area from the world (every five
    /// minutes): which kinds there are and how many spawn slots each has (owner
    /// rule: a spot's capacity follows its spawns, not the monsters alive at
    /// the moment, `World::spawn_view`).
    pub(super) fn refresh_profiles(&mut self, world: &World, config: &Config, now: u64) {
        if now < self.next_profiles {
            return;
        }
        self.next_profiles = now + 5 * 60_000;
        let mut zones: Vec<u8> = config.areas.iter().map(|a| a.zone).collect();
        zones.sort_unstable();
        zones.dedup();
        let view = world.spawn_view(&zones);
        let mut profiles = Self::profile_areas(config, &view);
        // Monsters that all wandered off for a moment do not empty a spot: its
        // quests would be given up and its parties never called.
        for (area, kinds) in std::mem::take(&mut self.profiles) {
            // (A single quest monster of Eslant is gone for hours once dead.)
            if config.areas[area].lone_quest() {
                continue;
            }
            profiles.entry(area).or_insert(kinds);
        }
        self.profiles = profiles;
    }

    /// What every area (seeded ones too: a natural bot may hunt in them) holds
    /// of each monster kind in a world view (count: one per slot in the view,
    /// so a spawn view gives the area's capacity).
    pub(crate) fn profile_areas(
        config: &Config,
        view: &[crate::monsters::MobView],
    ) -> HashMap<usize, Vec<PoolMob>> {
        let mut profiles = HashMap::new();
        for (i, a) in config.areas.iter().enumerate() {
            let mut kinds: Vec<PoolMob> = Vec::new();
            for m in view.iter().filter(|m| {
                m.zone == a.zone
                    && a.protos.contains(&m.prototype)
                    && (f32::from(m.x) / 10.0 - a.x).hypot(f32::from(m.z) / 10.0 - a.z) <= a.radius
                    // (A quest monster of Eslant takes hours to come back: its
                    // spot is one while it lives.)
                    && (m.respawn_seconds <= config.settings.max_respawn_seconds
                        || (a.lone_quest() && m.hp > 0))
            }) {
                if let Some(k) = kinds.iter_mut().find(|k| k.proto == m.prototype) {
                    k.count += 1;
                } else {
                    kinds.push(PoolMob {
                        proto: m.prototype,
                        count: 1,
                    });
                }
            }
            if !kinds.is_empty() {
                profiles.insert(i, kinds);
            }
        }
        profiles
    }

    /// The group's level for the owner's bands: a solo bot's level, a party's
    /// average.
    fn group_level(group: &[Fighter]) -> u8 {
        let sum: u32 = group.iter().map(|f| u32::from(f.level)).sum();
        u8::try_from(sum / group.len().max(1) as u32).unwrap_or(u8::MAX)
    }

    /// Hunting groups (parties and solo natural bots) in each area, leaving
    /// out `members`.
    pub(super) fn groups_per_area(&self, config: &Config, members: &[usize]) -> Vec<usize> {
        let mut seen: HashSet<(usize, bool, u32)> = HashSet::new();
        // The members' own party is no other group.
        let own: Vec<u32> = members
            .iter()
            .filter_map(|&m| self.brains[m].party)
            .collect();
        for (slot, b) in self.brains.iter().enumerate() {
            if !b.natural()
                || b.party.is_some_and(|p| own.contains(&p))
                || matches!(b.state, State::Away)
                || b.plan != Plan::Hunt
                || members.contains(&slot)
                || b.area >= config.areas.len()
            {
                continue;
            }
            let key = b.party.map_or((false, u32::from(b.id)), |p| (true, p));
            seen.insert((b.area, key.0, key.1));
        }
        let mut out = vec![0; config.areas.len()];
        for (area, _, _) in seen {
            out[area] += 1;
        }
        out
    }

    /// How many monsters spawn at a spot (0: unknown).
    pub(super) fn spot_mobs(&self, area: usize) -> u32 {
        let kinds = self.profiles.get(&area);
        kinds.map_or(0, |k| k.iter().map(|k| k.count).sum())
    }

    /// A random number for the spot choice (a splitmix64 step of the seed).
    fn pick_roll(&self) -> u64 {
        let seed = self
            .pick
            .fetch_add(0x9E37_79B9_7F4A_7C15, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Every natural area (of `zones`) suitable for the group (owner rule):
    /// natural-open for its nation, the group's level (a solo bot's, a party's
    /// average) inside the area's band, the group big enough for the area's
    /// `min_party`, room in the area, not closed to a member by two deaths and
    /// reachable. Before the
    /// world has been read an area is judged by its band alone; afterwards an
    /// area it shows no monster of is no spot. `safe` lists the area's monsters.
    pub(super) fn candidates(
        &self,
        config: &Config,
        nation: u8,
        zones: &[u8],
        members: &[usize],
        occ: &[usize],
    ) -> Vec<Candidate> {
        let group = self.group_fighters(members);
        let level = Self::group_level(&group);
        let size = members.len();
        let mut out = Vec::new();
        let healed = members.iter().any(|&m| self.brains[m].job == 4);
        let formed = || {
            let spare = members.iter().map(|&m| self.brains[m].spare_forms());
            spare.sum::<i64>() >= 0
        };
        let open = |a: &Area| {
            healed
                && (super::quests::open_to_parties(a, level)
                    || (size >= super::quests::ESLANT_PARTY
                        && super::mages::party_form_level(a).is_some_and(|low| level >= low)
                        && formed()))
        };
        // (Those at the cap have no quest to risk their lives for.)
        let few_at_the_cap =
            size < super::quests::ESLANT_PARTY && members.iter().all(|&m| self.brains[m].veteran());
        // Spots a rare boss stands near: used only when nothing else suits.
        let mut marked = Vec::new();
        // Each member's gear-quest monsters, worked out once for all areas.
        let gear: Vec<Vec<u16>> = members.iter().map(|&m| self.gear_of(config, m)).collect();
        for (i, a) in config.areas.iter().enumerate() {
            if !zones.contains(&a.zone)
                || !members.iter().all(|&m| a.open(self.brains[m].nation, true))
                || a.min_party > size
                || (a.mages && !open(a))
                || (few_at_the_cap && a.quest && matches!(a.zone, 11 | 12))
                || (size >= BIG_PARTY[0] && !sim_only(&a.name))
                || self.claims.claimed(i)
                || occ
                    .get(i)
                    .is_some_and(|&o| o + size > config.area_cap(true))
                || members.iter().any(|&m| {
                    self.brains[m].banned_from(config, &a.name)
                        || self.brains[m]
                            .hunt_avoid_area
                            .is_some_and(|(area, _)| area == i)
                })
                || (config.terrain.has_zone(a.zone) && config.route_to_area(i, nation).is_empty())
            {
                continue;
            }
            if (level < a.level[0] && !open(a))
                || level > a.level[1].saturating_add(GEAR_QUEST_OVER)
            {
                continue;
            }
            let (safe, mobs) = match self.profiles.get(&i) {
                Some(kinds) => (
                    kinds.iter().map(|k| k.proto).collect::<Vec<_>>(),
                    kinds.iter().map(|k| k.count).sum(),
                ),
                None if self.profiles.is_empty() => (Vec::new(), 0),
                None => continue,
            };
            // A quest raises a spot's rank (`best_spot`): members whose
            // active quests want a monster of it.
            let wanting = members
                .iter()
                .filter(|&&m| {
                    self.brains[m]
                        .nat
                        .as_ref()
                        .is_some_and(|n| n.targets.iter().any(|t| safe.contains(t)))
                })
                .count();
            // Those whose quest there pays a gear upgrade (owner rule: a
            // quest party, all of whose members have one there, may join a
            // full spot, see `best_spot`).
            let gear_wanting = if wanting == 0 {
                0
            } else {
                gear.iter()
                    .filter(|g| g.iter().any(|t| safe.contains(t)))
                    .count()
            };
            // Above the band only for a gear quest of every member (the reward
            // is worth the easier monsters).
            if level > a.level[1] && gear_wanting < members.len() {
                continue;
            }
            let candidate = Candidate {
                area: i,
                safe,
                mobs,
                wanted: wanting,
                gear_wanted: gear_wanting,
                overflow: a.quest
                    && gear_wanting < members.len()
                    // (Owner rule: every party hunts at every spot; Eslant's
                    // from the level it can live there.)
                    && !(size > 1 && matches!(a.zone, 1 | 2))
                    && !open(a),
            };
            if self.boss_areas.iter().any(|&(area, _)| area == i) {
                marked.push(candidate);
            } else {
                out.push(candidate);
            }
        }
        if out.is_empty() {
            out = marked;
        }
        out
    }

    /// When no spot is suitable: the spot of the zones whose band lies closest
    /// below the group's level (else the closest above) that has room (owner
    /// rule: a full spot is skipped, the bot takes the best one it finds free),
    /// random among the spots of that band; only when no spot anywhere has
    /// room, the least occupied one of the closest band. A spot is never one a
    /// smaller group may not choose and never one closed to a member.
    pub(super) fn fallback_spot(
        &self,
        config: &Config,
        nation: u8,
        zones: &[u8],
        members: &[usize],
        occ: &[usize],
    ) -> Option<Candidate> {
        let group = self.group_fighters(members);
        let level = Self::group_level(&group);
        let size = members.len();
        let mobs_of = |i: usize| -> u32 {
            self.profiles
                .get(&i)
                .map_or(0, |kinds| kinds.iter().map(|k| k.count).sum())
        };
        let groups = self.groups_per_area(config, members);
        // (rank, area, has room); spots a rare boss stands near only count when
        // nothing else does.
        let mut best: Vec<(u8, usize, bool)> = Vec::new();
        let mut marked: Vec<(u8, usize, bool)> = Vec::new();
        for (i, a) in config.areas.iter().enumerate() {
            if !zones.contains(&a.zone)
                || !members.iter().all(|&m| a.open(self.brains[m].nation, true))
                || a.min_party > size
                || a.quest
                || a.mages
                || self.claims.claimed(i)
                || members.iter().any(|&m| {
                    self.brains[m].banned_from(config, &a.name)
                        || self.brains[m]
                            .hunt_avoid_area
                            .is_some_and(|(area, _)| area == i)
                })
                || (config.terrain.has_zone(a.zone) && config.route_to_area(i, nation).is_empty())
                || (!self.profiles.is_empty() && !self.profiles.contains_key(&i))
            {
                continue;
            }
            // Bands below the level rank first (0), then those above (1).
            let above = u8::from(a.level[1] >= level && a.level[0] > level);
            let rank = above * 128 + Config::band_gap(a, level).min(127);
            let occupied = occ.get(i).copied().unwrap_or(0);
            let room = occupied + size <= config.area_cap(true) && spot_fits(mobs_of(i), groups[i]);
            if self.boss_areas.iter().any(|&(area, _)| area == i) {
                marked.push((rank, i, room));
            } else {
                best.push((rank, i, room));
            }
        }
        if best.is_empty() {
            best = marked;
        }
        let roll = self.pick_roll();
        let free_rank = best.iter().filter(|b| b.2).map(|b| b.0).min();
        let area = match free_rank {
            Some(rank) => {
                let tied: Vec<usize> = best
                    .iter()
                    .filter(|b| b.2 && b.0 == rank)
                    .map(|b| b.1)
                    .collect();
                tied[(roll % tied.len() as u64) as usize]
            }
            None => {
                let top = best.iter().map(|b| b.0).min()?;
                let least = best
                    .iter()
                    .filter(|b| b.0 == top)
                    .map(|b| occ.get(b.1).copied().unwrap_or(0))
                    .min()?;
                let tied: Vec<usize> = best
                    .iter()
                    .filter(|b| b.0 == top && occ.get(b.1).copied().unwrap_or(0) == least)
                    .map(|b| b.1)
                    .collect();
                tied[(roll % tied.len() as u64) as usize]
            }
        };
        let (safe, mobs) = self.profiles.get(&area).map_or((Vec::new(), 0), |kinds| {
            (
                kinds.iter().map(|k| k.proto).collect(),
                kinds.iter().map(|k| k.count).sum(),
            )
        });
        Some(Candidate {
            area,
            safe,
            mobs,
            wanted: 0,
            gear_wanted: 0,
            overflow: false,
        })
    }

    /// The zones every member of the group may enter (and so choose spots
    /// in): a mixed-nation party of Moradon has Moradon only.
    pub(super) fn group_zones(&self, members: &[usize]) -> Vec<u8> {
        let mut zones: Option<Vec<u8>> = None;
        for &m in members {
            let b = &self.brains[m];
            let own = Self::natural_zones(b.nation, b.level);
            zones = Some(match zones {
                None => own,
                Some(z) => z.into_iter().filter(|x| own.contains(x)).collect(),
            });
        }
        zones.unwrap_or_default()
    }

    /// The zones a group may choose spots in from `zone`: its own, and for a
    /// big party the zones every member may enter, once every member has
    /// stayed `ZONE_STAY_MINUTES` where it arrived.
    pub(super) fn party_zones(&self, members: &[usize], zone: u8, now: u64) -> Vec<u8> {
        if members.len() < BIG_PARTY[0] || members.iter().any(|&m| now < self.brains[m].transfer_cd)
        {
            return vec![zone];
        }
        let mut zones = self.group_zones(members);
        if !zones.contains(&zone) {
            zones.push(zone);
        }
        zones
    }

    /// A joiner or a merged member takes over the spot judgement of its
    /// party's leader (area, monster list), as the player parties do.
    pub(super) fn adopt_spot(&mut self, member: usize, leader: usize) {
        let (area, safe, safe_area) = {
            let l = &self.brains[leader];
            (l.area, l.safe.clone(), l.safe_area)
        };
        let b = &mut self.brains[member];
        b.area = area;
        b.safe = safe;
        b.safe_area = safe_area;
        b.hunt_empty_since = None;
    }

    /// The zones a bot of this nation and level may be in.
    pub(super) fn natural_zones(nation: u8, level: u8) -> Vec<u8> {
        [10 + nation, nation, 21]
            .into_iter()
            .filter(|&zone| level >= crate::zone_rules::rule(zone).min_level)
            .collect()
    }

    /// A spot of `zones` for the group, chosen at random with the same chance
    /// for each suitable one (owner rule: an even spread over the spots).
    /// Crowding only filters: a spot `spot_fits` refuses (another group with
    /// fewer than `MOBS_PER_GROUP` monsters each) is skipped for every
    /// group, unless no spot has room (then the fewest groups); only a quest
    /// party (owner rule: every member, or the solo bot, has a gear-upgrade
    /// quest there, `gear_wanted`) may join a full spot (a party with one
    /// questing member does not: those with the quest form their own party,
    /// see `form_natural_parties`), an XP or Noah quest only ranks among the spots with room. For a
    /// solo bot a spot with fewer than `QUEST_SPOT_SHARE` of three monsters
    /// per bot is left to the groups with a quest there (unless none remains).
    /// Among the spots with room, a group with quests there chooses among the
    /// quest spots.
    pub(super) fn best_spot(
        &self,
        config: &Config,
        nation: u8,
        zones: &[u8],
        members: &[usize],
        occ: &[usize],
    ) -> Option<Candidate> {
        let mut spots = self.candidates(config, nation, zones, members, occ);
        let share = |c: &Candidate| {
            if c.mobs == 0 {
                return 1.0;
            }
            let here = occ.get(c.area).map_or(0.0, |&o| o as f64);
            let bots = here + members.len() as f64;
            (f64::from(c.mobs) / (bots * MOBS_PER_BOT)).min(1.0)
        };
        let groups = self.groups_per_area(config, members);
        let enough = |c: &Candidate| spot_fits(c.mobs, groups[c.area]);
        // A gear-upgrade quest spot also passes the share rule (owner rule).
        let quest_party = |c: &Candidate| c.gear_wanted == members.len();
        let share = |c: &Candidate| if quest_party(c) { 1.0 } else { share(c) };
        // Owner rule: only a quest party (all members on a gear-upgrade
        // quest there) lifts the capacity rule; other quests rank among the
        // spots with room below.
        let open = |c: &Candidate| enough(c) || quest_party(c);
        // Quest spots take other groups only when no ordinary spot has room.
        if spots.iter().any(|c| !c.overflow && open(c)) {
            spots.retain(|c| !c.overflow);
        }
        if spots.iter().any(open) {
            spots.retain(open);
        } else if let Some(least) = spots.iter().map(|c| groups[c.area]).min() {
            // Every spot is taken: the ones with the fewest groups, never a
            // random one.
            spots.retain(|c| groups[c.area] == least);
        }
        // (At the level cap the loot counts, not the quests.)
        if self.keep_rich(members, &mut spots) {
            let at = (self.pick_roll() % spots.len() as u64) as usize;
            return Some(spots.swap_remove(at));
        }
        // A party goes where every one of its members has a gear quest before
        // a spot only some of them need.
        if members.len() > 1 && spots.iter().any(quest_party) {
            spots.retain(quest_party);
        }
        if members.len() == 1
            && spots
                .iter()
                .any(|c| c.wanted > 0 || share(c) >= QUEST_SPOT_SHARE)
        {
            spots.retain(|c| c.wanted > 0 || share(c) >= QUEST_SPOT_SHARE);
        }
        if spots
            .iter()
            .any(|c| c.wanted > 0 && share(c) >= QUEST_SPOT_SHARE)
        {
            spots.retain(|c| c.wanted > 0 && share(c) >= QUEST_SPOT_SHARE);
        }
        if spots.is_empty() {
            return None;
        }
        let at = (self.pick_roll() % spots.len() as u64) as usize;
        Some(spots.swap_remove(at))
    }

    /// The zone a natural bot belongs in: its own while a spot there suits its
    /// group; otherwise the first zone (Eslant, homeland, Moradon) with one.
    /// Before the world has been read, the level rule of `Config::best_zone`.
    pub(super) fn natural_zone(&self, config: &Config, slot: usize) -> Option<u8> {
        let b = &self.brains[slot];
        let (nation, level, zone) = (b.nation, b.level, b.zone);
        // (A claimed spot is given up by `yield_claimed`, not by a zone move.)
        // No zone has a spot of its level for it alone: rather the nearest one of
        // its homeland (`fallback_spot`) than Moradon's beginners.
        let by_level = |low: u8| {
            config.best_zone(nation, level, zone).or_else(|| {
                (zone == 21 && Self::natural_zones(nation, low).contains(&nation)).then_some(nation)
            })
        };
        if self.profiles.is_empty() && !self.claims.claimed(b.area) {
            return by_level(level);
        }
        if self.claims.claimed(b.area) {
            return Some(zone);
        }
        let mut occ = self.occupancy_of(config, true);
        occ[b.area] = occ[b.area].saturating_sub(1);
        let members = self.hunting_group(slot);
        let low = members
            .iter()
            .map(|&m| self.brains[m].level)
            .min()
            .unwrap_or(level);
        let zones = Self::natural_zones(nation, low);
        if zones.contains(&zone)
            && self
                .best_spot(config, nation, &[zone], &members, &occ)
                .is_some()
        {
            return Some(zone);
        }
        zones
            .iter()
            .copied()
            .filter(|&z| z != zone)
            .find(|&z| {
                self.best_spot(config, nation, &[z], &members, &occ)
                    .is_some()
            })
            .or_else(|| by_level(low))
    }

    /// Whether the bot walks to another zone with its party and waits to
    /// gather there again.
    pub(super) fn regrouping(&self, slot: usize) -> bool {
        let name = &self.brains[slot].name;
        self.regroups
            .iter()
            .any(|r| r.members.iter().any(|(s, n)| *s == slot && n == name))
    }

    /// A party that chose a spot in another zone: every member leaves the
    /// party and walks through the exit; `gather_regroups` forms it again
    /// once they have arrived (a member that cannot go just leaves).
    pub(super) fn regroup_to(
        &mut self,
        config: &Config,
        members: &[usize],
        area: usize,
        safe: Vec<u16>,
        now: u64,
    ) {
        let zone = config.areas[area].zone;
        let mut going = Vec::new();
        for &m in members {
            let ready = self.brains[m].plan == Plan::Hunt
                && matches!(
                    self.brains[m].state,
                    State::Idle { .. } | State::Rest | State::Fight { .. }
                );
            self.leave_party(m, now, !ready);
            if !ready {
                self.brains[m].area_until = now;
                continue;
            }
            self.set_plan(m, Plan::Transfer, now);
            let b = &mut self.brains[m];
            b.transfer_to = zone;
            b.after = None;
            going.push((m, b.name.clone()));
        }
        if going.len() >= 2 {
            self.regroups.push(Regroup {
                members: going,
                zone,
                area,
                safe,
                deadline: now + REGROUP_WAIT_MS,
            });
        }
    }

    /// Forms again the parties that moved to another zone once every member
    /// has arrived (or the wait is over: then those that did).
    pub(super) fn gather_regroups(&mut self, config: &Config, now: u64) {
        let regroups = std::mem::take(&mut self.regroups);
        for r in regroups {
            let mut here = Vec::new();
            let mut pending = false;
            for (slot, name) in &r.members {
                let b = &self.brains[*slot];
                if b.name != *name
                    || !b.natural()
                    || matches!(b.state, State::Away | State::Dead { .. })
                {
                    continue;
                }
                if b.zone == r.zone && b.plan == Plan::Hunt && b.party.is_none() {
                    here.push(*slot);
                } else if b.plan == Plan::Transfer {
                    pending = true;
                }
            }
            if pending && now < r.deadline {
                self.regroups.push(r);
                continue;
            }
            if here.len() < 2 {
                continue;
            }
            self.make_party(config, &here, now);
            if self.claims.claimed(r.area) {
                continue;
            }
            let [lo, hi] = config.settings.area_minutes;
            let until = now + self.rng.range(lo, hi) * 60_000;
            // (Too few came for the spot: they choose another at once.)
            let short =
                config.areas[r.area].eslant_quest() && here.len() < config.areas[r.area].min_party;
            let quest_stay =
                !short && config.areas[r.area].quest && self.quest_wanted_at(config, &here, r.area);
            for &m in &here {
                self.brains[m].area = r.area;
                self.brains[m].area_until = if short { now } else { until };
                self.brains[m].quest_stay = quest_stay;
            }
            if config.areas[r.area].eslant_quest()
                && !short
                && let Some(party) = self.brains[here[0]]
                    .party
                    .and_then(|p| self.parties.get_mut(&p))
            {
                party.until = party.until.max(now + quests::ESLANT_TOGETHER_MS);
            }
            self.settle(&here, &r.safe, r.area);
            if config.areas[r.area].mages {
                self.mages_arrived(config, &here, r.area, now);
            }
        }
    }

    /// The bot with the party members that hunt (itself alone otherwise).
    pub(super) fn hunting_group(&self, slot: usize) -> Vec<usize> {
        self.party_slots(slot)
            .into_iter()
            .filter(|&m| self.brains[m].plan == Plan::Hunt)
            .collect()
    }

    /// Every few minutes: the monsters some spot of its zones holds that are
    /// safe for the bot, alone or in the party the spot asks for
    /// (`Brain::huntable`), ignoring how crowded the spots are.
    pub(super) fn refresh_huntable(&mut self, config: &Config, slot: usize, now: u64) {
        if now < self.brains[slot].huntable_at {
            return;
        }
        self.brains[slot].huntable_at = now + 5 * 60_000;
        if self.profiles.is_empty() {
            self.brains[slot].huntable = None;
            return;
        }
        let (nation, level) = (self.brains[slot].nation, self.brains[slot].level);
        let zones = Self::natural_zones(nation, level);
        let occ = vec![0; config.areas.len()];
        // What it can hunt alone first, claimed spots included: a quest is not
        // dropped as unhuntable while a player has the spot.
        let claims = std::mem::take(&mut self.claims);
        let mut all: Vec<u16> = self
            .candidates(config, nation, &zones, &[slot], &occ)
            .into_iter()
            .flat_map(|c| c.safe)
            .collect();
        self.claims = claims;
        // The spots only a party may choose count too: it takes their quests
        // alone, keeps them when its party ends and finds companions for them
        // (`quest_kin`). Without this every such quest was given up the
        // moment the bot stood alone.
        // `gear` also holds those of the spots it has outgrown a little, which
        // only a gear-upgrade quest leads it to (`candidates`).
        let mut gear = Vec::new();
        for (i, area) in config.areas.iter().enumerate() {
            // (A quest spot serves the gear quests only.)
            let inside = level <= area.level[1] && !area.quest && !area.mages;
            if area.min_party <= BIG_PARTY[1]
                && (area.min_party > 1 || !inside)
                && zones.contains(&area.zone)
                && area.open(nation, true)
                && level >= area.level[0]
                && level <= area.level[1].saturating_add(GEAR_QUEST_OVER)
                && !self.brains[slot].banned_from(config, &area.name)
                && !(config.terrain.has_zone(area.zone)
                    && config.route_to_area(i, nation).is_empty())
                && let Some(kinds) = self.profiles.get(&i)
            {
                let to = if inside { &mut all } else { &mut gear };
                to.extend(kinds.iter().map(|k| k.proto));
            }
        }
        all.sort_unstable();
        all.dedup();
        gear.extend(all.iter().copied());
        gear.sort_unstable();
        gear.dedup();
        if let Some(nat) = self.brains[slot].nat.as_mut() {
            nat.gear_huntable = gear;
        }
        self.brains[slot].huntable = Some(all);
    }

    /// What a party hunts for its members' quests: the safe monsters any of
    /// them wants (the party kills together and every member counts the kill).
    pub(super) fn group_focus(&self, members: &[usize], safe: &[u16]) -> Option<Vec<u16>> {
        let mut wanted: Vec<u16> = members
            .iter()
            .filter_map(|&m| self.brains[m].nat.as_ref())
            .flat_map(|n| n.targets.iter().copied())
            .filter(|t| safe.contains(t))
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        (!wanted.is_empty()).then_some(wanted)
    }

    /// Sets the safe monsters of the spot (area) a group was sent to.
    pub(super) fn settle(&mut self, members: &[usize], safe: &[u16], area: usize) {
        for &m in members {
            self.brains[m].safe = safe.to_vec();
            self.brains[m].safe_area = area;
        }
    }
}

// ---- Test access ---------------------------------------------------------

/// Natural bots as the tests see them.
#[cfg(test)]
impl Squad {
    /// Every natural character: those logged in and those on the bench.
    pub(crate) fn natural_idents(&self, config: &Config) -> Vec<Identity> {
        self.brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.identity(config))
            .chain(self.nat_bench.iter().cloned())
            .collect()
    }

    /// Ids of the natural bots logged in.
    pub(crate) fn natural_ids(&self) -> Vec<u16> {
        self.brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.id)
            .collect()
    }

    /// What a logged-in natural bot owns.
    pub(crate) fn natural_data(&self, id: u16) -> NatData {
        *self.brains[Self::slot(id)]
            .nat
            .clone()
            .expect("a natural bot")
    }

    /// The player's death experience loss for a logged-in bot.
    pub(crate) fn natural_dies(&mut self, config: &Config, id: u16) {
        self.brains[Self::slot(id)].lose_on_death(config);
    }

    /// Gives a bot a level and a share of the next one without any rule.
    pub(crate) fn natural_set_progress(&mut self, id: u16, level: u8, xp: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.level = level;
        b.xp = xp;
        b.leveled = true;
        b.row_dirty = true;
    }

    /// Plays all of the day's budget but a little (the bot stops soon).
    pub(crate) fn natural_spend_budget(&mut self, id: u16) {
        let b = &mut self.brains[Self::slot(id)];
        let nat = b.nat.as_mut().expect("a natural bot");
        nat.played_ms = nat.budget_ms;
        b.row_dirty = true;
    }

    /// Puts the bot in its own day at `now` (each bot's day starts at an hour
    /// of its own, which a test that jumps ahead may cross).
    pub(crate) fn natural_same_day_for_test(&mut self, id: u16, now: u64) {
        let nat = self.brains[Self::slot(id)].nat.as_mut().unwrap();
        nat.day = nat.today(now);
    }

    /// Lets natural bots wear what they carry now (as the tick does).
    pub(crate) fn natural_names(&self) -> Vec<String> {
        self.natural_idents_names()
    }

    fn natural_idents_names(&self) -> Vec<String> {
        self.brains
            .iter()
            .filter(|b| b.natural() && !matches!(b.state, State::Away))
            .map(|b| b.name.clone())
            .chain(self.nat_bench.iter().map(|i| i.name.clone()))
            .collect()
    }
}

#[cfg(test)]
impl Squad {
    /// Hands the loot a kill queued to the bots (tests).
    pub(crate) fn deliver(&mut self, config: &Config, deps: &Deps, loots: Vec<NaturalLoot>) {
        self.deliver_loot(config, deps, loots);
    }

    /// Runs the budget clock (tests).
    pub(crate) fn clock(&mut self, now: u64, dt: u64) {
        self.natural_clock(now, dt);
    }

    /// Bots waiting for their next session (tests).
    pub(crate) fn benched(&self) -> &[Identity] {
        &self.nat_bench
    }
}

#[cfg(test)]
impl Squad {
    /// One line on what a bot is doing and, standing idle, why (tests): state,
    /// plan, area, position and the monsters it sees against its rules.
    pub(crate) fn state_dump(&self, config: &Config, world: &World, id: u16) -> String {
        let b = &self.brains[Self::slot(id)];
        let state = match b.state {
            State::Idle { until } => format!("idle until {until}"),
            State::Walk => format!("walk ({} points)", b.path.len()),
            State::Fight { mob } => format!("fight {mob}"),
            State::Rest => "rest".into(),
            State::Dead { .. } => "dead".into(),
            State::Away => "away".into(),
        };
        let view = world.hunt_view(&[b.zone]);
        let claims = HashMap::new();
        let eligible = view
            .iter()
            .filter(|m| b.eligible(config, m, &claims, u8::MAX))
            .count();
        format!(
            "{} L{} {state} plan {:?} area {} at ({:.0},{:.0}) safe {} monsters in view {} eligible {} avoid {:?} path {} swing_in {} cast {} role {:?} stand {}",
            b.name,
            b.level,
            b.plan,
            config.areas[b.area].name,
            b.x,
            b.z,
            b.safe_here().map_or(0, <[u16]>::len),
            view.len(),
            eligible,
            b.avoid,
            b.path.len(),
            b.next_swing,
            b.cast.is_some(),
            b.role,
            b.stand
        )
    }

    /// Edits what a logged-in natural bot owns (tests).
    pub(crate) fn natural_edit(&mut self, id: u16, edit: impl FnOnce(&mut NatData)) {
        let b = &mut self.brains[Self::slot(id)];
        edit(b.nat.as_mut().expect("a natural bot"));
        b.nat.as_mut().unwrap().items_dirty = true;
        b.nat.as_mut().unwrap().quests_dirty = true;
        b.refit = true;
        b.row_dirty = true;
    }

    /// What a party hunts for its members' quests (tests).
    pub(crate) fn group_focus_for_test(&self, ids: &[u16], safe: &[u16]) -> Option<Vec<u16>> {
        let slots: Vec<usize> = ids.iter().map(|&i| Self::slot(i)).collect();
        self.group_focus(&slots, safe)
    }

    /// Sets what the world shows of each area (tests).
    pub(crate) fn natural_profiles(&mut self, profiles: HashMap<usize, Vec<PoolMob>>) {
        self.profiles = profiles;
    }

    /// Gives a bot the strength of a character with this gear (tests).
    pub(crate) fn natural_strength(&mut self, id: u16, attack: u16, defence: u16, hp: u16) {
        let b = &mut self.brains[Self::slot(id)];
        b.stats.attack = attack;
        b.stats.defence = defence;
        b.max_hp = hp;
        b.hp = hp;
    }

    /// The best spot for a bot in a zone (tests): the area index and its safe monsters.
    pub(crate) fn natural_spot(
        &self,
        config: &Config,
        id: u16,
        zone: u8,
    ) -> Option<(usize, Vec<u16>)> {
        self.natural_spot_with(config, id, zone, &vec![0; config.areas.len()])
    }

    /// The zone a bot belongs in, and where it goes on to when its way from
    /// Moradon to `zone` ends (its zone, and the target while it is still on the way).
    pub(crate) fn way_home_for_test(
        &mut self,
        config: &Config,
        id: u16,
        zone: u8,
        now: u64,
    ) -> (Option<u8>, u8, Option<u8>) {
        let slot = Self::slot(id);
        let belongs = self.natural_zone(config, slot);
        self.set_plan(slot, Plan::Transfer, now);
        self.brains[slot].transfer_to = zone;
        self.finish_transfer_for_test(config, id, now);
        let b = &self.brains[slot];
        let on = (b.plan == Plan::Transfer).then_some(b.transfer_to);
        (belongs, b.zone, on)
    }

    /// Puts a bot in an area, hunting alone (tests).
    pub(crate) fn set_area_for_test(&mut self, id: u16, area: usize) {
        let slot = Self::slot(id);
        self.leave_party(slot, 0, false);
        self.brains[slot].plan = Plan::Hunt;
        self.brains[slot].area = area;
    }

    /// `natural_spot` with other bots already in the areas.
    pub(crate) fn natural_spot_with(
        &self,
        config: &Config,
        id: u16,
        zone: u8,
        occ: &[usize],
    ) -> Option<(usize, Vec<u16>)> {
        let slot = Self::slot(id);
        let b = &self.brains[slot];
        self.best_spot(config, b.nation, &[zone], &[slot], occ)
            .map(|c| (c.area, c.safe))
    }

    /// Where a bot hunts (tests).
    pub(crate) fn natural_set_area(&mut self, id: u16, area: usize) {
        let b = &mut self.brains[Self::slot(id)];
        b.area = area;
        b.plan = Plan::Hunt;
    }

    pub(crate) fn natural_banned(&self, config: &Config, id: u16, area: &str) -> bool {
        self.brains[Self::slot(id)].banned_from(config, area)
    }

    pub(crate) fn natural_spots(&self, id: u16) -> Vec<SpotRec> {
        self.natural_data(id).spots
    }

    pub(crate) fn natural_forget_recovered(&mut self, config: &Config, id: u16) {
        self.brains[Self::slot(id)].clear_recovered_spots(config);
    }

    /// Whether a bot may stay in its spot (tests).
    pub(crate) fn natural_may_stay(&self, config: &Config, id: u16) -> bool {
        self.stay_ok(config, Self::slot(id))
    }

    /// The best spot of a party in a zone (tests).
    pub(crate) fn natural_group_spot(
        &self,
        config: &Config,
        ids: &[u16],
        zone: u8,
    ) -> Option<usize> {
        let slots: Vec<usize> = ids.iter().map(|&i| Self::slot(i)).collect();
        let occ = vec![0; config.areas.len()];
        let nation = self.brains[slots[0]].nation;
        self.best_spot(config, nation, &[zone], &slots, &occ)
            .map(|c| c.area)
    }

    /// Adds experience as the level rules do (tests).
    pub(crate) fn natural_gain(&mut self, config: &Config, id: u16, amount: f64) {
        self.brains[Self::slot(id)].gain(config, amount);
    }

    /// The best spot for a bot of a given nation and level (tests): its
    /// level and nation are set first.
    pub(crate) fn natural_spot_as(
        &mut self,
        config: &Config,
        id: u16,
        nation: u8,
        level: u8,
        zones: &[u8],
    ) -> Option<usize> {
        let slot = Self::slot(id);
        self.brains[slot].nation = nation;
        self.brains[slot].level = level;
        let occ = vec![0; config.areas.len()];
        self.best_spot(config, nation, zones, &[slot], &occ)
            .map(|c| c.area)
    }

    /// Runs the area choice of hunters whose time is up (tests).
    pub(crate) fn natural_change_areas(&mut self, config: &Config, now: u64) {
        self.change_areas(config, now);
    }

    pub(crate) fn natural_area_of(&self, id: u16) -> usize {
        self.brains[Self::slot(id)].area
    }

    pub(crate) fn natural_in_party(&self, id: u16) -> bool {
        self.brains[Self::slot(id)].party.is_some()
    }

    pub(crate) fn natural_area_expired(&mut self, id: u16) {
        self.brains[Self::slot(id)].area_until = 0;
    }

    /// Puts natural bots in one party, the first as leader (tests).
    pub(crate) fn natural_party(&mut self, ids: &[u16], until: u64) {
        let key = 9_000_000 + u32::from(ids[0]);
        self.parties.insert(
            key,
            life::Party {
                looted: 0,
                leader: ids[0],
                members: ids.to_vec(),
                until,
            },
        );
        for &id in ids {
            self.brains[Self::slot(id)].party = Some(key);
        }
    }

    /// Names of the rows the next save would write (tests).
    pub(crate) fn dirty_names(&mut self, config: &Config, natural_only: bool) -> Vec<String> {
        self.take_dirty(config, natural_only)
            .0
            .into_iter()
            .map(|(i, _)| i.name)
            .collect()
    }

    /// Coins of a logged-in natural bot.
    pub(crate) fn coins_of(&self, id: u16) -> u32 {
        self.brains[Self::slot(id)]
            .nat
            .as_ref()
            .map_or(0, |n| n.coins)
    }

    /// Whether the bot was asked to visit a town to sell.
    pub(crate) fn plan_of(&self, id: u16) -> &'static str {
        match self.brains[Self::slot(id)].plan {
            Plan::Hunt => "hunt",
            Plan::Visit(_) => "visit",
            Plan::Shelter => "shelter",
            Plan::Logout => "logout",
            Plan::Transfer => "transfer",
            Plan::Stall(_) => "stall",
            Plan::War => "war",
        }
    }
}

/// The build a bot with this gear fights with (tests).
#[cfg(test)]
pub(crate) fn fighting_build(catalog: &Catalog, nat: &NatData, job: u8, spec: &str) -> String {
    effective_spec(catalog, nat, job, spec)
}

#[cfg(test)]
impl NatData {
    pub(crate) fn wear(&mut self, c: &Catalog, character: &Character, level: u8) -> bool {
        self.equip_better(c, character, level, false)
    }

    pub(crate) fn sell(&mut self, c: &Catalog, character: &Character, level: u8) -> bool {
        self.dispose(None, c, character, level)
    }

    pub(crate) fn take(
        &mut self,
        c: &Catalog,
        weight: (u32, u32),
        items: &[(u32, u16)],
        percent: u32,
    ) -> (bool, bool) {
        self.receive(c, weight, items, percent)
    }

    pub(crate) fn start_day(&mut self, now: u64, seed: u64) -> bool {
        self.new_day(now, &mut Rng::new(seed))
    }

    pub(crate) fn time_left(&self) -> u64 {
        self.left_ms()
    }

    pub(crate) fn spent_at(&self, now: u64) -> bool {
        self.spent(now)
    }

    pub(crate) fn window_left_at(&self, now: u64) -> u64 {
        self.window_left(now)
    }

    pub(crate) fn elapsed_at(&self, now: u64) -> u64 {
        self.day_elapsed(now)
    }
}

#[cfg(test)]
impl Config {
    pub(crate) fn login_zone_for(&self, nation: u8, level: u8, current: u8) -> Option<u8> {
        self.login_zone(nation, level, current)
    }

    pub(crate) fn closest_area_for(
        &self,
        zone: u8,
        nation: u8,
        level: u8,
        occ: &[usize],
    ) -> Option<usize> {
        self.closest_area(zone, nation, level, occ, &|_| false)
    }

    pub(crate) fn natural_cap_for_test(&self) -> usize {
        self.area_cap(true)
    }

    pub(crate) fn best_zone_for(&self, nation: u8, level: u8, current: u8) -> Option<u8> {
        self.best_zone(nation, level, current)
    }
}

/// Loads the natural bots of a save (tests).
#[cfg(test)]
pub(crate) fn load_for_test(
    db: &Connection,
    config: &Config,
    creation: &CreationRules,
) -> Vec<Identity> {
    load(db, config, creation, &HashSet::new()).unwrap()
}

/// Saves natural identities in one transaction (tests).
#[cfg(test)]
pub(crate) fn save_for_test(db: &Connection, rows: &[Identity]) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    save(
        &tx,
        &rows.iter().map(|i| (i, i.resume)).collect::<Vec<_>>(),
        0,
    )?;
    tx.commit()
}

/// Makes the day's budget (tests).
#[cfg(test)]
pub(crate) fn budget_for_day(now: u64, seed: u64) -> (u64, u64) {
    let mut nat = NatData::default();
    let mut rng = Rng::new(seed);
    nat.new_day(now, &mut rng);
    (nat.day, nat.budget_ms)
}

#[cfg(test)]
impl Squad {
    pub(crate) fn natural_party_zones(&self, ids: &[u16], zone: u8, now: u64) -> Vec<u8> {
        let slots: Vec<usize> = ids.iter().map(|&i| Self::slot(i)).collect();
        self.party_zones(&slots, zone, now)
    }

    pub(crate) fn natural_set_nation(&mut self, id: u16, nation: u8, zone: u8) {
        let b = &mut self.brains[Self::slot(id)];
        b.nation = nation;
        b.zone = zone;
    }

    pub(crate) fn natural_set_transfer_cd(&mut self, id: u16, until: u64) {
        self.brains[Self::slot(id)].transfer_cd = until;
    }

    pub(crate) fn natural_safe_of(&self, id: u16) -> Option<Vec<u16>> {
        self.brains[Self::slot(id)].safe_here().map(<[u16]>::to_vec)
    }

    pub(crate) fn natural_settle(&mut self, ids: &[u16], safe: &[u16], area: usize) {
        let slots: Vec<usize> = ids.iter().map(|&i| Self::slot(i)).collect();
        for &m in &slots {
            self.brains[m].area = area;
        }
        self.settle(&slots, safe, area);
    }

    pub(crate) fn natural_fallback(
        &self,
        config: &Config,
        ids: &[u16],
        zone: u8,
        occ: &[usize],
    ) -> Option<usize> {
        let slots: Vec<usize> = ids.iter().map(|&i| Self::slot(i)).collect();
        let nation = self.brains[slots[0]].nation;
        self.fallback_spot(config, nation, &[zone], &slots, occ)
            .map(|c| c.area)
    }

    pub(crate) fn natural_form_parties(&mut self, config: &Config, now: u64) {
        self.form_natural_parties(config, now);
    }

    /// Natural bots per area, parties and sizes (simulation summary).
    pub(crate) fn spread_report_for_test(&self, config: &Config) -> String {
        let mut per = vec![0usize; config.areas.len()];
        let (mut hunting, mut partied, mut fallbacks) = (0, 0, 0);
        let mut sizes = std::collections::BTreeMap::new();
        let mut seen = HashSet::new();
        for b in self.brains.iter().filter(|b| {
            b.natural()
                && b.plan == Plan::Hunt
                && !matches!(b.state, State::Away | State::Dead { .. })
        }) {
            hunting += 1;
            fallbacks += usize::from(b.fallback_area);
            per[b.area] += 1;
            if let Some(p) = b.party {
                partied += 1;
                if seen.insert(p) {
                    *sizes.entry(self.parties[&p].members.len()).or_insert(0) += 1;
                }
            }
        }
        let used: Vec<usize> = per.iter().copied().filter(|&n| n > 0).collect();
        let mut sorted = per.clone();
        sorted.sort_unstable();
        let empty: Vec<&str> = config
            .areas
            .iter()
            .enumerate()
            .filter(|(i, a)| a.natural && per[*i] == 0)
            .map(|(_, a)| a.name.as_str())
            .collect();
        let party_only: usize = config
            .areas
            .iter()
            .enumerate()
            .filter(|(_, a)| a.min_party > 1)
            .map(|(i, _)| per[i])
            .sum();
        let party_spots_used = config
            .areas
            .iter()
            .enumerate()
            .filter(|(i, a)| a.min_party > 1 && per[*i] > 0)
            .count();
        let party_spots = config.areas.iter().filter(|a| a.min_party > 1).count();
        let mut top: Vec<(usize, &str)> = per
            .iter()
            .enumerate()
            .map(|(i, &n)| (n, config.areas[i].name.as_str()))
            .collect();
        top.sort_unstable_by(|a, b| b.cmp(a));
        top.truncate(6);
        format!(
            "SPREAD top {top:?}\nSPREAD hunting natural bots {hunting} (in a fallback spot: {fallbacks}), partied {partied} ({:.0} %), party sizes {sizes:?}\n\
             areas used {}/{} max {} median(used) {} ; natural areas empty {} ; party-only spots used {party_spots_used}/{party_spots} holding {party_only} bots\n\
             empty natural areas: {empty:?}",
            100.0 * partied as f64 / hunting.max(1) as f64,
            used.len(),
            config.areas.len(),
            sorted.last().copied().unwrap_or(0),
            used.get(used.len() / 2).copied().map_or(0, |_| {
                let mut u = used.clone();
                u.sort_unstable();
                u[u.len() / 2]
            }),
            empty.len(),
        )
    }

    /// For every online natural bot (party leader or solo) of `min_level` or
    /// more: where it hunts and the suitable spots of its zone (diagnostics).
    /// Counts a minute of every natural bot hunting at its spot (tests).
    pub(crate) fn log_spot_minutes_for_test(&self, config: &Config) {
        let mut log = super::SPOT_LOG.lock().unwrap();
        for b in self
            .brains
            .iter()
            .filter(|b| b.natural() && matches!(b.plan, Plan::Hunt | Plan::War))
            .filter(|b| !matches!(b.state, State::Away))
        {
            log.entry((b.spot_for_test(config), b.level)).or_default()[3] += 1.0;
        }
    }

    pub(crate) fn spot_report_for_test(&self, config: &Config, min_level: u8) -> Vec<String> {
        let mut out = Vec::new();
        let occ = self.occupancy_of(config, true);
        for slot in 0..self.brains.len() {
            let b = &self.brains[slot];
            if !b.natural()
                || matches!(b.state, State::Away)
                || b.level < min_level
                || b.party.is_some_and(|p| self.parties[&p].leader != b.id)
            {
                continue;
            }
            let members = self.party_slots(slot);
            let levels: Vec<String> = members
                .iter()
                .map(|&m| format!("{}j{}", self.brains[m].level, self.brains[m].job))
                .collect();
            let cands = self.candidates(config, b.nation, &[b.zone], &members, &occ);
            out.push(format!(
                "GROUP [{}] zone {} at '{}' plan {:?}: {} suitable spots",
                levels.join(","),
                b.zone,
                config.areas[b.area].name,
                b.plan,
                cands.len()
            ));
            for c in cands.iter().take(8) {
                out.push(format!(
                    "  cand '{}' mobs {} occ {} wanted {}",
                    config.areas[c.area].name, c.mobs, occ[c.area], c.wanted
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fighter(level: u8) -> Fighter {
        Fighter {
            level,
            attack: 500.0,
            spell: 0.0,
        }
    }

    #[test]
    fn a_save_leaves_exactly_the_rows_the_bot_has() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE natural_bot_items(name TEXT COLLATE NOCASE,place TEXT,slot INTEGER,
                item_id INTEGER,durability INTEGER,count INTEGER,flag INTEGER,
                PRIMARY KEY(name,place,slot));
             CREATE TABLE natural_bot_quests(name TEXT COLLATE NOCASE,quest INTEGER,state INTEGER,
                c1 INTEGER,c2 INTEGER,c3 INTEGER,c4 INTEGER,PRIMARY KEY(name,quest));
             CREATE TABLE natural_bot_inn(name TEXT COLLATE NOCASE,slot INTEGER,item_id INTEGER,
                durability INTEGER,count INTEGER,flag INTEGER,PRIMARY KEY(name,slot));",
        )
        .unwrap();
        let read = |sql: &str, name: &str| -> Vec<Vec<i64>> {
            let mut find = db.prepare(sql).unwrap();
            let n = find.column_count();
            find.query_map([name], |r| (0..n).map(|c| r.get(c)).collect())
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let mut rng = Rng::new(7);
        let mut last = std::collections::BTreeMap::new();
        for round in 0..300 {
            // (Few places and values, so rows stay, change, go and come back.)
            let mut have = std::collections::BTreeMap::new();
            for _ in 0..rng.range(0, 12) {
                let key = (rng.range(0, 1) as i64, rng.range(0, 5) as i64);
                have.insert(key, [0; 4].map(|_: i32| rng.range(0, 1) as i64));
            }
            let mut items = Rows::items(&db).unwrap();
            items.write("Bot", have.clone().into_iter()).unwrap();
            if round % 2 == 0 {
                items.write("Other", have.clone().into_iter()).unwrap();
                last = have.clone();
            }
            let sql = "SELECT place='equip',slot,item_id,durability,count,flag
                       FROM natural_bot_items WHERE name=?1 ORDER BY 1,2";
            for (name, want) in [("Bot", &have), ("Other", &last)] {
                let want: Vec<Vec<i64>> = want
                    .iter()
                    .map(|(k, v)| [k.0, k.1].iter().chain(v).copied().collect())
                    .collect();
                assert_eq!(read(sql, name), want, "round {round}");
            }
            let bank = have.iter().filter(|(k, _)| k.0 == 0);
            let bank: Vec<_> = bank.map(|(k, v)| (*k, *v)).collect();
            Rows::inn(&db)
                .unwrap()
                .write("Bot", bank.iter().copied())
                .unwrap();
            let want: Vec<Vec<i64>> = bank
                .iter()
                .map(|(k, v)| [k.1].iter().chain(v).copied().collect())
                .collect();
            let sql = "SELECT slot,item_id,durability,count,flag FROM natural_bot_inn
                       WHERE name=?1 ORDER BY 1";
            assert_eq!(read(sql, "Bot"), want, "round {round}");
            let todo = bank
                .iter()
                .map(|(k, [a, b, c, d])| (*k, [1, *a, *b, *c, *d]));
            Rows::quests(&db).unwrap().write("Bot", todo).unwrap();
            let want: Vec<Vec<i64>> = bank
                .iter()
                .map(|(k, v)| [k.1, 1].iter().chain(v).copied().collect())
                .collect();
            let sql = "SELECT quest,state,c1,c2,c3,c4 FROM natural_bot_quests
                       WHERE name=?1 ORDER BY 1";
            assert_eq!(read(sql, "Bot"), want, "round {round}");
        }
    }

    #[test]
    fn a_groups_level_for_the_bands_is_a_solo_bots_level_or_a_partys_average() {
        assert_eq!(Squad::group_level(&[fighter(40)]), 40);
        let party = [fighter(36), fighter(40), fighter(41)];
        assert_eq!(Squad::group_level(&party), 39);
    }

    #[test]
    fn natural_attack_skills_leave_out_damage_over_time_only_spells() {
        let info = |kind, heal, first| SkillInfo {
            extra: 0,
            hit: None,
            mana: 10,
            kind,
            cast_ms: 0,
            cooldown_ms: 0,
            flies: false,
            arrows: 1,
            heal,
            percent: 0,
            magic: (first != u16::MAX).then_some(crate::monsters::MagicDamage {
                element: 1,
                first,
                over_time: 30,
                duration: 10,
                charisma: 0,
                bonus: 0,
                raw_over_time: false,
                raw_first: false,
            }),
        };
        let skill = |id, info| Skill {
            id,
            info,
            ready_at: 0,
        };
        let mut skills = vec![
            skill(1, info(3, 0, 120)),
            skill(2, info(3, 0, 0)),
            skill(3, info(3, 50, u16::MAX)),
            skill(4, info(1, 0, u16::MAX)),
        ];
        direct_damage_only(&mut skills);
        let kept: Vec<u32> = skills.iter().map(|s| s.id).collect();
        assert_eq!(kept, vec![1, 3, 4], "the DoT-only spell 2 is dropped");
    }
}

#[cfg(test)]
mod class_target_tests {
    use super::*;

    #[test]
    fn a_new_character_takes_the_job_furthest_below_the_owner_target() {
        // Today's mix of 2,180 bots: rogues furthest under, warriors furthest over.
        let today = [645, 575, 486, 474];
        assert_eq!(jobs_by_shortfall(today, 0), [2, 3, 4, 1]);
        // Exactly on target: any order, but all four jobs appear once.
        let mut even = jobs_by_shortfall([250, 330, 230, 190], 7).to_vec();
        even.sort_unstable();
        assert_eq!(even, [1, 2, 3, 4]);
        // An empty roster starts with the biggest target (rogue).
        assert_eq!(jobs_by_shortfall([0; 4], 3)[0], 2);
        // Filling by the rule converges to the target.
        let mut counts = [0usize; 4];
        for n in 0..2000u64 {
            counts[usize::from(jobs_by_shortfall(counts, n)[0]) - 1] += 1;
        }
        let share: Vec<usize> = counts.iter().map(|c| c * 100 / 2000).collect();
        assert_eq!(share, [25, 33, 23, 19]);
    }

    #[test]
    fn a_spot_admits_any_one_group_and_a_second_from_six_monsters() {
        // Empty: any group, a party of eight on five or even two monsters.
        assert!(spot_fits(5, 0));
        assert!(spot_fits(2, 0));
        // A second group only from six monsters, a third from nine.
        assert!(!spot_fits(5, 1));
        assert!(spot_fits(6, 1));
        assert!(!spot_fits(8, 2));
        assert!(spot_fits(9, 2));
        // Monsters not known yet: no judgement.
        assert!(spot_fits(0, 9));
    }
}
