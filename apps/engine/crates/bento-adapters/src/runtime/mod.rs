//! Port of `bento/adapters/runtime/`: the local embedding server, optional runtime addons, the desktop power
//! state and the tiny local HTTP client.
pub mod addon_manager;
pub mod llama_server_process;
pub mod local_http;
pub mod power_state;

pub use llama_server_process::{
    ExternalEmbeddingServer, LlamaServerError, LlamaServerProcess, resolve_llama_server_binary,
};
