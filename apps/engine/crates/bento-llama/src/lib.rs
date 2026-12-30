//! In-process llama.cpp embedder for one short text at a time: Android embeds the search query on the phone and
//! compares it with the vectors the desktop published (docs/design/smart-search.md §Android). Desktop keeps using
//! llama-server; this crate only links llama.cpp when built with `BENTO_LLAMA_DIR` (see `build.rs`).
//!
//! The only `unsafe` in the workspace besides `bento-ffi`: four calls into the C shim in `shim/bento_llama.cpp`.

#![allow(unsafe_code)]

use std::path::Path;

/// Options for `Embedder::load`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadOptions {
    pub threads: i32,
    /// Context in tokens; longer texts keep their first `context` tokens.
    pub context: u32,
    /// Repack the weights into CPU-friendly copies: faster, but the copy is anonymous memory the system cannot
    /// reclaim. Off on phones, so the weights stay file-backed (mmap) and evictable.
    pub repack: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            threads: 4,
            context: 512,
            repack: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LlamaError {
    #[error("llama.cpp is not part of this build")]
    Unavailable,
    #[error("this CPU cannot run the embedding model")]
    UnsupportedCpu,
    #[error("{0}")]
    Load(String),
    #[error("embedding failed (code {0})")]
    Embed(i32),
}

/// Whether llama.cpp is linked into this build.
pub fn is_linked() -> bool {
    cfg!(bento_llama)
}

/// Whether this CPU can run the build: arm64 libraries target armv8.2-a+dotprod.
pub fn cpu_supported() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("dotprod")
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        true
    }
}

/// One loaded model. Not `Sync`: callers serialise `embed` (one context, one sequence).
pub struct Embedder {
    inner: imp::Handle,
}

impl Embedder {
    pub fn load(path: &Path, options: LoadOptions) -> Result<Self, LlamaError> {
        if !is_linked() {
            return Err(LlamaError::Unavailable);
        }
        if !cpu_supported() {
            return Err(LlamaError::UnsupportedCpu);
        }
        Ok(Self {
            inner: imp::Handle::open(path, options)?,
        })
    }

    /// The model's output dimensions.
    pub fn dims(&self) -> usize {
        self.inner.dims()
    }

    /// The pooled (mean) embedding of `text`, not normalised.
    pub fn embed(&mut self, text: &str) -> Result<Vec<f32>, LlamaError> {
        self.inner.embed(text)
    }
}

#[cfg(bento_llama)]
mod imp {
    use std::ffi::{CString, c_char};
    use std::path::Path;
    use std::ptr::NonNull;

    use super::{LlamaError, LoadOptions};

    #[repr(C)]
    struct Raw {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        fn bento_llama_open(
            path: *const c_char,
            n_threads: i32,
            n_ctx: u32,
            repack: bool,
            err: *mut c_char,
            err_len: usize,
        ) -> *mut Raw;
        fn bento_llama_dims(handle: *const Raw) -> i32;
        fn bento_llama_embed(
            handle: *mut Raw,
            text: *const c_char,
            text_len: usize,
            out: *mut f32,
            out_len: usize,
        ) -> i32;
        fn bento_llama_close(handle: *mut Raw);
    }

    pub struct Handle {
        raw: NonNull<Raw>,
        dims: usize,
    }

    // The handle owns its model and context; nothing else points at them. `&mut self` serialises use.
    unsafe impl Send for Handle {}

    impl Handle {
        pub fn open(path: &Path, options: LoadOptions) -> Result<Self, LlamaError> {
            let path = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| LlamaError::Load("the model path is not valid".into()))?;
            let mut err = vec![0 as c_char; 256];
            // SAFETY: valid NUL-terminated path, a writable error buffer of the given length.
            let raw = unsafe {
                bento_llama_open(
                    path.as_ptr(),
                    options.threads.max(1),
                    options.context.max(8),
                    options.repack,
                    err.as_mut_ptr(),
                    err.len(),
                )
            };
            let Some(raw) = NonNull::new(raw) else {
                let bytes: Vec<u8> = err
                    .iter()
                    .take_while(|byte| **byte != 0)
                    .map(|byte| *byte as u8)
                    .collect();
                return Err(LlamaError::Load(String::from_utf8_lossy(&bytes).into_owned()));
            };
            // SAFETY: `raw` is a live handle from `bento_llama_open`.
            let dims = unsafe { bento_llama_dims(raw.as_ptr()) }.max(0) as usize;
            Ok(Self { raw, dims })
        }

        pub fn dims(&self) -> usize {
            self.dims
        }

        pub fn embed(&mut self, text: &str) -> Result<Vec<f32>, LlamaError> {
            let mut out = vec![0f32; self.dims];
            // SAFETY: live handle; `text` is valid for `len` bytes; `out` holds `dims` floats.
            let written = unsafe {
                bento_llama_embed(
                    self.raw.as_ptr(),
                    text.as_ptr().cast(),
                    text.len(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            if written < 0 {
                return Err(LlamaError::Embed(written));
            }
            out.truncate(written as usize);
            Ok(out)
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle is live and dropped once.
            unsafe { bento_llama_close(self.raw.as_ptr()) };
        }
    }
}

#[cfg(not(bento_llama))]
mod imp {
    use std::path::Path;

    use super::{LlamaError, LoadOptions};

    pub struct Handle;

    impl Handle {
        pub fn open(_path: &Path, _options: LoadOptions) -> Result<Self, LlamaError> {
            Err(LlamaError::Unavailable)
        }

        pub fn dims(&self) -> usize {
            0
        }

        pub fn embed(&mut self, _text: &str) -> Result<Vec<f32>, LlamaError> {
            Err(LlamaError::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_without_llama_reports_unavailable() {
        if is_linked() {
            return;
        }
        let error = Embedder::load(Path::new("/nonexistent.gguf"), LoadOptions::default()).err();
        assert_eq!(error, Some(LlamaError::Unavailable));
    }

    #[test]
    fn a_missing_model_is_a_load_error_when_linked() {
        if !is_linked() {
            return;
        }
        let error = Embedder::load(Path::new("/nonexistent/model.gguf"), LoadOptions::default()).err();
        assert!(matches!(error, Some(LlamaError::Load(_))), "{error:?}");
    }

    /// Opt-in: `BENTO_LLAMA_DIR=... BENTO_LLAMA_TEST_MODEL=<EmbeddingGemma 2 Q8_0 gguf> cargo test -p bento-llama`.
    #[test]
    fn real_model_embeds_a_query_when_configured() {
        let Some(model) = std::env::var_os("BENTO_LLAMA_TEST_MODEL") else {
            return;
        };
        let mut embedder = Embedder::load(Path::new(&model), LoadOptions::default()).expect("load");
        let vector = embedder
            .embed("task: search result | query: playa al atardecer")
            .expect("embed");
        assert_eq!(vector.len(), embedder.dims());
        assert!(vector.iter().all(|value| value.is_finite()));
        assert!(vector.iter().any(|value| *value != 0.0));
    }
}
