//! Merged read-modify-write updates of `settings.json` under the settings lock.

use std::io;
use std::path::Path;
use std::time::Duration;

use smoothscroll_core::settings::AppSettings;

use super::lock::SettingsLock;
use super::paths::AppPaths;
use super::settings_io::{file_signature, load_settings_for_poll, save_settings, WriteLockInfo};

/// Merge a UI edit (`base` → `edited`) onto the latest settings read from disk.
/// Fields the UI did not change keep `latest` (e.g. the runtime's `enabled`
/// toggle); fields the UI changed are applied. Implemented over JSON values so
/// nested structs, maps and unknown `extra` fields survive; arrays/scalars the
/// UI changed replace the latest value.
pub fn merge_settings_diff(
    base: &AppSettings,
    edited: &AppSettings,
    latest: &AppSettings,
) -> AppSettings {
    let (Ok(base_v), Ok(edited_v), Ok(latest_v)) = (
        serde_json::to_value(base),
        serde_json::to_value(edited),
        serde_json::to_value(latest),
    ) else {
        return edited.clone();
    };
    let merged_v = merge_json_diff(&base_v, &edited_v, &latest_v);
    let mut merged: AppSettings =
        serde_json::from_value(merged_v).unwrap_or_else(|_| edited.clone());
    merged.sanitize();
    merged
}

fn merge_json_diff(
    base: &serde_json::Value,
    edited: &serde_json::Value,
    latest: &serde_json::Value,
) -> serde_json::Value {
    use serde_json::Value;
    if base == edited {
        return latest.clone();
    }
    match (base, edited, latest) {
        (Value::Object(b), Value::Object(e), Value::Object(l)) => {
            let mut out = l.clone();
            for (key, edited_value) in e {
                match b.get(key) {
                    Some(base_value) => {
                        // R16: the UI did not change this key and the latest
                        // disk state deleted it (e.g. an unknown/future field
                        // removed externally). Leave it absent instead of
                        // resurrecting it as JSON `null`; only a key the UI
                        // actually changed may be re-added by the UI edit.
                        if !l.contains_key(key) && base_value == edited_value {
                            continue;
                        }
                        let latest_value = l.get(key).unwrap_or(&Value::Null);
                        out.insert(
                            key.clone(),
                            merge_json_diff(base_value, edited_value, latest_value),
                        );
                    }
                    // New key added by the UI.
                    None => {
                        out.insert(key.clone(), edited_value.clone());
                    }
                }
            }
            // Keys the UI deleted (present in base, absent in edited).
            for key in b.keys() {
                if !e.contains_key(key) {
                    out.remove(key);
                }
            }
            Value::Object(out)
        }
        // Arrays, scalars or type changes: the UI's changed value wins.
        _ => edited.clone(),
    }
}

/// Result of a merged read-modify-write of `settings.json`.
#[derive(Debug)]
pub enum SettingsSaveOutcome {
    Saved {
        settings: AppSettings,
        /// FNV-1a content signature of the bytes written to `settings.json`,
        /// computed while the settings lock is still held. Callers cache this
        /// to detect later on-disk changes without re-reading/re-hashing the
        /// file after releasing the lock: a concurrent writer may replace the
        /// file in between, and caching the newer content's signature while
        /// keeping this older snapshot in memory would hide that change
        /// (audit P2-9).
        signature: u64,
    },
    WriteLocked {
        write_lock: Option<WriteLockInfo>,
    },
}

/// Serialize a read-modify-write of `settings.json` under the cross-process
/// settings lock: reload the latest disk settings, apply `update` to them,
/// sanitize and atomically save. Returns `WriteLocked` without writing when the
/// on-disk file is newer-schema or corrupt. A missing file falls back to
/// `fallback` (fresh install); a busy settings lock or a transiently unreadable
/// existing file returns `WouldBlock` so the caller retries instead of
/// clobbering it. Uses the default 5 s lock wait for startup/cleanup paths.
#[allow(dead_code)] // kept for tests/compat; runtime paths use explicit bounded timeouts
pub fn update_settings<F>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
{
    update_settings_with(paths, fallback, update, SettingsLock::acquire)
}

/// Like [`update_settings`] but with a short explicit lock wait. Used on the
/// UI frame thread and the runtime toggle loop, where a held lock should fail
/// fast (`WouldBlock`) so the caller's pending/dirty retry or save backoff can
/// handle it instead of stalling the frame/runtime loop.
pub fn update_settings_timeout<F>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
    timeout: Duration,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
{
    update_settings_with(paths, fallback, update, move |dir: &Path| {
        SettingsLock::acquire_timeout(dir, timeout)
    })
}

/// Shared implementation behind [`update_settings`], taking the lock-acquire
/// function explicitly so tests can exercise the file-lock fallback path
/// (`SettingsLock::acquire_file_lock`) directly. If the lock cannot be
/// acquired within its timeout the call returns `WouldBlock` without reading
/// or writing settings, so callers retry rather than writing unlocked.
pub(crate) fn update_settings_with<F, A>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
    acquire_lock: A,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
    A: FnOnce(&Path) -> Option<SettingsLock>,
{
    let Some(_guard) = acquire_lock(&paths.config_dir) else {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "settings lock busy; retrying",
        ));
    };
    let latest = match load_settings_for_poll(&paths.settings, paths) {
        Some(loaded) => {
            if let Some(write_lock) = loaded.write_lock {
                return Ok(SettingsSaveOutcome::WriteLocked {
                    write_lock: Some(write_lock),
                });
            }
            loaded.settings
        }
        None if !paths.settings.exists() => fallback.clone(),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "settings file is temporarily unreadable",
            ));
        }
    };
    let mut merged = latest;
    update(&mut merged);
    merged.sanitize();
    save_settings(&paths.settings, &merged)?;
    // Compute the signature while `_guard` is still held: every settings
    // writer takes `SettingsLock`, so the file cannot change under us between
    // the save and this read. `0` is only a fallback for a file that cannot be
    // read immediately after a successful write; the next poll then sees a
    // signature mismatch and reloads harmlessly.
    let signature = file_signature(&paths.settings).unwrap_or(0);
    Ok(SettingsSaveOutcome::Saved {
        settings: merged,
        signature,
    })
}
