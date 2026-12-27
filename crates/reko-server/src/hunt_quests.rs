//! Natural bots' quests (part of `hunt_bot`; seeded hunters never use them).
//!
//! A natural bot takes the same quests a player of its class, nation and level
//! would: the quest book is built from the save's quest tables (the helper
//! rows with their level, experience, class, nation and zone, the monster
//! kill objectives and the item exchanges with their requirements and
//! rewards). It covers the plain NPC quests a bot can finish by hunting:
//! monster kill counts and collecting items that monsters drop, turned in
//! at a town visit. Quests that need a dialogue choice made by a human,
//! special items, job changes, entering dungeons or anything a hunting bot
//! cannot reach are left out (see `docs/re/social.md` for the counts).
//!
//! Progress is the player's: kills count for the bot that did the most
//! damage (and its party) like a player's, so both the watched kills and the
//! unwatched simulation credit them through `Squad::quest_kill`; collected
//! items are real bag items from the real drop rolls. State, counters and the
//! one-time or repeatable rule follow the player quest states (1 accepted,
//! 2 completed, 4 re-offered).
use super::natural::{MAX_COINS, NatData};
use super::*;
use crate::combat::integer;
use crate::npc_scripts as scripts;
use rusqlite::Connection;

/// A quest stops being worth taking when the bot is this many levels above it.
pub(super) const OUTLEVELED_BY: u8 = 4;
/// A quest the bot has made progress on is kept this many levels longer.
const KEPT_EXTRA_LEVELS: u8 = 4;
/// How often quest parties are gathered (`Squad::gather_quest_parties`).
pub(super) const GATHER_EVERY_MS: u64 = 60_000;
/// A bot gathered into a quest party is not called into another one so long.
const GATHER_CD_MS: u64 = 20 * 60_000;
/// Monsters of a party-only spot per quest party gathered for it.
const MOBS_PER_GATHER: u32 = 4;
/// A quest is only taken when the bot has at least this many levels left
/// before it counts as outgrown (it would race past it otherwise).
const MIN_HEADROOM: u8 = 2;
/// Quests a bot holds at once.
pub(super) const MAX_ACTIVE: usize = 3;
/// The same with quests that pay a gear upgrade (owner: those are never left
/// out for want of a slot).
const MAX_ACTIVE_GEAR: usize = 8;
/// The fewest members a party goes to Eslant with for a quest, and those for
/// the quest monsters there that stand alone (each as strong as a boss).
pub(super) const ESLANT_PARTY: usize = 6;
pub(super) const ESLANT_RARE_PARTY: usize = 8;
/// Quest monsters of Eslant that any party with a priest hunts too, chosen like
/// the ordinary spots, from this level on in Karus' Eslant and in El Morad's (owner
/// rule: some of those above 60 go there, not to the hardest): Dragon Tooth
/// commander, Troll, Apostle, Doom Soldier.
const ESLANT_OPEN: [(u16, [u8; 2]); 4] = [
    (8003, [61, 61]),
    (1721, [61, 61]),
    (2152, [61, 61]),
    (8007, [66, 66]),
];

/// Monsters that every party of six with a priest hunts from this level on in
/// Luferson, El Morad, Karus' Eslant and El Morad's (owner rule: every spot is
/// open to every party), at the mage spots (`mages::mage_areas`) and below the bands
/// of the ordinary ones. The levels are simulated ones: below them such parties die
/// too often. Both nations' are the same (owner rule), as the monsters are.
const PARTY_OPEN: [(&[u16], [u8; 4]); 7] = [
    (&[2251, 2201], [57, 57, 61, 61]), // Harpy
    (&[2252, 2202], [57, 57, 65, 65]), // Raven Harpy
    (&[1693], [57, 57, 80, 80]),       // Uruk Blade
    (&[1694], [60, 60, 80, 80]),       // Uruk Tron
    (&[2451], [57, 57, 65, 65]),       // Stone golem
    (&[2452], [72, 72, 72, 72]),       // Giant golem
    (&[2153], [62, 62, 62, 62]),       // Brahman
];

/// Whether a party of six with a priest and of this level may hunt there without
/// a quest, whatever the spot's own band and kind say.
pub(super) fn open_to_parties(area: &Area, level: u8) -> bool {
    let side = usize::from(matches!(area.zone, 2 | 12));
    if area.quest {
        return area.eslant_quest()
            && ESLANT_OPEN
                .iter()
                .any(|&(proto, low)| area.protos == [proto] && level >= low[side]);
    }
    area.min_party >= ESLANT_PARTY
        && PARTY_OPEN.iter().any(|&(protos, low)| {
            matches!(area.protos[..], [proto] if protos.contains(&proto))
                && level >= low[side + 2 * usize::from(area.zone > 10)]
        })
}

/// Eslant monsters whose quest is open earlier than a party can live there:
/// the level their quest spots begin at (simulated level by level: below it
/// the deaths cost more experience than the kills pay).
const ESLANT_FLOOR: [(u16, u8); 2] = [(7017, 65), (2253, 72)];
/// How long a party called to Eslant stays together (ms): its quests want
/// hundreds of monsters.
pub(super) const ESLANT_TOGETHER_MS: u64 = 150 * 60_000;
/// How long a bot waits before it walks to Eslant's quest NPC again (ms).
const ESLANT_TRIP_MS: [u64; 2] = [90 * 60_000, 180 * 60_000];
/// Minutes between two town visits made only to look for quests.
pub(super) const QUEST_CHECK_MINUTES: u64 = 15;
/// A quest's experience reward counts for this share of its Noah value
/// when quests are compared (one in `XP_WEIGHT`).
const XP_WEIGHT: u64 = 10;

/// Pseudo-items of a quest exchange: Noah and the experience / national point
/// rewards (see `npc_scripts`; the points are not tracked for bots).
const COINS: u32 = 900_000_000;
const EXPERIENCE: u32 = 900_001_000;
const POINTS: [u32; 2] = [900_002_000, 900_003_000];
/// The kill objective of an exchange (count is the QUEST_MONSTER row).
const KILL_OBJECTIVE: u32 = 900_005_000;
/// Marker pseudo-items (skill unlocks, job changes, player kills ...).
const MARKERS: std::ops::RangeInclusive<u32> = 900_004_000..=900_011_000;

/// The accessories only quests pay (rings, earrings, pendants, belts); their
/// numbers lie above the pseudo-items.
const QUEST_ACCESSORIES: std::ops::Range<u32> = 910_100_000..911_000_000;

/// Whether an exchange id is a real item (not Noah, experience, points or a
/// marker).
fn is_item(id: u32) -> bool {
    id != 0 && (id < 900_000_000 || QUEST_ACCESSORIES.contains(&id))
}

/// Quests taken, handed in and given up since the process began (the long
/// simulation reports them), then why they were given up: NPC out of reach,
/// far outgrown, outgrown and not started, no spot holds their monsters.
#[cfg(test)]
pub(crate) static STATS: [std::sync::atomic::AtomicU32; 7] =
    [const { std::sync::atomic::AtomicU32::new(0) }; 7];

#[cfg(test)]
fn count_stat(which: usize) {
    STATS[which].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// A bot's state of one quest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BotQuest {
    pub flag: u16,
    /// 1 accepted, 2 completed (one-time), 4 abandoned or re-offered.
    pub state: u8,
    pub counts: [u8; 4],
}

/// One quest as the tables define it for a class and nation.
#[derive(Clone, Debug)]
pub(crate) struct Def {
    pub flag: u16,
    pub npc: u16,
    /// The zone its NPC stands in: a town (1, 2 or 21) or the entrance of
    /// Eslant (11 or 12).
    pub zone: u8,
    pub level: u8,
    pub exp: u32,
    /// 0 or 5 for any class, else the job (1..=4).
    pub class: u8,
    /// 0 or 3 for both nations.
    pub nation: u8,
    pub exchange: u32,
    /// Kill objectives: (monster prototypes, count) per group.
    pub kills: Vec<(Vec<u16>, u8)>,
    /// Collected items: (item, count, monsters that drop it).
    pub items: Vec<(u32, u32, Vec<u16>)>,
    pub noah: u32,
    /// The exchange's `bRandomFlag`.
    pub kind: i64,
    pub rewards: Vec<(u32, u32)>,
    pub repeatable: bool,
}

impl Def {
    /// Whether a bot of this job and nation may take it (the player rule).
    pub(crate) fn fits(&self, job: u8, nation: u8) -> bool {
        (matches!(self.nation, 0 | 3) || self.nation == nation)
            && (matches!(self.class, 0 | 5) || self.class == job)
    }

    /// Whether the bot is too far above it for it to be worth taking.
    pub(crate) fn outleveled(&self, level: u8) -> bool {
        level > self.level.saturating_add(OUTLEVELED_BY)
    }

    /// Whether the bot has levels to spare before it outgrows the quest (one
    /// it would outgrow within a level or two is not worth taking).
    fn has_headroom(&self, level: u8) -> bool {
        self.level
            .saturating_add(OUTLEVELED_BY)
            .saturating_add(1)
            .saturating_sub(level)
            >= MIN_HEADROOM
    }

    /// Whether it is a gear quest (owner rule): a castle town's quest (the
    /// Moradon ones pay randomized gear) that pays or offers a choice of items
    /// (not a random roll), or a treasure chest. Whether an item is an upgrade for the bot is
    /// `NatData::gear_quest`. Eslant's quests are handled the same way: they
    /// pay tens of millions of experience, or a weapon with the bot's name,
    /// and only a party can do them.
    fn pays_gear(&self) -> bool {
        self.in_eslant()
            || self.zone != 21
                && matches!(self.kind, 0 | 10 | 11 | 12)
                && self
                    .rewards
                    .iter()
                    .any(|&(id, _)| is_item(id) || prizes::is_chest(id))
    }

    /// Whether its NPC stands at the entrance of Eslant.
    pub(super) fn in_eslant(&self) -> bool {
        matches!(self.zone, 11 | 12)
    }

