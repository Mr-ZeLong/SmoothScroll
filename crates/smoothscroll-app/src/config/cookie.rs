//! Random per-runtime cookie stored in `runtime-cookie` so tray activation and
//! quit messages address the matching runtime instance.

use std::fs;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use super::paths::AppPaths;
use super::settings_io::write_file_atomic;

/// Generate a random-looking runtime cookie without a rand dependency: mix
/// wall-clock nanos, PID and stack/heap addresses with splitmix64. Never 0
/// (cookie 0 means "legacy uncookied tray").
pub fn generate_runtime_cookie() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let stack_addr = &nanos as *const u64 as u64;
    let heap = Box::new(0u8);
    let heap_addr = &*heap as *const u8 as u64;
    let mut z = nanos
        ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ stack_addr.rotate_left(17)
        ^ heap_addr.rotate_left(31)
        ^ 0xD1B5_4A32_D192_ED03;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    if z == 0 {
        1
    } else {
        z
    }
}

/// Write the runtime cookie atomically (`runtime-cookie`, 16 hex digits).
pub fn write_runtime_cookie(paths: &AppPaths, cookie: u64) -> io::Result<()> {
    write_file_atomic(&paths.runtime_cookie, format!("{cookie:016x}\n").as_bytes())
}

/// Read the runtime cookie; `None` when missing/unparsable so callers can fall
/// back to legacy zero-cookie signalling.
pub fn read_runtime_cookie(paths: &AppPaths) -> Option<u64> {
    let text = fs::read_to_string(&paths.runtime_cookie).ok()?;
    u64::from_str_radix(text.trim(), 16).ok()
}

/// Remove the runtime cookie file at shutdown (best effort).
pub fn remove_runtime_cookie(paths: &AppPaths) {
    let _ = fs::remove_file(&paths.runtime_cookie);
}
