//! Append-only runtime log with size-based rotation and a background batch
//! writer.
//!
//! [`append_log_line`] / [`append_log_line_rotating`] stay as the synchronous
//! primitive (used by tests and direct callers). The runtime and UI child log
//! through [`log_async`], which hands each formatted line to a lazily-spawned
//! worker thread so callers never do `create_dir_all` + `metadata` +
//! `open`/`write`/`close` on their own thread. The worker groups lines into
//! batches and performs one rotation check + one append per batch: it flushes
//! when the batch reaches [`LOG_BATCH_MAX_BYTES`] or every
//! [`LOG_FLUSH_INTERVAL`], whichever comes first. Normal exits call
//! [`flush_log`] so queued lines are persisted before the process ends.
//!
//! Cross-process safety (runtime and on-demand UI child both append to the
//! same file) is unchanged: a batch checks the current size and rotates before
//! opening the file in append mode, so a concurrent rotation can at worst drop
//! one older generation, never a live line.
//!
//! Every line written through [`AppPaths::log`](super::paths::AppPaths::log),
//! `Shared::log`, the fallback startup-error log and the drop marker shares one
//! timestamp base/format (`[unix-ms] message`), so lines from the runtime, the
//! UI child and the engine worker can be interleaved and correlated.
//!
//! Dropped lines are surfaced: when the bounded queue overflowed (or an
//! enqueue failed), the worker appends one `log: N line(s) dropped ...` marker
//! to the log on the next flush, and `dropped_log_lines` reports the count.
//! A repeated `flush` with nothing new enqueued since the last acknowledged
//! flush is a cheap no-op, so the exit path can flush defensively without
//! paying the timeout twice if the worker/filesystem hangs.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Rotate the runtime log once it reaches this size; keep the last
/// [`LOG_ROTATIONS`] generations as `smoothscroll.log.1` … `.3`.
pub(crate) const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const LOG_ROTATIONS: u32 = 3;

/// Bounded queue capacity: once this many lines are waiting for the worker,
/// [`log_async`] drops new lines and bumps the drop counter
/// ([`dropped_log_lines`]) instead of blocking the caller (hook/engine/UI
/// threads must never stall on logging).
pub(crate) const LOG_QUEUE_MAX_LINES: usize = 2048;
/// Maximum time a queued line waits in the worker before its batch is
/// appended (unless the batch reaches [`LOG_BATCH_MAX_BYTES`] first).
pub(crate) const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(100);
/// Batch size threshold: lines accumulated up to this many bytes are appended
/// together with one rotation check and one open/write/close.
pub(crate) const LOG_BATCH_MAX_BYTES: usize = 16 * 1024;
/// Upper bound for [`flush_log`] so a stuck/slow filesystem cannot hang a
/// normal process exit forever.
pub(crate) const LOG_FLUSH_TIMEOUT: Duration = Duration::from_millis(1500);

/// Current wall-clock time in unix milliseconds: the single timestamp base
/// shared by every log path in the app (runtime `paths.log`, `Shared::log`,
/// the async worker's drop marker and the fallback startup-error log).
pub(crate) fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Format one complete log line with the unified `[unix-ms]` prefix and a
/// trailing newline. Callers only format; [`log_async`] does the file I/O on
/// the worker thread.
pub(crate) fn log_line(message: &str) -> String {
    format!("[{}] {}\n", unix_ms_now(), message)
}

/// Append one already-formatted line to `path`, rotating by size first.
///
/// The runtime and the on-demand UI child both append to the same
/// `smoothscroll.log`; rotation is best-effort (rename failures are ignored and
/// the line is appended to the current file), so a concurrent rotation can at
/// worst drop one older generation, never the live line.
pub fn append_log_line(path: &Path, line: &str) -> io::Result<()> {
    if FILE_LOGGING_DISABLED.load(Ordering::Acquire) {
        return Ok(());
    }
    append_log_line_rotating(path, line, LOG_MAX_BYTES, LOG_ROTATIONS)
}

pub(crate) fn append_log_line_rotating(
    path: &Path,
    line: &str,
    max_bytes: u64,
    keep: u32,
) -> io::Result<()> {
    append_log_batch_rotating(path, line.as_bytes(), max_bytes, keep)
}

