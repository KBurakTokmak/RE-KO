//! Authoritative static rule table for every zone the 1453 client has.
//!
//! The values follow the known 1453 server zone attributes (zone flags, level
//! bracket, `CanChangeZone`, death/NP/relog rules); Open-KO matches except where
//! noted. Zones 75, 85, 87, 93 and 94 are not in the 1453 client zone list but
//! keep their known server rows because the Rust server already hosts them.
//! Event zones (Border Defence War 84, Lunar War 61-64, Forgotten Temple 55,
//! Castle Siege Delos 30) keep their runtime gates in `events.rs`; the table only
//! carries their static part. [`rule`] returns the 1453 default (PvP ability,
//! no flags, no limits) for any zone not listed.

/// Who can fight whom in the zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pvp {
    None,
    /// Players of different nations.
    OtherNation,
    /// Other nations, only while an invasion has opened the homeland (1, 2).
    OtherNationInvasion,
    /// Everybody except party and clan mates (Moradon arena).
    Everyone,
    /// Decided by an event controller at runtime (Delos siege clans, BDW rooms).
    Runtime,
}

/// How a character may enter the zone through gates and map events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Level bracket and National Points only.
    Open,
    /// A nation's homeland (`nation`); the other nation enters only while an
    /// invasion is open and `invadable` is set.
    Home { nation: u8, invadable: bool },
    /// War zone; the active war decides entry.
    War,
    /// Entered through its own event, challenge or script controller.
    Event,
}

/// Whether a relogging character is sent home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relog {
    Stay,
    /// Always (Forgotten Temple, Border Defence War: a disconnect leaves).
    Home,
    /// Only the runtime gates decide (closed war zones, locked-out zones).
    Gated,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoneRule {
    pub zone: u8,
    #[allow(dead_code)] // documentation and tests
    pub name: &'static str,
    /// Native zone ability type byte (0 neutral, 1 PvP, 6 siege disabled,
    /// 7 Caitharos arena, 8 PvP with neutral NPCs).
    pub ability: u8,
    pub pvp: Pvp,
    pub trade_other_nation: bool,
    pub talk_other_nation: bool,
    /// Cross-nation parties allowed (Moradon, Forgotten Temple).
    pub party_other_nation: bool,
    pub min_level: u8,
    pub max_level: u8,
    pub entry: Entry,
    /// Entry needs National Points above zero.
    pub needs_np: bool,
    /// Static kill National Points `(gain, loss)`; a running war overrides it.
    pub np_kill: Option<(u32, u32)>,
    /// A death costs experience (zone-level; the per-killer rule is in `death.rs`).
    pub death_xp_loss: bool,
    /// Nation start/arena safety rectangles exist (coordinates live in `pvp.rs`).
    pub safe_areas: bool,
    pub relog: Relog,
    /// The town (return) scroll works in the zone.
    pub town_scroll: bool,
}

const MAX: u8 = 255;

const fn z(zone: u8, name: &'static str, ability: u8, pvp: Pvp) -> ZoneRule {
    ZoneRule {
        zone,
        name,
        ability,
        pvp,
        trade_other_nation: false,
        talk_other_nation: false,
        party_other_nation: false,
        min_level: 1,
        max_level: MAX,
        entry: Entry::Open,
        needs_np: false,
        np_kill: None,
        death_xp_loss: true,
        safe_areas: false,
        relog: Relog::Stay,
        town_scroll: true,
    }
}

impl ZoneRule {
    const fn trade(mut self) -> Self {
        self.trade_other_nation = true;
        self
    }
    const fn talk(mut self) -> Self {
        self.talk_other_nation = true;
        self
    }
    const fn party(mut self) -> Self {
        self.party_other_nation = true;
        self
    }
    const fn levels(mut self, min: u8, max: u8) -> Self {
        self.min_level = min;
        self.max_level = max;
        self
    }
    const fn entry(mut self, entry: Entry) -> Self {
        self.entry = entry;
        self
    }
    const fn np_gate(mut self) -> Self {
        self.needs_np = true;
        self
    }
    const fn np(mut self, gain: u32, loss: u32) -> Self {
        self.np_kill = Some((gain, loss));
        self
    }
    const fn no_xp_loss(mut self) -> Self {
        self.death_xp_loss = false;
        self
    }
    const fn safe(mut self) -> Self {
        self.safe_areas = true;
        self
    }
    const fn relog(mut self, relog: Relog) -> Self {
        self.relog = relog;
        self
    }
    const fn no_town_scroll(mut self) -> Self {
        self.town_scroll = false;
        self
    }

