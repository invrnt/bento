//! YuNet (`face_detection_yunet_2026may.onnx`, dynamic input size) pre- and post-processing, as OpenCV's
//! `FaceDetectorYN` does it: downscale so the longer side is at most 640, pad right and bottom to a multiple of 32,
//! BGR 0-255 input, per-stride score `sqrt(cls × obj)`, box and landmark decoding relative to the grid cell, then NMS.
//! Running at the image's own size instead of a fixed 640×640 makes small photos several times cheaper.

use bento_ocr::image_ops::BgrImage;

/// Longest side of the detector input.
pub const MAX_INPUT_SIDE: usize = 640;
/// The input must be a multiple of the largest stride.
pub const INPUT_ALIGN: usize = 32;
pub const STRIDES: [usize; 3] = [8, 16, 32];
/// OpenCV's default score threshold for YuNet in the zoo samples is 0.9; 0.6 keeps more real faces in photo
/// libraries at the cost of a few false positives, which the size filter and clustering absorb.
pub const SCORE_THRESHOLD: f32 = 0.6;
pub const NMS_THRESHOLD: f32 = 0.3;
const TOP_K: usize = 5000;

/// The four outputs of one stride: `cls` and `obj` (`cells`), `bbox` (`cells × 4`) and `kps` (`cells × 10`).
#[derive(Debug, Clone, Default)]
pub struct StrideOutput {
    pub cls: Vec<f32>,
    pub obj: Vec<f32>,
    pub bbox: Vec<f32>,
    pub kps: Vec<f32>,
}

/// A face in source-image pixels: box `[x, y, w, h]` and the five landmarks as they appear in the image: eye on the
/// left, eye on the right, nose tip, mouth corner on the left, mouth corner on the right.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub bbox: [f32; 4],
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
}

impl Face {
    /// The shorter side of the box, the size that decides whether a face is big enough to recognize.
    pub fn min_side(&self) -> f32 {
        self.bbox[2].min(self.bbox[3])
    }
}

/// The detector input for `image`: a CHW tensor of `height × width` (both multiples of 32), and the factor from
/// source pixels to input pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectorInput {
    pub tensor: Vec<f32>,
    pub height: usize,
    pub width: usize,
    pub scale: f32,
}

/// Downscales `image` (never upscales) so its longer side is at most 640, then pads it with black to a multiple of 32.
pub fn input_tensor(image: &BgrImage) -> DetectorInput {
    let longest = image.width.max(image.height).max(1);
    let scale = (MAX_INPUT_SIDE as f32 / longest as f32).min(1.0);
    let width = ((image.width as f32 * scale).round() as usize).clamp(1, MAX_INPUT_SIDE);
    let height = ((image.height as f32 * scale).round() as usize).clamp(1, MAX_INPUT_SIDE);
    let padded = |side: usize| side.div_ceil(INPUT_ALIGN) * INPUT_ALIGN;
    let (pad_w, pad_h) = (padded(width), padded(height));
    let resized = if scale < 1.0 {
        image.resize_linear(width, height)
    } else {
        image.clone()
    };
    let plane = pad_w * pad_h;
    let mut tensor = vec![0f32; 3 * plane];
    for y in 0..resized.height.min(pad_h) {
        for x in 0..resized.width.min(pad_w) {
            let pixel = resized.get(x, y);
            for (ch, value) in pixel.iter().enumerate() {
                tensor[ch * plane + y * pad_w + x] = f32::from(*value);
            }
        }
    }
    DetectorInput {
        tensor,
        height: pad_h,
        width: pad_w,
        scale,
    }
}

/// Decodes the three strides of an `input` run into faces in source pixels, sorted by score.
pub fn decode(
    outputs: &[StrideOutput; 3],
    input: &DetectorInput,
    score_threshold: f32,
    nms_threshold: f32,
) -> Vec<Face> {
    let scale = input.scale;
    let mut faces = Vec::new();
    for (output, stride) in outputs.iter().zip(STRIDES) {
        let cols = input.width / stride;
        let cells = cols * (input.height / stride);
        if output.cls.len() < cells
            || output.obj.len() < cells
            || output.bbox.len() < cells * 4
            || output.kps.len() < cells * 10
        {
            continue;
        }
        let s = stride as f32;
        for idx in 0..cells {
            let score = (output.cls[idx].clamp(0.0, 1.0) * output.obj[idx].clamp(0.0, 1.0)).sqrt();
            if score < score_threshold {
                continue;
            }
            let (row, col) = ((idx / cols) as f32, (idx % cols) as f32);
            let b = &output.bbox[idx * 4..idx * 4 + 4];
            let cx = (col + b[0]) * s;
            let cy = (row + b[1]) * s;
            let w = b[2].exp() * s;
            let h = b[3].exp() * s;
            let k = &output.kps[idx * 10..idx * 10 + 10];
            let mut landmarks = [[0f32; 2]; 5];
            for (n, point) in landmarks.iter_mut().enumerate() {
                *point = [(k[2 * n] + col) * s / scale, (k[2 * n + 1] + row) * s / scale];
            }
            faces.push(Face {
                bbox: [(cx - w / 2.0) / scale, (cy - h / 2.0) / scale, w / scale, h / scale],
                landmarks,
                score,
            });
        }
    }
    faces.sort_by(|a, b| b.score.total_cmp(&a.score));
    faces.truncate(TOP_K);
    nms(faces, nms_threshold)
}