/// Append a pre-formatted batch of lines to `path` with a single rotation
/// check and one open/append/write/close. This is the worker's per-batch
/// primitive; [`append_log_line_rotating`] is the one-line special case.
pub(crate) fn append_log_batch_rotating(
    path: &Path,
    bytes: &[u8],
    max_bytes: u64,
    keep: u32,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    rotate_log_if_needed(path, max_bytes, keep);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(bytes)
}

fn rotate_log_if_needed(path: &Path, max_bytes: u64, keep: u32) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if max_bytes == 0 || meta.len() < max_bytes {
        return;
    }
    if keep == 0 {
        let _ = fs::remove_file(path);
        return;
    }
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let backup = |i: u32| path.with_file_name(format!("{file_name}.{i}"));
    let _ = fs::remove_file(backup(keep));
    for i in (1..keep).rev() {
        let _ = fs::rename(backup(i), backup(i + 1));
    }
    let _ = fs::rename(path, backup(1));
}

enum LogMsg {
    Line {
        path: PathBuf,
        line: String,
    },
    /// Reply channel: the worker flushes every line queued before this
    /// message and then sends `()` so [`AsyncLogger::flush`] can return.
    Flush(Sender<()>),
}

/// Background batch writer: callers enqueue cheap messages; one worker thread
/// owns all file I/O.
pub(crate) struct AsyncLogger {
    /// Sender to the worker, or `None` when the thread could not be spawned
    /// (then [`Self::log`] falls back to a synchronous append and
    /// [`Self::flush`] is a no-op).
    tx: Mutex<Option<Sender<LogMsg>>>,
    queued_lines: Arc<AtomicUsize>,
    dropped_lines: Arc<AtomicU64>,
    /// Count of enqueue attempts (lines accepted, dropped, or failed to send).
    /// `flush` snapshots it under the sender lock so a second flush with no
    /// new activity since the last acknowledged flush returns immediately.
    activity: AtomicU64,
    /// Highest `activity` count known to be on disk after an acknowledged
    /// flush. Only ever raised (`fetch_max`), so concurrent flushes cannot
    /// regress it.
    flushed_activity: AtomicU64,
    /// Most recent log path a line was enqueued for (shared with the worker
    /// so a drop marker lands in the log the dropped lines belonged to).
    last_path: Arc<Mutex<Option<PathBuf>>>,
    max_queued_lines: usize,
}

impl AsyncLogger {
    /// Spawn a logger worker with the given rotation/batching limits. The
    /// global logger uses the `LOG_*` constants; tests use small limits to
    /// exercise batching and rotation without multi-megabyte files.
    pub(crate) fn spawn(
        max_bytes: u64,
        keep: u32,
        flush_interval: Duration,
        batch_max_bytes: usize,
        max_queued_lines: usize,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<LogMsg>();
        let queued_lines = Arc::new(AtomicUsize::new(0));
        let dropped_lines = Arc::new(AtomicU64::new(0));
        let last_path = Arc::new(Mutex::new(None));
        let worker_queued = queued_lines.clone();
        let worker_dropped = dropped_lines.clone();
        let worker_last_path = last_path.clone();
        let spawned = thread::Builder::new()
            .name("smoothscroll-log".to_owned())
            .spawn(move || {
                run_worker(
                    rx,
                    max_bytes,
                    keep,
                    flush_interval,
                    batch_max_bytes,
                    worker_queued,
                    worker_dropped,
                    worker_last_path,
                )
            });
        Self {
            // The handle is dropped: the worker is a daemon that exits when the
            // process ends (or, for tests, when the `AsyncLogger` drops and the
            // channel disconnects after flushing).
            tx: Mutex::new(spawned.ok().map(|_handle| tx)),
            queued_lines,
            dropped_lines,
            activity: AtomicU64::new(0),
            flushed_activity: AtomicU64::new(0),
            last_path,
            max_queued_lines,
        }
    }