    /// The monsters that matter for it: kill targets and item droppers.
    fn protos(&self) -> Vec<u16> {
        let mut out: Vec<u16> = self
            .kills
            .iter()
            .flat_map(|(p, _)| p.iter().copied())
            .chain(self.items.iter().flat_map(|(_, _, p)| p.iter().copied()))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The quests natural bots may take.
#[derive(Debug, Default)]
pub(crate) struct Book {
    pub defs: Vec<Def>,
    /// How many quests were left out and why (documentation, logs).
    pub skipped: Vec<(&'static str, usize)>,
}

impl Book {
    /// The items the gear quests pay.
    pub(super) fn gear_rewards(&self) -> impl Iterator<Item = u32> + '_ {
        self.defs
            .iter()
            .filter(|d| d.pays_gear())
            .flat_map(|d| d.rewards.iter().map(|&(id, _)| id))
            .filter(|&id| is_item(id) && !prizes::is_chest(id))
    }
}

/// Smallest party a quest spot takes (owner rule: only parties go there).
const QUEST_SPOT_PARTY: usize = 4;
/// Metres around a quest spot's centre that count as the spot, at most.
const QUEST_SPOT_RADIUS: f32 = 55.0;
/// Quest spots of one monster and nation, at most, and the fewest spawns that
/// make one (a lone group is used whatever its size).
const QUEST_SPOTS: usize = 4;
const QUEST_SPOT_MOBS: usize = 3;
/// How far below a monster's level a quest party may be.
const QUEST_SPOT_BELOW: u8 = 8;

/// Hunting spots for the gear quests (owner rule: nobody has to define them):
/// each group of spawns of a monster such a quest wants that no spot of the
/// data covers at the quest's level. Only bots with the quest go there, in a
/// party, and others when every ordinary spot is full (`Squad::best_spot`).
pub(super) fn quest_areas(book: &Book, db: &Connection, areas: &[Area]) -> Vec<Area> {
    struct Spawn {
        proto: u16,
        zone: u8,
        x: f32,
        z: f32,
        level: u8,
        name: String,
        rare: bool,
    }
    let spawns: Vec<Spawn> = db
        .prepare(
            "SELECT prototype,zone,(x0+x1)/20.0,(z0+z1)/20.0,level,name,respawn_ms>120000 FROM world_spawns
             WHERE monster=1 AND kind=0 AND regen_type=0
             AND (respawn_ms<=120000 OR (zone IN (11,12) AND name LIKE '[Quest]%')) ORDER BY id",
        )
        .and_then(|mut q| {
            q.query_map([], |r| {
                Ok(Spawn {
                    proto: r.get(0)?,
                    zone: r.get(1)?,
                    x: r.get::<_, f64>(2)? as f32,
                    z: r.get::<_, f64>(3)? as f32,
                    level: r.get(4)?,
                    name: r.get(5)?,
                    rare: r.get(6)?,
                })
            })?
            .collect()
        })
        .unwrap_or_default();
    // The lowest level a gear quest wants each monster at, per nation and apart
    // for the quests of Eslant.
    let mut wanted: std::collections::BTreeMap<(u8, u16, bool), u8> = Default::default();
    for def in book.defs.iter().filter(|d| d.pays_gear()) {
        for nation in [1u8, 2] {
            if !matches!(def.nation, 0 | 3) && def.nation != nation {
                continue;
            }
            for proto in def.protos() {
                let level = wanted
                    .entry((nation, proto, def.in_eslant()))
                    .or_insert(def.level);
                *level = (*level).min(def.level);
            }
        }
    }
    let mut out: Vec<Area> = Vec::new();
    let of_eslant: Vec<(u8, u16)> = wanted.keys().filter(|k| k.2).map(|k| (k.0, k.1)).collect();
    for ((nation, proto, eslant), quest_level) in wanted {
        let near = |s: &Spawn, x: f32, z: f32, r: f32| (s.x - x).hypot(s.z - z) <= r;
        let mut free: Vec<&Spawn> = spawns
            .iter()
            .filter(|s| s.proto == proto && Squad::natural_zones(nation, 80).contains(&s.zone))
            // (An Eslant quest is done in Eslant, on its own spots.)
            .filter(|s| {
                let there = matches!(s.zone, 11 | 12);
                if eslant {
                    there
                } else {
                    !(there && of_eslant.contains(&(nation, proto)))
                }
            })
            .collect();
        let Some(first) = free.first() else {
            continue;
        };
        let monster = first.level;
        // Eslant's monsters are all far above those who hunt them: there the
        // quest's own level counts, up to the highest.
        let (low, high) = if eslant {
            let floor = ESLANT_FLOOR
                .iter()
                .find(|f| f.0 == proto)
                .map_or(0, |f| f.1);
            (quest_level.max(floor).clamp(1, 80), 80)
        } else {
            let low = quest_level
                .max(monster.saturating_sub(QUEST_SPOT_BELOW))
                .clamp(1, 80);
            let high = low.max(monster).saturating_add(OUTLEVELED_BY).min(80);
            (low, high)
        };
        let min_party = match (eslant, first.rare) {
            (true, true) => ESLANT_RARE_PARTY,
            (true, false) => ESLANT_PARTY,
            _ => QUEST_SPOT_PARTY,
        };
        free.retain(|s| {
            !areas.iter().any(|a| {
                a.zone == s.zone
                    && a.open(nation, true)
                    && a.protos.contains(&proto)
                    && a.level[0] <= low.saturating_add(OUTLEVELED_BY)
                    && near(s, a.x, a.z, a.radius + 10.0)
            })
        });
        for n in 1..=QUEST_SPOTS {
            // The spawn with the most others around it is the centre.
            let count = |c: &Spawn| {
                free.iter()
                    .filter(|s| s.zone == c.zone && near(s, c.x, c.z, QUEST_SPOT_RADIUS - 10.0))
                    .count()
            };
            let mut best: Option<(usize, &Spawn)> = None;
            for &s in &free {
                let here = count(s);
                if best.is_none_or(|(most, _)| here > most) {
                    best = Some((here, s));
                }
            }
            let Some((mobs, centre)) = best else { break };
            let covered = n > 1
                || areas.iter().any(|a| {
                    a.open(nation, true)
                        && a.protos.contains(&proto)
                        && a.level[0] <= low.saturating_add(OUTLEVELED_BY)
                });
            if mobs < QUEST_SPOT_MOBS && covered {
                break;
            }
            let (zone, x, z) = (centre.zone, centre.x, centre.z);
            out.push(Area {
                name: format!("Quest {} {proto} {n}", centre.name.trim()),
                zone,
                nation,
                x,
                z,
                radius: QUEST_SPOT_RADIUS,
                level: [low, high],
                hunters: [0, 0],
                protos: vec![proto],
                natural: true,
                min_party,
                removed: false,
                quest: true,
                mages: false,
            });
            free.retain(|s| s.zone != zone || !near(s, x, z, QUEST_SPOT_RADIUS));
        }
    }
    tracing::info!(spots = out.len(), "quest spots made from the spawns");
    out
}

fn number(v: &serde_json::Value, key: &str) -> i64 {
    v[key]
        .as_str()
        .and_then(|s| s.trim().parse().ok())
        .or_else(|| v[key].as_i64())
        .unwrap_or(0)
}

struct Row {
    flag: u16,
    npc: u16,
    class: u8,
    nation: u8,
    status: u8,
    level: u8,
    exp: u32,
    kind: u8,
    exchange: u32,
    talk: i64,
    zone: u8,
}

impl Book {
    /// Reads the quest tables. A failure is logged and leaves the book empty
    /// (the bots then simply take no quests).
    pub(crate) fn build(db: &Connection, catalog: &Catalog) -> Self {
        match Self::try_build(db, catalog) {
            Ok(book) => {
                tracing::info!(
                    quests = book.defs.len(),
                    "quests natural bots can take loaded"
                );
                book
            }
            Err(error) => {
                tracing::warn!(%error, "quest tables unreadable; natural bots take no quests");
                Self::default()
            }
        }
    }

    fn rules(db: &Connection, table: &str) -> anyhow::Result<Vec<(i64, serde_json::Value)>> {
        let mut q = db.prepare(
            "SELECT rule_id,data FROM world_reference_rules WHERE table_name=?1 ORDER BY rule_id",
        )?;
        let rows = q.query_map([table], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, text) = row?;
            out.push((id, serde_json::from_str(&text)?));
        }
        Ok(out)
    }

    fn try_build(db: &Connection, catalog: &Catalog) -> anyhow::Result<Self> {
        let helpers: Vec<Row> = Self::rules(db, "QUEST_HELPER")?
            .into_iter()
            .map(|(_, v)| Row {
                flag: number(&v, "sEventDataIndex") as u16,
                npc: number(&v, "sNpcId") as u16,
                class: number(&v, "bClass") as u8,
                nation: number(&v, "bNation") as u8,
                status: number(&v, "bEventStatus") as u8,
                level: number(&v, "bLevel") as u8,
                exp: number(&v, "nExp") as u32,
                kind: number(&v, "bQuestType") as u8,
                exchange: number(&v, "nExchangeIndex") as u32,
                talk: number(&v, "nEventTalkIndex"),
                zone: number(&v, "bZone") as u8,
            })
            .collect();
        let monsters: HashMap<i64, serde_json::Value> =
            Self::rules(db, "QUEST_MONSTER")?.into_iter().collect();
        let exchanges: HashMap<i64, serde_json::Value> =
            Self::rules(db, "ITEM_EXCHANGE")?.into_iter().collect();
        // The monsters that drop each item directly (the quest items and other
        // fixed drops; the generated equipment is no collection target).
        let mut droppers: HashMap<u32, Vec<u16>> = HashMap::new();
        if let Ok(mut q) = db.prepare(
            "SELECT DISTINCT m.prototype,r.item FROM world_monster_loot m
             JOIN world_drop_rules r ON r.drop_id=m.drop_id
             WHERE r.slot>=2 AND r.item!=0 AND r.chance>0",
        ) {
            for row in q.query_map([], |r| Ok((r.get::<_, u16>(0)?, r.get::<_, u32>(1)?)))? {
                let (proto, item) = row?;
                droppers.entry(item).or_default().push(proto);
            }
        }
        // The NPCs that stand in the world (spawns and merchants), by zone.
        let mut npcs: HashSet<(u16, u8)> = HashSet::new();
        for sql in [
            "SELECT DISTINCT prototype,zone FROM world_spawns WHERE monster=0",
            "SELECT DISTINCT prototype,zone FROM world_merchants",
        ] {
            if let Ok(mut q) = db.prepare(sql) {
                for row in q.query_map([], |r| Ok((r.get::<_, u16>(0)?, r.get::<_, u8>(1)?)))? {
                    npcs.insert(row?);
                }
            }
        }
        // A quest is a flag at an NPC for a class and nation, with the
        // accepted row (the turn-in exchange) and the completed row.
        let mut groups: std::collections::BTreeMap<(u16, u16, u8, u8), Vec<&Row>> =
            Default::default();
        for h in helpers.iter().filter(|h| h.flag > 0 && h.kind == 1) {
            groups
                .entry((h.flag, h.npc, h.class, h.nation))
                .or_default()
                .push(h);
        }
        let mut book = Self::default();
        let skip = |why: &'static str, book: &mut Self| match book
            .skipped
            .iter_mut()
            .find(|(w, _)| *w == why)
        {
            Some(entry) => entry.1 += 1,
            None => book.skipped.push((why, 1)),
        };
        for ((flag, npc, class, nation), rows) in groups {
            let Some(active) = rows
                .iter()
                .find(|h| h.status == 1 && h.exchange > 0 && h.talk > 0)
            else {
                skip("no turn-in flow", &mut book);
                continue;
            };
            if !rows.iter().any(|h| h.status == 2) {
                skip("no turn-in flow", &mut book);
                continue;
            }
            if flag >= 32000
                || matches!(npc, 18004 | 18017 | 18018 | 25000 | 11510 | 21510)
                || scripts::suppression_zone(npc, flag).is_some()
                || scripts::ACCEPT_ITEMS.iter().any(|(f, _)| *f == flag)
            {
                skip("special NPC or quest", &mut book);
                continue;
            }
            if !matches!(active.zone, 1 | 2 | 11 | 12 | 21) {
                skip("NPC outside the towns and Eslant", &mut book);
                continue;
            }
            if !npcs.is_empty() && !npcs.contains(&(npc, active.zone)) {
                skip("NPC not in the world", &mut book);
                continue;
            }
            let Some(rule) = exchanges.get(&i64::from(active.exchange)) else {
                skip("no exchange", &mut book);
                continue;
            };
            let kind = number(rule, "bRandomFlag");
            if !(0..=101).contains(&kind) {
                skip("special exchange", &mut book);
                continue;
            }
            let mut def = Def {
                flag,
                npc,
                zone: active.zone,
                level: active.level,
                exp: active.exp,
                class,
                nation,
                exchange: active.exchange,
                kills: Vec::new(),
                items: Vec::new(),
                noah: 0,
                kind,
                rewards: Vec::new(),
                repeatable: scripts::REPEATABLE_QUESTS.contains(&flag),
            };
            let mut why: Option<&'static str> = None;
            for i in 1..=11 {
                let id = number(rule, &format!("nOriginItemNum{i}")) as u32;
                let count = number(rule, &format!("nOriginItemCount{i}")) as u32;
                if id == 0 {
                    continue;
                }
                if id == KILL_OBJECTIVE {
                    let Some(q) = monsters.get(&i64::from(count)) else {
                        why = Some("no kill table");
                        break;
                    };
                    for g in 1..=4 {
                        let need = number(q, &format!("sCount{g}")).clamp(0, 255) as u8;
                        if need == 0 {
                            continue;
                        }
                        let protos: Vec<u16> = ['a', 'b', 'c', 'd']
                            .iter()
                            .map(|p| number(q, &format!("sNum{g}{p}")) as u16)
                            .filter(|p| *p != 0)
                            .collect();
                        def.kills.push((protos, need));
                    }
                } else if id == COINS {
                    def.noah = count;
                } else if MARKERS.contains(&id) || id == EXPERIENCE || POINTS.contains(&id) {
                    why = Some("marker or special requirement");
                    break;
                } else if count == 0 || catalog.item(id).is_none_or(|(_, ext)| ext.is_none()) {
                    why = Some("unknown item");
                    break;
                } else {
                    match droppers.get(&id) {
                        Some(from) => def.items.push((id, count, from.clone())),
                        None => {
                            why = Some("item no monster drops");
                            break;
                        }
                    }
                }
            }
            if why.is_none() && def.kills.is_empty() && def.items.is_empty() {
                why = Some("nothing to hunt");
            }
            if why.is_none() {
                for i in 1..=5 {
                    let mut id = number(rule, &format!("nExchangeItemNum{i}")) as u32;
                    let count = number(rule, &format!("nExchangeItemCount{i}")) as u32;
                    if id == 0 || count == 0 {
                        continue;
                    }
                    if id == 285_002_292
                        && let Some(alias) =
                            scripts::skeleton_priest_reward(catalog, active.exchange)
                    {
                        id = alias;
                    }
                    if MARKERS.contains(&id) {
                        why = Some("marker reward");
                        break;
                    }
                    if !matches!(id, COINS | EXPERIENCE)
                        && !POINTS.contains(&id)
                        && catalog.item(id).is_none_or(|(_, ext)| ext.is_none())
                    {
                        why = Some("reward the client lacks");
                        break;
                    }
                    def.rewards.push((id, count));
                }
            }
            match why {
                Some(why) => skip(why, &mut book),
                None => book.defs.push(def),
            }
        }
        Ok(book)
    }

    /// The definition of a quest for a bot of this job and nation (the most
    /// specific one when several share the flag).
    pub(crate) fn find(&self, flag: u16, job: u8, nation: u8) -> Option<&Def> {
        self.defs
            .iter()
            .filter(|d| d.flag == flag && d.fits(job, nation))
            .max_by_key(|d| u8::from(d.class == job) + u8::from(d.nation == nation))
    }

    /// Whether an area a bot of this nation and level may hunt in holds a
    /// monster the quest wants (whether it is safe to fight is the spot
    /// choice's business, never the quest's).
    fn reachable(
        &self,
        config: &Config,
        def: &Def,
        nation: u8,
        level: u8,
        huntable: Option<&[u16]>,
    ) -> bool {
        let wanted = def.protos();
        // Once the world has been read: a monster some spot holds that is safe
        // for this bot (a quest it cannot fight for is never taken).
        if let Some(huntable) = huntable {
            return wanted.iter().any(|p| huntable.contains(p));
        }
        let zones = Squad::natural_zones(nation, level);
        config.areas.iter().any(|a| {
            zones.contains(&a.zone)
                && !a.mages
                && a.open(nation, true)
                && a.protos.iter().any(|p| wanted.contains(p))
        })
    }

    /// The quests a bot standing in a town of `zone` may take now, best first
    /// (the ones that pay a gear upgrade before all others, then the Noah and the gear upgrades they reward, then the level closest to
    /// its own).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn offers<'a>(
        &'a self,
        config: &Config,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        who: &Who,
        nat: &NatData,
        huntable: Option<&[u16]>,
    ) -> Vec<&'a Def> {
        let mut out: Vec<(u64, &Def)> = self
            .defs
            .iter()
            .filter(|d| {
                d.zone == who.zone
                    && d.fits(who.job, who.nation)
                    && (d.level < who.level || (d.level == who.level && u64::from(d.exp) <= who.xp))
                    // A gear quest whose reward is an upgrade is taken however
                    // far below the bot it is (owner rule).
                    && ((!d.outleveled(who.level) && d.has_headroom(who.level))
                        || nat.gear_quest(econ, catalog, character, who.level, d))
                    && nat.quest(d.flag).is_none_or(|q| matches!(q.state, 0 | 4))
                    && self
                        .find(d.flag, who.job, who.nation)
                        .is_some_and(|f| std::ptr::eq(f, *d))
                    && (self.reachable(config, d, who.nation, who.level, huntable)
                        || (nat.gear_reaches(d)
                            && nat.gear_quest(econ, catalog, character, who.level, d)))
            })
            .map(|d| (nat.reward_score(econ, catalog, character, who.level, d), d))
            .collect();
        out.sort_by_key(|(score, d)| {
            (
                !nat.gear_quest(econ, catalog, character, who.level, d),
                std::cmp::Reverse(*score),
                std::cmp::Reverse(d.level),
                d.flag,
            )
        });
        out.into_iter().map(|(_, d)| d).collect()
    }
}

