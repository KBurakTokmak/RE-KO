//! CSV and PDF exports of monster drops and item drop lists.

use crate::{
    data::percent,
    pdf::{self, Document, Page},
};

/// One monster with its drops (already sorted by chance, highest first).
pub struct Row {
    pub name: String,
    pub prototype: u16,
    pub level: Option<u8>,
    pub spawned: bool,
    pub zones: String,
    pub coins: String,
    /// Item label and chance (0..=1).
    pub drops: Vec<(String, f64)>,
}

/// Quotes a CSV field when needed.
pub fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

fn csv_line(fields: &[String]) -> String {
    let mut line = fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",");
    line.push_str("\r\n");
    line
}

/// Chance as a plain percent number for spreadsheets ("2.00").
fn plain_percent(p: f64) -> String {
    percent(p).trim_end_matches('%').to_owned()
}

/// One row per monster: details, then "Item n, Chance n (%)" column pairs.
pub fn monsters_csv(rows: &[Row]) -> String {
    let widest = rows.iter().map(|r| r.drops.len()).max().unwrap_or(0);
    let mut header: Vec<String> = ["Monster", "Prototype", "Level", "Spawned", "Zones", "Coins"]
        .map(String::from)
        .to_vec();
    for i in 1..=widest {
        header.push(format!("Item {i}"));
        header.push(format!("Chance {i} (%)"));
    }
    // A byte order mark lets spreadsheets read UTF-8 names.
    let mut out = String::from("\u{feff}");
    out.push_str(&csv_line(&header));
    for r in rows {
        let mut fields = vec![
            r.name.clone(),
            r.prototype.to_string(),
            r.level.map(|l| l.to_string()).unwrap_or_default(),
            if r.spawned { "yes" } else { "no" }.to_owned(),
            r.zones.clone(),
            r.coins.clone(),
        ];
        for (item, chance) in &r.drops {
            fields.push(item.clone());
            fields.push(plain_percent(*chance));
        }
        out.push_str(&csv_line(&fields));
    }
    out
}

/// Generic table as CSV (the item view).
pub fn table_csv(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = String::from("\u{feff}");
    out.push_str(&csv_line(
        &header.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>(),
    ));
    for row in rows {
        out.push_str(&csv_line(row));
    }
    out
}

const MARGIN: f64 = 28.0;
const SIZE: f64 = 6.5;
const LEAD: f64 = 8.0;
const LEFT_W: f64 = 150.0;
const BODY_TOP: f64 = pdf::PAGE_H - 40.0;
const BODY_BOTTOM: f64 = 30.0;

