use super::*;
use crate::world_entry::allocate_id;

const NAMES: &str = include_str!("../../../data/hunt-bots.json");

fn styles() -> NameStyles {
    let value: serde_json::Value = serde_json::from_str(NAMES).unwrap();
    let rule = value["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "names")
        .unwrap()
        .clone();
    serde_json::from_value(rule).unwrap()
}

fn generate(seed: u64, count: usize) -> Vec<String> {
    let parts = styles();
    let mut rng = Rng::new(seed);
    let mut taken = HashSet::new();
    (0..count)
        .map(|_| {
            let name = nickname(&mut rng, &parts, &taken).expect("a free name");
            taken.insert(name.to_ascii_lowercase());
            name
        })
        .collect()
}

#[test]
fn id_ranges_fit_below_the_monster_ids_and_do_not_overlap() {
    assert_eq!((FIRST_ID, MAX_BOTS), (5940, 4060));
    assert_eq!(MERCHANT_FIRST, 5940);
    assert_eq!(HUNTER_FIRST, 6050);
    assert_eq!(NATURAL_FIRST, 6300);
    // Three consecutive ranges: merchants, seeded hunters, natural bots.
    assert_eq!(
        MERCHANT_FIRST as usize + MERCHANT_MAX,
        HUNTER_FIRST as usize
    );
    assert_eq!(HUNTER_FIRST as usize + HUNTER_MAX, NATURAL_FIRST as usize);
    assert_eq!(NATURAL_MAX, 3_700);
    assert_eq!(NATURAL_WANTED_MAX, 3_000);
    assert_eq!(NATURAL_FIRST as usize + NATURAL_MAX, 10_000);
    assert!(is_bot_id(5940) && is_bot_id(9999));
    assert!(!is_bot_id(5939) && !is_bot_id(10_000));
}

#[test]
fn the_count_table_gains_the_natural_kind_without_losing_rows() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    // A table made before the natural bots existed.
    db.execute_batch(
        "CREATE TABLE bot_counts (kind TEXT PRIMARY KEY CHECK(kind IN ('merchant','hunter')),
         count INTEGER NOT NULL CHECK(count >= 0));
         INSERT INTO bot_counts VALUES ('merchant',7),('hunter',40);",
    )
    .unwrap();
    assert!(save_count(&db, Kind::Natural, 1).is_err());
    for _ in 0..2 {
        initialize(&db).unwrap();
    }
    assert_eq!(load_count(&db, Kind::Merchant).unwrap(), 7);
    assert_eq!(load_count(&db, Kind::Hunter).unwrap(), 40);
    assert_eq!(load_count(&db, Kind::Natural).unwrap(), 0);
    save_count(&db, Kind::Natural, 25).unwrap();
    assert_eq!(load_count(&db, Kind::Natural).unwrap(), 25);
    assert_eq!(load_count(&db, Kind::Hunter).unwrap(), 40);
    // A fresh save has the wide table at once and every count is 0.
    let fresh = rusqlite::Connection::open_in_memory().unwrap();
    initialize(&fresh).unwrap();
    for kind in [Kind::Merchant, Kind::Hunter, Kind::Natural] {
        assert_eq!(load_count(&fresh, kind).unwrap(), 0);
    }
}

#[test]
fn players_never_get_a_bot_id() {
    use std::sync::atomic::AtomicU32;
    let counter = AtomicU32::new(u32::from(FIRST_ID) - 2);
    assert_eq!(allocate_id(&counter), Some(FIRST_ID - 2));
    assert_eq!(allocate_id(&counter), Some(FIRST_ID - 1));
    for _ in 0..3 {
        assert_eq!(
            allocate_id(&counter),
            None,
            "ids from FIRST_ID up stay refused"
        );
    }
    let wrapped = AtomicU32::new(u32::from(u16::MAX) + 1);
    assert_eq!(allocate_id(&wrapped), None);
}

