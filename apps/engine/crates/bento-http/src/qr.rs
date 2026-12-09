//! QR codes for pairing links (the `qrcode` crate).

use qrcode::bits::Bits;
use qrcode::canvas::{Canvas, MaskPattern};
use qrcode::{Color, EcLevel, Version, ec};
use serde::{Deserialize, Serialize};

/// Share of the symbol's side the centre logo may cover. With error correction H (~30% of codewords recoverable)
/// this square is ~2-3% of the area. Measured with zxing-cpp and OpenCV on Telegram login and join links (blur,
/// scaling, rotation, perspective, low contrast): 0.18 decodes like a plain code; 0.22 already fails some long
/// links, because the mark's dark box reads as wrong modules.
pub const LOGO_SIDE_RATIO: f64 = 0.18;

pub const RECOVERY_QR_PREFIX: &str = "bento-recovery:";

/// QR modules as rows of "0"/"1" so the renderer can draw it without HTML injection.
///
/// `logo_modules` is the side, in modules, of the centred square the renderer clears to draw the Bento mark; 0
/// means a plain code with no logo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrMatrix {
    pub size: i64,
    pub rows: Vec<String>,
    #[serde(default)]
    pub logo_modules: i64,
}

/// Encode `data` for on-screen scanning.
///
/// Codes with the logo use error correction H so the hidden centre is recovered. Plain codes (`logo=false`, e.g.
/// the printed recovery kit) keep level M as the minimum, boosted to Q or H when that fits the same symbol size
/// (segno's `boost_error`).
pub fn qr_matrix(data: &str, logo: bool) -> QrMatrix {
    let code = encode(data, logo);
    let width = code.version.width() as usize;
    let modules = code.colors;
    let rows: Vec<String> = modules
        .chunks(width.max(1))
        .map(|row| {
            row.iter()
                .map(|color| if *color == Color::Dark { '1' } else { '0' })
                .collect()
        })
        .collect();
    let size = rows.len() as i64;
    QrMatrix {
        size,
        rows,
        logo_modules: if logo { logo_side(size) } else { 0 },
    }
}

/// A drawn symbol: its version and modules, row by row.
struct Symbol {
    version: Version,
    colors: Vec<Color>,
}

fn encode(data: &str, logo: bool) -> Symbol {
    if logo {
        // Data too long for any version is a programming error upstream (links and codes are short).
        return smallest(data, EcLevel::H)
            .or_else(|| smallest(data, EcLevel::L))
            .unwrap_or_else(empty_code);
    }
    let Some(base) = smallest(data, EcLevel::M) else {
        return smallest(data, EcLevel::L).unwrap_or_else(empty_code);
    };
    for level in [EcLevel::H, EcLevel::Q] {
        if let Some(boosted) = single_mode(data, base.version, level) {
            return boosted;
        }
    }
    base
}

/// The smallest normal version that holds `data` at `level`.
fn smallest(data: &str, level: EcLevel) -> Option<Symbol> {
    (1..=40).find_map(|version| single_mode(data, Version::Normal(version), level))
}

/// segno's encoding, so both engines draw the same symbol: one segment whose mode fits the whole payload (numeric,
/// alphanumeric, else byte) where the `qrcode` crate would split it into optimal mixed segments, and segno's
/// padding (`write_padding_bits` adds a whole zero byte when the terminator ends on a codeword boundary).
fn single_mode(data: &str, version: Version, level: EcLevel) -> Option<Symbol> {
    const ALPHANUMERIC: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
    let bytes = data.as_bytes();
    let mut bits = Bits::new(version);
    let pushed = if !bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit) {
        bits.push_numeric_data(bytes)
    } else if !bytes.is_empty() && bytes.iter().all(|byte| ALPHANUMERIC.contains(byte)) {
        bits.push_alphanumeric_data(bytes)
    } else {
        bits.push_byte_data(bytes)
    };
    pushed.ok()?;
    let capacity = bits.max_len(level).ok()?;
    let length = bits.len();
    bits.push_terminator(level).ok()?;
    let mut codewords = bits.into_bytes();
    let terminated = length + (capacity.saturating_sub(length)).min(4);
    if terminated % 8 == 0 && terminated < capacity {
        codewords.insert(terminated / 8, 0);
        codewords.truncate(capacity / 8);
    }
    let (encoded, ec) = ec::construct_codewords(&codewords, version, level).ok()?;
    let mut canvas = Canvas::new(version, level);
    canvas.draw_all_functional_patterns();
    canvas.draw_data(&encoded, &ec);
    Some(Symbol {
        version,
        colors: segno_best_mask(&canvas, version.width() as usize),
    })
}