/// Intersection over union of two `[x, y, w, h]` boxes.
pub fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = a[2] * a[3] + b[2] * b[3] - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

/// Greedy NMS on faces already sorted by score.
fn nms(faces: Vec<Face>, threshold: f32) -> Vec<Face> {
    let mut kept: Vec<Face> = Vec::new();
    for face in faces {
        if kept.iter().all(|k| iou(&k.bbox, &face.bbox) <= threshold) {
            kept.push(face);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(side: usize, scale: f32) -> DetectorInput {
        DetectorInput {
            tensor: Vec::new(),
            height: side,
            width: side,
            scale,
        }
    }

    fn empty(side: usize) -> [StrideOutput; 3] {
        STRIDES.map(|stride| {
            let cells = (side / stride).pow(2);
            StrideOutput {
                cls: vec![0.0; cells],
                obj: vec![0.0; cells],
                bbox: vec![0.0; cells * 4],
                kps: vec![0.0; cells * 10],
            }
        })
    }

    fn put(outputs: &mut [StrideOutput; 3], level: usize, idx: usize, score: f32, bbox: [f32; 4]) {
        outputs[level].cls[idx] = score;
        outputs[level].obj[idx] = score;
        outputs[level].bbox[idx * 4..idx * 4 + 4].copy_from_slice(&bbox);
        for n in 0..5 {
            outputs[level].kps[idx * 10 + 2 * n] = 0.1 * n as f32;
            outputs[level].kps[idx * 10 + 2 * n + 1] = 0.2;
        }
    }

    #[test]
    fn decodes_a_cell_relative_to_the_grid_and_the_scale() {
        let mut outputs = empty(640);
        // Stride 32 has 20 columns at 640: cell 41 is row 2, column 1.
        put(&mut outputs, 2, 41, 0.9, [0.5, 0.5, 0.0, 0.0]);
        let faces = decode(&outputs, &input(640, 0.5), 0.6, 0.3);
        assert_eq!(faces.len(), 1);
        let face = &faces[0];
        // Centre (1.5 × 32, 2.5 × 32) = (48, 80) in input pixels, size 32, then ÷ 0.5.
        assert_eq!(face.bbox, [64.0, 128.0, 64.0, 64.0]);
        assert!((face.score - 0.9).abs() < 1e-6);
        assert!((face.landmarks[0][0] - 64.0).abs() < 1e-4 && (face.landmarks[0][1] - 140.8).abs() < 1e-4);
        assert!((face.landmarks[4][0] - (1.4 * 32.0 / 0.5)).abs() < 1e-4);
    }

    #[test]
    fn drops_low_scores_and_overlapping_boxes() {
        let mut outputs = empty(320);
        put(&mut outputs, 0, 100, 0.95, [0.0, 0.0, 1.0, 1.0]);
        put(&mut outputs, 0, 101, 0.90, [0.0, 0.0, 1.0, 1.0]);
        put(&mut outputs, 0, 1000, 0.5, [0.0, 0.0, 1.0, 1.0]);
        let faces = decode(&outputs, &input(320, 1.0), 0.6, 0.3);
        assert_eq!(faces.len(), 1);
        assert!((faces[0].score - 0.95).abs() < 1e-6);
    }

    #[test]
    fn pads_to_the_stride_without_upscaling() {
        let image = BgrImage::from_fn(40, 4, |x, _| [x as u8, 1, 2]);
        let input = input_tensor(&image);
        assert_eq!((input.scale, input.width, input.height), (1.0, 64, 32));
        assert_eq!(input.tensor.len(), 3 * 64 * 32);
        assert_eq!(input.tensor[39], 39.0);
        assert_eq!(input.tensor[40], 0.0);
        assert_eq!(input.tensor[64 * 32 + 3 * 64], 1.0);
        assert_eq!(input.tensor[64 * 32 + 4 * 64], 0.0);

        let large = input_tensor(&BgrImage::new(1280, 950));
        assert_eq!((large.scale, large.width, large.height), (0.5, 640, 480));
    }

    #[test]
    fn iou_of_identical_and_disjoint_boxes() {
        assert_eq!(iou(&[0.0, 0.0, 2.0, 2.0], &[0.0, 0.0, 2.0, 2.0]), 1.0);
        assert_eq!(iou(&[0.0, 0.0, 1.0, 1.0], &[5.0, 5.0, 1.0, 1.0]), 0.0);
    }
}
