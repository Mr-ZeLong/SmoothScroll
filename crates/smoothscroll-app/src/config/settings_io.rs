//! Settings file I/O: load/interpret/backup, atomic writes and import parsing.

use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::{AppSettings, CURRENT_SCHEMA_VERSION};
use smoothscroll_platform as platform;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::lock::SettingsLock;
use super::paths::AppPaths;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteLockKind {
    NewerSchema,
    Corrupt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteLockInfo {
    pub kind: WriteLockKind,
    pub backup: Option<PathBuf>,
    pub disk_version: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub settings: AppSettings,
    pub write_lock: Option<WriteLockInfo>,
    pub loaded_from_disk: bool,
    /// FNV-1a content signature of the exact bytes this load read from disk
    /// (`None` when the file was missing or could not be read at all). Callers
    /// that cache a "last seen" signature for change detection must use this
    /// value instead of hashing the file again after the load: a concurrent
    /// writer replacing the file in between would otherwise cache the newer
    /// content's signature while keeping these older in-memory settings, so the
    /// next poll would skip the change indefinitely (audit R-4 / P2-9).
    pub signature: Option<u64>,
}

/// Load settings with the same safety behavior as the v1.41 app: a corrupt
/// file is backed up and the app starts from defaults with automatic saving
/// locked; a file written by a newer schema is read (unknown fields preserved)
/// but never overwritten until the user explicitly unlocks or resets.
pub fn load_settings(path: &Path, log_paths: &AppPaths) -> LoadedSettings {
    load_settings_inner(path, log_paths, true)
}

/// Read-only variant of [`load_settings`] for the `--ui-only` preview:
/// sanitization, in-memory default-style migration and corrupt/newer-schema
/// write-lock detection behave exactly the same, but nothing is ever written
/// into the config dir — no migration save and no corrupt/unreadable backup.
/// The preview therefore never mutates a config dir it is only inspecting.
pub fn load_settings_read_only(path: &Path, log_paths: &AppPaths) -> LoadedSettings {
    load_settings_inner(path, log_paths, false)
}

fn load_settings_inner(path: &Path, log_paths: &AppPaths, persist: bool) -> LoadedSettings {
    let now = unix_now();
    match read_settings_text(path) {
        Ok(Some(text)) => interpret_settings_text(path, &text, log_paths, now, persist),
        Ok(None) => LoadedSettings {
            settings: initial_settings(),
            write_lock: None,
            loaded_from_disk: false,
            signature: None,
        },
        // A non-UTF8 payload is not a transient read race and was never
        // retried: tag it `corrupt` like the poll path (not `unreadable`) and
        // do not claim "after retries".
        Err(err) if err.kind() == io::ErrorKind::InvalidData => corrupt_result(
            path,
            log_paths,
            now,
            "corrupt",
            &format!("settings file is not valid UTF-8: {err}"),
            persist,
            best_effort_file_signature(path),
        ),
        Err(err) => corrupt_result(
            path,
            log_paths,
            now,
            "unreadable",
            &format!("failed to read {} after retries: {err}", path.display()),
            persist,
            best_effort_file_signature(path),
        ),
    }
}

/// Stable content signature (FNV-1a 64) for small config files. Polling paths
/// compare this instead of the modification time alone: FAT/exFAT (2 s /
/// 10 ms), SMB shares and same-tick rewrites can keep the mtime unchanged
/// while the contents changed.
pub fn file_signature(path: &Path) -> Option<u64> {
    fs::read(path).ok().map(|bytes| fnv1a64(&bytes))
}

/// Best-effort signature of the file's current bytes for a path whose normal
/// reader failed (e.g. non-UTF8 payload or a transient sharing error). `None`
/// when even a raw read fails.
fn best_effort_file_signature(path: &Path) -> Option<u64> {
    fs::read(path).ok().map(|bytes| fnv1a64(&bytes))
}

/// FNV-1a 64 over raw bytes: the one content-signature primitive shared by
/// [`file_signature`], [`LoadedSettings::signature`] and the legacy-cleanup
/// stale-snapshot check in `legacy.rs`. `pub(crate)` so callers can compare a
/// re-read text against a [`LoadedSettings::signature`] without re-hashing
/// through the filesystem.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Identity of a settings file that last failed to load, used to confirm
/// persistent corruption across poll ticks without sleeping or backing up a
/// half-written file on first sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PollFailureKey {
    modified: Option<SystemTime>,
    len: u64,
}

