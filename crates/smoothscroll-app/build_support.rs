//! Pure helpers for `build.rs`, shared with `tests/build_support.rs`.
//!
//! `build.rs` includes this file as a module (`#[path = "build_support.rs"]
//! mod build_support;`) and the integration test includes the same file, so the
//! version/manifest/resource-script logic is exercised by `cargo test` (build
//! script unit tests under `#[cfg(test)]` in `build.rs` never run under cargo).
//! Keep this file free of `std::env`/filesystem/process side effects; the
//! build-script `main` reads the environment and performs I/O.

/// Minimum supported Windows PE `FILEVERSION`/`PRODUCTVERSION` components are
/// the first four numeric semver components; pre-release/build metadata is
/// stripped before parsing, so `2.1.2-rc.1+meta` becomes `[2, 1, 2, 0]`.
///
/// Malformed or missing components map to `0` (the historical best-effort
/// behaviour: e.g. `""` -> `[0, 0, 0, 0]`, `"2.x.3"` -> `[2, 0, 3, 0]`).
pub fn version_quad(version: &str) -> [u32; 4] {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut quad = [0u32; 4];
    for (i, part) in core.split('.').take(4).enumerate() {
        quad[i] = part.parse::<u32>().unwrap_or(0);
    }
    quad
}

/// Manifest `assemblyIdentity` version (`major.minor.patch.build`) derived from
/// the semantic package version. Pre-release/build suffixes are stripped by
/// [`version_quad`].
pub fn manifest_version(version: &str) -> String {
    let q = version_quad(version);
    format!("{}.{}.{}.{}", q[0], q[1], q[2], q[3])
}

/// Locate the `version="..."` / `version='...'` attribute **inside the first
/// `<assemblyIdentity ...>` start tag**, returning the byte span of its value.
///
/// The search is deliberately bounded to that start tag (the old implementation
/// searched the whole remainder of the file after `<assemblyIdentity`, so an
/// identity without a `version` attribute would rewrite a later element's
/// `version=` instead). Attribute names are matched as a whole (`data-version=`
/// is not the `version` attribute); a quoted value must be closed before the
/// tag ends.
fn identity_version_span(text: &str) -> Result<(usize, usize), String> {
    const OPEN: &str = "<assemblyIdentity";
    let tag_start = text
        .find(OPEN)
        .ok_or_else(|| format!("manifest has no {OPEN} ...> element"))?;
    let after_open = tag_start + OPEN.len();
    match text[after_open..].chars().next() {
        Some(c) if c.is_ascii_whitespace() || c == '>' || c == '/' => {}
        _ => return Err("malformed <assemblyIdentity> element".to_owned()),
    }
    let tag_end_rel = text[after_open..]
        .find('>')
        .ok_or_else(|| format!("unterminated {OPEN} ...> tag"))?;
    let tag_end = after_open + tag_end_rel;
    let tag = &text[tag_start..tag_end];

    let mut search = 0usize;
    while let Some(rel) = tag[search..].find("version=") {
        let at = search + rel;
        // An XML attribute name follows whitespace inside the start tag. This
        // rejects `data-version="..."` / `xversion="..."` lookalikes.
        let is_attribute = at > 0 && tag.as_bytes()[at - 1].is_ascii_whitespace();
        if !is_attribute {
            search = at + "version=".len();
            continue;
        }
        let value_start_rel = at + "version=".len();
        let quote = match tag.as_bytes().get(value_start_rel).copied() {
            Some(b'"') => '"',
            Some(b'\'') => '\'',
            _ => return Err("assemblyIdentity version attribute is not quoted".to_owned()),
        };
        let value_rel = value_start_rel + 1;
        let Some(end_rel) = tag[value_rel..].find(quote) else {
            return Err(
                "assemblyIdentity version attribute is missing its closing quote".to_owned(),
            );
        };
        return Ok((tag_start + value_rel, tag_start + value_rel + end_rel));
    }
    Err("manifest <assemblyIdentity> has no version=\"...\" attribute".to_owned())
}

/// Read the current `version` attribute of `<assemblyIdentity>`.
pub fn manifest_identity_version(text: &str) -> Result<&str, String> {
    let (start, end) = identity_version_span(text)?;
    Ok(&text[start..end])
}

/// Replace only the `version` attribute value of the manifest's
/// `<assemblyIdentity ...>` start tag, leaving every other byte (including any
/// `version=` in other elements/comments) untouched.
///
/// Returns an error when the manifest has no `<assemblyIdentity>` element, the
/// start tag is unterminated, or the identity has no (properly quoted) `version`
/// attribute — so a broken asset cannot silently keep a stale version.
pub fn manifest_with_version(text: &str, version: &str) -> Result<String, String> {
    // `manifest_identity_version` returns a subslice of `text`; recover its byte
    // span so the single replacement is bounded exactly to that value.
    let current = manifest_identity_version(text)?;
    let start = current.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + current.len();
    debug_assert_eq!(text.get(start..end), Some(current));
    let mut out = String::with_capacity(text.len() - current.len() + version.len());
    out.push_str(&text[..start]);
    out.push_str(version);
    out.push_str(&text[end..]);
    Ok(out)
}

/// Generate the Windows resource script (icon, manifest, VERSIONINFO).
///
/// `FILEVERSION`/`PRODUCTVERSION` use the numeric [`version_quad`];
/// `FileVersion`/`ProductVersion` keep the full package version string (e.g.
/// `2.1.2-rc.1`), or `"0.0.0"` when the version is empty. The
/// `FileDescription`/`LegalCopyright` strings are asserted by
/// `scripts/build-windows.sh`'s PE marker check.
pub fn resource_script(version: &str) -> String {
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

/// Numeric sort key for SDK directory names such as `"10.0.22621.0"`.
/// Non-numeric components map to `0`; sorting keys (newest first) makes
/// `10.0.10000.0` sort above `10.0.9999.0` (lexicographic order would not).
pub fn version_sort_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0))
        .collect()
}

/// Whether missing PE resources must be a hard build error.
///
/// Precedence matches the historical `require_resources` env logic:
/// `SMOOTHSCROLL_ALLOW_MISSING_RESOURCES=1` always wins (best-effort debug
/// experiments, even in release / with explicit require), then
/// `SMOOTHSCROLL_REQUIRE_RESOURCES=1` forces strict, otherwise release builds
/// are strict and debug builds only warn. Values other than `"1"` are ignored.
pub fn resources_required(
    allow_missing: Option<&str>,
    require_explicit: Option<&str>,
    profile: Option<&str>,
) -> bool {
    if allow_missing == Some("1") {
        return false;
    }
    if require_explicit == Some("1") {
        return true;
    }
    profile == Some("release")
}
