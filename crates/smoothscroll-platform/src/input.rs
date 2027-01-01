//! Raw Input device enumeration and last-device tracking.
//!
//! `GetRawInputDeviceList`/`GetRawInputDeviceInfoW` give us the device interface
//! path (from which `vid_xxxx&pid_yyyy` is parsed), the HID top-level usage (to
//! spot precision touchpads: usage page 0x0D, usage 0x05) and a transport hint.
//! The hook thread registers a Raw Input sink on its hidden window; `WM_INPUT`
//! updates the last-device key/touchpad flag reported with the next wheel event.
//!
//! Precision touchpads usually expose two top-level collections on the same
//! hardware: a digitizer touchpad (`0x0D/0x05`, carrying touch contacts and
//! usually a real vendor/product id) and a HID mouse collection (carrying the
//! synthesized wheel; its path often has no `VID_`/`PID_`, e.g.
//! `HID#GXTP7863&Col01`). Both are folded onto the touchpad's device key so
//! `RawWheelEvent::touchpad_device` / `device_key` are right no matter which
//! collection delivered the wheel.
//!
//! Tracking heuristics (documented limitations):
//! * `last_device` is the most recent Raw Input device that generated *any*
//!   input (mouse movement/buttons/wheel or HID touchpad contact report). For a
//!   physical wheel event this is the device that was just used; no
//!   per-wheel-event correlation exists in the low-level hook.
//! * A touchpad is identified by its HID digitizer collection; its companion
//!   mouse collection is matched by hardware-id prefix (`HID#<id>&ColNN`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER, HANDLE, HWND, LPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList, RegisterRawInputDevices,
    HRAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICELIST, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE,
    RIDI_DEVICEINFO, RIDI_DEVICENAME, RID_DEVICE_INFO, RID_DEVICE_INFO_TYPE, RID_HEADER, RID_INPUT,
    RIM_TYPEHID, RIM_TYPEMOUSE,
};

use crate::device_key::{hardware_prefix, key_from_vid_pid, parse_vid_pid, sanitize_key_part};
use crate::util::{from_wide, lock};
use crate::InputDevice;

const USAGE_PAGE_GENERIC: u16 = 0x01;
const USAGE_GENERIC_MOUSE: u16 = 0x02;
const USAGE_PAGE_DIGITIZER: u16 = 0x0D;
const USAGE_DIGITIZER_TOUCHPAD: u16 = 0x05;

/// Last Raw Input device that generated input (read by the hook callback).
#[derive(Clone, Default)]
struct LastDevice {
    key: Option<Arc<str>>,
    touchpad: bool,
    /// True once this thread has observed at least one `WM_INPUT`. Until then
    /// `last_device()` falls back to the process-global seed, so a freshly
    /// spawned hook thread inherits the device state from before a reinstall.
    observed: bool,
}

impl LastDevice {
    /// True when storing `(key, touchpad)` changes this thread-local snapshot
    /// (first observation on this thread, or a device/touchpad switch): only
    /// then must the process-global seed be updated. Repeated `WM_INPUT`s from
    /// the same device (high-rate mouse movement) skip the global mutex
    /// entirely.
    fn needs_seed_update(&self, key: Option<&str>, touchpad: bool) -> bool {
        !self.observed || self.touchpad != touchpad || self.key.as_deref() != key
    }
}

/// Cache of device handle -> (key, touchpad?), so high-rate mouse movement does
/// not re-query the device path on every `WM_INPUT`.
#[derive(Clone)]
struct CachedDevice {
    key: Option<Arc<str>>,
    touchpad: bool,
    /// `monotonic_ms` when this classification was stored. Entries older than
    /// [`HANDLE_CACHE_ENTRY_TTL_MS`] are re-classified so a re-plugged device
    /// whose raw handle value was reused does not keep the old mapping until a
    /// UI refresh/generation bump.
    at_ms: u64,
}

const HANDLE_CACHE_LIMIT: usize = 128;
/// Bounded lifetime of a handle -> device classification. Hotplug without a
/// UI refresh/generation bump otherwise relies on the OS not reusing a raw
/// device handle value; 5 s keeps a reused handle stale for at most this long
/// while paying one classification per device per 5 s on the hook thread.
const HANDLE_CACHE_ENTRY_TTL_MS: u64 = 5_000;

/// True while a handle-cache entry is still fresh (saturating clock skew).
fn cache_entry_fresh(at_ms: u64, now: u64) -> bool {
    now.saturating_sub(at_ms) < HANDLE_CACHE_ENTRY_TTL_MS
}

/// Thread-local handle -> device cache plus the process-global device
/// generation it was built from. [`sync_handle_cache`] clears the map whenever
/// the generation advances (device re-enumeration / touchpad identity refresh),
/// so mappings derived from a superseded device snapshot cannot persist.
struct HandleCache {
    generation: u64,
    map: HashMap<isize, CachedDevice>,
}

impl HandleCache {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            map: HashMap::new(),
        }
    }
}

// Both caches are touched only by the hook thread (`WM_INPUT` handler and the
// low-level hook callback that reads `last_device`), so they are thread-local
// instead of process-wide mutexes: no lock acquire/release per input event.
// `LAST_DEVICE_SEED` is only written when the observed device actually changes
// (see `set_last`), so steady mouse movement stays lock-free too.
thread_local! {
    static LAST_DEVICE: RefCell<LastDevice> = RefCell::new(LastDevice::default());
    static HANDLE_CACHE: RefCell<Option<HandleCache>> = const { RefCell::new(None) };
}

/// Process-global seed of the most recent device observation, updated by
/// [`set_last`] only when the device/touchpad state changes. A new hook thread
/// (hook reinstall / recovery) reads it in [`last_device`] until it has seen
/// its own first `WM_INPUT`, so its first physical wheel keeps the prior
/// device/touchpad classification instead of starting empty.
/// `observed` is always true for the seed: it is a valid snapshot.
static LAST_DEVICE_SEED: Mutex<LastDevice> = Mutex::new(LastDevice {
    key: None,
    touchpad: false,
    observed: true,
});