/// Landscape PDF: a block per monster with the drops wrapped on the right.
pub fn monsters_pdf(rows: &[Row], subtitle: &str) -> Vec<u8> {
    let right_x = MARGIN + LEFT_W + 8.0;
    let right_w = pdf::PAGE_W - MARGIN - right_x;
    let mut doc = Document::default();
    let mut page = Page::default();
    let mut y = BODY_TOP;
    let mut first = true;
    for r in rows {
        let mut left: Vec<(String, bool)> = vec![(r.name.clone(), true)];
        let level = r.level.map_or(String::new(), |l| format!("  Lv {l}"));
        left.push((format!("#{}{level}", r.prototype), false));
        for line in pdf::wrap(&format!("Zones: {}", r.zones), SIZE, LEFT_W, false) {
            left.push((line, false));
        }
        if !r.coins.is_empty() {
            left.push((format!("Coins: {}", r.coins), false));
        }
        let drops_text = if r.drops.is_empty() {
            "(no drops)".to_owned()
        } else {
            r.drops
                .iter()
                .map(|(item, chance)| format!("{item} {}", percent(*chance)))
                .collect::<Vec<_>>()
                .join(";  ")
        };
        let right = pdf::wrap(&drops_text, SIZE, right_w, false);
        let lines = left.len().max(right.len());
        let height = lines as f64 * LEAD + 5.0;
        if first {
            first = false;
        } else if y - height < BODY_BOTTOM {
            doc.pages.push(std::mem::take(&mut page));
            y = BODY_TOP;
        }
        for (i, (text, bold)) in left.iter().enumerate() {
            page.text(
                MARGIN,
                y - LEAD * (i as f64 + 1.0) + 2.0,
                SIZE + 0.5,
                *bold,
                text,
            );
        }
        for (i, text) in right.iter().enumerate() {
            page.text(
                right_x,
                y - LEAD * (i as f64 + 1.0) + 2.0,
                SIZE,
                false,
                text,
            );
        }
        y -= height;
        page.hline(MARGIN, pdf::PAGE_W - MARGIN, y + 2.0);
    }
    doc.pages.push(page);
    let total = doc.pages.len();
    for (i, p) in doc.pages.iter_mut().enumerate() {
        p.text(
            MARGIN,
            pdf::PAGE_H - 24.0,
            10.0,
            true,
            "RE-KO monster drops",
        );
        p.text(MARGIN + 130.0, pdf::PAGE_H - 24.0, 7.0, false, subtitle);
        p.text(
            pdf::PAGE_W - MARGIN - 50.0,
            14.0,
            7.0,
            false,
            &format!("Page {} of {total}", i + 1),
        );
    }
    doc.finish("RE-KO monster drops")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Row> {
        vec![
            Row {
                name: "Kecoon".into(),
                prototype: 150,
                level: Some(6),
                spawned: true,
                zones: "Moradon x3".into(),
                coins: "51-73".into(),
                drops: vec![
                    ("Kekuri Ring".into(), 0.02),
                    ("Wolf, \"Pelt\"".into(), 0.005),
                ],
            },
            Row {
                name: "Bulcan".into(),
                prototype: 151,
                level: None,
                spawned: false,
                zones: String::new(),
                coins: String::new(),
                drops: vec![],
            },
        ]
    }

    #[test]
    fn csv_has_pairs_quotes_and_pads() {
        let csv = monsters_csv(&rows());
        let lines: Vec<&str> = csv.trim_start_matches('\u{feff}').split("\r\n").collect();
        assert_eq!(
            lines[0],
            "Monster,Prototype,Level,Spawned,Zones,Coins,Item 1,Chance 1 (%),Item 2,Chance 2 (%)"
        );
        assert_eq!(
            lines[1],
            "Kecoon,150,6,yes,Moradon x3,51-73,Kekuri Ring,2.00,\"Wolf, \"\"Pelt\"\"\",0.50"
        );
        assert_eq!(lines[2], "Bulcan,151,,no,,");
    }

    #[test]
    fn pdf_is_valid_and_small() {
        let many: Vec<Row> = (0..800)
            .map(|i| Row {
                name: format!("Monster {i}"),
                prototype: i,
                level: Some(10),
                spawned: true,
                zones: "Moradon x3, Ardream x2".into(),
                coins: "10-14".into(),
                drops: (0..8)
                    .map(|d| (format!("Some Item Name {d} (+1)"), 0.01))
                    .collect(),
            })
            .collect();
        let bytes = monsters_pdf(&many, "all monsters");
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        assert!(bytes.len() < 1_500_000, "{} bytes", bytes.len());
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let at = text.rfind("startxref\n").unwrap() + "startxref\n".len();
        let xref: usize = text[at..].lines().next().unwrap().parse().unwrap();
        assert!(text[xref..].starts_with("xref\n0 "));
        let table: Vec<&str> = text[xref..]
            .lines()
            .skip(2)
            .take_while(|l| l.len() == 19 || l.len() == 20)
            .collect();
        assert!(table.len() > 5);
        for (n, entry) in table.iter().enumerate().skip(1) {
            let offset: usize = entry[..10].parse().unwrap();
            assert!(text[offset..].starts_with(&format!("{n} 0 obj")));
        }
        assert!(text.contains("/Count"));
        assert!(text.contains("/Root 1 0 R"));
        // Empty export is still a valid document.
        assert!(monsters_pdf(&[], "none").starts_with(b"%PDF"));
    }
}
