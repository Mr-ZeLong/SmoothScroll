//! Lightweight localization backed by the translations recovered from the
//! v1.41 app, plus a small `extra-*.json` supplement for native-only strings.
//!
//! All 14 locales are embedded; unknown keys fall back to English and then to
//! the key itself so a missing translation never breaks a screen.
//!
//! Lookup hot path: each embedded locale (its raw JSON plus its `extra-*`
//! supplement) is flattened once per process into a `HashMap<String, String>`
//! by [`flat_for`]. The merge preserves the original tree-walk fallback order
//! `current → extra_current → english → extra_english → key`:
//!
//! * `current` = raw locale merged with its extra supplement (raw wins), and
//! * `english` = raw English merged with `extra-en.json` (raw wins),
//!
//! so every lookup is at most two hash lookups (`current`, then `english`)
//! instead of up to four `serde_json::Value` tree walks. `I18n::new` and
//! `set_locale` share the process-wide cache, so English is never parsed twice
//! and switching locale is just two `Arc` swaps.

use serde_json::Value;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

const LOCALE_RAW: &[(&str, &str)] = &[
    ("de", include_str!("../../../assets/i18n/de.json")),
    ("en", include_str!("../../../assets/i18n/en.json")),
    ("es", include_str!("../../../assets/i18n/es.json")),
    ("fr", include_str!("../../../assets/i18n/fr.json")),
    ("hi", include_str!("../../../assets/i18n/hi.json")),
    ("id", include_str!("../../../assets/i18n/id.json")),
    ("it", include_str!("../../../assets/i18n/it.json")),
    ("ja", include_str!("../../../assets/i18n/ja.json")),
    ("ko", include_str!("../../../assets/i18n/ko.json")),
    ("pt-BR", include_str!("../../../assets/i18n/pt-BR.json")),
    ("ru", include_str!("../../../assets/i18n/ru.json")),
    ("tr", include_str!("../../../assets/i18n/tr.json")),
    ("vi", include_str!("../../../assets/i18n/vi.json")),
    ("zh", include_str!("../../../assets/i18n/zh.json")),
];

const EXTRA_EN: &str = include_str!("../../../assets/i18n/extra-en.json");
const EXTRA_ZH: &str = include_str!("../../../assets/i18n/extra-zh.json");

/// Locale list in the order shown by the language picker.
pub const LOCALES: &[&str] = &[
    "en", "zh", "vi", "fr", "de", "hi", "id", "it", "ja", "ko", "pt-BR", "es", "tr", "ru",
];

/// Dot-separated key -> localized string for one flattened locale.
type FlatMap = HashMap<String, String>;

/// Process-wide flattened locale caches, indexed like [`LOCALE_RAW`]. Each
/// locale is parsed and flattened at most once (on the first `I18n::new` /
/// `set_locale` that needs it); all `I18n` values share the immutable maps.
static FLAT_LOCALES: [OnceLock<Arc<FlatMap>>; LOCALE_RAW.len()] =
    [const { OnceLock::new() }; LOCALE_RAW.len()];

pub struct I18n {
    locale: String,
    /// Flattened `current` (raw locale + its extra supplement, raw wins).
    current: Arc<FlatMap>,
    /// Flattened `english` (raw English + `extra-en.json`, raw wins).
    english: Arc<FlatMap>,
}

impl I18n {
    pub fn new(locale: &str) -> Self {
        let english = flat_for("en");
        let mut i18n = Self {
            locale: "en".to_owned(),
            current: Arc::clone(&english),
            english,
        };
        i18n.set_locale(locale);
        i18n
    }

    pub fn set_locale(&mut self, locale: &str) {
        let locale = normalize_locale(locale);
        self.current = flat_for(&locale);
        self.locale = locale;
    }

    /// Canonical locale tag currently backing `t`/`tf` (e.g. `"zh"` for a
    /// persisted `"zh-CN"`). This is the source of truth for "what language is
    /// on screen"; callers must compare against it (not a mirrored settings
    /// field) to decide whether a persisted language change still needs to be
    /// applied to the dictionary.
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Look up a dotted key, e.g. `settings.step_size.title`, returning a
    /// borrowed string slice for callers that do not need an owned `String`.
    ///
    /// Falls back `current` → `english` → `key` itself (the two extras are
    /// already merged into their locale's map in the original precedence).
    #[inline]
    pub fn t_ref<'a>(&'a self, key: &'a str) -> &'a str {
        lookup_flat(&self.current, &self.english, key)
    }

