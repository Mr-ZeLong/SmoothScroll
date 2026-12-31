//! Embed Windows PE resources for the SmoothScroll executable: the app icon,
//! an application manifest (PerMonitorV2 DPI, long paths, supportedOS,
//! asInvoker) and VERSIONINFO.
//!
//! The resource script is compiled with the toolchain matching the target:
//! `windres` for the GNU cross build, `rc.exe` from the Windows SDK for MSVC.
//! Release builds (and `SMOOTHSCROLL_REQUIRE_RESOURCES=1`) fail when the
//! resources cannot be embedded, so a published exe can never silently lack its
//! manifest (PerMonitorV2 / long paths / asInvoker), icon or VERSIONINFO.
//! Debug builds only warn; `SMOOTHSCROLL_ALLOW_MISSING_RESOURCES=1` overrides
//! even in release for local experiments.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// Pure helpers live in a separate module so they can be tested under
// `cargo test` via `tests/build_support.rs` (build-script `#[cfg(test)]` tests
// are never compiled by cargo).
#[path = "build_support.rs"]
mod build_support;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_support.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Reproducible PE: drop the link-time timestamp on GNU and use /Brepro on
    // MSVC so two builds of the same tree produce identical bytes (matching
    // SHA-256 checksums in scripts/READMEs).
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/Brepro");
    } else {
        println!("cargo:rustc-link-arg-bins=-Wl,--no-insert-timestamp");
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets = manifest_dir.join("../../assets");
    let ico = assets.join("icons/app.ico");
    let manifest = assets.join("windows/app.manifest");
    for p in [&ico, &manifest] {
        println!("cargo:rerun-if-changed={}", p.display());
    }
    // Track every environment input that can change the resource build: fixing
    // a broken WINDRES/RC/CC or linker without touching build.rs/assets must
    // re-run this script instead of reusing the previously skipped/failed state.
    let target = env::var("TARGET").unwrap_or_default();
    let mut env_keys = vec![
        "WINDRES".to_owned(),
        "RC".to_owned(),
        "CC".to_owned(),
        "TARGET".to_owned(),
        "SMOOTHSCROLL_REQUIRE_RESOURCES".to_owned(),
        "SMOOTHSCROLL_ALLOW_MISSING_RESOURCES".to_owned(),
    ];
    if !target.is_empty() {
        let target_env = target.replace('-', "_");
        env_keys.push(format!("CC_{target_env}"));
        env_keys.push(format!("CARGO_TARGET_{}_LINKER", target_env.to_uppercase()));
    }
    for key in &env_keys {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    if let Err(err) = fs::copy(&ico, out_dir.join("app.ico")) {
        resources_failure(&format!("could not copy app.ico: {err}"));
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let manifest_text = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(err) => {
            resources_failure(&format!("could not read app.manifest: {err}"));
            return;
        }
    };
    // Keep the manifest identity version in lockstep with CARGO_PKG_VERSION
    // instead of a hand-edited constant that goes stale every release.
    let manifest_text = match build_support::manifest_with_version(
        &manifest_text,
        &build_support::manifest_version(&version),
    ) {
        Ok(text) => text,
        Err(err) => {
            resources_failure(&format!(
                "could not rewrite app.manifest identity version: {err}"
            ));
            return;
        }
    };
    if let Err(err) = fs::write(out_dir.join("app.manifest"), manifest_text) {
        resources_failure(&format!("could not write app.manifest: {err}"));
        return;
    }

    let rc = build_support::resource_script(&version);
    let rc_path = out_dir.join("app.rc");
    if let Err(err) = fs::write(&rc_path, rc) {
        resources_failure(&format!("could not write app.rc: {err}"));
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let compiled = if target_env == "msvc" {
        compile_msvc(&out_dir, &rc_path)
    } else {
        compile_gnu(&out_dir, &rc_path, &target_arch)
    };
    match compiled {
        Some(obj) => println!("cargo:rustc-link-arg-bins={}", obj.display()),
        None => resources_failure(
            "no Windows resource compiler (windres/rc.exe) available; \
             cannot embed icon/manifest/version resources",
        ),
    }
}

/// Whether missing PE resources are a hard build error. Release builds are
/// strict by default; `SMOOTHSCROLL_ALLOW_MISSING_RESOURCES=1` restores the old
/// best-effort behaviour for local experiments.
fn require_resources() -> bool {
    let allow_missing = env::var("SMOOTHSCROLL_ALLOW_MISSING_RESOURCES").ok();
    let require_explicit = env::var("SMOOTHSCROLL_REQUIRE_RESOURCES").ok();
    let profile = env::var("PROFILE").ok();
    build_support::resources_required(
        allow_missing.as_deref(),
        require_explicit.as_deref(),
        profile.as_deref(),
    )
}

fn resources_failure(message: &str) {
    if require_resources() {
        panic!(
            "{message} (release builds require PE resources; \
             set SMOOTHSCROLL_ALLOW_MISSING_RESOURCES=1 to build without them)"
        );
    }
    println!("cargo:warning={message}; building without icon/manifest/version resources");
}

fn compile_gnu(out_dir: &Path, rc_path: &Path, arch: &str) -> Option<PathBuf> {
    let prefix = match arch {
        "x86_64" => "x86_64-w64-mingw32",
        "x86" => "i686-w64-mingw32",
        "aarch64" => "aarch64-w64-mingw32",
        _ => "",
    };
    let mut windres_candidates = Vec::new();
    if let Ok(explicit) = env::var("WINDRES") {
        windres_candidates.push(explicit);
    }
    if !prefix.is_empty() {
        windres_candidates.push(format!("{prefix}-windres"));
    }
    windres_candidates.push("windres".to_owned());

    let out = out_dir.join("app.res.o");

    // GNU windres shells out to `<target>-gcc` by default, but the bundled
    // cross toolchain only installs `...-gcc-posix` (and a plain `gcc` may be
    // a host compiler that cannot handle the Windows RC input). Wrap the
    // available compiler with `-E -x c` so preprocessing is predictable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut cc_candidates: Vec<String> = Vec::new();
        for key in [
            format!(
                "CC_{}",
                env::var("TARGET").unwrap_or_default().replace('-', "_")
            ),
            format!(
                "CARGO_TARGET_{}_LINKER",
                env::var("TARGET")
                    .unwrap_or_default()
                    .replace('-', "_")
                    .to_uppercase()
            ),
            "CC".to_owned(),
        ] {
            if let Ok(v) = env::var(&key) {
                if !v.is_empty() {
                    cc_candidates.push(v);
                }
            }
        }
        if !prefix.is_empty() {
            cc_candidates.push(format!("{prefix}-gcc-posix"));
            cc_candidates.push(format!("{prefix}-gcc"));
        }
        cc_candidates.push("gcc".to_owned());
        cc_candidates.push("cc".to_owned());

        let wrapper = out_dir.join("rcpp.sh");
        // The wrapper body is a fixed literal: the compiler command is passed
        // via the environment at run time, so a CC value containing quotes,
        // `$`, backticks or backslashes cannot break or inject into the script.
        let script = "#!/bin/sh\nexec \"$SMOOTHSCROLL_RCPP_CC\" -E -x c \"$@\"\n";
        if fs::write(&wrapper, script).is_ok() {
            let _ = fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755));
            for cc in &cc_candidates {
                for bin in &windres_candidates {
                    let _ = fs::remove_file(&out);
                    let status = Command::new(bin)
                        .current_dir(out_dir)
                        .env("SMOOTHSCROLL_RCPP_CC", cc)
                        .arg("-O")
                        .arg("coff")
                        .arg(format!("--preprocessor={}", wrapper.display()))
                        .arg("-o")
                        .arg("app.res.o")
                        .arg(rc_path.file_name().unwrap_or_default())
                        .status();
                    if matches!(status, Ok(s) if s.success()) && out.is_file() {
                        return Some(out);
                    }
                }
            }
        }
    }

    // Fallback (and non-Unix hosts): let windres pick its default preprocessor.
    for bin in &windres_candidates {
        let _ = fs::remove_file(&out);
        let status = Command::new(bin)
            .current_dir(out_dir)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg("app.res.o")
            .arg(rc_path.file_name().unwrap_or_default())
            .status();
        if matches!(status, Ok(s) if s.success()) && out.is_file() {
            return Some(out);
        }
    }
    None
}

