//! RapidOCR's `RapidOCR.__call__` with its default configuration: bound the image size, pad very flat images,
//! detect, crop each line, fix upside-down lines, recognize, and keep lines with text and a score of at least
//! `TEXT_SCORE`. The models sit behind [`Models`] so the pipeline is testable without ONNX Runtime.

use anyhow::{Result, bail};

use crate::det::{self, DetectedBox, round_to_32};
use crate::geometry::{distance, perspective_transform};
use crate::image_ops::BgrImage;
use crate::recognition::{
    CLS_BATCH, CLS_IMAGE_HEIGHT, CLS_IMAGE_WIDTH, REC_BATCH, REC_IMAGE_HEIGHT, batch_tensor, ctc_decode,
    is_upside_down, ratio_order, rec_batch_width,
};

pub const TEXT_SCORE: f64 = 0.5;
pub const MIN_HEIGHT: usize = 30;
pub const WIDTH_HEIGHT_RATIO: f64 = 8.0;
pub const MAX_SIDE_LEN: usize = 2000;
pub const MIN_SIDE_LEN: usize = 30;

/// Raw model outputs, row-major float32.
pub trait Models {
    /// DBNet on a `1 × 3 × height × width` input: the `height × width` probability map.
    fn detect(&mut self, input: Vec<f32>, height: usize, width: usize) -> Result<Vec<f32>>;
    /// Angle classifier on a `n × 3 × 48 × 192` input: `n × 2` probabilities (0°, 180°).
    fn classify(&mut self, input: Vec<f32>, count: usize) -> Result<Vec<f32>>;
    /// Recognizer on a `n × 3 × 48 × width` input: `n × steps × classes` probabilities, with `steps` and `classes`.
    fn recognize(&mut self, input: Vec<f32>, count: usize, width: usize) -> Result<(Vec<f32>, usize, usize)>;
    /// The CTC alphabet (`blank`, the model's characters, space).
    fn alphabet(&self) -> &[String];
}

/// One recognized line, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub confidence: f64,
}

/// `resize_image_within_bounds`: longest side at most `MAX_SIDE_LEN`, shortest at least `MIN_SIDE_LEN`.
pub fn bounded_dims(height: usize, width: usize) -> Result<(usize, usize)> {
    let (mut h, mut w) = (height, width);
    if h.max(w) > MAX_SIDE_LEN {
        let ratio = MAX_SIDE_LEN as f64 / h.max(w) as f64;
        (h, w) = scaled(h, w, ratio)?;
    }
    if h.min(w) < MIN_SIDE_LEN {
        let ratio = MIN_SIDE_LEN as f64 / h.min(w) as f64;
        (h, w) = scaled(h, w, ratio)?;
    }
    Ok((h, w))
}

fn scaled(height: usize, width: usize, ratio: f64) -> Result<(usize, usize)> {
    let h = round_to_32((height as f64 * ratio) as usize);
    let w = round_to_32((width as f64 * ratio) as usize);
    if h == 0 || w == 0 {
        bail!("cannot resize a {width}x{height} image");
    }
    Ok((h, w))
}

/// `apply_vertical_padding`: rows of black added above and below a short or very wide image.
pub fn vertical_padding(height: usize, width: usize) -> usize {
    let flat = width as f64 / height as f64 > WIDTH_HEIGHT_RATIO;
    if height > MIN_HEIGHT && !flat {
        return 0;
    }
    let new_height = ((width as f64 / WIDTH_HEIGHT_RATIO) as usize).max(MIN_HEIGHT) * 2;
    new_height.abs_diff(height) / 2
}

/// `get_rotate_crop_image`: the line's quadrilateral warped to an upright rectangle; tall results are turned a
/// quarter counter-clockwise.
pub fn crop_line(image: &BgrImage, points: &[(f64, f64); 4]) -> Option<BgrImage> {
    let [p0, p1, p2, p3] = points.map(|(x, y)| (f64::from(x as f32), f64::from(y as f32)));
    let width = distance(p0, p1).max(distance(p2, p3)) as usize;
    let height = distance(p0, p3).max(distance(p1, p2)) as usize;
    if width == 0 || height == 0 {
        return None;
    }
    let (w, h) = (width as f64, height as f64);
    let target = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    let inverse = perspective_transform(&target, &[p0, p1, p2, p3])?;
    let crop = image.warp_perspective_cubic(&inverse, width, height);
    Some(if height as f64 / width as f64 >= 1.5 {
        crop.rot90()
    } else {
        crop
    })
}

