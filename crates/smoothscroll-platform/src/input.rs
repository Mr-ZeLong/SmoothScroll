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
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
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
}

/// Cache of device handle -> (key, touchpad?), so high-rate mouse movement does
/// not re-query the device path on every `WM_INPUT`.
#[derive(Clone)]
struct CachedDevice {
    key: Option<Arc<str>>,
    touchpad: bool,
}

const HANDLE_CACHE_LIMIT: usize = 128;

// Both caches are touched only by the hook thread (`WM_INPUT` handler and the
// low-level hook callback that reads `last_device`), so they are thread-local
// instead of process-wide mutexes: no lock acquire/release per input event.
thread_local! {
    static LAST_DEVICE: RefCell<LastDevice> = RefCell::new(LastDevice::default());
    static HANDLE_CACHE: RefCell<Option<HashMap<isize, CachedDevice>>> = const { RefCell::new(None) };
}

/// A precision-touchpad identity: its device key (used in `InputDevice.id` and
/// `RawWheelEvent.device_key`) and the hardware-id prefix shared with its
/// companion mouse collection.
#[derive(Clone)]
struct TouchpadIdentity {
    key: Arc<str>,
    prefix: Option<String>,
}

/// Cached identities of all touchpad HID collections (built lazily on the first
/// physical input / `list_input_devices` call).
static TOUCHPAD_IDENTITIES: Mutex<Option<Vec<TouchpadIdentity>>> = Mutex::new(None);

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

fn enumerate_touchpad_identities() -> Vec<TouchpadIdentity> {
    let mut out: Vec<TouchpadIdentity> = Vec::new();
    for dev in enumerate_raw_devices() {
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
    out
}

fn touchpad_identities() -> Vec<TouchpadIdentity> {
    {
        let guard = lock(&TOUCHPAD_IDENTITIES);
        if let Some(list) = guard.as_ref() {
            return list.clone();
        }
    }
    let list = enumerate_touchpad_identities();
    *lock(&TOUCHPAD_IDENTITIES) = Some(list.clone());
    list
}

fn add_touchpad_identity(identity: &TouchpadIdentity) {
    let mut guard = lock(&TOUCHPAD_IDENTITIES);
    let list = guard.get_or_insert_with(Vec::new);
    let known = list
        .iter()
        .any(|t| t.key == identity.key || (t.prefix.is_some() && t.prefix == identity.prefix));
    if !known {
        list.push(identity.clone());
        // Mouse-handle cache entries may have cached a non-touchpad result for
        // the companion collection before the HID digitizer was seen.
        HANDLE_CACHE.with(|cache| *cache.borrow_mut() = None);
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
    LAST_DEVICE.with(|cell| {
        let mut last = cell.borrow_mut();
        last.key = key;
        last.touchpad = touchpad;
    });
}

fn cached_mouse_device(hdevice: HANDLE) -> (Option<Arc<str>>, bool) {
    let handle_key = hdevice.0 as isize;
    let cached = HANDLE_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .and_then(|map| map.get(&handle_key))
            .map(|cached| (cached.key.clone(), cached.touchpad))
    });
    if let Some(cached) = cached {
        return cached;
    }
    let path = query_device_name(hdevice);
    let info = query_device_info(hdevice);
    let raw_key = key_for_device(&path, info.as_ref());
    let (key, touchpad): (Option<Arc<str>>, bool) = match match_touchpad(raw_key.as_deref(), &path)
    {
        Some(tp_key) => (Some(tp_key), true),
        None => (raw_key.map(Arc::from), false),
    };
    HANDLE_CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() >= HANDLE_CACHE_LIMIT {
            map.clear();
        }
        map.insert(
            handle_key,
            CachedDevice {
                key: key.clone(),
                touchpad,
            },
        );
    });
    (key, touchpad)
}

/// Cached HID-collection classification: `Some(touchpad_key)` when `hdevice` is
/// a digitizer touchpad, `None` otherwise. Cached per handle because touchpad
/// contact reports arrive at a high rate while fingers are down.
fn cached_hid_touchpad(hdevice: HANDLE) -> Option<Arc<str>> {
    let handle_key = hdevice.0 as isize;
    // `Some(None)` = cached non-touchpad; `None` = cache miss.
    let cached = HANDLE_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .and_then(|map| map.get(&handle_key))
            .map(|cached| {
                if cached.touchpad {
                    cached.key.clone()
                } else {
                    None
                }
            })
    });
    if let Some(entry) = cached {
        return entry;
    }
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
    HANDLE_CACHE.with(|cache| {
        let mut guard = cache.borrow_mut();
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() >= HANDLE_CACHE_LIMIT {
            map.clear();
        }
        map.insert(
            handle_key,
            CachedDevice {
                key: key.clone(),
                touchpad,
            },
        );
    });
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
        let (key, touchpad) = cached_mouse_device(hdevice);
        set_last(key, touchpad);
    }
}

/// `(device_key, touchpad)` for the most recent Raw Input event.
pub(crate) fn last_device() -> (Option<Arc<str>>, bool) {
    LAST_DEVICE.with(|cell| {
        let last = cell.borrow();
        (last.key.clone(), last.touchpad)
    })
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

/// All Raw Input devices (mouse + HID), with parsed metadata.
fn enumerate_raw_devices() -> Vec<RawDevice> {
    let mut count = 0u32;
    // SAFETY: size query form (NULL list).
    let ret =
        unsafe { GetRawInputDeviceList(None, &mut count, size_of::<RAWINPUTDEVICELIST>() as u32) };
    if ret == u32::MAX || count == 0 || count > 4096 {
        return Vec::new();
    }
    let mut list = vec![RAWINPUTDEVICELIST::default(); count as usize];
    // SAFETY: buffer is sized for `count` entries and `count` is in/out.
    let ret = unsafe {
        GetRawInputDeviceList(
            Some(list.as_mut_ptr()),
            &mut count,
            size_of::<RAWINPUTDEVICELIST>() as u32,
        )
    };
    if ret == u32::MAX {
        return Vec::new();
    }
    let n = (ret as usize).min(list.len());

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
    devices
}

/// Scroll-capable input devices: precision touchpads (HID digitizer usage
/// 0x0D/0x05) first, then mice. IDs are `vid_xxxx&pid_yyyy` when available
/// (including Bluetooth `VID&..._PID&...` paths), else a mouse/HID fallback.
/// Deduped by id; a touchpad's companion mouse collection is folded into the
/// touchpad entry (its events report the touchpad key + touchpad flag).
pub fn list_input_devices() -> Vec<InputDevice> {
    let raw = enumerate_raw_devices();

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
        *lock(&TOUCHPAD_IDENTITIES) = Some(identities);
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
