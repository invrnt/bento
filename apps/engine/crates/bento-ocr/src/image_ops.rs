//! The OpenCV image operations RapidOCR uses, on 8-bit BGR images (OpenCV's channel order, which the PaddleOCR
//! models were trained on): `cv2.resize` (bilinear), `cv2.warpPerspective` (bicubic, replicated border),
//! `np.rot90`, `cv2.rotate(…, ROTATE_180)` and `cv2.copyMakeBorder` (black).

use image::DynamicImage;

/// An 8-bit, 3-channel image in BGR order, rows top to bottom (`np.ndarray` of shape `(h, w, 3)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgrImage {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl BgrImage {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            data: vec![0; width * height * 3],
        }
    }

    pub fn from_fn(width: usize, height: usize, mut pixel: impl FnMut(usize, usize) -> [u8; 3]) -> Self {
        let mut image = Self::new(width, height);
        for y in 0..height {
            for x in 0..width {
                image.set(x, y, pixel(x, y));
            }
        }
        image
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, value: [u8; 3]) {
        let i = (y * self.width + x) * 3;
        self.data[i..i + 3].copy_from_slice(&value);
    }

    /// RapidOCR's `LoadImage` for a PIL image: L and RGB become BGR; LA and RGBA are flattened the way it does
    /// (`cvt_two_to_three`, `cvt_four_to_three`).
    pub fn from_dynamic(image: &DynamicImage) -> Self {
        match image {
            DynamicImage::ImageLuma8(gray) => Self::from_fn(gray.width() as usize, gray.height() as usize, |x, y| {
                let v = gray.get_pixel(x as u32, y as u32).0[0];
                [v, v, v]
            }),
            DynamicImage::ImageLumaA8(gray) => {
                Self::from_fn(gray.width() as usize, gray.height() as usize, |x, y| {
                    let [v, alpha] = gray.get_pixel(x as u32, y as u32).0;
                    // bitwise_and(gray, mask=alpha) + bitwise_not(alpha), saturating.
                    let kept = if alpha != 0 { v } else { 0 };
                    let v = kept.saturating_add(255 - alpha);
                    [v, v, v]
                })
            }
            DynamicImage::ImageRgba8(rgba) => {
                let mut sum = 0f64;
                let mut count = 0u64;
                for pixel in rgba.pixels() {
                    let [r, g, b, a] = pixel.0;
                    if a > 0 {
                        sum += 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
                        count += 1;
                    }
                }
                // Dark content gets a white background, light content a black one (full transparency: white).
                let background = if count == 0 || sum / (count as f64) < 128.0 {
                    255f32
                } else {
                    0f32
                };
                Self::from_fn(rgba.width() as usize, rgba.height() as usize, |x, y| {
                    let [r, g, b, a] = rgba.get_pixel(x as u32, y as u32).0;
                    let alpha = f32::from(a) / 255.0;
                    let blend = |c: u8| (f32::from(c) * alpha + background * (1.0 - alpha)) as u8;
                    [blend(b), blend(g), blend(r)]
                })
            }
            other => {
                let rgb = other.to_rgb8();
                Self::from_fn(rgb.width() as usize, rgb.height() as usize, |x, y| {
                    let [r, g, b] = rgb.get_pixel(x as u32, y as u32).0;
                    [b, g, r]
                })
            }
        }
    }

    /// `cv2.resize(img, (width, height))` with `INTER_LINEAR` (half-pixel centres, no antialiasing).
    pub fn resize_linear(&self, width: usize, height: usize) -> Self {
        let mut out = Self::new(width, height);
        if self.width == 0 || self.height == 0 {
            return out;
        }
        let xs: Vec<(usize, usize, f32)> = (0..width).map(|dx| linear_tap(dx, self.width, width)).collect();
        for dy in 0..height {
            let (y0, y1, fy) = linear_tap(dy, self.height, height);
            for (dx, &(x0, x1, fx)) in xs.iter().enumerate() {
                let a = self.get(x0, y0);
                let b = self.get(x1, y0);
                let c = self.get(x0, y1);
                let d = self.get(x1, y1);
                let mut value = [0u8; 3];
                for ch in 0..3 {
                    let top = f32::from(a[ch]) * (1.0 - fx) + f32::from(b[ch]) * fx;
                    let bottom = f32::from(c[ch]) * (1.0 - fx) + f32::from(d[ch]) * fx;
                    value[ch] = saturate(top * (1.0 - fy) + bottom * fy);
                }
                out.set(dx, dy, value);
            }
        }
        out
    }

    /// `np.rot90(img)`: a quarter turn counter-clockwise.
    pub fn rot90(&self) -> Self {
        let (w, h) = (self.width, self.height);
        Self::from_fn(h, w, |x, y| self.get(w - 1 - y, x))
    }

    /// `cv2.rotate(img, cv2.ROTATE_180)`.
    pub fn rotate180(&self) -> Self {
        let (w, h) = (self.width, self.height);
        Self::from_fn(w, h, |x, y| self.get(w - 1 - x, h - 1 - y))
    }

    /// `cv2.copyMakeBorder(img, top, bottom, 0, 0, BORDER_CONSTANT, value=(0, 0, 0))`.
    pub fn pad_vertical(&self, top: usize, bottom: usize) -> Self {
        let mut out = Self::new(self.width, self.height + top + bottom);
        let row = self.width * 3;
        out.data[top * row..(top + self.height) * row].copy_from_slice(&self.data);
        out
    }

    /// `cv2.warpPerspective(img, M, (width, height), flags=INTER_CUBIC, borderMode=BORDER_REPLICATE)`, where
    /// `inverse` maps destination pixels to source coordinates (`M⁻¹`).
    pub fn warp_perspective_cubic(&self, inverse: &[f64; 9], width: usize, height: usize) -> Self {
        let mut out = Self::new(width, height);
        if self.width == 0 || self.height == 0 {
            return out;
        }
        let m = inverse;
        for dy in 0..height {
            for dx in 0..width {
                let (x, y) = (dx as f64, dy as f64);
                let w = m[6] * x + m[7] * y + m[8];
                let w = if w != 0.0 { 1.0 / w } else { 0.0 };
                let sx = (m[0] * x + m[1] * y + m[2]) * w;
                let sy = (m[3] * x + m[4] * y + m[5]) * w;
                out.set(dx, dy, self.sample_cubic(sx, sy));
            }
        }
        out
    }

    fn sample_cubic(&self, x: f64, y: f64) -> [u8; 3] {
        let x0 = x.floor();
        let y0 = y.floor();
        let wx = cubic_weights(x - x0);
        let wy = cubic_weights(y - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let mut acc = [0f64; 3];
        for (j, wyj) in wy.iter().enumerate() {
            let sy = clamp_index(y0 - 1 + j as i64, self.height);
            for (i, wxi) in wx.iter().enumerate() {
                let sx = clamp_index(x0 - 1 + i as i64, self.width);
                let pixel = self.get(sx, sy);
                let weight = wxi * wyj;
                for ch in 0..3 {
                    acc[ch] += f64::from(pixel[ch]) * weight;
                }
            }
        }
        acc.map(|v| saturate(v as f32))
    }

    /// Model input: `(img / 255 - 0.5) / 0.5` per channel, CHW, written into `out` (a `channels * height * stride`
    /// buffer) starting at column 0; columns beyond `self.width` keep their (zero) padding.
    pub fn write_normalized_chw(&self, out: &mut [f32], stride: usize) {
        let plane = self.height * stride;
        for y in 0..self.height {
            for x in 0..self.width {
                let pixel = self.get(x, y);
                for ch in 0..3 {
                    out[ch * plane + y * stride + x] = (f32::from(pixel[ch]) / 255.0 - 0.5) / 0.5;
                }
            }
        }
    }
}

