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

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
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
    let manifest_text = manifest_with_version(&manifest_text, &manifest_version(&version));
    if let Err(err) = fs::write(out_dir.join("app.manifest"), manifest_text) {
        resources_failure(&format!("could not write app.manifest: {err}"));
        return;
    }

    let rc = resource_script(&version);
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
    if env::var("SMOOTHSCROLL_ALLOW_MISSING_RESOURCES").as_deref() == Ok("1") {
        return false;
    }
    if env::var("SMOOTHSCROLL_REQUIRE_RESOURCES").as_deref() == Ok("1") {
        return true;
    }
    env::var("PROFILE").as_deref() == Ok("release")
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

/// Numeric VERSIONINFO quad from a semver string. Pre-release/build metadata is
/// stripped first, so "2.1.2-rc.1" becomes [2, 1, 2, 0] (not [2, 1, 0, 1] or
/// [2, 1, 2, 1] from the "rc.1" suffix).
fn version_quad(version: &str) -> [u32; 4] {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut quad = [0u32; 4];
    for (i, part) in core.split('.').take(4).enumerate() {
        quad[i] = part.parse::<u32>().unwrap_or(0);
    }
    quad
}

fn manifest_version(version: &str) -> String {
    let q = version_quad(version);
    format!("{}.{}.{}.{}", q[0], q[1], q[2], q[3])
}

/// Replace the `version` attribute of the manifest's `<assemblyIdentity>`.
fn manifest_with_version(text: &str, version: &str) -> String {
    if let Some(identity) = text.find("<assemblyIdentity") {
        if let Some(rel) = text[identity..].find("version=\"") {
            let start = identity + rel + "version=\"".len();
            if let Some(end_rel) = text[start..].find('"') {
                let end = start + end_rel;
                return format!("{}{}{}", &text[..start], version, &text[end..]);
            }
        }
    }
    text.to_owned()
}

fn resource_script(version: &str) -> String {
    // VERSIONINFO metadata:
    // * FileDescription stays "SmoothScroll native" (and is asserted by
    //   scripts/build-windows.sh along with the LegalCopyright marker below).
    // * LegalCopyright intentionally points at the license/notices instead of
    //   asserting a copyright owner: the root LICENSE attribution (upstream
    //   Quang Truong vs the native rewrite) is an owner/legal decision (OPS-24).
    // * CompanyName stays the product name "SmoothScroll" for the same reason.
    // If these strings change, update the PE marker check in
    // scripts/build-windows.sh.
    let q = version_quad(version);
    let comma = format!("{},{},{},{}", q[0], q[1], q[2], q[3]);
    let ver = if version.is_empty() {
        "0.0.0".to_owned()
    } else {
        version.to_owned()
    };
    format!(
        r#"// Generated by crates/smoothscroll-app/build.rs — do not edit.
1 ICON "app.ico"
1 24 "app.manifest"

1 VERSIONINFO
FILEVERSION {comma}
PRODUCTVERSION {comma}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "SmoothScroll"
      VALUE "FileDescription", "SmoothScroll native"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "smoothscroll-native"
      VALUE "LegalCopyright", "FSL-1.1-Apache-2.0; see LICENSE and THIRD-PARTY-NOTICES.md"
      VALUE "OriginalFilename", "smoothscroll-native.exe"
      VALUE "ProductName", "SmoothScroll"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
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
        version_sort_key(&b.0)
            .cmp(&version_sort_key(&a.0))
            .then_with(|| b.0.cmp(&a.0))
    });
    found.into_iter().next().map(|(_, p)| p)
}

/// Numeric sort key for SDK directory names such as "10.0.22621.0".
fn version_sort_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_quad_handles_plain_and_prerelease_versions() {
        assert_eq!(version_quad("2.1.2"), [2, 1, 2, 0]);
        assert_eq!(version_quad("2.1.2-rc.1"), [2, 1, 2, 0]);
        assert_eq!(version_quad("2.1.2+build.7"), [2, 1, 2, 0]);
        assert_eq!(version_quad("10.20.30.40"), [10, 20, 30, 40]);
        assert_eq!(version_quad(""), [0, 0, 0, 0]);
    }

    #[test]
    fn manifest_version_rewrites_identity_version_only() {
        let src = "<assemblyIdentity version=\"2.0.0.0\" name=\"SmoothScroll.Native\"/>";
        let out = manifest_with_version(src, "2.1.2.0");
        assert!(out.contains("version=\"2.1.2.0\""));
        assert!(out.contains("name=\"SmoothScroll.Native\""));
        assert!(!out.contains("2.0.0.0"));
        assert_eq!(manifest_version("2.1.2"), "2.1.2.0");
        // No version attribute: untouched.
        assert_eq!(
            manifest_with_version("<assemblyIdentity/>", "1.2.3.0"),
            "<assemblyIdentity/>"
        );
    }

    #[test]
    fn sdk_version_sort_is_numeric_not_lexicographic() {
        let mut versions = vec!["10.0.9999.0", "10.0.10000.0", "10.0.26100.0"];
        versions.sort_by(|a, b| version_sort_key(b).cmp(&version_sort_key(a)));
        assert_eq!(
            versions,
            vec!["10.0.26100.0", "10.0.10000.0", "10.0.9999.0"]
        );
    }
}
