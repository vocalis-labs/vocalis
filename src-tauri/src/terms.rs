//! Term packs: word lists from `term-packs/` that people switch on in the
//! Dictionary page. Their words go to the writing model with the person's
//! own dictionary words.

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::OnceLock;

const PACKS: &[&str] = &[
    include_str!("../../term-packs/bd-places.json"),
    include_str!("../../term-packs/bd-money.json"),
    include_str!("../../term-packs/bd-government.json"),
];

/// The person's own words come first and keep their place; pack words fill
/// the list up to the total.
pub const OWN_WORDS_MAX: usize = 200;
pub const TOTAL_MAX: usize = 300;

#[derive(Deserialize)]
struct Local {
    name: String,
    description: String,
}

#[derive(Deserialize)]
pub struct Pack {
    pub id: String,
    name: String,
    description: String,
    bn: Local,
    pub words: Vec<String>,
}

pub fn packs() -> &'static [Pack] {
    static P: OnceLock<Vec<Pack>> = OnceLock::new();
    P.get_or_init(|| {
        PACKS
            .iter()
            .filter_map(|s| serde_json::from_str(s).ok())
            .collect()
    })
}

pub fn is_pack(id: &str) -> bool {
    packs().iter().any(|p| p.id == id)
}

/// The packs for the Dictionary page, in the interface language.
pub fn packs_json(ui_language: &str) -> Value {
    Value::Array(
        packs()
            .iter()
            .map(|p| {
                let (name, description) = if ui_language == "bn" {
                    (&p.bn.name, &p.bn.description)
                } else {
                    (&p.name, &p.description)
                };
                json!({ "id": p.id, "name": name, "description": description, "count": p.words.len() })
            })
            .collect(),
    )
}

/// The words of the packs that are on that are not already among the
/// person's own words, so that own words (up to [`OWN_WORDS_MAX`]) and
/// pack words together stay within [`TOTAL_MAX`].
pub fn pack_words(own: &[String], on: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = own
        .iter()
        .take(OWN_WORDS_MAX)
        .map(|w| w.to_lowercase())
        .collect();
    let room = TOTAL_MAX - own.len().min(OWN_WORDS_MAX);
    let mut out: Vec<String> = Vec::new();
    for p in packs().iter().filter(|p| on.contains(&p.id)) {
        for w in &p.words {
            if out.len() >= room {
                return out;
            }
            if seen.insert(w.to_lowercase()) {
                out.push(w.clone());
            }
        }
    }
    out
}

/// Words from a text file: one per line, or separated by commas, tabs or
/// semicolons. Empty pieces and spellings already seen are dropped.
pub fn words_from_file(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.trim_start_matches('\u{feff}')
        .split(['\n', '\r', ',', '\t', ';'])
        .map(|w| w.trim().trim_matches('"').trim())
        .filter(|w| !w.is_empty() && w.chars().count() <= 80)
        .filter(|w| seen.insert(w.to_lowercase()))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pack_is_valid() {
        assert_eq!(packs().len(), PACKS.len(), "every file parses");
        let mut ids = HashSet::new();
        for p in packs() {
            assert!(ids.insert(p.id.clone()), "unique id {}", p.id);
            assert!(
                p.id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}",
                p.id
            );
            assert!(!p.name.is_empty() && !p.bn.name.is_empty() && !p.bn.description.is_empty());
            assert!(!p.words.is_empty() && p.words.len() <= 120, "{}", p.id);
            let mut seen = HashSet::new();
            for w in &p.words {
                assert!(!w.trim().is_empty() && w.chars().count() <= 80, "{w}");
                assert_eq!(w, w.trim(), "{w}");
                assert!(seen.insert(w.to_lowercase()), "duplicate {w} in {}", p.id);
            }
        }
        assert_eq!(packs()[0].words.len(), 64, "the 64 districts");
    }

    #[test]
    fn pack_words_skip_own_words_and_stay_within_the_limit() {
        let own: Vec<String> = vec!["Zentrix".into(), "ঢাকা".into()];
        let v = pack_words(&own, &["bd-places".into()]);
        assert_eq!(v.len(), 63, "ঢাকা is already an own word");
        assert!(!v.iter().any(|w| w == "ঢাকা"));
        assert!(pack_words(&own, &[]).is_empty());
        assert!(pack_words(&own, &["unknown".into()]).is_empty());
        let many: Vec<String> = (0..250).map(|i| format!("w{i}")).collect();
        let v = pack_words(&many, &["bd-places".into(), "bd-money".into()]);
        assert_eq!(v.len(), TOTAL_MAX - OWN_WORDS_MAX);
        assert_eq!(v[0], "ঢাকা");
    }

    #[test]
    fn a_word_file_can_be_lines_or_comma_separated() {
        let t = "\u{feff}Zentrix\r\nঢাকা, \"Mariana Lopez\"\n\nzentrix;bKash\t \n";
        assert_eq!(
            words_from_file(t),
            ["Zentrix", "ঢাকা", "Mariana Lopez", "bKash"]
        );
        assert!(words_from_file(&"x".repeat(81)).is_empty());
    }

    #[test]
    fn the_page_gets_names_in_its_language() {
        let en = packs_json("en");
        let bn = packs_json("bn");
        assert_eq!(en[0]["name"], "Bangladesh: districts");
        assert_eq!(bn[0]["name"], "বাংলাদেশ: জেলা");
        assert_eq!(en[0]["count"], 64);
    }
}
