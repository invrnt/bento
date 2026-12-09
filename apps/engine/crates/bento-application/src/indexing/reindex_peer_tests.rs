//! `ReindexService` with peer assets: the reindex part of the
//! peer reindex and re-embed scenarios.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::assets::{Asset, AssetKind, AssetOrigin, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::smart_search::space_id_for;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};

use super::tests::{Assets, Spaces};
use super::{ReindexOptions, ReindexService, embedding_payload};
use crate::indexing::flag;
use crate::media::service::BlobRefCatalogPort;
use crate::media::test_support::{FakeJobs, FakeOcrStatus, FakeSourceKinds, make_asset, make_ref};

fn space() -> String {
    space_id_for("model-new", &"a".repeat(40), 512)
}

fn asset(id: &str, origin: Option<AssetOrigin>, kind: AssetKind) -> Asset {
    let mut asset = make_asset(id, kind, ProcessingState::Indexed);
    asset.origin = origin;
    asset
}

/// Previews registered per asset (the shared `FakeBlobRefs` answers per kind, whatever the asset).
#[derive(Default)]
struct PerAssetBlobRefs(Mutex<HashMap<(String, BlobKind), BlobRef>>);

impl PerAssetBlobRefs {
    fn previews(asset_ids: &[&str]) -> Self {
        let refs = Self::default();
        for asset_id in asset_ids {
            refs.0.lock().insert(
                (asset_id.to_string(), BlobKind::Preview),
                make_ref(
                    &format!("blob_preview_{asset_id}"),
                    Some(*asset_id),
                    BlobKind::Preview,
                    StorageBackend::Telegram,
                ),
            );
        }
        refs
    }
}

#[async_trait]
impl BlobRefCatalogPort for PerAssetBlobRefs {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        if let Some(asset_id) = &blob_ref.asset_id {
            self.0
                .lock()
                .insert((asset_id.clone(), blob_ref.kind), blob_ref.clone());
        }
        Ok(())
    }

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        Ok(self.0.lock().get(&(asset_id.to_string(), kind)).cloned())
    }
}

struct Fixture {
    assets: Vec<Asset>,
    source_kinds: FakeSourceKinds,
    ocr_status: FakeOcrStatus,
    blob_refs: PerAssetBlobRefs,
}

fn mixed_reindex_fixture() -> Fixture {
    let assets = vec![
        asset("01_local_device_pdf", Some(AssetOrigin::Device), AssetKind::Pdf),
        asset(
            "02_local_tg_inbox_img",
            Some(AssetOrigin::TelegramInbox),
            AssetKind::Image,
        ),
        asset("03_peer_phone_img_preview", None, AssetKind::Image),
        asset("04_peer_phone_img_no_preview", None, AssetKind::Image),
        asset("05_peer_phone_img_ocr_done", None, AssetKind::Image),
        asset("06_peer_phone_pdf", None, AssetKind::Pdf),
        asset("07_peer_tg_only_img", None, AssetKind::Image),
        asset("08_peer_no_source_img", None, AssetKind::Image),
    ];
    let source_kinds = FakeSourceKinds::default();
    for (asset_id, kind) in [
        ("03_peer_phone_img_preview", AssetSourceKind::PhoneFolder),
        ("04_peer_phone_img_no_preview", AssetSourceKind::PhoneFolder),
        ("05_peer_phone_img_ocr_done", AssetSourceKind::PhoneFolder),
        ("06_peer_phone_pdf", AssetSourceKind::PhoneFolder),
        ("07_peer_tg_only_img", AssetSourceKind::Telegram),
    ] {
        source_kinds
            .kinds
            .lock()
            .insert(asset_id.to_string(), HashSet::from([kind]));
    }
    let ocr_status = FakeOcrStatus::default();
    ocr_status.done.lock().insert("05_peer_phone_img_ocr_done".to_string());
    let blob_refs = PerAssetBlobRefs::previews(&[
        "03_peer_phone_img_preview",
        "05_peer_phone_img_ocr_done",
        "06_peer_phone_pdf",
        "07_peer_tg_only_img",
        "08_peer_no_source_img",
    ]);
    Fixture {
        assets,
        source_kinds,
        ocr_status,
        blob_refs,
    }
}

