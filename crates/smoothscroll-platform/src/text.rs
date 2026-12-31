//! Pure text/path helpers shared by the platform layer.
//!
//! Always compiled (no Win32 dependency) so `cargo test -p smoothscroll-platform
//! --lib` exercises them on a Linux host as well as on Windows.

/// True when `haystack` contains `needle` under ASCII case-insensitive matching
/// (no allocation; `haystack` is usually a device path / exe path).
pub fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.iter().zip(n).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

/// True when `haystack` ends with `needle` under ASCII case-insensitive matching.
pub fn ends_with_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h[h.len() - n.len()..]
        .iter()
        .zip(n)
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Strip a Windows verbatim path prefix (`\\?\`) from `path`, leaving other
/// paths untouched.
///
/// Verbatim UNC paths (`\\?\UNC\server\share\...`) must be converted back to
/// the classic UNC form (`\\server\share\...`): simply dropping `\\?\` would
/// leave `UNC\server\share\...`, which is a relative path and would be written
/// to the HKCU Run value as an unusable command.
pub fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
        {
            return format!(r"\\{}", &rest[4..]);
        }
        return rest.to_owned();
    }
    path.to_owned()
}

/// Normalize an executable path for equality comparison: trim whitespace and
/// surrounding quotes, strip the verbatim prefix, use backslashes and lowercase.
pub fn normalize_exe_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    strip_verbatim(trimmed)
        .replace('/', "\\")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_ascii_ignore_case_matches_windows_paths() {
        assert!(contains_ascii_ignore_case(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"\program files\google"
        ));
        assert!(contains_ascii_ignore_case(
            r"C:\Windows\System32",
            "WINDOWS"
        ));
        assert!(contains_ascii_ignore_case(
            r"C:\Apps\WinStore.App.exe",
            ".app.EXE"
        ));
        // An empty needle matches anything (useful for optional filters).
        assert!(contains_ascii_ignore_case("anything", ""));

        assert!(!contains_ascii_ignore_case(
            r"C:\Apps\chrome.exe",
            "firefox"
        ));
        assert!(!contains_ascii_ignore_case(
            "short.exe",
            "shorter-than-the-haystack"
        ));
        assert!(!contains_ascii_ignore_case("", "x"));
    }

    #[test]
    fn normalize_exe_path_handles_quotes_slashes_case_and_verbatim_prefix() {
        let expected = r"c:\program files\smoothscroll\smoothscroll-native.exe";
        assert_eq!(
            normalize_exe_path(r#""C:\Program Files\SmoothScroll\smoothscroll-native.exe""#),
            expected
        );
        assert_eq!(
            normalize_exe_path("  C:/Program Files/SmoothScroll/smoothscroll-native.exe  "),
            expected
        );
        assert_eq!(
            normalize_exe_path(r"\\?\C:\PROGRAM FILES\SmoothScroll\SmoothScroll-Native.EXE"),
            expected
        );
        // A verbatim prefix is stripped even without quotes/whitespace.
        assert_eq!(strip_verbatim(r"\\?\C:\Apps\app.exe"), r"C:\Apps\app.exe");
        assert_eq!(strip_verbatim(r"C:\Apps\app.exe"), r"C:\Apps\app.exe");
        // Verbatim UNC paths must return to the classic `\\server\share` form.
        assert_eq!(
            strip_verbatim(r"\\?\UNC\fileserver\share\SmoothScroll\smoothscroll-native.exe"),
            r"\\fileserver\share\SmoothScroll\smoothscroll-native.exe"
        );
        assert_eq!(
            strip_verbatim(r"\\?\unc\fileserver\share\app.exe"),
            r"\\fileserver\share\app.exe"
        );
        assert_eq!(
            normalize_exe_path(r"\\?\UNC\fileserver\share\app.exe"),
            normalize_exe_path(r"\\fileserver\share\app.exe")
        );
    }

    #[test]
    fn ends_with_ascii_ignore_case_matches_path_suffixes() {
        assert!(ends_with_ascii_ignore_case(
            r"C:\Program Files\WindowsApps",
            r"\windowsapps"
        ));
        assert!(ends_with_ascii_ignore_case("foo.exe", "EXE"));
        assert!(!ends_with_ascii_ignore_case(
            r"C:\WindowsAppsPortable",
            r"\windowsapps"
        ));
        assert!(!ends_with_ascii_ignore_case(
            "short",
            "longer-than-haystack"
        ));
    }
}
