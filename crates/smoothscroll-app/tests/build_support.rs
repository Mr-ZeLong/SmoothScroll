//! Tests for the pure helpers shared with `build.rs` (`../build_support.rs`).
//!
//! Build-script `#[cfg(test)]` tests are never compiled/run by cargo, so the
//! helpers live in a module included by both `build.rs` and this integration
//! test. Run with:
//!   cargo test -p smoothscroll-app --locked --offline --test build_support

#[path = "../build_support.rs"]
mod build_support;

// Test names are `build_support_tests::*` so
// `cargo test -p smoothscroll-app -- --list | grep build_support` lists them.
mod build_support_tests {
    use super::build_support::*;

    /// The real tracked manifest asset (kept readable with a current version
    /// placeholder; build.rs rewrites the identity version from
    /// CARGO_PKG_VERSION at build time).
    const REAL_MANIFEST: &str = include_str!("../../../assets/windows/app.manifest");

    #[test]
    fn version_quad_plain_and_short_versions() {
        assert_eq!(version_quad("2.1.2"), [2, 1, 2, 0]);
        assert_eq!(version_quad("10.20.30.40"), [10, 20, 30, 40]);
        assert_eq!(version_quad("2.1"), [2, 1, 0, 0]);
        assert_eq!(version_quad("1"), [1, 0, 0, 0]);
        assert_eq!(version_quad(""), [0, 0, 0, 0]);
        // Only the first four components are used.
        assert_eq!(version_quad("2.1.2.3.4"), [2, 1, 2, 3]);
    }

    #[test]
    fn version_quad_strips_prerelease_and_build_metadata() {
        assert_eq!(version_quad("2.1.2-rc.1"), [2, 1, 2, 0]);
        assert_eq!(version_quad("2.1.2+build.7"), [2, 1, 2, 0]);
        assert_eq!(version_quad("2.1.2-rc.1+build.7"), [2, 1, 2, 0]);
        assert_eq!(version_quad("2.1.3-alpha.beta+sha.abc123"), [2, 1, 3, 0]);
    }

    #[test]
    fn version_quad_malformed_components_map_to_zero() {
        assert_eq!(version_quad("2.x.3"), [2, 0, 3, 0]);
        assert_eq!(version_quad("x.1.2"), [0, 1, 2, 0]);
        assert_eq!(version_quad("2..3"), [2, 0, 3, 0]);
        assert_eq!(version_quad("2.1.2."), [2, 1, 2, 0]);
        assert_eq!(version_quad("-rc"), [0, 0, 0, 0]);
        // u32 overflow is not accepted (parse fails -> 0).
        assert_eq!(version_quad("4294967296.1.2"), [0, 1, 2, 0]);
    }

    #[test]
    fn manifest_version_renders_four_numeric_components() {
        assert_eq!(manifest_version("2.1.2"), "2.1.2.0");
        assert_eq!(manifest_version("2.1.2-rc.1"), "2.1.2.0");
        assert_eq!(manifest_version("2.1.2+build.7"), "2.1.2.0");
        assert_eq!(manifest_version("10.20.30.40"), "10.20.30.40");
        assert_eq!(manifest_version("2.1"), "2.1.0.0");
        assert_eq!(manifest_version(""), "0.0.0.0");
    }

    #[test]
    fn manifest_with_version_replaces_only_identity_version() {
        let src = "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">\n\
  <assemblyIdentity\n\
    version=\"2.0.0.0\"\n\
    processorArchitecture=\"*\"\n\
    name=\"SmoothScroll.Native\"\n\
    type=\"win32\"/>\n\
  <dependentAssembly version=\"9.9.9.9\"/>\n\
  <!-- version=\"8.8.8.8\" -->\n\
</assembly>\n";
        assert_eq!(manifest_identity_version(src).unwrap(), "2.0.0.0");
        let out = manifest_with_version(src, "3.4.5.6").unwrap();
        assert_eq!(
            out,
            src.replace("version=\"2.0.0.0\"", "version=\"3.4.5.6\"")
        );
        assert_eq!(manifest_identity_version(&out).unwrap(), "3.4.5.6");
        // Everything outside the identity's version attribute is byte-identical.
        assert!(out.contains("manifestVersion=\"1.0\""));
        assert!(out.contains("<dependentAssembly version=\"9.9.9.9\"/>"));
        assert!(out.contains("<!-- version=\"8.8.8.8\" -->"));
        assert!(out.contains("processorArchitecture=\"*\""));
        assert!(out.contains("name=\"SmoothScroll.Native\""));
        assert!(!out.contains("2.0.0.0"));
    }