fn service(fixture: Fixture, jobs: &Arc<FakeJobs>, allow_peer_assets: bool, page_size: i64) -> ReindexService {
    ReindexService::new(
        Arc::new(Assets(fixture.assets)),
        jobs.clone(),
        jobs.clone(),
        flag(true),
        flag(true),
        ReindexOptions {
            spaces: Some(Arc::new(Spaces(Some(space())))),
            source_kinds: Some(Arc::new(fixture.source_kinds)),
            ocr_status: Some(Arc::new(fixture.ocr_status)),
            blob_refs: Some(Arc::new(fixture.blob_refs)),
            allow_peer_assets: flag(allow_peer_assets),
            page_size,
            ..ReindexOptions::default()
        },
    )
}

fn plain(asset_id: &str) -> Map<String, Value> {
    embedding_payload(asset_id, None)
}

fn with_space(asset_id: &str) -> Map<String, Value> {
    embedding_payload(asset_id, Some(&space()))
}

fn types_and_payloads(jobs: &FakeJobs) -> Vec<(JobType, Map<String, Value>)> {
    jobs.calls()
        .into_iter()
        .map(|(job_type, payload, _)| (job_type, payload))
        .collect()
}

#[tokio::test]
async fn reindex_with_peer_assets_enabled_routes_local_and_peer_jobs() {
    let jobs = Arc::new(FakeJobs::default());
    let service = service(mixed_reindex_fixture(), &jobs, true, 3);

    let queued = service.run(None, false, false).await.unwrap();

    assert_eq!(queued, 8);
    assert_eq!(
        types_and_payloads(&jobs),
        vec![
            // Local device PDF: text extraction, OCR, embedding.
            (JobType::TextExtract, plain("01_local_device_pdf")),
            (JobType::Ocr, plain("01_local_device_pdf")),
            (JobType::Embedding, with_space("01_local_device_pdf")),
            // Peer phone image with a preview and no OCR: OCR + embedding (never text extraction).
            (JobType::Ocr, plain("03_peer_phone_img_preview")),
            (JobType::Embedding, with_space("03_peer_phone_img_preview")),
            // Peer phone image without a preview: embedding only.
            (JobType::Embedding, with_space("04_peer_phone_img_no_preview")),
            // Peer phone image whose OCR completed: embedding only.
            (JobType::Embedding, with_space("05_peer_phone_img_ocr_done")),
            // Peer phone PDF: embedding only (never text extraction or OCR).
            (JobType::Embedding, with_space("06_peer_phone_pdf")),
        ]
    );
    let queued_assets: HashSet<String> = jobs.calls().into_iter().filter_map(|(_, _, id)| id).collect();
    for skipped in ["02_local_tg_inbox_img", "07_peer_tg_only_img", "08_peer_no_source_img"] {
        assert!(!queued_assets.contains(skipped), "{skipped} must not be queued");
    }
}

#[tokio::test]
async fn reindex_text_only_skips_all_peer_assets() {
    let jobs = Arc::new(FakeJobs::default());
    let service = service(mixed_reindex_fixture(), &jobs, true, 200);

    let queued = service.run(None, false, true).await.unwrap();

    assert_eq!(queued, 1);
    assert_eq!(
        jobs.calls(),
        vec![(
            JobType::TextExtract,
            plain("01_local_device_pdf"),
            Some("01_local_device_pdf".to_string())
        )]
    );
}

#[tokio::test]
async fn reindex_with_allow_peer_assets_false_skips_all_peer_assets() {
    let jobs = Arc::new(FakeJobs::default());
    let service = service(mixed_reindex_fixture(), &jobs, false, 200);

    let queued = service.run(None, false, false).await.unwrap();

    assert_eq!(queued, 3);
    assert_eq!(
        types_and_payloads(&jobs),
        vec![
            (JobType::TextExtract, plain("01_local_device_pdf")),
            (JobType::Ocr, plain("01_local_device_pdf")),
            (JobType::Embedding, with_space("01_local_device_pdf")),
        ]
    );
}
