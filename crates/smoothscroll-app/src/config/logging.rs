//! Append-only runtime log with size-based rotation.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Rotate the runtime log once it reaches this size; keep the last
/// [`LOG_ROTATIONS`] generations as `smoothscroll.log.1` … `.3`.
pub(crate) const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const LOG_ROTATIONS: u32 = 3;
/// Append one already-formatted line to `path`, rotating by size first.
///
/// The runtime and the on-demand UI child both append to the same
/// `smoothscroll.log`; rotation is best-effort (rename failures are ignored and
/// the line is appended to the current file), so a concurrent rotation can at
/// worst drop one older generation, never the live line.
pub fn append_log_line(path: &Path, line: &str) -> io::Result<()> {
    append_log_line_rotating(path, line, LOG_MAX_BYTES, LOG_ROTATIONS)
}

pub(crate) fn append_log_line_rotating(
    path: &Path,
    line: &str,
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
    file.write_all(line.as_bytes())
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
