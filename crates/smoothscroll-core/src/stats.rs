//! Local-only daily scroll statistics, compatible with the existing
//! `stats.json` file in `%APPDATA%\SmoothScroll\SmoothScroll\config`.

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
    pub profile_switches: u64,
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
            profile_switches: 0,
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
        if !pixels.is_finite() || pixels <= 0.0 {
            return;
        }
        self.total_scroll_distance_px += pixels;
        let key = canonical_process_key(process);
        let key = if key.is_empty() {
            "unknown".to_owned()
        } else {
            key
        };
        *self.app_distances.entry(key).or_insert(0.0) += pixels;
    }

    pub fn record_active(&mut self, ms: u64) {
        self.active_time_ms = self.active_time_ms.saturating_add(ms);
    }

    pub fn record_velocity(&mut self, pixels_per_second: f64) {
        if pixels_per_second.is_finite() && pixels_per_second > self.peak_velocity {
            self.peak_velocity = pixels_per_second;
        }
    }

    pub fn record_profile_switch(&mut self) {
        self.profile_switches = self.profile_switches.saturating_add(1);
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

    /// Convert accumulated wheel units to an approximate pixel distance for
    /// display/stats. The existing app stores pixel-equivalent units where one
    /// standard wheel notch (120 units) equals the configured step size; we
    /// record distances directly from the effective step size instead.
    pub fn notches_for_units(units: i32) -> u64 {
        (units.unsigned_abs() as u64) / 120
    }
}

/// Persisted stats accumulator. Older builds keep only one day; we keep the
/// same JSON shape and roll over when the date changes.
#[derive(Clone, Debug, Default)]
pub struct StatsTracker {
    pub today: DailyStats,
    dirty: bool,
}

impl StatsTracker {
    pub fn load(path: &std::path::Path, today: &str) -> Self {
        let mut stats = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<DailyStats>(&text).ok())
            .unwrap_or_default();
        if stats.date != today {
            stats = DailyStats::new(today);
        }
        Self {
            today: stats,
            dirty: false,
        }
    }

    pub fn ensure_date(&mut self, today: &str) {
        if self.today.ensure_date(today) {
            self.dirty = true;
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn save_if_dirty(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.today)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        self.dirty = false;
        Ok(())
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
}
