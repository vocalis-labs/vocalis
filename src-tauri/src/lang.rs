//! Language helpers, ported from `src/main/lang.js`.
//!
//! The real-time recognizer sometimes picks the wrong language for speech
//! that sounds alike (Bengali written as Hindi in Devanagari is the classic
//! case). We look at the scripts in its transcript and, when they do not fit
//! the languages the person speaks, let Gemini listen to the recording itself
//! instead of trusting the transcript.
//!
//! The language table has one source of truth: the UMD file the settings
//! window also loads. It is embedded at compile time and parsed once.

use std::sync::LazyLock;

use serde_json::{Map, Value};

/// One row of `src/renderer/shared/languages.js`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    /// BCP-47 code, e.g. "bn-BD".
    pub code: String,
    /// English name, e.g. "Bengali (Bangladesh)".
    pub english: String,
    /// Native name, e.g. "বাংলা (বাংলাদেশ)".
    pub native: String,
    /// Script name as used by [`script_counts`], or "japanese".
    pub script: String,
}

const LANGUAGES_JS: &str = include_str!("../../src/renderer/shared/languages.js");

static LANGUAGES: LazyLock<Vec<Language>> = LazyLock::new(|| {
    parse_languages(LANGUAGES_JS)
        .expect("src/renderer/shared/languages.js: cannot parse the LANGUAGES table")
});

/// Parses the `const LANGUAGES = [ ['code', 'English', 'Native', 'script'], ... ];`
/// literal. Accepts single- or double-quoted strings, the usual escapes,
/// comments and trailing commas.
fn parse_languages(src: &str) -> Result<Vec<Language>, String> {
    const START: &str = "const LANGUAGES = [";
    let at = src.find(START).ok_or("no `const LANGUAGES = [`")?;
    let mut chars = src[at + START.len()..].chars().peekable();
    let mut rows = Vec::new();
    let mut row: Option<Vec<String>> = None;
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() || c == ',' => {}
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            '[' if row.is_none() => row = Some(Vec::new()),
            ']' => match row.take() {
                Some(fields) => {
                    let [code, english, native, script]: [String; 4] = fields
                        .try_into()
                        .map_err(|f: Vec<String>| format!("row with {} fields", f.len()))?;
                    rows.push(Language {
                        code,
                        english,
                        native,
                        script,
                    });
                }
                None => return Ok(rows),
            },
            '\'' | '"' if row.is_some() => {
                let quote = c;
                let mut s = String::new();
                loop {
                    let c = chars.next().ok_or("unterminated string")?;
                    if c == quote {
                        break;
                    }
                    if c != '\\' {
                        s.push(c);
                        continue;
                    }
                    match chars.next().ok_or("unterminated escape")? {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        'u' => {
                            let hex: String = if chars.peek() == Some(&'{') {
                                chars.next();
                                chars.by_ref().take_while(|&c| c != '}').collect()
                            } else {
                                chars.by_ref().take(4).collect()
                            };
                            let ch = u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .ok_or_else(|| format!("bad \\u escape {hex:?}"))?;
                            s.push(ch);
                        }
                        other => s.push(other),
                    }
                }
                if let Some(r) = row.as_mut() {
                    r.push(s);
                }
            }
            other => return Err(format!("unexpected {other:?}")),
        }
    }
    Err("unterminated LANGUAGES table".into())
}

/// Every language Vocalis knows by name, in table order.
pub fn languages() -> &'static [Language] {
    &LANGUAGES
}

// ---------- JS compatibility helpers (shared with prompts.rs / memory.rs) ----------

/// JS `String.prototype.toLowerCase`. Rust's full lower-case mapping
/// (including the final-sigma rule) gives the same result for every code
/// point; this name only marks the places where parity matters.
pub(crate) fn js_lower(s: &str) -> String {
    s.to_lowercase()
}

/// A character JS treats as white space: `\s` in a RegExp and what
/// `String.prototype.trim` strips. Differs from `char::is_whitespace`
/// (U+FEFF is JS white space, U+0085 is not).
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// JS `\s` as a `regex` crate character class.
pub(crate) const JS_SPACE_CLASS: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// JS `String.prototype.trim`.
pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// Length in UTF-16 code units, i.e. JS `string.length`.
pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

// ---------- scripts ----------

