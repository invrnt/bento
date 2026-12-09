//! `bento-ocr`: the desktop OCR addon. A Rust port of the RapidOCR 3.9 pipeline (PaddleOCR detection, angle
//! classification and recognition models run through ONNX Runtime) behind the command-line contract of the former
//! RapidOCR helper, so `bento_adapters::ocr::rapid::RapidOCRAdapter` drives it unchanged. See [`cli`].
//!
//! The pre- and post-processing follow RapidOCR (Copyright RapidAI, Apache-2.0, https://github.com/RapidAI/RapidOCR),
//! itself derived from PaddleOCR (Copyright PaddlePaddle Authors, Apache-2.0).

pub mod cli;
pub mod det;
pub mod geometry;
pub mod image_ops;
pub mod onnx;
pub mod pipeline;
pub mod recognition;

use std::path::Path;

use anyhow::Result;

/// Loads ONNX Runtime and the models from the addon layout (or `BENTO_OCR_MODELS_DIR` / `BENTO_OCR_ONNXRUNTIME`).
pub fn load_default_models() -> Result<onnx::OnnxModels> {
    let models_dir = onnx::models_dir()?;
    let library = onnx::onnxruntime_library(&models_dir)?;
    onnx::OnnxModels::load(&library, &models_dir)
}

/// Reads the text of `image` with already loaded models (the image goes through Bento's decoder allowlist).
pub fn read_image(models: &mut dyn pipeline::Models, image: &Path) -> Result<Vec<pipeline::Line>> {
    let decoded =
        bento_adapters::ocr::image_input::load_ocr_image(image).map_err(|error| anyhow::anyhow!(error.message))?;
    pipeline::run(models, &image_ops::BgrImage::from_dynamic(&decoded))
}