/// Process-global generation of the device identity snapshot. Bumped whenever
/// `list_input_devices` / `touchpad_identities` rebuilds `TOUCHPAD_IDENTITIES`
/// or a new touchpad identity is discovered; hook-thread `HANDLE_CACHE` entries
/// tagged with an older generation are cleared on the next access.
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Process-wide count of physical mouse Raw Input events (`RIM_TYPEMOUSE` with
/// a real device handle): movement, buttons and wheel. Injected input
/// (`SendInput`) carries a NULL `hDevice` and is ignored before this counter;
/// touchpad HID contact reports are a separate `RIM_TYPEHID` stream and are
/// not counted here.
///
/// Raw Input reaches our hidden window independently of `WH_MOUSE_LL`, so the
/// runtime compares this counter with `hook_event_count`: a physical mouse
/// event that advances Raw Input but never reaches the low-level hook means
/// the OS silently removed the hook. No synthetic input is injected.
static RAW_MOUSE_ACTIVITY: AtomicU64 = AtomicU64::new(0);

fn device_generation() -> u64 {
    DEVICE_GENERATION.load(Ordering::Acquire)
}

/// Monotonic count of physical mouse Raw Input events (see
/// [`RAW_MOUSE_ACTIVITY`]).
pub(crate) fn raw_mouse_activity_count() -> u64 {
    RAW_MOUSE_ACTIVITY.load(Ordering::Relaxed)
}

fn bump_device_generation() {
    DEVICE_GENERATION.fetch_add(1, Ordering::Release);
}

/// Validate the hook-thread handle cache against `current` (the process-global
/// device generation), given the `generation` the caller observed.
///
/// * returns `false` when `generation != current`: a device re-enumeration
///   raced with classification, so the cache is cleared and the caller must not
///   publish entries derived from the superseded snapshot;
/// * otherwise clears the map if it was built for an older generation (entries
///   never outlive the device list they were derived from) and returns `true`
///   so the caller can read/insert entries for the current snapshot.
fn sync_handle_cache(cache: &mut Option<HandleCache>, generation: u64, current: u64) -> bool {
    if generation != current {
        *cache = None;
        return false;
    }
    match cache {
        Some(existing) if existing.generation == generation => {}
        _ => *cache = Some(HandleCache::new(generation)),
    }
    true
}

/// Run `f` against the hook-thread handle cache if `generation` is still the
/// current device generation. Returns `None` when a concurrent re-enumeration
/// invalidated `generation` (cache cleared, entry must not be published).
fn with_handle_cache<R>(
    generation: u64,
    f: impl FnOnce(&mut HashMap<isize, CachedDevice>) -> R,
) -> Option<R> {
    let current = device_generation();
    HANDLE_CACHE.with(|cell| {
        let mut guard = cell.borrow_mut();
        if !sync_handle_cache(&mut guard, generation, current) {
            return None;
        }
        guard.as_mut().map(|cache| f(&mut cache.map))
    })
}

/// A precision-touchpad identity: its device key (used in `InputDevice.id` and
/// `RawWheelEvent.device_key`) and the hardware-id prefix shared with its
/// companion mouse collection.
#[derive(Clone, PartialEq, Eq)]
struct TouchpadIdentity {
    key: Arc<str>,
    prefix: Option<String>,
}

/// Cached identities of all touchpad HID collections (built lazily on the first
/// physical input / `list_input_devices` call).
static TOUCHPAD_IDENTITIES: Mutex<Option<Vec<TouchpadIdentity>>> = Mutex::new(None);

/// Backoff after a failed touchpad-identity enumeration on the input hot path.
/// A broken/blocked enumeration must not run on every `WM_INPUT` cache miss on
/// the hook thread; `register_input` prewarm still forces one attempt per hook
/// start, and `list_input_devices`/new touchpad reports reset the backoff.
const TOUCHPAD_ENUM_RETRY_BACKOFF_MS: u64 = 2_000;
/// `monotonic_ms` before which the lazy hook-path enumeration is suppressed
/// after a failure (0 = no failure/backoff).
static TOUCHPAD_ENUM_RETRY_AFTER_MS: AtomicU64 = AtomicU64::new(0);

/// Next retry deadline after an enumeration failure at `now`.
fn next_enum_retry_at(now: u64) -> u64 {
    now.saturating_add(TOUCHPAD_ENUM_RETRY_BACKOFF_MS)
}

/// True while a recent enumeration failure suppresses another lazy attempt.
fn enum_backoff_active(now: u64, retry_after_ms: u64) -> bool {
    now < retry_after_ms
}

struct RawDevice {
    dw_type: RID_DEVICE_INFO_TYPE,
    path: String,
    /// Key derived from the path / `RID_DEVICE_INFO` (before touchpad folding).
    key: Option<String>,
    transport: &'static str,
    /// Present when the HID collection is a digitizer touchpad
    /// (usage page 0x0D / usage 0x05): its canonical key + hardware prefix.
    touchpad: Option<TouchpadIdentity>,
    mouse_id: u32,
}

// ---------------------------------------------------------------------------
// Keys / paths
// ---------------------------------------------------------------------------

fn transport_from_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.contains("bth")
        || lower.contains("bluetooth")
        || lower.contains("00001812")
        || lower.contains("00001124")
    {
        "Bluetooth"
    } else if lower.contains("usb") {
        "USB"
    } else {
        "HID"
    }
}

// ---------------------------------------------------------------------------
// Device queries
// ---------------------------------------------------------------------------

/// Query the device interface path (`RIDI_DEVICENAME`), NUL-terminated UTF-16.
fn query_device_name(hdevice: HANDLE) -> String {
    // SAFETY: `hdevice` is a Raw Input device handle from the OS; both calls
    // pass valid out buffers/sizes. The first call only asks for the size.
    unsafe {
        let mut size = 0u32;
        let ret = GetRawInputDeviceInfoW(Some(hdevice), RIDI_DEVICENAME, None, &mut size);
        let mut count = size as usize;
        if count == 0 {
            if ret != u32::MAX && ret > 0 {
                count = ret as usize;
            } else {
                return String::new();
            }
        }
        // Be generous: the unit of `size` (bytes vs. chars) differs between
        // documentation revisions; passing a larger buffer is always accepted.
        let count = count.min(4096);
        let mut buf = vec![0u16; count + 4];
        let mut cb = (buf.len() * 2) as u32;
        let ret2 = GetRawInputDeviceInfoW(
            Some(hdevice),
            RIDI_DEVICENAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut cb,
        );
        if ret2 == u32::MAX || ret2 == 0 {
            return String::new();
        }
        from_wide(&buf)
    }
}