    /// Look up a dotted key, e.g. `settings.step_size.title`.
    pub fn t(&self, key: &str) -> String {
        self.t_ref(key).to_owned()
    }

    /// Look up with `{{name}}` placeholder substitution.
    ///
    /// Single-pass scan of the **template**: each `{{name}}` in the translated
    /// string is replaced by the matching argument value (first matching arg
    /// wins), unknown placeholders stay literal, and a value inserted for one
    /// placeholder is never rescanned — so user-controlled strings containing
    /// `{{other}}` (profile/process names, paths, OS error text) cannot be
    /// expanded by a later argument (previously the sequential `str::replace`
    /// loop re-expanded placeholders embedded in earlier values).
    ///
    /// Templates with a placeholder nested inside an unknown `{{...}}` (e.g.
    /// `{{a{{b}}}}`) still resolve the inner placeholder, matching the old
    /// substring-replace behavior for templates; only substituted *values* are
    /// protected from re-expansion.
    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self.t_ref(key);
        if args.is_empty() {
            return template.to_owned();
        }
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            out.push_str(&rest[..open]);
            let after_open = &rest[open + 2..];
            let Some(close) = after_open.find("}}") else {
                // Unterminated placeholder: keep the remainder verbatim.
                out.push_str(&rest[open..]);
                return out;
            };
            let name = &after_open[..close];
            if let Some((_, value)) = args.iter().find(|(arg_name, _)| *arg_name == name) {
                out.push_str(value);
                rest = &after_open[close + 2..];
            } else {
                // Unknown placeholder: emit the leading `{{` and keep scanning
                // after it (lets a nested known placeholder inside the bogus
                // name still match; the literal remainder is copied verbatim).
                out.push_str("{{");
                rest = after_open;
            }
        }
        out.push_str(rest);
        out
    }

    pub fn language_name(&self, locale: &str) -> String {
        let key = format!("language.{locale}");
        self.t_ref(&key).to_owned()
    }
}

pub(crate) fn normalize_locale(locale: &str) -> String {
    let lower = locale.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return "en".to_owned();
    }
    if lower.starts_with("zh") {
        return "zh".to_owned();
    }
    if lower.starts_with("pt") {
        return "pt-BR".to_owned();
    }
    let base = lower.split(['-', '_']).next().unwrap_or("en");
    if LOCALES.contains(&base) {
        base.to_owned()
    } else {
        "en".to_owned()
    }
}

/// Decide whether a persisted language tag requires the live dictionary to
/// change, given the locale currently applied to it.
///
/// Compares canonical forms, so a tag whose normalized form already matches the
/// applied locale (e.g. persisted `"zh-CN"` with `"zh"` applied, or `"EN"` with
/// `"en"` applied) is a no-op. The common canonical case (`language ==
/// applied`) returns without allocating.
pub fn locale_change(applied_locale: &str, language: &str) -> Option<String> {
    if language == applied_locale {
        return None;
    }
    let next = normalize_locale(language);
    (next != applied_locale).then_some(next)
}

/// Flattened `raw + extra` lookup table for a normalized locale.
fn flat_for(locale: &str) -> Arc<FlatMap> {
    if let Some(index) = LOCALE_RAW.iter().position(|(loc, _)| *loc == locale) {
        let cache = &FLAT_LOCALES[index];
        return Arc::clone(cache.get_or_init(|| {
            let (_, raw) = LOCALE_RAW[index];
            // `zh` is the only locale with a localized extra supplement; every
            // other locale shares `extra-en.json` (as the old `parse_extra` did).
            // The 12 translated locales also carry these 138 keys in their raw
            // JSON (raw wins), so the shared English supplement now only fills
            // gaps for `en` and acts as a safety net for the others.
            let extra = if locale == "zh" { EXTRA_ZH } else { EXTRA_EN };
            Arc::new(flatten_merged(raw, extra))
        }));
    }
    // Unknown locales are already normalized to "en" by `normalize_locale`;
    // keep the same fallback here for any internal caller.
    flat_for("en")
}

/// Flatten one raw locale JSON and its extra supplement into a single map.
///
/// Raw entries are inserted first and extras only fill gaps, mirroring the old
/// lookup chain where `current` was consulted before `extra_current` (and
/// `english` before `extra_english`).
fn flatten_merged(raw: &str, extra: &str) -> FlatMap {
    let mut map = FlatMap::new();
    if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(raw) {
        flatten_value(&value, "", &mut map, true);
    }
    if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(extra) {
        flatten_value(&value, "", &mut map, false);
    }
    map
}