/// Runs the whole pipeline on a BGR image.
pub fn run(models: &mut dyn Models, image: &BgrImage) -> Result<Vec<Line>> {
    if image.width == 0 || image.height == 0 {
        return Ok(Vec::new());
    }
    let (height, width) = bounded_dims(image.height, image.width)?;
    let mut image = if (height, width) != (image.height, image.width) {
        image.resize_linear(width, height)
    } else {
        image.clone()
    };
    let padding = vertical_padding(image.height, image.width);
    if padding > 0 {
        image = image.pad_vertical(padding, padding);
    }

    let Some((input, det_height, det_width)) = det::preprocess(&image) else {
        return Ok(Vec::new());
    };
    let probabilities = models.detect(input, det_height, det_width)?;
    let boxes = det::sorted_boxes(det::postprocess(
        &probabilities,
        det_height,
        det_width,
        image.height,
        image.width,
    ));
    let mut crops: Vec<BgrImage> = Vec::with_capacity(boxes.len());
    for DetectedBox { points, .. } in &boxes {
        if let Some(crop) = crop_line(&image, points) {
            crops.push(crop);
        }
    }
    if crops.is_empty() {
        return Ok(Vec::new());
    }

    classify_and_rotate(models, &mut crops)?;
    let recognized = recognize(models, &crops)?;
    Ok(recognized
        .into_iter()
        .filter(|line| !line.text.trim().is_empty() && line.confidence >= TEXT_SCORE)
        .collect())
}

fn classify_and_rotate(models: &mut dyn Models, crops: &mut [BgrImage]) -> Result<()> {
    let order = ratio_order(crops);
    for chunk in order.chunks(CLS_BATCH) {
        let batch: Vec<&BgrImage> = chunk.iter().map(|&index| &crops[index]).collect();
        let input = batch_tensor(&batch, CLS_IMAGE_HEIGHT, CLS_IMAGE_WIDTH);
        let output = models.classify(input, chunk.len())?;
        if output.len() < chunk.len() * 2 {
            bail!("unexpected classifier output size {}", output.len());
        }
        for (row, &index) in chunk.iter().enumerate() {
            if is_upside_down(&output[row * 2..row * 2 + 2]) {
                crops[index] = crops[index].rotate180();
            }
        }
    }
    Ok(())
}

