//! Learned corrections ("memory"), ported from `src/main/memory.js`.
//!
//! When the person fixes a dictation in History, the words they changed are
//! remembered as "from -> to" pairs. Every later dictation uses them three
//! ways: as hints for the recognizer, as rules for the cleanup model, and as
//! an exact replacement at the end.

use std::cell::Cell;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{LazyLock, Mutex, PoisonError};

use regex::Regex;

use crate::lang::{JS_SPACE_CLASS, is_js_space, js_len, js_lower, js_trim};
use crate::types::{Correction, WordFix};

const MAX_FROM_WORDS: usize = 4;
const MAX_TO_WORDS: usize = 6;
const MAX_WORDS: usize = 600;

/// JS `/[\p{L}\p{N}][\p{L}\p{N}\p{M}'’-]*/gu`.
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}][\p{L}\p{N}\p{M}'’-]*").unwrap());

/// JS `[\p{L}\p{N}\p{M}]` under the `iu` flags. With `i`, a character
/// belongs to a class when anything in its simple case-folding orbit does
/// (U+0345 COMBINING GREEK YPOGEGRAMMENI folds to the letter ι, for
/// example); the `regex` crate case-closes classes the same way.
static WORD_CHAR_LNM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\A[\p{L}\p{N}\p{M}]\z").unwrap());

pub(crate) fn is_word_lnm(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    WORD_CHAR_LNM.is_match(c.encode_utf8(&mut [0; 4]))
}

/// The words of a text: letters and digits, with marks, apostrophes and
/// hyphens inside a word.
pub fn words(text: &str) -> Vec<String> {
    WORD.find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Builds the core of a JS whole-word pattern: the literal text, matched
/// case-insensitively, with every run of white space matching any run of
/// white space. `None` if the pattern is too big for `regex`.
///
/// Compiled patterns are cached by text: saved corrections and snippets
/// rarely change, so each is compiled once per run, not once per dictation.
pub(crate) fn literal_core(text: &str) -> Option<Regex> {
    static CACHE: LazyLock<Mutex<HashMap<String, Option<Regex>>>> = LazyLock::new(Default::default);
    const CACHE_MAX: usize = 4096;
    if let Some(hit) = CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(text)
    {
        return hit.clone();
    }
    let re = build_literal_core(text);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= CACHE_MAX {
        cache.clear();
    }
    cache.insert(text.to_string(), re.clone());
    re
}

fn build_literal_core(text: &str) -> Option<Regex> {
    let mut pat = String::from("(?i)(?:");
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                pat.push_str(JS_SPACE_CLASS);
                pat.push('+');
            }
            in_space = true;
        } else {
            pat.push_str(&regex::escape(c.encode_utf8(&mut [0; 4])));
            in_space = false;
        }
    }
    pat.push(')');
    Regex::new(&pat).ok()
}

