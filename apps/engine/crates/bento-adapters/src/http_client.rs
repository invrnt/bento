//! The one place the engine starts an HTTP client.
//!
//! reqwest's rustls backend verifies certificates with `rustls-platform-verifier`, which on Android has to be handed
//! the JVM and the application context through JNI before the first handshake; without that it aborts the process
//! (`Expect rustls-platform-verifier to be initialized`, Bento 0.8.0). The engine runs inside the app through uniffi
//! and never gets a JNI environment, so on Android every client trusts the bundled Mozilla roots
//! (`webpki-root-certs`), like the relay's WebSocket already does through `tokio-tungstenite`. Desktop keeps the
//! system verifier.

/// `reqwest::Client::builder()` with the roots this platform can use. Every engine client starts here.
pub fn client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(android::roots());
    builder
}

#[cfg(any(target_os = "android", test))]
mod android {
    use std::sync::OnceLock;

    /// The Mozilla roots as reqwest certificates, parsed once per process.
    pub(super) fn roots() -> Vec<reqwest::Certificate> {
        static ROOTS: OnceLock<Vec<reqwest::Certificate>> = OnceLock::new();
        ROOTS
            .get_or_init(|| {
                webpki_root_certs::TLS_SERVER_ROOT_CERTS
                    .iter()
                    .filter_map(|der| reqwest::Certificate::from_der(der).ok())
                    .collect()
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_bundled_root_parses() {
        let roots = super::android::roots();
        assert_eq!(roots.len(), webpki_root_certs::TLS_SERVER_ROOT_CERTS.len());
        assert!(roots.len() > 100);
    }

    #[test]
    fn a_client_with_only_the_bundled_roots_builds() {
        super::client_builder()
            .tls_certs_only(super::android::roots())
            .build()
            .expect("client");
    }

    /// Every crate that runs inside the Android app builds its clients through [super::client_builder].
    #[test]
    fn engine_clients_start_from_the_shared_builder() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates dir");
        let mut offenders = Vec::new();
        let mut pending = vec![crates.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
                let path = entry.path();
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                if path.is_dir() {
                    // The CLI runs on desktop only; build output is not source.
                    if name != "bento-cli" && name != "target" {
                        pending.push(path);
                    }
                } else if name.ends_with(".rs") && name != "http_client.rs" {
                    let source = std::fs::read_to_string(&path).unwrap_or_default();
                    if ["reqwest::Client::builder(", "reqwest::Client::new(", "reqwest::get("]
                        .iter()
                        .any(|call| source.contains(call))
                    {
                        offenders.push(path.display().to_string());
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use bento_adapters::http_client::client_builder() in {offenders:?}"
        );
    }
}
