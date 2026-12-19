//! Pure device-key helpers shared by Raw Input tracking and device matching.
//!
//! Always compiled (no Win32 dependency) so `cargo test -p smoothscroll-platform
//! --lib` exercises them on a Linux host as well as on Windows. Device keys
//! look like `vid_046d&pid_c52b`, `hid_gxtp7863` or `mouse_0001`.

/// Lowercase ASCII-alphanumeric runs, joined by single `_`; other characters
/// collapse to `_` and leading/trailing underscores are trimmed.
pub fn sanitize_key_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// Parse a hex run after `token` (4-8 digits) out of a lowercased path.
fn parse_hex_after(haystack: &str, token: &str) -> Option<u32> {
    let start = haystack.find(token)? + token.len();
    let rest = &haystack[start..];
    let mut digits = String::with_capacity(8);
    for ch in rest.chars() {
        if ch.is_ascii_hexdigit() && digits.len() < 8 {
            digits.push(ch);
        } else {
            break;
        }
    }
    if digits.len() < 4 {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok()
}

/// Parse `vid_xxxx&pid_yyyy` (or Bluetooth-style `VID&010c45_PID&fefe`) from a
/// Raw Input device path. IDs are kept as u32 so 24-bit Bluetooth device IDs
/// survive; USB IDs format as 4 lowercase hex digits.
pub fn parse_vid_pid(path: &str) -> Option<(u32, u32)> {
    let lower = path.to_ascii_lowercase();
    let vid = parse_hex_after(&lower, "vid_").or_else(|| parse_hex_after(&lower, "vid&"))?;
    let pid = parse_hex_after(&lower, "pid_").or_else(|| parse_hex_after(&lower, "pid&"))?;
    Some((vid, pid))
}

/// Canonical `vid_xxxx&pid_yyyy` key for a vendor/product pair.
pub fn key_from_vid_pid(vid: u32, pid: u32) -> String {
    format!("vid_{vid:04x}&pid_{pid:04x}")
}

/// Hardware-id component of a HID device interface path, normalised so that
/// sibling top-level collections of the same physical device match:
/// `\\?\HID#GXTP7863&Col02#...` -> `gxtp7863`,
/// `\\?\HID#VID_362D&PID_D107&MI_00#...` -> `vid_362d&pid_d107`.
pub fn hardware_prefix(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let after = lower.split("hid#").nth(1)?;
    let hwid = after.split('#').next()?;
    if hwid.is_empty() {
        return None;
    }
    let parts: Vec<&str> = hwid
        .split('&')
        .filter(|p| !(p.starts_with("col") || p.starts_with("mi_")))
        .collect();
    let joined = parts.join("&");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_key_part_lowercases_and_collapses_separators() {
        assert_eq!(sanitize_key_part("GXTP7863"), "gxtp7863");
        assert_eq!(sanitize_key_part("VID_046D&PID_C52B"), "vid_046d_pid_c52b");
        assert_eq!(sanitize_key_part("  --A  B..C--  "), "a_b_c");
        assert_eq!(sanitize_key_part(""), "");
        assert_eq!(sanitize_key_part("---"), "");
    }

    #[test]
    fn parse_vid_pid_handles_usb_bluetooth_and_hid_prefixes() {
        // USB HID interface path (`VID_`/`PID_`).
        assert_eq!(
            parse_vid_pid(
                r"\\?\HID#VID_046D&PID_C52B&MI_00#8&2f0e8f9a&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
            ),
            Some((0x046d, 0xc52b))
        );
        // Bluetooth-style path (`VID&`/`PID&`) keeps 24-bit IDs.
        assert_eq!(
            parse_vid_pid(r"\\?\HID#VID&010c45_PID&fefe&MI_02#8&1a2b3c4d&0&0000"),
            Some((0x010c45, 0xfefe))
        );
        // Case-insensitive; vendor/product ids are not confused by hex letters.
        assert_eq!(
            parse_vid_pid(r"\\?\hid#vid_362d&pid_d107&mi_00#7&1234abcd&0&0000"),
            Some((0x362d, 0xd107))
        );
        // No VID/PID tokens (e.g. a bare HID hardware id) or missing PID.
        assert_eq!(parse_vid_pid(r"\\?\HID#GXTP7863&Col02#..."), None);
        assert_eq!(parse_vid_pid(r"\\?\HID#VID_046D&MI_00#..."), None);
        // Short (<4 hex digit) runs are not valid ids.
        assert_eq!(parse_vid_pid(r"\\?\HID#VID_046&PID_C52B#..."), None);
    }

    #[test]
    fn key_from_vid_pid_formats_and_keeps_24_bit_ids() {
        assert_eq!(key_from_vid_pid(0x046d, 0xc52b), "vid_046d&pid_c52b");
        // `{:04x}` is a minimum width: 24-bit Bluetooth ids keep all significant
        // digits (a leading zero is not re-added) and still parse back exactly.
        assert_eq!(key_from_vid_pid(0x010c45, 0xfefe), "vid_10c45&pid_fefe");
        assert_eq!(
            parse_vid_pid("vid_10c45&pid_fefe"),
            Some((0x010c45, 0xfefe))
        );
        // The formatted key round-trips through parse_vid_pid.
        let key = key_from_vid_pid(0x362d, 0xd107);
        assert_eq!(parse_vid_pid(&key), Some((0x362d, 0xd107)));
    }

    #[test]
    fn hardware_prefix_normalizes_sibling_hid_collections() {
        // A vendor-defined HID hardware id (no VID/PID) is used verbatim.
        assert_eq!(
            hardware_prefix(r"\\?\HID#GXTP7863&Col02#8&1a2b3c4d&0&0001#{...}"),
            Some("gxtp7863".to_owned())
        );
        // `MI_xx` (interface) and `Colxx` (collection) suffixes are stripped so
        // the digitizer collection and its sibling mouse collection share a prefix.
        assert_eq!(
            hardware_prefix(r"\\?\HID#VID_362D&PID_D107&MI_00#7&1234abcd&0&0000#{...}"),
            Some("vid_362d&pid_d107".to_owned())
        );
        assert_eq!(
            hardware_prefix(r"\\?\hid#vid_046d&pid_c52b&mi_01&col02#7&5678ef01&0&0001"),
            Some("vid_046d&pid_c52b".to_owned())
        );
        // Non-HID paths and empty hardware ids have no prefix.
        assert_eq!(hardware_prefix(r"\\?\USB#VID_046D&PID_C52B#..."), None);
        assert_eq!(hardware_prefix(r"\\?\HID##..."), None);
        assert_eq!(hardware_prefix(""), None);
    }
}
