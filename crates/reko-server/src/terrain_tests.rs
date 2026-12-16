//! Terrain walkability against the original client's zone files (skipped when
//! the client is not installed).
use super::*;

fn game() -> Option<std::path::PathBuf> {
    let game = reko_common::game_dir();
    game.join("Zones/moradon.gtd").exists().then_some(game)
}

/// Spawn rows of the shipped world as (x, z) metres; `monsters` selects kind 0.
pub(crate) fn spawns(zone: u8, monsters: bool) -> Vec<(f32, f32)> {
    let template: serde_json::Value =
        serde_json::from_str(include_str!("../../../data/world-template.json")).unwrap();
    let table = &template["payload"]["tables"]["world_spawns"];
    let columns: Vec<&str> = table["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let at = |name: &str| columns.iter().position(|c| *c == name).unwrap();
    let (zone_at, x_at, z_at, kind_at) = (at("zone"), at("x0"), at("z0"), at("kind"));
    table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r[zone_at].as_u64() == Some(u64::from(zone))
                && (r[kind_at].as_i64() == Some(0)) == monsters
        })
        .map(|r| {
            (
                r[x_at].as_f64().unwrap() as f32 / 10.0,
                r[z_at].as_f64().unwrap() as f32 / 10.0,
            )
        })
        .collect()
}

const STARTS: [(u8, (f32, f32)); 3] = [
    // Moradon: where the trusted gate and bridge legs end.
    (21, (265.2, 302.3)),
    (1, (441.0, 1625.0)),
    (2, (1595.0, 412.0)),
];

#[test]
fn heights_match_captured_client_positions() {
    let Some(game) = game() else { return };
    let terrain = Terrain::load(&game, &[21]);
    let near = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 0.4);
    assert!(near(terrain.height(21, 344.9, 423.7), 13.4));
    assert!(near(terrain.height(21, 288.0, 380.0), 8.7));
}

#[test]
fn most_spawn_points_are_walkable_and_connected_to_the_town_start() {
    let Some(game) = game() else { return };
    let started = std::time::Instant::now();
    let terrain = Terrain::load(&game, &[1, 2, 21]);
    let took = started.elapsed();
    eprintln!("terrain load {took:?}");
    assert!(took.as_secs_f32() < 6.0, "startup cost {took:?}");
    for (zone, start) in STARTS {
        let points = spawns(zone, true);
        let walkable: Vec<_> = points
            .iter()
            .filter(|p| terrain.walkable(zone, p.0, p.1))
            .collect();
        assert!(
            walkable.len() * 100 >= points.len() * 95,
            "zone {zone}: {} of {} walkable",
            walkable.len(),
            points.len()
        );
        let linked = walkable
            .iter()
            .filter(|p| terrain.connected(zone, start, (p.0, p.1)))
            .count();
        eprintln!(
            "zone {zone}: {}/{} walkable, {linked} connected",
            walkable.len(),
            points.len()
        );
        // Monsters standing inside Moradon's walls are not part of the fields.
        let share = if zone == 21 { 90 } else { 98 };
        assert!(linked * 100 >= walkable.len() * share);
    }
}

#[test]
fn paths_stay_on_walkable_ground() {
    let Some(game) = game() else { return };
    let terrain = Terrain::load(&game, &[1]);
    let start = (441.0, 1625.0);
    let goal = terrain.nearest(1, 790.0, 1080.0, 30.0, 2000).unwrap();
    let Some(path) = terrain.path(1, start, goal, 200_000) else {
        panic!("no path between the Luferson gate and the Skeleton Knights");
    };
    assert!(path.len() >= 2);
    let mut at = start;
    for &next in &path {
        assert!(
            terrain.clear(1, at, next),
            "{at:?} -> {next:?} crosses a blocked cell"
        );
        at = next;
    }
    assert!((at.0 - goal.0).hypot(at.1 - goal.1) < 4.0);
}