/// Emulates JS
/// `text.replace(new RegExp('(^|[^W])' + core + '[T]?(?=$|[^W])', 'giu'), (_m, pre) => pre + replacement)`
/// where `W` is the word-character class (`is_word`) and `T` the optional
/// `trailing` characters. Rust's `regex` has no look-around, so the scan,
/// the prefix alternation, the optional trailing character and the
/// look-ahead are done here, with JS's match order and its rule for empty
/// matches.
pub(crate) fn replace_bounded(
    text: &str,
    core: &Regex,
    is_word: fn(char) -> bool,
    trailing: &[char],
    replacement: &str,
) -> String {
    // Every JS match contains a core match; most rules never occur.
    if !core.is_match(text) {
        return text.to_string();
    }
    let next_char = |i: usize| text[i..].chars().next();
    let boundary_after = |i: usize| next_char(i).is_none_or(|c| !is_word(c));
    // End of the core match starting exactly at `s`. Starts are asked for in
    // increasing order, so the leftmost match found from an earlier start is
    // reused until `s` passes it: no match starts before it.
    type Hit = Option<(usize, usize)>; // (start, end) of the leftmost core match
    let found: Cell<Option<(usize, Hit)>> = Cell::new(None);
    let core_at = |s: usize| -> Option<usize> {
        let hit = match found.get() {
            Some((from, hit)) if from <= s && hit.is_none_or(|(start, _)| start >= s) => hit,
            _ => {
                let hit = core.find_at(text, s).map(|m| (m.start(), m.end()));
                found.set(Some((s, hit)));
                hit
            }
        };
        hit.filter(|&(start, _)| start == s).map(|(_, end)| end)
    };
    // Core (and optional trailing char) starting at `s`, then the look-ahead.
    let tail_at = |s: usize| -> Option<usize> {
        let e = core_at(s)?;
        if let Some(c) = next_char(e).filter(|c| trailing.contains(c)) {
            let e2 = e + c.len_utf8();
            if boundary_after(e2) {
                return Some(e2);
            }
        }
        boundary_after(e).then_some(e)
    };
    // A match starting at `pos`: (end of the `pre` group, end of the match).
    let match_at = |pos: usize| -> Option<(usize, usize)> {
        if pos == 0
            && let Some(e) = tail_at(0)
        {
            return Some((0, e));
        }
        let c = next_char(pos).filter(|&c| !is_word(c))?;
        let s = pos + c.len_utf8();
        tail_at(s).map(|e| (s, e))
    };

    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut pos = 0;
    loop {
        let found = match_at(pos);
        if let Some((pre_end, end)) = found {
            out.push_str(&text[copied..pre_end]);
            out.push_str(replacement);
            copied = end;
            if end > pos {
                pos = end;
                continue;
            }
        }
        // No match here, or an empty one: move on by one code point.
        match next_char(pos) {
            Some(c) => pos += c.len_utf8(),
            None => break,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Compares the text Vocalis wrote with the text the person fixed it to and
/// returns the word replacements worth remembering. Pure insertions and
/// deletions are ignored (those are edits of content, not corrections of
/// recognition), and so are long rewrites.
pub fn learn_corrections(before: &str, after: &str) -> Vec<Correction> {
    let a = words(before);
    let b = words(after);
    if a.is_empty() || b.is_empty() || a.len() > MAX_WORDS || b.len() > MAX_WORDS {
        return Vec::new();
    }
    let (n, m) = (a.len(), b.len());
    // Longest-common-subsequence table (JS compared `norm(x) === norm(y) &&
    // x === y`, which is plain equality).
    let w = m + 1;
    let mut t = vec![0u16; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * w + j] = if a[i] == b[j] {
                t[(i + 1) * w + j + 1] + 1
            } else {
                t[(i + 1) * w + j].max(t[i * w + j + 1])
            };
        }
    }

    struct Hunk<'a> {
        del: Vec<&'a str>,
        ins: Vec<&'a str>,
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut cur: Option<Hunk> = None;
    fn flush<'a>(cur: &mut Option<Hunk<'a>>, hunks: &mut Vec<Hunk<'a>>) {
        if let Some(h) = cur.take()
            && !h.del.is_empty()
            && !h.ins.is_empty()
        {
            hunks.push(h);
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            flush(&mut cur, &mut hunks);
            i += 1;
            j += 1;
        } else if j < m && (i == n || t[i * w + j + 1] >= t[(i + 1) * w + j]) {
            cur.get_or_insert_with(|| Hunk {
                del: Vec::new(),
                ins: Vec::new(),
            })
            .ins
            .push(&b[j]);
            j += 1;
        } else {
            cur.get_or_insert_with(|| Hunk {
                del: Vec::new(),
                ins: Vec::new(),
            })
            .del
            .push(&a[i]);
            i += 1;
        }
    }
    flush(&mut cur, &mut hunks);

    let mut out: Vec<Correction> = Vec::new();
    for h in hunks {
        if h.del.len() > MAX_FROM_WORDS || h.ins.len() > MAX_TO_WORDS {
            continue;
        }
        let from = h.del.join(" ");
        let to = h.ins.join(" ");
        if from == to || js_len(&from) < 2 {
            continue;
        }
        let key = js_lower(&from);
        if !out.iter().any(|c| js_lower(&c.from) == key) {
            out.push(Correction { from, to });
        }
    }
    out
}

/// How many words corrected-to are remembered for dictionary suggestions.
pub const MAX_WORD_FIXES: usize = 200;
/// A word corrected-to this often is suggested for the dictionary (the
/// Dictionary page uses the same number).
#[cfg(test)]
pub const SUGGEST_AFTER: u32 = 2;

