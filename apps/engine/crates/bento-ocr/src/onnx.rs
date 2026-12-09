//! The three PaddleOCR models through ONNX Runtime (`ort`, loaded at run time from the addon folder), and where
//! the models and the runtime library are found.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use ort::logging::LogLevel;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;

use crate::pipeline::Models;
use crate::recognition::{CLS_IMAGE_HEIGHT, CLS_IMAGE_WIDTH, REC_IMAGE_HEIGHT, ctc_alphabet, split_lines};

/// Directory holding the models (and, in development, the runtime library); overrides the addon layout.
pub const MODELS_DIR_ENV: &str = "BENTO_OCR_MODELS_DIR";
/// Path of the ONNX Runtime shared library; overrides the one next to the executable.
pub const ONNXRUNTIME_ENV: &str = "BENTO_OCR_ONNXRUNTIME";

/// RapidOCR 3.9.0 defaults: multilingual PP-OCRv6 small detector and recognizer, PP-OCR mobile v2.0 classifier.
pub const DET_MODEL: &str = "PP-OCRv6_det_small.onnx";
pub const CLS_MODEL: &str = "ch_ppocr_mobile_v2.0_cls_mobile.onnx";
pub const REC_MODEL: &str = "PP-OCRv6_rec_small.onnx";

/// Upper bound of ONNX Runtime intra-op threads (CPU-safe default; RapidOCR used every core).
const MAX_THREADS: usize = 4;

#[cfg(target_os = "windows")]
pub const ONNXRUNTIME_LIBRARY: &str = "onnxruntime.dll";
#[cfg(target_os = "macos")]
pub const ONNXRUNTIME_LIBRARY: &str = "libonnxruntime.dylib";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const ONNXRUNTIME_LIBRARY: &str = "libonnxruntime.so";

fn ort_error(error: impl Display) -> anyhow::Error {
    anyhow!("ONNX Runtime: {error}")
}

fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.canonicalize().ok().or(Some(path)))
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `BENTO_OCR_MODELS_DIR`, else `<executable dir>/models`, else the executable's directory.
pub fn models_dir() -> Result<PathBuf> {
    if let Some(dir) = env_path(MODELS_DIR_ENV) {
        return Ok(dir);
    }
    let exe_dir = executable_dir().context("cannot locate the bento-ocr executable")?;
    let nested = exe_dir.join("models");
    Ok(if nested.join(DET_MODEL).is_file() {
        nested
    } else {
        exe_dir
    })
}

/// `BENTO_OCR_ONNXRUNTIME`, else the library next to the executable, else in the models directory.
pub fn onnxruntime_library(models_dir: &Path) -> Result<PathBuf> {
    if let Some(path) = env_path(ONNXRUNTIME_ENV) {
        return Ok(path);
    }
    let candidates: Vec<PathBuf> = executable_dir()
        .into_iter()
        .chain([models_dir.to_path_buf()])
        .map(|dir| dir.join(ONNXRUNTIME_LIBRARY))
        .collect();
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .ok_or_else(|| anyhow!("{ONNXRUNTIME_LIBRARY} not found next to bento-ocr"))
}

pub struct OnnxModels {
    det: Session,
    cls: Session,
    rec: Session,
    alphabet: Vec<String>,
}

impl OnnxModels {
    /// Loads ONNX Runtime from `library` and the three models from `models_dir`. Once per process.
    pub fn load(library: &Path, models_dir: &Path) -> Result<Self> {
        for name in [DET_MODEL, CLS_MODEL, REC_MODEL] {
            if !models_dir.join(name).is_file() {
                bail!("OCR model {name} not found in {}", models_dir.display());
            }
        }
        let environment = ort::init_from(library)
            .map_err(ort_error)?
            .with_name("bento-ocr")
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
                .with_log_level(LogLevel::Fatal)
                .map_err(ort_error)?
                .commit_from_file(models_dir.join(name))
                .map_err(|error| anyhow!("cannot load {name}: {error}"))
        };
        let det = open(DET_MODEL)?;
        let cls = open(CLS_MODEL)?;
        let rec = open(REC_MODEL)?;
        let characters = rec
            .metadata()
            .map_err(ort_error)?
            .custom("character")
            .ok_or_else(|| anyhow!("{REC_MODEL} has no character list in its metadata"))?;
        let alphabet = ctc_alphabet(split_lines(&characters));
        Ok(Self {
            det,
            cls,
            rec,
            alphabet,
        })
    }
}

fn run_session(session: &mut Session, shape: [usize; 4], input: Vec<f32>) -> Result<(Vec<i64>, Vec<f32>)> {
    let tensor = Tensor::from_array((shape, input)).map_err(ort_error)?;
    let outputs = session.run(ort::inputs![tensor]).map_err(ort_error)?;
    let (out_shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
    Ok((out_shape.to_vec(), data.to_vec()))
}

impl Models for OnnxModels {
    fn detect(&mut self, input: Vec<f32>, height: usize, width: usize) -> Result<Vec<f32>> {
        let (shape, data) = run_session(&mut self.det, [1, 3, height, width], input)?;
        let expected = height * width;
        if data.len() < expected {
            bail!("unexpected detector output shape {shape:?}");
        }
        // `[1, 1, H, W]`: the first channel is the probability map.
        Ok(data[..expected].to_vec())
    }

    fn classify(&mut self, input: Vec<f32>, count: usize) -> Result<Vec<f32>> {
        let (_, data) = run_session(&mut self.cls, [count, 3, CLS_IMAGE_HEIGHT, CLS_IMAGE_WIDTH], input)?;
        Ok(data)
    }

    fn recognize(&mut self, input: Vec<f32>, count: usize, width: usize) -> Result<(Vec<f32>, usize, usize)> {
        let (shape, data) = run_session(&mut self.rec, [count, 3, REC_IMAGE_HEIGHT, width], input)?;
        let [_, steps, classes] = shape[..] else {
            bail!("unexpected recognizer output shape {shape:?}");
        };
        Ok((data, steps as usize, classes as usize))
    }

    fn alphabet(&self) -> &[String] {
        &self.alphabet
    }
}
