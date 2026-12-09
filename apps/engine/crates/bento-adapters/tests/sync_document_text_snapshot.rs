//! Snapshots publish text read from the file itself (`text_extract`) in place of OCR text, as local search uses it.
//!

mod sync_db_support;

use std::sync::Arc;

use bento_adapters::db::engine::DbError;
use bento_adapters::search::sqlite_fts::SQLiteFTSSearchIndex;
use bento_adapters::sync::AssetIndexData;
use bento_domain::indexing::{ExtractedPage, OCRBlock};
use bento_ports::repositories::ClockPort;
use chrono::{DateTime, Utc};
use serde_json::json;
use sync_db_support::*;

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *NOW
    }
}

fn block(id: &str, asset_id: &str, text: &str) -> OCRBlock {
    OCRBlock {
        id: id.into(),
        asset_id: asset_id.into(),
        text: text.into(),
        page_number: None,
        confidence: None,
    }
}

#[tokio::test]
async fn snapshot_prefers_document_text_over_ocr() {
    let test = TestDb::new();
    let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
    let fts = SQLiteFTSSearchIndex::new(test.db.clone(), clock.clone());
    test.write(|session| {
        add_asset(session, "asset_scan")?;
        add_asset(session, "asset_text")?;
        Ok::<_, DbError>(())
    });
    fts.index_ocr(&block("ocr_scan", "asset_scan", "texto del escaneo"))
        .await
        .unwrap();
    fts.index_ocr(&block("ocr_text", "asset_text", "ocr ruidoso"))
        .await
        .unwrap();
    fts.replace_document_text(
        "asset_text",
        &[
            ExtractedPage::new("capa de texto, página uno", Some(1)),
            ExtractedPage::new("página dos", Some(2)),
        ],
    )
    .await
    .unwrap();
    let data = AssetIndexData::new(test.db.clone(), clock, None, None, None);

    let (ids, snapshot) = test.conn(|conn| {
        let ids = data.indexed_asset_ids(conn).unwrap();
        let snapshot = data
            .read(conn, &["asset_scan".to_string(), "asset_text".to_string()])
            .unwrap();
        (ids, snapshot)
    });
    assert_eq!(ids, vec!["asset_scan".to_string(), "asset_text".to_string()]);
    assert_eq!(snapshot["asset_scan"]["ocr_text"], json!("texto del escaneo"));
    assert_eq!(
        snapshot["asset_text"]["ocr_text"],
        json!("capa de texto, página uno\npágina dos")
    );
}
