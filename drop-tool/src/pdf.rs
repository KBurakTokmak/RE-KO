//! Minimal PDF writer: landscape A4 pages of text in the built-in Helvetica
//! fonts (nothing embedded), so exports stay small.

use std::fmt::Write as _;

pub const PAGE_W: f64 = 842.0;
pub const PAGE_H: f64 = 595.0;

/// Helvetica advance widths (1/1000 em) for characters 32..=126.
const WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278,
    278, // space..'/'
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // 0..'?'
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // @..O
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // P.._
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // `..o
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, // p..~
];

/// Printable ASCII only; anything else becomes `?`.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

/// Width of `text` in points (bold is measured a little wide on purpose).
pub fn text_width(text: &str, size: f64, bold: bool) -> f64 {
    let units: u32 = clean(text)
        .bytes()
        .map(|b| u32::from(WIDTHS[usize::from(b - 32)]))
        .sum();
    f64::from(units) * size / 1000.0 * if bold { 1.08 } else { 1.0 }
}

/// Word-wraps `text` into lines no wider than `width`; over-long words are cut.
pub fn wrap(text: &str, size: f64, width: f64, bold: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in clean(text).split(' ').filter(|w| !w.is_empty()) {
        let mut word = word.to_owned();
        loop {
            let candidate = if line.is_empty() {
                word.clone()
            } else {
                format!("{line} {word}")
            };
            if text_width(&candidate, size, bold) <= width {
                line = candidate;
                break;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                continue;
            }
            // A single word wider than the column: cut it.
            let mut cut = word.len();
            while cut > 1 && text_width(&word[..cut], size, bold) > width {
                cut -= 1;
            }
            lines.push(word[..cut].to_owned());
            word = word[cut..].to_owned();
            if word.is_empty() {
                break;
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in clean(text).chars() {
        if matches!(c, '(' | ')' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One page's content stream under construction.
#[derive(Default)]
pub struct Page {
    ops: String,
}

impl Page {
    /// Draws a line of text with its baseline at (x, y); y counts from the bottom.
    pub fn text(&mut self, x: f64, y: f64, size: f64, bold: bool, text: &str) {
        let _ = writeln!(
            self.ops,
            "BT /{} {size:.1} Tf {x:.1} {y:.1} Td ({}) Tj ET",
            if bold { "F2" } else { "F1" },
            escape(text)
        );
    }

    pub fn hline(&mut self, x1: f64, x2: f64, y: f64) {
        let _ = writeln!(self.ops, "0.7 G 0.4 w {x1:.1} {y:.1} m {x2:.1} {y:.1} l S");
    }
}

#[derive(Default)]
pub struct Document {
    pub pages: Vec<Page>,
}

impl Document {
    /// Serializes the document with a correct cross-reference table.
    pub fn finish(&self, title: &str) -> Vec<u8> {
        let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
        let mut offsets: Vec<usize> = Vec::new();
        let count = self.pages.len().max(1);
        let empty = Page::default();
        let pages: Vec<&Page> = if self.pages.is_empty() {
            vec![&empty]
        } else {
            self.pages.iter().collect()
        };
        // Objects: 1 catalog, 2 page tree, 3/4 fonts, 5 info, then page and content pairs.
        let kids: String = (0..count)
            .map(|i| format!("{} 0 R", 6 + 2 * i))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>").into_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_vec(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
                .to_vec(),
            format!("<< /Title ({}) /Producer (reko-drops) >>", escape(title)).into_bytes(),
        ];
        for (i, page) in pages.iter().enumerate() {
            objects.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W} {PAGE_H}] \
                     /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>",
                    7 + 2 * i
                )
                .into_bytes(),
            );
            let mut stream = format!("<< /Length {} >>\nstream\n", page.ops.len()).into_bytes();
            stream.extend_from_slice(page.ops.as_bytes());
            stream.extend_from_slice(b"endstream");
            objects.push(stream);
        }
        for (i, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_within_width() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        let lines = wrap(text, 8.0, 80.0, false);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|l| text_width(l, 8.0, false) <= 80.0));
        assert_eq!(lines.join(" "), text);
        let cut = wrap("Wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww", 8.0, 40.0, false);
        assert!(cut.len() > 1 && cut.iter().all(|l| text_width(l, 8.0, false) <= 40.0));
    }

    #[test]
    fn escapes_and_cleans() {
        assert_eq!(escape("a(b)\\c\u{e9}"), "a\\(b\\)\\\\c?");
    }
}