/// Whether a word a dictation was corrected to is worth suggesting for the
/// dictionary: one word that looks like a name, brand or term (a capital
/// letter, a digit or a non-Latin letter), not plain lower-case English
/// that recognition already knows.
pub fn dictionary_worthy(word: &str) -> bool {
    let n = word.chars().count();
    if !(2..=40).contains(&n)
        || !word
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '\'' | '.' | '’'))
        || !word.chars().next().is_some_and(char::is_alphanumeric)
    {
        return false;
    }
    word.chars()
        .any(|c| c.is_uppercase() || c.is_ascii_digit() || (c.is_alphabetic() && !c.is_ascii()))
}

/// Counts the words in `learned` (corrections from one edit) that are worth
/// a dictionary suggestion. A word already in the dictionary, or one the
/// person said no to, is left out. Newest first, at most [`MAX_WORD_FIXES`].
pub fn note_word_fixes(
    fixes: &[WordFix],
    learned: &[Correction],
    dictionary: &[String],
    dismissed: &[String],
) -> Vec<WordFix> {
    let known = |w: &str| {
        let k = w.to_lowercase();
        dictionary
            .iter()
            .chain(dismissed)
            .any(|d| d.to_lowercase() == k)
    };
    let mut out: Vec<WordFix> = fixes.to_vec();
    let mut counted: Vec<&str> = Vec::new();
    for c in learned {
        let word = js_trim(&c.to);
        let from = js_trim(&c.from);
        // "the" -> "The" at the start of a sentence is not a new word.
        let sentence_case = {
            let mut ch = word.chars();
            ch.next().is_some_and(char::is_uppercase)
                && ch.as_str() == ch.as_str().to_lowercase()
                && from.to_lowercase() == word.to_lowercase()
        };
        if sentence_case || !dictionary_worthy(word) || known(word) || counted.contains(&word) {
            continue;
        }
        counted.push(word);
        let seen = match out.iter().position(|f| f.word == word) {
            Some(i) => out.remove(i).seen.saturating_add(1),
            None => 1,
        };
        out.insert(
            0,
            WordFix {
                word: word.to_string(),
                from: from.to_string(),
                seen,
            },
        );
    }
    out.retain(|f| !known(&f.word));
    out.truncate(MAX_WORD_FIXES);
    out
}

/// The words to suggest for the dictionary, newest first. The Dictionary
/// page picks them the same way from `wordFixes`.
#[cfg(test)]
pub fn word_suggestions(fixes: &[WordFix]) -> Vec<&WordFix> {
    fixes.iter().filter(|f| f.seen >= SUGGEST_AFTER).collect()
}

/// Applies remembered corrections as whole-word, case-insensitive
/// replacements. Longer phrases go first, so "Maria Lopez" wins over "Maria".
pub fn apply_corrections(text: &str, corrections: &[Correction]) -> String {
    let mut list: Vec<&Correction> = corrections
        .iter()
        .filter(|c| !c.from.is_empty() && !c.to.is_empty())
        .collect();
    // JS: stable sort by `y.from.length - x.from.length` (UTF-16 units).
    list.sort_by_key(|c| std::cmp::Reverse(js_len(&c.from)));
    let mut out = text.to_string();
    for c in list {
        let Some(core) = literal_core(js_trim(&c.from)) else {
            continue;
        };
        out = replace_bounded(&out, &core, is_word_lnm, &[], &c.to);
    }
    out
}