/// Query `RIDI_DEVICEINFO` (mouse id / HID vendor+product+usage).
fn query_device_info(hdevice: HANDLE) -> Option<RID_DEVICE_INFO> {
    let mut info = RID_DEVICE_INFO {
        cbSize: size_of::<RID_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let mut size = size_of::<RID_DEVICE_INFO>() as u32;
    // SAFETY: `info` is exactly RID_DEVICE_INFO-sized and `size` matches.
    let ret = unsafe {
        GetRawInputDeviceInfoW(
            Some(hdevice),
            RIDI_DEVICEINFO,
            Some(&mut info as *mut RID_DEVICE_INFO as *mut c_void),
            &mut size,
        )
    };
    if ret == u32::MAX || ret == 0 {
        None
    } else {
        Some(info)
    }
}

fn mouse_info(info: &RID_DEVICE_INFO) -> Option<u32> {
    if info.dwType == RIM_TYPEMOUSE {
        // SAFETY: union member matches dwType (mouse).
        Some(unsafe { info.Anonymous.mouse.dwId })
    } else {
        None
    }
}

/// Returns `(vendor_id, product_id, usage_page, usage)` when `info` describes an
/// HID collection.
fn hid_info(info: &RID_DEVICE_INFO) -> Option<(u32, u32, u16, u16)> {
    if info.dwType == RIM_TYPEHID {
        // SAFETY: union member matches dwType (HID).
        let hid = unsafe { info.Anonymous.hid };
        Some((
            hid.dwVendorId,
            hid.dwProductId,
            hid.usUsagePage,
            hid.usUsage,
        ))
    } else {
        None
    }
}

fn info_is_touchpad(info: &RID_DEVICE_INFO) -> bool {
    match hid_info(info) {
        Some((_, _, page, usage)) => {
            page == USAGE_PAGE_DIGITIZER && usage == USAGE_DIGITIZER_TOUCHPAD
        }
        None => false,
    }
}

fn key_for_device(path: &str, info: Option<&RID_DEVICE_INFO>) -> Option<String> {
    if let Some((vid, pid)) = parse_vid_pid(path) {
        return Some(key_from_vid_pid(vid, pid));
    }
    let info = info?;
    if let Some((vid, pid, _, _)) = hid_info(info) {
        if vid != 0 || pid != 0 {
            return Some(key_from_vid_pid(vid, pid));
        }
    }
    if let Some(id) = mouse_info(info) {
        if id != 0 {
            return Some(format!("mouse_{:04x}", id & 0xFFFF));
        }
    }
    None
}

/// Fallback key for a mouse collection with neither VID/PID nor a mouse id.
fn mouse_fallback_key(id: u32, path: &str) -> String {
    if id != 0 {
        return format!("mouse_{:04x}", id & 0xFFFF);
    }
    match hardware_prefix(path) {
        Some(prefix) if !prefix.is_empty() => format!("mouse_{}", sanitize_key_part(&prefix)),
        _ => "mouse_unknown".to_owned(),
    }
}

/// Build the device key + prefix identity of a precision-touchpad HID collection.
fn touchpad_identity(path: &str, info: Option<&RID_DEVICE_INFO>) -> TouchpadIdentity {
    let prefix = hardware_prefix(path);
    let key = key_for_device(path, info).unwrap_or_else(|| match &prefix {
        Some(p) if !p.is_empty() => format!("hid_{}", sanitize_key_part(p)),
        _ => "hid_touchpad".to_owned(),
    });
    TouchpadIdentity {
        key: Arc::from(key),
        prefix,
    }
}

// ---------------------------------------------------------------------------
// Touchpad identity cache + matching
// ---------------------------------------------------------------------------

fn enumerate_touchpad_identities() -> Option<Vec<TouchpadIdentity>> {
    let raw = enumerate_raw_devices()?;
    let mut out: Vec<TouchpadIdentity> = Vec::new();
    for dev in &raw {
        let Some(identity) = dev.touchpad.as_ref() else {
            continue;
        };
        if out
            .iter()
            .any(|t| t.key == identity.key || (t.prefix.is_some() && t.prefix == identity.prefix))
        {
            continue;
        }
        out.push(identity.clone());
    }
    Some(out)
}

/// Snapshot of known touchpad identities for the input hot path.
///
/// If the cache is unset and a previous lazy enumeration failed within
/// [`TOUCHPAD_ENUM_RETRY_BACKOFF_MS`], returns the existing snapshot (usually
/// empty) **without** enumerating devices again, so a failing enumeration
/// cannot run on every hook cache miss; once the backoff expires one event
/// retries. `force_attempt` is used by the one-shot `register_input` prewarm.
fn touchpad_identities_inner(force_attempt: bool) -> Vec<TouchpadIdentity> {
    {
        let guard = lock(&TOUCHPAD_IDENTITIES);
        if let Some(list) = guard.as_ref() {
            return list.clone();
        }
    }
    let now = crate::monotonic_ms();
    if !force_attempt
        && enum_backoff_active(now, TOUCHPAD_ENUM_RETRY_AFTER_MS.load(Ordering::Relaxed))
    {
        return lock(&TOUCHPAD_IDENTITIES)
            .as_ref()
            .cloned()
            .unwrap_or_default();
    }
    // A transient enumeration failure (device hotplug race, API error) must
    // not replace a known-good snapshot with an empty one or bump the device
    // generation: keep the existing cache and back off before retrying.
    let Some(list) = enumerate_touchpad_identities() else {
        TOUCHPAD_ENUM_RETRY_AFTER_MS.store(next_enum_retry_at(now), Ordering::Relaxed);
        return lock(&TOUCHPAD_IDENTITIES)
            .as_ref()
            .cloned()
            .unwrap_or_default();
    };
    TOUCHPAD_ENUM_RETRY_AFTER_MS.store(0, Ordering::Relaxed);
    let mut guard = lock(&TOUCHPAD_IDENTITIES);
    if let Some(existing) = guard.as_ref() {
        // Another thread rebuilt the snapshot while we enumerated (e.g.
        // `list_input_devices`); prefer the stored list, which already bumped
        // the device generation, over our possibly older enumeration.
        return existing.clone();
    }
    *guard = Some(list.clone());
    drop(guard);
    bump_device_generation();
    list
}

fn touchpad_identities() -> Vec<TouchpadIdentity> {
    touchpad_identities_inner(false)
}

/// One-shot prewarm at hook registration: may ignore a recent-failure backoff
/// (a hook start is rare and gets one fresh attempt).
fn prewarm_touchpad_identities() -> Vec<TouchpadIdentity> {
    touchpad_identities_inner(true)
}

/// Choose the touchpad identity snapshot to publish from a fresh device list.
///
/// A successful-but-transiently-empty snapshot (e.g. the digitizer collection
/// is briefly missing during a hotplug/reset while its companion mouse
/// collection is already listed) must not erase known identities; keep the
/// previous non-empty list until a non-empty snapshot replaces it.
fn merge_touchpad_identities(
    existing: Option<&Vec<TouchpadIdentity>>,
    fresh: Vec<TouchpadIdentity>,
) -> Vec<TouchpadIdentity> {
    match existing {
        Some(old) if fresh.is_empty() && !old.is_empty() => old.clone(),
        _ => fresh,
    }
}

fn add_touchpad_identity(identity: &TouchpadIdentity) {
    let added = {
        let mut guard = lock(&TOUCHPAD_IDENTITIES);
        let list = guard.get_or_insert_with(Vec::new);
        let known = list
            .iter()
            .any(|t| t.key == identity.key || (t.prefix.is_some() && t.prefix == identity.prefix));
        if !known {
            list.push(identity.clone());
        }
        !known
    };
    // A touchpad report is a fresh, successful classification path: clear any
    // enumeration-failure backoff so later companion-mouse misses can match.
    TOUCHPAD_ENUM_RETRY_AFTER_MS.store(0, Ordering::Relaxed);
    if added {
        // Bumping the global generation invalidates the hook thread's handle
        // cache on its next access (including from `cached_hid_touchpad`), so
        // mouse-handle entries that cached a non-touchpad result for the
        // companion collection before its HID digitizer was seen are dropped.
        bump_device_generation();
    }
}

/// If `key`/`path` belongs to a precision touchpad (either the digitizer
/// collection itself or a sibling mouse collection of the same hardware),
/// return the touchpad's canonical device key.
fn match_touchpad(key: Option<&str>, path: &str) -> Option<Arc<str>> {
    let prefix = hardware_prefix(path);
    let identities = touchpad_identities();
    for identity in &identities {
        if let Some(k) = key {
            if k == identity.key.as_ref() {
                return Some(Arc::clone(&identity.key));
            }
        }
        if let (Some(p), Some(ip)) = (prefix.as_deref(), identity.prefix.as_deref()) {
            if p == ip {
                return Some(Arc::clone(&identity.key));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Last-device tracking (called from the hook thread's WM_INPUT)
// ---------------------------------------------------------------------------

fn set_last(key: Option<Arc<str>>, touchpad: bool) {
    let changed = LAST_DEVICE.with(|cell| {
        let mut last = cell.borrow_mut();
        if !last.needs_seed_update(key.as_deref(), touchpad) {
            return false;
        }
        last.key = key;
        last.touchpad = touchpad;
        last.observed = true;
        true
    });
    if changed {
        // Publish the device state for hook threads spawned later (hook
        // reinstall / recovery). No lock is taken for repeated events from the
        // same device.
        let snapshot = LAST_DEVICE.with(|cell| {
            let last = cell.borrow();
            (last.key.clone(), last.touchpad)
        });
        let mut seed = lock(&LAST_DEVICE_SEED);
        seed.key = snapshot.0;
        seed.touchpad = snapshot.1;
    }
}

/// A mouse classification is only published when the device query produced a
/// usable key; a failed/empty classification must be retried on the next event
/// instead of pinning `(None, false)` for the handle until a generation bump.
fn mouse_classification_cacheable(key: Option<&str>) -> bool {
    key.is_some()
}

/// HID touchpad classifications need `RIDI_DEVICEINFO`: a failed info query
/// must not pin "not a touchpad" for the handle (which would misclassify a
/// precision touchpad's high-rate reports until a generation bump).
fn hid_classification_cacheable(info: Option<&RID_DEVICE_INFO>) -> bool {
    info.is_some()
}

/// Look up a fresh handle-cache entry; absent, stale (TTL) or invalidated
/// (generation) entries return `None` so the caller re-classifies.
fn lookup_cached_device(handle_key: isize, now: u64) -> Option<CachedDevice> {
    with_handle_cache(device_generation(), |map| {
        map.get(&handle_key)
            .filter(|cached| cache_entry_fresh(cached.at_ms, now))
            .cloned()
    })
    .flatten()
}

fn cached_mouse_device(hdevice: HANDLE) -> (Option<Arc<str>>, bool) {
    let handle_key = hdevice.0 as isize;
    let now = crate::monotonic_ms();
    let cached = lookup_cached_device(handle_key, now);
    if let Some(cached) = cached {
        return (cached.key, cached.touchpad);
    }
    // Capture the generation before classifying: if a device re-enumeration
    // races with the device query / touchpad match below, this result must not
    // be published to the cache (the next event re-classifies against the new
    // snapshot).
    let classify_generation = device_generation();
    let path = query_device_name(hdevice);
    let info = query_device_info(hdevice);
    let raw_key = key_for_device(&path, info.as_ref());
    let (key, touchpad): (Option<Arc<str>>, bool) = match match_touchpad(raw_key.as_deref(), &path)
    {
        Some(tp_key) => (Some(tp_key), true),
        None => (raw_key.map(Arc::from), false),
    };
    if mouse_classification_cacheable(key.as_deref()) {
        let _ = with_handle_cache(classify_generation, |map| {
            if map.len() >= HANDLE_CACHE_LIMIT {
                map.clear();
            }
            map.insert(
                handle_key,
                CachedDevice {
                    key: key.clone(),
                    touchpad,
                    at_ms: now,
                },
            );
        });
    }
    (key, touchpad)
}

/// Cached HID-collection classification: `Some(touchpad_key)` when `hdevice` is
/// a digitizer touchpad, `None` otherwise. Cached per handle because touchpad
/// contact reports arrive at a high rate while fingers are down.
fn cached_hid_touchpad(hdevice: HANDLE) -> Option<Arc<str>> {
    let handle_key = hdevice.0 as isize;
    let now = crate::monotonic_ms();
    if let Some(cached) = lookup_cached_device(handle_key, now) {
        return if cached.touchpad { cached.key } else { None };
    }
    let classify_generation = device_generation();
    let path = query_device_name(hdevice);
    let info = query_device_info(hdevice);
    let is_touchpad = info.as_ref().map(info_is_touchpad).unwrap_or(false);
    let (key, touchpad) = if is_touchpad {
        let identity = touchpad_identity(&path, info.as_ref());
        add_touchpad_identity(&identity);
        (Some(Arc::clone(&identity.key)), true)
    } else {
        (None, false)
    };
    // If `add_touchpad_identity` discovered a new touchpad it bumped the
    // generation; `with_handle_cache` then clears the cache and skips the
    // insert (dropping stale mouse-handle mappings, as before).
    // A failed `RIDI_DEVICEINFO` query (`info == None`) is not published so the
    // next report retries instead of pinning "not a touchpad".
    if hid_classification_cacheable(info.as_ref()) {
        let _ = with_handle_cache(classify_generation, |map| {
            if map.len() >= HANDLE_CACHE_LIMIT {
                map.clear();
            }
            map.insert(
                handle_key,
                CachedDevice {
                    key: key.clone(),
                    touchpad,
                    at_ms: now,
                },
            );
        });
    }
    key
}

/// Aligned scratch buffer for the `RID_INPUT` fallback on the hook thread.
/// 4 KiB is far larger than any mouse/touchpad `RAWINPUT`; the whole buffer is
/// copied (not just `sizeof(RAWINPUT)`), because HID touchpad reports can be
/// larger than `RAWINPUT` and `RID_INPUT` fails when the buffer is too small.
/// Only the fixed header is inspected afterwards. The normal path reads just
/// the header via `RID_HEADER`; this buffer is only touched if that fails.
#[repr(C, align(8))]
struct RawInputBuf([u8; 4096]);

/// Read just the fixed `RAWINPUTHEADER` via `GetRawInputData(RID_HEADER)`.
/// `RAWINPUTHEADER` is 24 bytes on x64 (16 on x86); nothing else in the Raw
/// Input payload is copied. Returns `None` on any failure/short read so the
/// caller can fall back to the full `RID_INPUT` buffer path.
fn raw_input_header(hraw: HRAWINPUT) -> Option<RAWINPUTHEADER> {
    let mut header = RAWINPUTHEADER::default();
    let mut size = size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: `hraw` comes from the WM_INPUT message; `header` is a valid
    // `RAWINPUTHEADER` out-buffer of `size` bytes and `cbSizeHeader` is the
    // documented header size.
    let ret = unsafe {
        GetRawInputData(
            hraw,
            RID_HEADER,
            Some(&mut header as *mut RAWINPUTHEADER as *mut c_void),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if ret == 0
        || ret == u32::MAX
        || (ret as usize) < size_of::<RAWINPUTHEADER>()
        || (size as usize) < size_of::<RAWINPUTHEADER>()
    {
        return None;
    }
    Some(header)
}

/// Fallback: copy the whole `RAWINPUT` (mouse, or HID touchpad report) into the
/// 4 KiB scratch buffer and return its fixed header. Only used when the
/// `RID_HEADER` fast path fails.
fn raw_input_header_full(hraw: HRAWINPUT) -> Option<RAWINPUTHEADER> {
    let mut buf = RawInputBuf([0u8; 4096]);
    let mut size = buf.0.len() as u32;
    // SAFETY: `hraw` comes from the WM_INPUT message; `buf` is 8-byte aligned
    // and 4096 bytes; the header is read only after a successful copy.
    let ret = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            Some(buf.0.as_mut_ptr() as *mut c_void),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if ret == 0 || ret == u32::MAX || (ret as usize) < size_of::<RAWINPUTHEADER>() {
        return None;
    }
    // SAFETY: `buf` is 8-byte aligned and GetRawInputData copied `ret` bytes,
    // which is at least RAWINPUTHEADER-sized.
    Some(unsafe { *(buf.0.as_ptr() as *const RAWINPUTHEADER) })
}

/// Handle `WM_INPUT` on the hook thread's hidden window: read the Raw Input
/// header, classify the device and remember it for the next wheel event.
///
/// Reads only the fixed header via `RID_HEADER` first (24 bytes on x64 instead
/// of copying the full mouse/HID report per `WM_INPUT`, which arrives at high
/// rate for mouse movement); falls back to the full `RID_INPUT` 4 KiB buffer
/// if the header-only call fails/returns short.
///
/// Injected input (`SendInput`) also produces `WM_INPUT` with a NULL `hDevice`;
/// those are ignored so synthetic output never clobbers the physical device
/// tracking.
pub(crate) fn note_raw_input(lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    let hraw = HRAWINPUT(lparam.0 as *mut c_void);
    let Some(header) = raw_input_header(hraw).or_else(|| raw_input_header_full(hraw)) else {
        return;
    };
    let hdevice = header.hDevice;
    if hdevice.0.is_null() {
        return;
    }
    if header.dwType == RIM_TYPEHID.0 {
        // Only digitizer-touchpad HID collections are registered in the sink,
        // but verify the usage before flagging the device as a touchpad.
        if let Some(touchpad_key) = cached_hid_touchpad(hdevice) {
            set_last(Some(touchpad_key), true);
        }
    } else if header.dwType == RIM_TYPEMOUSE.0 {
        // Physical mouse activity (movement/buttons/wheel). Counted here,
        // before any device-cache work, so the runtime can detect a silently
        // removed low-level hook from real user input without injecting a
        // probe wheel or move.
        RAW_MOUSE_ACTIVITY.fetch_add(1, Ordering::Relaxed);
        let (key, touchpad) = cached_mouse_device(hdevice);
        set_last(key, touchpad);
    }
}

/// `(device_key, touchpad)` for the most recent Raw Input event.
///
/// Returns this thread's own last observation once it has received a `WM_INPUT`;
/// a freshly spawned hook thread (hook reinstall) inherits the process-global
/// seed until then, so the first physical wheel keeps the prior device/touchpad
/// classification.
pub(crate) fn last_device() -> (Option<Arc<str>>, bool) {
    let local = LAST_DEVICE.with(|cell| {
        let last = cell.borrow();
        if last.observed {
            Some((last.key.clone(), last.touchpad))
        } else {
            None
        }
    });
    match local {
        Some(local) => local,
        None => {
            let seed = lock(&LAST_DEVICE_SEED);
            (seed.key.clone(), seed.touchpad)
        }
    }
}

// ---------------------------------------------------------------------------
// Raw Input registration (hook thread)
// ---------------------------------------------------------------------------

/// Register mouse + precision-touchpad Raw Input to `hwnd` (including when our
/// window is not foreground: `RIDEV_INPUTSINK`). Mouse registration is required
/// for device tracking; touchpad registration is best-effort.
pub(crate) fn register_input(hwnd: HWND) -> Result<(), String> {
    let mouse = RAWINPUTDEVICE {
        usUsagePage: USAGE_PAGE_GENERIC,
        usUsage: USAGE_GENERIC_MOUSE,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    // SAFETY: one correctly sized RAWINPUTDEVICE with a valid target window.
    unsafe { RegisterRawInputDevices(&[mouse], size_of::<RAWINPUTDEVICE>() as u32) }
        .map_err(|e| format!("RegisterRawInputDevices(mouse): {}", e.message()))?;
    // Digitizer touchpads are optional: failure is fine on machines without one.
    let touchpad = RAWINPUTDEVICE {
        usUsagePage: USAGE_PAGE_DIGITIZER,
        usUsage: USAGE_DIGITIZER_TOUCHPAD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    // SAFETY: same as above.
    let _ = unsafe { RegisterRawInputDevices(&[touchpad], size_of::<RAWINPUTDEVICE>() as u32) };
    // Prewarm the touchpad identity cache on the hook thread before the message
    // pump starts: the first `WM_INPUT` classification (e.g. mouse movement
    // from a touchpad's companion collection) then matches against the current
    // device list without an enumeration on the input path. Best-effort: an
    // empty/failed enumeration simply leaves the cache unset for lazy rebuild.
    let _ = prewarm_touchpad_identities();
    Ok(())
}

/// Remove our Raw Input registrations (best-effort; called before window destroy).
pub(crate) fn unregister_input() {
    let remove = RAWINPUTDEVICE {
        usUsagePage: 0,
        usUsage: 0,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: HWND(ptr::null_mut()),
    };
    // SAFETY: documented removal form: usage 0/0, RIDEV_REMOVE, NULL target.
    let _ = unsafe { RegisterRawInputDevices(&[remove], size_of::<RAWINPUTDEVICE>() as u32) };
}

// ---------------------------------------------------------------------------
// Device enumeration
// ---------------------------------------------------------------------------

/// All Raw Input devices (mouse + HID), with parsed metadata. `None` means the
/// enumeration itself failed (callers must keep their previous snapshot rather
/// than treating it as "no devices").
fn enumerate_raw_devices() -> Option<Vec<RawDevice>> {
    let mut count = 0u32;
    // SAFETY: size query form (NULL list).
    let ret =
        unsafe { GetRawInputDeviceList(None, &mut count, size_of::<RAWINPUTDEVICELIST>() as u32) };
    if ret == u32::MAX || count > 4096 {
        return None;
    }
    if count == 0 {
        return Some(Vec::new());
    }
    // A device added between the size query and the list call makes the second
    // call fail with ERROR_INSUFFICIENT_BUFFER and the actual count; retry with
    // the updated capacity instead of dropping the whole list.
    let mut list;
    let n;
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        list = vec![RAWINPUTDEVICELIST::default(); count as usize];
        let capacity = count;
        // SAFETY: buffer is sized for `count` entries and `count` is in/out.
        let ret = unsafe {
            GetRawInputDeviceList(
                Some(list.as_mut_ptr()),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            )
        };
        if ret != u32::MAX {
            n = (ret as usize).min(list.len());
            break;
        }
        // SAFETY: GetLastError immediately after the failing call.
        let err = unsafe { GetLastError() };
        if err == ERROR_INSUFFICIENT_BUFFER && count > capacity && count <= 4096 && attempts < 4 {
            continue;
        }
        return None;
    }

    let mut devices = Vec::new();
    for entry in &list[..n] {
        if entry.hDevice.0.is_null() {
            continue;
        }
        let dw_type = entry.dwType;
        if dw_type != RIM_TYPEMOUSE && dw_type != RIM_TYPEHID {
            continue;
        }
        let path = query_device_name(entry.hDevice);
        let info = query_device_info(entry.hDevice);
        let key = key_for_device(&path, info.as_ref());
        let transport = transport_from_path(&path);
        let hidden = info.as_ref();
        let mouse_id = hidden.and_then(mouse_info).unwrap_or(0);
        let is_touchpad = hidden.map(info_is_touchpad).unwrap_or(false);
        let touchpad = if is_touchpad {
            Some(touchpad_identity(&path, info.as_ref()))
        } else {
            None
        };
        devices.push(RawDevice {
            dw_type,
            path,
            key,
            transport,
            touchpad,
            mouse_id,
        });
    }
    Some(devices)
}

/// Scroll-capable input devices: precision touchpads (HID digitizer usage
/// 0x0D/0x05) first, then mice. IDs are `vid_xxxx&pid_yyyy` when available
/// (including Bluetooth `VID&..._PID&...` paths), else a mouse/HID fallback.
/// Deduped by id; a touchpad's companion mouse collection is folded into the
/// touchpad entry (its events report the touchpad key + touchpad flag).
pub fn list_input_devices() -> Vec<InputDevice> {
    let Some(raw) = enumerate_raw_devices() else {
        // Enumeration failed (hotplug race / API error): return an empty list
        // for this refresh but keep the touchpad identity cache untouched so
        // wheel classification is not degraded to "unknown".
        return Vec::new();
    };

    // Seed/replace the shared touchpad identity cache from this snapshot so
    // matching below (and later WM_INPUT classification) sees current devices.
    {
        let mut identities: Vec<TouchpadIdentity> = Vec::new();
        for dev in &raw {
            let Some(identity) = dev.touchpad.as_ref() else {
                continue;
            };
            if !identities.iter().any(|t| {
                t.key == identity.key || (t.prefix.is_some() && t.prefix == identity.prefix)
            }) {
                identities.push(identity.clone());
            }
        }
        // Preserve known identities if this snapshot transiently reports none
        // (e.g. the digitizer collection is briefly missing during a reset
        // while its companion mouse collection is already listed).
        let mut guard = lock(&TOUCHPAD_IDENTITIES);
        let merged = merge_touchpad_identities(guard.as_ref(), identities);
        // Bump the device generation only when the identity list actually
        // changed: a steady enumeration snapshot must not clear the hook
        // thread's handle cache (and its TTL-tagged classifications) on every
        // UI refresh.
        let changed = match guard.as_ref() {
            Some(existing) => existing != &merged,
            None => !merged.is_empty(),
        };
        *guard = Some(merged);
        drop(guard);
        // A successful snapshot clears any lazy-enumeration failure backoff.
        TOUCHPAD_ENUM_RETRY_AFTER_MS.store(0, Ordering::Relaxed);
        // A changed device snapshot invalidates any handle classifications
        // built from the previous one (hook-thread cache clears on next access).
        if changed {
            bump_device_generation();
        }
    }

    let mut out: Vec<InputDevice> = Vec::new();
    let push_unique = |out: &mut Vec<InputDevice>, dev: InputDevice| {
        if !out.iter().any(|d| d.id == dev.id) {
            out.push(dev);
        }
    };

    // 1. Precision touchpads (HID digitizer usage 0x0D/0x05) first.
    for dev in &raw {
        let Some(identity) = dev.touchpad.as_ref() else {
            continue;
        };
        let label = identity.key.replace('&', ":");
        push_unique(
            &mut out,
            InputDevice {
                id: identity.key.to_string(),
                name: format!("Touchpad ({label})"),
                transport: dev.transport.to_owned(),
            },
        );
    }

    // 2. Mice. A touchpad's companion mouse collection folds into part 1 and
    //    reports the touchpad key + touchpad flag on RawWheelEvent.
    for dev in &raw {
        if dev.dw_type != RIM_TYPEMOUSE {
            continue;
        }
        let raw_key = dev
            .key
            .clone()
            .unwrap_or_else(|| mouse_fallback_key(dev.mouse_id, &dev.path));
        if let Some(tp_key) = match_touchpad(Some(&raw_key), &dev.path) {
            let tp_key_ref: &str = &tp_key;
            if !out.iter().any(|d| d.id == tp_key_ref) {
                let label = tp_key.replace('&', ":");
                push_unique(
                    &mut out,
                    InputDevice {
                        id: tp_key_ref.to_owned(),
                        name: format!("Touchpad ({label})"),
                        transport: dev.transport.to_owned(),
                    },
                );
            }
            continue;
        }
        let label = raw_key.replace('&', ":");
        push_unique(
            &mut out,
            InputDevice {
                id: raw_key,
                name: format!("Mouse ({label})"),
                transport: dev.transport.to_owned(),
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse_key() -> Arc<str> {
        Arc::from("vid_046d&pid_c52b")
    }

    fn touchpad_key() -> Arc<str> {
        Arc::from("vid_04f3&pid_30a4")
    }

    #[test]
    fn last_device_seed_update_only_on_observation_or_device_change() {
        let mut last = LastDevice::default();
        // The first observation on a fresh thread always updates the seed, even
        // for an unknown device (`(None, false)`), because it marks the thread
        // as having observed its own input.
        assert!(last.needs_seed_update(None, false));
        last.observed = true;
        // Repeated identical observations (high-rate mouse movement) skip the
        // process-global seed lock.
        assert!(!last.needs_seed_update(None, false));
        // First real mouse observation.
        assert!(last.needs_seed_update(Some("vid_046d&pid_c52b"), false));
        last.key = Some(mouse_key());
        assert!(!last.needs_seed_update(Some("vid_046d&pid_c52b"), false));
        // Device switch.
        assert!(last.needs_seed_update(Some("vid_04f3&pid_30a4"), false));
        // Same key but the touchpad flag flips.
        assert!(last.needs_seed_update(Some("vid_046d&pid_c52b"), true));
        // Touchpad -> mouse switch and touchpad -> unknown device.
        last.key = Some(touchpad_key());
        last.touchpad = true;
        assert!(!last.needs_seed_update(Some("vid_04f3&pid_30a4"), true));
        assert!(last.needs_seed_update(Some("vid_04f3&pid_30a4"), false));
        assert!(last.needs_seed_update(None, true));
    }

    #[test]
    fn fresh_hook_thread_inherits_last_device_seed() {
        // Simulate the old hook thread observing a touchpad contact.
        set_last(Some(touchpad_key()), true);
        // A newly spawned hook thread has no thread-local observation yet, so
        // its first physical wheel inherits the process-global seed.
        let inherited = std::thread::spawn(last_device).join().unwrap();
        assert_eq!(inherited.0.as_deref(), Some("vid_04f3&pid_30a4"));
        assert!(inherited.1);
        // Once a hook thread observes its own WM_INPUT it uses that device even
        // if the global seed is later overwritten by another thread.
        let observed = std::thread::spawn(|| {
            set_last(Some(mouse_key()), false);
            // A shutting-down / other hook thread overwrites the global seed.
            std::thread::spawn(|| set_last(Some(touchpad_key()), true))
                .join()
                .unwrap();
            last_device()
        })
        .join()
        .unwrap();
        assert_eq!(observed.0.as_deref(), Some("vid_046d&pid_c52b"));
        assert!(!observed.1);
        // Leave the global seed clean for any other test/thread in this process.
        *lock(&LAST_DEVICE_SEED) = LastDevice {
            key: None,
            touchpad: false,
            observed: true,
        };
    }

    #[test]
    fn handle_cache_clears_when_device_generation_advances() {
        let mut cache: Option<HandleCache> = None;
        // First access creates the cache for the current generation 5.
        assert!(sync_handle_cache(&mut cache, 5, 5));
        cache.as_mut().unwrap().map.insert(
            7,
            CachedDevice {
                key: Some(mouse_key()),
                touchpad: false,
                at_ms: 0,
            },
        );
        // Same generation keeps entries and their tagging.
        assert!(sync_handle_cache(&mut cache, 5, 5));
        {
            let cache_ref = cache.as_ref().unwrap();
            assert_eq!(cache_ref.generation, 5);
            assert_eq!(cache_ref.map.len(), 1);
            assert!(cache_ref.map.contains_key(&7));
        }
        // A lookup after a bump announces generation 6: stale handle -> device
        // mappings from generation 5 are cleared before any hit.
        assert!(sync_handle_cache(&mut cache, 6, 6));
        {
            let cache_ref = cache.as_ref().unwrap();
            assert_eq!(cache_ref.generation, 6);
            assert!(cache_ref.map.is_empty());
        }
        // A classification that started at generation 6 but raced with a bump
        // to 7 must not publish: the cache is dropped and the caller told to
        // skip insertion.
        cache.as_mut().unwrap().map.insert(
            9,
            CachedDevice {
                key: None,
                touchpad: false,
                at_ms: 0,
            },
        );
        assert!(!sync_handle_cache(&mut cache, 6, 7));
        assert!(cache.is_none());
        // A later classification observed at 7 (still current) can publish.
        assert!(sync_handle_cache(&mut cache, 7, 7));
        let cache_ref = cache.as_ref().unwrap();
        assert_eq!(cache_ref.generation, 7);
        assert!(cache_ref.map.is_empty());
    }

    #[test]
    fn device_generation_bump_is_monotonic() {
        let before = device_generation();
        bump_device_generation();
        let after = device_generation();
        assert!(after > before);
        bump_device_generation();
        assert!(device_generation() > after);
    }

    /// P3 residuals: handle-cache TTL, and failed/empty classifications must
    /// not be published.
    #[test]
    fn handle_cache_ttl_and_classification_cache_predicates() {
        assert!(cache_entry_fresh(1_000, 1_000));
        assert!(cache_entry_fresh(1_000, 5_999));
        assert!(!cache_entry_fresh(1_000, 6_000));
        // Clock skew before the stored timestamp saturates to fresh.
        assert!(cache_entry_fresh(1_000, 999));
        // A failed/empty mouse classification (`key == None`) is never cached.
        assert!(mouse_classification_cacheable(Some("vid_046d&pid_c52b")));
        assert!(!mouse_classification_cacheable(None));
        // HID classification is only publishable when RIDI_DEVICEINFO worked.
        assert!(!hid_classification_cacheable(None));
        let info = RID_DEVICE_INFO {
            cbSize: size_of::<RID_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        assert!(hid_classification_cacheable(Some(&info)));
    }

    /// A successful enumeration that transiently reports no touchpad HID
    /// collection must not erase known touchpad identities.
    #[test]
    fn touchpad_identity_merge_preserves_known_identities_on_empty_snapshot() {
        let known = vec![TouchpadIdentity {
            key: Arc::from("vid_04f3&pid_30a4"),
            prefix: Some("vid_04f3&pid_30a4".to_owned()),
        }];
        let other = vec![TouchpadIdentity {
            key: Arc::from("vid_046d&pid_c52b"),
            prefix: None,
        }];
        // Transiently-empty successful snapshot keeps the known identity.
        let merged = merge_touchpad_identities(Some(&known), Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].key.as_ref(), "vid_04f3&pid_30a4");
        // A non-empty fresh snapshot replaces the old one.
        let merged = merge_touchpad_identities(Some(&known), other.clone());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].key.as_ref(), "vid_046d&pid_c52b");
        // No previous snapshot / empty old snapshot behave like assignment.
        assert!(merge_touchpad_identities(None, Vec::new()).is_empty());
        let empty: Vec<TouchpadIdentity> = Vec::new();
        assert!(merge_touchpad_identities(Some(&empty), Vec::new()).is_empty());
        // Sequence: known -> transient empty -> non-empty replacement.
        let mut current = Some(known.clone());
        let merged = merge_touchpad_identities(current.as_ref(), Vec::new());
        current = Some(merged);
        assert_eq!(current.as_ref().unwrap().len(), 1);
        let merged = merge_touchpad_identities(current.as_ref(), other);
        assert_eq!(merged[0].key.as_ref(), "vid_046d&pid_c52b");
    }

    /// A failed lazy enumeration backs off so hook cache misses do not run a
    /// full device enumeration on every event. With an unset cache and a future
    /// retry deadline, `touchpad_identities()` must return the existing (empty)
    /// snapshot without enumerating (a successful enumeration stores `Some`).
    #[test]
    fn touchpad_identity_enumeration_backs_off_after_failure() {
        let saved_cache = lock(&TOUCHPAD_IDENTITIES).take();
        let saved_retry = TOUCHPAD_ENUM_RETRY_AFTER_MS.swap(u64::MAX, Ordering::SeqCst);
        let got = touchpad_identities();
        assert!(got.is_empty(), "backoff path returns the existing snapshot");
        assert!(
            lock(&TOUCHPAD_IDENTITIES).is_none(),
            "backoff must skip device enumeration on the hook cache-miss path"
        );
        assert_eq!(
            TOUCHPAD_ENUM_RETRY_AFTER_MS.load(Ordering::SeqCst),
            u64::MAX,
            "backoff deadline must be kept while suppressed"
        );
        // Restore globals for other tests.
        TOUCHPAD_ENUM_RETRY_AFTER_MS.store(saved_retry, Ordering::SeqCst);
        *lock(&TOUCHPAD_IDENTITIES) = saved_cache;

        // Pure deadline helpers.
        assert_eq!(next_enum_retry_at(1_000), 3_000);
        assert_eq!(next_enum_retry_at(u64::MAX), u64::MAX);
        assert!(enum_backoff_active(2_999, 3_000));
        assert!(!enum_backoff_active(3_000, 3_000));
        assert!(!enum_backoff_active(3_001, 3_000));
        assert!(!enum_backoff_active(0, 0));
    }
}