const SCRIPTS: &[(&str, &[(u32, u32)])] = &[
    ("bengali", &[(0x0980, 0x09FF)]),
    ("devanagari", &[(0x0900, 0x097F), (0xA8E0, 0xA8FF)]),
    ("gurmukhi", &[(0x0A00, 0x0A7F)]),
    ("gujarati", &[(0x0A80, 0x0AFF)]),
    ("oriya", &[(0x0B00, 0x0B7F)]),
    ("tamil", &[(0x0B80, 0x0BFF)]),
    ("telugu", &[(0x0C00, 0x0C7F)]),
    ("kannada", &[(0x0C80, 0x0CFF)]),
    ("malayalam", &[(0x0D00, 0x0D7F)]),
    ("sinhala", &[(0x0D80, 0x0DFF)]),
    ("thai", &[(0x0E00, 0x0E7F)]),
    ("lao", &[(0x0E80, 0x0EFF)]),
    ("myanmar", &[(0x1000, 0x109F)]),
    ("georgian", &[(0x10A0, 0x10FF)]),
    ("ethiopic", &[(0x1200, 0x137F)]),
    ("khmer", &[(0x1780, 0x17FF)]),
    ("armenian", &[(0x0530, 0x058F)]),
    (
        "arabic",
        &[
            (0x0600, 0x06FF),
            (0x0750, 0x077F),
            (0xFB50, 0xFDFF),
            (0xFE70, 0xFEFF),
        ],
    ),
    ("hebrew", &[(0x0590, 0x05FF)]),
    ("cyrillic", &[(0x0400, 0x04FF)]),
    ("greek", &[(0x0370, 0x03FF)]),
    (
        "hangul",
        &[(0xAC00, 0xD7AF), (0x1100, 0x11FF), (0x3130, 0x318F)],
    ),
    ("kana", &[(0x3040, 0x30FF)]),
    ("han", &[(0x4E00, 0x9FFF), (0x3400, 0x4DBF)]),
    (
        "latin",
        &[
            (0x41, 0x5A),
            (0x61, 0x7A),
            (0x00C0, 0x024F),
            (0x1E00, 0x1EFF),
        ],
    ),
];

/// Scripts shared by several languages that sound alike, where a recognizer
/// guessing on its own often picks the wrong one (Bengali/Hindi/Assamese,
/// Urdu/Arabic/Persian, Russian/Ukrainian, Chinese/Japanese...).
const CONFUSABLE: &[&str] = &[
    "bengali",
    "devanagari",
    "gurmukhi",
    "gujarati",
    "oriya",
    "arabic",
    "cyrillic",
    "han",
    "kana",
];

/// Scripts a language's script name stands for ("japanese" is kana + han).
fn script_set(script: &str) -> Vec<&str> {
    match script {
        "japanese" => vec!["kana", "han"],
        s => vec![s],
    }
}

fn script_of(c: char) -> Option<&'static str> {
    let cp = c as u32;
    SCRIPTS
        .iter()
        .find(|(_, ranges)| ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&cp)))
        .map(|(name, _)| *name)
}

/// JS `base`: the part before the first "-", lower-cased.
fn base(code: &str) -> String {
    js_lower(code.split('-').next().unwrap_or(""))
}

/// The table row for a code like "bn-BD" or "bn": an exact match
/// (case-insensitive) first, otherwise the first row with the same base.
pub fn find_language(code: &str) -> Option<&'static Language> {
    let c = js_lower(code);
    let list = languages();
    list.iter().find(|l| js_lower(&l.code) == c).or_else(|| {
        let b = base(&c);
        list.iter().find(|l| base(&l.code) == b)
    })
}

/// Letters per script, in order of first appearance, e.g.
/// `[("bengali", 12), ("latin", 5)]`. Scripts that do not occur are left out.
pub fn script_counts(text: &str) -> Vec<(&'static str, usize)> {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for c in text.chars() {
        if let Some(name) = script_of(c) {
            match counts.iter_mut().find(|(n, _)| *n == name) {
                Some((_, k)) => *k += 1,
                None => counts.push((name, 1)),
            }
        }
    }
    counts
}

/// JS `name.replace(/\s*\(.*\)$/, '')`: drops a trailing parenthesised part
/// and the white space before it.
fn strip_paren_suffix(name: &str) -> &str {
    let is_line_term = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    for (q, c) in name.char_indices() {
        if c != '(' {
            continue;
        }
        let rest = &name[q + 1..];
        // `.*\)$`: no line terminator up to the end, which is a ")".
        if rest.ends_with(')') && !rest.chars().any(is_line_term) {
            // `\s*` before it (leftmost match starts at the white space).
            return name[..q].trim_end_matches(is_js_space);
        }
        // A later "(" has a shorter suffix, which can only be viable if this
        // one failed on the ")" check alone; keep looking.
    }
    name
}