/// What the quest rules need to know of a bot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Who {
    pub job: u8,
    pub nation: u8,
    pub level: u8,
    pub xp: u64,
    pub zone: u8,
}

impl NatData {
    pub(crate) fn quest(&self, flag: u16) -> Option<&BotQuest> {
        self.quests.iter().find(|q| q.flag == flag)
    }

    /// Whether some spot open to it for a gear quest holds a monster of `d`.
    fn gear_reaches(&self, d: &Def) -> bool {
        d.protos().iter().any(|p| self.gear_huntable.contains(p))
    }

    /// The active quests that take a slot: those of Eslant do not, so they
    /// never keep a bot from the others.
    pub(super) fn active_slots(&self, book: &Book, job: u8, nation: u8) -> usize {
        self.quests
            .iter()
            .filter(|q| q.state == 1)
            .filter(|q| {
                !book
                    .find(q.flag, job, nation)
                    .is_some_and(|d| d.in_eslant())
            })
            .count()
    }

    /// Gives up as many quests as it takes to have room for `wanted` new ones
    /// that pay a gear upgrade: active ones that pay none and that the bot has
    /// not begun, the lowest level first.
    fn make_room(
        &mut self,
        econ: Option<&economy::Economy>,
        book: &Book,
        catalog: &Catalog,
        character: &Character,
        who: &Who,
        wanted: usize,
    ) {
        let mut idle: Vec<(u8, u16)> = self
            .quests
            .iter()
            .filter(|q| q.state == 1)
            .filter_map(|q| {
                let d = book.find(q.flag, who.job, who.nation)?;
                (!self.quest_started(d, q)
                    && !self.quest_ready(d, q)
                    && !self.gear_quest(econ, catalog, character, who.level, d))
                .then_some((d.level, q.flag))
            })
            .collect();
        idle.sort_unstable();
        let room = MAX_ACTIVE_GEAR.saturating_sub(self.active_slots(book, who.job, who.nation));
        for (_, flag) in idle.into_iter().take(wanted.saturating_sub(room)) {
            self.abandon_quest(flag);
        }
    }

