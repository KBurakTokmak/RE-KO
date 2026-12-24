//! Bifrost for the natural bots (owner rule): once a day, for ninety minutes in
//! the evening, parties with a priest hunt there. Only its roads, its hunting
//! places and its hours are here; the outing itself is one of `hunt_fields.rs`.

use super::Terrain;

type At = (f32, f32);

pub(super) const ZONE: u8 = 31;

/// Minutes of the day (local time) it is open to bots. Nothing else runs then:
/// the Border Defence War signs up at 12:00 and 19:30, the Castle Siege starts
/// at 19:50, the wars at 20:00 and the Forgotten Temple at 22:15.
const OPEN: [u64; 2] = [17 * 60 + 45, 19 * 60 + 15];
/// Later than this many minutes before the end nobody sets out any more.
const WORTH_IT: u64 = 20;

/// The time left (ms) for an outing that starts at this second of the day.
pub(super) fn time_left(second: u64) -> Option<u64> {
    let [from, to] = OPEN.map(|m| m * 60);
    (second >= from && second + WORTH_IT * 60 <= to).then(|| (to - second) * 1_000)
}

/// A place where monsters are hunted: its middle (metres) and the average level
/// from which a party goes there. The monsters' own levels (110 to 210) say
/// only in which order the places come.
pub(super) struct Slot {
    pub at: At,
    pub level: u8,
}

const fn slot(x: f32, z: f32, level: u8) -> Slot {
    Slot { at: (x, z), level }
}

/// In the order of the road.
pub(super) const SLOTS: [Slot; 11] = [
    // Ego
    slot(238.0, 766.0, 65),
    // Glutton
    slot(806.0, 785.0, 72),
    // Ashiton, in the east
    slot(742.0, 582.0, 72),
    // Wratch
    slot(643.0, 367.0, 73),
    // Sloth
    slot(412.0, 480.0, 75),
    slot(475.0, 440.0, 75),
    // Ashiton, behind the maze
    slot(139.0, 318.0, 76),
    // Lust
    slot(152.0, 161.0, 78),
    // Envy
    slot(495.0, 180.0, 78),
    slot(556.0, 185.0, 78),
    // Greed
    slot(788.0, 180.0, 80),
];

/// The place nearest to `at`.
pub(super) fn nearest(at: At) -> &'static Slot {
    let far = |s: &Slot| (s.at.0 - at.0).hypot(s.at.1 - at.1);
    SLOTS
        .iter()
        .min_by(|a, b| far(a).total_cmp(&far(b)))
        .expect("a place")
}

/// The average level a party needs for this monster; `None`: it leaves it alone
/// (the towers, the chamber bosses).
pub(super) fn level_for(prototype: u16) -> Option<u8> {
    Some(match prototype {
        5851 => 65,
        5951 | 6651 => 72,
        6051 => 73,
        6151 => 75,
        6251 | 6351 => 78,
        6451 => 80,
        _ => return None,
    })
}