static POLL_FAILURES: LazyLock<Mutex<HashMap<PathBuf, PollFailureKey>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Remember that `path` failed to load at its current `(mtime, len)`. Returns
/// `true` only when the same unchanged file already failed on an earlier poll
/// tick, i.e. corruption is confirmed and a backup may be written. A changed
/// file or a successful load resets the remembered failure.
fn poll_failure_confirmed(path: &Path) -> bool {
    let Some(key) = fs::metadata(path).ok().map(|meta| PollFailureKey {
        modified: meta.modified().ok(),
        len: meta.len(),
    }) else {
        clear_poll_failure(path);
        return false;
    };
    let mut failures = POLL_FAILURES.lock().unwrap_or_else(|p| p.into_inner());
    if failures.get(path) == Some(&key) {
        failures.remove(path);
        true
    } else {
        failures.insert(path.to_path_buf(), key);
        false
    }
}

fn clear_poll_failure(path: &Path) {
    POLL_FAILURES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(path);
}

/// Paths observed missing while the caller held a write lock (one entry = one
/// confirmation tick). Keyed by settings path so the runtime poll and the UI
/// child poll each confirm independently in their own process.
static MISSING_LOCKED_POLLS: LazyLock<Mutex<HashMap<PathBuf, ()>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Two-tick confirmation that a write-locked settings file was deleted by the
/// user (the recovery path for a corrupt/unreadable/newer-schema file that
/// refuses writes): a single missing observation could be a transient
/// replace/antivirus window, so the second consecutive poll with no file at
/// `path` confirms it and the write lock may be cleared. Seeing the file
/// present again (or calling [`reset_missing_write_locked_confirmation`])
/// resets the tracker so a later deletion needs two fresh ticks.
pub fn missing_write_locked_confirmed(path: &Path) -> bool {
    if path.exists() {
        reset_missing_write_locked_confirmation(path);
        return false;
    }
    let mut pending = MISSING_LOCKED_POLLS
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if pending.remove(path).is_some() {
        true
    } else {
        pending.insert(path.to_path_buf(), ());
        false
    }
}

/// Reset the missing-while-write-locked confirmation state for `path` (called
/// whenever a poll sees the file present/loadable again).
pub fn reset_missing_write_locked_confirmation(path: &Path) {
    MISSING_LOCKED_POLLS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(path);
}

/// Reload settings while the runtime/UI is polling the file.
///
/// This path never sleeps, retries reads, or writes a backup on the first bad
/// sighting (so a half-written or still-being-flushed file cannot cause backup
/// churn or a spurious write-lock). Missing files, transient read errors and
/// first parse/non-UTF8 failures return `None`: callers keep their current
/// in-memory settings and retry on the next poll tick instead of adopting
/// fresh defaults or latching a corrupt write-lock.
///
/// If a later tick sees the same unchanged file (`mtime` + length) still
/// unparsable, corruption is confirmed: one backup is written and the
/// backed-up corrupt-lock result is returned so the UI can surface recovery.
/// Non-UTF8 payloads follow the same two-tick rule. Startup
/// [`load_settings`] keeps its bounded read retries and immediate backup.
pub fn load_settings_for_poll(path: &Path, log_paths: &AppPaths) -> Option<LoadedSettings> {
    load_settings_for_poll_inner(path, log_paths, None)
}

/// Single-read poll variant: returns `None` without parsing when the file's
/// content signature already equals `last_signature`, avoiding the separate
/// hash pass + second file read of [`file_signature`] followed by
/// [`load_settings_for_poll`].
pub fn load_settings_for_poll_if_changed(
    path: &Path,
    log_paths: &AppPaths,
    last_signature: Option<u64>,
) -> Option<LoadedSettings> {
    load_settings_for_poll_inner(path, log_paths, last_signature)
}

