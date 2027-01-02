//! ONNX Runtime, loaded at run time (`ort` with `load-dynamic`), and where each helper finds it and its models.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use bento_ocr::onnx::ONNXRUNTIME_LIBRARY;
use ort::environment::Environment;
use ort::logging::LogLevel;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

const MAX_THREADS: usize = 4;

pub(crate) fn ort_error(error: impl Display) -> anyhow::Error {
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

/// The ONNX Runtime library and the models directory of `binary`, from the two environment overrides or the
/// executable's folder (the addon layout).
pub(crate) fn locate(binary: &str, models_env: &str, library_env: &str) -> Result<(PathBuf, PathBuf)> {
    let models_dir = match env_path(models_env) {
        Some(dir) => dir,
        None => executable_dir()
            .with_context(|| format!("cannot locate the {binary} executable"))?
            .join("models"),
    };
    let library = match env_path(library_env) {
        Some(path) => path,
        None => executable_dir()
            .into_iter()
            .chain([models_dir.clone()])
            .map(|dir| dir.join(ONNXRUNTIME_LIBRARY))
            .find(|path| path.is_file())
            .ok_or_else(|| anyhow!("{ONNXRUNTIME_LIBRARY} not found"))?,
    };
    Ok((library, models_dir))
}

/// The loaded ONNX Runtime, ready to open the models of one helper.
pub(crate) struct Runtime {
    environment: Environment,
    models_dir: PathBuf,
    threads: usize,
}

impl Runtime {
    /// Checks that every one of `models` (`kind` names them in the error) is in `models_dir`, then loads `library`.
    /// Once per process.
    pub(crate) fn load(binary: &str, kind: &str, library: &Path, models_dir: &Path, models: &[&str]) -> Result<Self> {
        for name in models {
            if !models_dir.join(name).is_file() {
                bail!("{kind} model {name} not found in {}", models_dir.display());
            }
        }
        let environment = ort::init_from(library)
            .map_err(ort_error)?
            .with_name(binary)
            .build()
            .map_err(ort_error)?;
        let threads = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(MAX_THREADS);
        Ok(Self {
            environment,
            models_dir: models_dir.to_path_buf(),
            threads,
        })
    }

    pub(crate) fn open(&self, name: &str) -> Result<Session> {
        Session::builder(&self.environment)
            .map_err(ort_error)?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(ort_error)?
            .with_intra_threads(self.threads)
            .map_err(ort_error)?
            // Two sessions run one after the other: an idle pool that keeps spinning steals the other's cores.
            .with_intra_op_spinning(false)
            .map_err(ort_error)?
            .with_log_level(LogLevel::Fatal)
            .map_err(ort_error)?
            .commit_from_file(self.models_dir.join(name))
            .map_err(|error| anyhow!("cannot load {name}: {error}"))
    }
}
