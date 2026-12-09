//! The process-wide PDFium binding shared by PDF thumbnails, OCR page rendering and PDF text layers.
//!
//! `pdfium-render` keeps its bindings in one process-global slot, so there is exactly one loader: a second
//! `bind_to_library` after `Pdfium::new` fails with `PdfiumLibraryBindingsAlreadyInitialized`.
//!
//! Search order: the directory of the running executable (symlinks resolved, then the unresolved directory), the
//! `BENTO_PDFIUM_LIBRARY` override (a library file or a directory holding one), then the system library path. Every
//! candidate is resolved from absolute paths, never from the working directory (Electron spawns the sidecar from
//! elsewhere). `pdfium-render` binds every function of its PDFium API version eagerly, so a library from an older
//! PDFium build fails with `undefined symbol` and counts as unavailable; the warning says so.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use once_cell::sync::OnceCell;
use pdfium_render::prelude::{Pdfium, PdfiumError, PdfiumLibraryBindings};

/// Environment override: a PDFium shared library file, or a directory that contains `libpdfium.so` /
/// `libpdfium.dylib` / `pdfium.dll`. Also read by `scripts/build-engine.sh` to bundle a library.
pub const PDFIUM_LIBRARY_ENV: &str = "BENTO_PDFIUM_LIBRARY";

/// Where the library is looked for, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PdfiumCandidate {
    /// An explicit file path, loaded as is.
    Path(PathBuf),
    /// The platform library name resolved by the dynamic loader's search path.
    System,
}

impl std::fmt::Display for PdfiumCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(f, "{}", path.display()),
            Self::System => write!(
                f,
                "system library path ({})",
                Pdfium::pdfium_platform_library_name().to_string_lossy()
            ),
        }
    }
}

/// The candidates for an executable at `exe` and an optional `BENTO_PDFIUM_LIBRARY` value, without touching the
/// working directory. Relative paths in `exe` or the override are ignored (they would depend on the cwd).
pub fn pdfium_candidates(exe: Option<&Path>, override_value: Option<OsString>) -> Vec<PdfiumCandidate> {
    let mut candidates: Vec<PdfiumCandidate> = Vec::new();
    let mut push = |candidate: PdfiumCandidate| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(exe) = exe.filter(|exe| exe.is_absolute()) {
        if let Some(dir) = std::fs::canonicalize(exe).ok().as_deref().and_then(Path::parent) {
            push(PdfiumCandidate::Path(Pdfium::pdfium_platform_library_name_at_path(dir)));
        }
        if let Some(dir) = exe.parent() {
            push(PdfiumCandidate::Path(Pdfium::pdfium_platform_library_name_at_path(dir)));
        }
    }
    if let Some(value) = override_value.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            push(PdfiumCandidate::Path(if path.is_dir() {
                Pdfium::pdfium_platform_library_name_at_path(&path)
            } else {
                path
            }));
        }
    }
    push(PdfiumCandidate::System);
    candidates
}

/// Binds one candidate. A missing file is reported without asking the loader.
pub fn bind_candidate(candidate: &PdfiumCandidate) -> Result<Box<dyn PdfiumLibraryBindings>, String> {
    match candidate {
        PdfiumCandidate::Path(path) if !path.is_file() => Err(NOT_FOUND.to_string()),
        PdfiumCandidate::Path(path) => Pdfium::bind_to_library(path).map_err(|error| describe(&error)),
        PdfiumCandidate::System => Pdfium::bind_to_system_library().map_err(|error| describe(&error)),
    }
}

/// The loader error with its source chain (libloading's `DlSym` displays only "dlsym failed"; the missing symbol
/// is in its source).
fn describe(error: &PdfiumError) -> String {
    match error {
        PdfiumError::LoadLibraryError(inner) => {
            let mut text = inner.to_string();
            let mut source = std::error::Error::source(inner);
            while let Some(cause) = source {
                text.push_str(": ");
                text.push_str(&cause.to_string());
                source = cause.source();
            }
            text
        }
        other => format!("{other:?}"),
    }
}

/// True when a library file exists but does not bind: typically an older PDFium build missing functions
/// `pdfium-render` binds (`undefined symbol`), or a wrong-architecture file. A plain missing file is not.
fn is_incompatible(reason: &str) -> bool {
    reason != NOT_FOUND && !reason.contains("cannot open shared object file") && !reason.contains("image not found")
}

const NOT_FOUND: &str = "not found";

/// Tries the candidates in order; the first that binds wins. Also returns `(candidate, reason)` for each failure.
pub fn load_pdfium(candidates: &[PdfiumCandidate]) -> (Option<Box<dyn PdfiumLibraryBindings>>, Vec<(String, String)>) {
    let mut failures = Vec::new();
    for candidate in candidates {
        match bind_candidate(candidate) {
            Ok(bindings) => {
                tracing::debug!(library = %candidate, "PDFium library loaded");
                return (Some(bindings), failures);
            }
            Err(reason) => {
                tracing::debug!(library = %candidate, %reason, "PDFium library candidate skipped");
                failures.push((candidate.to_string(), reason));
            }
        }
    }
    (None, failures)
}