fn flatten_value(value: &Value, prefix: &str, out: &mut FlatMap, overwrite: bool) {
    match value {
        Value::Object(obj) => {
            for (key, child) in obj {
                // The old dotted lookup split keys on '.', so a literal JSON
                // key containing a dot was unreachable; keep it out of the
                // flat map so lookups behave identically.
                if key.contains('.') {
                    continue;
                }
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_value(child, &path, out, overwrite);
            }
        }
        Value::String(s) => insert_flat(out, prefix, s.clone(), overwrite),
        Value::Number(n) => insert_flat(out, prefix, n.to_string(), overwrite),
        _ => {}
    }
}

fn insert_flat(out: &mut FlatMap, key: &str, value: String, overwrite: bool) {
    if overwrite {
        out.insert(key.to_owned(), value);
    } else {
        out.entry(key.to_owned()).or_insert(value);
    }
}

/// Resolve a key against the flattened `current` and `english` maps.
#[inline]
fn lookup_flat<'a>(current: &'a FlatMap, english: &'a FlatMap, key: &'a str) -> &'a str {
    current
        .get(key)
        .or_else(|| english.get(key))
        .map(String::as_str)
        .unwrap_or(key)
}

// ---------------------------------------------------------------------------
// Test-only reference implementation: the original `serde_json::Value` tree
// walk kept as an oracle so the flattened maps can be proven equivalent.
// ---------------------------------------------------------------------------