fn load_settings_for_poll_inner(
    path: &Path,
    log_paths: &AppPaths,
    last_signature: Option<u64>,
) -> Option<LoadedSettings> {
    let now = unix_now();
    match read_settings_text_once(path) {
        Ok(Some(text)) => {
            if last_signature == Some(fnv1a64(text.as_bytes())) {
                return None;
            }
            match serde_json::from_str::<AppSettings>(&text) {
                Ok(settings) => {
                    clear_poll_failure(path);
                    Some(interpret_parsed(
                        path,
                        Ok(settings),
                        log_paths,
                        now,
                        Some(&text),
                        true,
                    ))
                }
                Err(err) => {
                    if !poll_failure_confirmed(path) {
                        return None;
                    }
                    Some(interpret_parsed(
                        path,
                        Err(err),
                        log_paths,
                        now,
                        Some(&text),
                        true,
                    ))
                }
            }
        }
        Ok(None) => {
            clear_poll_failure(path);
            None
        }
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            if !poll_failure_confirmed(path) {
                return None;
            }
            Some(corrupt_result(
                path,
                log_paths,
                now,
                "corrupt",
                &format!("settings parse failed: {err}"),
                true,
                best_effort_file_signature(path),
            ))
        }
        // Transient sharing/access race: keep current state, retry next poll.
        Err(_) => None,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read the settings file, retrying a few times on transient Windows sharing /
/// antivirus / rename races. `Ok(None)` means the file does not exist.
fn read_settings_text(path: &Path) -> io::Result<Option<String>> {
    const RETRY_DELAYS_MS: [u64; 4] = [0, 5, 20, 50];
    let mut last_err = None;
    for delay_ms in RETRY_DELAYS_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::read_to_string(path) {
            Ok(text) => return Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            // A non-UTF8 payload is not transient; do not burn retries on it.
            Err(err) if err.kind() == io::ErrorKind::InvalidData => return Err(err),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("settings read failed")))
}