/// The bridge from the chamber behind the Egos over the tower yard to the
/// Gluttons (x, z and height in metres). The walk map holds the ground alone.
const BRIDGE: [(f32, f32, f32); 26] = [
    (421.0, 857.0, 109.9),
    (447.0, 881.0, 124.8),
    (455.0, 881.0, 124.8),
    (477.0, 867.0, 124.8),
    (480.0, 859.0, 124.8),
    (481.0, 831.0, 124.9),
    (485.0, 825.0, 125.5),
    (499.0, 811.0, 131.8),
    (515.0, 807.0, 131.8),
    (541.0, 799.0, 141.0),
    (557.0, 797.0, 141.0),
    (605.0, 784.0, 141.0),
    (609.0, 791.0, 139.8),
    (615.0, 813.0, 133.7),
    (615.0, 825.0, 131.0),
    (609.0, 831.0, 131.0),
    (579.0, 841.0, 131.0),
    (579.0, 849.0, 129.4),
    (585.0, 871.0, 122.1),
    (590.0, 879.0, 120.4),
    (605.0, 876.0, 120.4),
    (623.0, 871.0, 124.7),
    (657.0, 865.0, 124.9),
    (690.0, 897.0, 124.9),
    (735.0, 855.0, 114.7),
    (753.0, 837.0, 109.9),
];
/// The ramp from the hall of the Sloths into the maze.
const RAMP: [(f32, f32, f32); 5] = [
    (281.0, 549.0, 112.4),
    (277.0, 549.0, 113.7),
    (263.0, 549.0, 113.3),
    (255.0, 549.0, 115.5),
    (249.0, 549.0, 114.5),
];
/// The way through the maze: its passages are narrower than a cell.
const MAZE: [At; 41] = [
    (249.0, 549.0),
    (242.0, 547.0),
    (236.25, 545.25),
    (236.25, 546.75),
    (233.75, 549.25),
    (231.75, 549.25),
    (226.75, 555.25),
    (211.75, 555.25),
    (207.75, 558.75),
    (184.75, 558.75),
    (172.75, 546.75),
    (172.75, 540.25),
    (177.75, 535.25),
    (177.75, 532.75),
    (163.75, 519.25),
    (152.25, 519.25),
    (150.25, 521.25),
    (149.75, 533.75),
    (146.25, 537.25),
    (143.25, 537.25),
    (141.75, 535.75),
    (137.25, 530.75),
    (137.25, 521.25),
    (125.75, 509.25),
    (125.75, 507.25),
    (127.75, 505.25),
    (135.75, 506.25),
    (137.25, 506.25),
    (137.25, 504.75),
    (136.75, 493.25),
    (146.25, 483.25),
    (146.25, 473.25),
    (157.75, 461.75),
    (157.75, 451.75),
    (159.75, 449.25),
    (159.75, 447.25),
    (157.75, 445.25),
    (153.25, 445.25),
    (149.75, 447.75),
    (144.75, 447.75),
    (137.25, 440.25),
];

/// Joins the parts of Bifrost the walk map keeps apart.
pub(super) fn open_roads(terrain: &mut Terrain) {
    terrain.raise_way(ZONE, &BRIDGE);
    terrain.raise_way(ZONE, &RAMP);
    terrain.open_way(ZONE, &MAZE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_opens_once_a_day_for_ninety_minutes() {
        let at = |h: u64, m: u64| time_left((h * 60 + m) * 60);
        assert_eq!(at(17, 44), None);
        assert_eq!(at(17, 45), Some(90 * 60_000));
        assert_eq!(at(18, 45), Some(30 * 60_000));
        assert_eq!(at(18, 56), None);
        assert_eq!(at(5, 45), None);
    }

    #[test]
    fn every_place_is_joined_to_both_entrances_by_road() {
        let game = reko_common::game_dir();
        if !game.join("Data/Zones.tbl").exists() {
            return;
        }
        let mut t = Terrain::load(&game, &[ZONE]);
        let starts = [(78.0, 730.0), (245.0, 950.0)];
        assert!(!t.connected(ZONE, starts[0], SLOTS[1].at));
        open_roads(&mut t);
        for start in starts {
            for s in &SLOTS {
                let mut rng = super::super::Rng::new(5);
                let near = t.spot_near(ZONE, s.at, 6.0, start, &mut rng);
                let near = near.unwrap_or_else(|| panic!("no way to {:?}", s.at));
                let way = t.path(ZONE, start, near, 300_000).expect("a way");
                let mut long = 0.0;
                let mut from = start;
                for p in way {
                    long += (p.0 - from.0).hypot(p.1 - from.1);
                    from = p;
                }
                assert!(long < 4_000.0, "{:?} {long}", s.at);
                println!("{start:?} -> {:?}: {long:.0} m", s.at);
            }
        }
        // On the bridge a walker stands on it, not on the yard below.
        let on = t.height(ZONE, 581.0, 790.5).unwrap();
        assert!((on - 141.0).abs() < 1.0, "{on}");
        assert!(t.height(ZONE, 581.0, 760.0).unwrap() < 120.0);
    }
}
