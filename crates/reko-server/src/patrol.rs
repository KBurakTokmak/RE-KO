//! Movement type 3 patrols: straight-line walks along the spawn's route points.
//!
//! Known 1453 server behavior (`RandomMove`, `IsInPathRange`, `GetNearPathPoint`):
//! the route is walked once, in order, and the monster then stands still; the
//! next point counts as reachable within 41 m; after a fight or leash return a
//! monster too far from its next point resumes from the nearer of its last and
//! next point if that is within 100 m, otherwise it walks 40 m toward the first
//! point; a leg beyond 100 m is dropped. There is no terrain pathfinding (owner
//! rule), so legs are straight lines. Spawn rows store each point as 4+4 digits
//! of game coordinates; rows mangled by a numeric import (scientific notation)
//! cannot be recovered and give no route, so those spawns stay stationary.
use crate::movement::Position;

/// Longest leg a patrol will attempt (`NPC_MAX_MOVE_RANGE`).
const MAX_LEG_M: f32 = 100.0;
/// Distance within which the next route point counts as reachable.
const IN_RANGE_M: f32 = 41.0;
/// Recovery step toward the first point when no route point is near.
const RECOVER_STEP_M: f32 = 40.0;

/// Parses a route (`xxxxzzzz` per point, leading zeros possibly dropped) into
/// position units (tenths of a metre). Returns `None` for empty or damaged text.
pub(crate) fn parse(path: &str) -> Option<std::sync::Arc<[(u16, u16)]>> {
    let path = path.trim();
    if path.is_empty() || path.len() > 8 * 255 || !path.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let padded = format!("{path:0>width$}", width = path.len().div_ceil(8) * 8);
    let mut points = Vec::new();
    for chunk in padded.as_bytes().chunks(8) {
        let x: u32 = std::str::from_utf8(&chunk[..4]).ok()?.parse().ok()?;
        let z: u32 = std::str::from_utf8(&chunk[4..]).ok()?.parse().ok()?;
        points.push((u16::try_from(x * 10).ok()?, u16::try_from(z * 10).ok()?));
    }
    Some(points.into())
}

fn metres(a: Position, b: (u16, u16)) -> f32 {
    f32::from(a.x.abs_diff(b.0)).hypot(f32::from(a.z.abs_diff(b.1))) / 10.0
}

/// What a patrol wants next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Leg {
    /// Walk in a straight line to this point.
    Go(Position),
    /// Nothing to do now; try again after the next pause.
    Wait,
    /// The route is finished; the monster stands still.
    Done,
}

/// Progress along a route (`m_sPathCount`).
#[derive(Default, Debug, Clone)]
pub(crate) struct Patrol {
    next: usize,
    pub done: bool,
}

impl Patrol {
    /// Forgets progress (respawn, or a guard resuming after a fight).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Nearest of the last and next point, within the leg limit.
    fn near(route: &[(u16, u16)], at: usize, pos: Position) -> Option<usize> {
        let other = if at + 1 >= route.len() {
            at.saturating_sub(1)
        } else {
            at + 1
        };
        let (here, there) = (metres(pos, route[at]), metres(pos, route[other]));
        let (best, d) = if here <= there {
            (at, here)
        } else {
            (other, there)
        };
        (d <= MAX_LEG_M).then_some(best)
    }

    /// Chooses the next destination from the current position.
    pub fn next_leg(&mut self, route: &[(u16, u16)], pos: Position) -> Leg {
        if route.is_empty() || self.done {
            return Leg::Wait;
        }
        if self.next >= route.len() {
            self.reset();
            self.done = true;
            return Leg::Done;
        }
        let dest = if self.next != 0 && metres(pos, route[self.next]) > IN_RANGE_M {
            self.next -= 1;
            match Self::near(route, self.next, pos) {
                Some(n) => {
                    self.next = n;
                    route[n]
                }
                None => {
                    let first = route[0];
                    let t = (RECOVER_STEP_M / metres(pos, first).max(0.01)).min(1.0);
                    let lerp = |a: u16, b: u16| {
                        (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u16
                    };
                    (lerp(pos.x, first.0), lerp(pos.z, first.1))
                }
            }
        } else {
            route[self.next]
        };
        self.next += 1;
        if metres(pos, dest) > MAX_LEG_M {
            self.next = self.next.saturating_sub(1);
            return Leg::Wait;
        }
        Leg::Go(Position {
            x: dest.0,
            z: dest.1,
            ..pos
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: u16, z: u16) -> Position {
        Position {
            zone: 1,
            x,
            z,
            y: 0,
        }
    }

    #[test]
    fn parses_points_and_pads_dropped_zero() {
        assert_eq!(&*parse("01020166").unwrap(), &[(1020, 1660)]);
        assert_eq!(&*parse("1020166").unwrap(), &[(1020, 1660)]);
        assert_eq!(
            &*parse("0510059705110598").unwrap(),
            &[(5100, 5970), (5110, 5980)]
        );
    }

    #[test]
    fn mangled_or_empty_text_gives_no_route() {
        assert!(parse("").is_none());
        assert!(parse("NULL").is_none());
        assert!(parse("5,1006E+14").is_none());
        assert!(parse("4.07048E+86").is_none());
    }

    #[test]
    fn walks_route_once_then_stops() {
        // Points 30 m apart: each is within the 41 m reach of the previous one.
        let route = [(1000, 1000), (1300, 1000), (1600, 1000)];
        let mut p = Patrol::default();
        let mut pos = at(990, 1000);
        for expected in route {
            assert_eq!(p.next_leg(&route, pos), Leg::Go(at(expected.0, expected.1)));
            pos = at(expected.0, expected.1);
        }
        assert_eq!(p.next_leg(&route, pos), Leg::Done);
        assert!(p.done);
        assert_eq!(p.next_leg(&route, pos), Leg::Wait);
        p.reset();
        assert_eq!(p.next_leg(&route, pos), Leg::Go(at(1000, 1000)));
    }

    #[test]
    fn resumes_from_nearest_point_after_leaving_the_route() {
        let route = [(1000, 1000), (1300, 1000), (1600, 1000), (1900, 1000)];
        let mut p = Patrol::default();
        assert!(matches!(p.next_leg(&route, at(1000, 1000)), Leg::Go(_)));
        assert!(matches!(p.next_leg(&route, at(1000, 1000)), Leg::Go(_)));
        // Lured 60 m off near point 1: it goes back to the nearer point.
        assert_eq!(p.next_leg(&route, at(1300, 1600)), Leg::Go(at(1300, 1000)));
        assert_eq!(p.next_leg(&route, at(1300, 1000)), Leg::Go(at(1600, 1000)));
    }

    #[test]
    fn far_away_walks_toward_the_first_point_in_40_m_steps() {
        let route = [(1000, 1000), (1300, 1000), (1600, 1000)];
        let mut p = Patrol::default();
        assert!(matches!(p.next_leg(&route, at(1000, 1000)), Leg::Go(_)));
        assert!(matches!(p.next_leg(&route, at(1000, 1000)), Leg::Go(_)));
        // 150 m from the route: no point within 100 m, step 40 m toward point 0.
        assert_eq!(p.next_leg(&route, at(1000, 2500)), Leg::Go(at(1000, 2100)));
    }

    #[test]
    fn leg_longer_than_100_m_is_dropped_and_retried() {
        let route = [(1000, 1000)];
        let mut p = Patrol::default();
        assert_eq!(p.next_leg(&route, at(1000, 2500)), Leg::Wait);
        assert_eq!(p.next, 0);
    }
}
