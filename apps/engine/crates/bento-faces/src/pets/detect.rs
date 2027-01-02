//! RF-DETR nano (COCO) pre- and post-processing: the whole image squeezed into 384×384, one sigmoid score per class and
//! query, boxes as center and size fractions, and one box kept per animal.

use anyhow::{Result, bail};
use bento_domain::people::{MAX_PETS_PER_ASSET, MIN_PET_PX, MIN_PET_SCORE, PetKind};
use image::RgbImage;
use image::imageops::{FilterType, resize};

/// Side of the square detector input.
pub const INPUT_SIDE: u32 = 384;
/// The classes of the export that are pets.
const CLASSES: [(usize, PetKind); 2] = [(17, PetKind::Cat), (18, PetKind::Dog)];
/// Two boxes are the same animal from this intersection over union...
const SAME_IOU: f64 = 0.5;
/// ...or when this much of the smaller one is inside the other.
const SAME_INSIDE: f64 = 0.85;

/// The detector's raw outputs: `logits` (`queries × classes`) and `boxes` (`queries × 4`: center x, center y, width and
/// height, fractions of the image).
#[derive(Debug, Clone, Default)]
pub struct DetectorOutput {
    pub logits: Vec<f32>,
    pub classes: usize,
    pub boxes: Vec<f32>,
}

/// A cat or a dog: `corners` is `[left, top, right, bottom]` in fractions of the image, inside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub kind: PetKind,
    pub score: f32,
    pub corners: [f64; 4],
}

impl Detection {
    fn area(&self) -> f64 {
        area(&self.corners)
    }
}

/// The `[1, 3, 384, 384]` tensor of `image` (bilinear, proportions not kept).
pub fn input_tensor(image: &RgbImage) -> Vec<f32> {
    super::normalized_chw(&resize(image, INPUT_SIDE, INPUT_SIDE, FilterType::Triangle))
}

/// The cats and dogs of a `width × height` image that are sure and big enough, one box per animal: the largest
/// `MAX_PETS_PER_ASSET`, largest first.
pub fn decode(output: &DetectorOutput, width: u32, height: u32) -> Result<Vec<Detection>> {
    if CLASSES.iter().any(|(class, _)| *class >= output.classes) {
        bail!("unexpected detector classes: {}", output.classes);
    }
    let mut found = Vec::new();
    for (scores, bbox) in output
        .logits
        .chunks_exact(output.classes)
        .zip(output.boxes.chunks_exact(4))
    {
        let corners = corners(bbox);
        let min_side =
            ((corners[2] - corners[0]) * f64::from(width)).min((corners[3] - corners[1]) * f64::from(height));
        if corners.iter().any(|v| !v.is_finite()) || min_side < f64::from(MIN_PET_PX) {
            continue;
        }
        for (class, kind) in CLASSES {
            let score = sigmoid(scores[class]);
            if score >= MIN_PET_SCORE {
                found.push(Detection { kind, score, corners });
            }
        }
    }
    let mut kept = suppress(found);
    kept.sort_by(|a, b| b.area().total_cmp(&a.area()));
    kept.truncate(MAX_PETS_PER_ASSET);
    Ok(kept)
}

fn sigmoid(value: f32) -> f32 {
    1.0 / (1.0 + (-value).exp())
}

/// `[center x, center y, width, height]` to corners, clamped to the image.
fn corners(bbox: &[f32]) -> [f64; 4] {
    let [cx, cy, w, h] = [bbox[0], bbox[1], bbox[2], bbox[3]].map(f64::from);
    [cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0].map(|v| v.clamp(0.0, 1.0))
}

fn area(c: &[f64; 4]) -> f64 {
    (c[2] - c[0]).max(0.0) * (c[3] - c[1]).max(0.0)
}

fn same_animal(a: &[f64; 4], b: &[f64; 4]) -> bool {
    let shared = area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    if shared <= 0.0 {
        return false;
    }
    let (area_a, area_b) = (area(a), area(b));
    shared / (area_a + area_b - shared) >= SAME_IOU || shared / area_a.min(area_b) >= SAME_INSIDE
}