    /// Recomputes what the active quests need: the items kept out of the
    /// shops and the monsters worth hunting.
    pub(super) fn refresh_quests(&mut self, book: &Book, job: u8, nation: u8) {
        let mut keep = Vec::new();
        let mut targets = Vec::new();
        for q in self.quests.iter().filter(|q| q.state == 1) {
            let Some(d) = book.find(q.flag, job, nation) else {
                continue;
            };
            for (g, (protos, need)) in d.kills.iter().enumerate() {
                if q.counts[g] < *need {
                    targets.extend(protos.iter().copied());
                }
            }
            for (item, need, from) in &d.items {
                keep.push((*item, *need));
                if self.count_of(*item) < *need {
                    targets.extend(from.iter().copied());
                }
            }
        }
        keep.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (item, need) in keep {
            match merged.last_mut() {
                Some(last) if last.0 == item => last.1 += need,
                _ => merged.push((item, need)),
            }
        }
        let keep = merged;
        targets.sort_unstable();
        targets.dedup();
        self.keep = keep;
        self.targets = targets;
    }

    /// The monsters that matter for the active quests that pay a gear upgrade
    /// (`gear_quests`; until a visit has looked, none: an unknown reward must
    /// not let a group past a full spot after a restart).
    /// A spot holding one is open to such a group however crowded (owner rule).
    pub(super) fn gear_targets(&self, book: &Book, job: u8, nation: u8) -> Vec<u16> {
        let mut targets = Vec::new();
        for q in self.quests.iter().filter(|q| q.state == 1) {
            if !(self.gear_known && self.gear_quests.contains(&q.flag)) {
                continue;
            }
            let Some(d) = book.find(q.flag, job, nation) else {
                continue;
            };
            if !d.pays_gear() {
                continue;
            }
            for (g, (protos, need)) in d.kills.iter().enumerate() {
                if q.counts[g] < *need {
                    targets.extend(protos.iter().copied());
                }
            }
            for (item, need, from) in &d.items {
                if self.count_of(*item) < *need {
                    targets.extend(from.iter().copied());
                }
            }
        }
        targets.sort_unstable();
        targets.dedup();
        targets
    }

    /// Whether the bot has done part of an accepted quest (a kill counted or
    /// a wanted item in the bag).
    fn quest_started(&self, d: &Def, q: &BotQuest) -> bool {
        q.counts.iter().any(|&c| c > 0) || d.items.iter().any(|(i, _, _)| self.count_of(*i) > 0)
    }

    /// The accepted quests that are not worth carrying on: the NPC is out of
    /// reach, or (when not finished) the bot has outgrown them, far enough
    /// that even a started one is dropped, or it has not started one that is
    /// outgrown or that no spot it can hunt holds the monsters of.
    pub(super) fn stale_quests(
        &self,
        book: &Book,
        job: u8,
        nation: u8,
        level: u8,
        zones: &[u8],
        huntable: Option<&[u16]>,
    ) -> Vec<u16> {
        self.quests
            .iter()
            .filter(|q| q.state == 1)
            .filter(|q| {
                let Some(d) = book.find(q.flag, job, nation) else {
                    return true;
                };
                if !zones.contains(&d.zone) {
                    #[cfg(test)]
                    count_stat(3);
                    return true;
                }
                if self.quest_ready(d, q) {
                    return false;
                }
                // (Eslant's quests wait for a party, and for a monster that is
                // gone for hours.)
                if d.in_eslant() {
                    return false;
                }
                let started = self.quest_started(d, q);
                let unhuntable =
                    huntable.is_some_and(|h| !d.protos().iter().any(|p| h.contains(p)));
                // A gear upgrade is worth its quest at any level, but not
                // one the bot cannot hunt (started or not): it would hold a
                // quest slot for good.
                let gear =
                    d.pays_gear() && (!self.gear_known || self.gear_quests.contains(&q.flag));
                let reason = if gear {
                    if unhuntable && !self.gear_reaches(d) {
                        6
                    } else {
                        return false;
                    }
                } else if level > d.level.saturating_add(OUTLEVELED_BY + KEPT_EXTRA_LEVELS) {
                    4
                } else if d.outleveled(level) && (!started || unhuntable) {
                    5
                } else if !started && unhuntable {
                    6
                } else {
                    return false;
                };
                #[cfg(test)]
                count_stat(reason);
                let _ = reason;
                true
            })
            .map(|q| q.flag)
            .collect()
    }

    /// Counts a kill of `prototype` for the accepted quests (capped like a
    /// player's, each quest on its own). Returns whether anything changed.
    pub(super) fn credit_quest_kill(
        &mut self,
        book: &Book,
        job: u8,
        nation: u8,
        prototype: u16,
    ) -> bool {
        let mut changed = false;
        for q in self.quests.iter_mut().filter(|q| q.state == 1) {
            let Some(d) = book.find(q.flag, job, nation) else {
                continue;
            };
            if let Some((g, (_, need))) = d
                .kills
                .iter()
                .enumerate()
                .find(|(_, (protos, _))| protos.contains(&prototype))
                && q.counts[g] < *need
            {
                q.counts[g] += 1;
                changed = true;
            }
        }
        if changed {
            self.quests_dirty = true;
            self.refresh_quests(book, job, nation);
        }
        changed
    }

    /// Whether the accepted quest's objectives and costs are met.
    pub(crate) fn quest_ready(&self, d: &Def, q: &BotQuest) -> bool {
        q.state == 1
            && d.kills
                .iter()
                .enumerate()
                .all(|(g, (_, need))| q.counts[g] >= *need)
            && d.items.iter().all(|(i, n, _)| self.count_of(*i) >= *n)
            && self.coins >= d.noah
    }

    /// Whether a finished quest waits to be handed in in this zone.
    pub(super) fn ready_quest(&self, config: &Config, job: u8, nation: u8, zone: u8) -> bool {
        config.quests().is_some_and(|book| {
            self.quests.iter().any(|q| {
                book.find(q.flag, job, nation)
                    .is_some_and(|d| d.zone == zone && self.quest_ready(d, q))
            })
        })
    }

    /// The worth of a quest's rewards for this bot: Noah, gear it would wear
    /// (by what shops charge for it) and a tenth of the experience.
    /// Whether a quest's reward is a gear upgrade it would wear: a castle
    /// town's quest (`Def::pays_gear`) with an item that `better_slot` takes.
    /// Whether a choice reward is the class's own kind: a bow for an
    /// archer, a weapon that is no bow for an assassin, a shield for a
    /// priest (`rewards_for`). Warriors and mages take the strongest weapon.
    pub(super) fn fits_class(&self, catalog: &Catalog, id: u32) -> bool {
        if !is_item(id) || catalog.item(id).is_none() {
            return false;
        }
        let (attack, armour) = super::natural::power(catalog, id);
        match self.gear.job {
            2 => attack > 0 && is_bow(catalog, id) == self.gear.archer,
            4 => attack == 0 && armour > 0 && catalog.equip_slot(id, 8),
            _ => attack > 0 && !is_bow(catalog, id),
        }
    }

    /// Whether the quest pays something the bot would wear: better than what it
    /// wears as it is, or armour that is with a bonus scroll it can pay.
    pub(crate) fn gear_quest(
        &self,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        d: &Def,
    ) -> bool {
        // (Everybody does Eslant's quests: a party needs all its members to.)
        d.in_eslant()
            || d.pays_gear()
                && d.rewards.iter().any(|&(id, _)| {
                    prizes::is_chest(id)
                        || (is_item(id)
                            && self.reward_upgrades(econ, catalog, character, level, id))
                })
    }

    fn reward_upgrades(
        &self,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        id: u32,
    ) -> bool {
        self.better_slot(catalog, id, character, level).is_some()
            || econ.is_some_and(|e| {
                self.better_altered(e, catalog, character, level, id, u64::from(self.coins))
            })
    }

    /// Notes which active quests pay a gear upgrade (`gear_quest`); the
    /// quest checks between visits read it (they have no character).
    pub(super) fn note_gear_quests(
        &mut self,
        econ: Option<&economy::Economy>,
        book: &Book,
        catalog: &Catalog,
        character: &Character,
        who: &Who,
    ) {
        self.gear_quests = self
            .quests
            .iter()
            .filter(|q| q.state == 1)
            .filter(|q| {
                book.find(q.flag, who.job, who.nation)
                    .is_some_and(|d| self.gear_quest(econ, catalog, character, who.level, d))
            })
            .map(|q| q.flag)
            .collect();
        self.gear_known = true;
    }

