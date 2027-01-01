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

/// Split a Windows command line (as stored in the `Run` registry value) into
/// its executable token (without surrounding quotes) and the remaining argument
/// text (including the separating whitespace), preserving the user's arguments.
///
/// * A quoted executable (`"C:\A B\app.exe" --x`) ends at the closing quote.
/// * An unquoted line splits at the first whitespace. When `expected_exe` is
///   supplied, the longest whitespace-delimited prefix whose normalized path
///   equals that executable is used instead, so an unquoted path containing
///   spaces (`C:\A B\app.exe --x`) still preserves `--x` while matching.
/// * Leading whitespace before the executable is ignored.
pub fn split_command_line<'a>(raw: &'a str, expected_exe: Option<&str>) -> (&'a str, &'a str) {
    let start = raw.len() - raw.trim_start().len();
    let trimmed = &raw[start..];
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let token = &rest[..end];
            let suffix = &rest[end + 1..];
            return (token, suffix);
        }
        // Unterminated quote: treat the rest as the token (no arguments).
        return (rest, "");
    }
    if let Some(expected) = expected_exe {
        let want = normalize_exe_path(expected);
        if normalize_exe_path(trimmed) == want {
            return (trimmed, "");
        }
        let mut best: Option<(&str, &str)> = None;
        for (idx, ch) in trimmed.char_indices() {
            if !ch.is_whitespace() {
                continue;
            }
            let (candidate, suffix) = trimmed.split_at(idx);
            if normalize_exe_path(candidate) == want {
                // Keep the longest matching prefix (a path with spaces ends at
                // a later boundary than its first component).
                best = Some((candidate, suffix));
            }
        }
        if let Some(pair) = best {
            return pair;
        }
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => trimmed.split_at(idx),
        None => (trimmed, ""),
    }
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
    fn split_command_line_preserves_args_and_matches_exe_token() {
        // Quoted executable: token is unquoted, args suffix keeps its spacing.
        let (token, suffix) =
            split_command_line(r#""C:\Program Files\App\app.exe" --tray --x=1"#, None);
        assert_eq!(token, r"C:\Program Files\App\app.exe");
        assert_eq!(suffix, " --tray --x=1");
        // Leading whitespace is ignored.
        let (token, suffix) = split_command_line(r#"  "C:\Apps\app.exe""#, None);
        assert_eq!(token, r"C:\Apps\app.exe");
        assert_eq!(suffix, "");
        // Unquoted simple path and args.
        let (token, suffix) = split_command_line(r"C:\Apps\app.exe --tray", None);
        assert_eq!(token, r"C:\Apps\app.exe");
        assert_eq!(suffix, " --tray");
        // Unquoted path with spaces only splits correctly when the expected exe
        // is known: the whole matching path is kept as token and args preserved.
        let expected = r"C:\Program Files\App\app.exe";
        let (token, suffix) =
            split_command_line(r"C:\Program Files\App\app.exe --tray --x=1", Some(expected));
        assert_eq!(token, expected);
        assert_eq!(suffix, " --tray --x=1");
        // Whole-line match (no args) returns no suffix.
        let (token, suffix) = split_command_line(expected, Some(expected));
        assert_eq!(token, expected);
        assert_eq!(suffix, "");
        // Wrong executable: falls back to the first whitespace token and the
        // caller's normalized comparison rejects it.
        let (token, _) = split_command_line(r"C:\Other\app.exe --tray", Some(expected));
        assert_eq!(token, r"C:\Other\app.exe");
        assert_ne!(normalize_exe_path(token), normalize_exe_path(expected));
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
