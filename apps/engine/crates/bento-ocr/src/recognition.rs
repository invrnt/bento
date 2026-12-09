//! Angle classification (RapidOCR `ch_ppocr_cls`) and text recognition (`ch_ppocr_rec`): the fixed-height
//! resize-and-pad input of both models, the batching RapidOCR uses, and CTC decoding.

use crate::image_ops::BgrImage;

pub const CLS_IMAGE_HEIGHT: usize = 48;
pub const CLS_IMAGE_WIDTH: usize = 192;
pub const CLS_BATCH: usize = 6;
pub const CLS_THRESH: f32 = 0.9;
pub const REC_IMAGE_HEIGHT: usize = 48;
pub const REC_IMAGE_WIDTH: usize = 320;
pub const REC_BATCH: usize = 6;

/// `resize_norm_img` width: the image scaled to `height`, capped at `max_width`.
pub fn resized_width(image: &BgrImage, height: usize, max_width: usize) -> usize {
    let ratio = image.width as f64 / image.height as f64;
    let scaled = (height as f64 * ratio).ceil();
    if scaled > max_width as f64 {
        max_width
    } else {
        scaled as usize
    }
}

/// A `n × 3 × height × width` batch: each image resized to `height` (width capped at `width`), normalized and
/// zero-padded on the right.
pub fn batch_tensor(images: &[&BgrImage], height: usize, width: usize) -> Vec<f32> {
    let per_image = 3 * height * width;
    let mut tensor = vec![0f32; images.len() * per_image];
    for (index, image) in images.iter().enumerate() {
        let resized = image.resize_linear(resized_width(image, height, width).max(1), height);
        resized.write_normalized_chw(&mut tensor[index * per_image..(index + 1) * per_image], width);
    }
    tensor
}

/// Indices of `images` ordered by width/height ratio (RapidOCR sorts before batching).
pub fn ratio_order(images: &[BgrImage]) -> Vec<usize> {
    let ratios: Vec<f64> = images
        .iter()
        .map(|image| image.width as f64 / image.height as f64)
        .collect();
    let mut order: Vec<usize> = (0..images.len()).collect();
    order.sort_by(|&a, &b| ratios[a].total_cmp(&ratios[b]));
    order
}

/// The recognizer's input width for a batch: `int(48 * max(320 / 48, max ratio in the batch))`.
pub fn rec_batch_width(images: &[&BgrImage]) -> usize {
    let mut max_ratio = REC_IMAGE_WIDTH as f64 / REC_IMAGE_HEIGHT as f64;
    for image in images {
        max_ratio = max_ratio.max(image.width as f64 / image.height as f64);
    }
    (REC_IMAGE_HEIGHT as f64 * max_ratio) as usize
}

/// `ClsPostProcess` + rotation rule: whether a `[p(0°), p(180°)]` row means "rotate the line 180°".
pub fn is_upside_down(probabilities: &[f32]) -> bool {
    probabilities.len() >= 2 && probabilities[1] > probabilities[0] && probabilities[1] > CLS_THRESH
}

/// The CTC alphabet: `blank`, the model's characters, then a space (`use_space_char`).
pub fn ctc_alphabet(characters: Vec<String>) -> Vec<String> {
    let mut alphabet = Vec::with_capacity(characters.len() + 2);
    alphabet.push("blank".to_string());
    alphabet.extend(characters);
    alphabet.push(" ".to_string());
    alphabet
}

/// Lines split at `str.splitlines` boundaries (the character list is stored newline-separated in the ONNX metadata).
pub fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\n' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                lines.push(std::mem::take(&mut current));
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// numpy's `round(x, 5)` (half-to-even on the scaled value).
fn round5(value: f64) -> f64 {
    (value * 1e5).round_ties_even() / 1e5
}