/// English names without the region, deduplicated: `["Bengali", "English"]`.
/// Unknown codes are kept as they are.
pub fn language_names(codes: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for c in codes {
        let n = match find_language(c) {
            Some(l) => strip_paren_suffix(&l.english).to_string(),
            None => c.clone(),
        };
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

/// True when the live transcript probably has the language wrong, so the
/// recording itself should be checked.
///  - Languages chosen: a real amount of text in a script none of them use.
///    Latin is always allowed (English words inside other languages). With a
///    language we do not know the script of, we cannot tell, so no check.
///  - Automatic: text in a script that several languages share, or two
///    different non-Latin scripts in one dictation.
pub fn needs_audio_check(text: &str, languages: &[String]) -> bool {
    let counts = script_counts(text);
    let total: usize = counts.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return false;
    }
    if !languages.is_empty() {
        let mut allowed: Vec<&str> = vec!["latin"];
        for c in languages {
            let Some(l) = find_language(c) else {
                return false;
            };
            allowed.extend(script_set(&l.script));
        }
        let foreign: usize = counts
            .iter()
            .filter(|(sc, _)| !allowed.contains(sc))
            .map(|(_, n)| n)
            .sum();
        return foreign >= 4 && foreign as f64 / total as f64 >= 0.2;
    }
    let non_latin: Vec<&str> = counts
        .iter()
        .map(|(sc, _)| *sc)
        .filter(|sc| *sc != "latin")
        .collect();
    if non_latin.len() > 1
        && !(non_latin.len() == 2 && non_latin.contains(&"kana") && non_latin.contains(&"han"))
    {
        return true;
    }
    non_latin.iter().any(|sc| CONFUSABLE.contains(sc))
}

/// Languages this person actually dictates in, learned from past results:
/// those seen at least 3 times and in at least 10% of dictations, most
/// frequent first, at most 4. Non-numeric values are ignored.
///
/// Ties keep the map's iteration order. `serde_json::Map` (without the
/// `preserve_order` feature) iterates in key order, where the JS object
/// iterated in insertion order.
pub fn usual_languages(counts: &Map<String, Value>) -> Vec<String> {
    const MAX: usize = 4;
    let entries: Vec<(&String, f64)> = counts
        .iter()
        .filter_map(|(k, v)| match v {
            Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|f| (k, f)),
            _ => None,
        })
        .collect();
    let total: f64 = entries.iter().fold(0.0, |a, (_, n)| a + n);
    let mut kept: Vec<(&String, f64)> = entries
        .into_iter()
        .filter(|&(_, n)| n >= 3.0 && n / total >= 0.1)
        .collect();
    // JS: sort((a, b) => b[1] - a[1]), a stable sort.
    kept.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    kept.into_iter().take(MAX).map(|(k, _)| k.clone()).collect()
}

