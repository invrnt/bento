//! Port of `bento/interfaces/http/qr.py` (segno → the `qrcode` crate).

use qrcode::{EcLevel, QrCode, Version};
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
    let width = code.width();
    let modules = code.to_colors();
    let rows: Vec<String> = modules
        .chunks(width.max(1))
        .map(|row| {
            row.iter()
                .map(|color| if *color == qrcode::Color::Dark { '1' } else { '0' })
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

fn encode(data: &str, logo: bool) -> QrCode {
    if logo {
        // Data too long for any version is a programming error upstream (links and codes are short).
        return QrCode::with_error_correction_level(data, EcLevel::H)
            .or_else(|_| QrCode::with_error_correction_level(data, EcLevel::L))
            .unwrap_or_else(|_| empty_code());
    }
    let Ok(base) = QrCode::with_error_correction_level(data, EcLevel::M) else {
        return QrCode::with_error_correction_level(data, EcLevel::L).unwrap_or_else(|_| empty_code());
    };
    let version: Version = base.version();
    for level in [EcLevel::H, EcLevel::Q] {
        if let Ok(boosted) = QrCode::with_version(data, version, level) {
            return boosted;
        }
    }
    base
}

fn empty_code() -> QrCode {
    QrCode::with_error_correction_level("", EcLevel::L).expect("an empty payload always fits version 1")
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
