//! Process-local UI strings, selected once from the OS's ordered UI languages.
//! Archive names, paths, protocol strings and terminal diagnostics are not translated.
#[path = "i18n_catalog.rs"]
mod catalog;
pub use catalog::Key;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Language {
    English,
    Russian,
    Ukrainian,
    Polish,
    German,
    French,
    Spanish,
    Portuguese,
    Turkish,
    ChineseSimplified,
    ChineseTraditional,
}
static LANGUAGE: OnceLock<Language> = OnceLock::new();

pub fn select_language<'a>(preferences: impl IntoIterator<Item = &'a str>) -> Language {
    for tag in preferences {
        if tag.len() > 128 || !tag.is_ascii() {
            continue;
        }
        let normalized = tag.to_ascii_lowercase().replace('_', "-");
        let mut parts = normalized.split('-');
        let found = match parts.next().unwrap_or_default() {
            "en" => Language::English,
            "ru" => Language::Russian,
            "uk" => Language::Ukrainian,
            "pl" => Language::Polish,
            "de" => Language::German,
            "fr" => Language::French,
            "es" => Language::Spanish,
            "pt" => Language::Portuguese,
            "tr" => Language::Turkish,
            "zh" => {
                let rest = parts.collect::<Vec<_>>();
                if rest.contains(&"hant")
                    || (!rest.contains(&"hans")
                        && rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo")))
                {
                    Language::ChineseTraditional
                } else {
                    Language::ChineseSimplified
                }
            }
            _ => continue,
        };
        return found;
    }
    Language::English
}
pub fn current() -> Language {
    LANGUAGE.get().copied().unwrap_or(Language::English)
}
#[cfg(feature = "desktop")]
pub fn init_from_os() {
    let _ = LANGUAGE.set(select_language(os_languages().iter().map(String::as_str)));
}
#[cfg(all(feature = "desktop", target_os = "macos"))]
fn os_languages() -> Vec<String> {
    use objc2_foundation::NSLocale;
    objc2::rc::autoreleasepool(|_| {
        let list = NSLocale::preferredLanguages();
        (0..list.count().min(64))
            .map(|i| list.objectAtIndex(i).to_string())
            .collect()
    })
}
#[cfg(all(feature = "desktop", target_os = "windows"))]
fn os_languages() -> Vec<String> {
    use windows::{
        core::PWSTR,
        Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
    };
    let (mut count, mut len) = (0u32, 0u32);
    // The first call returns the required UTF-16 multi-string length including terminators.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len) }
        .is_err()
        || !(2..=8192).contains(&len)
        || count > 64
    {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    }
    .is_err()
        || count > 64
        || len < 2
        || len as usize > buf.len()
    {
        return Vec::new();
    }
    let used = &buf[..len as usize];
    if !used.ends_with(&[0, 0]) {
        return Vec::new();
    }
    let items: Option<Vec<String>> = used[..used.len() - 2]
        .split(|x| *x == 0)
        .map(|s| {
            if s.is_empty() {
                None
            } else {
                String::from_utf16(s).ok()
            }
        })
        .collect();
    items
        .filter(|v| v.len() == count as usize)
        .unwrap_or_default()
}
#[cfg(all(
    feature = "desktop",
    not(any(target_os = "macos", target_os = "windows"))
))]
fn os_languages() -> Vec<String> {
    Vec::new()
}