    #[test]
    fn manifest_with_version_ignores_version_lookalike_attributes() {
        // `data-version` must not be mistaken for the `version` attribute.
        let src = "<assemblyIdentity data-version=\"7.7.7.7\" version=\"2.0.0.0\" name=\"X\"/>";
        assert_eq!(manifest_identity_version(src).unwrap(), "2.0.0.0");
        let out = manifest_with_version(src, "5.6.7.8").unwrap();
        assert_eq!(
            out,
            "<assemblyIdentity data-version=\"7.7.7.7\" version=\"5.6.7.8\" name=\"X\"/>"
        );
        assert!(out.contains("data-version=\"7.7.7.7\""));
    }

    #[test]
    fn manifest_with_version_accepts_single_quoted_version() {
        let src = "<assemblyIdentity name='X' version='1.2.3.4' type='win32'/>";
        assert_eq!(manifest_identity_version(src).unwrap(), "1.2.3.4");
        let out = manifest_with_version(src, "5.6.7.8").unwrap();
        assert_eq!(
            out,
            "<assemblyIdentity name='X' version='5.6.7.8' type='win32'/>"
        );
    }

    #[test]
    fn manifest_with_version_errors_without_identity() {
        // No identity at all: a later element's `version=` must never be chosen.
        let src = "<assembly><dependentAssembly version=\"9.9.9.9\"/></assembly>";
        let err = manifest_with_version(src, "1.0.0.0").unwrap_err();
        assert!(err.contains("assemblyIdentity"), "unexpected error: {err}");
        assert!(manifest_identity_version(src).is_err());
        // A malformed element name must not be treated as the identity either.
        let malformed = "<assemblyIdentityX version=\"9.9.9.9\"/>";
        let err = manifest_with_version(malformed, "1.0.0.0").unwrap_err();
        assert!(
            err.contains("malformed") || err.contains("assemblyIdentity"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn manifest_with_version_errors_when_identity_has_no_version() {
        // F7 gap: identity omits `version`, a later element has `version=`.
        // The old helper searched the whole remainder and rewrote the later tag.
        let src = "<assembly>\n\
  <assemblyIdentity name=\"SmoothScroll.Native\"/>\n\
  <dependentAssembly version=\"9.9.9.9\"/>\n\
</assembly>";
        let err = manifest_with_version(src, "1.0.0.0").unwrap_err();
        assert!(err.contains("no version"), "unexpected error: {err}");
        assert!(manifest_identity_version(src)
            .unwrap_err()
            .contains("no version"));
        // A lookalike attribute inside the identity is not a version attribute.
        let lookalike = "<assemblyIdentity name=\"X\" data-version=\"1.0.0.0\"/>";
        let err = manifest_with_version(lookalike, "2.0.0.0").unwrap_err();
        assert!(err.contains("no version"), "unexpected error: {err}");
    }

    #[test]
    fn manifest_with_version_errors_on_unterminated_tag_or_attribute() {
        // No closing '>' after the identity start tag.
        let unclosed_tag = "<assemblyIdentity version=\"1.0.0.0\" name=\"X\"";
        let err = manifest_with_version(unclosed_tag, "2.0.0.0").unwrap_err();
        assert!(err.contains("unterminated"), "unexpected error: {err}");

        let unquoted = "<assemblyIdentity version=1.0.0.0 name=X/>";
        let err = manifest_with_version(unquoted, "2.0.0.0").unwrap_err();
        assert!(err.contains("not quoted"), "unexpected error: {err}");

        // No other quote inside the tag, so the value's closing quote is missing.
        let unclosed_quote = "<assemblyIdentity version=\"1.0.0.0 name=X/>";
        let err = manifest_with_version(unclosed_quote, "2.0.0.0").unwrap_err();
        assert!(err.contains("closing quote"), "unexpected error: {err}");
    }

    #[test]
    fn real_app_manifest_version_matches_package_version() {
        let current = manifest_identity_version(REAL_MANIFEST)
            .expect("tracked assets/windows/app.manifest must have an <assemblyIdentity version>");
        let expected = manifest_version(env!("CARGO_PKG_VERSION"));
        assert_eq!(
            current, expected,
            "assets/windows/app.manifest identity version {current} must stay in sync with \
             Cargo.toml/CARGO_PKG_VERSION {expected}; update the tracked manifest"
        );
    }

    #[test]
    fn real_app_manifest_rewrites_only_identity_version() {
        let current = manifest_identity_version(REAL_MANIFEST)
            .expect("tracked assets/windows/app.manifest must have an <assemblyIdentity version>");
        let parts: Vec<&str> = current.split('.').collect();
        assert_eq!(
            parts.len(),
            4,
            "identity version must be numeric quad: {current}"
        );
        assert!(
            parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
            "identity version must be numeric quad: {current}"
        );

        // Rewrite with the current package version (generic: follows any bump)
        // and with a synthetic version; only the identity version may change.
        let pkg = manifest_version(env!("CARGO_PKG_VERSION"));
        let out = manifest_with_version(REAL_MANIFEST, &pkg).expect("rewrite real manifest");
        assert_eq!(manifest_identity_version(&out).unwrap(), pkg);
        assert_eq!(out.replacen(&pkg, current, 1), REAL_MANIFEST);
        assert!(out.contains("manifestVersion=\"1.0\""));
        assert!(out.contains("PerMonitorV2"));
        assert!(out.contains("longPathAware"));
        assert!(out.contains("asInvoker"));

        let synthetic = manifest_with_version(REAL_MANIFEST, "9.8.7.6").unwrap();
        assert_eq!(manifest_identity_version(&synthetic).unwrap(), "9.8.7.6");
        assert_eq!(synthetic.replacen("9.8.7.6", current, 1), REAL_MANIFEST);
    }

    #[test]
    fn resource_script_uses_numeric_quad_and_full_version() {
        let rc = resource_script("2.1.2-rc.1+build.7");
        assert!(rc.contains("FILEVERSION 2,1,2,0"), "{rc}");
        assert!(rc.contains("PRODUCTVERSION 2,1,2,0"), "{rc}");
        assert!(rc.contains("VALUE \"FileVersion\", \"2.1.2-rc.1+build.7\""));
        assert!(rc.contains("VALUE \"ProductVersion\", \"2.1.2-rc.1+build.7\""));
        assert!(rc.contains("1 ICON \"app.ico\""));
        assert!(rc.contains("1 24 \"app.manifest\""));
        // Markers asserted by scripts/build-windows.sh's PE resource check.
        assert!(rc.contains("VALUE \"FileDescription\", \"SmoothScroll native\""));
        assert!(rc.contains(
            "VALUE \"LegalCopyright\", \"FSL-1.1-Apache-2.0; see LICENSE and THIRD-PARTY-NOTICES.md\""
        ));

        let rc4 = resource_script("10.20.30.40");
        assert!(rc4.contains("FILEVERSION 10,20,30,40"));
        assert!(rc4.contains("PRODUCTVERSION 10,20,30,40"));
        assert!(rc4.contains("VALUE \"FileVersion\", \"10.20.30.40\""));
    }

    #[test]
    fn resource_script_handles_empty_version_as_zero() {
        let rc = resource_script("");
        assert!(rc.contains("FILEVERSION 0,0,0,0"), "{rc}");
        assert!(rc.contains("PRODUCTVERSION 0,0,0,0"), "{rc}");
        assert!(rc.contains("VALUE \"FileVersion\", \"0.0.0\""));
        assert!(rc.contains("VALUE \"ProductVersion\", \"0.0.0\""));
    }

    #[test]
    fn sdk_version_sort_is_numeric_not_lexicographic() {
        let mut versions = vec!["10.0.9999.0", "10.0.10000.0", "10.0.26100.0", "garbage"];
        versions.sort_by_key(|v| std::cmp::Reverse(version_sort_key(v)));
        assert_eq!(
            versions,
            vec!["10.0.26100.0", "10.0.10000.0", "10.0.9999.0", "garbage"]
        );
        assert_eq!(version_sort_key("10.0.22621.0"), vec![10, 0, 22621, 0]);
        assert_eq!(version_sort_key("1.x.3"), vec![1, 0, 3]);
        assert_eq!(version_sort_key(""), vec![0]);
    }

    #[test]
    fn resources_required_precedence_matches_build_script_contract() {
        // Release is strict by default; debug only warns.
        assert!(resources_required(None, None, Some("release")));
        assert!(!resources_required(None, None, Some("debug")));
        assert!(!resources_required(None, None, None));
        // Explicit require forces strict even in debug.
        assert!(resources_required(None, Some("1"), Some("debug")));
        assert!(resources_required(None, Some("1"), None));
        // Explicit allow always wins (even in release / with require).
        assert!(!resources_required(Some("1"), None, Some("release")));
        assert!(!resources_required(Some("1"), Some("1"), Some("release")));
        // Only the literal "1" enables a flag.
        assert!(!resources_required(Some("0"), Some("0"), Some("debug")));
        assert!(resources_required(Some("0"), None, Some("release")));
        assert!(resources_required(Some(""), Some(""), Some("release")));
        // Non-"1" flag values are ignored (fall through to require/profile).
        assert!(!resources_required(
            Some("true"),
            Some("yes"),
            Some("debug")
        ));
        assert!(resources_required(
            Some("true"),
            Some("yes"),
            Some("release")
        ));
    }
}