#[test]
fn nicknames_are_unique_ascii_valid_and_deterministic() {
    let names = generate(7, 10_000);
    let unique: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(unique.len(), names.len());
    for name in &names {
        assert!(name.is_ascii() && (4..=20).contains(&name.len()), "{name}");
        assert!(
            crate::characters::valid_name_chars(name.as_bytes()),
            "{name}"
        );
        assert!(name.as_bytes()[0].is_ascii_alphabetic(), "{name}");
    }
    assert_eq!(generate(7, 200), names[..200]);
    assert_ne!(generate(8, 200), names[..200]);
}

#[test]
fn nicknames_mix_turkish_flavour_and_several_shapes() {
    let parts = styles();
    let names = generate(11, 2_000);
    let turkish = names
        .iter()
        .filter(|n| parts.turkish.iter().any(|w| n.contains(w.as_str())))
        .count();
    assert!(
        (300..1000).contains(&turkish),
        "{turkish} names with a Turkish word"
    );
    let international = names
        .iter()
        .filter(|name| {
            parts.english.iter().chain(&parts.handles).any(|word| {
                name.to_ascii_lowercase()
                    .contains(&word.to_ascii_lowercase())
            })
        })
        .count();
    assert!(
        international > 1000,
        "{international} international-style names"
    );
    assert!(names.iter().any(|n| n.starts_with("Kral")));
    assert!(names.iter().any(|n| n.starts_with('x') && n.ends_with('x')));
    assert!(names.iter().any(|n| n.contains('_')));
    assert!(names.iter().any(|n| n.ends_with("1905")));
    assert!(
        names
            .iter()
            .any(|n| n.chars().any(|c| c.is_ascii_digit()) && n.len() > 8)
    );
}

#[test]
fn nicknames_avoid_taken_and_reserved_names() {
    let parts = NameStyles {
        turkish: vec![],
        english: vec![],
        first: vec!["Qxqa".into(), "Qxqb".into()],
        tags: vec![],
        suffixes: vec!["Zed".into()],
        numbers: vec!["7".into()],
        handles: vec![],
    };
    reserve("QxqaZed");
    let taken: HashSet<String> = ["qxqb7".to_string()].into();
    let mut rng = Rng::new(3);
    for _ in 0..50 {
        let name = nickname(&mut rng, &parts, &taken).unwrap();
        let lower = name.to_ascii_lowercase();
        assert!(lower != "qxqazed" && lower != "qxqb7", "{name}");
    }
}

#[test]
fn nothing_to_pick_from_gives_no_name() {
    assert!(nickname(&mut Rng::new(1), &NameStyles::default(), &HashSet::new()).is_none());
}

#[test]
fn a_name_a_character_took_while_running_is_never_picked() {
    let parts = NameStyles {
        turkish: vec![],
        english: vec![],
        first: vec!["Qxqc".into(), "Qxqd".into()],
        tags: vec![],
        suffixes: vec!["Zed".into()],
        numbers: vec!["9".into()],
        handles: vec![],
    };
    // Created and renamed characters record their name the same way.
    note_character_name("QXQCZED");
    let taken: HashSet<String> = ["qxqd9".to_string()].into();
    let mut rng = Rng::new(5);
    for _ in 0..50 {
        let lower = nickname(&mut rng, &parts, &taken)
            .map(|n| n.to_ascii_lowercase())
            .unwrap_or_default();
        assert!(lower != "qxqczed" && lower != "qxqd9", "{lower}");
    }
}

#[test]
fn releasing_a_retired_name_frees_it_unless_a_character_uses_it() {
    reserve("Qxqrel1");
    assert!(name_reserved("qxqrel1"));
    release("QXQREL1");
    assert!(!name_reserved("Qxqrel1"));
    reserve("Qxqrel2");
    note_character_name("Qxqrel2");
    release("Qxqrel2");
    assert!(name_reserved("Qxqrel2"), "a character's name stays blocked");
}

#[test]
fn nicknames_do_not_run_out_for_a_table_of_fifty_thousand_characters() {
    let names = generate(21, 60_000);
    let unique: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(unique.len(), 60_000);
    assert!(
        names
            .iter()
            .all(|n| (4..=20).contains(&n.len()) && n.is_ascii())
    );
}