/// Single non-blocking read for the poll path. `Ok(None)` means missing;
/// non-UTF8 and sharing/access errors are returned as `Err` to the caller.
fn read_settings_text_once(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn interpret_settings_text(
    path: &Path,
    text: &str,
    log_paths: &AppPaths,
    now: u64,
    persist: bool,
) -> LoadedSettings {
    interpret_parsed(
        path,
        serde_json::from_str::<AppSettings>(text),
        log_paths,
        now,
        Some(text),
        persist,
    )
}

fn interpret_parsed(
    path: &Path,
    parsed: Result<AppSettings, serde_json::Error>,
    log_paths: &AppPaths,
    now: u64,
    original_text: Option<&str>,
    persist: bool,
) -> LoadedSettings {
    match parsed {
        Ok(mut settings) => {
            let disk_version = settings.settings_schema_version;
            let newer = disk_version > CURRENT_SCHEMA_VERSION;
            // Signature of the exact text this load read. If a persisted
            // migration below rewrites the file, the signature is updated to
            // the post-migration bytes so startup legacy cleanup sees the file
            // as unchanged since load (and cleans legacy keys the same launch)
            // instead of mistaking the migration write for a concurrent save.
            let mut signature = original_text.map(|text| fnv1a64(text.as_bytes()));
            settings.sanitize();
            // Presets were removed in favour of one built-in default feel.
            // Configs still carrying one of the old preset value tables are
            // upgraded once; custom hand-tuned settings are left alone.
            if !newer {
                let migration = settings.migrate_default_style();
                if migration.changed {
                    match migration.replaced_preset {
                        Some(preset) => log_paths.log(&format!(
                            "default style migration: old preset '{preset}' -> built-in default"
                        )),
                        None if migration.upgraded_previous_default => log_paths.log(
                            "default style migration: v1 Legacy default -> Apple-style Physics 120/400/20/2.5 (flick momentum)",
                        ),
                        None if migration.upgraded_apple_default => {
                            let mut line = "default style migration: stock Physics 144/260/20/4 -> Apple-style Physics 120/400/20/2.5 (flick momentum)".to_owned();
                            if migration.removed_passthrough_apps {
                                line.push_str("; removed WeChat pass-through (reverted to Physics)");
                            }
                            log_paths.log(&line);
                        }
                        None if migration.upgraded_v5_default => log_paths.log(
                            "default style migration: v5 Apple-style Physics 144/500/15/1.5 -> refined Apple-style Physics 120/400/20/2.5 (flick momentum)",
                        ),
                        None if migration.removed_passthrough_apps => log_paths.log(
                            "default migration: removed WeChat pass-through (reverted to Physics)",
                        ),
                        None => log_paths
                            .log("default style migration: custom style kept, marker updated"),
                    }
                    // Persist under the cross-process settings lock and only
                    // if the file is still byte-identical to what we parsed:
                    // a concurrent runtime toggle or UI save must never be
                    // overwritten by a migration write. If the lock is busy or
                    // the file changed, the migration stays in memory only and
                    // is re-derived on the next load/save.
                    // `--ui-only` (read-only preview) keeps the migration in
                    // memory only and never writes the file.
                    if !persist {
                        log_paths.log(
                            "default style migration: applied in memory only (read-only preview; not persisted)",
                        );
                    } else {
                        let persisted = match SettingsLock::acquire_timeout(
                            &log_paths.config_dir,
                            Duration::from_millis(500),
                        ) {
                            Some(_guard) => {
                                let unchanged = original_text.is_some_and(|text| {
                                    fs::read_to_string(path).ok().as_deref() == Some(text)
                                });
                                if unchanged {
                                    match save_settings_with_signature(path, &settings) {
                                        Ok(saved_signature) => {
                                            // The migration enforces the current
                                            // schema/style marker, so the
                                            // on-disk bytes changed; cache the
                                            // exact bytes we just wrote.
                                            signature = Some(saved_signature);
                                            true
                                        }
                                        Err(err) => {
                                            log_paths.log(&format!(
                                                "default style migration could not be persisted: {err}"
                                            ));
                                            false
                                        }
                                    }
                                } else {
                                    false
                                }
                            }
                            None => false,
                        };
                        if !persisted && migration.changed {
                            log_paths.log(
                                "default style migration: not persisted now (settings lock busy or file changed concurrently); will retry on the next load",
                            );
                        }
                    }
                }
            }
            let write_lock = if newer {
                Some(WriteLockInfo {
                    kind: WriteLockKind::NewerSchema,
                    backup: None,
                    disk_version: Some(disk_version),
                })
            } else {
                None
            };
            if newer {
                log_paths.log(&format!(
                    "settings schema v{disk_version} is newer than supported v{CURRENT_SCHEMA_VERSION}; writes locked"
                ));
            }
            LoadedSettings {
                settings,
                write_lock,
                loaded_from_disk: true,
                signature,
            }
        }
        Err(err) => corrupt_result(
            path,
            log_paths,
            now,
            "corrupt",
            &format!("settings parse failed: {err}"),
            persist,
            original_text.map(|text| fnv1a64(text.as_bytes())),
        ),
    }
}

/// Keep at most this many corrupt/unreadable backups per tag in the config dir
/// (`settings.corrupt-*.json`, `settings.unreadable-*.json`).
pub(crate) const CORRUPT_BACKUP_KEEP: usize = 5;

/// Backup the unreadable/corrupt file and return the defaults-plus-write-lock
/// result shared by load and poll paths. Only logs "backed up to ..." when a
/// backup copy actually exists (a failed copy is logged as "could not back
/// up", and the write-lock's `backup` stays `None`). In read-only preview mode
/// no copy is made and the log says so.
fn corrupt_result(
    path: &Path,
    log_paths: &AppPaths,
    now: u64,
    tag: &str,
    detail: &str,
    persist: bool,
    signature: Option<u64>,
) -> LoadedSettings {
    let (backup, message) = if persist {
        match backup_corrupt_file(path, tag, now) {
            Ok(backup) => {
                let message = format!("{detail}; backed up to {}", backup.display());
                (Some(backup), message)
            }
            Err(err) => (None, format!("{detail}; could not back up a copy: {err}")),
        }
    } else {
        (
            None,
            format!("{detail}; read-only preview: write lock applied in memory, no backup written"),
        )
    };
    log_paths.log(&message);
    LoadedSettings {
        settings: AppSettings::default(),
        write_lock: Some(WriteLockInfo {
            kind: WriteLockKind::Corrupt,
            backup,
            disk_version: None,
        }),
        loaded_from_disk: false,
        signature,
    }
}

/// Backup one corrupt/unreadable settings file into the config dir as
/// `settings.<tag>-<unix>.json`:
///
/// * an identical existing backup (same length + content) is reused instead of
///   copying the same payload again — every UI-child startup re-runs
///   `load_settings`, and a persistently corrupt file must not accumulate one
///   copy per UI open;
/// * a different payload gets a fresh timestamped file (bumping the stamp if
///   a same-second backup already holds different content);
/// * only the newest [`CORRUPT_BACKUP_KEEP`] backups per tag are retained;
/// * failures are returned as `Err` so the caller logs "could not back up".
fn backup_corrupt_file(path: &Path, tag: &str, now: u64) -> Result<PathBuf, String> {
    let bytes = fs::read(path).map_err(|err| format!("cannot read source: {err}"))?;
    let hash = fnv1a64(&bytes);
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("settings");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("json");
    let prefix = format!("{stem}.{tag}-");
    let suffix = format!(".{ext}");
    let existing = corrupt_backup_entries(dir, &prefix, &suffix);
    if let Some(identical) = find_identical_backup(&existing, bytes.len() as u64, hash, &bytes) {
        prune_corrupt_backups(dir, &prefix, &suffix, CORRUPT_BACKUP_KEEP, Some(&identical));
        return Ok(identical);
    }
    // Stamp strictly after every existing backup for this tag (and never
    // before `now`): same-second backups must sort newest, and a stamp freed
    // by retention pruning must never be reused — reusing an older stamp would
    // sort the new backup as the oldest and let pruning delete fresh backups.
    let next_stamp = existing
        .last()
        .map(|(stamp, _)| stamp.saturating_add(1))
        .unwrap_or(0);
    let stamp = now.max(next_stamp);
    let candidate = path.with_file_name(format!("{stem}.{tag}-{stamp}.{ext}"));
    match fs::copy(path, &candidate) {
        Ok(_) => {
            prune_corrupt_backups(dir, &prefix, &suffix, CORRUPT_BACKUP_KEEP, Some(&candidate));
            Ok(candidate)
        }
        Err(err) => {
            let _ = fs::remove_file(&candidate);
            Err(format!("copy failed: {err}"))
        }
    }
}

/// Existing backups for one tag in `dir`, sorted oldest → newest by the unix
/// stamp in the file name.
fn corrupt_backup_entries(dir: &Path, prefix: &str, suffix: &str) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stamp) = name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
        else {
            continue;
        };
        let Ok(stamp) = stamp.parse::<u64>() else {
            continue;
        };
        let path = entry.path();
        if path.is_file() {
            found.push((stamp, path));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    found
}