const MASKS: [MaskPattern; 8] = [
    MaskPattern::Checkerboard,
    MaskPattern::HorizontalLines,
    MaskPattern::VerticalLines,
    MaskPattern::DiagonalLines,
    MaskPattern::LargeCheckerboard,
    MaskPattern::Fields,
    MaskPattern::Diamonds,
    MaskPattern::Meadow,
];

/// segno's `find_and_apply_best_mask`: the first mask with the lowest `mask_scores` sum, scored before the format
/// and version information (and the dark module) are drawn, so those regions count as light.
fn segno_best_mask(canvas: &Canvas, width: usize) -> Vec<Color> {
    let mut best: Option<(usize, Vec<Color>)> = None;
    for pattern in MASKS {
        let mut masked = canvas.clone();
        masked.apply_mask(pattern);
        let colors = masked.into_colors();
        let score = segno_penalty(&evaluation_matrix(&colors, width));
        if best.as_ref().is_none_or(|(lowest, _)| score < *lowest) {
            best = Some((score, colors));
        }
    }
    best.map(|(_, colors)| colors).unwrap_or_default()
}

/// The masked symbol as segno scores it: format areas (beside the timing patterns) and version areas light.
fn evaluation_matrix(colors: &[Color], n: usize) -> Vec<Vec<u8>> {
    let mut matrix: Vec<Vec<u8>> = colors
        .chunks(n)
        .map(|row| row.iter().map(|color| u8::from(*color == Color::Dark)).collect())
        .collect();
    for i in 0..=8 {
        if i != 6 {
            matrix[i][8] = 0;
            matrix[8][i] = 0;
        }
    }
    for i in n - 8..n {
        matrix[i][8] = 0;
        matrix[8][i] = 0;
    }
    if n > 41 {
        for i in 0..6 {
            for j in n - 11..n - 8 {
                matrix[i][j] = 0;
                matrix[j][i] = 0;
            }
        }
    }
    matrix
}