    pub(crate) fn reward_score(
        &self,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        d: &Def,
    ) -> u64 {
        let value = |&(id, count): &(u32, u32)| -> u64 {
            match id {
                COINS => u64::from(count),
                EXPERIENCE => u64::from(count) / XP_WEIGHT,
                _ if POINTS.contains(&id) => 0,
                _ if prizes::is_chest(id) => econ.map_or(1_000, |e| e.pool_value(id).max(1_000)),
                _ if self.reward_upgrades(econ, catalog, character, level, id) => {
                    econ.map_or(1_000, |e| e.unit_value(catalog, id).max(1_000))
                }
                _ => 0,
            }
        };
        match d.kind {
            12 => d.rewards.iter().map(value).max().unwrap_or(0),
            0 | 10 | 11 => d.rewards.iter().map(value).sum(),
            _ => d.rewards.iter().map(value).sum::<u64>() / d.rewards.len().max(1) as u64,
        }
    }

    /// The rewards a turn-in pays: all of them, the one the bot would use
    /// best for a choice, or the roll of a random exchange (the player rules).
    fn rewards_for(
        &self,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        d: &Def,
        rng: &mut Rng,
    ) -> Vec<(u32, u32)> {
        let all = &d.rewards;
        match d.kind {
            0 | 10 | 11 => all.clone(),
            12 => {
                // The class's own kind of reward first (owner: an archer's bow,
                // an assassin's dagger, a priest's shield, a warrior's or a
                // mage's strongest weapon), then what it is worth to the bot.
                let best = all.iter().max_by_key(|&&(id, count)| {
                    (
                        self.fits_class(catalog, id),
                        self.reward_score(
                            econ,
                            catalog,
                            character,
                            level,
                            &Def {
                                rewards: vec![(id, count)],
                                kind: 0,
                                ..d.clone()
                            },
                        ),
                        self.gear.weapon_score(catalog, id),
                    )
                });
                best.map(|&r| vec![r]).unwrap_or_default()
            }
            101 => {
                let mut seed = rng.next();
                let sum: u32 = all.iter().map(|r| r.1).sum();
                if sum == 0 || sum > 10_000 {
                    return Vec::new();
                }
                let slot = scripts::weighted_slot(
                    all.iter().map(|r| r.1),
                    crate::loot::roll(&mut seed, 0, 9999),
                );
                all.get(slot)
                    .map(|&(id, _)| vec![(id, 1)])
                    .unwrap_or_default()
            }
            kind => {
                let mut seed = rng.next();
                let slot =
                    (crate::loot::roll(&mut seed, 0, kind as u32 * 1000) / 1000).min(4) as usize;
                all.get(slot).map(|&r| vec![r]).unwrap_or_default()
            }
        }
    }

    /// Hands in a finished quest: the items and Noah it asks for leave, the
    /// rewards come in (the bag must have room for every item: otherwise
    /// nothing changes and it tries again at the next visit). Returns the
    /// experience reward.
    #[allow(clippy::too_many_arguments)]
    fn hand_in(
        &mut self,
        econ: Option<&economy::Economy>,
        catalog: &Catalog,
        character: &Character,
        level: u8,
        weight: (u32, u32),
        d: &Def,
        rng: &mut Rng,
    ) -> Option<u32> {
        let rewards = self.rewards_for(econ, catalog, character, level, d, rng);
        let mut work = self.clone();
        for (item, count, _) in &d.items {
            if !work.take_item(*item, u16::try_from(*count).ok()?) {
                return None;
            }
        }
        work.coins = work.coins.checked_sub(d.noah)?;
        let mut experience = 0u32;
        for &(id, count) in &rewards {
            match id {
                COINS => {
                    // A wallet that cannot hold it refuses, as for a player.
                    work.coins = work.coins.checked_add(count).filter(|&n| n <= MAX_COINS)?;
                }
                EXPERIENCE => experience = experience.saturating_add(count),
                _ if POINTS.contains(&id) => {}
                _ => {
                    let stackable = catalog
                        .item(id)
                        .is_some_and(|(base, _)| integer(base, 23) != 0);
                    let before = work.count_of(id);
                    if stackable {
                        let mut left = count;
                        while left > 0 {
                            let part = left.min(9999);
                            work.receive(catalog, weight, &[(id, part as u16)], 100);
                            left -= part;
                        }
                    } else {
                        for _ in 0..count {
                            work.receive(catalog, weight, &[(id, 1)], 100);
                        }
                    }
                    if work.count_of(id) < before + count {
                        return None;
                    }
                }
            }
        }
        let done = if d.repeatable { 4 } else { 2 };
        match work.quests.iter_mut().find(|q| q.flag == d.flag) {
            Some(q) => {
                q.state = done;
                q.counts = [0; 4];
            }
            None => work.quests.push(BotQuest {
                flag: d.flag,
                state: done,
                counts: [0; 4],
            }),
        }
        work.quests_dirty = true;
        work.items_dirty = true;
        *self = work;
        Some(experience)
    }

    /// Takes a quest (a fresh counter; an abandoned or re-offered one starts over).
    pub(crate) fn accept_quest(&mut self, flag: u16) {
        match self.quests.iter_mut().find(|q| q.flag == flag) {
            Some(q) => {
                q.state = 1;
                q.counts = [0; 4];
            }
            None => self.quests.push(BotQuest {
                flag,
                state: 1,
                counts: [0; 4],
            }),
        }
        self.quests_dirty = true;
    }

    /// Gives a quest up (state 4, counters cleared), as a player's cancel does.
    pub(super) fn abandon_quest(&mut self, flag: u16) {
        if let Some(q) = self.quests.iter_mut().find(|q| q.flag == flag) {
            q.state = 4;
            q.counts = [0; 4];
            self.quests_dirty = true;
        }
    }
}

impl Brain {
    pub(super) fn who(&self) -> Who {
        Who {
            job: self.job,
            nation: self.nation,
            level: self.level,
            xp: self.xp,
            zone: self.zone,
        }
    }

    /// The monsters that decide whether a quest is worth taking or keeping:
    /// what it can hunt alone or in the party a spot of its band asks for
    /// (`Squad::refresh_huntable`), or nothing (any) in a party, where the party
    /// hunts what its members' quests want (`party_focus`). A priest never
    /// hunts alone (it waits for a party), so its solo strength never decides.
    pub(super) fn quest_huntable(&self) -> Option<&[u16]> {
        if self.party.is_some() || self.job == 4 {
            None
        } else {
            self.huntable.as_deref()
        }
    }

    /// What a solo bot hunts for its quests: the monsters they want, as far
    /// as its spot judged them safe (nothing else narrows what it attacks, so
    /// once they are done it hunts everything safe again).
    pub(super) fn focus(&self) -> Option<&[u16]> {
        let nat = self.nat.as_ref()?;
        let safe = self.safe_here()?;
        if self.party.is_some() {
            return (!self.party_focus.is_empty()).then_some(self.party_focus.as_slice());
        }
        nat.targets
            .iter()
            .any(|t| safe.contains(t))
            .then_some(nat.targets.as_slice())
    }

    /// Gives up the quests that are not worth carrying on (see
    /// `NatData::stale_quests`) and lets it look for new ones at once.
    pub(super) fn drop_stale_quests(&mut self, config: &Config) {
        let Some(book) = config.quests() else {
            return;
        };
        let zones = Squad::natural_zones(self.nation, self.level);
        let (job, nation, level) = (self.job, self.nation, self.level);
        let Some(nat) = self.nat.as_mut() else {
            return;
        };
        // (Field by field: `nat` is borrowed; same rule as `quest_huntable`.)
        let huntable = if self.party.is_some() || self.job == 4 {
            None
        } else {
            self.huntable.as_deref()
        };
        let stale = nat.stale_quests(book, job, nation, level, &zones, huntable);
        if stale.is_empty() {
            return;
        }
        for flag in stale {
            #[cfg(test)]
            count_stat(2);
            nat.abandon_quest(flag);
        }
        nat.refresh_quests(book, job, nation);
        self.quest_check = 0;
        self.row_dirty = true;
    }

    /// The town it should go to for a finished quest (the one it is in, if
    /// that has one), after the cooldown of its last visit.
    pub(super) fn quest_trip(&self, config: &Config, now: u64) -> Option<u8> {
        let (Some(book), Some(nat)) = (config.quests(), self.nat.as_ref()) else {
            return None;
        };
        if now < self.supply_check {
            return None;
        }
        let zones = Squad::natural_zones(self.nation, self.level);
        let ready: Vec<u8> = nat
            .quests
            .iter()
            .filter_map(|q| {
                let d = book.find(q.flag, self.job, self.nation)?;
                (nat.quest_ready(d, q) && zones.contains(&d.zone)).then_some(d.zone)
            })
            .collect();
        if ready.contains(&self.zone) {
            Some(self.zone)
        } else {
            ready.first().copied()
        }
    }

    /// Whether a walk to the NPC at Eslant's entrance is worth it: a quest there
    /// it may take and has not. Looked at now and then (`eslant_check`), so the
    /// bots do not all set out together, and one that comes back without the
    /// quest does not turn round at once.
    pub(super) fn eslant_due(&mut self, config: &Config, now: u64) -> bool {
        if now < self.eslant_check || self.zone == 10 + self.nation {
            return false;
        }
        let first = self.eslant_check == 0;
        let [lo, hi] = if first {
            [60_000, ESLANT_TRIP_MS[0] / 2]
        } else {
            ESLANT_TRIP_MS
        };
        self.eslant_check = now + self.rng.range(lo, hi);
        if first {
            return false;
        }
        let zone = 10 + self.nation;
        let (Some(book), Some(nat)) = (config.quests(), self.nat.as_ref()) else {
            return false;
        };
        Squad::natural_zones(self.nation, self.level).contains(&zone)
            && book.defs.iter().any(|d| {
                d.zone == zone
                    && d.fits(self.job, self.nation)
                    && (d.level < self.level
                        || (d.level == self.level && u64::from(d.exp) <= self.xp))
                    && nat.quest(d.flag).is_none_or(|q| matches!(q.state, 0 | 4))
                    && nat.gear_reaches(d)
            })
    }

