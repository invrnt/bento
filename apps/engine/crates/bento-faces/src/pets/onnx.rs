//! RF-DETR nano and the pet identifier through ONNX Runtime.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use ort::session::Session;
use ort::value::Tensor;

use super::{DetectorOutput, PetModels, detect, identify};
use crate::runtime::{Runtime, locate, ort_error};

/// Directory holding the two models; defaults to `<executable dir>/models`.
pub const MODELS_DIR_ENV: &str = "BENTO_PETS_MODELS_DIR";
/// Path of the ONNX Runtime shared library; defaults to the one next to the executable or in the models directory.
pub const ONNXRUNTIME_ENV: &str = "BENTO_PETS_ONNXRUNTIME";

/// RF-DETR nano (Roboflow, Apache-2.0) and AvitoTech's DINOv2-small for animal identification (Apache-2.0), 8-bit.
pub const DET_MODEL: &str = "pet_detection_rfdetr_nano_uint8.onnx";
pub const ID_MODEL: &str = "pet_identification_dinov2s_uint8.onnx";

pub struct OnnxPetModels {
    det: Session,
    id: Session,
}

impl OnnxPetModels {
    /// Loads ONNX Runtime and both models from the environment overrides or the executable's folder.
    pub fn load_default() -> Result<Self> {
        let (library, models_dir) = locate("bento-pets", MODELS_DIR_ENV, ONNXRUNTIME_ENV)?;
        Self::load(&library, &models_dir)
    }

    pub fn load(library: &Path, models_dir: &Path) -> Result<Self> {
        let runtime = Runtime::load("bento-pets", "pet", library, models_dir, &[DET_MODEL, ID_MODEL])?;
        Ok(Self {
            det: runtime.open(DET_MODEL)?,
            id: runtime.open(ID_MODEL)?,
        })
    }
}

/// Runs `session` on one `side × side` image (its only input, under the name the model gives it) and returns the shape
/// and values of each of `names`.
fn run<const N: usize>(
    session: &mut Session,
    side: u32,
    input: Vec<f32>,
    names: [&str; N],
) -> Result<Vec<(Vec<i64>, Vec<f32>)>> {
    let side = side as usize;
    let tensor = Tensor::from_array(([1usize, 3, side, side], input)).map_err(ort_error)?;
    let outputs = session.run(ort::inputs![tensor]).map_err(ort_error)?;
    let mut values = Vec::with_capacity(N);
    for name in names {
        let output = outputs
            .get(name)
            .ok_or_else(|| anyhow!("the model has no output {name}"))?;
        let (shape, data) = output.try_extract_tensor::<f32>().map_err(ort_error)?;
        values.push((shape.to_vec(), data.to_vec()));
    }
    Ok(values)
}

impl PetModels for OnnxPetModels {
    fn detect(&mut self, input: Vec<f32>) -> Result<DetectorOutput> {
        let mut outputs = run(&mut self.det, detect::INPUT_SIDE, input, ["logits", "pred_boxes"])?.into_iter();
        let (Some((shape, logits)), Some((_, boxes))) = (outputs.next(), outputs.next()) else {
            bail!("the detector answered without logits or boxes");
        };
        let [1, queries, classes] = shape[..] else {
            bail!("unexpected detector output shape {shape:?}");
        };
        if boxes.len() != queries as usize * 4 {
            bail!("unexpected detector boxes length {}", boxes.len());
        }
        Ok(DetectorOutput {
            logits,
            classes: classes as usize,
            boxes,
        })
    }

    fn embed(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        let outputs = run(&mut self.id, identify::INPUT_SIDE, input, ["e"])?;
        Ok(outputs.into_iter().flat_map(|(_, values)| values).collect())
    }
}