/// Cleans a language code the model returned ("bn", "en-US") to its base
/// ("bn", "en"), or "" when it does not look like a code.
pub fn clean_code(code: &str) -> String {
    let c = js_trim(code);
    let (lang, region) = match c.split_once('-') {
        Some((l, r)) => (l, Some(r)),
        None => (c, None),
    };
    let lang_ok = (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_alphabetic());
    let region_ok = region
        .is_none_or(|r| (2..=8).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_alphanumeric()));
    if lang_ok && region_ok {
        base(c)
    } else {
        String::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // ---------- golden fixture shared by the lang, memory and prompts tests ----------
    // Expected outputs, first recorded from the original JavaScript version.
    // After an intended change to a text output (a prompt, say), refresh them
    // with `UPDATE_GOLDEN=1 cargo test golden` and review the diff.
    static GOLDEN: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("testdata/golden.json")).expect("golden.json")
    });

    /// The cases of one section of the fixture.
    pub(crate) fn golden(section: &str) -> &'static [Value] {
        let cases = GOLDEN[section]
            .as_array()
            .unwrap_or_else(|| panic!("golden.json has no {section:?}"));
        assert!(!cases.is_empty(), "golden.json: {section:?} is empty");
        cases
    }

    /// Collects mismatches so one run shows them all.
    #[derive(Default)]
    pub(crate) struct Mismatches(Vec<String>, usize, Vec<(String, usize, String)>);

    static GOLDEN_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Mismatches {
        pub(crate) fn check<T: PartialEq + std::fmt::Debug + serde::Serialize>(
            &mut self,
            section: &str,
            i: usize,
            input: &Value,
            got: T,
            want: T,
        ) {
            self.1 += 1;
            if got != want
                && std::env::var_os("UPDATE_GOLDEN").is_some()
                && let Ok(Value::String(text)) = serde_json::to_value(&got)
            {
                self.2.push((section.to_string(), i, text));
                return;
            }
            if got != want {
                self.0.push(format!(
                    "{section}[{i}] input {input}\n  got:  {got:?}\n  want: {want:?}"
                ));
            }
        }

        pub(crate) fn finish(self) {
            assert!(self.1 > 0, "no golden cases ran");
            if !self.2.is_empty() {
                let _lock = GOLDEN_FILE.lock().unwrap();
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("src/testdata/golden.json");
                let mut g: Value =
                    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                for (section, i, text) in &self.2 {
                    g[section.as_str()][*i]["out"] = Value::String(text.clone());
                }
                std::fs::write(&path, serde_json::to_string_pretty(&g).unwrap() + "\n").unwrap();
                eprintln!(
                    "updated {} golden outputs in {}",
                    self.2.len(),
                    path.display()
                );
            }
            if !self.0.is_empty() {
                let shown: Vec<&String> = self.0.iter().take(15).collect();
                panic!(
                    "{} of {} golden cases differ:\n{}",
                    self.0.len(),
                    self.1,
                    shown
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
    }

    pub(crate) fn str_of(v: &Value) -> &str {
        v.as_str()
            .unwrap_or_else(|| panic!("expected a string, got {v}"))
    }

    pub(crate) fn strings(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap_or_else(|| panic!("expected an array, got {v}"))
            .iter()
            .map(|x| str_of(x).to_string())
            .collect()
    }

    #[test]
    fn golden_lang() {
        let mut m = Mismatches::default();

        let table: Vec<Vec<String>> = golden("languages").iter().map(strings).collect();
        let ours: Vec<Vec<String>> = languages()
            .iter()
            .map(|l| {
                vec![
                    l.code.clone(),
                    l.english.clone(),
                    l.native.clone(),
                    l.script.clone(),
                ]
            })
            .collect();
        m.check("languages", 0, &Value::Null, ours, table);

        for (i, c) in golden("findLanguage").iter().enumerate() {
            let got = find_language(str_of(&c["in"])).map(|l| l.code.as_str());
            m.check("findLanguage", i, &c["in"], got, c["out"].as_str());
        }
        for (i, c) in golden("scriptCounts").iter().enumerate() {
            let want: Vec<(String, u64)> = c["out"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (str_of(&p[0]).to_string(), p[1].as_u64().unwrap()))
                .collect();
            let got: Vec<(String, u64)> = script_counts(str_of(&c["in"]))
                .into_iter()
                .map(|(k, n)| (k.to_string(), n as u64))
                .collect();
            m.check("scriptCounts", i, &c["in"], got, want);
        }
        for (i, c) in golden("languageNames").iter().enumerate() {
            m.check(
                "languageNames",
                i,
                &c["in"],
                language_names(&strings(&c["in"])),
                strings(&c["out"]),
            );
        }
        for (i, c) in golden("needsAudioCheck").iter().enumerate() {
            let got = needs_audio_check(str_of(&c["text"]), &strings(&c["languages"]));
            m.check("needsAudioCheck", i, c, got, c["out"].as_bool().unwrap());
        }
        for (i, c) in golden("usualLanguages").iter().enumerate() {
            let got = usual_languages(c["counts"].as_object().unwrap());
            m.check("usualLanguages", i, &c["counts"], got, strings(&c["out"]));
        }
        for (i, c) in golden("cleanCode").iter().enumerate() {
            m.check(
                "cleanCode",
                i,
                &c["in"],
                clean_code(str_of(&c["in"])),
                str_of(&c["out"]).to_string(),
            );
        }
        m.finish();
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn table_parses() {
        let l = languages();
        assert!(l.len() > 100);
        assert_eq!(
            l[0],
            Language {
                code: "af-ZA".into(),
                english: "Afrikaans".into(),
                native: "Afrikaans".into(),
                script: "latin".into()
            }
        );
        let bn = find_language("bn").unwrap();
        assert_eq!(
            (bn.code.as_str(), bn.native.as_str()),
            ("bn-BD", "বাংলা (বাংলাদেশ)")
        );
        assert_eq!(find_language("BN-in").unwrap().code, "bn-IN");
        assert_eq!(find_language("ja").unwrap().script, "japanese");
        assert!(find_language("").is_none());
        assert!(find_language("xx-YY").is_none());
    }

    #[test]
    fn parser_handles_escapes_and_comments() {
        let src = "x\nconst LANGUAGES = [\n  // c\n  ['a-B', \"Q \\\"x\\\"\", '\\u00e9\\u{1F600}', 'latin'], /* z */\n];";
        let l = parse_languages(src).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].english, "Q \"x\"");
        assert_eq!(l[0].native, "é😀");
        assert!(parse_languages("const LANGUAGES = [['a', 'b']];").is_err());
    }

    #[test]
    fn script_counting() {
        assert_eq!(script_counts("আমি ok"), vec![("bengali", 3), ("latin", 2)]);
        assert_eq!(script_counts("मैं"), vec![("devanagari", 3)]);
        assert_eq!(script_counts("123 !?"), vec![]);
    }

    #[test]
    fn bengali_speaker_hindi_script_means_wrong_language() {
        let bn = s(&["bn-BD", "en-US"]);
        assert!(needs_audio_check("मेरा नाम साकिबुल है", &bn));
        assert!(!needs_audio_check("আমার নাম মারিয়ানা, I am fine", &bn));
        assert!(!needs_audio_check("Hello there", &bn));
        assert!(
            !needs_audio_check("আমার নাম सा", &bn),
            "a stray letter or two is not enough"
        );
    }

    #[test]
    fn hindi_speaker_bengali_script_is_flagged() {
        assert!(!needs_audio_check("मेरा नाम", &s(&["hi-IN"])));
        assert!(needs_audio_check("আমার নাম মারিয়ানা", &s(&["hi-IN"])));
    }

    #[test]
    fn bengali_and_hindi_speaker_both_scripts_fine() {
        assert!(!needs_audio_check(
            "আমার নাম मेरा नाम",
            &s(&["bn-BD", "hi-IN"])
        ));
    }

    #[test]
    fn automatic_mode() {
        assert!(!needs_audio_check("Hello world", &[]));
        assert!(needs_audio_check("আমার নাম", &[]));
        assert!(needs_audio_check("мой дом 東京", &[]));
        assert!(!needs_audio_check("", &[]));
        assert!(
            needs_audio_check("東京へ行きます", &[]),
            "han is shared by Chinese and Japanese"
        );
        assert!(!needs_audio_check("東京へ行きます", &s(&["ja-JP"])));
        assert!(
            !needs_audio_check("মেরা", &s(&["zz-ZZ"])),
            "unknown language: no check"
        );
    }

    #[test]
    fn names_for_the_prompt() {
        assert_eq!(
            language_names(&s(&["bn-BD", "bn-IN", "en-US", "xx-YY"])),
            s(&["Bengali", "English", "xx-YY"])
        );
        assert_eq!(strip_paren_suffix("A (b) c (d)"), "A");
        assert_eq!(strip_paren_suffix("A (b\n) c (d)"), "A (b\n) c");
        assert_eq!(strip_paren_suffix("A ()"), "A");
        assert_eq!(strip_paren_suffix("A ("), "A (");
        assert_eq!(strip_paren_suffix("(x)"), "");
    }

    #[test]
    fn usual() {
        let m: Map<String, Value> =
            serde_json::from_str(r#"{"bn":10,"en":5,"hi":1,"fr":"x","de":3}"#).unwrap();
        assert_eq!(usual_languages(&m), s(&["bn", "en", "de"]));
        assert!(usual_languages(&Map::new()).is_empty());
    }

    #[test]
    fn codes() {
        assert_eq!(clean_code(" en-US "), "en");
        assert_eq!(clean_code("BN"), "bn");
        assert_eq!(clean_code("fil"), "fil");
        assert_eq!(clean_code("english"), "");
        assert_eq!(clean_code("en-"), "");
        assert_eq!(clean_code("en-US-x"), "");
        assert_eq!(clean_code("en\n"), "en");
        assert_eq!(clean_code("é-US"), "");
    }
}