/// Source taps and weight of destination index `d` for OpenCV's bilinear resize.
fn linear_tap(d: usize, src: usize, dst: usize) -> (usize, usize, f32) {
    let scale = src as f64 / dst as f64;
    let mut position = (d as f64 + 0.5) * scale - 0.5;
    if position < 0.0 {
        position = 0.0;
    }
    let mut lower = position.floor() as usize;
    let mut fraction = (position - lower as f64) as f32;
    if lower >= src - 1 {
        lower = src - 1;
        fraction = 0.0;
    }
    let upper = (lower + 1).min(src - 1);
    (lower, upper, fraction)
}

/// OpenCV's bicubic kernel (`A = -0.75`) for a fractional offset `t` in `[0, 1)`.
fn cubic_weights(t: f64) -> [f64; 4] {
    const A: f64 = -0.75;
    let w0 = ((A * (t + 1.0) - 5.0 * A) * (t + 1.0) + 8.0 * A) * (t + 1.0) - 4.0 * A;
    let w1 = ((A + 2.0) * t - (A + 3.0)) * t * t + 1.0;
    let w2 = ((A + 2.0) * (1.0 - t) - (A + 3.0)) * (1.0 - t) * (1.0 - t) + 1.0;
    [w0, w1, w2, 1.0 - w0 - w1 - w2]
}

