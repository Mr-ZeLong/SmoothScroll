//! Pure classification helpers: tray identity, shell/builtin process and
//! window-class heuristics, executable basename defaults.
//!
//! Always compiled (no Win32 dependency) so `cargo test -p smoothscroll-platform
//! --lib` exercises them on a Linux host as well as on Windows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::text::{contains_ascii_ignore_case, ends_with_ascii_ignore_case};

// ---------------------------------------------------------------------------
// Tray identity
// ---------------------------------------------------------------------------

/// Counter mixed into [`random_icon_id`] so two icons spawned in the same
/// clock tick / process still differ.
static ICON_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Window class for a tray instance: the default class when `instance` is
/// empty, otherwise `SmoothScrollTrayHostNative_<instance>`.
///
/// `instance` is expected to be a short hex/config identifier from the app;
/// characters outside ASCII alphanumeric / `_` / `-` are dropped and the suffix
/// is capped at 64 chars so a bad config value cannot produce an invalid or
/// oversized window class. An instance that sanitizes to empty falls back to
/// the default class.
pub(crate) fn window_class(instance: &str) -> String {
    let suffix: String = instance
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(64)
        .collect();
    if suffix.is_empty() {
        crate::TRAY_WINDOW_CLASS.to_owned()
    } else {
        format!("{}_{}", crate::TRAY_WINDOW_CLASS, suffix)
    }
}

/// Per-launch random non-zero tray icon id (`NOTIFYICONDATA.uID`).
///
/// Seeded from the wall clock (nanos), process id and a monotonic counter, then
/// mixed with splitmix64 so icons in one process/launch differ; never zero.
/// Used both as the shell icon id and as the value the classic callback
/// carries in `wParam` (mismatches are ignored).
pub(crate) fn random_icon_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = ICON_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut x =
        nanos ^ ((std::process::id() as u64) << 32) ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let id = (x as u32) ^ ((x >> 32) as u32);
    if id == 0 {
        1
    } else {
        id
    }
}

// ---------------------------------------------------------------------------
// Shell / built-in process and window classification
// ---------------------------------------------------------------------------

/// Shell/desktop windows that are never useful in an app picker.
///
/// `Windows.UI.Core.CoreWindow` is deliberately NOT listed: on Windows 11 a UWP
/// app's real window is a top-level CoreWindow owned by the app process (e.g.
/// `SystemSettings.exe`), so it is a genuine running-app candidate and is
/// filtered by the shell-host process list instead.
pub(crate) fn is_shell_window_class(cls: &str) -> bool {
    const SHELL_CLASSES: &[&str] = &[
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "ApplicationManager_DesktopShellWindow",
        "ForegroundStaging",
        "MultitaskingViewFrame",
        "Shell_InputSwitchTopLevelWindow",
        "TaskListThumbnailWnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "SysShadow",
        "tooltips_class32",
    ];
    SHELL_CLASSES.iter().any(|c| cls.eq_ignore_ascii_case(c))
        || cls
            .to_ascii_lowercase()
            .starts_with("xamlexplorerhostislandwindow")
        || cls.eq_ignore_ascii_case("Windows.UI.Composition.DesktopWindowContentBridge")
}

/// WebView2's internal top-level helper window is titled `wv_<digits>`; it is
/// not a user-facing app window (the host app's own window is listed instead).
pub(crate) fn is_internal_webview_window(process_name: &str, title: &str) -> bool {
    if !process_name.eq_ignore_ascii_case("msedgewebview2.exe") {
        return false;
    }
    match title.trim().strip_prefix("wv_") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Shell/OS processes that are never useful in an app picker (Start/Search/
/// input/experience hosts, the UWP frame host itself, and OS core processes).
pub(crate) fn is_shell_host_process(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "applicationframehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "shellexperiencehost.exe"
            | "textinputhost.exe"
            | "lockapp.exe"
            | "sihost.exe"
            | "dwm.exe"
            | "csrss.exe"
            | "winlogon.exe"
            | "logonui.exe"
            | "runtimebroker.exe"
            | "smartscreen.exe"
            | "searchapp.exe"
            | "inkinputhost.exe"
    )
}

/// Installation path is under `WindowsApps` (Store/UWP package payload).
pub(crate) fn path_is_windows_app(path: &str) -> bool {
    contains_ascii_ignore_case(path, "\\windowsapps\\")
        || ends_with_ascii_ignore_case(path, "\\windowsapps")
}

/// Built-in Windows / Store app heuristics (these already have native smooth
/// scrolling, so the router passes them through unless force-enabled).
pub(crate) fn is_builtin_windows_app_name(process_name: &str) -> bool {
    let name = process_name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "applicationframehost.exe"
            | "systemsettings.exe"
            | "calculatorapp.exe"
            | "calculator.exe"
            | "microsoft.photos.exe"
            | "photos.exe"
            | "winstore.app.exe"
            | "windowsstore.exe"
            | "microsoft.windowsstore.exe"
            | "notepad.exe"
            | "microsoft.windowsnotepad.exe"
    ) || name.starts_with("microsoft.photos")
        || name.starts_with("microsoft.windowsstore")
        || name.starts_with("winstore.app")
        || name.starts_with("calculatorapp")
}

// ---------------------------------------------------------------------------
// Executable basename / display-name defaults
// ---------------------------------------------------------------------------

/// Basename of an executable path, lowercased (`None` when empty).
pub(crate) fn file_name_lower(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_ascii_lowercase())
    }
}

