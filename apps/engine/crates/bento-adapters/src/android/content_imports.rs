//! `ContentImportsPort` over the `ContentImports` bridge (`describe(handle)`, `adopt(handle): Int`), and
//! `TakeoutDocumentOpener` over its `open_document(uri): Int`.

use std::fs::File;
use std::io;
use std::sync::Arc;

use serde_json::Value;

use bento_ports::device::{ContentDescription, ContentHandleError, ContentImportsPort};
use bento_ports::takeout::{TakeoutDocumentOpener, is_content_uri};

use crate::android::bridge::{
    BRIDGE_UNSUPPORTED, BridgeException, adopt_descriptor, bridge_error, call, call_json, descriptor_is_open,
    json_str_or_empty,
};

/// The Kotlin `ContentImports` bridge.
pub trait ContentImportsBridge: Send + Sync {
    /// JSON `{display_name, mime_type, size_bytes}` of a registered handle.
    fn describe(&self, handle: i64) -> Result<String, BridgeException>;

    /// Detach the handle's file descriptor (one-time); ownership passes to the caller.
    fn adopt(&self, handle: i64) -> Result<i64, BridgeException>;

    /// A new detached read-only descriptor on a `content://` document the app holds a persisted read grant for
    /// (Takeout zips); ownership passes to the caller. `permission_denied` without the grant, `not_found` when the
    /// document is gone.
    fn open_document(&self, _uri: String) -> Result<i64, BridgeException> {
        Err(BridgeException::new(BRIDGE_UNSUPPORTED, String::new()))
    }
}

pub struct BridgeContentImports {
    bridge: Arc<dyn ContentImportsBridge>,
}

impl BridgeContentImports {
    pub fn new(bridge: Arc<dyn ContentImportsBridge>) -> Self {
        Self { bridge }
    }

    pub fn describe(&self, handle: i64) -> Result<ContentDescription, ContentHandleError> {
        let data =
            call_json("describe", self.bridge.describe(handle)).map_err(|error| ContentHandleError::new(error.code))?;
        let Value::Object(data) = data else {
            return Err(ContentHandleError::new("io"));
        };
        let size_bytes = match data.get("size_bytes") {
            Some(Value::Number(number)) => number.as_i64().filter(|size| *size >= 0),
            _ => None,
        };
        let mime_type = json_str_or_empty(data.get("mime_type"));
        Ok(ContentDescription {
            display_name: json_str_or_empty(data.get("display_name")),
            mime_type: if mime_type.is_empty() {
                "application/octet-stream".to_string()
            } else {
                mime_type
            },
            size_bytes,
        })
    }

    pub fn adopt(&self, handle: i64) -> Result<i64, ContentHandleError> {
        let descriptor = call(self.bridge.adopt(handle)).map_err(|error| ContentHandleError::new(error.code))?;
        if descriptor < 0 {
            return Err(ContentHandleError::new("io"));
        }
        if !descriptor_is_open(descriptor) {
            return Err(ContentHandleError::new("io"));
        }
        Ok(descriptor)
    }
}

impl TakeoutDocumentOpener for BridgeContentImports {
    fn open(&self, uri: &str) -> io::Result<File> {
        if !is_content_uri(uri) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a content URI"));
        }
        let descriptor = self.bridge.open_document(uri.to_string()).map_err(|error| {
            let error = bridge_error(&error);
            let kind = if error.is_not_found() {
                io::ErrorKind::NotFound
            } else if error.is_permission_denied() {
                io::ErrorKind::PermissionDenied
            } else if error.is_unsupported() {
                io::ErrorKind::Unsupported
            } else {
                io::ErrorKind::Other
            };
            // The bridge code only: the URI and the host message never reach errors or logs.
            io::Error::new(kind, error.code)
        })?;
        adopt_descriptor(descriptor)
    }
}

impl ContentImportsPort for BridgeContentImports {
    fn describe(&self, handle: i64) -> Result<ContentDescription, ContentHandleError> {
        BridgeContentImports::describe(self, handle)
    }