/// The process-wide pdfium binding, loaded once (see the module docs for the search order). `None` when no
/// candidate binds: PDF thumbnails, OCR and text layers then fail as unavailable.
pub fn pdfium() -> Option<&'static Pdfium> {
    static PDFIUM: OnceCell<Option<Pdfium>> = OnceCell::new();
    PDFIUM
        .get_or_init(|| {
            let exe = std::env::current_exe().ok();
            let candidates = pdfium_candidates(exe.as_deref(), std::env::var_os(PDFIUM_LIBRARY_ENV));
            let (bindings, failures) = load_pdfium(&candidates);
            match bindings {
                Some(bindings) => Some(Pdfium::new(bindings)),
                None => {
                    let tried = failures
                        .iter()
                        .map(|(candidate, reason)| format!("{candidate}: {reason}"))
                        .collect::<Vec<_>>();
                    if failures.iter().any(|(_, reason)| is_incompatible(reason)) {
                        tracing::warn!(
                            tried = %tried.join("; "),
                            "incompatible PDFium version: a PDFium library was found but could not be bound (an \
                             older build lacks functions pdfium-render binds); PDF previews, OCR and text layers \
                             are unavailable"
                        );
                    } else {
                        tracing::warn!(
                            tried = %tried.join("; "),
                            "PDFium library not found next to the executable, in {PDFIUM_LIBRARY_ENV} or on the system \
                             library path; PDF previews, OCR and text layers are unavailable"
                        );
                    }
                    None
                }
            }
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(dir: &Path) -> PdfiumCandidate {
        PdfiumCandidate::Path(Pdfium::pdfium_platform_library_name_at_path(dir))
    }

    #[test]
    fn executable_directory_then_override_then_system() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let exe = root.join("bento-sidecar");
        std::fs::write(&exe, b"").unwrap();
        let override_file = root.join("custom").join("libpdfium-custom.so");
        let candidates = pdfium_candidates(Some(&exe), Some(override_file.clone().into_os_string()));
        assert_eq!(
            candidates,
            vec![
                lib(&root),
                PdfiumCandidate::Path(override_file),
                PdfiumCandidate::System
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_executable_looks_in_the_real_directory_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("opt")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let real = root.join("opt").join("bento-sidecar");
        std::fs::write(&real, b"").unwrap();
        let link = root.join("bin").join("bento-sidecar");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let candidates = pdfium_candidates(Some(&link), None);
        assert_eq!(
            candidates,
            vec![lib(&root.join("opt")), lib(&root.join("bin")), PdfiumCandidate::System]
        );
    }

    #[test]
    fn a_directory_override_names_the_platform_library_and_relative_paths_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(
            pdfium_candidates(None, Some(root.clone().into_os_string())),
            vec![lib(&root), PdfiumCandidate::System]
        );
        assert_eq!(
            pdfium_candidates(Some(Path::new("bento-sidecar")), Some(OsString::from("libpdfium.so"))),
            vec![PdfiumCandidate::System]
        );
    }

    #[test]
    fn a_missing_library_is_reported_per_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = lib(dir.path());
        let (bindings, failures) = load_pdfium(std::slice::from_ref(&candidate));
        assert!(bindings.is_none());
        assert_eq!(failures, vec![(candidate.to_string(), "not found".to_string())]);
    }

    #[test]
    fn incompatible_libraries_are_told_apart_from_missing_files() {
        assert!(is_incompatible(
            "dlsym failed: /x/libpdfium.so: undefined symbol: FPDFText_GetTextObject"
        ));
        assert!(!is_incompatible("not found"));
        assert!(!is_incompatible(
            "libpdfium.so: cannot open shared object file: No such file or directory"
        ));
    }

    /// Diagnoses a real library: `BENTO_PDFIUM_PROBE=/path/libpdfium.so cargo test -p bento-adapters
    /// pdfium_library::tests::probe -- --ignored --nocapture`. Run alone: it binds outside the process-wide slot.
    #[test]
    #[ignore = "needs BENTO_PDFIUM_PROBE pointing at a PDFium shared library"]
    fn probe_a_library_file() {
        let Some(path) = std::env::var_os("BENTO_PDFIUM_PROBE") else {
            return;
        };
        let result = bind_candidate(&PdfiumCandidate::Path(PathBuf::from(&path)));
        println!(
            "{}: {:?}",
            PathBuf::from(&path).display(),
            result.as_ref().map(|_| "bound")
        );
        result.unwrap();
    }
}