fn clamp_index(index: i64, len: usize) -> usize {
    index.clamp(0, len as i64 - 1) as usize
}

fn saturate(value: f32) -> u8 {
    value.round_ties_even().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: usize, height: usize) -> BgrImage {
        BgrImage::from_fn(width, height, |x, y| [(x * 10) as u8, (y * 10) as u8, 7])
    }

    #[test]
    fn rgb_and_gray_become_bgr() {
        let rgb = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 1, image::Rgb([10, 20, 30])));
        assert_eq!(BgrImage::from_dynamic(&rgb).get(1, 0), [30, 20, 10]);
        let gray = DynamicImage::ImageLuma8(image::GrayImage::from_pixel(1, 1, image::Luma([99])));
        assert_eq!(BgrImage::from_dynamic(&gray).get(0, 0), [99, 99, 99]);
    }

    #[test]
    fn transparency_is_flattened_like_rapidocr() {
        // Dark text on transparency gets a white background.
        let mut rgba = image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 0]));
        rgba.put_pixel(0, 0, image::Rgba([10, 10, 10, 255]));
        let bgr = BgrImage::from_dynamic(&DynamicImage::ImageRgba8(rgba));
        assert_eq!(bgr.get(0, 0), [10, 10, 10]);
        assert_eq!(bgr.get(1, 0), [255, 255, 255]);
        // Gray + alpha: transparent pixels become white, opaque ones keep their value.
        let mut la = image::GrayAlphaImage::from_pixel(2, 1, image::LumaA([40, 0]));
        la.put_pixel(1, 0, image::LumaA([40, 255]));
        let bgr = BgrImage::from_dynamic(&DynamicImage::ImageLumaA8(la));
        assert_eq!((bgr.get(0, 0)[0], bgr.get(1, 0)[0]), (255, 40));
    }

    #[test]
    fn resize_linear_matches_opencv_on_simple_cases() {
        let image = gradient(4, 2);
        assert_eq!(image.resize_linear(4, 2), image);
        // Halving averages neighbouring pixels: x = 0.5 between 0 and 10, 2.5 between 20 and 30.
        let half = image.resize_linear(2, 1);
        assert_eq!(half.get(0, 0), [5, 5, 7]);
        assert_eq!(half.get(1, 0), [25, 5, 7]);
        // Upscaling clamps at the borders.
        let double = BgrImage::from_fn(2, 1, |x, _| [(x * 100) as u8, 0, 0]).resize_linear(4, 1);
        let row: Vec<u8> = (0..4).map(|x| double.get(x, 0)[0]).collect();
        assert_eq!(row, vec![0, 25, 75, 100]);
    }

    #[test]
    fn rotations_and_padding() {
        let image = gradient(3, 2);
        let turned = image.rot90();
        assert_eq!((turned.width, turned.height), (2, 3));
        // np.rot90: the last column becomes the first row.
        assert_eq!(turned.get(0, 0), image.get(2, 0));
        assert_eq!(turned.get(1, 0), image.get(2, 1));
        assert_eq!(turned.get(0, 2), image.get(0, 0));
        assert_eq!(image.rotate180().get(0, 0), image.get(2, 1));
        assert_eq!(image.rotate180().rotate180(), image);
        let padded = image.pad_vertical(2, 1);
        assert_eq!((padded.width, padded.height), (3, 5));
        assert_eq!(padded.get(1, 0), [0, 0, 0]);
        assert_eq!(padded.get(1, 2), image.get(1, 0));
        assert_eq!(padded.get(1, 4), [0, 0, 0]);
    }

    #[test]
    fn identity_warp_copies_and_cubic_weights_sum_to_one() {
        let image = gradient(5, 4);
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert_eq!(image.warp_perspective_cubic(&identity, 5, 4), image);
        let shifted = image.warp_perspective_cubic(&[1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], 4, 4);
        assert_eq!(shifted.get(0, 0), image.get(1, 0));
        // Replicated border.
        let outside = image.warp_perspective_cubic(&[1.0, 0.0, -10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], 1, 1);
        assert_eq!(outside.get(0, 0), image.get(0, 0));
        for t in [0.0, 0.25, 0.5, 0.9] {
            assert!((cubic_weights(t).iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn normalization_pads_with_zero() {
        let image = BgrImage::from_fn(1, 1, |_, _| [255, 0, 51]);
        let mut out = vec![0f32; 3 * 2];
        image.write_normalized_chw(&mut out, 2);
        assert_eq!(out[0], 1.0);
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], -1.0);
        assert!((out[4] - (51.0 / 255.0 - 0.5) / 0.5).abs() < 1e-6);
    }
}
