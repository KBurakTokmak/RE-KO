//! The price list: what bots ask for every item at every plus level.

use crate::app::class_family_of;
use reko_server::admin_api::{PriceRow, search_key};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::BTreeMap};

const PAGE: usize = 100;
/// The first grade of reverse items: listed only when asked for.
const REVERSE: i32 = 11;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    /// Part of the name, or an item id.
    name: String,
    kind: Option<i32>,
    grades: Vec<i32>,
    class_family: Option<i32>,
    level_min: Option<i32>,
    level_max: Option<i32>,
    /// Also items bots never list.
    all: bool,
    /// `name`, `level`, `kind` or a plus level.
    sort: String,
    desc: bool,
    page: usize,
}

/// The highest price at a plus level (`None`: no such level or not listed).
fn price(row: &PriceRow, plus: u32) -> Option<u32> {
    let cell = row.cells.iter().find(|c| c.plus == plus)?;
    Some(cell.market?[1])
}

pub fn search(rows: &[PriceRow], f: &Filters) -> Value {
    let key = search_key(&f.name);
    let id: Option<u32> = f.name.trim().parse().ok();
    let mut kinds: BTreeMap<&str, i32> = BTreeMap::new();
    for row in rows {
        kinds.entry(row.kind_label).or_insert(row.kind);
    }
    let label = f
        .kind
        .and_then(|k| kinds.iter().find(|(_, kind)| **kind == k).map(|(l, _)| *l));
    let mut hits: Vec<&PriceRow> = rows
        .iter()
        .filter(|r| {
            (f.all || r.cells.iter().any(|c| c.market.is_some()))
                && (search_key(&r.name).contains(&key)
                    || id.is_some_and(|id| r.cells.iter().any(|c| c.id == id)))
                && (f.kind.is_none() || label == Some(r.kind_label))
                && (f.grades.contains(&r.grade) || f.grades.is_empty() && r.grade < REVERSE)
                && f.class_family
                    .is_none_or(|c| r.class == 0 || class_family_of(r.class) == Some(c))
                && f.level_min.is_none_or(|l| r.level >= l)
                && f.level_max.is_none_or(|l| r.level <= l)
        })
        .collect();
    hits.sort_by(|a, b| a.name.cmp(&b.name).then(a.level.cmp(&b.level)));
    match f.sort.as_str() {
        "level" => hits.sort_by_key(|r| if f.desc { -r.level } else { r.level }),
        "kind" if f.desc => hits.sort_by_key(|r| Reverse(r.kind_label)),
        "kind" => hits.sort_by_key(|r| r.kind_label),
        sort => {
            if let Ok(plus) = sort.parse() {
                // (Items without a price at that level always come last.)
                hits.sort_by_key(|r| {
                    let price = price(r, plus).map(i64::from);
                    (price.is_none(), price.map(|p| if f.desc { -p } else { p }))
                });
            } else if f.desc {
                hits.reverse();
            }
        }
    }
    let pages = hits.len().div_ceil(PAGE).max(1);
    let page = f.page.clamp(1, pages);
    let shown: Vec<&PriceRow> = hits
        .iter()
        .copied()
        .skip((page - 1) * PAGE)
        .take(PAGE)
        .collect();
    json!({
        "total": hits.len(), "page": page, "pages": pages,
        "kinds": kinds.iter().map(|(label, code)| json!({"code": code, "label": label})).collect::<Vec<_>>(),
        "plus_max": shown.iter().flat_map(|r| &r.cells).map(|c| c.plus).max(),
        "rows": shown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reko_server::admin_api::{PriceCell, price_list};

    fn row(
        name: &str,
        kind: &'static str,
        grade: i32,
        cells: &[(u32, u32, Option<u32>)],
    ) -> PriceRow {
        PriceRow {
            name: name.into(),
            kind: 11,
            kind_label: kind,
            grade,
            class: 2,
            level: 40,
            versions: 1,
            cells: cells
                .iter()
                .map(|&(id, plus, price)| PriceCell {
                    id,
                    plus,
                    market: price.map(|p| [p, p + 10]),
                    npc: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn prices_are_filtered_and_sorted_by_a_plus_level() {
        let rows = [
            row(
                "Cheap Dagger",
                "Dagger",
                5,
                &[(1, 1, Some(10)), (8, 8, Some(100))],
            ),
            row(
                "Dear Dagger",
                "Dagger",
                4,
                &[(21, 1, Some(50)), (28, 8, Some(900))],
            ),
            row("Short Bow", "Bow", 5, &[(31, 1, Some(20))]),
            row("Quest Dagger", "Dagger", 0, &[(41, 0, None)]),
            row("Zeal Dagger", "Dagger", 11, &[(51, 1, Some(70))]),
        ];
        let names = |f: Filters| -> Vec<String> {
            search(&rows, &f)["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["name"].as_str().unwrap().to_string())
                .collect()
        };
        let by = |sort: &str, desc| Filters {
            sort: sort.into(),
            desc,
            ..Default::default()
        };
        assert_eq!(
            names(by("8", true)),
            ["Dear Dagger", "Cheap Dagger", "Short Bow"]
        );
        assert_eq!(
            names(by("8", false)),
            ["Cheap Dagger", "Dear Dagger", "Short Bow"]
        );
        assert_eq!(names(by("name", true))[0], "Short Bow");
        let grade = Filters {
            grades: vec![4, 12],
            ..Default::default()
        };
        assert_eq!(names(grade), ["Dear Dagger"]);
        let reverse = Filters {
            grades: vec![11],
            ..Default::default()
        };
        assert_eq!(names(reverse), ["Zeal Dagger"]);
        let id = Filters {
            name: "31".into(),
            ..Default::default()
        };
        assert_eq!(names(id), ["Short Bow"]);
        let all = Filters {
            all: true,
            name: "quest".into(),
            ..Default::default()
        };
        assert_eq!(names(all), ["Quest Dagger"]);
    }

    #[test]
    fn every_plus_level_of_a_unique_is_dearer_and_no_rules_mean_no_list() {
        let Ok(catalog) = reko_server::admin_api::ItemCatalog::load(&reko_common::game_dir())
        else {
            return;
        };
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT);",
        )
        .unwrap();
        assert!(price_list(&db, &catalog).unwrap().is_empty());
        let rules: Value =
            serde_json::from_str(include_str!("../../data/merchant-bots.json")).unwrap();
        for (index, rule) in rules["rules"].as_array().unwrap().iter().enumerate() {
            db.execute(
                "INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?1,?2)",
                rusqlite::params![index, rule.to_string()],
            )
            .unwrap();
        }
        let rows = price_list(&db, &catalog).unwrap();
        let bow = rows
            .iter()
            .find(|r| r.cells.iter().any(|c| c.id == 169_101_104))
            .unwrap();
        assert_eq!((bow.name.as_str(), bow.grade), ("Enion Bow", 4));
        let plus: Vec<u32> = bow.cells.iter().map(|c| c.plus).collect();
        assert_eq!(plus, (0..=10).collect::<Vec<_>>());
        for pair in bow.cells.windows(2) {
            assert!(pair[0].market.unwrap()[1] < pair[1].market.unwrap()[0]);
        }
        let of = |row: &PriceRow, plus: u32| {
            let cell = row.cells.iter().find(|c| c.plus == plus).unwrap();
            cell.market.map(|m| m[0])
        };
        // Reverse +1, +5 and +11 cost about what +7, +8 and +9 do.
        let reverse = |name: &str, grade: i32| {
            rows.iter()
                .find(|r| r.name == name && r.grade == grade)
                .unwrap()
        };
        let breaker = rows
            .iter()
            .find(|r| r.name == "Hell Breaker" && r.grade == 4)
            .unwrap();
        for grade in [11, 12] {
            let row = match grade {
                11 => reverse("Light Hell Breaker", 11),
                _ => reverse("Hell Breaker", 12),
            };
            for (plus, level) in [(7, 1), (8, 5), (9, 11)] {
                let (a, b) = (of(breaker, plus).unwrap(), of(row, level).unwrap());
                assert!(b.abs_diff(a) < a / 8, "+{plus}: {a} {b}");
            }
            assert!(of(row, 3) > of(row, 1) && of(row, 3) < of(row, 5));
        }
        // Three accessories make the next one, up to +5.
        let earring = rows
            .iter()
            .find(|r| r.cells.iter().any(|c| c.id == 310_110_101))
            .unwrap();
        for plus in 1..=3 {
            assert_eq!(
                of(earring, plus).unwrap(),
                3 * of(earring, plus - 1).unwrap()
            );
        }
        assert!(of(earring, 5) > of(earring, 4));
        assert_eq!(of(earring, 6), None);
    }
}
