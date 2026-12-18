//! Voice commands: a whole dictation that is only "scratch that" (or
//! "মুছে দাও", "मिटा दो") takes the last dictation back out.
//!
//! The decision is a fixed list of phrases matched against the whole
//! transcript, never the writing model: a model asked whether to delete text
//! would sometimes delete the person's words. A sentence that merely
//! contains the phrase ("scratch that idea from the plan") is typed as
//! usual.

/// What a command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Remove the last dictation from the app.
    ScratchThat,
}

/// Words that may come before the command ("please scratch that").
const BEFORE: &[&str] = &[
    "please",
    "vocalis",
    "okay",
    "ok",
    "প্লিজ",
    "দয়া করে",
    "দয়া করে",
    "ভোকালিস",
    "এটা",
    "ওটা",
    "এইটা",
    "ওইটা",
    "শেষেরটা",
    "শেষটা",
    "कृपया",
    "इसे",
    "उसे",
    "ये",
    "वो",
];

const SCRATCH: &[&str] = &[
    // English
    "scratch that",
    "delete that",
    "undo that",
    "remove that",
    "erase that",
    "scratch that please",
    "delete that please",
    // Bangla, in Bengali letters and as Whisper or Gemini may spell it
    "মুছে দাও",
    "মুছে দিন",
    "মুছে দে",
    "মুছে ফেলো",
    "মুছে ফেলুন",
    "মুছে ফেল",
    "মুছো",
    "মুছুন",
    "muche dao",
    "muche felo",
    // Hindi
    "मिटा दो",
    "मिटाओ",
    "हटा दो",
    "हटाओ",
    "डिलीट करो",
];

/// The transcript in a form the list can match: lower case, no punctuation,
/// single spaces.
pub(crate) fn normalize(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || is_combining(c) {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bengali and Devanagari vowel signs and marks, which are not alphanumeric
/// on their own but belong to the word.
fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x0900..=0x0903 | 0x093A..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963
        | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09CD | 0x09D7 | 0x09E2..=0x09E3
        | 0x200C | 0x200D)
}

/// A short whole dictation as it is matched against commands and macro
/// names: normalized, without up to two leading words like "please" or
/// "ok Vocalis". None for anything long enough to be a sentence.
pub fn phrase(text: &str) -> Option<String> {
    let t = normalize(text);
    if t.is_empty() || t.chars().count() > 60 {
        return None;
    }
    let mut rest = t;
    // At most two leading words: "ok vocalis scratch that".
    for _ in 0..2 {
        let Some(after) = BEFORE.iter().find_map(|b| {
            rest.strip_prefix(&normalize(b))
                .and_then(|r| r.strip_prefix(' '))
                .map(str::to_string)
        }) else {
            break;
        };
        rest = after;
    }
    Some(rest)
}

/// The command a whole dictation is, if it is one.
pub fn parse(text: &str) -> Option<Command> {
    if normalize(text).chars().count() > 40 {
        return None;
    }
    let rest = phrase(text)?;
    SCRATCH
        .iter()
        .any(|p| normalize(p) == rest)
        .then_some(Command::ScratchThat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_commands_in_three_languages_are_heard() {
        for said in [
            "Scratch that.",
            "scratch that",
            "Delete that!",
            "Please scratch that.",
            "OK, Vocalis, undo that.",
            "মুছে দাও।",
            "এটা মুছে দাও",
            "ওটা মুছে ফেলো।",
            "শেষেরটা মুছে দিন",
            "Muche dao.",
            "मिटा दो।",
            "इसे हटा दो",
        ] {
            assert_eq!(parse(said), Some(Command::ScratchThat), "{said}");
        }
    }

    #[test]
    fn a_sentence_that_contains_the_words_is_text() {
        for said in [
            "Scratch that idea from the plan.",
            "Please delete that file from the server.",
            "I told him to scratch that.",
            "দেয়ালের দাগটা মুছে দাও বলে মা বললেন",
            "",
            "Scratch.",
            "that",
            "Undo.",
        ] {
            assert_eq!(parse(said), None, "{said}");
        }
    }
}
