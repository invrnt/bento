use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::security::EncryptionMetadata;
use crate::spaces::PERSONAL_SPACE_ID;
use crate::str_enum;
use crate::telegram::RemotePart;

str_enum! {
    pub enum StorageBackend {
        Local = "local",
        Telegram = "telegram",
        /// Configured runtime only: blobs stored through the simulator keep `Telegram` refs.
        Fake = "fake",
    }
}

str_enum! {
    pub enum BlobKind {
        Original = "original",
        Thumbnail = "thumbnail",
        ThumbnailPack = "thumbnail_pack",
        Preview = "preview",
        Journal = "journal",
        /// The 720p H.264 MP4 a video plays from on other devices (`architecture/video-playback-copies.md`).
        Playback = "playback",
    }
}

/// The most parts one blob may have, on the wire and when this device uploads (640 GB at the smallest part size).
pub const MAX_BLOB_PARTS: usize = 10_000;
/// The most bytes one part may claim (Telegram takes documents of up to 4 GB).
pub const MAX_PART_BYTES: i64 = 1 << 32;

/// A slice of a remote ciphertext stream stored as one Telegram document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobPart {
    pub index: i64,
    pub channel_id: String,
    pub message_id: String,
    pub size_bytes: i64,
}

impl BlobPart {
    pub fn new(
        index: i64,
        channel_id: impl Into<String>,
        message_id: impl Into<String>,
        size_bytes: i64,
    ) -> Result<Self, DomainError> {
        let part = Self {
            index,
            channel_id: channel_id.into(),
            message_id: message_id.into(),
            size_bytes,
        };
        part.validate()?;
        Ok(part)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.index < 0 || self.size_bytes < 0 {
            return Err(DomainError::validation_failed(
                "Blob part index and size cannot be negative",
                None,
            ));
        }
        Ok(())
    }

    pub fn from_remote(index: i64, part: &RemotePart) -> Result<Self, DomainError> {
        Self::new(
            index,
            part.channel_id.to_string(),
            part.message_id.to_string(),
            part.size_bytes,
        )
    }

    /// The Telegram location of this part (integer value of the stored ids).
    pub fn remote(&self) -> Result<RemotePart, DomainError> {
        let parse = |value: &str| -> Result<i64, DomainError> {
            crate::sync_codec::coerce_int(&Value::from(value)).map_err(|_| {
                let mut details = Map::new();
                details.insert("value".into(), Value::from(value));
                DomainError::validation_failed("Blob part ids must be integers", Some(details))
            })
        };
        Ok(RemotePart {
            channel_id: parse(&self.channel_id)?,
            message_id: parse(&self.message_id)?,
            size_bytes: self.size_bytes,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub id: String,
    pub asset_id: Option<String>,
    pub backend: StorageBackend,
    pub kind: BlobKind,
    pub object_key: String,
    pub size_bytes: i64,
    pub sha256: Option<String>,
    pub chat_id: Option<String>,
    pub message_id: Option<String>,
    pub file_id: Option<String>,
    pub file_unique_id: Option<String>,
    pub encryption: EncryptionMetadata,
    pub parts: Vec<BlobPart>,
    /// Space whose keyring encrypts the blob (its asset's space).
    pub space_id: String,
}

impl BlobRef {
    /// A validated ref with every optional field empty, no encryption, no parts and the personal space. Set other
    /// fields with struct update syntax and call `checked`.
    pub fn new(
        id: impl Into<String>,
        asset_id: Option<String>,
        backend: StorageBackend,
        kind: BlobKind,
        object_key: impl Into<String>,
        size_bytes: i64,
    ) -> Result<Self, DomainError> {
        Self {
            id: id.into(),
            asset_id,
            backend,
            kind,
            object_key: object_key.into(),
            size_bytes,
            sha256: None,
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption: EncryptionMetadata::default(),
            parts: Vec::new(),
            space_id: PERSONAL_SPACE_ID.to_string(),
        }
        .checked()
    }

    /// `self` after the construction-time invariant checks.
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.id.trim().is_empty() {
            return Err(DomainError::validation_failed("Blob id is required", None));
        }
        if self.object_key.trim().is_empty() {
            return Err(DomainError::validation_failed("Blob object key is required", None));
        }
        if self.size_bytes < 0 {
            let mut details = Map::new();
            details.insert("size_bytes".into(), Value::from(self.size_bytes));
            return Err(DomainError::validation_failed(
                "Blob size cannot be negative",
                Some(details),
            ));
        }
        if self
            .parts
            .iter()
            .enumerate()
            .any(|(position, part)| part.index != position as i64)
        {
            return Err(DomainError::validation_failed(
                "Blob parts must be contiguous and ordered",
                None,
            ));
        }
        Ok(())
    }
}

pub const UPLOADABLE_KINDS: &[BlobKind] = &[
    BlobKind::Original,
    BlobKind::Thumbnail,
    BlobKind::ThumbnailPack,
    BlobKind::Preview,
    BlobKind::Playback,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn part(index: i64) -> BlobPart {
        BlobPart::new(index, "-1001", (index + 1).to_string(), 5).unwrap()
    }

    fn reference(indexes: &[i64]) -> Result<BlobRef, DomainError> {
        let base = BlobRef::new(
            "blob_1",
            None,
            StorageBackend::Telegram,
            BlobKind::Original,
            "vault/blob_1",
            10,
        )?;
        BlobRef {
            parts: indexes.iter().map(|index| part(*index)).collect(),
            ..base
        }
        .checked()
    }

    #[test]
    fn blob_parts_must_be_contiguous_and_ordered() {
        assert_eq!(reference(&[0, 1]).unwrap().parts.len(), 2);
        assert!(reference(&[]).unwrap().parts.is_empty());
        for indexes in [&[1][..], &[0, 2], &[1, 0]] {
            assert_eq!(reference(indexes).unwrap_err().code, "validation_failed");
        }
        assert!(BlobPart::new(-1, "1", "1", 0).is_err());
    }

    #[test]
    fn blob_part_converts_to_and_from_remote_parts() {
        let remote = RemotePart {
            channel_id: -1001000000001,
            message_id: 42,
            size_bytes: 512,
        };
        let part = BlobPart::from_remote(3, &remote).unwrap();
        assert_eq!(part, BlobPart::new(3, "-1001000000001", "42", 512).unwrap());
        assert_eq!(part.remote().unwrap(), remote);
    }

    #[test]
    fn fake_backend_is_a_configurable_storage_backend() {
        assert_eq!("fake".parse::<StorageBackend>(), Ok(StorageBackend::Fake));
    }
}
