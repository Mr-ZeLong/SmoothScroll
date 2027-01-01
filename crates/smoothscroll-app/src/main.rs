//! SmoothScroll — native Rust smooth scrolling for Windows.
//!
//! A small native tray runtime (Win32 hook + engine worker + pacer) with an
//! eframe/egui settings and tray-panel window loaded on demand.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod engine_worker;
mod i18n;
mod runtime;
mod shared;
mod ui;

use runtime::Args;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            // CLI usage errors are reported to stderr and exit 2 without
            // touching the config dir (no directory/log/cookie/registry side
            // effects), before the panic hook is installed.
            eprintln!("SmoothScroll: {err}");
            eprintln!("Try 'SmoothScroll --help' for usage.");
            std::process::exit(2);
        }
    };

    if args.help {
        // Pure help query: print to stdout and exit without touching the
        // config dir (same no-side-effect contract as --version).
        print!("{}", usage());
        return;
    }

    if args.version {
        // Pure version query: print to stdout and exit without touching the
        // config dir (no directory, log, cookie or version.txt side effects).
        // stdout is visible when launched from a console / with redirection.
        println!("SmoothScroll {VERSION} (native Rust)");
        return;
    }

    install_panic_hook(args.config_dir.as_deref());

    // winit/egui on Windows needs DPI awareness before any window/monitor
    // queries. eframe sets it for its window; setting it early keeps monitor
    // and cursor coordinates consistent in the main thread as well.
    // (platform queries are DPI-aware through winit/eframe when a UI exists.)

    let code = runtime::run(args);
    // Persist any log lines the async batch logger still holds (runtime
    // cleanup and the UI child/preview paths also flush at their return
    // points; this covers early/other returns and is a cheap no-op when the
    // queue is already empty).
    config::flush_log();
    std::process::exit(code);
}

fn usage() -> &'static str {
    "SmoothScroll — native Rust smooth scrolling for Windows

Usage: SmoothScroll [options]

Options:
  -h, --help                 Show this help and exit (no config side effects)
  -V, --version              Print the version and exit (no config side effects)
  --show-settings            Open the settings window (second-launch default)
  --tray-panel               Open the compact tray quick panel instead of settings
  --minimized                Start minimized to the tray (overrides start_minimized=false)
  --tab <id>                 Open settings on a tab: scroll, advanced, apps, devices,
                             game_mode (or gamemode), behavior, about
  --scroll <px>              Initial settings scroll offset (validation/screenshot aid)
  --topmost                  Keep the window topmost (validation/screenshot aid)
  --no-auto-close            Keep the tray panel open on focus loss (validation aid)
  --config-dir <path>        Scratch/portable config directory (absolute path;
                             autostart reconciliation is skipped for custom dirs)
  --allow-injected           Accept injected wheel events (testing)
  --no-single-instance       Do not activate a running instance (testing)
  --ui-only                  Run the settings UI in-process as a read-only preview
                             (no config backups, migrations or log files written)
  --ui-child                 Internal: run as the on-demand UI child process
  --parent-pid <pid>         Internal: runtime PID for the UI child watchdog
  --parent-lock <file>       Internal: parent-liveness lock sentinel file name
  --ui-closing <file>        Internal: per-cookie UI close-request marker file name

A second launch while a runtime is already running forwards these options
(`--tab`, `--tray-panel`, `--topmost`, `--no-auto-close`, `--scroll`) to the
running runtime / already-open settings window.
"
}

/// Log directory used by the panic hook for a `--config-dir` override.
///
/// * `None` (not passed): the default config dir (normal production panic log).
/// * explicit empty/whitespace value: **no** panic log directory at all. It
///   must not fall back to the production config dir: `AppPaths::resolve`
///   treats an empty string as "not set" and would write `panic.log` into the
///   real production logs for an invocation that `run()` rejects with exit 2
///   before touching any config dir (audit P3).
/// * non-empty override: that config dir's `logs/`.
fn panic_log_dir(config_dir_override: Option<&str>) -> std::path::PathBuf {
    match config_dir_override {
        Some(dir) if dir.trim().is_empty() => std::path::PathBuf::new(),
        other => config::AppPaths::resolve(other).logs_dir,
    }
}