/// Keeps the best-scored box of each animal, cats and dogs together (the detector may see both in one animal).
fn suppress(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for detection in found {
        if kept.iter().all(|k| !same_animal(&k.corners, &detection.corners)) {
            kept.push(detection);
        }
    }
    kept
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// COCO ids up to 90 and the "no object" class, like the export.
    const CLASS_COUNT: usize = 91;

    /// One query per animal: kind, logit and box (`cxcywh` fractions).
    pub(crate) fn output(animals: &[(PetKind, f32, [f32; 4])]) -> DetectorOutput {
        let mut output = DetectorOutput {
            classes: CLASS_COUNT,
            ..Default::default()
        };
        for (kind, logit, bbox) in animals {
            let mut logits = vec![-9.0; CLASS_COUNT];
            for (class, class_kind) in CLASSES {
                if class_kind == *kind {
                    logits[class] = *logit;
                }
            }
            output.logits.extend(logits);
            output.boxes.extend(bbox);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::testing::output;
    use super::*;

    fn detection(kind: PetKind, score: f32, corners: [f64; 4]) -> Detection {
        Detection { kind, score, corners }
    }

    #[test]
    fn decodes_kind_score_and_corners_inside_the_image() {
        let raw = output(&[
            (PetKind::Cat, 0.0, [0.5, 0.5, 0.5, 0.5]),
            (PetKind::Dog, 2.0, [0.125, 0.5, 0.5, 0.25]),
        ]);
        let found = decode(&raw, 1000, 1000).unwrap();
        // The cat scores 0.5, under the minimum; the dog's box starts left of the image.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, PetKind::Dog);
        assert!((found[0].score - 0.880797).abs() < 1e-5);
        assert_eq!(found[0].corners, [0.0, 0.375, 0.375, 0.625]);
    }

    #[test]
    fn ignores_other_classes_and_refuses_a_model_without_pets() {
        let mut raw = output(&[(PetKind::Cat, -9.0, [0.5, 0.5, 0.5, 0.5])]);
        raw.logits[16] = 9.0;
        raw.logits[19] = 9.0;
        assert!(decode(&raw, 1000, 1000).unwrap().is_empty());
        raw.classes = 18;
        assert!(decode(&raw, 1000, 1000).is_err());
    }

    #[test]
    fn leaves_out_animals_under_the_minimum_size() {
        let raw = output(&[(PetKind::Dog, 3.0, [0.5, 0.5, 0.5, 0.125])]);
        assert!(decode(&raw, 1000, 504).unwrap().is_empty());
        assert_eq!(decode(&raw, 1000, 512).unwrap().len(), 1);
        let broken = output(&[(PetKind::Dog, 3.0, [f32::NAN, 0.5, 0.5, 0.5])]);
        assert!(decode(&broken, 1000, 1000).unwrap().is_empty());
    }

    #[test]
    fn keeps_the_best_box_of_each_animal_across_kinds() {
        let kept = suppress(vec![
            detection(PetKind::Cat, 0.7, [0.0, 0.0, 0.5, 0.5]),
            detection(PetKind::Dog, 0.9, [0.0, 0.0, 0.5, 0.45]),
            // Mostly inside the dog: low intersection over union, same animal.
            detection(PetKind::Dog, 0.8, [0.1, 0.1, 0.2, 0.2]),
            // Next to it, sharing a third of its box.
            detection(PetKind::Cat, 0.65, [0.4, 0.0, 0.7, 0.4]),
        ]);
        let scores: Vec<f32> = kept.iter().map(|d| d.score).collect();
        assert_eq!(scores, [0.9, 0.65]);
    }

    #[test]
    fn keeps_the_largest_animals_largest_first() {
        // 20 animals in a 5×4 grid, each a bit wider than the one before.
        let animals: Vec<_> = (0..20)
            .map(|i| {
                let (col, row) = ((i % 5) as f32, (i / 5) as f32);
                let bbox = [0.1 + 0.2 * col, 0.125 + 0.25 * row, 0.1 + 0.004 * i as f32, 0.2];
                (PetKind::Cat, 3.0, bbox)
            })
            .collect();
        let found = decode(&output(&animals), 2000, 2000).unwrap();
        assert_eq!(found.len(), MAX_PETS_PER_ASSET);
        assert!(found.windows(2).all(|pair| pair[0].area() >= pair[1].area()));
        let smallest = found.last().unwrap();
        assert!((smallest.corners[2] - smallest.corners[0] - 0.116).abs() < 1e-5);
    }

    #[test]
    fn squeezes_any_image_into_the_input() {
        let tensor = input_tensor(&RgbImage::from_pixel(640, 100, image::Rgb([255, 255, 255])));
        let plane = (INPUT_SIDE * INPUT_SIDE) as usize;
        assert_eq!(tensor.len(), 3 * plane);
        assert!((tensor[0] - (1.0 - 0.485) / 0.229).abs() < 1e-3);
        assert!((tensor[3 * plane - 1] - (1.0 - 0.406) / 0.225).abs() < 1e-3);
    }
}
