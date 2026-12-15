//! Variables inside snippets: `{date}`, `{time}`, `{clipboard}`, `{cursor}`.
//!
//! They are filled in on this PC, after the snippet phrase was replaced and
//! right before the text is typed. Nothing here talks to the network: the
//! clipboard text goes into the typed text and nowhere else.
//!
//! Only text that comes from a snippet is expanded. Words the person
//! dictated, and the clipboard text itself, are never searched for variables,
//! so `{date}` spoken in a sentence stays as it is and a clipboard that holds
//! `{clipboard}` cannot grow.
//!
//! `{cursor}` is carried to the typing layer as one private-use character
//! (`CURSOR_MARK`). Private-use characters in anything outside a snippet are
//! dropped first, so the mark can only come from a snippet.

use std::sync::LazyLock;

use regex::Regex;

use crate::prompts::apply_snippets;
use crate::types::Snippet;

/// Where the cursor goes after the text is typed.
pub const CURSOR_MARK: char = '\u{E000}';
/// One placeholder per snippet that has variables: SLOT_BASE + its number.
const SLOT_BASE: u32 = 0xE100;
const SLOTS: usize = 0x100;
/// Private-use characters Vocalis reserves for its own marks.
const RESERVED: std::ops::RangeInclusive<char> = '\u{E000}'..='\u{E3FF}';
/// Variables expanded in one snippet; a longer chain is left as typed.
const MAX_VARIABLES: usize = 20;
/// Longest clipboard text that goes in (characters).
const MAX_CLIPBOARD: usize = 2000;

// ---------------------------------------------------------------- the clock

/// Local date and time, to the minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub year: u16,
    /// 1 to 12
    pub month: u8,
    pub day: u8,
    /// 0 to 23
    pub hour: u8,
    pub minute: u8,
}

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

// kernel32 is always linked; declaring this one call avoids a feature flag.
unsafe extern "system" {
    fn GetLocalTime(time: *mut SystemTime);
}

impl Clock {
    pub fn now() -> Clock {
        let mut t = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            millis: 0,
        };
        // SAFETY: GetLocalTime only fills the struct it is given.
        unsafe { GetLocalTime(&mut t) };
        Clock {
            year: t.year,
            month: t.month.clamp(1, 12) as u8,
            day: t.day.clamp(1, 31) as u8,
            hour: t.hour.min(23) as u8,
            minute: t.minute.min(59) as u8,
        }
    }

    /// "15 December 2026", or "১৫ ডিসেম্বর ২০২৬".
    pub fn date(&self, bangla: bool) -> String {
        const EN: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        const BN: [&str; 12] = [
            "জানুয়ারি",
            "ফেব্রুয়ারি",
            "মার্চ",
            "এপ্রিল",
            "মে",
            "জুন",
            "জুলাই",
            "আগস্ট",
            "সেপ্টেম্বর",
            "অক্টোবর",
            "নভেম্বর",
            "ডিসেম্বর",
        ];
        let m = (self.month.clamp(1, 12) - 1) as usize;
        let text = format!(
            "{} {} {}",
            self.day,
            if bangla { BN[m] } else { EN[m] },
            self.year
        );
        if bangla { bangla_digits(&text) } else { text }
    }

    /// "3:07 PM", or "বিকাল ৩:০৭".
    pub fn time(&self, bangla: bool) -> String {
        let h12 = match self.hour % 12 {
            0 => 12,
            h => h,
        };
        if !bangla {
            let half = if self.hour < 12 { "AM" } else { "PM" };
            return format!("{h12}:{:02} {half}", self.minute);
        }
        let period = match self.hour {
            4..=5 => "ভোর",
            6..=11 => "সকাল",
            12..=14 => "দুপুর",
            15..=16 => "বিকাল",
            17..=18 => "সন্ধ্যা",
            _ => "রাত",
        };
        bangla_digits(&format!("{period} {h12}:{:02}", self.minute))
    }
}

fn bangla_digits(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0x09E6 + (c as u32 - '0' as u32)).unwrap_or(c),
            c => c,
        })
        .collect()
}

// ---------------------------------------------------------------- expansion