#[cfg(test)]
fn parse_raw(locale: &str) -> Value {
    let raw = LOCALE_RAW
        .iter()
        .find(|(loc, _)| *loc == locale)
        .map(|(_, raw)| *raw)
        .or_else(|| {
            LOCALE_RAW
                .iter()
                .find(|(loc, _)| *loc == "en")
                .map(|(_, raw)| *raw)
        })
        .unwrap_or("{}");
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

#[cfg(test)]
fn parse_extra(locale: &str) -> Value {
    let raw = match locale {
        "zh" => EXTRA_ZH,
        _ => EXTRA_EN,
    };
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

#[cfg(test)]
fn lookup<'a>(value: &'a Value, key: &str) -> Option<String> {
    let mut current = value;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    match current {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Flat key -> string map, useful for tests and for collecting glyphs for the
/// bundled CJK font subset. Raw entries win over the extra supplement, matching
/// [`flat_for`] / [`flatten_merged`]: the 12 translated locales carry the native
/// strings themselves while `en`/`zh` rely on their extra supplements.
#[cfg(test)]
pub fn flatten_locale(locale: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let raw = parse_raw(locale);
    let extra = parse_extra(locale);
    collect(&raw, "", &mut map);
    let mut supplements = BTreeMap::new();
    collect(&extra, "", &mut supplements);
    for (key, value) in supplements {
        map.entry(key).or_insert(value);
    }
    map
}

#[cfg(test)]
fn collect(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(obj) => {
            for (k, v) in obj {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                collect(v, &key, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix.to_owned(), s.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The original tree-walk resolver (`current` → `extra_current` →
    /// `english` → `extra_english` → key), parsed once per locale so the
    /// equivalence test compares the flattened maps against the exact old
    /// behavior over every key of every locale.
    struct LegacyLocale {
        current: Value,
        extra_current: Value,
        english: Value,
        extra_english: Value,
    }

    impl LegacyLocale {
        fn new(locale: &str) -> Self {
            Self {
                current: parse_raw(locale),
                extra_current: parse_extra(locale),
                english: parse_raw("en"),
                extra_english: parse_extra("en"),
            }
        }

        fn t(&self, key: &str) -> String {
            lookup(&self.current, key)
                .or_else(|| lookup(&self.extra_current, key))
                .or_else(|| lookup(&self.english, key))
                .or_else(|| lookup(&self.extra_english, key))
                .unwrap_or_else(|| key.to_owned())
        }
    }

    /// Every reachable string key for a locale (locale + English + extras),
    /// plus non-leaf parent paths to pin object fall-through behavior.
    fn reference_keys(locale: &str) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for loc in [locale, "en"] {
            keys.extend(flatten_locale(loc).into_keys());
        }
        let parents: Vec<String> = keys
            .iter()
            .filter_map(|key| key.rsplit_once('.').map(|(parent, _)| parent.to_owned()))
            .collect();
        keys.extend(parents);
        keys
    }

    #[test]
    fn zh_and_en_lookup() {
        let en = I18n::new("en");
        assert_eq!(en.t("settings.step_size.title"), "Step size");
        assert_eq!(en.t("motion_v3.mode_physics"), "Physics");
        assert_eq!(en.t("native.badge"), "Native Rust · Single exe");
        let zh = I18n::new("zh-CN");
        assert_eq!(zh.locale(), "zh");
        assert_eq!(zh.t("settings.step_size.title"), "步长");
        assert_eq!(zh.t("motion_v3.title"), "引擎 V3");
        assert_eq!(zh.t("native.badge"), "原生 Rust · 单文件");
        assert_eq!(zh.tf("motion_v3.worker_{x}", &[]), "motion_v3.worker_{x}");
        assert_eq!(
            zh.tf("profiles.saved", &[("name", "Fast")]),
            "已保存配置 \"Fast\""
        );
    }

    #[test]
    fn unknown_locale_and_key_fall_back() {
        let i18n = I18n::new("xx-YY");
        assert_eq!(i18n.locale(), "en");
        assert_eq!(i18n.t("does.not.exist"), "does.not.exist");
        assert_eq!(i18n.t_ref("does.not.exist"), "does.not.exist");
    }

    #[test]
    fn flatten_contains_all_extra_keys() {
        let map = flatten_locale("zh");
        assert!(map.contains_key("native.open_settings"));
        assert!(map.contains_key("motion_v3.suspend"));
    }

    /// The flattened hot path must agree with the old tree walk for every
    /// locale, every translatable key, non-leaf object paths, and missing
    /// keys. `t_ref` must return exactly what `t` returns.
    #[test]
    fn flattened_lookup_matches_legacy_tree_walk_for_all_locales() {
        for &locale in LOCALES {
            let legacy = LegacyLocale::new(locale);
            let i18n = I18n::new(locale);
            assert_eq!(i18n.locale(), locale);
            for key in reference_keys(locale) {
                let expected = legacy.t(&key);
                assert_eq!(i18n.t(&key), expected, "locale {locale} key {key}");
                assert_eq!(i18n.t_ref(&key), expected, "locale {locale} key {key}");
                assert_eq!(
                    i18n.t_ref(&key),
                    i18n.t(&key),
                    "t_ref/t mismatch for locale {locale} key {key}"
                );
            }
            for key in [
                "",
                "does.not.exist",
                "settings",
                "settings.step_size",
                "motion_v3",
                "native",
                "native.badge.extra",
            ] {
                assert_eq!(i18n.t(key), legacy.t(key), "locale {locale} key {key}");
            }
        }
    }

    /// Flat maps hold every key `flatten_locale` collects, with the same value
    /// (both merge raw before extra with raw winning, so the 12 locales that
    /// embed the native strings in their raw JSON agree with `flat_for`).
    #[test]
    fn flat_maps_contain_every_flattened_key() {
        let english = flat_for("en");
        for &locale in LOCALES {
            let flat = flat_for(locale);
            for (key, value) in flatten_locale(locale) {
                assert_eq!(
                    flat.get(&key).map(String::as_str),
                    Some(value.as_str()),
                    "locale {locale} key {key}"
                );
            }
            // English keys are reachable either from the locale's own map or
            // through the `english` fallback consulted by `lookup_flat`.
            for key in flatten_locale("en").keys() {
                assert!(
                    flat.contains_key(key) || english.contains_key(key),
                    "locale {locale} is missing English fallback key {key}"
                );
            }
        }
    }

    /// Collect only the raw locale entries, without the extra supplement.
    fn raw_locale_map(locale: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        collect(&parse_raw(locale), "", &mut map);
        map
    }

    /// Sorted `{{name}}` placeholder names in a template (multiset).
    fn placeholder_names(template: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            let after_open = &rest[open + 2..];
            let Some(close) = after_open.find("}}") else {
                break;
            };
            names.push(after_open[..close].to_owned());
            rest = &after_open[close + 2..];
        }
        names.sort();
        names
    }

    /// The 138 native-only strings from `extra-en.json`, flattened.
    fn extra_en_flat() -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        collect(&parse_extra("en"), "", &mut map);
        map
    }

    /// Every locale's flattened map covers the full extra-en key set and has
    /// the same key count as the merged English dictionary (533 base + 138
    /// extra = 671). The 12 non-en/zh locales embed those translations in
    /// their own raw JSON, so the shared English supplement is not what
    /// satisfies their native lookups.
    #[test]
    fn flat_maps_cover_extra_en_keys_for_every_locale() {
        let en_extra = extra_en_flat();
        assert_eq!(en_extra.len(), 138, "extra-en.json key count");
        let expected_keys: BTreeSet<String> = flatten_locale("en").into_keys().collect();
        assert_eq!(expected_keys.len(), 671, "en base + extra key count");
        let english = flat_for("en");
        for (key, value) in &en_extra {
            assert_eq!(
                english.get(key).map(String::as_str),
                Some(value.as_str()),
                "en extra key {key}"
            );
        }
        for &locale in LOCALES {
            let flat = flat_for(locale);
            assert_eq!(
                flat.len(),
                expected_keys.len(),
                "locale {locale}: flattened key count differs from the merged en set"
            );
            for key in &expected_keys {
                assert!(flat.contains_key(key), "locale {locale}: missing key {key}");
            }
            for key in en_extra.keys() {
                let value = flat.get(key).expect("extra key present");
                assert!(!value.is_empty(), "locale {locale}: empty value for {key}");
                assert_ne!(
                    value, key,
                    "locale {locale}: {key} fell back to the raw key"
                );
            }
            if locale == "en" || locale == "zh" {
                // `en` uses `extra-en.json`, `zh` uses `extra-zh.json`.
                continue;
            }
            // The 12 translated locales must carry the keys in their raw JSON.
            let raw = raw_locale_map(locale);
            assert_eq!(
                raw.len(),
                expected_keys.len(),
                "locale {locale}: raw key count (native keys not merged?)"
            );
            let mut translated = 0usize;
            for (key, en_value) in &en_extra {
                let value = raw
                    .get(key)
                    .unwrap_or_else(|| panic!("locale {locale}: raw JSON lacks {key}"));
                assert!(
                    !value.is_empty(),
                    "locale {locale}: empty raw value for {key}"
                );
                if value != en_value {
                    translated += 1;
                }
            }
            assert!(
                translated >= 120,
                "locale {locale}: only {translated}/138 extra keys differ from English"
            );
            for key in ["native.quit", "native.open_settings", "native.saved"] {
                assert_ne!(
                    flat.get(key).map(String::as_str),
                    en_extra.get(key).map(String::as_str),
                    "locale {locale}: {key} still shows the English fallback"
                );
            }
        }
    }

    /// `monitor_profiles.description` carries the per-monitor auto-switch
    /// semantics in every locale; the old "application profiles always take
    /// precedence" meaning is gone.
    #[test]
    fn monitor_profile_description_uses_auto_switch_semantics() {
        let en = I18n::new("en");
        let en_desc = en.t("monitor_profiles.description");
        assert!(
            en_desc.contains("switches automatically"),
            "en monitor description: {en_desc}"
        );
        // Old priority wording per locale (plus the English phrasing).
        let old_wording = [
            ("de", "immer Vorrang"),
            ("es", "siempre tienen prioridad"),
            ("fr", "toujours la priorité"),
            ("hi", "हमेशा प्राथमिकता"),
            ("id", "selalu diutamakan"),
            ("it", "sempre la priorità"),
            ("ja", "常に優先"),
            ("ko", "항상 우선"),
            ("pt-BR", "sempre têm prioridade"),
            ("ru", "всегда имеют приоритет"),
            ("tr", "her zaman önceliklidir"),
            ("zh", "始终优先"),
        ];
        for &locale in LOCALES {
            let i18n = I18n::new(locale);
            let desc = i18n.t("monitor_profiles.description");
            assert_ne!(desc, "monitor_profiles.description", "locale {locale}");
            assert!(!desc.is_empty(), "locale {locale}");
            assert!(desc.contains("SmoothScroll"), "locale {locale}: {desc}");
            assert!(
                !desc.contains("always take precedence") && !desc.contains("always have priority"),
                "locale {locale} still carries old English priority wording: {desc}"
            );
            assert!(
                !old_wording
                    .iter()
                    .any(|(loc, old)| *loc == locale && desc.contains(old)),
                "locale {locale} still carries old priority wording: {desc}"
            );
            if locale != "en" {
                assert_ne!(
                    desc, en_desc,
                    "locale {locale} reuses the English description"
                );
            }
            if locale == "zh" {
                assert!(desc.contains("显示器"), "zh monitor description: {desc}");
                assert!(desc.contains("自动切换"), "zh monitor description: {desc}");
            }
        }
    }

    /// Every locale's translation of the 138 extra keys keeps the same
    /// `{{placeholder}}` set as the English template (`zh`'s pre-existing extra
    /// supplement places `{{t}}` before `{{value}}`, so compare as multisets).
    #[test]
    fn extra_key_placeholders_match_english_in_every_locale() {
        let english = flat_for("en");
        let en_extra = extra_en_flat();
        for &locale in LOCALES {
            let flat = flat_for(locale);
            for key in en_extra.keys() {
                let en_template = english.get(key).expect("en extra key");
                let local = flat
                    .get(key)
                    .unwrap_or_else(|| panic!("locale {locale}: missing {key}"));
                assert_eq!(
                    placeholder_names(local),
                    placeholder_names(en_template),
                    "locale {locale} key {key}: placeholders differ ({local:?} vs {en_template:?})"
                );
            }
        }
    }

    /// Each locale is flattened once per process and shared by every `I18n`
    /// handle: equivalent locale tags resolve to the same underlying maps, and
    /// English is a single map (never parsed a second time).
    #[test]
    fn locale_maps_are_cached_and_shared_across_handles() {
        let a = I18n::new("zh");
        let b = I18n::new("zh-CN");
        assert!(Arc::ptr_eq(&a.current, &b.current));
        assert!(Arc::ptr_eq(&a.english, &b.english));

        let en = I18n::new("en");
        assert!(Arc::ptr_eq(&a.english, &en.current));
        assert!(Arc::ptr_eq(&a.english, &en.english));

        // Switching locale reuses the same cached maps too.
        let mut switched = I18n::new("de");
        let de = Arc::clone(&switched.current);
        switched.set_locale("zh");
        assert!(Arc::ptr_eq(&switched.current, &a.current));
        switched.set_locale("de");
        assert!(Arc::ptr_eq(&switched.current, &de));

        // Every embedded raw locale resolves to a distinct flattened map.
        let maps: Vec<Arc<FlatMap>> = LOCALES.iter().map(|loc| flat_for(loc)).collect();
        for i in 0..maps.len() {
            for j in (i + 1)..maps.len() {
                assert!(
                    !Arc::ptr_eq(&maps[i], &maps[j]),
                    "locales {} and {} share a flat map",
                    LOCALES[i],
                    LOCALES[j]
                );
            }
        }
    }

    /// Synthetic maps pin the merged fallback precedence:
    /// `current` > `extra_current` > `english` > `extra_english` > key.
    #[test]
    fn fallback_chain_merges_raw_and_extra_in_original_precedence() {
        let current = flatten_merged(
            r#"{"shared-raw-extra":"raw-current","only-raw":"raw-current","both":"raw-current"}"#,
            r#"{"shared-raw-extra":"extra-current","only-extra":"extra-current","over-en":"extra-current","only-extra-en":"extra-current"}"#,
        );
        let english = flatten_merged(
            r#"{"only-en":"raw-english","over-en":"raw-english","shared-en-extra":"raw-english","both":"raw-english"}"#,
            r#"{"shared-en-extra":"extra-english","only-extra-en":"extra-english","only-extra-en-2":"extra-english"}"#,
        );
        // Raw entries win over the same locale's extra supplement.
        assert_eq!(
            current.get("shared-raw-extra").map(String::as_str),
            Some("raw-current")
        );
        assert_eq!(
            english.get("shared-en-extra").map(String::as_str),
            Some("raw-english")
        );

        let t = |key| lookup_flat(&current, &english, key);
        // current (raw current and extra_current) beats English.
        assert_eq!(t("shared-raw-extra"), "raw-current");
        assert_eq!(t("only-raw"), "raw-current");
        assert_eq!(t("both"), "raw-current");
        assert_eq!(t("only-extra"), "extra-current");
        assert_eq!(t("over-en"), "extra-current");
        assert_eq!(t("only-extra-en"), "extra-current");
        // English raw beats extra_english.
        assert_eq!(t("only-en"), "raw-english");
        assert_eq!(t("shared-en-extra"), "raw-english");
        // extra_english is the last fallback before the key itself.
        assert_eq!(t("only-extra-en-2"), "extra-english");
        assert_eq!(t("missing"), "missing");
    }

    #[test]
    fn missing_translations_fall_back_to_english_then_key() {
        // No longer assume a specific real key is missing from `de`: the
        // translation set grows over time. A translated key must resolve to a
        // real (non-key, non-English) string; unknown keys fall back to the
        // key itself. Raw -> extra -> English fallback precedence is pinned
        // independently by `fallback_chain_merges_raw_and_extra_in_original_precedence`.
        let en = I18n::new("en");
        let de = I18n::new("de");
        let legacy_en = en.t("motion_v3.legacy_desc");
        let legacy_de = de.t("motion_v3.legacy_desc");
        assert!(!legacy_en.is_empty());
        assert_ne!(legacy_en, "motion_v3.legacy_desc");
        assert!(!legacy_de.is_empty());
        assert_ne!(
            legacy_de, "motion_v3.legacy_desc",
            "a missing translation must fall back to English, never to the raw key"
        );
        assert_ne!(
            legacy_de, legacy_en,
            "de must carry its own translation of motion_v3.legacy_desc, not the English fallback"
        );
        assert_eq!(de.t("does.not.exist"), "does.not.exist");
        // Native-only strings live in the extra supplements for `en` and `zh`
        // (`extra-en.json` / `extra-zh.json`). The other 12 locales carry their
        // own translations of the 138 keys in their raw JSON now, so they no
        // longer fall back to English; `de` is pinned as a representative.
        let zh = I18n::new("zh");
        assert_eq!(zh.t("native.badge"), "原生 Rust · 单文件");
        assert_eq!(zh.t("native.open_settings"), "打开设置");
        assert_eq!(en.t("native.badge"), "Native Rust · Single exe");
        assert_eq!(en.t("native.open_settings"), "Open Settings");
        assert_eq!(de.t("native.badge"), "Natives Rust · Einzelne EXE");
        assert_eq!(de.t("native.open_settings"), "Einstellungen öffnen");
        // Non-leaf paths are objects, not strings: no match anywhere.
        assert_eq!(de.t("settings.step_size"), "settings.step_size");
    }

    #[test]
    fn locale_normalization_and_switching() {
        for (input, expected) in [
            ("en", "en"),
            ("EN-us", "en"),
            ("zh", "zh"),
            ("zh-CN", "zh"),
            ("zh_TW", "zh"),
            ("pt", "pt-BR"),
            ("pt-BR", "pt-BR"),
            ("pt-PT", "pt-BR"),
            ("de-DE", "de"),
            ("  fr  ", "fr"),
            ("", "en"),
            ("xx", "en"),
            ("unknown_YY", "en"),
        ] {
            let i18n = I18n::new(input);
            assert_eq!(i18n.locale(), expected, "input {input:?}");
        }

        let mut i18n = I18n::new("en");
        assert_eq!(i18n.t("settings.step_size.title"), "Step size");
        i18n.set_locale("zh-CN");
        assert_eq!(i18n.locale(), "zh");
        assert_eq!(i18n.t("settings.step_size.title"), "步长");
        assert_eq!(i18n.t("native.badge"), "原生 Rust · 单文件");
        i18n.set_locale("de");
        assert_eq!(i18n.locale(), "de");
        assert_eq!(i18n.t("settings.step_size.title"), "Schrittgröße");
        assert_eq!(i18n.t("native.badge"), "Natives Rust · Einzelne EXE");
        assert_eq!(i18n.t("native.open_settings"), "Einstellungen öffnen");
        i18n.set_locale("nonsense");
        assert_eq!(i18n.locale(), "en");
        assert_eq!(i18n.t("settings.step_size.title"), "Step size");
    }

    /// The UI child applies a persisted language by comparing the raw settings
    /// tag with the locale actually backing `I18n` (`I18n::locale()`), never
    /// with a mirrored settings field. `locale_change` is that decision:
    /// canonical tags are cheap no-ops, unknown/empty tags map to `en`, and a
    /// real change returns the canonical locale to apply.
    #[test]
    fn locale_change_applies_only_real_dictionary_changes() {
        // Already applied (canonical): no allocation/action.
        assert_eq!(locale_change("en", "en"), None);
        assert_eq!(locale_change("zh", "zh"), None);
        assert_eq!(locale_change("pt-BR", "pt-BR"), None);
        // Already applied, persisted tag is a non-canonical spelling: no-op.
        assert_eq!(locale_change("zh", "zh-CN"), None);
        assert_eq!(locale_change("zh", "zh_TW"), None);
        assert_eq!(locale_change("en", "EN-us"), None);
        assert_eq!(locale_change("pt-BR", "pt-PT"), None);
        assert_eq!(locale_change("en", "xx-YY"), None);
        assert_eq!(locale_change("en", ""), None);
        // Real changes: the canonical locale to hand to `I18n::set_locale`.
        assert_eq!(locale_change("en", "zh-CN").as_deref(), Some("zh"));
        assert_eq!(locale_change("zh", "en").as_deref(), Some("en"));
        assert_eq!(locale_change("en", "de-DE").as_deref(), Some("de"));
        assert_eq!(locale_change("zh", "pt-BR").as_deref(), Some("pt-BR"));
        assert_eq!(locale_change("de", "fr").as_deref(), Some("fr"));
        // Simulate an import: dictionary is still `en` after a backup with
        // `zh` was applied to the settings mirror; the helper still detects it.
        let mut i18n = I18n::new("en");
        match locale_change(i18n.locale(), "zh") {
            Some(next) => i18n.set_locale(&next),
            None => panic!("en -> zh must be detected"),
        }
        assert_eq!(i18n.locale(), "zh");
        assert_eq!(i18n.t("settings.step_size.title"), "步长");
        // Applying again is a no-op and keeps the Chinese dictionary.
        assert_eq!(locale_change(i18n.locale(), "zh-CN"), None);
        assert_eq!(i18n.t("settings.step_size.title"), "步长");
    }

    #[test]
    fn placeholder_substitution_and_language_names() {
        let zh = I18n::new("zh");
        assert_eq!(
            zh.tf("native.hotkey_error", &[("error", "busy")]),
            "全局快捷键注册失败：busy"
        );
        // Unknown placeholders stay literal; extra args are ignored.
        assert_eq!(
            zh.tf("does.not.exist.{{a}}", &[("b", "x")]),
            "does.not.exist.{{a}}"
        );
        // Single-pass: a value inserted for an earlier arg must NOT be
        // re-expanded by a later arg. User-controlled values (profile/process
        // names, paths, error text) can legitimately contain `{{...}}`; they are
        // data, not template placeholders.
        assert_eq!(
            zh.tf("does.not.exist.{{a}}", &[("a", "{{b}}"), ("b", "x")]),
            "does.not.exist.{{b}}"
        );
        // The reverse order must behave identically: args are matched against
        // the template only, never against substituted values.
        assert_eq!(
            zh.tf("does.not.exist.{{a}}", &[("b", "x"), ("a", "{{b}}")]),
            "does.not.exist.{{b}}"
        );
        // A value that looks like a whole placeholder for another key stays
        // verbatim; surrounding template text is still substituted.
        assert_eq!(
            zh.tf("profiles.saved", &[("name", "{{name}} {{count}}")]),
            "已保存配置 \"{{name}} {{count}}\""
        );
        // Unknown placeholders stay literal in the same pass.
        assert_eq!(
            zh.tf("does.not.exist.{{unknown}} {{a}}", &[("a", "v")]),
            "does.not.exist.{{unknown}} v"
        );
        // Repeated placeholders in the template are all replaced; first
        // matching arg wins for duplicate arg names.
        assert_eq!(
            zh.tf(
                "does.not.exist.{{a}}-{{a}}",
                &[("a", "first"), ("a", "second")]
            ),
            "does.not.exist.first-first"
        );
        // A known placeholder nested inside an unknown `{{...}}` still resolves
        // (template compatibility with the old substring replace); the outer
        // braces stay literal.
        assert_eq!(
            zh.tf("does.not.exist.{{a{{b}}}}", &[("b", "X")]),
            "does.not.exist.{{aX}}"
        );
        // Unterminated placeholder at the end is copied verbatim.
        assert_eq!(
            zh.tf("does.not.exist.{{a", &[("a", "v")]),
            "does.not.exist.{{a"
        );
        // No args: the template is copied unchanged (placeholders stay literal).
        assert_eq!(zh.tf("profiles.saved", &[]), zh.t("profiles.saved"));
        // Placeholder substitution works for missing translations too.
        assert_eq!(
            zh.tf("native.hotkey_error", &[("error", "busy")]),
            zh.t("native.hotkey_error").replace("{{error}}", "busy")
        );

        let en = I18n::new("en");
        assert_eq!(en.language_name("en"), "English");
        assert_eq!(en.language_name("zh"), "中文");
        assert_eq!(en.language_name("pt-BR"), "Português (Brasil)");
        for &locale in LOCALES {
            assert!(!en.language_name(locale).is_empty());
            assert!(!zh.language_name(locale).is_empty());
        }
        assert_eq!(en.language_name("xx"), "language.xx");
    }
}
