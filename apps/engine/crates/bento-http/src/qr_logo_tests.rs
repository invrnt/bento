//! Logo QR codes use error correction H and a small centred square.

use qrcode::{EcLevel, QrCode};

use super::qr_matrix;

const TELEGRAM_LOGIN: &str = "tg://login?token=AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA";

#[test]
fn logo_codes_use_error_correction_h_and_a_small_centred_square() {
    let matrix = qr_matrix(TELEGRAM_LOGIN, true);
    let expected = QrCode::with_error_correction_level(TELEGRAM_LOGIN, EcLevel::H).unwrap();

    assert_eq!(matrix.size as usize, expected.width());
    assert_eq!(matrix.logo_modules % 2, 1);
    assert!(matrix.logo_modules >= 5);
    // The cleared square stays far below what level H recovers (~30% of codewords).
    let (logo, size) = (matrix.logo_modules as f64, matrix.size as f64);
    assert!(logo * logo / (size * size) < 0.04);
    // It never reaches the finder patterns (7 modules + separator in each corner).
    assert!((matrix.size - matrix.logo_modules) / 2 >= 8);
}