/// Newest existing backup in `entries` whose bytes equal the source (`len` +
/// FNV-1a hash prefilter, then exact byte compare).
fn find_identical_backup(
    entries: &[(u64, PathBuf)],
    len: u64,
    hash: u64,
    bytes: &[u8],
) -> Option<PathBuf> {
    for (_, path) in entries.iter().rev() {
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        if meta.len() != len {
            continue;
        }
        let Ok(candidate) = fs::read(path) else {
            continue;
        };
        if candidate.len() as u64 == len && fnv1a64(&candidate) == hash && candidate == bytes {
            return Some(path.clone());
        }
    }
    None
}

/// Retain only the newest `keep` backups for one tag. `protect` is always kept
/// (the backup just created/reused), so retention can never delete the path
/// handed back to the caller.
fn prune_corrupt_backups(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    keep: usize,
    protect: Option<&Path>,
) {
    let entries = corrupt_backup_entries(dir, prefix, suffix);
    let mut keep_paths: Vec<PathBuf> = Vec::new();
    if let Some(protect) = protect {
        if entries.iter().any(|(_, path)| path == protect) {
            keep_paths.push(protect.to_path_buf());
        }
    }
    for (_, path) in entries.iter().rev() {
        if keep_paths.len() >= keep {
            break;
        }
        if !keep_paths.contains(path) {
            keep_paths.push(path.clone());
        }
    }
    for (_, path) in entries {
        if !keep_paths.contains(&path) {
            let _ = fs::remove_file(&path);
        }
    }
}

fn initial_settings() -> AppSettings {
    // Fresh install: pick a sane language from the OS UI language (Windows
    // `GetUserDefaultUILanguage`, via the platform layer) if it is one we
    // ship; `LANG` is only a secondary fallback for unusual environments, and
    // unsupported locales fall back to English.
    AppSettings {
        language: initial_language(
            platform::system_ui_language().as_deref(),
            std::env::var("LANG").ok().as_deref(),
        ),
        ..AppSettings::default()
    }
}

/// Choose the fresh-install UI language from the OS UI language tag and a
/// secondary `LANG` fallback: the first candidate that normalizes to a shipped
/// locale wins (e.g. `zh-CN`/`zh-TW` → `zh`, `pt-BR`/`pt-PT` → `pt-BR`,
/// `de-DE` → `de`); unsupported tags are skipped; English is the default.
/// Pure helper (env values injected) so the selection is unit-testable.
pub(crate) fn initial_language(platform_tag: Option<&str>, lang_env: Option<&str>) -> String {
    for candidate in [platform_tag, lang_env].into_iter().flatten() {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            continue;
        }
        let locale = crate::i18n::normalize_locale(candidate);
        if locale != "en" {
            return locale;
        }
        // An explicit English OS language wins over a leftover `LANG`.
        if candidate.to_ascii_lowercase().starts_with("en") {
            return "en".to_owned();
        }
    }
    "en".to_owned()
}