fn compile_msvc(out_dir: &Path, rc_path: &Path) -> Option<PathBuf> {
    let rc_bin = find_rc_exe()?;
    let out = out_dir.join("app.res");
    let status = Command::new(&rc_bin)
        .current_dir(out_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg("app.res")
        .arg(rc_path.file_name().unwrap_or_default())
        .status();
    match status {
        Ok(s) if s.success() && out.is_file() => Some(out),
        Ok(s) => {
            println!("cargo:warning={} failed with {s}", rc_bin.display());
            None
        }
        Err(err) => {
            println!("cargo:warning=could not run {}: {err}", rc_bin.display());
            None
        }
    }
}

/// Locate `rc.exe`: explicit `RC`, PATH, the active Windows SDK env vars, or
/// the standard Windows Kits install layout (pick the newest SDK version).
fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(rc) = env::var("RC") {
        let p = PathBuf::from(rc);
        if p.is_file() {
            return Some(p);
        }
    }
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        let p = dir.join("rc.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    for key in ["WindowsSdkVerBinPath", "WindowsSdkDir"] {
        if let Ok(dir) = env::var(key) {
            let p = PathBuf::from(&dir).join("rc.exe");
            if p.is_file() {
                return Some(p);
            }
            let p = PathBuf::from(&dir).join("x64").join("rc.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(dir) = env::var(key) {
            roots.push(
                PathBuf::from(dir)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let version = entry.file_name().to_string_lossy().into_owned();
            for arch_dir in ["x64", "x86"] {
                let p = entry.path().join(arch_dir).join("rc.exe");
                if p.is_file() {
                    found.push((version.clone(), p));
                }
            }
        }
    }
    // Sort by numeric version components (newest first): lexicographic order is
    // wrong when build-number digit counts differ ("10.0.9999.0" vs "10.0.10000.0").
    found.sort_by(|a, b| {
        build_support::version_sort_key(&b.0)
            .cmp(&build_support::version_sort_key(&a.0))
            .then_with(|| b.0.cmp(&a.0))
    });
    found.into_iter().next().map(|(_, p)| p)
}