#[test]
fn merchant_spots_stand_on_open_ground_outside_roofs_and_inside_the_market() {
    let Some(game) = game() else { return };
    let terrain = Terrain::load(&game, &[1, 2, 21]);
    let rules: serde_json::Value =
        serde_json::from_str(include_str!("../../../data/merchant-bots.json")).unwrap();
    // Moradon's market plaza is its own region (its stairs are not modelled),
    // so the spots are held to the plaza, not to the town start.
    let plaza = |zone: u8| match zone {
        21 => (330.0, 405.0),
        1 => (441.0, 1650.0),
        _ => (1620.0, 400.0),
    };
    let mut checked = 0;
    for (index, rule) in rules["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "spot")
        .enumerate()
    {
        let zone = rule["zone"].as_u64().unwrap() as u8;
        let (x, z) = (
            rule["x"].as_f64().unwrap() as f32 / 10.0,
            rule["z"].as_f64().unwrap() as f32 / 10.0,
        );
        // The spot and a 1.5 m ring around it: nothing blocked, no roof.
        for (dx, dz) in [(0.0, 0.0), (1.5, 0.0), (-1.5, 0.0), (0.0, 1.5), (0.0, -1.5)] {
            let (px, pz) = (x + dx, z + dz);
            assert!(
                terrain.walkable(zone, px, pz),
                "spot {index} ({x},{z}) is blocked"
            );
            assert!(
                !terrain.covered(zone, px, pz),
                "spot {index} ({x},{z}) is under a roof"
            );
            assert!(
                terrain.connected(zone, plaza(zone), (px, pz)),
                "spot {index} ({x},{z}) is cut off from the market"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 110);
}

/// Independent check data: the 0.5 m cells hit by a collision face at body
/// height above the ground (sampled every 0.35 m in 3D), as `(x, z)` indices.
pub(crate) fn body_hits(
    game: &std::path::Path,
    terrain: &Terrain,
    zone: u8,
) -> std::collections::HashSet<(i32, i32)> {
    let table = std::fs::read(game.join("Data/Zones.tbl")).unwrap();
    let table = Table::from_encrypted_bytes(&table).unwrap();
    let stem = zone_stem(&table, zone).unwrap().to_ascii_lowercase();
    let path = std::fs::read_dir(game.join("Zones"))
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().to_ascii_lowercase() == format!("{stem}.opd"))
        .unwrap()
        .path();
    let faces = parse_faces(&std::fs::read(path).unwrap()).unwrap();
    let map = &terrain.zones[&zone];
    let mut hits = std::collections::HashSet::new();
    for face in faces {
        let [a, b, c] = face;
        let (y_min, y_max) = (a[1].min(b[1]).min(c[1]), a[1].max(b[1]).max(c[1]));
        let range = map.ground_range(
            a[0].min(b[0]).min(c[0]),
            a[0].max(b[0]).max(c[0]),
            a[2].min(b[2]).min(c[2]),
            a[2].max(b[2]).max(c[2]),
        );
        if y_max < range.0 + 0.45 || y_min > range.1 + 2.1 {
            continue;
        }
        let len = |p: [f32; 3], q: [f32; 3]| {
            ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
        };
        let curtain = y_max - y_min > 60.0;
        let flat_len = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).hypot(p[2] - q[2]);
        let n1 = ((if curtain { flat_len(a, b) } else { len(a, b) }) / 0.35)
            .ceil()
            .max(1.0) as usize;
        let n2 = ((if curtain { flat_len(a, c) } else { len(a, c) }) / 0.35)
            .ceil()
            .max(1.0) as usize;
        for i in 0..=n1.min(4000) {
            for j in 0..=n2.min(4000) {
                let (s, t) = (i as f32 / n1 as f32, j as f32 / n2 as f32);
                if s + t > 1.0 {
                    break;
                }
                let r = 1.0 - s - t;
                let x = a[0] * r + b[0] * s + c[0] * t;
                let z = a[2] * r + b[2] * s + c[2] * t;
                let y = a[1] * r + b[1] * s + c[1] * t;
                let Some(ground) = terrain.height(zone, x, z) else {
                    continue;
                };
                if curtain || (y > ground + 0.45 && y < ground + 2.1) {
                    hits.insert(((x * 2.0).floor() as i32, (z * 2.0).floor() as i32));
                }
            }
        }
    }
    hits
}

#[test]
fn a_straight_walk_visits_every_cell_it_crosses() {
    // One blocked cell: a diagonal that clips only its corner is refused,
    // a line well clear of it passes.
    let terrain = Terrain::flat(1, 65, &[(101.0, 101.0, 1.0)]);
    assert!(terrain.clear(1, (90.0, 90.0), (90.0, 120.0)));
    assert!(!terrain.clear(1, (100.0, 90.0), (100.0, 110.0)));
    // Passes through the corner shared by four cells, one of them blocked.
    assert!(!terrain.clear(1, (98.0, 104.0), (104.0, 98.0)));
    // Both directions agree, also on slanted lines through the cell.
    assert!(!terrain.clear(1, (96.0, 99.0), (106.0, 103.0)));
    assert!(!terrain.clear(1, (106.0, 103.0), (96.0, 99.0)));
    assert!(terrain.clear(1, (96.0, 90.0), (106.0, 95.0)));
}
