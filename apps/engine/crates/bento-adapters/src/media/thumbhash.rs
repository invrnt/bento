//! Port of `bento/adapters/media/thumbhash.py`: ThumbHash encoder, a ≤ 32-byte placeholder of an image (colour,
//! shape, alpha), decoded by the clients.
//!
//! Port of `rgbaToThumbHash` from https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace, MIT
//! License). The bit layout must stay identical to the reference: web and Android decode these bytes with their
//! own ports of `thumbHashToRGBA`. JavaScript's `Math.round` (half up) is reproduced by `round_half_up`, and the
//! row dot products are accumulated with extra precision like Python's `math.sumprod`.

use std::f64::consts::PI;

pub const MAX_SIDE: u32 = 100;

/// Invalid input (Python raises `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ThumbHashError(pub String);

/// Encode `w`×`h` RGBA8 pixels (row-major, ≤ 100×100) into a ThumbHash.
pub fn rgba_to_thumbhash(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, ThumbHashError> {
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Err(ThumbHashError(format!("{w}x{h} doesn't fit in {MAX_SIDE}x{MAX_SIDE}")));
    }
    let (w, h) = (w as usize, h as usize);
    if rgba.len() != w * h * 4 {
        return Err(ThumbHashError("rgba must hold w * h * 4 bytes".into()));
    }
    let pixels = w * h;

    let (mut avg_r, mut avg_g, mut avg_b, mut avg_a) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for j in (0..pixels * 4).step_by(4) {
        let alpha = f64::from(rgba[j + 3]) / 255.0;
        avg_r += alpha / 255.0 * f64::from(rgba[j]);
        avg_g += alpha / 255.0 * f64::from(rgba[j + 1]);
        avg_b += alpha / 255.0 * f64::from(rgba[j + 2]);
        avg_a += alpha;
    }
    if avg_a != 0.0 {
        avg_r /= avg_a;
        avg_g /= avg_a;
        avg_b /= avg_a;
    }

    let has_alpha = avg_a < pixels as f64;
    let l_limit = if has_alpha { 5.0 } else { 7.0 }; // fewer luminance bits when alpha needs room
    let longest = w.max(h) as f64;
    let lx = round_half_up(l_limit * w as f64 / longest).max(1) as usize;
    let ly = round_half_up(l_limit * h as f64 / longest).max(1) as usize;
    let mut lum = Vec::with_capacity(pixels);
    let mut p = Vec::with_capacity(pixels); // yellow - blue
    let mut q = Vec::with_capacity(pixels); // red - green
    let mut a = Vec::with_capacity(pixels);

    // RGBA -> LPQA, composited atop the average colour.
    for j in (0..pixels * 4).step_by(4) {
        let alpha = f64::from(rgba[j + 3]) / 255.0;
        let r = avg_r * (1.0 - alpha) + alpha / 255.0 * f64::from(rgba[j]);
        let g = avg_g * (1.0 - alpha) + alpha / 255.0 * f64::from(rgba[j + 1]);
        let b = avg_b * (1.0 - alpha) + alpha / 255.0 * f64::from(rgba[j + 2]);
        lum.push((r + g + b) / 3.0);
        p.push((r + g) / 2.0 - b);
        q.push(r - g);
        a.push(alpha);
    }

    let encode_channel = |channel: &[f64], nx: usize, ny: usize| -> (f64, Vec<f64>, f64) {
        let mut dc = 0.0;
        let mut ac = Vec::new();
        let mut scale: f64 = 0.0;
        for cy in 0..ny {
            let mut cx = 0usize;
            while cx * ny < nx * (ny - cy) {
                let fx: Vec<f64> = (0..w)
                    .map(|x| (PI / w as f64 * cx as f64 * (x as f64 + 0.5)).cos())
                    .collect();
                let mut f = 0.0;
                for y in 0..h {
                    let fy = (PI / h as f64 * cy as f64 * (y as f64 + 0.5)).cos();
                    let row = &channel[y * w..(y + 1) * w];
                    f += fy * sumprod(row, &fx);
                }
                f /= pixels as f64;
                if cx != 0 || cy != 0 {
                    ac.push(f);
                    scale = scale.max(f.abs());
                } else {
                    dc = f;
                }
                cx += 1;
            }
        }
        if scale != 0.0 {
            for value in &mut ac {
                *value = 0.5 + 0.5 / scale * *value;
            }
        }
        (dc, ac, scale)
    };

    let (l_dc, l_ac, l_scale) = encode_channel(&lum, lx.max(3), ly.max(3));
    let (p_dc, p_ac, p_scale) = encode_channel(&p, 3, 3);
    let (q_dc, q_ac, q_scale) = encode_channel(&q, 3, 3);
    let (a_dc, a_ac, a_scale) = if has_alpha {
        encode_channel(&a, 5, 5)
    } else {
        (0.0, Vec::new(), 0.0)
    };

    let is_landscape = w > h;
    let header24: i64 = round_half_up(63.0 * l_dc)
        | (round_half_up(31.5 + 31.5 * p_dc) << 6)
        | (round_half_up(31.5 + 31.5 * q_dc) << 12)
        | (round_half_up(31.0 * l_scale) << 18)
        | (i64::from(has_alpha) << 23);
    let header16: i64 = (if is_landscape { ly } else { lx }) as i64
        | (round_half_up(63.0 * p_scale) << 3)
        | (round_half_up(63.0 * q_scale) << 9)
        | (i64::from(is_landscape) << 15);
    let mut out: Vec<u8> = vec![
        (header24 & 255) as u8,
        ((header24 >> 8) & 255) as u8,
        (header24 >> 16) as u8,
        (header16 & 255) as u8,
        (header16 >> 8) as u8,
    ];
    if has_alpha {
        out.push((round_half_up(15.0 * a_dc) | (round_half_up(15.0 * a_scale) << 4)) as u8);
    }
    let ac_start = out.len();
    let mut ac_index = 0usize;
    let channels: Vec<&Vec<f64>> = if has_alpha {
        vec![&l_ac, &p_ac, &q_ac, &a_ac]
    } else {
        vec![&l_ac, &p_ac, &q_ac]
    };
    for channel_ac in channels {
        for value in channel_ac {
            let position = ac_start + (ac_index >> 1);
            while out.len() <= position {
                out.push(0);
            }
            out[position] |= (round_half_up(15.0 * value) << ((ac_index & 1) << 2)) as u8;
            ac_index += 1;
        }
    }
    Ok(out)
}

