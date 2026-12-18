//! The interface in other languages. Each language is one file in
//! `src/shared/lang`, mapping the English text to its translation. English
//! is the text itself, so it has no file. Text missing from a file shows in
//! English. The pages ask for their table with `ui_strings`; the tray menu
//! looks words up here.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Interface languages: code, name in English, name in the language.
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "English", "English"),
    ("bn", "Bangla", "বাংলা"),
    ("es", "Spanish", "Español"),
];

/// The translation files, by code. English has none.
const FILES: &[(&str, &str)] = &[
    ("bn", include_str!("../../src/shared/lang/bn.json")),
    ("es", include_str!("../../src/shared/lang/es.json")),
];

pub fn codes() -> Vec<&'static str> {
    LANGUAGES.iter().map(|l| l.0).collect()
}

fn parse(json: &str) -> HashMap<String, String> {
    match serde_json::from_str::<Map<String, Value>>(json) {
        Ok(m) => m
            .into_iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) if !s.trim().is_empty() => Some((k, s)),
                _ => None,
            })
            .collect(),
        Err(_) => HashMap::new(),
    }
}

fn tables() -> &'static HashMap<&'static str, HashMap<String, String>> {
    static T: OnceLock<HashMap<&'static str, HashMap<String, String>>> = OnceLock::new();
    T.get_or_init(|| {
        FILES
            .iter()
            .map(|(code, json)| (*code, parse(json)))
            .collect()
    })
}

/// Every translated text of a language; empty for English or an unknown code.
pub fn table(lang: &str) -> Map<String, Value> {
    tables()
        .get(lang)
        .map(|t| {
            t.iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect()
        })
        .unwrap_or_default()
}

/// `text` in `lang`, or `text` itself when there is no translation.
pub fn tr(lang: &str, text: &str) -> String {
    tables()
        .get(lang)
        .and_then(|t| t.get(text))
        .cloned()
        .unwrap_or_else(|| text.to_string())
}

/// Like `tr`, then fills in `{name}` placeholders.
pub fn tr_with(lang: &str, text: &str, vars: &[(&str, &str)]) -> String {
    let mut out = tr(lang, text);
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(s: &str) -> Vec<String> {
        let mut out: Vec<String> = s
            .split('{')
            .skip(1)
            .filter_map(|p| p.split_once('}').map(|(name, _)| name.to_string()))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn every_file_parses_and_keeps_its_placeholders() {
        for (code, json) in FILES {
            let m: Map<String, Value> =
                serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}.json: {e}"));
            assert!(!m.is_empty(), "{code}.json is empty");
            for (k, v) in &m {
                let v = v
                    .as_str()
                    .unwrap_or_else(|| panic!("{code}: {k:?} is not text"));
                assert!(!v.trim().is_empty(), "{code}: {k:?} is empty");
                assert_eq!(placeholders(k), placeholders(v), "{code}: {k:?}");
            }
            assert!(
                LANGUAGES.iter().any(|l| l.0 == *code),
                "{code} is not listed"
            );
        }
    }

    #[test]
    fn missing_text_and_english_stay_as_they_are() {
        assert_eq!(tr("en", "Open Vocalis"), "Open Vocalis");
        assert_eq!(tr("bn", "No such text anywhere"), "No such text anywhere");
        assert_eq!(tr("xx", "Open Vocalis"), "Open Vocalis");
        assert_ne!(tr("bn", "Open Vocalis"), "Open Vocalis");
        assert!(table("en").is_empty());
        assert!(!table("bn").is_empty());
    }

    #[test]
    fn placeholders_are_filled_in() {
        assert_eq!(
            tr_with("en", "Update to {v}", &[("v", "1.9.0")]),
            "Update to 1.9.0"
        );
        assert!(tr_with("bn", "Update to {v}", &[("v", "1.9.0")]).contains("1.9.0"));
    }
}
