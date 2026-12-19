//! Persisted daily stats file I/O (`stats.json`).

use std::fs;
use std::io;
use std::path::Path;

use smoothscroll_core::stats::DailyStats;

use super::settings_io::write_file_atomic;

/// Load the persisted daily stats for the local day `today`.
///
/// The runtime is the only `stats.json` writer (via [`write_stats`]); this
/// loader preserves the old `StatsTracker::load` semantics used by the
/// Tauri app: missing, unreadable or corrupt files fall back to an empty day,
/// and a stored day other than `today` rolls over to a fresh empty day instead
/// of carrying yesterday's totals into today. Parsing never mutates the file.
pub fn load_stats(path: &Path, today: &str) -> DailyStats {
    let mut stats = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<DailyStats>(&text).ok())
        .unwrap_or_default();
    if stats.date != today {
        stats = DailyStats::new(today);
    }
    stats
}

/// Persist `stats` as pretty JSON atomically via [`write_file_atomic`], so a
/// concurrent reader (the UI child's live stats refresh) only ever observes
/// the old or the new complete file, never a partial write.
pub fn write_stats(path: &Path, stats: &DailyStats) -> io::Result<()> {
    let json = serde_json::to_string_pretty(stats)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_atomic(path, json.as_bytes())
}
