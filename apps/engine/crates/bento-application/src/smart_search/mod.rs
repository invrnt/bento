//! Port of `bento/application/smart_search/` (the Python `__init__.py` is empty).
//!
//! `activation`: activate/pause/resume/retry/cancel/remove/status/update and the `model_download` job;
//! `runtime`: the worker-owned embedding server for the active space; `reembed`: blue/green space migration.
//! Design: `docs/design/smart-search.md`; contract: `docs/api/smart-search-contract.md`.

pub mod activation;
pub mod reembed;
pub mod runtime;