    /// Whether a town visit is worth it for quests it could take here (the
    /// town of its zone, Moradon for a bot in Eslant), at most once an hour.
    pub(super) fn quest_due(&self, config: &Config, now: u64) -> bool {
        let (Some(book), Some(nat)) = (config.quests(), self.nat.as_ref()) else {
            return false;
        };
        let town = if matches!(self.zone, 11 | 12) {
            21
        } else {
            self.zone
        };
        let active = nat.active_slots(book, self.job, self.nation);
        now >= self.quest_check
            && active < MAX_ACTIVE_GEAR
            && book.defs.iter().any(|d| {
                d.zone == town
                    && (active < MAX_ACTIVE || d.pays_gear())
                    && d.fits(self.job, self.nation)
                    && (d.level < self.level
                        || (d.level == self.level && u64::from(d.exp) <= self.xp))
                    && !d.outleveled(self.level)
                    && d.has_headroom(self.level)
                    && nat.quest(d.flag).is_none_or(|q| q.state == 4)
                    && book
                        .find(d.flag, self.job, self.nation)
                        .is_some_and(|f| std::ptr::eq(f, d))
                    && (book.reachable(config, d, self.nation, self.level, self.quest_huntable())
                        || (d.pays_gear() && nat.gear_reaches(d)))
            })
    }
}

impl Squad {
    /// Whether the bot may be called out of what it does now into a quest
    /// party: hunting, alive, not fighting, on no trip, and alone or in a
    /// party of natural bots only.
    fn may_gather(&self, slot: usize, now: u64) -> bool {
        matches!(self.brains[slot].state, State::Idle { .. } | State::Walk)
            && self.may_be_called(slot, now)
    }

    /// The same, whether it fights at the moment or not.
    pub(super) fn may_be_called(&self, slot: usize, now: u64) -> bool {
        let b = &self.brains[slot];
        b.natural()
            && b.nat.is_some()
            && b.plan == Plan::Hunt
            && b.hp > 0
            && !matches!(b.state, State::Dead { .. } | State::Away)
            && !b.trip_member
            && b.room_until == 0
            && b.gather_cd <= now
            && b.raid.is_none()
            && b.yield_retry <= now
            && b.back.is_none_or(|(_, until)| until <= now)
            && !self.regrouping(slot)
            && b.party.is_none_or(|p| {
                !self.held_party(Some(p))
                    && !self.mage_party(Some(p))
                    && self.humans_in(p) == 0
                    && self.parties.get(&p).is_some_and(|party| {
                        party
                            .members
                            .iter()
                            .all(|&m| self.brains[Self::slot(m)].natural())
                    })
            })
    }

    /// Owner rule: bots who need the same party-only monster for a
    /// gear-upgrade quest hunt it together. For every spot only a party may
    /// choose, those of its zone and nation whose level its band holds leave
    /// their mixed parties and form one party of the spot's `min_party` to
    /// eight members; the spot is chosen by `best_spot`, which prefers the one
    /// every member needs. With too few of them nobody is moved. Members of a
    /// party that already hunts such a monster together, bots in a fight or on
    /// a trip and parties with a player are left alone, and a bot is called at
    /// most once per `GATHER_CD_MS`.
    pub(super) fn gather_quest_parties(&mut self, config: &Config, now: u64) {
        if self.profiles.is_empty() || config.quests().is_none() {
            return;
        }
        let spread = config.settings.party_level_spread;
        let gear: Vec<Vec<u16>> = (0..self.brains.len())
            .map(|i| self.gear_of(config, i))
            .collect();
        for (at, area) in config.areas.iter().enumerate() {
            if area.min_party <= 1
                || area.mages
                || area.min_party > super::natural::BIG_PARTY[1]
                || self.boss_areas.iter().any(|&(a, _)| a == at)
                || self.claims.claimed(at)
            {
                continue;
            }
            let Some(kinds) = self.profiles.get(&at) else {
                continue;
            };
            let protos: Vec<u16> = kinds.iter().map(|k| k.proto).collect();
            let mobs: u32 = kinds.iter().map(|k| k.count).sum();
            let needs = |i: usize| gear[i].iter().any(|t| protos.contains(t));
            // Quest parties already together for this monster: every member
            // needs it (such a party is let into the spot), or it hunts it now.
            // Enough needing members in a mixed party that hunts something
            // else are not together for it, however many they are.
            let mut together: HashSet<u32> = HashSet::new();
            // Those of them at such a spot or on their way to one.
            let mut hunting: HashSet<u32> = HashSet::new();
            for (&id, party) in &self.parties {
                let needing = party
                    .members
                    .iter()
                    .filter(|&&m| needs(Self::slot(m)))
                    .count();
                if needing < area.min_party {
                    continue;
                }
                let leader = &self.brains[Self::slot(party.leader)];
                let at_it = self
                    .profiles
                    .get(&leader.area)
                    .is_some_and(|kinds| kinds.iter().any(|k| protos.contains(&k.proto)));
                let all = needing == party.members.len();
                if at_it || all {
                    together.insert(id);
                }
                if at_it || (all && leader.gather_cd > now) {
                    hunting.insert(id);
                }
            }
            let here = hunting
                .iter()
                .filter(|id| {
                    let b = &self.brains[Self::slot(self.parties[id].leader)];
                    b.zone == area.zone
                })
                .count();
            // (Parties called for it that are still on their way to its zone.)
            let coming = self.regroups.iter().filter(|r| r.area == at).count();
            if here + coming >= (mobs / MOBS_PER_GATHER).max(1) as usize {
                continue;
            }
            // Nobody waits in Eslant for a party: it is called together in the
            // homeland or Moradon and walks there.
            let eslant = matches!(area.zone, 11 | 12);
            let mut free: Vec<usize> = (0..self.brains.len())
                .filter(|&i| {
                    let b = &self.brains[i];
                    needs(i)
                        && (b.zone == area.zone
                            || (eslant
                                && b.transfer_cd <= now
                                && Self::natural_zones(b.nation, b.level).contains(&area.zone)))
                        && area.open(b.nation, true)
                        && b.level >= area.level[0]
                        && b.level <= area.level[1].saturating_add(super::natural::GEAR_QUEST_OVER)
                        && b.party.is_none_or(|p| !together.contains(&p))
                        && !b.banned_from(config, &area.name)
                        && b.hunt_avoid_area.is_none_or(|(a, _)| a != at)
                        && self.may_gather(i, now)
                })
                .collect();
            if eslant {
                // All of them there already, or all from outside.
                let there = |i: &usize| self.brains[*i].zone == area.zone;
                let inside = free.iter().filter(|i| there(i)).count();
                free.retain(|i| there(i) == (inside >= area.min_party));
                if config.terrain.has_zone(area.zone)
                    && config.route_to_area(at, area.nation).is_empty()
                {
                    continue;
                }
            }
            if free.len() < area.min_party {
                continue;
            }
            // The level most of them are near, then the closest to it.
            free.sort_by_key(|&i| (self.brains[i].level, self.brains[i].id));
            let near = |i: usize, o: usize| {
                let (a, b) = (&self.brains[i], &self.brains[o]);
                a.nation == b.nation && a.level.abs_diff(b.level) <= spread
            };
            let anchor = *free
                .iter()
                .max_by_key(|&&i| {
                    let mates = free.iter().filter(|&&o| near(i, o)).count();
                    (self.brains[i].job != 4, mates)
                })
                .expect("a bot");
            let level = self.brains[anchor].level;
            let mut pool: Vec<usize> = free
                .iter()
                .copied()
                .filter(|&i| i != anchor && near(anchor, i))
                .collect();
            pool.sort_by_key(|&i| self.brains[i].level.abs_diff(level));
            // One priest first, attackers next, a second priest last.
            let healer = pool.iter().position(|&i| self.brains[i].job == 4);
            let mut members = vec![anchor];
            if self.brains[anchor].job != 4
                && let Some(k) = healer
            {
                members.push(pool.remove(k));
            }
            pool.sort_by_key(|&i| self.brains[i].job == 4);
            for i in pool {
                if members.len() >= super::natural::BIG_PARTY[1] {
                    break;
                }
                let priests = members.iter().filter(|&&m| self.brains[m].job == 4);
                if self.brains[i].job != 4
                    || priests.count() < super::life::priest_cap(members.len() + 1)
                {
                    members.push(i);
                }
            }
            if members.len() < area.min_party || members.iter().all(|&m| self.brains[m].job == 4) {
                continue;
            }
            // (Nobody goes to Eslant without a priest.)
            if eslant && members.iter().all(|&m| self.brains[m].job != 4) {
                continue;
            }
            for &m in &members {
                self.leave_party(m, now, true);
                self.brains[m].party_cd = 0;
                self.brains[m].gather_cd = now + GATHER_CD_MS;
            }
            if self.brains[members[0]].zone == area.zone {
                self.make_party(config, &members, now);
            } else {
                self.regroup_to(config, &members, at, protos, now);
            }
            tracing::info!(
                spot = area.name,
                members = members.len(),
                "natural bots gathered for a quest"
            );
        }
    }
}