fn recognize(models: &mut dyn Models, crops: &[BgrImage]) -> Result<Vec<Line>> {
    let mut lines = vec![
        Line {
            text: String::new(),
            confidence: 0.0
        };
        crops.len()
    ];
    let order = ratio_order(crops);
    for chunk in order.chunks(REC_BATCH) {
        let batch: Vec<&BgrImage> = chunk.iter().map(|&index| &crops[index]).collect();
        let width = rec_batch_width(&batch);
        let input = batch_tensor(&batch, REC_IMAGE_HEIGHT, width);
        let (output, steps, classes) = models.recognize(input, chunk.len(), width)?;
        if output.len() < chunk.len() * steps * classes {
            bail!("unexpected recognizer output size {}", output.len());
        }
        for (row, &index) in chunk.iter().enumerate() {
            let sequence = &output[row * steps * classes..(row + 1) * steps * classes];
            let (text, confidence) = ctc_decode(sequence, steps, classes, models.alphabet());
            lines[index] = Line { text, confidence };
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::ctc_alphabet;

    #[test]
    fn bounds_shrink_large_and_grow_small_images() {
        // 2000 / 32 = 62.5 rounds half-to-even to 62.
        assert_eq!(bounded_dims(4000, 3000).unwrap(), (1984, 1504));
        assert_eq!(bounded_dims(20, 300).unwrap(), (32, 448));
        assert_eq!(bounded_dims(500, 400).unwrap(), (500, 400));
    }

    #[test]
    fn padding_applies_to_short_or_flat_images() {
        assert_eq!(vertical_padding(110, 540), 0);
        // 32 px high: new height max(540 / 8, 30) * 2 = 134 → (134 - 32) / 2 = 51 rows each side.
        assert_eq!(vertical_padding(32, 540), 51);
        assert_eq!(vertical_padding(30, 540), 52);
        assert_eq!(vertical_padding(50, 1000), 100);
    }

    #[test]
    fn crop_line_straightens_and_turns_tall_lines() {
        let image = BgrImage::from_fn(50, 40, |x, y| [x as u8, y as u8, 0]);
        let crop = crop_line(&image, &[(10.0, 5.0), (30.0, 5.0), (30.0, 15.0), (10.0, 15.0)]).unwrap();
        assert_eq!((crop.width, crop.height), (20, 10));
        assert_eq!(crop.get(0, 0), [10, 5, 0]);
        assert_eq!(crop.get(19, 9), [29, 14, 0]);
        let tall = crop_line(&image, &[(10.0, 5.0), (20.0, 5.0), (20.0, 35.0), (10.0, 35.0)]).unwrap();
        assert_eq!((tall.width, tall.height), (30, 10));
    }

    /// Detects one line where the image is dark and reads "hola" with the given confidence.
    struct FakeModels {
        alphabet: Vec<String>,
        upside_down: bool,
        confidence: f32,
        classified: usize,
        recognized_widths: Vec<usize>,
    }

    impl FakeModels {
        fn new(confidence: f32) -> Self {
            Self {
                alphabet: ctc_alphabet(vec!["h".into(), "o".into(), "l".into(), "a".into()]),
                upside_down: false,
                confidence,
                classified: 0,
                recognized_widths: Vec::new(),
            }
        }
    }

    impl Models for FakeModels {
        fn detect(&mut self, input: Vec<f32>, height: usize, width: usize) -> Result<Vec<f32>> {
            // Dark pixels (normalized below 0) of the first channel are text.
            Ok(input[..height * width]
                .iter()
                .map(|&v| if v < 0.0 { 0.95 } else { 0.0 })
                .collect())
        }

        fn classify(&mut self, _input: Vec<f32>, count: usize) -> Result<Vec<f32>> {
            self.classified += count;
            let row = if self.upside_down { [0.01, 0.99] } else { [0.99, 0.01] };
            Ok(row.repeat(count))
        }

        fn recognize(&mut self, _input: Vec<f32>, count: usize, width: usize) -> Result<(Vec<f32>, usize, usize)> {
            self.recognized_widths.push(width);
            let classes = self.alphabet.len();
            let picks = [1usize, 0, 2, 3, 4];
            let mut out = Vec::new();
            for _ in 0..count {
                for &pick in &picks {
                    for class in 0..classes {
                        out.push(if class == pick { self.confidence } else { 0.0 });
                    }
                }
            }
            Ok((out, picks.len(), classes))
        }

        fn alphabet(&self) -> &[String] {
            &self.alphabet
        }
    }

    fn page() -> BgrImage {
        // White page with one dark 200×20 bar.
        BgrImage::from_fn(300, 100, |x, y| {
            if (50..250).contains(&x) && (40..60).contains(&y) {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        })
    }

    #[test]
    fn pipeline_reads_detected_lines() {
        let mut models = FakeModels::new(0.97);
        let lines = run(&mut models, &page()).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "hola");
        assert!((lines[0].confidence - 0.97).abs() < 1e-5);
        assert_eq!(models.classified, 1);
        assert!(models.recognized_widths[0] >= 320);
    }

    #[test]
    fn pipeline_drops_low_scores_and_blank_pages() {
        let mut models = FakeModels::new(0.4);
        assert!(run(&mut models, &page()).unwrap().is_empty());
        let mut models = FakeModels::new(0.97);
        let blank = BgrImage::from_fn(300, 100, |_, _| [255, 255, 255]);
        assert!(run(&mut models, &blank).unwrap().is_empty());
        assert_eq!(models.classified, 0);
        models.upside_down = true;
        assert_eq!(run(&mut models, &page()).unwrap().len(), 1);
    }
}