    fn adopt(&self, handle: i64) -> Result<i64, ContentHandleError> {
        BridgeContentImports::adopt(self, handle)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;
    use std::io::Read;
    use std::os::fd::IntoRawFd;
    use std::path::PathBuf;

    use parking_lot::Mutex;

    use super::*;
    use crate::android::bridge::adopt_descriptor;

    #[derive(Default)]
    struct FakeContentImports {
        handles: Mutex<HashMap<i64, (PathBuf, String, String)>>,
    }

    impl FakeContentImports {
        fn register(&self, path: PathBuf, name: &str, mime: &str) -> i64 {
            let mut handles = self.handles.lock();
            let handle = handles.len() as i64 + 1;
            handles.insert(handle, (path, name.to_string(), mime.to_string()));
            handle
        }
    }

    impl ContentImportsBridge for FakeContentImports {
        fn describe(&self, handle: i64) -> Result<String, BridgeException> {
            let handles = self.handles.lock();
            let (path, name, mime) = handles
                .get(&handle)
                .ok_or_else(|| BridgeException::new("not_found", "gone"))?;
            let size = std::fs::metadata(path)
                .map_err(|_| BridgeException::new("io", "stat"))?
                .len();
            Ok(serde_json::json!({"display_name": name, "mime_type": mime, "size_bytes": size}).to_string())
        }

        fn adopt(&self, handle: i64) -> Result<i64, BridgeException> {
            let (path, _, _) = self
                .handles
                .lock()
                .remove(&handle)
                .ok_or_else(|| BridgeException::new("not_found", "gone"))?;
            let file = std::fs::File::open(path).map_err(|_| BridgeException::new("io", "open"))?;
            Ok(i64::from(file.into_raw_fd()))
        }

        fn open_document(&self, uri: String) -> Result<i64, BridgeException> {
            let path = uri
                .strip_prefix("content://fake/")
                .ok_or_else(|| BridgeException::new("permission_denied", "no grant for content://secret"))?;
            let file = std::fs::File::open(path).map_err(|_| BridgeException::new("not_found", "gone"))?;
            Ok(i64::from(file.into_raw_fd()))
        }
    }

    #[test]
    fn documents_open_again_and_again_and_map_bridge_codes() {
        use std::io::ErrorKind;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("takeout.zip");
        std::fs::write(&file, b"PK zip").unwrap();
        let imports = BridgeContentImports::new(Arc::new(FakeContentImports::default()));
        let uri = format!("content://fake/{}", file.display());
        for _ in 0..2 {
            let mut body = Vec::new();
            TakeoutDocumentOpener::open(&imports, &uri)
                .unwrap()
                .read_to_end(&mut body)
                .unwrap();
            assert_eq!(body, b"PK zip");
        }
        let denied = TakeoutDocumentOpener::open(&imports, "content://other/1").unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
        assert!(!denied.to_string().contains("secret"), "{denied}");
        let missing = format!("content://fake/{}", dir.path().join("gone.zip").display());
        assert_eq!(
            TakeoutDocumentOpener::open(&imports, &missing).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            TakeoutDocumentOpener::open(&imports, "/etc/passwd").unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }

    #[test]
    fn content_imports_adopt_once_and_hand_over_the_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shared.pdf");
        std::fs::write(&file, b"%PDF-1.7 shared").unwrap();
        let bridge = Arc::new(FakeContentImports::default());
        let handle = bridge.register(file, "../../evil.pdf", "application/pdf");
        let imports = BridgeContentImports::new(bridge);
        let description = imports.describe(handle).unwrap();
        assert_eq!(description.display_name, "../../evil.pdf");
        assert_eq!(description.size_bytes, Some(b"%PDF-1.7 shared".len() as i64));
        let descriptor = imports.adopt(handle).unwrap();
        {
            let mut adopted = adopt_descriptor(descriptor).unwrap();
            let mut body = Vec::new();
            adopted.read_to_end(&mut body).unwrap();
            assert_eq!(body, b"%PDF-1.7 shared");
        }
        assert!(imports.adopt(handle).is_err(), "one-time");
        assert!(imports.describe(handle).is_err());
    }
}
