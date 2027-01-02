//! `bento-faces` and `bento-pets`: the helpers of the `faces` and `pets` runtime addons of People
//! (`docs/api/addons-contract.md`, `docs/research/face-models-2026.md`). Cats and dogs are in [`pets`]; the rest is
//! about faces.
//!
//! Pipeline: YuNet finds faces and five landmarks ([`detect`]), each face is aligned to the 112×112 ArcFace template
//! ([`align`]), SFace turns it into a 128-d unit vector, and average-linkage clustering on cosine distance groups the
//! vectors into people ([`cluster`]). The YuNet decoding follows OpenCV's `FaceDetectorYN` (Apache-2.0).

pub mod align;
pub mod cli;
pub mod cluster;
pub mod detect;
pub mod onnx;
pub mod pets;
mod runtime;

use std::time::{Duration, Instant};

use anyhow::Result;
use bento_ocr::image_ops::BgrImage;

pub use detect::{Face, StrideOutput};

/// SFace embedding size.
pub const EMBEDDING_DIMS: usize = 128;

/// The two models, behind a trait so the pipeline is testable without ONNX Runtime.
pub trait FaceModels {
    /// Runs YuNet on a `[1, 3, height, width]` BGR tensor (0-255) and returns the outputs of strides 8, 16 and 32.
    fn detect(&mut self, input: Vec<f32>, height: usize, width: usize) -> Result<[StrideOutput; 3]>;
    /// Runs SFace on `count` aligned faces (`[count, 3, 112, 112]`, RGB, 0-255); returns `count × 128` values.
    fn embed(&mut self, input: Vec<f32>, count: usize) -> Result<Vec<f32>>;
}

/// A detected face with its unit-length embedding.
#[derive(Debug, Clone)]
pub struct FaceEmbedding {
    pub face: Face,
    pub embedding: Vec<f32>,
}

/// Time spent in each step, accumulated over calls to [`analyze_timed`].
#[derive(Debug, Clone, Copy, Default)]
pub struct StepTimes {
    pub detect: Duration,
    pub embed: Duration,
}

/// The faces of one image: embedded ones, and those too small to recognize (detected but not embedded).
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    pub faces: Vec<FaceEmbedding>,
    pub small: Vec<Face>,
}

/// Detects every face in `image`, then aligns and embeds those whose shorter side is at least `min_face` pixels.
pub fn analyze(models: &mut dyn FaceModels, image: &BgrImage, score_threshold: f32, min_face: f32) -> Result<Analysis> {
    analyze_timed(models, image, score_threshold, min_face, &mut StepTimes::default())
}

/// [`analyze`], adding the time of detection and of alignment plus embedding to `times`.
pub fn analyze_timed(
    models: &mut dyn FaceModels,
    image: &BgrImage,
    score_threshold: f32,
    min_face: f32,
    times: &mut StepTimes,
) -> Result<Analysis> {
    let started = Instant::now();
    let mut input = detect::input_tensor(image);
    let tensor = std::mem::take(&mut input.tensor);
    let outputs = models.detect(tensor, input.height, input.width)?;
    let (faces, small): (Vec<Face>, Vec<Face>) =
        detect::decode(&outputs, &input, score_threshold, detect::NMS_THRESHOLD)
            .into_iter()
            .partition(|face| face.min_side() >= min_face);
    times.detect += started.elapsed();
    if faces.is_empty() {
        return Ok(Analysis {
            faces: Vec::new(),
            small,
        });
    }
    let started = Instant::now();
    let plane = align::FACE_SIZE * align::FACE_SIZE;
    let mut input = vec![0f32; faces.len() * 3 * plane];
    for (i, face) in faces.iter().enumerate() {
        let crop = align::align_face(image, &face.landmarks);
        align::write_rgb_chw(&crop, &mut input[i * 3 * plane..(i + 1) * 3 * plane]);
    }
    let raw = models.embed(input, faces.len())?;
    times.embed += started.elapsed();
    if raw.len() != faces.len() * EMBEDDING_DIMS {
        anyhow::bail!("unexpected SFace output length {}", raw.len());
    }
    let faces = faces
        .into_iter()
        .zip(raw.as_chunks::<EMBEDDING_DIMS>().0)
        .map(|(face, values)| FaceEmbedding {
            face,
            embedding: normalize(values),
        })
        .collect();
    Ok(Analysis { faces, small })
}

/// `values / ‖values‖`, or zeros for a zero vector.
pub fn normalize(values: &[f32]) -> Vec<f32> {
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 {
        return vec![0.0; values.len()];
    }
    values.iter().map(|v| v / norm).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::STRIDES;

    /// One 32 px face and one 128 px face at stride 32 of a 640×640 input; embeddings count the calls.
    struct TwoFaces {
        embedded: usize,
    }

    impl FaceModels for TwoFaces {
        fn detect(&mut self, _input: Vec<f32>, height: usize, width: usize) -> Result<[StrideOutput; 3]> {
            let mut outputs: [StrideOutput; 3] = STRIDES.map(|stride| {
                let cells = (height / stride) * (width / stride);
                StrideOutput {
                    cls: vec![0.0; cells],
                    obj: vec![0.0; cells],
                    bbox: vec![0.0; cells * 4],
                    kps: vec![0.0; cells * 10],
                }
            });
            for (idx, log_size) in [(0usize, 0.0f32), (210, 4f32.ln())] {
                outputs[2].cls[idx] = 1.0;
                outputs[2].obj[idx] = 1.0;
                outputs[2].bbox[idx * 4 + 2] = log_size;
                outputs[2].bbox[idx * 4 + 3] = log_size;
            }
            Ok(outputs)
        }

        fn embed(&mut self, _input: Vec<f32>, count: usize) -> Result<Vec<f32>> {
            self.embedded += count;
            Ok(vec![2.0; count * EMBEDDING_DIMS])
        }
    }

    #[test]
    fn embeds_only_faces_above_the_minimum_size() {
        let mut models = TwoFaces { embedded: 0 };
        let image = BgrImage::new(640, 640);
        let analysis = analyze(&mut models, &image, 0.6, 64.0).unwrap();
        assert_eq!((analysis.faces.len(), analysis.small.len(), models.embedded), (1, 1, 1));
        assert_eq!(analysis.faces[0].face.bbox[2], 128.0);
        let norm: f32 = analysis.faces[0].embedding.iter().map(|v| v * v).sum();
        assert!((norm - 1.0).abs() < 1e-5);
        assert_eq!(analyze(&mut models, &image, 0.6, 0.0).unwrap().faces.len(), 2);
    }
}
