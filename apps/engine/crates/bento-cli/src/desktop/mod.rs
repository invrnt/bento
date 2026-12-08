//! Port of `bento/interfaces/desktop/`: the sidecar launcher the desktop host (and the CLI daemon) runs, the
//! desktop request gate, and the desktop-only readiness route.
pub mod __main__;
pub mod launcher;
pub mod routes;
pub mod security;