/// segno's `mask_scores` (N1 + N2 + N3 + N4), quirks included.
fn segno_penalty(matrix: &[Vec<u8>]) -> usize {
    const N3: [u8; 7] = [1, 0, 1, 1, 1, 0, 1];
    let size = matrix.len();
    let n3_occurrences = |seq: &[u8]| -> usize {
        let find = |from: usize| (from..=seq.len().saturating_sub(7)).find(|&at| seq[at..].starts_with(&N3));
        let mut count = 0;
        let mut found = if seq.len() >= 7 { find(0) } else { None };
        while let Some(idx) = found {
            let mut offset = idx + 7;
            let before = &seq[idx.saturating_sub(4)..idx.min(size)];
            let after = &seq[offset.min(seq.len())..(offset + 4).min(size)];
            if idx == 0 || idx == size - 7 || !before.contains(&1) || !after.contains(&1) {
                count += 40;
            } else {
                offset = idx + 4;
            }
            found = find(offset);
        }
        count
    };
    let (mut n1, mut n2, mut n3) = (0usize, 0usize, 0usize);
    let mut dark = 0usize;
    let mut column = vec![0u8; size];
    for i in 0..size {
        let row = &matrix[i];
        let (mut row_prev, mut col_prev) = (None, None);
        let (mut row_run, mut col_run) = (0usize, 0usize);
        for j in 0..size {
            let row_bit = row[j];
            let col_bit = matrix[j][i];
            column[j] = col_bit;
            dark += usize::from(row_bit);
            if Some(row_bit) == row_prev {
                row_run += 1;
            } else {
                if row_run >= 5 {
                    n1 += row_run - 2;
                }
                row_run = 1;
            }
            if Some(col_bit) == col_prev {
                col_run += 1;
            } else {
                if col_run >= 5 {
                    n1 += col_run - 2;
                }
                col_run = 1;
            }
            if i > 0 && j > 0 {
                let last = &matrix[i - 1];
                if Some(row_bit) == row_prev && row_bit == last[j] && row_bit == last[j - 1] {
                    n2 += 3;
                }
            }
            row_prev = Some(row_bit);
            col_prev = Some(col_bit);
        }
        n3 += n3_occurrences(row);
        n3 += n3_occurrences(&column);
        if row_run >= 5 {
            n1 += row_run - 2;
        }
        if col_run >= 5 {
            n1 += col_run - 2;
        }
    }
    let percent = dark as f64 / (size * size) as f64;
    let n4 = 10 * ((percent * 100.0 - 50.0).abs() / 5.0) as usize;
    n1 + n2 + n3 + n4
}

fn empty_code() -> Symbol {
    single_mode("", Version::Normal(1), EcLevel::L).expect("an empty payload always fits version 1")
}

/// Largest odd side (so it centres on a module) within `LOGO_SIDE_RATIO` of the symbol.
pub fn logo_side(size: i64) -> i64 {
    let side = (size as f64 * LOGO_SIDE_RATIO) as i64;
    if side % 2 == 1 { side } else { side - 1 }
}

/// The recovery kit's QR (`bento-recovery:<code>`). No logo: it is printed, and paper wears.
pub fn recovery_qr_matrix(recovery_code: &str) -> QrMatrix {
    qr_matrix(&format!("{RECOVERY_QR_PREFIX}{recovery_code}"), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_is_square_binary_rows() {
        let matrix = qr_matrix("https://t.me/login/abcdefghijklmnopqrstuvwxyz0123456789", true);
        assert_eq!(matrix.size as usize, matrix.rows.len());
        assert!(matrix.rows.iter().all(|row| row.len() == matrix.rows.len()));
        assert!(matrix.rows.iter().all(|row| row.chars().all(|c| c == '0' || c == '1')));
        assert_eq!(matrix.logo_modules, logo_side(matrix.size));
        assert_eq!(matrix.logo_modules % 2, 1);
        // Finder pattern in the top-left corner.
        assert!(matrix.rows[0].starts_with("1111111"));
    }

    #[test]
    fn logo_side_is_odd_and_bounded() {
        assert_eq!(logo_side(21), 3);
        assert_eq!(logo_side(25), 3);
        assert_eq!(logo_side(33), 5);
        assert_eq!(logo_side(57), 9);
        for size in (21..=177).step_by(4) {
            let side = logo_side(size);
            assert_eq!(side % 2, 1);
            assert!((side as f64) <= size as f64 * LOGO_SIDE_RATIO);
        }
    }

    #[test]
    fn recovery_codes_have_no_logo() {
        let matrix = recovery_qr_matrix("ABCD-EFGH-IJKL-MNOP");
        assert_eq!(matrix.logo_modules, 0);
        assert!(matrix.size >= 21);
    }

    #[test]
    fn serializes_like_the_pydantic_model() {
        let matrix = QrMatrix {
            size: 1,
            rows: vec!["1".into()],
            logo_modules: 0,
        };
        assert_eq!(
            serde_json::to_string(&matrix).unwrap(),
            r#"{"size":1,"rows":["1"],"logo_modules":0}"#
        );
    }
}

#[cfg(test)]
#[path = "qr_logo_tests.rs"]
mod logo_tests;