    /// The native `0x5e` zone ability packet. `ability` overrides the type
    /// byte (Delos follows the siege state); `tariff` is the castle rate.
    pub fn ability_packet(&self, ability: Option<u8>, tariff: u8) -> [u8; 7] {
        [
            0x5e,
            1,
            u8::from(self.trade_other_nation),
            ability.unwrap_or(self.ability),
            u8::from(self.talk_other_nation),
            tariff,
            0,
        ]
    }

    /// Nation that owns the zone as its homeland, if any.
    pub fn home_nation(&self) -> Option<u8> {
        match self.entry {
            Entry::Home { nation, .. } => Some(nation),
            _ => None,
        }
    }
}

const ABILITY_NEUTRAL: u8 = 0;
const ABILITY_PVP: u8 = 1;
const ABILITY_SIEGE_DISABLED: u8 = 6;
const ABILITY_CAITHAROS: u8 = 7;
const ABILITY_PVP_NEUTRAL_NPCS: u8 = 8;

const HOME: u8 = 30;
/// Luferson and El Morad: owner decision lowers the 1453 level 30 to 25.
const HOMELAND: u8 = 25;
const ESLANT: u8 = 60;
const BIFROST: u8 = 35;
const WAR: u8 = 35;

pub(crate) static RULES: [ZoneRule; 36] = [
    z(1, "Luferson (Karus)", ABILITY_PVP, Pvp::OtherNationInvasion)
        .levels(HOMELAND, MAX)
        .entry(Entry::Home {
            nation: 1,
            invadable: true,
        })
        .safe()
        .relog(Relog::Gated),
    z(2, "El Morad", ABILITY_PVP, Pvp::OtherNationInvasion)
        .levels(HOMELAND, MAX)
        .entry(Entry::Home {
            nation: 2,
            invadable: true,
        })
        .safe()
        .relog(Relog::Gated),
    z(11, "Karus Eslant", ABILITY_PVP, Pvp::OtherNation)
        .levels(ESLANT, MAX)
        .entry(Entry::Home {
            nation: 1,
            invadable: false,
        }),
    z(12, "El Morad Eslant", ABILITY_PVP, Pvp::OtherNation)
        .levels(ESLANT, MAX)
        .entry(Entry::Home {
            nation: 2,
            invadable: false,
        }),
    z(21, "Moradon", ABILITY_NEUTRAL, Pvp::None)
        .trade()
        .talk()
        .party(),
    z(30, "Delos", ABILITY_SIEGE_DISABLED, Pvp::Runtime)
        .trade()
        .talk()
        .levels(HOME, MAX)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(31, "Bifrost", ABILITY_PVP_NEUTRAL_NPCS, Pvp::OtherNation)
        .levels(BIFROST, MAX)
        .no_xp_loss()
        .safe()
        .relog(Relog::Gated),
    z(
        32,
        "Desperation Abyss",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .talk()
    .levels(HOME, MAX),
    z(33, "Hell Abyss", ABILITY_PVP_NEUTRAL_NPCS, Pvp::OtherNation)
        .talk()
        .levels(HOME, MAX),
    z(
        34,
        "Dragon Cave",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .talk()
    .levels(HOME, MAX),
    z(48, "Colosseum", ABILITY_NEUTRAL, Pvp::Everyone)
        .talk()
        .entry(Entry::Event)
        .no_xp_loss()
        .safe(),
    z(51, "Orc Arena", ABILITY_NEUTRAL, Pvp::None)
        .trade()
        .talk()
        .no_town_scroll(),
    z(52, "Blood Don Arena", ABILITY_NEUTRAL, Pvp::None)
        .trade()
        .talk()
        .no_town_scroll(),
    z(53, "Goblin Arena", ABILITY_NEUTRAL, Pvp::None)
        .trade()
        .talk()
        .no_town_scroll(),
    z(54, "Caitharos Arena", ABILITY_CAITHAROS, Pvp::OtherNation)
        .talk()
        .no_town_scroll(),
    z(55, "Forgotten Temple", ABILITY_NEUTRAL, Pvp::None)
        .trade()
        .talk()
        .party()
        .entry(Entry::Event)
        .no_xp_loss()
        .relog(Relog::Home)
        .no_town_scroll(),
    z(61, "Napies Gorge", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(62, "Alseids Prairie", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(63, "Nieds Triangle", ABILITY_PVP, Pvp::OtherNation)
        .levels(WAR, 59)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(64, "Nereid's Island", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(65, "Battle Zone 5", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(66, "Battle Zone 6", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(69, "Snow War", ABILITY_PVP, Pvp::OtherNation)
        .entry(Entry::War)
        .no_xp_loss()
        .relog(Relog::Gated),
    z(71, "Ronark Land", ABILITY_PVP, Pvp::OtherNation)
        .levels(35, MAX)
        .np_gate()
        .np(64, 50)
        .relog(Relog::Gated),
    z(72, "Ardream", ABILITY_PVP, Pvp::OtherNation)
        .levels(35, 59)
        .np_gate()
        .np(32, 25)
        .relog(Relog::Gated),
    z(
        75,
        "Krowaz Dominion",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .talk()
    .levels(70, MAX)
    .no_xp_loss(),
    z(81, "Monster Squad 1", ABILITY_PVP, Pvp::None).entry(Entry::Event),
    z(82, "Monster Squad 2", ABILITY_PVP, Pvp::None).entry(Entry::Event),
    z(83, "Monster Squad 3", ABILITY_PVP, Pvp::None).entry(Entry::Event),
    z(84, "Border Defence War", ABILITY_PVP, Pvp::Runtime)
        .levels(70, MAX)
        .entry(Entry::Event)
        .np(16, 12)
        .no_xp_loss()
        .relog(Relog::Home)
        .no_town_scroll(),
    z(85, "Chaos Dungeon", ABILITY_PVP, Pvp::Runtime)
        .entry(Entry::Event)
        .no_xp_loss()
        .no_town_scroll(),
    z(
        87,
        "Juraid Mountain",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .levels(70, MAX)
    .entry(Entry::Event)
    .no_xp_loss(),
    z(91, "Monster Summon Storage", ABILITY_PVP, Pvp::None).entry(Entry::Event),
    z(92, "Prison", ABILITY_PVP_NEUTRAL_NPCS, Pvp::OtherNation).entry(Entry::Event),
    z(
        93,
        "Isiloon Arena",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .talk()
    .entry(Entry::Event)
    .no_xp_loss(),
    z(
        94,
        "Felankor Arena",
        ABILITY_PVP_NEUTRAL_NPCS,
        Pvp::OtherNation,
    )
    .talk()
    .entry(Entry::Event)
    .no_xp_loss(),
];

const DEFAULT: ZoneRule = z(0, "Unlisted", ABILITY_PVP, Pvp::None);

/// The rule of `zone`; the 1453 default for an unlisted zone.
pub(crate) fn rule(zone: u8) -> &'static ZoneRule {
    RULES.iter().find(|r| r.zone == zone).unwrap_or(&DEFAULT)
}

/// Why a static entry check refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Denied {
    MinLevel(u8),
    MaxLevel(u8, u8),
    Nation,
    NationalPoints,
}

impl Denied {
    pub fn message(self) -> String {
        match self {
            Denied::MinLevel(min) => {
                format!("You must be level {min} or higher to enter this zone.")
            }
            Denied::MaxLevel(min, max) => {
                format!("This zone is restricted to levels {min}-{max}.")
            }
            Denied::Nation => "You cannot enter that nation's territory.".into(),
            Denied::NationalPoints => "You need National Points to enter this zone.".into(),
        }
    }
}

/// Static part of known 1453 `CanChangeZone`: level bracket, homeland nation
/// (`invaded` opens an invadable homeland to the other nation) and the
/// National Points requirement. War, siege and event zones keep their runtime
/// gates, so their bracket is not checked here. Operators bypass everything.
pub(crate) fn check_entry(
    zone: u8,
    nation: u8,
    level: u8,
    loyalty: u32,
    invaded: bool,
    admin: bool,
) -> Result<(), Denied> {
    let rule = rule(zone);
    if admin || matches!(rule.entry, Entry::War | Entry::Event) {
        return Ok(());
    }
    if level < rule.min_level {
        return Err(Denied::MinLevel(rule.min_level));
    }
    if level > rule.max_level {
        return Err(Denied::MaxLevel(rule.min_level, rule.max_level));
    }
    if let Entry::Home {
        nation: home,
        invadable,
    } = rule.entry
        && home != nation
        && !(invadable && invaded)
    {
        return Err(Denied::Nation);
    }
    if rule.needs_np && loyalty == 0 {
        return Err(Denied::NationalPoints);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT_ZONES: [u8; 34] = [
        1, 2, 11, 12, 21, 30, 31, 32, 33, 34, 48, 51, 52, 53, 54, 55, 61, 62, 63, 64, 69, 71, 72,
        75, 81, 82, 83, 84, 85, 87, 91, 92, 93, 94,
    ];

    #[test]
    fn every_client_zone_has_exactly_one_row() {
        for zone in CLIENT_ZONES {
            assert_eq!(RULES.iter().filter(|r| r.zone == zone).count(), 1, "{zone}");
        }
        assert_eq!(rule(200).name, "Unlisted");
    }

    #[test]
    fn ability_packets_match_the_native_flags() {
        let p = |zone| rule(zone).ability_packet(None, 10);
        assert_eq!(p(21), [0x5e, 1, 1, 0, 1, 10, 0]);
        assert_eq!(p(30), [0x5e, 1, 1, 6, 1, 10, 0]);
        assert_eq!(
            rule(30).ability_packet(Some(3), 17),
            [0x5e, 1, 1, 3, 1, 17, 0]
        );
        assert_eq!(p(31), [0x5e, 1, 0, 8, 0, 10, 0]);
        assert_eq!(p(33), [0x5e, 1, 0, 8, 1, 10, 0]);
        assert_eq!(p(48), [0x5e, 1, 0, 0, 1, 10, 0]);
        assert_eq!(p(52), [0x5e, 1, 1, 0, 1, 10, 0]);
        assert_eq!(p(54), [0x5e, 1, 0, 7, 1, 10, 0]);
        assert_eq!(p(55), [0x5e, 1, 1, 0, 1, 10, 0]);
        for zone in [1, 2, 11, 12, 61, 71, 72, 81, 84, 91, 200] {
            assert_eq!(p(zone), [0x5e, 1, 0, 1, 0, 10, 0], "{zone}");
        }
        assert_eq!(p(92), [0x5e, 1, 0, 8, 0, 10, 0]);
    }

    #[test]
    fn entry_checks_levels_nation_and_national_points() {
        let c =
            |zone, nation, level, np, invaded| check_entry(zone, nation, level, np, invaded, false);
        assert_eq!(c(71, 1, 34, 5, false), Err(Denied::MinLevel(35)));
        assert_eq!(c(71, 1, 35, 0, false), Err(Denied::NationalPoints));
        assert_eq!(c(71, 1, 80, 1, false), Ok(()));
        assert_eq!(c(72, 2, 60, 1, false), Err(Denied::MaxLevel(35, 59)));
        assert_eq!(c(72, 2, 59, 1, false), Ok(()));
        assert_eq!(c(11, 1, 59, 0, false), Err(Denied::MinLevel(60)));
        assert_eq!(c(11, 1, 60, 0, false), Ok(()));
        assert_eq!(c(11, 2, 70, 0, true), Err(Denied::Nation));
        assert_eq!(c(1, 2, 70, 0, false), Err(Denied::Nation));
        assert_eq!(c(1, 2, 70, 0, true), Ok(()));
        assert_eq!(c(1, 1, 24, 0, false), Err(Denied::MinLevel(25)));
        assert_eq!(c(1, 1, 25, 0, false), Ok(()));
        assert_eq!(c(2, 2, 25, 0, false), Ok(()));
        assert_eq!(c(32, 1, 29, 0, false), Err(Denied::MinLevel(30)));
        assert_eq!(c(21, 1, 1, 0, false), Ok(()));
        // War and event zones are gated at runtime.
        assert_eq!(c(63, 1, 1, 0, false), Ok(()));
        assert_eq!(c(84, 1, 1, 0, false), Ok(()));
        assert_eq!(check_entry(71, 1, 1, 0, false, true), Ok(()));
    }

    #[test]
    fn pvp_np_xp_relog_and_town_scroll_rules() {
        assert_eq!(rule(48).pvp, Pvp::Everyone);
        assert_eq!(rule(48).np_kill, None);
        assert_eq!(rule(71).np_kill, Some((64, 50)));
        assert_eq!(rule(72).np_kill, Some((32, 25)));
        assert_eq!(rule(84).np_kill, Some((16, 12)));
        assert_eq!(rule(21).pvp, Pvp::None);
        assert_eq!(rule(30).pvp, Pvp::Runtime);
        assert!(!rule(31).death_xp_loss && !rule(55).death_xp_loss);
        assert!(rule(21).death_xp_loss && rule(71).death_xp_loss && rule(1).death_xp_loss);
        assert_eq!(rule(55).relog, Relog::Home);
        assert_eq!(rule(84).relog, Relog::Home);
        assert!(!rule(54).town_scroll && !rule(84).town_scroll && rule(48).town_scroll);
        assert!(rule(21).party_other_nation && rule(55).party_other_nation);
        assert!(!rule(30).party_other_nation && rule(30).trade_other_nation);
    }
}