/// A town visit's quest business (before shopping): quests it outgrew are
/// dropped, finished ones handed in at the NPC of this town, new ones taken.
pub(super) fn visit(
    config: &Config,
    catalog: &Catalog,
    brain: &mut Brain,
    nat: &mut NatData,
    character: &Character,
    now: u64,
) -> f64 {
    let Some(book) = config.quests() else {
        return 0.0;
    };
    let zones = Squad::natural_zones(brain.nation, brain.level);
    let mut experience = 0.0;
    let econ = config.economy();
    let (job, nation) = (brain.job, brain.nation);
    brain.quest_check = now + QUEST_CHECK_MINUTES * 60_000;
    nat.note_gear_quests(econ, book, catalog, character, &brain.who());
    // Quests it has outgrown or cannot hunt for (and not finished) are given up.
    let stale = nat.stale_quests(
        book,
        job,
        nation,
        brain.level,
        &zones,
        brain.quest_huntable(),
    );
    for flag in stale {
        #[cfg(test)]
        count_stat(2);
        nat.abandon_quest(flag);
    }
    // Hand in what is finished at this town's NPCs.
    let finished: Vec<u16> = nat
        .quests
        .iter()
        .filter(|q| q.state == 1)
        .filter(|q| {
            book.find(q.flag, job, nation)
                .is_some_and(|d| d.zone == brain.zone && nat.quest_ready(d, q))
        })
        .map(|q| q.flag)
        .collect();
    for flag in finished {
        let Some(d) = book.find(flag, job, nation) else {
            continue;
        };
        let weight = (
            u32::from(brain.stats.weight),
            u32::from(brain.stats.max_weight),
        );
        if let Some(xp) = nat.hand_in(
            econ,
            catalog,
            character,
            brain.level,
            weight,
            d,
            &mut brain.rng,
        ) {
            brain.refit = true;
            #[cfg(test)]
            count_stat(1);
            experience += f64::from(xp);
        }
    }
    // New quests, the best first; one that pays a gear upgrade takes the
    // place of a quest the bot carries but never began.
    let who = brain.who();
    let offers = book.offers(
        config,
        econ,
        catalog,
        character,
        &who,
        nat,
        brain.quest_huntable(),
    );
    // (`offers` has the gear quests first.)
    let gear = offers
        .iter()
        .filter(|d| nat.gear_quest(econ, catalog, character, who.level, d))
        .count();
    let room = if matches!(brain.zone, 11 | 12) {
        offers.len()
    } else {
        nat.make_room(econ, book, catalog, character, &who, gear);
        let active = nat.active_slots(book, job, nation);
        let gear = gear.min(MAX_ACTIVE_GEAR.saturating_sub(active));
        gear.max(MAX_ACTIVE.saturating_sub(active))
    };
    if room > 0 {
        let picks: Vec<(u16, u16, u32)> = offers
            .into_iter()
            .take(room)
            .map(|d| (d.flag, d.npc, d.exchange))
            .collect();
        for (flag, npc, exchange) in picks {
            tracing::debug!(
                name = brain.name,
                quest = flag,
                npc,
                exchange,
                "natural bot took a quest"
            );
            #[cfg(test)]
            count_stat(0);
            nat.accept_quest(flag);
        }
    }
    nat.refresh_quests(book, job, nation);
    nat.note_gear_quests(econ, book, catalog, character, &brain.who());
    // New quests whose monsters are not at the spot it stands on: it looks
    // for another one as soon as it is back from town.
    if !nat.targets.is_empty() && !nat.targets.iter().any(|t| brain.safe.contains(t)) {
        brain.area_until = now;
    }
    brain.row_dirty = true;
    // (The experience is applied once the bot has its data back: the level
    // cap of a natural bot depends on it.)
    experience
}

impl Squad {
    /// Counts a kill of `prototype` for the quests of a natural bot.
    pub(super) fn quest_kill(&mut self, config: &Config, slot: usize, prototype: u16) {
        let Some(book) = config.quests() else {
            return;
        };
        let b = &mut self.brains[slot];
        let (job, nation) = (b.job, b.nation);
        if let Some(nat) = b.nat.as_mut()
            && nat.credit_quest_kill(book, job, nation, prototype)
        {
            b.row_dirty = true;
        }
    }
}

#[cfg(test)]
impl Squad {
    /// The quest states of a bot (tests).
    pub(crate) fn quests_of(&self, id: u16) -> Vec<BotQuest> {
        let mut out = self.brains[Self::slot(id)]
            .nat
            .as_ref()
            .map(|n| n.quests.clone())
            .unwrap_or_default();
        out.sort_by_key(|q| q.flag);
        out
    }

    /// Gives the bot one accepted quest and the monsters it wants, noted as a
    /// gear-upgrade quest or not (tests).
    pub(crate) fn set_quest_for_test(&mut self, id: u16, flag: u16, targets: &[u16], gear: bool) {
        let nat = self.brains[Self::slot(id)].nat.as_mut().unwrap();
        nat.quests = vec![BotQuest {
            flag,
            state: 1,
            counts: [0; 4],
        }];
        nat.targets = targets.to_vec();
        nat.gear_known = true;
        nat.gear_quests = if gear { vec![flag] } else { Vec::new() };
    }

    /// Whether the bot would go to town for its quests now (tests).
    pub(crate) fn quest_due_for_test(&self, config: &Config, id: u16, now: u64) -> bool {
        self.brains[Self::slot(id)].quest_due(config, now)
    }

    /// The town a finished quest sends the bot to (tests).
    pub(crate) fn quest_trip_for_test(&self, config: &Config, id: u16, now: u64) -> Option<u8> {
        self.brains[Self::slot(id)].quest_trip(config, now)
    }

    /// When the bot next looks for another spot (tests).
    pub(crate) fn area_until_for_test(&self, id: u16) -> u64 {
        self.brains[Self::slot(id)].area_until
    }

    /// Sets when the bot next looks for another spot (tests).
    pub(crate) fn set_area_until_for_test(&mut self, id: u16, until: u64) {
        self.brains[Self::slot(id)].area_until = until;
    }

    /// Whether the bot would be offered quest `flag`, and whether it keeps
    /// it once accepted and started, with its NPC moved to the bot's castle town or to
    /// Moradon (tests).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn gear_quest_for_test(
        &self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        id: u16,
        flag: u16,
        castle: bool,
        huntable: Option<&[u16]>,
    ) -> (bool, bool) {
        let b = &self.brains[Self::slot(id)];
        let mut def = config
            .quests()
            .unwrap()
            .defs
            .iter()
            .find(|d| d.flag == flag)
            .unwrap()
            .clone();
        def.zone = if castle { b.nation } else { 21 };
        let book = Book {
            defs: vec![def.clone()],
            skipped: Vec::new(),
        };
        let who = Who {
            zone: def.zone,
            ..b.who()
        };
        let mut nat = (**b.nat.as_ref().unwrap()).clone();
        let offered = book
            .offers(
                config,
                config.economy(),
                catalog,
                character,
                &who,
                &nat,
                None,
            )
            .iter()
            .any(|d| d.flag == flag);
        nat.accept_quest(flag);
        // Started (a kill counted): only the gear rule can keep it then.
        if let Some(q) = nat.quests.iter_mut().find(|q| q.flag == flag) {
            q.counts[0] = 1;
        }
        nat.note_gear_quests(config.economy(), &book, catalog, character, &who);
        let zones = Squad::natural_zones(b.nation, b.level);
        let kept = nat
            .stale_quests(&book, who.job, who.nation, who.level, &zones, huntable)
            .is_empty();
        (offered, kept)
    }

    /// The quests still active after making room for `wanted` gear quests,
    /// with the NPCs of `castle` in the bot's castle town (tests).
    pub(crate) fn make_room_for_test(
        &mut self,
        config: &Config,
        catalog: &Catalog,
        character: &Character,
        id: u16,
        carried: &[(u16, u8)],
        wanted: usize,
    ) -> Vec<u16> {
        let b = &mut self.brains[Self::slot(id)];
        let mut defs = config.quests().unwrap().defs.clone();
        for d in &mut defs {
            d.zone = b.nation;
        }
        let book = Book {
            defs,
            skipped: Vec::new(),
        };
        let who = b.who();
        let nat = b.nat.as_mut().unwrap();
        nat.quests = carried
            .iter()
            .map(|&(flag, kills)| BotQuest {
                flag,
                state: 1,
                counts: [kills, 0, 0, 0],
            })
            .collect();
        nat.make_room(config.economy(), &book, catalog, character, &who, wanted);
        nat.quests
            .iter()
            .filter(|q| q.state == 1)
            .map(|q| q.flag)
            .collect()
    }

    /// Sets a bot's job (tests).
    pub(crate) fn set_job_for_test(&mut self, id: u16, job: u8) {
        self.brains[Self::slot(id)].job = job;
    }

    /// Sets the monsters some spot holds safe for the bot (tests).
    pub(crate) fn set_huntable_for_test(&mut self, id: u16, huntable: Option<Vec<u16>>) {
        self.brains[Self::slot(id)].huntable = huntable;
    }

    /// One gathering pass (tests).
    pub(crate) fn gather_for_test(&mut self, config: &Config, now: u64) {
        self.gather_quest_parties(config, now);
    }

    /// The bot hunts and stands between two fights (tests).
    pub(crate) fn set_idle_for_test(&mut self, id: u16, now: u64) {
        let b = &mut self.brains[Self::slot(id)];
        b.plan = Plan::Hunt;
        b.state = State::Idle { until: now };
        b.hp = b.hp.max(1);
    }

    /// Works out what the bot can hunt (tests).
    pub(crate) fn refresh_huntable_for_test(&mut self, config: &Config, id: u16, now: u64) {
        self.refresh_huntable(config, Self::slot(id), now);
    }

    /// The state of one of the bot's quests (tests).
    pub(crate) fn quest_state_for_test(&self, id: u16, flag: u16) -> Option<u8> {
        let nat = self.brains[Self::slot(id)].nat.as_ref()?;
        nat.quest(flag).map(|q| q.state)
    }

    /// Gives up the quests that are not worth carrying on (tests).
    pub(crate) fn drop_stale_for_test(&mut self, config: &Config, id: u16) {
        self.brains[Self::slot(id)].drop_stale_quests(config);
    }

    /// Lets the next refit look at the shops at once (tests).
    pub(crate) fn reset_gear_check_for_test(&mut self, id: u16) {
        self.brains[Self::slot(id)].gear_check = 0;
    }

    /// The town whose shops sell gear the bot would wear (tests).
    pub(crate) fn gear_due_for_test(&self, id: u16) -> Option<u8> {
        self.brains[Self::slot(id)].gear_due
    }

    /// What the bot hunts for its quests (tests).
    pub(crate) fn focus_for_test(&self, id: u16) -> Option<Vec<u16>> {
        self.brains[Self::slot(id)].focus().map(<[u16]>::to_vec)
    }

    /// The safe monsters that apply where the bot is (tests).
    pub(crate) fn safe_here_for_test(&self, id: u16) -> Option<Vec<u16>> {
        self.brains[Self::slot(id)].safe_here().map(<[u16]>::to_vec)
    }

    /// Sets the monsters a bot's spot calls safe (tests).
    pub(crate) fn set_safe_for_test(&mut self, id: u16, safe: &[u16]) {
        let b = &mut self.brains[Self::slot(id)];
        b.safe = safe.to_vec();
        b.safe_area = b.area;
    }

    /// Credits a kill (tests).
    pub(crate) fn quest_kill_for_test(&mut self, config: &Config, id: u16, prototype: u16) {
        self.quest_kill(config, Self::slot(id), prototype);
    }

    /// Sets a bot's level and zone for a visit (tests).
    pub(crate) fn set_place_for_test(&mut self, id: u16, zone: u8, level: u8) {
        let b = &mut self.brains[Self::slot(id)];
        b.zone = zone;
        b.level = level;
    }

    /// Candidates for a solo bot among the given zones (tests): the spot
    /// scores and the safe monsters of each area.
    pub(crate) fn solo_candidates_for_test(
        &self,
        config: &Config,
        id: u16,
        zones: &[u8],
    ) -> Vec<(usize, Vec<u16>)> {
        let slot = Self::slot(id);
        let occ = self.occupancy_of(config, true);
        self.candidates(config, self.brains[slot].nation, zones, &[slot], &occ)
            .into_iter()
            .map(|c| (c.area, c.safe))
            .collect()
    }
}