fn install_panic_hook(config_dir_override: Option<&str>) {
    let log_dir = panic_log_dir(config_dir_override);
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("panic: {info}\n");
        if !log_dir.as_os_str().is_empty() {
            // Reuse the rotating append helper so a repeated panic loop cannot
            // grow panic.log without bound (4 MiB x 3 generations, synchronous
            // so the line is on disk before the process ends).
            let _ = config::append_log_line(&log_dir.join("panic.log"), &msg);
        }
        default_hook(info);
    }));
}

fn parse_ints<const N: usize>(value: &str, flag: &str) -> Result<[i32; N], String> {
    // Require exactly N comma-separated integers: missing components used to be
    // silently zero-filled and extra components silently ignored (e.g.
    // `--work 1,2` became `(1,2,0,0)`), which hid malformed invocations (audit
    // P3). Every component must also parse as an i32.
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    if parts.len() != N {
        return Err(format!(
            "invalid value '{value}' for {flag} (expected exactly {N} comma-separated integers)"
        ));
    }
    let mut out = [0i32; N];
    for (i, part) in parts.into_iter().enumerate() {
        out[i] = part.parse::<i32>().map_err(|_| {
            format!("invalid value '{value}' for {flag} (expected comma-separated integers)")
        })?;
    }
    Ok(out)
}

/// Take the value following a value-taking option. A missing next token (or
/// one that starts with `--`, i.e. the next option) is a usage error instead of
/// silently falling back to a default (e.g. a trailing `--config-dir` must not
/// fall back to the production config dir). Negative numbers like `-20,10` are
/// accepted as values; only `--`-prefixed tokens are treated as options.
fn take_value<'a>(raw: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    match raw.get(*i + 1) {
        Some(value) if !value.starts_with("--") => {
            *i += 1;
            Ok(value.as_str())
        }
        _ => Err(format!("option '{flag}' requires a value")),
    }
}

fn parse_tab(value: &str, flag: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        Err(format!("option '{flag}' requires a non-empty value"))
    } else {
        Ok(value.to_owned())
    }
}

fn parse_scroll(value: &str, flag: &str) -> Result<f32, String> {
    let scroll = value
        .parse::<f32>()
        .map_err(|_| format!("invalid value '{value}' for {flag} (expected a number)"))?;
    if !scroll.is_finite() {
        return Err(format!(
            "invalid value '{value}' for {flag} (expected a finite number)"
        ));
    }
    Ok(scroll)
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    parse_args_from(&raw)
}

