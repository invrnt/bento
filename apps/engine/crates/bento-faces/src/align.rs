//! Five-point alignment to the 112×112 ArcFace template that SFace and the InsightFace models expect: a
//! least-squares similarity transform (rotation, uniform scale, translation, no reflection), then bilinear sampling
//! with a black border, like `cv2.warpAffine`.

use bento_ocr::image_ops::BgrImage;

pub const FACE_SIZE: usize = 112;

/// Landmark positions of the ArcFace template, in the YuNet order.
pub const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.4800],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// `[a, b, tx, ty]` of the similarity `x' = a·x − b·y + tx`, `y' = b·x + a·y + ty` that maps `src` onto `dst` with
/// the least squared error (Umeyama without reflection, closed form in 2-D).
pub fn similarity(src: &[[f32; 2]; 5], dst: &[[f32; 2]; 5]) -> [f64; 4] {
    let n = src.len() as f64;
    let mean = |points: &[[f32; 2]; 5]| {
        let (sx, sy) = points
            .iter()
            .fold((0.0, 0.0), |(x, y), p| (x + f64::from(p[0]), y + f64::from(p[1])));
        (sx / n, sy / n)
    };
    let (psx, psy) = mean(src);
    let (pdx, pdy) = mean(dst);
    let (mut dot, mut cross, mut norm) = (0.0, 0.0, 0.0);
    for (p, q) in src.iter().zip(dst) {
        let (px, py) = (f64::from(p[0]) - psx, f64::from(p[1]) - psy);
        let (qx, qy) = (f64::from(q[0]) - pdx, f64::from(q[1]) - pdy);
        dot += px * qx + py * qy;
        cross += px * qy - py * qx;
        norm += px * px + py * py;
    }
    if norm == 0.0 {
        return [1.0, 0.0, pdx - psx, pdy - psy];
    }
    let (a, b) = (dot / norm, cross / norm);
    [a, b, pdx - (a * psx - b * psy), pdy - (b * psx + a * psy)]
}

/// The aligned 112×112 face for `landmarks` (source pixels).
pub fn align_face(image: &BgrImage, landmarks: &[[f32; 2]; 5]) -> BgrImage {
    let [a, b, tx, ty] = similarity(landmarks, &TEMPLATE);
    let det = a * a + b * b;
    let mut out = BgrImage::new(FACE_SIZE, FACE_SIZE);
    if det == 0.0 || image.width == 0 || image.height == 0 {
        return out;
    }
    for v in 0..FACE_SIZE {
        for u in 0..FACE_SIZE {
            // Inverse of [a −b; b a]: [a b; −b a] / (a² + b²).
            let (du, dv) = (u as f64 - tx, v as f64 - ty);
            let x = (a * du + b * dv) / det;
            let y = (-b * du + a * dv) / det;
            out.set(u, v, sample(image, x, y));
        }
    }
    out
}

/// Bilinear sample at `(x, y)`; taps outside the image count as black.
fn sample(image: &BgrImage, x: f64, y: f64) -> [u8; 3] {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let tap = |xi: i64, yi: i64| -> [f64; 3] {
        if xi < 0 || yi < 0 || xi >= image.width as i64 || yi >= image.height as i64 {
            return [0.0; 3];
        }
        image.get(xi as usize, yi as usize).map(f64::from)
    };
    let (p00, p10, p01, p11) = (tap(x0, y0), tap(x0 + 1, y0), tap(x0, y0 + 1), tap(x0 + 1, y0 + 1));
    let mut out = [0u8; 3];
    for ch in 0..3 {
        let top = p00[ch] * (1.0 - fx) + p10[ch] * fx;
        let bottom = p01[ch] * (1.0 - fx) + p11[ch] * fx;
        out[ch] = (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Writes `face` (BGR) as an RGB, 0-255, CHW tensor into `out` (`3 × 112 × 112` values), SFace's input.
pub fn write_rgb_chw(face: &BgrImage, out: &mut [f32]) {
    let plane = face.width * face.height;
    for y in 0..face.height {
        for x in 0..face.width {
            let [b, g, r] = face.get(x, y);
            let i = y * face.width + x;
            out[i] = f32::from(r);
            out[plane + i] = f32::from(g);
            out[2 * plane + i] = f32::from(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(t: [f64; 4], p: [f32; 2]) -> (f64, f64) {
        let (x, y) = (f64::from(p[0]), f64::from(p[1]));
        (t[0] * x - t[1] * y + t[2], t[1] * x + t[0] * y + t[3])
    }

    #[test]
    fn recovers_an_exact_similarity() {
        // Template rotated by 30°, scaled by 2 and moved: the fit must map it back exactly.
        let (c, s) = (2.0 * 30f64.to_radians().cos(), 2.0 * 30f64.to_radians().sin());
        let src = TEMPLATE.map(|[x, y]| {
            let (x, y) = (f64::from(x), f64::from(y));
            [(c * x - s * y + 15.0) as f32, (s * x + c * y - 7.0) as f32]
        });
        let t = similarity(&src, &TEMPLATE);
        for (p, q) in src.iter().zip(TEMPLATE) {
            let (x, y) = apply(t, *p);
            assert!((x - f64::from(q[0])).abs() < 1e-3 && (y - f64::from(q[1])).abs() < 1e-3);
        }
    }

    #[test]
    fn identity_landmarks_copy_the_image() {
        let image = BgrImage::from_fn(112, 112, |x, y| [x as u8, y as u8, 7]);
        let face = align_face(&image, &TEMPLATE);
        assert_eq!(face.get(10, 20), [10, 20, 7]);
        assert_eq!(face.get(111, 111), [111, 111, 7]);
    }

    #[test]
    fn writes_rgb_planes() {
        let face = BgrImage::from_fn(2, 1, |x, _| [1, 2, 3 + x as u8]);
        let mut out = vec![0.0; 6];
        write_rgb_chw(&face, &mut out);
        assert_eq!(out, vec![3.0, 4.0, 2.0, 2.0, 1.0, 1.0]);
    }
}
