//! Cats and dogs (`docs/research/pet-models-2027.md`): RF-DETR nano finds them ([`detect`]), and DINOv2-small trained to
//! tell animals apart turns each one into a 384-d unit vector ([`identify`]). Grouping is the engine's.

pub mod cli;
pub mod detect;
pub mod identify;
pub mod onnx;

use anyhow::{Result, bail};
use bento_domain::people::{DetectedPet, PET_DIMS, PETS_MODEL, PetsRecord};
use image::RgbImage;

pub use detect::{Detection, DetectorOutput};

/// The ImageNet mean and deviation (RGB, 0-1) both models were trained with.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DEVIATION: [f32; 3] = [0.229, 0.224, 0.225];

/// The two models, behind a trait so the pipeline is testable without ONNX Runtime.
pub trait PetModels {
    /// Runs RF-DETR on a `[1, 3, 384, 384]` tensor ([`detect::input_tensor`]).
    fn detect(&mut self, input: Vec<f32>) -> Result<DetectorOutput>;
    /// Runs the identifier on one animal (`[1, 3, 224, 224]`, [`identify::input_tensor`]); returns `PET_DIMS` values.
    fn embed(&mut self, input: Vec<f32>) -> Result<Vec<f32>>;
}

/// The cats and dogs of `image`, largest first, as the engine stores them.
pub fn analyze(models: &mut dyn PetModels, image: &RgbImage) -> Result<PetsRecord> {
    let output = models.detect(detect::input_tensor(image))?;
    let detections = detect::decode(&output, image.width(), image.height())?;
    let mut items = Vec::with_capacity(detections.len());
    for detection in detections {
        let raw = models.embed(identify::input_tensor(image, &detection.corners))?;
        if raw.len() != PET_DIMS {
            bail!("unexpected pet identifier output length {}", raw.len());
        }
        let [x0, y0, x1, y1] = detection.corners;
        items.push(DetectedPet {
            bbox: [x0, y0, x1 - x0, y1 - y0].map(|v| v as f32),
            kind: detection.kind,
            score: detection.score,
            vector: crate::normalize(&raw),
        });
    }
    Ok(PetsRecord {
        model: PETS_MODEL.to_string(),
        items,
    })
}

/// `image` as a `[3, height, width]` tensor: RGB scaled to 0-1, then normalized with [`MEAN`] and [`DEVIATION`].
fn normalized_chw(image: &RgbImage) -> Vec<f32> {
    let plane = image.width() as usize * image.height() as usize;
    let mut tensor = vec![0f32; 3 * plane];
    for (i, pixel) in image.pixels().enumerate() {
        for (ch, value) in pixel.0.iter().enumerate() {
            tensor[ch * plane + i] = (f32::from(*value) / 255.0 - MEAN[ch]) / DEVIATION[ch];
        }
    }
    tensor
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use bento_domain::people::PetKind;

    /// Answers every photo with the same boxes (`cxcywh` fractions) and counts the animals embedded.
    pub(crate) struct FakePets {
        pub(crate) boxes: Vec<(PetKind, [f32; 4])>,
        pub(crate) embedded: usize,
    }

    impl PetModels for FakePets {
        fn detect(&mut self, input: Vec<f32>) -> Result<DetectorOutput> {
            assert_eq!(
                input.len(),
                3 * detect::INPUT_SIDE as usize * detect::INPUT_SIDE as usize
            );
            let animals: Vec<_> = self.boxes.iter().map(|(kind, bbox)| (*kind, 3.0, *bbox)).collect();
            Ok(detect::testing::output(&animals))
        }

        fn embed(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
            assert_eq!(
                input.len(),
                3 * identify::INPUT_SIDE as usize * identify::INPUT_SIDE as usize
            );
            self.embedded += 1;
            Ok(vec![2.0; PET_DIMS])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakePets;
    use super::*;
    use bento_domain::people::PetKind;

    #[test]
    fn records_every_animal_with_a_unit_vector() {
        let mut models = FakePets {
            boxes: vec![
                (PetKind::Cat, [0.125, 0.25, 0.25, 0.5]),
                (PetKind::Dog, [0.75, 0.5, 0.5, 1.0]),
            ],
            embedded: 0,
        };
        let record = analyze(&mut models, &RgbImage::new(800, 400)).unwrap();
        assert_eq!(record.model, PETS_MODEL);
        assert_eq!(models.embedded, 2);
        assert_eq!(record.items[0].kind, PetKind::Dog);
        assert_eq!(record.items[0].bbox, [0.5, 0.0, 0.5, 1.0]);
        assert_eq!(record.items[1].kind, PetKind::Cat);
        assert_eq!(record.items[1].bbox, [0.0, 0.0, 0.25, 0.5]);
        for pet in &record.items {
            let norm: f32 = pet.vector.iter().map(|v| v * v).sum();
            assert_eq!(pet.vector.len(), PET_DIMS);
            assert!((norm - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn a_wrong_vector_length_is_an_error() {
        struct Short(FakePets);
        impl PetModels for Short {
            fn detect(&mut self, input: Vec<f32>) -> Result<DetectorOutput> {
                self.0.detect(input)
            }
            fn embed(&mut self, _input: Vec<f32>) -> Result<Vec<f32>> {
                Ok(vec![1.0; 3])
            }
        }
        let mut models = Short(FakePets {
            boxes: vec![(PetKind::Dog, [0.5, 0.5, 0.5, 0.5])],
            embedded: 0,
        });
        assert!(analyze(&mut models, &RgbImage::new(400, 400)).is_err());
    }

    #[test]
    fn tensors_are_planar_rgb_normalized_like_imagenet() {
        let mut image = RgbImage::new(2, 1);
        image.put_pixel(1, 0, image::Rgb([255, 0, 255]));
        let tensor = normalized_chw(&image);
        let expected: [f32; 6] = [
            (0.0 - 0.485) / 0.229,
            (1.0 - 0.485) / 0.229,
            (0.0 - 0.456) / 0.224,
            (0.0 - 0.456) / 0.224,
            (0.0 - 0.406) / 0.225,
            (1.0 - 0.406) / 0.225,
        ];
        assert_eq!(tensor.len(), expected.len());
        for (value, expected) in tensor.iter().zip(expected) {
            assert!((value - expected).abs() < 1e-5, "{value} {expected}");
        }
    }
}