    /// Test-only logger whose worker receiver is already closed: every enqueue
    /// fails and is counted as a send failure (and appended synchronously).
    #[cfg(test)]
    pub(crate) fn disconnected_for_test(max_queued_lines: usize) -> Self {
        let (tx, rx) = mpsc::channel::<LogMsg>();
        drop(rx);
        Self {
            tx: Mutex::new(Some(tx)),
            queued_lines: Arc::new(AtomicUsize::new(0)),
            dropped_lines: Arc::new(AtomicU64::new(0)),
            activity: AtomicU64::new(0),
            flushed_activity: AtomicU64::new(0),
            last_path: Arc::new(Mutex::new(None)),
            max_queued_lines,
        }
    }

    /// Enqueue one line. Never blocks on I/O and never blocks on a full queue:
    /// when the queue is at capacity the line is dropped and counted. The
    /// reservation and channel send happen under the same sender lock as
    /// [`Self::flush`], so a line enqueued before a flush is always ordered
    /// before that flush's marker and can never be overtaken by it.
    pub(crate) fn log(&self, path: &Path, line: &str) {
        let guard = self.tx.lock().unwrap_or_else(|p| p.into_inner());
        *self.last_path.lock().unwrap_or_else(|p| p.into_inner()) = Some(path.to_path_buf());
        let Some(tx) = guard.as_ref() else {
            // Worker thread could not be spawned: persist synchronously so the
            // line is not lost.
            drop(guard);
            let _ = append_log_line(path, line);
            return;
        };
        let reserved =
            self.queued_lines
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |queued| {
                    (queued < self.max_queued_lines).then_some(queued + 1)
                });
        if reserved.is_err() {
            self.dropped_lines.fetch_add(1, Ordering::Relaxed);
            self.activity.fetch_add(1, Ordering::Release);
            return;
        }
        let msg = LogMsg::Line {
            path: path.to_path_buf(),
            line: line.to_owned(),
        };
        if tx.send(msg).is_err() {
            self.queued_lines.fetch_sub(1, Ordering::Relaxed);
            // The worker is gone (panicked/closed). Count the failed enqueue
            // and fall back to a synchronous append so the line is not lost.
            self.dropped_lines.fetch_add(1, Ordering::Relaxed);
            self.activity.fetch_add(1, Ordering::Release);
            drop(guard);
            let _ = append_log_line(path, line);
            return;
        }
        self.activity.fetch_add(1, Ordering::Release);
    }

    /// Wait until every line enqueued before this call has been appended (or
    /// the worker is unreachable / [`LOG_FLUSH_TIMEOUT`] elapses). Returns
    /// `true` on acknowledgement (or when no worker was ever started, or when
    /// nothing was enqueued/dropped since the last acknowledged flush).
    pub(crate) fn flush(&self) -> bool {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let target = {
            let guard = self.tx.lock().unwrap_or_else(|p| p.into_inner());
            let Some(tx) = guard.as_ref() else {
                return true;
            };
            let current = self.activity.load(Ordering::Acquire);
            if current == self.flushed_activity.load(Ordering::Acquire) {
                // A repeated flush (e.g. main's defensive flush after cleanup
                // or the UI child already flushed) with nothing new enqueued
                // must not wait on the worker/filesystem again.
                return true;
            }
            if tx.send(LogMsg::Flush(done_tx)).is_err() {
                return false;
            }
            current
        };
        let acknowledged = matches!(done_rx.recv_timeout(LOG_FLUSH_TIMEOUT), Ok(()));
        // Record the attempted target even when the worker did not acknowledge
        // in time: the defensive second flush at process exit (`main` after
        // cleanup, or the UI child after its own flush) must not wait another
        // full LOG_FLUSH_TIMEOUT for the same lines after the first attempt
        // already timed out (audit P3 flush timeout accounting). Any activity
        // enqueued after this attempt raises `activity` beyond `target` and
        // still gets its own flush attempt.
        self.record_flush_attempt(target);
        acknowledged
    }

    /// Record activity up to `target` as flushed-attempted (acknowledged or
    /// timed out). Shared by [`Self::flush`] and the timeout-accounting test.
    fn record_flush_attempt(&self, target: u64) {
        self.flushed_activity.fetch_max(target, Ordering::AcqRel);
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped_lines.load(Ordering::Relaxed)
    }

    /// `(activity, flushed_activity)` counters; lets tests assert that a
    /// duplicate flush with nothing new enqueued is skipped as a no-op.
    #[cfg(test)]
    pub(crate) fn activity_state(&self) -> (u64, u64) {
        (
            self.activity.load(Ordering::Acquire),
            self.flushed_activity.load(Ordering::Acquire),
        )
    }

    /// Test seam for a flush attempt that timed out (`recv_timeout` expired):
    /// records the target exactly as [`Self::flush`] does on timeout.
    #[cfg(test)]
    pub(crate) fn record_timeout_for_test(&self, target: u64) {
        self.record_flush_attempt(target);
    }
}

