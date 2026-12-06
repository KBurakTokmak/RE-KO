//! Tests against the repository's own save and the client item tables; they
//! skip quietly when either is missing.

use crate::app::App;
use reko_server::drop_api::LootGenerator;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn app() -> Option<App> {
    let db = repo().join("reko.db");
    let game = reko_common::game_dir();
    if !db.is_file() || !game.join("Data").is_dir() {
        eprintln!("skipped: no reko.db or client folder");
        return None;
    }
    let app = App::new(&repo(), &game).unwrap();
    app.open(&db).unwrap();
    Some(app)
}

fn get(app: &App, path: &str, query: &str) -> Value {
    let reply = app.handle("GET", path, query);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    serde_json::from_slice(&reply.body).unwrap()
}

#[test]
fn kecoon_drops_kekuri_ring() {
    let Some(app) = app() else { return };
    let v = get(&app, "/api/monster", "id=150");
    assert_eq!(v["monster"]["name"], "Kecoon");
    let drops = v["drops"].as_array().unwrap();
    let ring = drops
        .iter()
        .find(|d| d["item"] == 330310014)
        .expect("Kekuri Ring");
    // Live data: migration 031 set ordinary Kecoons to 1 in 1000.
    let chance: u32 = rusqlite::Connection::open_with_flags(
        repo().join("reko.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT chance FROM world_drop_rules WHERE drop_id=150 AND item=330310014",
        [],
        |r| r.get(0),
    )
    .unwrap();
    assert_eq!(chance, 10);
    assert_eq!(ring["pct"], "0.10%");
    assert_eq!(ring["one_in"], "1 in 1000");
    let chances: Vec<f64> = drops
        .iter()
        .map(|d| d["chance"].as_f64().unwrap())
        .collect();
    assert!(
        chances.windows(2).all(|w| w[0] >= w[1]),
        "sorted high to low"
    );
}

#[test]
fn item_view_lists_monsters_and_filters() {
    let Some(app) = app() else { return };
    let found = get(&app, "/api/items", "q=kekuri+ring");
    let family = found[0]["family"].as_str().unwrap().to_owned();
    assert!(family.to_lowercase().contains("kekuri"));
    let rows = get(
        &app,
        "/api/item_drops",
        &format!("family={}&spawned=0", family.replace(' ', "+")),
    );
    let rows = rows.as_array().unwrap();
    assert!(rows.iter().any(|r| r["monster"]["name"] == "Kecoon"));
    let chances: Vec<f64> = rows.iter().map(|r| r["chance"].as_f64().unwrap()).collect();
    assert!(chances.windows(2).all(|w| w[0] >= w[1]));
    // Name filter for monsters.
    let only = get(
        &app,
        "/api/item_drops",
        &format!("family={}&spawned=0&q=kecoon", family.replace(' ', "+")),
    );
    assert!(only.as_array().unwrap().iter().all(|r| {
        r["monster"]["name"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("kecoon")
    }));
}

#[test]
fn monster_search_ignores_case_and_punctuation() {
    let Some(app) = app() else { return };
    let a = get(&app, "/api/monsters", "q=KECOON");
    let b = get(&app, "/api/monsters", "q=ke-coon");
    assert!(!a.as_array().unwrap().is_empty());
    assert_eq!(a, b);
    assert!(a.as_array().unwrap().iter().all(|m| {
        m["name"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("kecoon")
    }));
}

#[test]
fn filtered_and_full_exports() {
    let Some(app) = app() else { return };
    let csv = app.handle("GET", "/api/export/monsters.csv", "q=kecoon");
    let text = String::from_utf8(csv.body).unwrap();
    let lines: Vec<&str> = text.trim_end().split("\r\n").collect();
    assert!(lines.len() >= 2);
    assert!(
        lines[1..]
            .iter()
            .all(|l| l.to_lowercase().starts_with("kecoon") || l.to_lowercase().contains("kecoon"))
    );
    assert!(text.contains("Kekuri Ring,0.10"));
    let all = app.handle("GET", "/api/export/monsters.csv", "all=1");
    let all_text = String::from_utf8(all.body).unwrap();
    assert!(all_text.lines().count() > lines.len());
    let pdf = app.handle("GET", "/api/export/monsters.pdf", "all=1");
    assert!(pdf.body.starts_with(b"%PDF-1.4"));
    assert!(pdf.body.ends_with(b"%%EOF\n"));
    eprintln!("all-monster PDF: {} bytes", pdf.body.len());
    assert!(pdf.body.len() < 3_000_000);
    let item = app.handle("GET", "/api/export/item.csv", "ids=330310014&spawned=0");
    let item_text = String::from_utf8(item.body).unwrap();
    assert!(item_text.contains("Kecoon"));
}

/// The exact generator distribution on the save's real tables: sane sums and
/// the same chance for items that both nations can receive.
#[test]
fn generator_distribution_on_real_tables() {
    let db = repo().join("reko.db");
    if !db.is_file() {
        return;
    }
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let generator = LootGenerator::load(&conn).unwrap();
    for (group, level) in [(1u32, 30u8), (3, 60), (5, 80)] {
        let karus: std::collections::HashMap<u32, f64> = generator
            .distribution(group, level, 1)
            .into_iter()
            .collect();
        let morad: std::collections::HashMap<u32, f64> = generator
            .distribution(group, level, 2)
            .into_iter()
            .collect();
        assert!(karus.values().sum::<f64>() <= 1.0 + 1e-9);
        assert!(morad.values().sum::<f64>() <= 1.0 + 1e-9);
        for (id, p) in &karus {
            if let Some(q) = morad.get(id) {
                assert!((p - q).abs() < 1e-12, "item {id} differs between nations");
            }
        }
        let mut seed = 99u64;
        for _ in 0..2000 {
            let id = generator.generate(group, level, 1, &mut seed);
            assert!(id == 0 || karus.contains_key(&id), "unlisted item {id}");
        }
    }
}