fn table(language: Language) -> &'static [&'static str; catalog::COUNT] {
    match language {
        Language::English => &catalog::ENGLISH,
        Language::Russian => &catalog::RUSSIAN,
        Language::Ukrainian => &catalog::UKRAINIAN,
        Language::Polish => &catalog::POLISH,
        Language::German => &catalog::GERMAN,
        Language::French => &catalog::FRENCH,
        Language::Spanish => &catalog::SPANISH,
        Language::Portuguese => &catalog::PORTUGUESE,
        Language::Turkish => &catalog::TURKISH,
        Language::ChineseSimplified => &catalog::CHINESESIMPLIFIED,
        Language::ChineseTraditional => &catalog::CHINESETRADITIONAL,
    }
}
pub fn tr(key: Key) -> &'static str {
    table(current())[key as usize]
}
/// Compact Mac navigation label. Full page labels remain in the primary catalog;
/// this is a presentation-only variant for the measured narrow sidebar.
pub fn compact_nav_label(key: Key) -> &'static str {
    compact_nav_label_in(current(), key)
}
fn compact_nav_label_in(language: Language, key: Key) -> &'static str {
    match (language, key) {
        (Language::German, Key::K297) => "Zuletzt",
        (Language::German, Key::K104) => "Laufend",
        (Language::Russian, Key::K104) => "В работе",
        _ => table(language)[key as usize],
    }
}
/// Format only compile-time catalog templates. Arguments are display strings; never reparse them.
pub fn template(key: Key, positional: &[String], named: &[(&str, String)]) -> String {
    format_in(current(), key, positional, named)
}
fn format_in(
    language: Language,
    key: Key,
    positional: &[String],
    named: &[(&str, String)],
) -> String {
    let mut result = String::new();
    let mut remaining = table(language)[key as usize];
    let mut index = 0;
    while let Some((prefix, rest)) = remaining.split_once('{') {
        result.push_str(prefix);
        let Some((slot, tail)) = rest.split_once('}') else {
            result.push_str(rest);
            return result;
        };
        if slot.is_empty() || slot.starts_with(':') {
            if let Some(value) = positional.get(index) {
                result.push_str(value);
            }
            index += 1;
        } else if let Some((_, value)) = named.iter().find(|(name, _)| *name == slot) {
            result.push_str(value);
        }
        remaining = tail;
    }
    result.push_str(remaining);
    result
}
pub fn num(n: u64) -> String {
    let sep = match current() {
        Language::English | Language::ChineseSimplified | Language::ChineseTraditional => ',',
        Language::German | Language::Spanish | Language::Portuguese | Language::Turkish => '.',
        _ => '\u{202f}',
    };
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}
pub fn decimal(n: f64, digits: usize) -> String {
    let s = format!("{n:.digits$}");
    match current() {
        Language::English | Language::ChineseSimplified | Language::ChineseTraditional => s,
        _ => s.replace('.', ","),
    }
}
pub fn source(key: Key) -> &'static str {
    catalog::SOURCE[key as usize]
}
pub fn known_label(s: &str) -> Option<&'static str> {
    catalog::SOURCE
        .iter()
        .position(|v| *v == s)
        .map(|i| tr(catalog::KEYS[i]))
}
pub fn phase(s: &str) -> &str {
    if s.is_empty() {
        s
    } else {
        known_label(s).unwrap_or_else(|| tr(Key::K452))
    }
}
pub fn warning(s: &str) -> String {
    warning_in(current(), s)
}
fn warning_in(language: Language, s: &str) -> String {
    // Only exact known durability messages are translated without the raw detail.
    // All other diagnostics stay byte-for-byte intact, including paths and braces.
    for key in [Key::K450, Key::K451] {
        if s == source(key) {
            return table(language)[key as usize].to_owned();
        }
    }
    format_in(language, Key::K455, &[], &[("detail", s.to_owned())])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_os_preferences_and_chinese_scripts() {
        use Language::*;
        for (tag, expected) in [
            ("en-US", English),
            ("ru-RU", Russian),
            ("uk-UA", Ukrainian),
            ("pl-PL", Polish),
            ("de-AT", German),
            ("fr-CA", French),
            ("es-MX", Spanish),
            ("pt-PT", Portuguese),
            ("tr-TR", Turkish),
            ("zh_CN", ChineseSimplified),
            ("zh-Hans-TW", ChineseSimplified),
            ("zh-Hant-CN", ChineseTraditional),
            ("zh-HK", ChineseTraditional),
            ("zh-TW", ChineseTraditional),
        ] {
            assert_eq!(select_language(["ja-JP", tag, "en-US"]), expected);
        }
        assert_eq!(select_language(["en-US", "ru-RU"]), English);
        assert_eq!(select_language(["ja-JP"]), English);
    }
    #[test]
    fn literal_argument_is_not_reparsed_and_named_slots_remain_exact() {
        let file = "{rate} <literal>".to_owned();
        for language in [
            Language::English,
            Language::Russian,
            Language::Ukrainian,
            Language::Polish,
            Language::German,
            Language::French,
            Language::Spanish,
            Language::Portuguese,
            Language::Turkish,
            Language::ChineseSimplified,
            Language::ChineseTraditional,
        ] {
            assert!(
                format_in(language, Key::K086, std::slice::from_ref(&file), &[]).contains(&file)
            );
            let rate = "1 B/s".to_owned();
            let eta = "2 s".to_owned();
            let result = format_in(
                language,
                Key::K079,
                &[],
                &[("rate", rate.clone()), ("eta", eta.clone())],
            );
            assert!(result.contains(&rate) && result.contains(&eta));
            assert!(!result.contains("{rate}"));
        }
    }
    #[test]
    fn unknown_warning_preserves_raw_detail_without_reparsing() {
        let raw = "native warning: /tmp/{detail}/файл.zip\nexact diagnostic";
        for language in [
            Language::English,
            Language::Russian,
            Language::Ukrainian,
            Language::Polish,
            Language::German,
            Language::French,
            Language::Spanish,
            Language::Portuguese,
            Language::Turkish,
            Language::ChineseSimplified,
            Language::ChineseTraditional,
        ] {
            let shown = warning_in(language, raw);
            assert!(shown.ends_with(raw));
            assert_ne!(shown, raw);
            for key in [Key::K450, Key::K451] {
                assert_eq!(
                    warning_in(language, source(key)),
                    table(language)[key as usize]
                );
            }
        }
    }
    #[test]
    fn compact_sidebar_labels_keep_full_catalog_titles() {
        assert_eq!(compact_nav_label_in(Language::German, Key::K297), "Zuletzt");
        assert_eq!(compact_nav_label_in(Language::German, Key::K104), "Laufend");
        assert_eq!(
            compact_nav_label_in(Language::Russian, Key::K104),
            "В работе"
        );
        assert_eq!(
            table(Language::German)[Key::K104 as usize],
            "In Bearbeitung"
        );
        assert_eq!(table(Language::Russian)[Key::K104 as usize], "В процессе");
        assert_eq!(
            compact_nav_label_in(Language::Polish, Key::K104),
            table(Language::Polish)[Key::K104 as usize]
        );
    }
    #[test]
    fn complete_catalogs_and_placeholder_order() {
        fn slots(s: &str) -> Vec<&str> {
            s.split('{')
                .skip(1)
                .map(|p| p.split_once('}').unwrap().0)
                .collect()
        }
        for l in [
            Language::English,
            Language::Russian,
            Language::Ukrainian,
            Language::Polish,
            Language::German,
            Language::French,
            Language::Spanish,
            Language::Portuguese,
            Language::Turkish,
            Language::ChineseSimplified,
            Language::ChineseTraditional,
        ] {
            for (i, s) in table(l).iter().enumerate() {
                assert!(!s.trim().is_empty());
                assert_eq!(slots(s), slots(catalog::SOURCE[i]));
            }
        }
    }
}