/// Writes a single `log: N line(s) dropped` marker to the most recent log path
/// when the drop counter advanced since the previous report. Kept separate so
/// the worker can report drops before acknowledging a flush without changing
/// the batch ordering (dropped lines are already lost; the marker is written
/// after the lines that did make it).
struct DropMarker<'a> {
    dropped: &'a AtomicU64,
    reported: u64,
    last_path: &'a Mutex<Option<PathBuf>>,
}

impl DropMarker<'_> {
    fn write_if_needed(&mut self, max_bytes: u64, keep: u32) {
        let total = self.dropped.load(Ordering::Relaxed);
        if total <= self.reported {
            return;
        }
        let delta = total - self.reported;
        self.reported = total;
        let path = self
            .last_path
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(path) = path else {
            return;
        };
        let line = log_line(&format!(
            "log: {delta} line(s) dropped (queue full or async worker unavailable; {total} total)"
        ));
        let _ = append_log_batch_rotating(&path, line.as_bytes(), max_bytes, keep);
    }
}

/// Drain the channel in batches until a flush request arrives or no sender is
/// left. Lines are grouped per path so a batch is appended with one file open
/// (and one rotation check) even when callers interleave paths; per-path
/// enqueue order is preserved.
#[allow(
    clippy::too_many_arguments,
    reason = "worker loop closure captures and logger configuration are passed explicitly to keep the thread state local"
)]
fn run_worker(
    rx: Receiver<LogMsg>,
    max_bytes: u64,
    keep: u32,
    flush_interval: Duration,
    batch_max_bytes: usize,
    queued_lines: Arc<AtomicUsize>,
    dropped_lines: Arc<AtomicU64>,
    last_path: Arc<Mutex<Option<PathBuf>>>,
) {
    let mut pending: HashMap<PathBuf, String> = HashMap::new();
    let mut pending_bytes: usize = 0;
    let mut waiters: Vec<Sender<()>> = Vec::new();
    let mut marker = DropMarker {
        dropped: &dropped_lines,
        reported: 0,
        last_path: &last_path,
    };

    let drain_until = |next: Option<LogMsg>,
                       pending: &mut HashMap<PathBuf, String>,
                       pending_bytes: &mut usize,
                       waiters: &mut Vec<Sender<()>>,
                       queued: &AtomicUsize,
                       marker: &mut DropMarker<'_>|
     -> bool {
        // Process messages until the batch is full, a flush was requested, the
        // flush interval elapses, or the channel disconnects. Returns `true`
        // when the channel disconnected (caller should exit after flushing).
        let mut next = next;
        let deadline = Instant::now() + flush_interval;
        loop {
            let msg = match next.take() {
                Some(msg) => msg,
                None => {
                    let now = Instant::now();
                    if now >= deadline {
                        flush_pending(pending, pending_bytes, max_bytes, keep);
                        marker.write_if_needed(max_bytes, keep);
                        return false;
                    }
                    match rx.recv_timeout(deadline - now) {
                        Ok(msg) => msg,
                        Err(RecvTimeoutError::Timeout) => {
                            flush_pending(pending, pending_bytes, max_bytes, keep);
                            marker.write_if_needed(max_bytes, keep);
                            return false;
                        }
                        Err(RecvTimeoutError::Disconnected) => return true,
                    }
                }
            };
            match msg {
                LogMsg::Line { path, line } => {
                    queued.fetch_sub(1, Ordering::Relaxed);
                    *pending_bytes += line.len();
                    match pending.entry(path) {
                        Entry::Occupied(mut slot) => slot.get_mut().push_str(&line),
                        Entry::Vacant(slot) => {
                            slot.insert(line);
                        }
                    }
                }
                LogMsg::Flush(done) => {
                    // Channel order is FIFO: everything enqueued before this
                    // request has already been received, so flushing the
                    // pending batch now satisfies it.
                    waiters.push(done);
                }
            }
            if !waiters.is_empty() || *pending_bytes >= batch_max_bytes {
                flush_pending(pending, pending_bytes, max_bytes, keep);
                marker.write_if_needed(max_bytes, keep);
                for done in waiters.drain(..) {
                    let _ = done.send(());
                }
                return false;
            }
        }
    };

    loop {
        let Some(first) = rx.recv().ok() else {
            // All senders dropped and the queue is drained (every batch is
            // flushed before blocking here), so there is nothing left.
            break;
        };
        let disconnected = drain_until(
            Some(first),
            &mut pending,
            &mut pending_bytes,
            &mut waiters,
            &queued_lines,
            &mut marker,
        );
        if disconnected {
            flush_pending(&mut pending, &mut pending_bytes, max_bytes, keep);
            marker.write_if_needed(max_bytes, keep);
            for done in waiters.drain(..) {
                let _ = done.send(());
            }
            break;
        }
    }
    flush_pending(&mut pending, &mut pending_bytes, max_bytes, keep);
    marker.write_if_needed(max_bytes, keep);
    for done in waiters.drain(..) {
        let _ = done.send(());
    }
}