/// Human display name used before/without a version-resource `FileDescription`.
pub(crate) fn default_display_name(process_name: &str) -> String {
    let stem = process_name.strip_suffix(".exe").unwrap_or(process_name);
    match stem {
        "applicationframehost" => "Application Frame Host".to_owned(),
        "systemsettings" => "Settings".to_owned(),
        "calculatorapp" | "calculator" => "Calculator".to_owned(),
        "microsoft.photos" | "photos" => "Photos".to_owned(),
        "winstore.app" | "windowsstore" | "microsoft.windowsstore" => "Microsoft Store".to_owned(),
        "notepad" | "microsoft.windowsnotepad" => "Notepad".to_owned(),
        _ => stem.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn window_class_names_default_or_sanitized_instance() {
        // Empty/fully-invalid instances fall back to the default class.
        assert_eq!(window_class(""), crate::TRAY_WINDOW_CLASS);
        assert_eq!(window_class(".."), crate::TRAY_WINDOW_CLASS);
        assert_eq!(window_class("配置 /"), crate::TRAY_WINDOW_CLASS);

        // Hex config ids pass through; invalid characters are dropped.
        assert_eq!(
            window_class("prb1234a"),
            "SmoothScrollTrayHostNative_prb1234a"
        );
        assert_eq!(
            window_class("A-b_9/../x y"),
            "SmoothScrollTrayHostNative_A-b_9xy"
        );

        // The suffix is capped at 64 chars (class name stays well below 256).
        let long = "x".repeat(100);
        let class = window_class(&long);
        assert_eq!(
            class,
            format!("SmoothScrollTrayHostNative_{}", "x".repeat(64))
        );
        assert_eq!(class.len(), crate::TRAY_WINDOW_CLASS.len() + 1 + 64);
    }

    #[test]
    fn random_icon_ids_are_nonzero_and_distinct() {
        let ids: HashSet<u32> = (0..64).map(|_| random_icon_id()).collect();
        assert_eq!(ids.len(), 64, "icon ids must be distinct: {ids:?}");
        assert!(!ids.contains(&0), "icon id 0 is reserved/invalid");
    }

    #[test]
    fn shell_and_builtin_process_classification_helpers() {
        // Shell windows: exact class names (case-insensitive), the XAML island
        // prefix and the composition bridge; regular app windows are not shell.
        assert!(is_shell_window_class("Progman"));
        assert!(is_shell_window_class("shell_traywnd"));
        assert!(is_shell_window_class("XamlExplorerHostIslandWindow_1234"));
        assert!(is_shell_window_class(
            "Windows.UI.Composition.DesktopWindowContentBridge"
        ));
        assert!(!is_shell_window_class("Chrome_WidgetWin_1"));
        assert!(!is_shell_window_class(""));

        // Shell/OS host processes (case-insensitive) are filtered from pickers;
        // user apps are not.
        assert!(is_shell_host_process("SearchHost.exe"));
        assert!(is_shell_host_process("applicationframehost.exe"));
        assert!(is_shell_host_process("DWM.EXE"));
        assert!(!is_shell_host_process("chrome.exe"));
        assert!(!is_shell_host_process("smoothscroll-native.exe"));

        // WebView2's internal `wv_<digits>` helper window is filtered only for
        // msedgewebview2.exe; real titles/other owners are kept.
        assert!(is_internal_webview_window("msedgewebview2.exe", "wv_123"));
        assert!(is_internal_webview_window("MSEDGEWEBVIEW2.EXE", " wv_42 "));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "wv_"));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "wv_abc"));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "My App"));
        assert!(!is_internal_webview_window("chrome.exe", "wv_123"));

        // WindowsApps/UWP paths and built-in app names are recognized
        // case-insensitively; ordinary apps are not.
        assert!(path_is_windows_app(
            r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.0\CalculatorApp.exe"
        ));
        assert!(path_is_windows_app(
            r"c:\program files\windowsapps\foo\app.exe"
        ));
        assert!(!path_is_windows_app(
            r"C:\Program Files\Google\Chrome\chrome.exe"
        ));
        // `\WindowsApps` must be a full path component, not a prefix of an
        // unrelated directory name.
        assert!(!path_is_windows_app(r"C:\WindowsAppsPortable\app.exe"));
        assert!(!path_is_windows_app(r"C:\Tools\WindowsApps-Dev\app.exe"));
        assert!(path_is_windows_app(r"C:\Program Files\WindowsApps"));
        assert!(path_is_windows_app(r"C:\WindowsApps\app.exe"));
        assert!(is_builtin_windows_app_name("Notepad.exe"));
        assert!(is_builtin_windows_app_name("calculatorapp.exe"));
        assert!(is_builtin_windows_app_name("microsoft.photos.exe"));
        assert!(!is_builtin_windows_app_name("chrome.exe"));

        // Executable basename extraction + display-name default mapping.
        assert_eq!(
            file_name_lower(r"C:\Program Files\Google\Chrome\Application\Chrome.EXE"),
            Some("chrome.exe".to_owned())
        );
        assert_eq!(
            file_name_lower("C:/Apps/App.exe"),
            Some("app.exe".to_owned())
        );
        assert_eq!(file_name_lower(r"C:\"), None);
        assert_eq!(default_display_name("notepad.exe"), "Notepad");
        assert_eq!(default_display_name("chrome.exe"), "chrome");
    }
}
