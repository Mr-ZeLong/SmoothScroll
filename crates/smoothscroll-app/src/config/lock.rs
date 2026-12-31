//! Cross-process settings lock: named Win32 mutex with an exclusive
//! `settings.lock` byte-range fallback.

use std::fs;
use std::path::Path;
use std::time::Duration;

use smoothscroll_platform as platform;

use super::paths::instance_hash_hex;

/// Stable name of the cross-process settings mutex for `config_dir`. Both the
/// tray runtime and the on-demand UI child compute the same name, so only one
/// process at a time read-modify-writes `settings.json`.
pub fn settings_lock_name(config_dir: &Path) -> String {
    format!(
        "Local\\SmoothScrollSettings_{}",
        instance_hash_hex(config_dir)
    )
}
/// How long the default settings lock wait lasts for startup/cleanup saves
/// (bounded so a stuck holder cannot hang the runtime forever). Frame-thread
/// and toggle saves use shorter explicit timeouts via
/// [`SettingsLock::acquire_timeout`] / [`crate::config::update_settings_timeout`].
pub const SETTINGS_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Guard holding the cross-process settings lock.
///
/// Primary mechanism: a named Win32 mutex ([`settings_lock_name`]) owned by
/// the platform layer. If the mutex cannot be created (exotic conditions), or
/// when the caller explicitly asks for the fallback, an exclusive byte-range
/// lock is taken on `<config_dir>/settings.lock` through the platform layer.
/// The lock file is a stable, never-deleted sentinel so waiters cannot end up
/// locking separate unlinked inodes. Both guards release on drop.
#[allow(dead_code)] // the guard field is held for ownership; platform guards release on drop
pub struct SettingsLock {
    inner: SettingsLockInner,
}

#[allow(dead_code)] // guards release through their own `Drop`; held for ownership only
enum SettingsLockInner {
    Mutex(platform::NamedMutex),
    File(platform::FileLock),
}

impl SettingsLock {
    /// Acquire the settings lock for `config_dir` with the default bounded
    /// wait (5 s): named mutex first, falling back to the exclusive
    /// `settings.lock` file lock if the mutex cannot be created.
    #[allow(dead_code)] // kept for tests/compat; production paths use bounded timeouts
    pub fn acquire(config_dir: &Path) -> Option<Self> {
        Self::acquire_timeout(config_dir, SETTINGS_LOCK_TIMEOUT)
    }

    /// Acquire the settings lock with an explicit bounded wait. Returns `None`
    /// when the named mutex is held past `timeout` (never bypassed through a
    /// different lock the holder does not own) or when both mechanisms fail.
    pub fn acquire_timeout(config_dir: &Path, timeout: Duration) -> Option<Self> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        match platform::acquire_named_mutex(&settings_lock_name(config_dir), timeout_ms) {
            platform::NamedMutexLock::Acquired(mutex) => Some(Self {
                inner: SettingsLockInner::Mutex(mutex),
            }),
            // Mutex creation itself failed (exotic conditions): use the file lock.
            platform::NamedMutexLock::Unavailable => {
                Self::acquire_file_lock_timeout(config_dir, timeout)
            }
            // The named mutex exists but is held too long/errored: do NOT
            // bypass it via a different lock the holder does not own.
            platform::NamedMutexLock::TimedOut => None,
        }
    }

    /// Fallback (and direct-test) path: exclusive lock on
    /// `<config_dir>/settings.lock` with the default bounded timeout. Used by
    /// the concurrency tests (and available as an explicit fallback entry).
    #[allow(dead_code)]
    pub fn acquire_file_lock(config_dir: &Path) -> Option<Self> {
        Self::acquire_file_lock_timeout(config_dir, SETTINGS_LOCK_TIMEOUT)
    }

    /// Exclusive `settings.lock` acquisition with an explicit timeout; the
    /// platform layer retries until `timeout` expires and releases on drop.
    pub fn acquire_file_lock_timeout(config_dir: &Path, timeout: Duration) -> Option<Self> {
        let lock_path = config_dir.join("settings.lock");
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        platform::acquire_file_lock(&lock_path, timeout).map(|lock| Self {
            inner: SettingsLockInner::File(lock),
        })
    }
}
