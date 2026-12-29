//! YuNet and SFace through ONNX Runtime, loaded at run time (`ort` with `load-dynamic`), as in `bento-ocr`.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use ort::logging::LogLevel;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;

use crate::align::FACE_SIZE;
use crate::detect::{STRIDES, StrideOutput};
use crate::{EMBEDDING_DIMS, FaceModels};

/// Directory holding the two models; defaults to `<executable dir>/models`.
pub const MODELS_DIR_ENV: &str = "BENTO_FACES_MODELS_DIR";
/// Path of the ONNX Runtime shared library; defaults to the one next to the executable or in the models directory.
pub const ONNXRUNTIME_ENV: &str = "BENTO_FACES_ONNXRUNTIME";

/// OpenCV Zoo files: YuNet (MIT) and SFace (Apache-2.0).
pub const DET_MODEL: &str = "face_detection_yunet_2026may.onnx";
pub const REC_MODEL: &str = "face_recognition_sface_2021dec.onnx";

const MAX_THREADS: usize = 4;

fn ort_error(error: impl Display) -> anyhow::Error {
    anyhow!("ONNX Runtime: {error}")
}

fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub struct OnnxFaceModels {
    det: Session,
    rec: Session,
}

impl OnnxFaceModels {
    /// Loads ONNX Runtime and both models from the environment overrides or the executable's folder.
    pub fn load_default() -> Result<Self> {
        let models_dir = match env_path(MODELS_DIR_ENV) {
            Some(dir) => dir,
            None => executable_dir()
                .context("cannot locate the bento-faces executable")?
                .join("models"),
        };
        let library = match env_path(ONNXRUNTIME_ENV) {
            Some(path) => path,
            None => executable_dir()
                .into_iter()
                .chain([models_dir.clone()])
                .map(|dir| dir.join(bento_ocr::onnx::ONNXRUNTIME_LIBRARY))
                .find(|path| path.is_file())
                .ok_or_else(|| anyhow!("{} not found", bento_ocr::onnx::ONNXRUNTIME_LIBRARY))?,
        };
        Self::load(&library, &models_dir)
    }

    pub fn load(library: &Path, models_dir: &Path) -> Result<Self> {
        for name in [DET_MODEL, REC_MODEL] {
            if !models_dir.join(name).is_file() {
                bail!("face model {name} not found in {}", models_dir.display());
            }
        }
        let environment = ort::init_from(library)
            .map_err(ort_error)?
            .with_name("bento-faces")
            .build()
            .map_err(ort_error)?;
        let threads = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(MAX_THREADS);
        let open = |name: &str| -> Result<Session> {
            Session::builder(&environment)
                .map_err(ort_error)?
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(ort_error)?
                .with_intra_threads(threads)
                .map_err(ort_error)?
                // Two sessions run one after the other: an idle pool that keeps spinning steals the other's cores.
                .with_intra_op_spinning(false)
                .map_err(ort_error)?
                .with_log_level(LogLevel::Fatal)
                .map_err(ort_error)?
                .commit_from_file(models_dir.join(name))
                .map_err(|error| anyhow!("cannot load {name}: {error}"))
        };
        Ok(Self {
            det: open(DET_MODEL)?,
            rec: open(REC_MODEL)?,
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
