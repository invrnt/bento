//! Device conditions (network, power, thermal, storage) and the job deferral
//! policy they drive.
//!
//! Desktop and headless hosts report [`PERMISSIVE_CONDITIONS`], under which nothing is ever deferred, so the
//! policy only changes behavior where a host reports real conditions (Android). See `api/android-endpoints.md` §2.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const LOW_BATTERY_PCT: i64 = 15;

crate::str_enum! {
    pub enum Thermal {
        None = "none",
        Light = "light",
        Moderate = "moderate",
        Severe = "severe",
    }
}

impl Default for Thermal {
    fn default() -> Self {
        Thermal::None
    }
}

impl Thermal {
    fn order(self) -> u8 {
        match self {
            Thermal::None => 0,
            Thermal::Light => 1,
            Thermal::Moderate => 2,
            Thermal::Severe => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceConditions {
    pub online: bool,
    pub metered: bool,
    pub unmetered: bool,
    pub charging: bool,
    pub battery_pct: i64,
    pub power_save: bool,
    pub data_saver: bool,
    pub storage_free_bytes: Option<i64>,
    pub storage_total_bytes: Option<i64>,
    pub thermal: Thermal,
}

impl Default for DeviceConditions {
    fn default() -> Self {
        PERMISSIVE_CONDITIONS
    }
}

impl DeviceConditions {
    pub fn low_battery(&self) -> bool {
        !self.charging && self.battery_pct < LOW_BATTERY_PCT
    }

    pub fn hot(&self) -> bool {
        self.thermal.order() >= Thermal::Moderate.order()
    }

    /// Free space under 10 % of the volume (cache eviction trigger).
    pub fn low_storage(&self) -> bool {
        match (self.storage_free_bytes, self.storage_total_bytes) {
            (Some(free), Some(total)) if total != 0 => (free as i128) * 10 < total as i128,
            _ => false,
        }
    }

    /// Tolerant parse of a host snapshot: unknown keys are ignored, missing keys stay permissive.
    pub fn from_mapping(data: &Map<String, Value>) -> DeviceConditions {
        let online = to_bool(data.get("online"), true);
        let unmetered_raw = data.get("unmetered").or_else(|| data.get("unmetered_wifi"));
        let unmetered = to_bool(unmetered_raw, !to_bool(data.get("metered"), false));
        let metered = to_bool(data.get("metered"), online && !unmetered);
        let thermal = match data.get("thermal") {
            None => Thermal::None,
            Some(Value::String(text)) => text.to_lowercase().parse().unwrap_or(Thermal::None),
            // Lowercased text of the value; null reads as "none", anything else is not a member.
            Some(_) => Thermal::None,
        };
        DeviceConditions {
            online,
            metered: metered && online,
            unmetered: unmetered && online,
            charging: to_bool(data.get("charging"), true),
            battery_pct: to_int(data.get("battery_pct"), 100).clamp(0, 100),
            power_save: to_bool(data.get("power_save"), false),
            data_saver: to_bool(data.get("data_saver"), false),
            storage_free_bytes: optional_int(data.get("storage_free_bytes")),
            storage_total_bytes: optional_int(data.get("storage_total_bytes")),
            thermal,
        }
    }

    pub fn as_dict(&self) -> Map<String, Value> {
        crate::details! {
            "online" => self.online,
            "metered" => self.metered,
            "unmetered" => self.unmetered,
            "charging" => self.charging,
            "battery_pct" => self.battery_pct,
            "power_save" => self.power_save,
            "data_saver" => self.data_saver,
            "storage_free_bytes" => self.storage_free_bytes,
            "storage_total_bytes" => self.storage_total_bytes,
            "thermal" => self.thermal.as_str(),
        }
    }
}

pub const PERMISSIVE_CONDITIONS: DeviceConditions = DeviceConditions {
    online: true,
    metered: false,
    unmetered: true,
    charging: true,
    battery_pct: 100,
    power_save: false,
    data_saver: false,
    storage_free_bytes: None,
    storage_total_bytes: None,
    thermal: Thermal::None,
};

crate::str_enum! {
    pub enum WaitReason {
        Offline = "offline",
        Thermal = "thermal",
        Battery = "battery",
        Charging = "charging",
        Wifi = "wifi",
    }
}

crate::str_enum! {
    /// How the deferral policy sees a job (the queue maps each class to a SQL predicate).
    pub enum JobClass {
        OriginalUpload = "original_upload",
        VideoUpload = "video_upload",
        DerivedUpload = "derived_upload",
        Indexing = "indexing",
        BulkLocal = "bulk_local",
        /// Video playback copies: CPU/encoder heavy and optional, so they run only while charging and cool.
        Transcode = "transcode",
        Other = "other",
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePolicy {
    #[serde(default)]
    pub wifi_only: bool,
    #[serde(default)]
    pub videos_on_metered: bool,
    #[serde(default)]
    pub only_charging: bool,
    #[serde(default)]
    pub ocr_requires_charging: bool,
}

/// Job classes the worker must not claim now, each with the reason shown to people.
///
/// `wifi_override_before`: `POST /backup/run-now` lifted the Wi-Fi rule for uploads queued up to this instant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDeferral {
    pub reasons: BTreeMap<JobClass, WaitReason>,
    #[serde(default)]
    pub wifi_override_before: Option<DateTime<Utc>>,
}

impl JobDeferral {
    pub fn deferred(&self) -> BTreeSet<JobClass> {
        self.reasons.keys().copied().collect()
    }

    pub fn empty(&self) -> bool {
        self.reasons.is_empty()
    }
}

/// No job class is deferred.
pub const NO_DEFERRAL: JobDeferral = JobDeferral {
    reasons: BTreeMap::new(),
    wifi_override_before: None,
};

/// Why a job of `job_class` must wait under `conditions`, or None when it may run now.
///
/// Order matters: the first reason that applies is the one people see.
pub fn wait_reason(
    job_class: JobClass,
    conditions: &DeviceConditions,
    policy: &DevicePolicy,
    wifi_override: bool,
) -> Option<WaitReason> {
    use JobClass::*;
    let uploads = [OriginalUpload, VideoUpload, DerivedUpload];
    if uploads.contains(&job_class) && !conditions.online {
        return Some(WaitReason::Offline);
    }
    let bulk = [OriginalUpload, VideoUpload, Indexing, BulkLocal];
    if bulk.contains(&job_class) {
        // Backup (ingest + upload) is mostly network and I/O: it only yields to severe heat. A phone that is
        // charging with the screen on sits at "moderate" for hours, which used to stop the backup outright.
        // OCR/embeddings are CPU-bound and still wait from "moderate" on.
        if conditions.thermal == Thermal::Severe || (job_class == Indexing && conditions.hot()) {
            return Some(WaitReason::Thermal);
        }
        if conditions.low_battery() {
            return Some(WaitReason::Battery);
        }
        // Battery saver only holds back optional indexing: a backup costs ~0.5-1 % battery per GB, so it keeps going.
        if job_class == Indexing && conditions.power_save && !conditions.charging {
            return Some(WaitReason::Battery);
        }
    }
    if job_class == Transcode {
        if conditions.hot() {
            return Some(WaitReason::Thermal);
        }
        if conditions.low_battery() || (conditions.power_save && !conditions.charging) {
            return Some(WaitReason::Battery);
        }
        if !conditions.charging {
            return Some(WaitReason::Charging);
        }
    }
    if job_class == Indexing && policy.ocr_requires_charging && !conditions.charging {
        return Some(WaitReason::Charging);
    }
    if matches!(job_class, OriginalUpload | VideoUpload) {
        if policy.only_charging && !conditions.charging {
            return Some(WaitReason::Charging);
        }
        if !conditions.unmetered && !wifi_override {
            if policy.wifi_only || conditions.data_saver {
                return Some(WaitReason::Wifi);
            }
            if job_class == VideoUpload && !policy.videos_on_metered {
                return Some(WaitReason::Wifi);
            }
        }
    }
    None
}

/// The deferral for every job class. With an active run-now override, Wi-Fi-deferred uploads queued before
/// `wifi_override_before` stay claimable (the queue applies the cut-off); battery/thermal rules still apply.
pub fn job_deferral(
    conditions: &DeviceConditions,
    policy: &DevicePolicy,
    wifi_override_before: Option<DateTime<Utc>>,
) -> JobDeferral {
    let reasons: BTreeMap<JobClass, WaitReason> = JobClass::ALL
        .iter()
        .filter_map(|job_class| wait_reason(*job_class, conditions, policy, false).map(|reason| (*job_class, reason)))
        .collect();
    let override_before = if reasons.values().any(|reason| *reason == WaitReason::Wifi) {
        wifi_override_before
    } else {
        None
    };
    JobDeferral {
        reasons,
        wifi_override_before: override_before,
    }
}

fn to_bool(value: Option<&Value>, default: bool) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|n| n != 0.0).unwrap_or(true),
        Some(Value::String(text)) => match text.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => default,
        },
        _ => default,
    }
}