/// Backoff before retrying a failed settings save: 0.5 s, 1 s, 2 s, 4 s, then
/// capped at 8 s. Shared by the tray runtime and the UI child so transient
/// antivirus/indexer locks recover quickly without hot-looping.
pub fn save_retry_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(4);
    let ms = 500u64.saturating_mul(1u64 << shift);
    Duration::from_millis(ms.min(8_000))
}

const RENAME_RETRY_DELAYS_MS: [u64; 4] = [0, 10, 30, 80];

fn unique_tmp_path(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    path.with_file_name(format!(".{base}.tmp-{pid}-{nanos:x}-{seq:x}"))
}

/// Atomically replace `path` with `bytes` (durable): write a uniquely named
/// sibling temp file, flush it with `sync_all` (`FlushFileBuffers`), then rename
/// it over the destination, retrying transient Windows sharing/antivirus
/// failures. The live destination is **never removed**: if every rename attempt
/// fails the previous file stays intact and the temp file is cleaned up.
/// Readers therefore always see either the old or the new file.
///
/// Use this for `settings.json` (the only file whose durability across power
/// loss matters). Ephemeral IPC/state files must use
/// [`write_file_atomic_nodurable`] instead: the fsync costs milliseconds of
/// blocking on the runtime main loop / UI frame thread for no benefit.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_file_atomic_inner(path, bytes, true)
}

/// Atomically replace `path` with `bytes` **without** forcing the data to disk
/// (no `sync_all`). Same old-or-new visibility and rename-retry behaviour as
/// [`write_file_atomic`], for ephemeral IPC/state files (`ui-runtime.json`,
/// `ui-request.json`, `second-instance.json`, `runtime-cookie`, `quit-request`)
/// where only process-crash atomicity is needed and a `FlushFileBuffers` stall
/// on the runtime main loop (or UI frame thread) is pure overhead (audit P2-5).
pub fn write_file_atomic_nodurable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_file_atomic_inner(path, bytes, false)
}

fn write_file_atomic_inner(path: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = unique_tmp_path(path);
    let write_res = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        if durable {
            // Make the new contents durable before the atomic rename: otherwise
            // a power loss / hard reset after the rename can leave the
            // destination pointing at stale or zero-length data even though the
            // old file was already replaced.
            file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    let mut last_err = None;
    for delay_ms in RENAME_RETRY_DELAYS_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
}

/// Save settings atomically (see [`write_file_atomic`]). The caller checks
/// `write_lock` before calling; the destination is never deleted on failure.
pub fn save_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    save_settings_with_signature(path, settings).map(|_| ())
}

/// Like [`save_settings`], but returns the FNV-1a signature of the exact bytes
/// written so callers under the settings lock can cache it without re-reading
/// and re-hashing the file from disk.
pub fn save_settings_with_signature(path: &Path, settings: &AppSettings) -> io::Result<u64> {
    let mut to_save = settings.clone();
    to_save.settings_schema_version = CURRENT_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let bytes = json.as_bytes();
    write_file_atomic(path, bytes)?;
    Ok(fnv1a64(bytes))
}
/// Parse an imported backup file. Returns a settings value on success.
pub fn parse_imported_settings(path: &Path) -> Result<AppSettings, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read file: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid JSON: {e}"))?;
    // Accept either a raw settings object or a `{ "settings": {...} }` wrapper.
    let candidate = if value.get("settings_schema_version").is_some()
        || value.get("step_size_px").is_some()
        || value.get("motion_options").is_some()
    {
        value
    } else if let Some(inner) = value.get("settings") {
        inner.clone()
    } else {
        return Err("not a SmoothScroll settings backup".to_owned());
    };
    let mut settings: AppSettings =
        serde_json::from_value(candidate).map_err(|e| format!("unexpected settings shape: {e}"))?;
    if settings.settings_schema_version > CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "settings schema v{} is newer than supported v{}; refusing to import",
            settings.settings_schema_version, CURRENT_SCHEMA_VERSION
        ));
    }
    settings.sanitize();
    let _ = settings.migrate_default_style();
    Ok(settings)
}
