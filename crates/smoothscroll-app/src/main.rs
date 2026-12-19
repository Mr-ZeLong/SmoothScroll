//! SmoothScroll — native Rust rewrite for Windows.
//!
//! No WebView2, no Tauri: the tray runtime is a small Win32/hook/engine process
//! and the settings/tray-panel UI is an eframe/egui window loaded on demand.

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
    let args = parse_args();

    if args.version {
        // Pure version query: print to stdout and exit without touching the
        // config dir (no directory, log, cookie or version.txt side effects).
        // stdout is visible when launched from a console / with redirection.
        println!("SmoothScroll {VERSION} (native Rust, no WebView2)");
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

fn install_panic_hook(config_dir_override: Option<&str>) {
    let log_dir = config::AppPaths::resolve(config_dir_override).logs_dir;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("panic: {info}\n");
        if !log_dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(&log_dir);
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_dir.join("panic.log"))
                .and_then(|mut f| std::io::Write::write_all(&mut f, msg.as_bytes()));
        }
        default_hook(info);
    }));
}

fn parse_ints<const N: usize>(value: &str) -> [i32; N] {
    let mut out = [0i32; N];
    for (i, part) in value.split(',').take(N).enumerate() {
        out[i] = part.trim().parse().unwrap_or(0);
    }
    out
}

fn parse_args() -> Args {
    let mut args = Args::default();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < raw.len() {
        let arg = raw[i].as_str();
        match arg {
            "--ui-only" => args.ui_only = true,
            "--show-settings" => args.show_settings = true,
            "--tray-panel" => args.tray_panel = true,
            "--allow-injected" => args.allow_injected = true,
            "--no-single-instance" => args.no_single_instance = true,
            "--topmost" => args.topmost = true,
            "--no-auto-close" => args.no_auto_close = true,
            "--ui-child" => args.ui_child = true,
            "--parent-pid" => {
                if let Some(v) = raw.get(i + 1) {
                    args.parent_pid = v.parse().ok();
                    i += 1;
                }
            }
            "--cursor" => {
                if let Some(v) = raw.get(i + 1) {
                    let a = parse_ints::<2>(v);
                    args.cursor = (a[0], a[1]);
                    i += 1;
                }
            }
            "--work" => {
                if let Some(v) = raw.get(i + 1) {
                    let a = parse_ints::<4>(v);
                    args.work = (a[0], a[1], a[2], a[3]);
                    i += 1;
                }
            }
            "--dpi" => {
                if let Some(v) = raw.get(i + 1) {
                    args.dpi = v.parse().unwrap_or(96);
                    i += 1;
                }
            }
            "--version" | "-V" => args.version = true,
            "--config-dir" => {
                if let Some(value) = raw.get(i + 1) {
                    args.config_dir = Some(value.clone());
                    i += 1;
                }
            }
            "--tab" => {
                if let Some(value) = raw.get(i + 1) {
                    args.tab = Some(value.clone());
                    i += 1;
                }
            }
            "--scroll" => {
                if let Some(value) = raw.get(i + 1) {
                    args.scroll = value.parse().unwrap_or(0.0);
                    i += 1;
                }
            }
            other => {
                if let Some(value) = other.strip_prefix("--config-dir=") {
                    args.config_dir = Some(value.to_owned());
                } else if let Some(value) = other.strip_prefix("--tab=") {
                    args.tab = Some(value.to_owned());
                } else if other == "--minimized" {
                    // Explicitly request starting in the tray (overrides a
                    // config with start_minimized=false).
                    args.minimized = true;
                }
            }
        }
        i += 1;
    }
    args
}