fn to_int(value: Option<&Value>, default: i64) -> i64 {
    optional_int(value).unwrap_or(default)
}

fn optional_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                Some(int)
            } else if let Some(unsigned) = number.as_u64() {
                Some(i64::try_from(unsigned).unwrap_or(i64::MAX))
            } else {
                let float = number.as_f64()?;
                if float.is_finite() {
                    Some(float.trunc() as i64)
                } else {
                    None
                }
            }
        }
        Value::String(text) => {
            let cleaned: String = text.trim().chars().filter(|c| *c != '_').collect();
            cleaned.parse::<i64>().ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ANDROID_DEFAULT: DevicePolicy = DevicePolicy {
        wifi_only: true,
        videos_on_metered: false,
        only_charging: false,
        ocr_requires_charging: true,
    };

    fn conditions() -> DeviceConditions {
        PERMISSIVE_CONDITIONS
    }

    #[test]
    fn permissive_conditions_never_defer_anything_under_any_policy() {
        for bits in 0..16_u8 {
            let policy = DevicePolicy {
                wifi_only: bits & 1 != 0,
                videos_on_metered: bits & 2 != 0,
                only_charging: bits & 4 != 0,
                ocr_requires_charging: bits & 8 != 0,
            };
            for job_class in JobClass::ALL {
                assert_eq!(wait_reason(*job_class, &PERMISSIVE_CONDITIONS, &policy, false), None);
            }
            assert!(job_deferral(&PERMISSIVE_CONDITIONS, &policy, None).empty());
        }
    }

    fn expected(job_class: JobClass, c: &DeviceConditions, p: &DevicePolicy) -> Option<WaitReason> {
        use JobClass::*;
        let uploads = [OriginalUpload, VideoUpload, DerivedUpload];
        let originals = [OriginalUpload, VideoUpload];
        let bulk = [OriginalUpload, VideoUpload, Indexing, BulkLocal];
        if uploads.contains(&job_class) && !c.online {
            return Some(WaitReason::Offline);
        }
        if job_class == Transcode {
            if c.thermal.order() >= Thermal::Moderate.order() {
                return Some(WaitReason::Thermal);
            }
            if !c.charging && (c.battery_pct < 15 || c.power_save) {
                return Some(WaitReason::Battery);
            }
            return (!c.charging).then_some(WaitReason::Charging);
        }
        if bulk.contains(&job_class) && c.thermal == Thermal::Severe {
            return Some(WaitReason::Thermal);
        }
        if job_class == Indexing && c.thermal == Thermal::Moderate {
            return Some(WaitReason::Thermal);
        }
        if bulk.contains(&job_class) && !c.charging && c.battery_pct < 15 {
            return Some(WaitReason::Battery);
        }
        if job_class == Indexing && c.power_save && !c.charging {
            return Some(WaitReason::Battery);
        }
        if job_class == Indexing && p.ocr_requires_charging && !c.charging {
            return Some(WaitReason::Charging);
        }
        if originals.contains(&job_class) {
            if p.only_charging && !c.charging {
                return Some(WaitReason::Charging);
            }
            if !c.unmetered && (p.wifi_only || c.data_saver || (job_class == VideoUpload && !p.videos_on_metered)) {
                return Some(WaitReason::Wifi);
            }
        }
        None
    }

    #[test]
    fn every_combination_matches_the_rules() {
        let policies = [
            DevicePolicy::default(),
            ANDROID_DEFAULT,
            DevicePolicy {
                only_charging: true,
                videos_on_metered: true,
                ..DevicePolicy::default()
            },
        ];
        for online in [true, false] {
            for unmetered in [true, false] {
                for charging in [true, false] {
                    for battery in [80, 10] {
                        for power_save in [false, true] {
                            for thermal in [Thermal::None, Thermal::Moderate, Thermal::Severe] {
                                for data_saver in [false, true] {
                                    let c = DeviceConditions {
                                        online,
                                        metered: online && !unmetered,
                                        unmetered: online && unmetered,
                                        charging,
                                        battery_pct: battery,
                                        power_save,
                                        thermal,
                                        data_saver,
                                        ..conditions()
                                    };
                                    for policy in &policies {
                                        for job_class in JobClass::ALL {
                                            assert_eq!(
                                                wait_reason(*job_class, &c, policy, false),
                                                expected(*job_class, &c, policy)
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn thumbnails_and_sync_may_use_metered_networks() {
        let metered = DeviceConditions {
            metered: true,
            unmetered: false,
            charging: false,
            battery_pct: 60,
            ..conditions()
        };
        assert_eq!(
            wait_reason(JobClass::DerivedUpload, &metered, &ANDROID_DEFAULT, false),
            None
        );
        assert_eq!(wait_reason(JobClass::Other, &metered, &ANDROID_DEFAULT, false), None);
        assert_eq!(
            wait_reason(JobClass::OriginalUpload, &metered, &ANDROID_DEFAULT, false),
            Some(WaitReason::Wifi)
        );
        assert_eq!(
            wait_reason(JobClass::VideoUpload, &metered, &DevicePolicy::default(), false),
            Some(WaitReason::Wifi)
        );
        let videos = DevicePolicy {
            videos_on_metered: true,
            ..DevicePolicy::default()
        };
        assert_eq!(wait_reason(JobClass::VideoUpload, &metered, &videos, false), None);
        assert_eq!(
            wait_reason(JobClass::OriginalUpload, &metered, &DevicePolicy::default(), false),
            None
        );
    }

    #[test]
    fn run_now_override_lifts_only_the_wifi_rule() {
        let cutoff = DateTime::<Utc>::from_timestamp(1_767_225_600, 0).unwrap();
        let metered = DeviceConditions {
            metered: true,
            unmetered: false,
            ..conditions()
        };
        let deferral = job_deferral(&metered, &ANDROID_DEFAULT, Some(cutoff));
        assert_eq!(deferral.reasons[&JobClass::OriginalUpload], WaitReason::Wifi);
        assert_eq!(deferral.wifi_override_before, Some(cutoff));
        let hot = DeviceConditions {
            metered: true,
            unmetered: false,
            thermal: Thermal::Severe,
            ..conditions()
        };
        let deferral = job_deferral(&hot, &ANDROID_DEFAULT, Some(cutoff));
        assert_eq!(deferral.reasons[&JobClass::OriginalUpload], WaitReason::Thermal);
        assert_eq!(deferral.wifi_override_before, None);
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn conditions_parse_tolerantly_and_stay_permissive_when_missing() {
        assert_eq!(DeviceConditions::from_mapping(&Map::new()), DeviceConditions::default());
        let parsed = DeviceConditions::from_mapping(&map(json!({
            "online": true,
            "unmetered_wifi": false,
            "charging": "false",
            "battery_pct": 300,
            "thermal": "MODERATE",
            "x": 1,
        })));
        assert!(parsed.metered && !parsed.unmetered && !parsed.charging && parsed.battery_pct == 100 && parsed.hot());
        let offline =
            DeviceConditions::from_mapping(&map(json!({"online": false, "unmetered": true, "thermal": "lava"})));
        assert!(!offline.unmetered && !offline.metered && offline.thermal == Thermal::None);
        assert!(
            DeviceConditions {
                storage_free_bytes: Some(5),
                storage_total_bytes: Some(100),
                ..conditions()
            }
            .low_storage()
        );
        assert!(
            !DeviceConditions {
                storage_free_bytes: Some(50),
                storage_total_bytes: Some(100),
                ..conditions()
            }
            .low_storage()
        );
        assert!(NO_DEFERRAL.empty());
    }

    #[test]
    fn as_dict_round_trips() {
        let conditions = DeviceConditions {
            thermal: Thermal::Light,
            storage_free_bytes: Some(3),
            ..conditions()
        };
        assert_eq!(DeviceConditions::from_mapping(&conditions.as_dict()), conditions);
    }
}