/// Merges new corrections into the saved list; newer ones win, newest first.
/// A correction that undoes another ("a -> b", then "b -> a") cancels it.
/// At most `max` are kept (the JS default was 300).
pub fn merge_corrections(
    existing: &[Correction],
    learned: &[Correction],
    max: usize,
) -> Vec<Correction> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<Option<Correction>> = Vec::new();
    for c in learned.iter().chain(existing) {
        if let Entry::Vacant(slot) = index.entry(js_lower(&c.from)) {
            slot.insert(entries.len());
            entries.push(Some(Correction {
                from: c.from.clone(),
                to: c.to.clone(),
            }));
        }
    }
    for c in learned {
        let k = js_lower(&c.to);
        if let Some(&at) = index.get(&k)
            && entries[at]
                .as_ref()
                .is_some_and(|back| js_lower(&back.to) == js_lower(&c.from))
        {
            entries[at] = None;
            index.remove(&k);
        }
    }
    entries.into_iter().flatten().take(max).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn c(from: &str, to: &str) -> Correction {
        Correction {
            from: from.into(),
            to: to.into(),
        }
    }

    // ---------- dictionary suggestions ----------
    fn fixes(list: &[(&str, &str)]) -> Vec<Correction> {
        list.iter().map(|(f, t)| c(f, t)).collect()
    }

    #[test]
    fn only_names_brands_and_terms_are_worth_suggesting() {
        for w in [
            "Zentrix",
            "iPhone",
            "GPT4",
            "Mariana",
            "ঢাকা",
            "O'Neill",
            "Wi-Fi",
        ] {
            assert!(dictionary_worthy(w), "{w}");
        }
        for w in [
            "dinner",
            "the",
            "a",
            "two words",
            "Hello!",
            "-Dash",
            &"Z".repeat(41),
        ] {
            assert!(!dictionary_worthy(w), "{w}");
        }
    }

    #[test]
    fn a_word_corrected_to_twice_is_suggested() {
        let one = note_word_fixes(&[], &fixes(&[("sent ricks", "Zentrix")]), &[], &[]);
        assert!(word_suggestions(&one).is_empty(), "once is not enough");
        let two = note_word_fixes(&one, &fixes(&[("zen tricks", "Zentrix")]), &[], &[]);
        let s = word_suggestions(&two);
        assert_eq!(s.len(), 1);
        assert_eq!(
            (s[0].word.as_str(), s[0].from.as_str(), s[0].seen),
            ("Zentrix", "zen tricks", 2)
        );
    }

    #[test]
    fn one_edit_counts_a_word_once() {
        let f = note_word_fixes(
            &[],
            &fixes(&[("sent", "Zentrix"), ("zen", "Zentrix")]),
            &[],
            &[],
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].seen, 1);
    }

    #[test]
    fn common_words_and_sentence_starts_are_not_counted() {
        let f = note_word_fixes(
            &[],
            &fixes(&[("dinar", "dinner"), ("the", "The"), ("iphone", "iPhone")]),
            &[],
            &[],
        );
        let words: Vec<_> = f.iter().map(|x| x.word.as_str()).collect();
        assert_eq!(words, ["iPhone"]);
    }

    #[test]
    fn words_in_the_dictionary_or_said_no_to_are_left_out() {
        let prev = note_word_fixes(
            &[],
            &fixes(&[("a b", "Zentrix"), ("c", "Qorvane")]),
            &[],
            &[],
        );
        let dict = vec!["zentrix".to_string()];
        let no = vec!["Qorvane".to_string()];
        let f = note_word_fixes(
            &prev,
            &fixes(&[("a b", "Zentrix"), ("c", "Qorvane")]),
            &dict,
            &no,
        );
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn at_most_two_hundred_words_are_remembered_newest_first() {
        let mut f = Vec::new();
        for i in 0..210 {
            f = note_word_fixes(&f, &fixes(&[("x y", &format!("Word{i}"))]), &[], &[]);
        }
        assert_eq!(f.len(), MAX_WORD_FIXES);
        assert_eq!(f[0].word, "Word209");
    }

    // ---------- learning from fixes ----------
    #[test]
    fn learns_a_shortened_name() {
        assert_eq!(
            learn_corrections("My name is Maria Lopez.", "My name is Mariana Lopez."),
            vec![c("Maria", "Mariana")]
        );
    }

    #[test]
    fn learns_bengali_word_fix_and_multi_word_fix() {
        let l = learn_corrections(
            "আমি কাল ঢাকা জাবো। Send it to John Smit please",
            "আমি কাল ঢাকা যাবো। Send it to Jon Smith please",
        );
        assert_eq!(l, vec![c("জাবো", "যাবো"), c("John Smit", "Jon Smith")]);
    }

    #[test]
    fn ignores_punctuation_only_edits_pure_additions_and_deletions() {
        assert_eq!(learn_corrections("Hello world", "Hello, world!"), vec![]);
        assert_eq!(learn_corrections("Hello world", "Hello big world"), vec![]);
        assert_eq!(learn_corrections("Hello big world", "Hello world"), vec![]);
        assert_eq!(learn_corrections("", "x"), vec![]);
    }

    #[test]
    fn ignores_long_rewrites() {
        let l = learn_corrections(
            "the quick brown fox jumps over the lazy dog",
            "a completely different sentence written by hand here today",
        );
        assert_eq!(l, vec![]);
    }

    #[test]
    fn learns_case_changes_of_brand_names() {
        assert_eq!(
            learn_corrections("I use iphone daily", "I use iPhone daily"),
            vec![c("iphone", "iPhone")]
        );
    }

    #[test]
    fn very_long_texts_are_skipped_not_slow() {
        let big = "word ".repeat(5000);
        let t = std::time::Instant::now();
        assert_eq!(learn_corrections(&big, &(big.clone() + " x")), vec![]);
        assert!(t.elapsed().as_millis() < 200);
        // The largest accepted size is still quick.
        let a = "alpha bravo ".repeat(300);
        let b = "alpha charlie ".repeat(300);
        let t = std::time::Instant::now();
        assert_eq!(learn_corrections(&a, &b), vec![c("bravo", "charlie")]);
        assert!(t.elapsed().as_millis() < 500);
    }

    // ---------- applying ----------
    #[test]
    fn applies_corrections_as_whole_words_case_insensitively() {
        let l = [c("Maria", "Mariana")];
        assert_eq!(
            apply_corrections("maria said hi to Maria.", &l),
            "Mariana said hi to Mariana."
        );
        assert_eq!(
            apply_corrections("Mariana is here", &l),
            "Mariana is here",
            "never touches the corrected form"
        );
        assert_eq!(
            apply_corrections("Mariaa", &l),
            "Mariaa",
            "no partial words"
        );
    }

    #[test]
    fn longer_phrases_win_and_bengali_boundaries_hold() {
        let l = [c("জাবো", "যাবো"), c("ঢাকা জাবো", "ঢাকায় যাবো")];
        assert_eq!(apply_corrections("আমি ঢাকা জাবো।", &l), "আমি ঢাকায় যাবো।");
        // Bengali vowel signs are part of the word: "জাবোনা" must not change.
        assert_eq!(apply_corrections("জাবোনা", &l), "জাবোনা");
    }

    #[test]
    fn regex_characters_in_corrections_are_literal() {
        assert_eq!(
            apply_corrections("use c++ now", &[c("c++", "C++")]),
            "use C++ now"
        );
        assert_eq!(
            apply_corrections("a.b and axb", &[c("a.b", "Z")]),
            "Z and axb"
        );
    }

    #[test]
    fn white_space_only_from_matches_like_js() {
        // JS builds an empty pattern here; it matches at the start and after
        // each non-word character that is followed by a non-word character.
        assert_eq!(apply_corrections("", &[c(" ", "X")]), "X");
        assert_eq!(apply_corrections("a  b", &[c(" ", "X")]), "a X b");
        assert_eq!(apply_corrections(" a", &[c(" ", "X")]), "X a");
    }

    #[test]
    fn merge_newest_wins_undo_cancels_size_capped() {
        let m = merge_corrections(&[], &[c("Maria", "Mariana")], 300);
        let m = merge_corrections(&m, &[c("maria", "Mariya")], 300);
        assert_eq!(m, vec![c("maria", "Mariya")]);
        let m = merge_corrections(&[c("Maria", "Mariana")], &[c("Mariana", "Maria")], 300);
        assert_eq!(m, vec![c("Mariana", "Maria")]);
        let many: Vec<Correction> = (0..400)
            .map(|i| c(&format!("w{i}"), &format!("x{i}")))
            .collect();
        assert_eq!(merge_corrections(&many, &[], 300).len(), 300);
    }

    #[test]
    fn words_split_like_js() {
        assert_eq!(
            words("it's a well-known ‘fact’, ok? আমি।"),
            vec!["it's", "a", "well-known", "fact’", "ok", "আমি"]
        );
        assert!(words("").is_empty());
    }

    // ---------- golden fixture (scripts/golden-rust.js) ----------
    fn corrections(v: &serde_json::Value) -> Vec<Correction> {
        serde_json::from_value(v.clone()).expect("corrections")
    }

    #[test]
    fn golden_memory() {
        use crate::lang::tests::{Mismatches, golden, str_of, strings};
        let mut m = Mismatches::default();
        for (i, k) in golden("words").iter().enumerate() {
            m.check(
                "words",
                i,
                &k["in"],
                words(str_of(&k["in"])),
                strings(&k["out"]),
            );
        }
        for (i, k) in golden("learnCorrections").iter().enumerate() {
            let got = learn_corrections(str_of(&k["before"]), str_of(&k["after"]));
            m.check("learnCorrections", i, k, got, corrections(&k["out"]));
        }
        for (i, k) in golden("applyCorrections").iter().enumerate() {
            let got = apply_corrections(str_of(&k["text"]), &corrections(&k["corrections"]));
            m.check("applyCorrections", i, k, got, str_of(&k["out"]).to_string());
        }
        for (i, k) in golden("mergeCorrections").iter().enumerate() {
            let max = k["max"].as_u64().unwrap() as usize;
            let got = merge_corrections(
                &corrections(&k["existing"]),
                &corrections(&k["learned"]),
                max,
            );
            m.check("mergeCorrections", i, k, got, corrections(&k["out"]));
        }
        m.finish();
    }

    // ---------- fuzz (fixed seed, like test/fuzz.test.js) ----------
    pub(crate) struct Rng(pub(crate) u32);
    impl Rng {
        pub(crate) fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(1103515245).wrapping_add(12345);
            self.0 as f64 / 4294967296.0
        }
        pub(crate) fn pick<'a, T>(&mut self, a: &'a [T]) -> &'a T {
            &a[(self.next() * a.len() as f64) as usize]
        }
        pub(crate) fn str(&mut self, max: usize) -> String {
            const ALPHABET: &[&str] = &[
                "a",
                "Z",
                " ",
                "\n",
                "\r",
                "\t",
                ".",
                "<",
                ">",
                "/",
                "\\",
                "\"",
                "'",
                "$",
                "&",
                "(",
                ")",
                "[",
                "*",
                "+",
                "?",
                "|",
                "^",
                "{",
                "আ",
                "ি",
                "্",
                "।",
                "म",
                "ं",
                "ж",
                "日",
                "😀",
                "\u{200D}",
                "\u{FEFF}",
                "\u{0}",
                "transcript",
                "selected_text",
                "instruction",
                "＜",
                "＞",
            ];
            let n = (self.next() * max as f64) as usize;
            (0..n).map(|_| *self.pick(ALPHABET)).collect()
        }
    }

    #[test]
    fn text_helpers_never_panic_on_hostile_strings() {
        let mut r = Rng(20261210);
        for _ in 0..3000 {
            let a = r.str(80);
            let b = r.str(80);
            let from = Some(r.str(10))
                .filter(|s| !s.is_empty())
                .unwrap_or("x".into());
            let to = Some(r.str(10))
                .filter(|s| !s.is_empty())
                .unwrap_or("y".into());
            apply_corrections(&a, &[Correction { from, to }]);
            learn_corrections(&a, &b);
            words(&a);
        }
    }

    #[test]
    fn applying_corrections_twice_changes_nothing_more() {
        let mut r = Rng(20261210);
        for _ in 0..1000 {
            let from = *r.pick(&["Maria", "jabo", "ঢাকা", "c++", "a.b"]);
            let to = *r.pick(&["Mariana", "যাবো", "ঢাকায়", "C++", "A.B"]);
            if js_lower(to).contains(&js_lower(from)) {
                continue;
            }
            let text = format!("{} {} {}", r.str(40), from, r.str(40));
            let once = apply_corrections(&text, &[c(from, to)]);
            assert_eq!(apply_corrections(&once, &[c(from, to)]), once);
        }
    }

    #[test]
    fn merge_keeps_at_most_one_rule_per_phrase() {
        let mut r = Rng(20261210);
        let mut list: Vec<Correction> = Vec::new();
        for _ in 0..500 {
            let from = format!("{}{}", r.pick(&["a", "B", "c", "d"]), r.pick(&["", "x"]));
            let to = Some(r.str(5))
                .filter(|s| !s.is_empty())
                .unwrap_or("z".into());
            list = merge_corrections(&list, &[Correction { from, to }], 300);
        }
        let mut keys: Vec<String> = list.iter().map(|c| js_lower(&c.from)).collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }
}
