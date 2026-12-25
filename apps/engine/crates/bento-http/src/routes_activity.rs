use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};

use bento_domain::activity::{Activity, TransferStats};

use crate::main_module::AppState;
use crate::routes_common::{QueryParams, ok_json};
use crate::routes_content::{error_response, pipeline};

pub fn router() -> Router<AppState> {
    Router::new().route("/activity", get(get_activity))
}

/// `space`: a space id or `all` (default).
pub async fn get_activity(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let space = query.string("space");
    let result = async { pipeline(&state)?.activity.current_for(space.as_deref()).await }.await;
    match result {
        Ok(activity) => ok_json(&activity_response(&activity)),
        Err(error) => error_response(&headers, &error),
    }
}

pub fn activity_response(activity: &Activity) -> Value {
    json!({
        "summary": activity.summary.as_str(),
        "uploads": _stats(&activity.uploads),
        "downloads": _stats(&activity.downloads),
        "attention": activity.attention.iter().map(|item| json!({
            "id": item.id,
            "kind": item.kind.as_str(),
            "title_key": item.title_key,
            "params": item.params,
            "action": item.action.as_str(),
        })).collect::<Vec<_>>(),
        "paused_on_battery": activity.paused_on_battery,
        "telegram_sends": activity.telegram_sends.iter().map(|send| json!({
            "id": send.id,
            "asset_id": send.asset_id,
            "filename": send.filename,
            "state": send.state.as_str(),
            "bytes_done": send.bytes_done,
            "bytes_total": send.bytes_total,
            "error_code": send.error_code,
        })).collect::<Vec<_>>(),
    })
}

fn _stats(stats: &TransferStats) -> Value {
    json!({
        "active": stats.active,
        "queued": stats.queued,
        "bytes_total": stats.bytes_total,
        "bytes_done": stats.bytes_done,
        "eta_seconds": stats.eta_seconds,
        "files_done": stats.files_done,
        "files_total": stats.files_total,
        "bytes_per_second": stats.bytes_per_second,
        "seconds_since_progress": stats.seconds_since_progress,
        "current_bytes_done": stats.current_bytes_done,
        "current_bytes_total": stats.current_bytes_total,
        "wait_seconds": stats.wait_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::activity::ActivitySummary;

    #[test]
    fn idle_activity_renders_every_field() {
        let activity = Activity {
            summary: ActivitySummary::UpToDate,
            uploads: TransferStats::default(),
            downloads: TransferStats::default(),
            attention: Vec::new(),
            paused_on_battery: false,
            telegram_sends: Vec::new(),
        };
        let body = activity_response(&activity);
        assert_eq!(body["summary"], "up_to_date");
        assert_eq!(body["telegram_sends"], json!([]));
        assert_eq!(body["paused_on_battery"], false);
        assert_eq!(body["attention"], json!([]));
        assert_eq!(
            body["uploads"],
            json!({"active": 0, "queued": 0, "bytes_total": 0, "bytes_done": 0, "eta_seconds": null,
                   "files_done": 0, "files_total": 0, "bytes_per_second": null, "seconds_since_progress": null,
                   "current_bytes_done": null, "current_bytes_total": null, "wait_seconds": null})
        );
    }

    #[test]
    fn a_failed_telegram_send_renders_its_error() {
        let mut activity = Activity::new(ActivitySummary::UpToDate);
        activity.telegram_sends.push(bento_domain::activity::TelegramSend {
            id: "send_1".into(),
            asset_id: "asset_1".into(),
            filename: "paseo.mov".into(),
            state: bento_domain::activity::TelegramSendState::Failed,
            bytes_done: 5,
            bytes_total: 10,
            error_code: Some("telegram_flood_wait".into()),
        });
        assert_eq!(
            activity_response(&activity)["telegram_sends"],
            json!([{"id": "send_1", "asset_id": "asset_1", "filename": "paseo.mov", "state": "failed",
                    "bytes_done": 5, "bytes_total": 10, "error_code": "telegram_flood_wait"}])
        );
    }
}
