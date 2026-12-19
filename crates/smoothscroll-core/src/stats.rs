//! Local-only daily scroll statistics, compatible with the existing
//! `stats.json` file in `%APPDATA%\SmoothScroll\SmoothScroll\config`.
//!
//! This module is the pure data model only: the app runtime owns loading,
//! rolling over and writing `stats.json`.

use crate::settings::canonical_process_key;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyStats {
    /// Local date in `YYYY-MM-DD`.
    pub date: String,
    pub total_scroll_distance_px: f64,
    pub total_notches: u64,
    pub active_time_ms: u64,
    pub app_distances: BTreeMap<String, f64>,
    pub peak_velocity: f64,
}

impl Default for DailyStats {
    fn default() -> Self {
        Self {
            date: String::new(),
            total_scroll_distance_px: 0.0,
            total_notches: 0,
            active_time_ms: 0,
            app_distances: BTreeMap::new(),
            peak_velocity: 0.0,
        }
    }
}

impl DailyStats {
    pub fn new(date: impl Into<String>) -> Self {
        Self {
            date: date.into(),
            ..Self::default()
        }
    }

    /// Roll over to a new local day, returning true when the date changed.
    pub fn ensure_date(&mut self, today: &str) -> bool {
        if self.date == today {
            return false;
        }
        *self = Self::new(today);
        true
    }

    pub fn record_notch(&mut self, notches: u64) {
        self.total_notches = self.total_notches.saturating_add(notches);
    }

    pub fn record_distance(&mut self, process: &str, pixels: f64) {
        let key = canonical_process_key(process);
        self.record_distance_key(&key, pixels);
    }

    /// Record distance against an already-canonical app key (see
    /// [`canonical_process_key`]), avoiding re-canonicalisation on hot paths
    /// that cache the key. An empty key is stored as `"unknown"`; existing
    /// entries are updated in place without allocating.
    pub fn record_distance_key(&mut self, canonical_key: &str, pixels: f64) {
        if !pixels.is_finite() || pixels <= 0.0 {
            return;
        }
        self.total_scroll_distance_px += pixels;
        let key = if canonical_key.is_empty() {
            "unknown"
        } else {
            canonical_key
        };
        match self.app_distances.get_mut(key) {
            Some(total) => *total += pixels,
            None => {
                self.app_distances.insert(key.to_owned(), pixels);
            }
        }
    }

    pub fn record_active(&mut self, ms: u64) {
        self.active_time_ms = self.active_time_ms.saturating_add(ms);
    }

    pub fn record_velocity(&mut self, pixels_per_second: f64) {
        if pixels_per_second.is_finite() && pixels_per_second > self.peak_velocity {
            self.peak_velocity = pixels_per_second;
        }
    }

    /// Top apps by distance, descending.
    pub fn top_apps(&self, limit: usize) -> Vec<(String, f64)> {
        let mut items: Vec<(String, f64)> = self
            .app_distances
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        items.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        items.truncate(limit);
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_stats_shape_deserializes() {
        let sample = r#"{
          "date": "2026-12-18",
          "total_scroll_distance_px": 8143278.0,
          "total_notches": 12862,
          "active_time_ms": 594233,
          "app_distances": {"msedge": 6261135.0, "Feishu": 285935.0, "Code": 1596208.0},
          "profile_switches": 0,
          "peak_velocity": 19.565537299287044
        }"#;
        let stats: DailyStats = serde_json::from_str(sample).unwrap();
        assert_eq!(stats.total_notches, 12862);
        assert_eq!(stats.top_apps(2)[0].0, "msedge");
        assert_eq!(stats.top_apps(2).len(), 2);
        // `profile_switches` was never incremented; it is dropped on rewrite.
        assert!(!serde_json::to_string(&stats)
            .unwrap()
            .contains("profile_switches"));
    }

    #[test]
    fn tracking_and_rollover() {
        let mut stats = DailyStats::new("2026-12-18");
        stats.record_notch(2);
        stats.record_distance("Chrome.exe", 144.0);
        stats.record_distance("chrome", 56.0);
        assert_eq!(stats.total_notches, 2);
        assert_eq!(stats.total_scroll_distance_px, 200.0);
        assert_eq!(stats.app_distances.get("chrome"), Some(&200.0));
        stats.record_velocity(500.0);
        stats.record_velocity(300.0);
        assert_eq!(stats.peak_velocity, 500.0);
        assert!(stats.ensure_date("2026-12-19"));
        assert_eq!(stats.total_notches, 0);
        assert_eq!(stats.date, "2026-12-19");
    }

    #[test]
    fn record_distance_key_matches_record_distance_without_duplicate_keys() {
        let mut by_name = DailyStats::new("2026-12-18");
        let mut by_key = DailyStats::new("2026-12-18");
        let inputs: &[(&str, f64)] = &[
            ("Chrome.exe", 144.0),
            ("chrome", 56.0),
            (
                r"C:\Program Files\Google\Chrome\Application\CHROME.EXE",
                30.0,
            ),
            ("", 12.0),
            ("   ", 8.0),
            ("Feishu", 100.0),
            // Invalid distances are ignored before any key is touched, so
            // they must not add or zero out entries on either path.
            ("Feishu", 0.0),
            ("Feishu", -5.0),
            ("Feishu", f64::NAN),
            ("Feishu", f64::INFINITY),
        ];
        for (process, pixels) in inputs {
            let key = crate::settings::canonical_process_key(process);
            by_name.record_distance(process, *pixels);
            by_key.record_distance_key(&key, *pixels);
        }
        assert_eq!(
            by_name.total_scroll_distance_px,
            by_key.total_scroll_distance_px
        );
        assert_eq!(by_key.total_scroll_distance_px, 350.0);
        assert_eq!(by_name.app_distances, by_key.app_distances);
        // Canonicalisation folds Chrome.exe/CHROME.EXE into one `chrome` entry
        // and both empty forms into one `unknown` entry: no duplicate keys.
        assert_eq!(by_key.app_distances.len(), 3);
        assert_eq!(by_key.app_distances.get("chrome"), Some(&230.0));
        assert_eq!(by_key.app_distances.get("unknown"), Some(&20.0));
        assert_eq!(by_key.app_distances.get("feishu"), Some(&100.0));
    }
}