fn round_half_up(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// `math.sumprod` with compensated (double-double) accumulation of exact products.
fn sumprod(left: &[f64], right: &[f64]) -> f64 {
    let (mut hi, mut lo) = (0.0f64, 0.0f64);
    for (x, y) in left.iter().zip(right) {
        let product = x * y;
        let product_error = x.mul_add(*y, -product);
        let sum = hi + product;
        let virtual_hi = sum - product;
        let sum_error = (hi - virtual_hi) + (product - (sum - virtual_hi));
        hi = sum;
        lo += sum_error + product_error;
    }
    hi + lo
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    fn image(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                out.extend_from_slice(&pixel(x, y));
            }
        }
        out
    }

    fn approximate_aspect_ratio(hash: &[u8]) -> f64 {
        let header = hash[3];
        let has_alpha = hash[2] & 0x80 != 0;
        let is_landscape = hash[4] & 0x80 != 0;
        let lx = if is_landscape {
            if has_alpha { 5 } else { 7 }
        } else {
            header & 7
        };
        let ly = if is_landscape {
            header & 7
        } else if has_alpha {
            5
        } else {
            7
        };
        f64::from(lx) / f64::from(ly)
    }

    fn gradient(x: u32, y: u32) -> [u8; 4] {
        [(255 - x * 6) as u8, (40 + y * 4) as u8, (x * 6) as u8, 255]
    }

    /// Vector derived from the Python port for the 40×20 gradient; it pins the bit layout against regressions.
    const GRADIENT_VECTOR: &str = "m3cGlJh4eHhwiIiHiIePh/ioiA==";

    #[test]
    fn solid_colour_header_matches_hand_computed_constants() {
        let encoded = rgba_to_thumbhash(8, 8, &image(8, 8, |_, _| [255, 0, 0, 255])).unwrap();
        assert_eq!(&encoded[..5], &[213, 251, 3, 7, 0]);
        assert_eq!(encoded.len(), 24);
    }

    #[test]
    fn gradient_matches_the_python_vector() {
        let encoded = rgba_to_thumbhash(40, 20, &image(40, 20, gradient)).unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD.encode(&encoded),
            GRADIENT_VECTOR
        );
        assert!(encoded.len() <= 32);
        assert!((approximate_aspect_ratio(&encoded) - 7.0 / 4.0).abs() < 1e-9);
    }

    #[test]
    fn portrait_and_alpha_are_encoded() {
        let encoded =
            rgba_to_thumbhash(10, 30, &image(10, 30, |_, y| [0, 0, 255, if y < 15 { 255 } else { 0 }])).unwrap();
        assert!(encoded[2] & 0x80 != 0);
        assert!(encoded[4] & 0x80 == 0);
        assert!(approximate_aspect_ratio(&encoded) < 1.0);
    }

    #[test]
    fn rejects_images_larger_than_100_px_or_bad_buffers() {
        let error = rgba_to_thumbhash(101, 10, &vec![0; 101 * 10 * 4]).unwrap_err();
        assert!(error.0.contains("doesn't fit in"));
        let error = rgba_to_thumbhash(4, 4, &[0; 10]).unwrap_err();
        assert!(error.0.contains("rgba must hold"));
    }
}
