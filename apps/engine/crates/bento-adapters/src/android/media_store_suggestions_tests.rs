//! `test_suggestions_classify_recommend_camera_and_keep_an_empty_camera_row`: media store suggestions classify
//! folders, recommend the camera and keep an empty camera row.

use std::sync::Arc;

use bento_domain::media_buckets::BucketKind;

use super::tests::FakeMediaStoreSource;
use super::{BridgeMediaLibrary, CAMERA_PLACEHOLDER_PATH, MediaStoreSuggestions};

#[test]
fn suggestions_classify_recommend_camera_and_keep_an_empty_camera_row() {
    let dir = tempfile::tempdir().unwrap();
    let bridge = Arc::new(FakeMediaStoreSource::new(dir.path().to_path_buf()));
    bridge.add_bucket("cam", "Camera", "DCIM/Camera/");
    bridge.add_bucket(
        "wa",
        "WhatsApp Images",
        "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/",
    );
    bridge.add_bucket("shots", "Screenshots", "Pictures/Screenshots/");
    bridge.add("wa", "a.jpg", b"a");
    bridge.add("shots", "s.png", b"s");

    let items = MediaStoreSuggestions::new(Arc::new(BridgeMediaLibrary::new(bridge)))
        .suggestions()
        .unwrap();

    let rows: Vec<_> = items
        .iter()
        .map(|item| (item.path.as_str(), item.bucket_kind, item.recommended, item.count))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("media_store:cam", Some(BucketKind::Camera), true, Some(0)),
            ("media_store:shots", Some(BucketKind::Screenshots), false, Some(1)),
            ("media_store:wa", Some(BucketKind::Messaging), false, Some(1)),
        ]
    );

    let dir = tempfile::tempdir().unwrap();
    let bridge = Arc::new(FakeMediaStoreSource::new(dir.path().to_path_buf()));
    bridge.add_bucket("wa", "WhatsApp Images", "WhatsApp/Media/WhatsApp Images/");
    bridge.add("wa", "a.jpg", b"a");
    let placeholder = MediaStoreSuggestions::new(Arc::new(BridgeMediaLibrary::new(bridge)))
        .suggestions()
        .unwrap()
        .remove(0);
    assert_eq!(
        (
            placeholder.path.as_str(),
            placeholder.bucket_id.as_deref(),
            placeholder.recommended
        ),
        (CAMERA_PLACEHOLDER_PATH, None, true)
    );
}