#[cfg(test)]
impl Book {
    /// How many quests were skipped for a reason (tests, docs).
    pub(crate) fn skipped_for(&self, why: &str) -> usize {
        self.skipped
            .iter()
            .find(|(w, _)| *w == why)
            .map_or(0, |(_, n)| *n)
    }
}

#[cfg(test)]
mod spot_tests {
    use super::*;

    /// A quest of Eslant is kept while its monster is dead (it is gone for
    /// hours) and takes no slot of the others, which are given up as before.
    #[test]
    fn some_quest_spots_of_eslant_are_open_to_every_party() {
        let area = |zone: u8, proto: u16, min_party: usize| -> Area {
            serde_json::from_value(serde_json::json!({
                "name": "Quest", "zone": zone, "nation": 1, "x": 1.0, "z": 1.0,
                "radius": 30.0, "level": [61, 80], "hunters": [0, 0], "protos": [proto],
                "natural": true, "min_party": min_party, "quest": true
            }))
            .unwrap()
        };
        let open = |zone, proto, party, level| open_to_parties(&area(zone, proto, party), level);
        assert!(open(11, 1721, ESLANT_PARTY, 61) && open(12, 2152, ESLANT_PARTY, 64));
        assert!(!open(11, 2152, ESLANT_PARTY, 60) && open(11, 2152, ESLANT_PARTY, 61));
        // Too hard at that level, a monster not in the list, and the homeland.
        assert!(!open(11, 8007, ESLANT_PARTY, 65) && open(11, 8007, ESLANT_PARTY, 66));
        assert!(!open(11, 2253, ESLANT_PARTY, 80));
        assert!(!open(1, 1721, ESLANT_PARTY, 80));

        // The mage spots too, in the homelands and there, but not the hardest.
        let mages = |zone, proto, level| {
            let spot = Area {
                quest: false,
                mages: true,
                ..area(zone, proto, ESLANT_PARTY)
            };
            open_to_parties(&spot, level)
        };
        assert!(mages(11, 2251, 80) && mages(12, 2252, 80) && mages(2, 2201, 80));
        assert!(!mages(1, 2251, 50) && !mages(11, 2254, 80));
        assert!(mages(2, 2202, 57) && !mages(12, 2202, 64) && mages(12, 2252, 65));
        assert!(mages(11, 2153, 62) && mages(12, 2153, 62) && !mages(11, 2154, 72));

        // In disguise the hard hitters are open, each from its level.
        let form = |protos: &[u16]| {
            let mut spot = area(11, 0, ESLANT_PARTY);
            spot.protos = protos.to_vec();
            super::super::mages::party_form_level(&spot)
        };
        assert_eq!(form(&[2154]), Some(62));
        assert_eq!(form(&[2403, 2453]), Some(70));
        assert_eq!((form(&[2153]), form(&[2451, 2153])), (None, None));

        // Nobody goes to a party's spot of Eslant alone.
        let mut bot = Brain::vacant(1);
        bot.zone = 11;
        assert!(bot.lone_in_eslant(&area(11, 2152, ESLANT_PARTY)));
        assert!(!bot.lone_in_eslant(&area(11, 2152, 1)));
        assert!(!bot.lone_in_eslant(&area(1, 2152, ESLANT_PARTY)));
    }

    #[test]
    fn eslant_quests_wait_for_their_monster_and_take_no_slot() {
        let def = |flag: u16, zone: u8| Def {
            flag,
            npc: 1,
            zone,
            level: 70,
            exp: 0,
            class: 0,
            nation: 1,
            exchange: 1,
            kills: vec![(vec![800 + flag], 2)],
            items: Vec::new(),
            noah: 0,
            kind: 0,
            rewards: vec![(EXPERIENCE, 1)],
            repeatable: false,
        };
        let book = Book {
            defs: vec![def(1, 11), def(2, 1)],
            ..Default::default()
        };
        let quest = |flag: u16, done: u8| BotQuest {
            flag,
            state: 1,
            counts: [done, 0, 0, 0],
        };
        let nat = NatData {
            gear_known: true,
            quests: vec![quest(1, 1), quest(2, 0)],
            ..Default::default()
        };
        // No spot holds a monster of either.
        assert_eq!(
            nat.stale_quests(&book, 1, 1, 72, &[1, 11, 21], Some(&[])),
            [2]
        );
        assert_eq!(nat.active_slots(&book, 1, 1), 1);
    }

    #[test]
    fn spawn_groups_without_a_spot_become_quest_spots() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_spawns(id INTEGER PRIMARY KEY,prototype,zone,x0,z0,x1,z1,level,name,monster,respawn_ms,kind DEFAULT 0,regen_type DEFAULT 0);
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<4)
             INSERT INTO world_spawns(prototype,zone,x0,z0,x1,z1,level,name,monster,respawn_ms)
             SELECT 700,1,1000+i*50,1000,1000+i*50,1000,57,'covered',1,45000 FROM n
             UNION ALL SELECT 700,1,6000+i*50,6000,6000+i*50,6000,57,'open',1,45000 FROM n
             UNION ALL SELECT 701,1,3000,3000,3000,3000,50,'boss',1,7200000 FROM n
             UNION ALL SELECT 700,2,3000,3000,3000,3000,57,'other nation',1,45000 FROM n;",
        )
        .unwrap();
        let def = |proto: u16, reward: u32| Def {
            flag: 1,
            npc: 1,
            zone: 1,
            level: 46,
            exp: 0,
            class: 0,
            nation: 1,
            exchange: 1,
            kills: vec![(vec![proto], 10)],
            items: Vec::new(),
            noah: 0,
            kind: 0,
            rewards: vec![(reward, 1)],
            repeatable: false,
        };
        let covering: Area = serde_json::from_value(serde_json::json!({
            "name": "Covered", "zone": 1, "nation": 1, "x": 110, "z": 100, "radius": 30,
            "level": [46, 57], "hunters": [0, 0], "protos": [700], "natural": true
        }))
        .unwrap();
        let mut book = Book {
            defs: vec![def(700, 110110001), def(701, 110110001)],
            ..Default::default()
        };
        let spots = quest_areas(&book, &db, std::slice::from_ref(&covering));
        assert_eq!(spots.len(), 1, "only the uncovered group of the nation");
        let spot = &spots[0];
        assert!((spot.x - 610.0).abs() < 11.0 && (spot.z - 600.0).abs() < 1.0);
        assert_eq!((spot.zone, spot.nation, spot.level[0]), (1, 1, 49));
        assert!(spot.quest && spot.natural && spot.min_party == 4);
        // One that pays a quest accessory does too.
        book.defs = vec![def(700, 910_162_272)];
        assert_eq!(quest_areas(&book, &db, &[covering]).len(), 1);
        // In Eslant any quest makes its spots, from the quest's own level on,
        // and a quest monster that stands alone is one for a full party.
        db.execute_batch(
            "INSERT INTO world_spawns(prototype,zone,x0,z0,x1,z1,level,name,monster,respawn_ms)
             VALUES (800,11,1000,1000,1000,1000,76,'Doom',1,30000),(800,11,1050,1000,1050,1000,76,'Doom',1,30000),
                    (800,11,1100,1000,1100,1000,76,'Doom',1,30000),(801,11,5000,5000,5000,5000,160,'[Quest]One',1,28800000),
                    (802,11,7000,5000,7000,5000,160,'Lord',1,28800000);",
        )
        .unwrap();
        let eslant = |proto: u16, level: u8, reward: u32| Def {
            zone: 11,
            level,
            ..def(proto, reward)
        };
        book.defs = vec![
            eslant(800, 61, EXPERIENCE),
            eslant(801, 70, 110_110_001),
            eslant(802, 70, EXPERIENCE),
        ];
        let spots: Vec<_> = quest_areas(&book, &db, &[])
            .iter()
            .map(|a| (a.protos[0], a.level, a.min_party, a.lone_quest()))
            .collect();
        assert_eq!(
            spots,
            [
                (800, [61, 80], ESLANT_PARTY, false),
                (801, [70, 80], ESLANT_RARE_PARTY, true)
            ]
        );
        // A quest that pays no item makes no spot.
        book.defs = vec![def(700, 900_000_000)];
        assert!(quest_areas(&book, &db, &[]).is_empty());
    }
}