/// Parse CLI arguments (pure; unit-tested). Returns a usage error for unknown
/// flags/arguments, missing option values and unparsable numeric values; no
/// side effects happen here so `main` can exit 2 before touching the config dir.
fn parse_args_from(raw: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut i = 0;
    while i < raw.len() {
        let arg = raw[i].as_str();
        match arg {
            "--help" | "-h" => args.help = true,
            "--version" | "-V" => args.version = true,
            "--ui-only" => args.ui_only = true,
            "--show-settings" => args.show_settings = true,
            "--tray-panel" => args.tray_panel = true,
            "--allow-injected" => args.allow_injected = true,
            "--no-single-instance" => args.no_single_instance = true,
            "--topmost" => args.topmost = true,
            "--no-auto-close" => args.no_auto_close = true,
            "--ui-child" => args.ui_child = true,
            // Explicitly request starting in the tray (overrides a config with
            // start_minimized=false).
            "--minimized" => args.minimized = true,
            "--parent-pid" => {
                let value = take_value(raw, &mut i, "--parent-pid")?;
                args.parent_pid = Some(value.parse::<u32>().map_err(|_| {
                    format!("invalid value '{value}' for --parent-pid (expected a PID)")
                })?);
            }
            "--parent-lock" => {
                let value = take_value(raw, &mut i, "--parent-lock")?;
                if value.trim().is_empty() {
                    return Err("option '--parent-lock' requires a non-empty value".to_owned());
                }
                args.parent_lock = Some(value.to_owned());
            }
            "--ui-closing" => {
                let value = take_value(raw, &mut i, "--ui-closing")?;
                if value.trim().is_empty() {
                    return Err("option '--ui-closing' requires a non-empty value".to_owned());
                }
                args.ui_closing = Some(value.to_owned());
            }
            "--cursor" => {
                let value = take_value(raw, &mut i, "--cursor")?;
                let a = parse_ints::<2>(value, "--cursor")?;
                args.cursor = (a[0], a[1]);
            }
            "--work" => {
                let value = take_value(raw, &mut i, "--work")?;
                let a = parse_ints::<4>(value, "--work")?;
                args.work = (a[0], a[1], a[2], a[3]);
            }
            "--dpi" => {
                let value = take_value(raw, &mut i, "--dpi")?;
                args.dpi = value.parse::<u32>().map_err(|_| {
                    format!("invalid value '{value}' for --dpi (expected an integer)")
                })?;
            }
            "--config-dir" => {
                // A missing value is a usage error; an explicit empty value
                // (`""`) is passed through so `run` rejects it explicitly.
                let value = take_value(raw, &mut i, "--config-dir")?;
                args.config_dir = Some(value.to_owned());
            }
            "--tab" => {
                let value = take_value(raw, &mut i, "--tab")?;
                args.tab = Some(parse_tab(value, "--tab")?);
            }
            "--scroll" => {
                let value = take_value(raw, &mut i, "--scroll")?;
                args.scroll = parse_scroll(value, "--scroll")?;
            }
            other if other.starts_with("--config-dir=") => {
                let value = &other["--config-dir=".len()..];
                // Empty `--config-dir=` is kept for `run` to reject (same exit
                // code/message as an explicit empty value).
                args.config_dir = Some(value.to_owned());
            }
            other if other.starts_with("--tab=") => {
                args.tab = Some(parse_tab(&other["--tab=".len()..], "--tab")?);
            }
            other if other.starts_with("--scroll=") => {
                args.scroll = parse_scroll(&other["--scroll=".len()..], "--scroll")?;
            }
            other if other.starts_with("--dpi=") => {
                let value = &other["--dpi=".len()..];
                args.dpi = value.parse::<u32>().map_err(|_| {
                    format!("invalid value '{value}' for --dpi (expected an integer)")
                })?;
            }
            other if other.starts_with("--cursor=") => {
                let value = &other["--cursor=".len()..];
                let a = parse_ints::<2>(value, "--cursor")?;
                args.cursor = (a[0], a[1]);
            }
            other if other.starts_with("--work=") => {
                let value = &other["--work=".len()..];
                let a = parse_ints::<4>(value, "--work")?;
                args.work = (a[0], a[1], a[2], a[3]);
            }
            other if other.starts_with("--parent-pid=") => {
                let value = &other["--parent-pid=".len()..];
                args.parent_pid = Some(value.parse::<u32>().map_err(|_| {
                    format!("invalid value '{value}' for --parent-pid (expected a PID)")
                })?);
            }
            other if other.starts_with("--parent-lock=") => {
                let value = &other["--parent-lock=".len()..];
                if value.trim().is_empty() {
                    return Err("option '--parent-lock' requires a non-empty value".to_owned());
                }
                args.parent_lock = Some(value.to_owned());
            }
            other if other.starts_with("--ui-closing=") => {
                let value = &other["--ui-closing=".len()..];
                if value.trim().is_empty() {
                    return Err("option '--ui-closing' requires a non-empty value".to_owned());
                }
                args.ui_closing = Some(value.to_owned());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'"));
            }
            other => {
                return Err(format!("unexpected argument '{other}'"));
            }
        }
        i += 1;
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        parse_args_from(&owned)
    }

    #[test]
    fn help_and_version_flags_are_recognized_and_documented() {
        assert!(parse(&["--help"]).unwrap().help);
        assert!(parse(&["-h"]).unwrap().help);
        assert!(parse(&["--version"]).unwrap().version);
        assert!(parse(&["-V"]).unwrap().version);
        let usage = usage();
        for flag in [
            "--help",
            "--version",
            "--show-settings",
            "--tray-panel",
            "--minimized",
            "--tab",
            "--scroll",
            "--topmost",
            "--no-auto-close",
            "--config-dir",
            "--allow-injected",
            "--no-single-instance",
            "--ui-only",
        ] {
            assert!(usage.contains(flag), "usage text must mention {flag}");
        }
    }

    #[test]
    fn missing_option_values_are_usage_errors() {
        for flag in [
            "--config-dir",
            "--tab",
            "--scroll",
            "--dpi",
            "--cursor",
            "--work",
            "--parent-pid",
            "--parent-lock",
        ] {
            let err = parse(&[flag]).unwrap_err();
            assert!(err.contains("requires a value"), "trailing {flag}: {err}");
            // A following option is not swallowed as the value.
            let err = parse(&[flag, "--topmost"]).unwrap_err();
            assert!(
                err.contains("requires a value"),
                "{flag} followed by --topmost: {err}"
            );
        }
    }

    #[test]
    fn unknown_flags_and_unexpected_positionals_are_usage_errors() {
        let err = parse(&["--bogus"]).unwrap_err();
        assert!(err.contains("unknown option '--bogus'"), "{err}");
        let err = parse(&["-x"]).unwrap_err();
        assert!(err.contains("unknown option '-x'"), "{err}");
        let err = parse(&["extra"]).unwrap_err();
        assert!(err.contains("unexpected argument 'extra'"), "{err}");
    }

    #[test]
    fn all_flags_and_values_parse() {
        let a = parse(&[
            "--ui-only",
            "--show-settings",
            "--tray-panel",
            "--minimized",
            "--topmost",
            "--no-auto-close",
            "--allow-injected",
            "--no-single-instance",
            "--config-dir",
            "E:\\scratch",
            "--tab",
            "apps",
            "--scroll",
            "120.5",
            "--dpi",
            "144",
            "--cursor",
            "10,-20",
            "--work",
            "0,0,1920,1080",
            "--ui-child",
            "--parent-pid",
            "42",
            "--parent-lock",
            "runtime-parent-abc.lock",
        ])
        .unwrap();
        assert!(a.ui_only && a.show_settings && a.tray_panel && a.minimized);
        assert!(a.topmost && a.no_auto_close && a.allow_injected && a.no_single_instance);
        assert_eq!(a.config_dir.as_deref(), Some("E:\\scratch"));
        assert_eq!(a.tab.as_deref(), Some("apps"));
        assert_eq!(a.scroll, 120.5);
        assert_eq!(a.dpi, 144);
        assert_eq!(a.cursor, (10, -20));
        assert_eq!(a.work, (0, 0, 1920, 1080));
        assert!(a.ui_child);
        assert_eq!(a.parent_pid, Some(42));
        assert_eq!(a.parent_lock.as_deref(), Some("runtime-parent-abc.lock"));
        assert!(!a.help && !a.version);
    }

    #[test]
    fn equals_forms_parse_and_empty_values_are_handled() {
        let a = parse(&[
            "--config-dir=E:\\scratch",
            "--tab=behavior",
            "--scroll=50",
            "--dpi=120",
            "--cursor=-1,2",
            "--work=1,2,3,4",
            "--parent-pid=7",
            "--parent-lock=lock-name",
        ])
        .unwrap();
        assert_eq!(a.config_dir.as_deref(), Some("E:\\scratch"));
        assert_eq!(a.tab.as_deref(), Some("behavior"));
        assert_eq!(a.scroll, 50.0);
        assert_eq!(a.dpi, 120);
        assert_eq!(a.cursor, (-1, 2));
        assert_eq!(a.work, (1, 2, 3, 4));
        assert_eq!(a.parent_pid, Some(7));
        assert_eq!(a.parent_lock.as_deref(), Some("lock-name"));

        // `--config-dir ""` / `--config-dir=` keep the explicit-empty marker so
        // `runtime::run` rejects it (with exit 2) instead of falling back to the
        // production config dir.
        assert_eq!(
            parse(&["--config-dir", ""]).unwrap().config_dir.as_deref(),
            Some("")
        );
        assert_eq!(
            parse(&["--config-dir="]).unwrap().config_dir.as_deref(),
            Some("")
        );
    }

    #[test]
    fn invalid_numeric_or_empty_option_values_are_usage_errors() {
        for args in [
            vec!["--scroll", "abc"],
            vec!["--scroll=NaN"],
            vec!["--scroll"],
            vec!["--scroll="],
            vec!["--dpi", "abc"],
            vec!["--dpi="],
            vec!["--cursor", "1,x"],
            vec!["--cursor="],
            vec!["--work", "1,2,x,4"],
            vec!["--work="],
            vec!["--parent-pid", "-1"],
            vec!["--parent-pid=abc"],
            vec!["--tab", ""],
            vec!["--tab="],
            vec!["--parent-lock="],
        ] {
            assert!(parse(&args).is_err(), "expected error for {args:?}");
        }
    }

    #[test]
    fn int_list_options_require_exactly_the_expected_component_count() {
        // Missing components must not be zero-filled and extras must not be
        // silently ignored (audit P3 parse_ints).
        for args in [
            vec!["--cursor", "5"],
            vec!["--cursor=5"],
            vec!["--cursor", "1,2,3"],
            vec!["--cursor=1,2,3"],
            vec!["--cursor", "1,,2"],
            vec!["--work", "1,2"],
            vec!["--work", "1,2,3"],
            vec!["--work", "1,2,3,4,5"],
            vec!["--work=1,2,3,4,5"],
        ] {
            assert!(
                parse(&args).is_err(),
                "expected exact component count error for {args:?}"
            );
        }
        // Exact counts (including negatives and surrounding whitespace) parse.
        assert_eq!(parse(&["--cursor", "5,-2"]).unwrap().cursor, (5, -2));
        assert_eq!(parse(&["--cursor= -3 , 4 "]).unwrap().cursor, (-3, 4));
        assert_eq!(
            parse(&["--work=0,0,1920,1080"]).unwrap().work,
            (0, 0, 1920, 1080)
        );
    }

    #[test]
    fn panic_hook_never_falls_back_to_production_logs_for_empty_config_dir() {
        // `--config-dir ""`/whitespace is an explicit invalid value (run()
        // exits 2): the panic hook must not resolve it to the production logs.
        let default_logs = config::AppPaths::resolve(None).logs_dir;
        assert_eq!(panic_log_dir(None), default_logs);
        for empty in ["", " ", "   ", "\t", "\n  "] {
            assert!(
                panic_log_dir(Some(empty)).as_os_str().is_empty(),
                "explicit empty --config-dir {empty:?} must have no panic log dir"
            );
        }
        // A real override still logs into that config dir's logs/.
        let custom =
            std::env::temp_dir().join(format!("smoothscroll-panic-dir-{}", std::process::id()));
        let custom_str = custom.to_str().expect("utf-8 temp dir");
        let logs = panic_log_dir(Some(custom_str));
        assert_eq!(logs, custom.join("logs"));
        assert_ne!(logs, default_logs);
    }
}