/// `CTCLabelDecode` for one sequence of `steps × classes` probabilities: greedy argmax, merge repeats, drop
/// blanks; the score is the mean of the kept probabilities (each rounded to 5 decimals), 0 when nothing is kept.
pub fn ctc_decode(probabilities: &[f32], steps: usize, classes: usize, alphabet: &[String]) -> (String, f64) {
    let mut text = String::new();
    let mut confidences = Vec::new();
    let mut previous: Option<usize> = None;
    for step in 0..steps {
        let row = &probabilities[step * classes..(step + 1) * classes];
        let (mut best, mut best_p) = (0usize, f32::MIN);
        for (index, &p) in row.iter().enumerate() {
            // np.argmax keeps the first maximum.
            if p > best_p {
                best = index;
                best_p = p;
            }
        }
        let repeated = previous == Some(best);
        previous = Some(best);
        if repeated || best == 0 {
            continue;
        }
        if let Some(symbol) = alphabet.get(best) {
            text.push_str(symbol);
        }
        confidences.push(round5(f64::from(best_p)));
    }
    let score = if confidences.is_empty() {
        0.0
    } else {
        confidences.iter().sum::<f64>() / confidences.len() as f64
    };
    (text, round5(score))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: usize, height: usize) -> BgrImage {
        BgrImage::from_fn(width, height, |_, _| [255, 255, 255])
    }

    #[test]
    fn widths_scale_to_the_model_height_and_cap() {
        assert_eq!(resized_width(&image(100, 24), 48, 192), 192);
        assert_eq!(resized_width(&image(30, 24), 48, 192), 60);
        assert_eq!(rec_batch_width(&[&image(30, 24)]), 320);
        assert_eq!(rec_batch_width(&[&image(30, 24), &image(400, 20)]), 960);
    }

    #[test]
    fn batches_pad_with_zeros_after_the_resized_image() {
        let images = [image(24, 24)];
        let refs: Vec<&BgrImage> = images.iter().collect();
        let tensor = batch_tensor(&refs, 48, 192);
        assert_eq!(tensor.len(), 3 * 48 * 192);
        // White → 1.0 inside the 48 px wide resized image, zero padding after it.
        assert_eq!(tensor[47], 1.0);
        assert_eq!(tensor[48], 0.0);
        assert_eq!(tensor[2 * 48 * 192 + 47 * 192 + 47], 1.0);
    }

    #[test]
    fn ratio_order_is_stable() {
        let images = vec![image(100, 10), image(10, 10), image(20, 2), image(5, 10)];
        assert_eq!(ratio_order(&images), vec![3, 1, 0, 2]);
    }

    #[test]
    fn upside_down_needs_a_confident_180() {
        assert!(is_upside_down(&[0.05, 0.95]));
        assert!(!is_upside_down(&[0.15, 0.85]));
        assert!(!is_upside_down(&[0.95, 0.05]));
    }

    #[test]
    fn ctc_merges_repeats_and_drops_blanks() {
        let alphabet = ctc_alphabet(vec!["a".into(), "ñ".into(), "é".into()]);
        assert_eq!(alphabet.len(), 5);
        // Steps: a, a, blank, a, ñ, space, é
        let picks = [1usize, 1, 0, 1, 2, 4, 3];
        let classes = alphabet.len();
        let mut probabilities = vec![0f32; picks.len() * classes];
        for (step, &pick) in picks.iter().enumerate() {
            for class in 0..classes {
                probabilities[step * classes + class] = if class == pick { 0.9 } else { 0.025 };
            }
        }
        let (text, score) = ctc_decode(&probabilities, picks.len(), classes, &alphabet);
        assert_eq!(text, "aañ é");
        assert!((score - 0.9).abs() < 1e-6);
        let blank = vec![0.9f32, 0.1, 0.0, 0.0, 0.0];
        assert_eq!(ctc_decode(&blank, 1, 5, &alphabet), (String::new(), 0.0));
    }

    #[test]
    fn split_lines_uses_unicode_line_boundaries() {
        assert_eq!(split_lines("a\nb\r\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(split_lines("a\n\nb\n"), vec!["a", "", "b"]);
        assert!(split_lines("").is_empty());
    }
}
