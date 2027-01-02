//! YuNet and SFace through ONNX Runtime, loaded at run time (`ort` with `load-dynamic`), as in `bento-ocr`.

use std::path::Path;

use anyhow::Result;
use ort::session::Session;
use ort::value::Tensor;

use crate::align::FACE_SIZE;
use crate::detect::{STRIDES, StrideOutput};
use crate::runtime::{Runtime, locate, ort_error};
use crate::{EMBEDDING_DIMS, FaceModels};

/// Directory holding the two models; defaults to `<executable dir>/models`.
pub const MODELS_DIR_ENV: &str = "BENTO_FACES_MODELS_DIR";
/// Path of the ONNX Runtime shared library; defaults to the one next to the executable or in the models directory.
pub const ONNXRUNTIME_ENV: &str = "BENTO_FACES_ONNXRUNTIME";

/// OpenCV Zoo files: YuNet (MIT) and SFace (Apache-2.0).
pub const DET_MODEL: &str = "face_detection_yunet_2026may.onnx";
pub const REC_MODEL: &str = "face_recognition_sface_2021dec.onnx";

pub struct OnnxFaceModels {
    det: Session,
    rec: Session,
}

impl OnnxFaceModels {
    /// Loads ONNX Runtime and both models from the environment overrides or the executable's folder.
    pub fn load_default() -> Result<Self> {
        let (library, models_dir) = locate("bento-faces", MODELS_DIR_ENV, ONNXRUNTIME_ENV)?;
        Self::load(&library, &models_dir)
    }

    pub fn load(library: &Path, models_dir: &Path) -> Result<Self> {
        let runtime = Runtime::load("bento-faces", "face", library, models_dir, &[DET_MODEL, REC_MODEL])?;
        Ok(Self {
            det: runtime.open(DET_MODEL)?,
            rec: runtime.open(REC_MODEL)?,
        })
    }
}

impl FaceModels for OnnxFaceModels {
    fn detect(&mut self, input: Vec<f32>, height: usize, width: usize) -> Result<[StrideOutput; 3]> {
        let tensor = Tensor::from_array(([1usize, 3, height, width], input)).map_err(ort_error)?;
        let outputs = self.det.run(ort::inputs![tensor]).map_err(ort_error)?;
        let take = |name: String| -> Result<Vec<f32>> {
            let (_, data) = outputs[name.as_str()].try_extract_tensor::<f32>().map_err(ort_error)?;
            Ok(data.to_vec())
        };
        let mut result: [StrideOutput; 3] = Default::default();
        for (slot, stride) in result.iter_mut().zip(STRIDES) {
            *slot = StrideOutput {
                cls: take(format!("cls_{stride}"))?,
                obj: take(format!("obj_{stride}"))?,
                bbox: take(format!("bbox_{stride}"))?,
                kps: take(format!("kps_{stride}"))?,
            };
        }
        Ok(result)
    }

    fn embed(&mut self, input: Vec<f32>, count: usize) -> Result<Vec<f32>> {
        // The OpenCV Zoo export has a fixed batch of 1.
        let plane = 3 * FACE_SIZE * FACE_SIZE;
        let mut out = Vec::with_capacity(count * EMBEDDING_DIMS);
        for face in input.chunks_exact(plane).take(count) {
            let tensor = Tensor::from_array(([1usize, 3, FACE_SIZE, FACE_SIZE], face.to_vec())).map_err(ort_error)?;
            let outputs = self.rec.run(ort::inputs![tensor]).map_err(ort_error)?;
            let (_, data) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
            out.extend_from_slice(data);
        }
        Ok(out)
    }
}
