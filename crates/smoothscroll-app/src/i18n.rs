//! Lightweight localization backed by the translations recovered from the
//! v1.41 app, plus a small `extra-*.json` supplement for native-only strings.
//!
//! All 14 locales are embedded; unknown keys fall back to English and then to
//! the key itself so a missing translation never breaks a screen.

use serde_json::Value;
#[cfg(test)]
use std::collections::BTreeMap;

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

pub struct I18n {
    locale: String,
    current: Value,
    english: Value,
    extra_current: Value,
    extra_english: Value,
}

impl I18n {
    pub fn new(locale: &str) -> Self {
        let locale = normalize_locale(locale);
        let english = parse_raw("en");
        let extra_english = parse_extra("en");
        let mut i18n = Self {
            locale: "en".to_owned(),
            current: english.clone(),
            english,
            extra_current: extra_english.clone(),
            extra_english,
        };
        i18n.set_locale(&locale);
        i18n
    }

    pub fn set_locale(&mut self, locale: &str) {
        let locale = normalize_locale(locale);
        self.locale = locale.clone();
        self.current = parse_raw(&locale);
        self.extra_current = parse_extra(&locale);
    }

    #[cfg(test)]
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Look up a dotted key, e.g. `settings.step_size.title`.
    pub fn t(&self, key: &str) -> String {
        if let Some(v) = lookup(&self.current, key)
            .or_else(|| lookup(&self.extra_current, key))
            .or_else(|| lookup(&self.english, key))
            .or_else(|| lookup(&self.extra_english, key))
        {
            return v;
        }
        key.to_owned()
    }

    /// Look up with `{{name}}` placeholder substitution.
    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut text = self.t(key);
        for (name, value) in args {
            text = text.replace(&format!("{{{{{name}}}}}"), value);
        }
        // Always normalize placeholders for missing translations.
        text
    }

    pub fn language_name(&self, locale: &str) -> String {
        let key = format!("language.{locale}");
        self.t(&key)
    }
}

fn normalize_locale(locale: &str) -> String {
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

fn parse_extra(locale: &str) -> Value {
    let raw = match locale {
        "zh" => EXTRA_ZH,
        _ => EXTRA_EN,
    };
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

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
/// bundled CJK font subset.
#[cfg(test)]
pub fn flatten_locale(locale: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut raw = parse_raw(locale);
    let extra = parse_extra(locale);
    collect(&raw, "", &mut map);
    collect(&extra, "", &mut map);
    let _ = &mut raw;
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

    #[test]
    fn zh_and_en_lookup() {
        let en = I18n::new("en");
        assert_eq!(en.t("settings.step_size.title"), "Step size");
        assert_eq!(en.t("motion_v3.mode_physics"), "Physics");
        assert_eq!(en.t("native.badge"), "Native Rust · No WebView2");
        let zh = I18n::new("zh-CN");
        assert_eq!(zh.locale(), "zh");
        assert_eq!(zh.t("settings.step_size.title"), "步长");
        assert_eq!(zh.t("motion_v3.title"), "引擎 V3");
        assert_eq!(zh.t("native.badge"), "原生 Rust · 无 WebView2");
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
    }

    #[test]
    fn flatten_contains_all_extra_keys() {
        let map = flatten_locale("zh");
        assert!(map.contains_key("native.open_settings"));
        assert!(map.contains_key("motion_v3.suspend"));
    }
}
