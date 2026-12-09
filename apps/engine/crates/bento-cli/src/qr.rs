//! Terminal QR rendering from the API's matrix (`{"size": N, "rows": ["1010…"]}`) with Unicode half blocks.
//!
//! Two module rows share one text row. With ANSI colors the code is drawn black on white on any terminal
//! theme; without colors (pipes, `NO_COLOR`) light modules are blocks, which scans on the usual dark
//! terminal background (same convention as `qrencode -t UTF8`).

use serde_json::Value;

pub const QUIET_ZONE: usize = 2;
const UPPER: char = '▀';
const LOWER: char = '▄';
const FULL: char = '█';
const ANSI_RESET: &str = "\x1b[0m";

pub fn matrix_rows(qr: Option<&Value>) -> Vec<String> {
    let Some(Value::Object(qr)) = qr else {
        return Vec::new();
    };
    let Some(Value::Array(rows)) = qr.get("rows") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match row {
            Value::String(text) => out.push(text.clone()),
            _ => return Vec::new(),
        }
    }
    out
}

fn padded(rows: &[String], quiet: usize) -> Vec<Vec<bool>> {
    let inner = rows.iter().map(|row| row.chars().count()).max().unwrap_or(0);
    let width = inner + 2 * quiet;
    let blank = vec![false; width];
    let mut grid: Vec<Vec<bool>> = (0..quiet).map(|_| blank.clone()).collect();
    for row in rows {
        let mut line = vec![false; quiet];
        let mut cells: Vec<bool> = row.chars().map(|c| c == '1').collect();
        cells.resize(inner, false);
        line.extend(cells);
        line.extend(vec![false; quiet]);
        grid.push(line);
    }
    grid.extend((0..quiet).map(|_| blank.clone()));
    if grid.len() % 2 == 1 {
        grid.push(blank);
    }
    grid
}

pub fn render_qr(qr: Option<&Value>, ansi: bool) -> String {
    render_qr_with(qr, ansi, QUIET_ZONE)
}

pub fn render_qr_with(qr: Option<&Value>, ansi: bool, quiet: usize) -> String {
    let rows = matrix_rows(qr);
    if rows.is_empty() {
        return String::new();
    }
    let grid = padded(&rows, quiet);
    let mut lines = Vec::new();
    for pair in grid.chunks(2) {
        let (top_row, bottom_row) = (&pair[0], &pair[1]);
        if ansi {
            lines.push(ansi_line(top_row, bottom_row));
        } else {
            lines.push(
                top_row
                    .iter()
                    .zip(bottom_row)
                    .map(|(top, bottom)| plain_char(!top, !bottom))
                    .collect(),
            );
        }
    }
    lines.join("\n")
}

/// `top`/`bottom` are true where a block is drawn.
fn plain_char(top: bool, bottom: bool) -> char {
    match (top, bottom) {
        (true, true) => FULL,
        (true, false) => UPPER,
        (false, true) => LOWER,
        (false, false) => ' ',
    }
}

fn ansi_line(top_row: &[bool], bottom_row: &[bool]) -> String {
    // Upper half block: foreground paints the top module, background the bottom one.
    let mut line = String::new();
    for (top, bottom) in top_row.iter().zip(bottom_row) {
        let foreground = if *top { "30" } else { "97" };
        let background = if *bottom { "40" } else { "107" };
        line.push_str(&format!("\x1b[{foreground};{background}m{UPPER}"));
    }
    line.push_str(ANSI_RESET);
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rendering_uses_half_blocks_with_quiet_zone() {
        let qr = json!({"size": 2, "rows": ["10", "01"]});
        let plain = render_qr_with(Some(&qr), false, 1);
        assert_eq!(plain.lines().collect::<Vec<_>>(), vec!["█▀██", "██▄█"]);
        let colored = render_qr_with(Some(&qr), true, 0);
        assert!(colored.contains("\x1b[30;107m▀"));
        assert!(colored.ends_with("\x1b[0m"));
        assert_eq!(render_qr(None, false), "");
        assert_eq!(render_qr(Some(&json!({"rows": "bad"})), false), "");
    }

    #[test]
    fn square_matrix_renders_square() {
        let size = 21;
        let rows: Vec<String> = (0..size)
            .map(|i| if i % 2 == 0 { "1".repeat(size) } else { "0".repeat(size) })
            .collect();
        let qr = json!({"size": size, "rows": rows});
        let rendered = render_qr(Some(&qr), false);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), (size + 4 + 1) / 2);
        assert!(lines.iter().all(|line| line.chars().count() == size + 4));
    }
}