fn flush_pending(
    pending: &mut HashMap<PathBuf, String>,
    pending_bytes: &mut usize,
    max_bytes: u64,
    keep: u32,
) {
    if pending.is_empty() {
        *pending_bytes = 0;
        return;
    }
    for (path, batch) in pending.drain() {
        let _ = append_log_batch_rotating(&path, batch.as_bytes(), max_bytes, keep);
    }
    *pending_bytes = 0;
}

static LOGGER: OnceLock<AsyncLogger> = OnceLock::new();
/// Process-wide switch for read-only previews (`--ui-only`): suppresses all
/// file logging so the preview never creates `<config_dir>/logs/` (or any other
/// file in a config dir it is only inspecting).
static FILE_LOGGING_DISABLED: AtomicBool = AtomicBool::new(false);

/// Disable (or re-enable) async file logging for this process. Used by the
/// read-only `--ui-only` preview before any log line is emitted.
pub fn set_file_logging_disabled(disabled: bool) {
    FILE_LOGGING_DISABLED.store(disabled, Ordering::Release);
}

fn logger() -> &'static AsyncLogger {
    LOGGER.get_or_init(|| {
        AsyncLogger::spawn(
            LOG_MAX_BYTES,
            LOG_ROTATIONS,
            LOG_FLUSH_INTERVAL,
            LOG_BATCH_MAX_BYTES,
            LOG_QUEUE_MAX_LINES,
        )
    })
}

/// Enqueue one already-formatted line for the background batch writer.
///
/// Cheap and non-blocking: the calling thread never touches the filesystem and
/// a flooded queue drops the line (counted by [`dropped_log_lines`]) instead of
/// stalling. Lines are appended in enqueue order per path; a later
/// [`flush_log`] call guarantees all lines enqueued before it are on disk.
pub fn log_async(path: &Path, line: &str) {
    if FILE_LOGGING_DISABLED.load(Ordering::Acquire) {
        return;
    }
    logger().log(path, line);
}

/// Block until all [`log_async`] lines enqueued before this call have been
/// appended, or the worker cannot be reached / [`LOG_FLUSH_TIMEOUT`] elapses.
///
/// Safe to call at any time: before any async line was logged no worker exists
/// and it returns `true` immediately. Call at normal exits (runtime cleanup,
/// UI child/preview return, process exit) so queued lines are not lost.
pub fn flush_log() -> bool {
    if FILE_LOGGING_DISABLED.load(Ordering::Acquire) {
        return true;
    }
    match LOGGER.get() {
        Some(logger) => logger.flush(),
        None => true,
    }
}

/// Number of lines dropped so far because the bounded queue was full. Zero in
/// normal operation; exposed for diagnostics and tests.
#[allow(dead_code)] // diagnostics/test hook; not called from the runtime hot path
pub fn dropped_log_lines() -> u64 {
    LOGGER.get().map(AsyncLogger::dropped).unwrap_or(0)
}