/// What the variables stand for right now.
pub struct Vars {
    pub clock: Clock,
    pub bangla: bool,
    pub clipboard: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Var {
    Date,
    Time,
    Clipboard,
    Cursor,
}

/// The variable written at the start of `s` (which starts with `{`) and the
/// length of its text, braces included. Names are not case sensitive.
fn var_at(s: &str) -> Option<(Var, usize)> {
    // The longest name is 9 letters; `}` is ASCII, so `end` is a boundary.
    let end = s.bytes().take(11).position(|b| b == b'}')?;
    if !s.starts_with('{') || end < 2 {
        return None;
    }
    let var = match s[1..end].to_ascii_lowercase().as_str() {
        "date" => Var::Date,
        "time" => Var::Time,
        "clipboard" => Var::Clipboard,
        "cursor" => Var::Cursor,
        _ => return None,
    };
    Some((var, end + 1))
}

/// True if `text` holds a variable, or an escaped one (`{{date}}`).
pub fn has_variable(text: &str) -> bool {
    text.match_indices('{')
        .any(|(i, _)| var_at(&text[i..]).is_some())
}

fn strip_reserved(s: &str) -> String {
    if s.chars().any(|c| RESERVED.contains(&c)) {
        s.chars().filter(|c| !RESERVED.contains(c)).collect()
    } else {
        s.to_string()
    }
}

/// The clipboard as it goes into text: no reserved characters, no trailing
/// line breaks (a copied line usually carries one), at most `MAX_CLIPBOARD`.
fn clean_clipboard(s: &str) -> String {
    strip_reserved(s)
        .trim_end_matches(['\r', '\n'])
        .chars()
        .take(MAX_CLIPBOARD)
        .collect()
}

/// A snippet's text with `fill` called for every variable in it, and its
/// answer put in their place. `{{date}}` stays `{date}`.
fn render(template: &str, mut fill: impl FnMut(Var) -> String) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut used = 0;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // `{{name}}` is the way to type a variable's name as it is.
        if let Some(inner) = rest.strip_prefix('{')
            && let Some((_, len)) = var_at(inner)
            && inner[len..].starts_with('}')
        {
            out.push_str(&inner[..len]);
            rest = &inner[len + 1..];
            continue;
        }
        match var_at(rest) {
            Some((var, len)) if used < MAX_VARIABLES => {
                used += 1;
                out.push_str(&fill(var));
                rest = &rest[len..];
            }
            _ => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn expand(template: &str, vars: &Vars) -> String {
    render(template, |var| match var {
        Var::Date => vars.clock.date(vars.bangla),
        Var::Time => vars.clock.time(vars.bangla),
        Var::Clipboard => clean_clipboard(&vars.clipboard),
        Var::Cursor => CURSOR_MARK.to_string(),
    })
}

/// True if saying one of the snippet phrases found in `text` would need the
/// clipboard, so the caller reads it only then.
pub fn needs_clipboard(text: &str, snippets: &[Snippet]) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let said = norm(text);
    snippets.iter().any(|s| {
        let trig = norm(&s.trigger);
        if trig.is_empty() || !said.contains(&trig) {
            return false;
        }
        let mut hit = false;
        render(&s.text, |v| {
            hit |= v == Var::Clipboard;
            String::new()
        });
        hit
    })
}

/// `apply_snippets`, with the variables of the snippets that were said filled
/// in. Text without variables comes out exactly as `apply_snippets` gives it.
pub fn apply_snippets_with_vars(text: &str, snippets: &[Snippet], vars: &Vars) -> String {
    let mut table: Vec<&str> = Vec::new();
    let list: Vec<Snippet> = snippets
        .iter()
        .map(|s| {
            let slot = (table.len() < SLOTS && has_variable(&s.text))
                .then(|| char::from_u32(SLOT_BASE + table.len() as u32))
                .flatten();
            Snippet {
                trigger: s.trigger.clone(),
                text: match slot {
                    Some(c) => {
                        table.push(&s.text);
                        c.to_string()
                    }
                    None => strip_reserved(&s.text),
                },
            }
        })
        .collect();
    let replaced = apply_snippets(&strip_reserved(text), &list);
    if table.is_empty() {
        return replaced;
    }
    let mut cache: Vec<Option<String>> = vec![None; table.len()];
    let mut out = String::with_capacity(replaced.len());
    let mut cursor_seen = false;
    let mut put = |s: &str, out: &mut String| {
        for c in s.chars() {
            if c == CURSOR_MARK {
                // One cursor spot per dictation: the first.
                if cursor_seen {
                    continue;
                }
                cursor_seen = true;
            }
            out.push(c);
        }
    };
    for c in replaced.chars() {
        let slot = (c as u32)
            .checked_sub(SLOT_BASE)
            .map(|n| n as usize)
            .filter(|&n| n < table.len());
        match slot {
            Some(n) => {
                let t = cache[n].get_or_insert_with(|| expand(table[n], vars));
                put(t, &mut out);
            }
            None => put(c.encode_utf8(&mut [0; 4]), &mut out),
        }
    }
    out
}

// ---------------------------------------------------------------- the cursor

/// Text with the cursor mark taken out, and how many times the Left arrow
/// must be pressed to bring the cursor from the end of that text to the mark.
pub fn split_cursor(text: &str) -> (String, usize) {
    let Some(i) = text.find(CURSOR_MARK) else {
        return (text.to_string(), 0);
    };
    let before = &text[..i];
    let after = text[i + CURSOR_MARK.len_utf8()..].replace(CURSOR_MARK, "");
    (format!("{before}{after}"), caret_steps(&after))
}

/// The text without any cursor mark, for history and for pasting again.
pub fn plain(text: &str) -> String {
    split_cursor(text).0
}

static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{M}$").unwrap());

/// Joiners that make the next character part of the same visible letter.
const VIRAMAS: [char; 10] = [
    '\u{094D}', '\u{09CD}', '\u{0A4D}', '\u{0ACD}', '\u{0B4D}', '\u{0BCD}', '\u{0C4D}', '\u{0CCD}',
    '\u{0D4D}', '\u{0DCA}',
];

/// Key presses the Left arrow needs to cross `text`: one per visible letter,
/// so a Bangla conjunct (ক্ষ), a letter with its vowel sign (কি), an emoji
/// with a skin tone and a line break each count once.
pub fn caret_steps(text: &str) -> usize {
    let mut steps = 0;
    let mut joined = false; // the previous character asks for the next one
    for c in text.replace("\r\n", "\n").chars() {
        let is_mark = !c.is_ascii()
            && (MARK.is_match(c.encode_utf8(&mut [0; 4]))
                || matches!(c, '\u{200C}' | '\u{200D}' | '\u{1F3FB}'..='\u{1F3FF}'));
        if !(is_mark || joined) {
            steps += 1;
        }
        joined = VIRAMAS.contains(&c) || c == '\u{200D}';
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::tests::Rng;

    fn clock() -> Clock {
        Clock {
            year: 2026,
            month: 12,
            day: 5,
            hour: 15,
            minute: 7,
        }
    }

    fn vars(clip: &str, bangla: bool) -> Vars {
        Vars {
            clock: clock(),
            bangla,
            clipboard: clip.into(),
        }
    }

    fn sn(trigger: &str, text: &str) -> Snippet {
        Snippet {
            trigger: trigger.into(),
            text: text.into(),
        }
    }

    fn run(text: &str, snippets: &[Snippet], clip: &str) -> String {
        apply_snippets_with_vars(text, snippets, &vars(clip, false)).replace(CURSOR_MARK, "|")
    }

    #[test]
    fn date_and_time_read_well_in_both_languages() {
        let c = clock();
        assert_eq!(c.date(false), "5 December 2026");
        assert_eq!(c.date(true), "৫ ডিসেম্বর ২০২৬");
        assert_eq!(c.time(false), "3:07 PM");
        assert_eq!(c.time(true), "বিকাল ৩:০৭");
        let at = |hour, minute| Clock { hour, minute, ..c };
        assert_eq!(at(0, 5).time(false), "12:05 AM");
        assert_eq!(at(12, 0).time(false), "12:00 PM");
        assert_eq!(at(23, 59).time(false), "11:59 PM");
        assert_eq!(at(0, 5).time(true), "রাত ১২:০৫");
        assert_eq!(at(5, 30).time(true), "ভোর ৫:৩০");
        assert_eq!(at(9, 0).time(true), "সকাল ৯:০০");
        assert_eq!(at(13, 10).time(true), "দুপুর ১:১০");
        assert_eq!(at(17, 45).time(true), "সন্ধ্যা ৫:৪৫");
        assert_eq!(at(21, 0).time(true), "রাত ৯:০০");
    }

    #[test]
    fn the_real_clock_gives_a_sane_date() {
        let c = Clock::now();
        assert!((2024..2200).contains(&c.year), "{c:?}");
        assert!((1..=12).contains(&c.month) && (1..=31).contains(&c.day));
        assert!(c.hour < 24 && c.minute < 60);
    }

    #[test]
    fn variables_are_filled_in_after_the_phrase_is_replaced() {
        let s = [sn("sign off", "Regards,\nMaria. Sent {date} at {time}")];
        assert_eq!(
            run("Thanks. Sign off", &s, ""),
            "Thanks. Regards,\nMaria. Sent 5 December 2026 at 3:07 PM"
        );
        let got = apply_snippets_with_vars("sign off", &s, &vars("", true));
        assert_eq!(got, "Regards,\nMaria. Sent ৫ ডিসেম্বর ২০২৬ at বিকাল ৩:০৭");
    }

    #[test]
    fn names_are_not_case_sensitive_and_unknown_ones_stay() {
        let s = [sn("x", "{DATE} {Time} {name} {} {date")];
        assert_eq!(run("x", &s, ""), "5 December 2026 3:07 PM {name} {} {date");
    }

    #[test]
    fn double_braces_type_the_name_itself() {
        let s = [sn("x", "use {{date}} and {{clipboard}} but {date}")];
        assert_eq!(
            run("x", &s, ""),
            "use {date} and {clipboard} but 5 December 2026"
        );
        // Not a variable, so the braces stay as they are.
        let s = [sn("x", "{{nope}} {{{date}}}")];
        assert_eq!(run("x", &s, ""), "{{nope}} {{date}}");
    }

    #[test]
    fn words_that_were_dictated_are_never_expanded() {
        let s = [sn("sign off", "{date}")];
        assert_eq!(
            run("print {date} and {clipboard} {cursor}", &s, "secret"),
            "print {date} and {clipboard} {cursor}"
        );
    }

    #[test]
    fn clipboard_goes_in_once_and_is_not_searched_for_variables() {
        let s = [sn("paste it", "Link: {clipboard}!")];
        assert_eq!(
            run("paste it", &s, "{date} {clipboard} {cursor}\r\n"),
            "Link: {date} {clipboard} {cursor}!"
        );
        // Not even by another snippet.
        let s = [
            sn("paste it", "[{clipboard}]"),
            sn("email", "me@example.com"),
        ];
        assert_eq!(run("paste it", &s, "email"), "[email]");
    }

    #[test]
    fn clipboard_is_cleaned_and_bounded() {
        let s = [sn("p", "{clipboard}")];
        let hostile = format!("a{CURSOR_MARK}b\u{E100}c{}", "z".repeat(5000));
        let got = run("p", &s, &hostile);
        assert!(got.starts_with("abc"), "reserved characters are dropped");
        assert_eq!(got.chars().count(), 2000);
        assert_eq!(run("p", &s, ""), "");
        // Many copies cannot make the text grow without limit.
        let s = [sn("p", &"{clipboard}".repeat(500))];
        let got = run("p", &s, &"y".repeat(2000));
        assert_eq!(got.chars().count(), MAX_VARIABLES * 2000 + (500 - 20) * 11);
    }

    #[test]
    fn the_cursor_mark_comes_only_from_a_snippet_and_only_once() {
        let s = [
            sn("brackets", "({cursor})"),
            sn("two", "{cursor}a{cursor}b"),
        ];
        assert_eq!(run("brackets", &s, ""), "(|)");
        assert_eq!(run("two", &s, ""), "|ab");
        assert_eq!(run("brackets then two", &s, ""), "(|) then ab");
        // A mark that arrives in the speech or in a snippet without
        // variables is dropped.
        let hostile = format!("x{CURSOR_MARK}y brackets");
        assert_eq!(run(&hostile, &s, ""), "xy (|)");
        let s = [sn("raw", &format!("a{CURSOR_MARK}b"))];
        assert_eq!(run("raw", &s, ""), "ab");
    }

    #[test]
    fn text_without_variables_is_exactly_what_apply_snippets_gives() {
        let s = [sn("my email", "me@example.com"), sn("1", "one")];
        for t in [
            "Send it to my email.",
            "My  Email",
            "summy emailing",
            "1 2 1",
            "",
        ] {
            assert_eq!(
                apply_snippets_with_vars(t, &s, &vars("", false)),
                apply_snippets(t, &s)
            );
        }
    }

    #[test]
    fn a_snippet_with_variables_cannot_be_hit_by_a_later_snippet() {
        // A trigger that is a digit must not match inside the placeholder.
        let s = [sn("when", "{date}"), sn("0", "zero"), sn("1", "one")];
        assert_eq!(run("when 0 1", &s, ""), "5 December 2026 zero one");
        // The expanded text is not searched for triggers either.
        let s = [sn("when", "{date}"), sn("december", "dec")];
        assert_eq!(run("when december", &s, ""), "5 December 2026 dec");
    }

    #[test]
    fn needs_the_clipboard_only_when_the_phrase_was_said() {
        let s = [sn("paste it", "{Clipboard}"), sn("today", "{date}")];
        assert!(needs_clipboard("please  PASTE it now", &s));
        assert!(!needs_clipboard("what is today", &s));
        assert!(!needs_clipboard("hello", &s));
        assert!(!needs_clipboard(
            "paste it",
            &[sn("paste it", "{{clipboard}}")]
        ));
    }

    #[test]
    fn the_cursor_is_counted_in_letters_not_characters() {
        assert_eq!(split_cursor("plain"), ("plain".into(), 0));
        assert_eq!(split_cursor("(\u{E000})"), ("()".into(), 1));
        assert_eq!(split_cursor("a\u{E000}b\nc d "), ("ab\nc d ".into(), 6));
        assert_eq!(split_cursor("\u{E000}"), (String::new(), 0));
        assert_eq!(plain("a\u{E000}b\u{E000}c"), "abc");
        assert_eq!(caret_steps("abc"), 3);
        assert_eq!(caret_steps("a\r\nb"), 3, "CRLF is one line break");
        assert_eq!(caret_steps("কি"), 1, "letter and vowel sign");
        assert_eq!(caret_steps("ক্ষ"), 1, "conjunct");
        assert_eq!(caret_steps("বাংলা"), 2, "বাং and লা");
        assert_eq!(caret_steps("\u{1F44D}\u{1F3FD}"), 1, "emoji with skin tone");
        assert_eq!(caret_steps("\u{1F468}\u{200D}\u{1F469}"), 1, "joined emoji");
        assert_eq!(caret_steps(""), 0);
    }

    // Cases in testdata/golden.json (section "snippetVariables"), run with
    // the clock fixed at 5 December 2026, 3:07 PM. The cursor mark is
    // written <CURSOR>.
    #[test]
    fn golden_snippet_variables() {
        use crate::lang::tests::{Mismatches, golden, str_of};
        let mut m = Mismatches::default();
        for (i, k) in golden("snippetVariables").iter().enumerate() {
            let snippets: Vec<Snippet> = serde_json::from_value(k["snippets"].clone()).unwrap();
            let got = apply_snippets_with_vars(
                str_of(&k["text"]),
                &snippets,
                &vars(str_of(&k["clipboard"]), k["bangla"].as_bool().unwrap()),
            )
            .replace(CURSOR_MARK, "<CURSOR>");
            m.check("snippetVariables", i, k, got, str_of(&k["out"]).to_string());
        }
        m.finish();
    }

    #[test]
    fn hostile_text_never_panics_or_leaks_marks() {
        let mut r = Rng(20261215);
        for _ in 0..3000 {
            let text = r.str(60);
            let tmpl = format!("{}{{{}", r.str(20), r.str(14));
            let trig = Some(r.str(8))
                .filter(|s| !s.is_empty())
                .unwrap_or("x".into());
            let s = [sn(&trig, &tmpl), sn("{date}", "{cursor}{cursor}")];
            let got =
                apply_snippets_with_vars(&format!("{text} {trig}"), &s, &vars(&r.str(30), true));
            assert!(got.matches(CURSOR_MARK).count() <= 1);
            split_cursor(&got);
            needs_clipboard(&text, &s);
            var_at(&tmpl);
        }
        // The edges of what `var_at` looks at.
        for t in [
            "{",
            "{}",
            "{date",
            "{date}",
            "{বাংলা}",
            "{dat\u{e9}}",
            "{\u{1F600}date}",
        ] {
            has_variable(t);
            expand(t, &vars("", false));
        }
    }
}
