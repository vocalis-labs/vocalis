//! Bangla numbers in the final text: spoken numbers become digits where a
//! reader expects digits (money, dates, years, times, measurements, counts
//! of ten or more, phone numbers said digit by digit) and stay words
//! everywhere else ("একটা কথা", "ঠিক নয়", "দুই বার").
//!
//! Deterministic and local: no prompt change, nothing leaves the PC.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Which digits to write. The setting values are "bn", "en" and "off".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Digits {
    Bangla,
    English,
    Off,
}

impl Digits {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "en" => Digits::English,
            "off" => Digits::Off,
            _ => Digits::Bangla,
        }
    }
}

/// The setting's allowed values; the first is the default.
pub const SETTINGS: [&str; 3] = ["bn", "en", "off"];

const BN_DIGITS: [char; 10] = ['০', '১', '২', '৩', '৪', '৫', '৬', '৭', '৮', '৯'];

/// The words for 0 to 99, with the spellings people commonly use.
const WORDS: &[(u64, &[&str])] = &[
    (0, &["শূন্য"]),
    (1, &["এক"]),
    (2, &["দুই", "দু"]),
    (3, &["তিন"]),
    (4, &["চার"]),
    (5, &["পাঁচ"]),
    (6, &["ছয়", "ছ"]),
    (7, &["সাত"]),
    (8, &["আট"]),
    (9, &["নয়"]),
    (10, &["দশ"]),
    (11, &["এগারো", "এগার"]),
    (12, &["বারো"]),
    (13, &["তেরো", "তের"]),
    (14, &["চৌদ্দ", "চোদ্দ"]),
    (15, &["পনেরো", "পনের"]),
    (16, &["ষোলো", "ষোল"]),
    (17, &["সতেরো", "সতের"]),
    (18, &["আঠারো", "আঠার"]),
    (19, &["উনিশ", "ঊনিশ"]),
    (20, &["বিশ", "কুড়ি"]),
    (21, &["একুশ"]),
    (22, &["বাইশ"]),
    (23, &["তেইশ"]),
    (24, &["চব্বিশ"]),
    (25, &["পঁচিশ"]),
    (26, &["ছাব্বিশ"]),
    (27, &["সাতাশ"]),
    (28, &["আটাশ"]),
    (29, &["ঊনত্রিশ", "উনত্রিশ"]),
    (30, &["ত্রিশ", "তিরিশ"]),
    (31, &["একত্রিশ"]),
    (32, &["বত্রিশ"]),
    (33, &["তেত্রিশ"]),
    (34, &["চৌত্রিশ"]),
    (35, &["পঁয়ত্রিশ"]),
    (36, &["ছত্রিশ"]),
    (37, &["সাঁইত্রিশ"]),
    (38, &["আটত্রিশ"]),
    (39, &["ঊনচল্লিশ", "উনচল্লিশ"]),
    (40, &["চল্লিশ"]),
    (41, &["একচল্লিশ"]),
    (42, &["বিয়াল্লিশ", "বেয়াল্লিশ"]),
    (43, &["তেতাল্লিশ"]),
    (44, &["চুয়াল্লিশ"]),
    (45, &["পঁয়তাল্লিশ"]),
    (46, &["ছেচল্লিশ"]),
    (47, &["সাতচল্লিশ"]),
    (48, &["আটচল্লিশ"]),
    (49, &["ঊনপঞ্চাশ", "উনপঞ্চাশ"]),
    (50, &["পঞ্চাশ"]),
    (51, &["একান্ন"]),
    (52, &["বাহান্ন", "বায়ান্ন"]),
    (53, &["তিপ্পান্ন", "তেপ্পান্ন"]),
    (54, &["চুয়ান্ন"]),
    (55, &["পঞ্চান্ন"]),
    (56, &["ছাপ্পান্ন"]),
    (57, &["সাতান্ন"]),
    (58, &["আটান্ন"]),
    (59, &["ঊনষাট", "উনষাট"]),
    (60, &["ষাট"]),
    (61, &["একষট্টি"]),
    (62, &["বাষট্টি"]),
    (63, &["তেষট্টি"]),
    (64, &["চৌষট্টি"]),
    (65, &["পঁয়ষট্টি"]),
    (66, &["ছেষট্টি"]),
    (67, &["সাতষট্টি"]),
    (68, &["আটষট্টি"]),
    (69, &["ঊনসত্তর", "উনসত্তর"]),
    (70, &["সত্তর"]),
    (71, &["একাত্তর"]),
    (72, &["বাহাত্তর", "বায়াত্তর"]),
    (73, &["তিয়াত্তর", "তেয়াত্তর"]),
    (74, &["চুয়াত্তর"]),
    (75, &["পঁচাত্তর"]),
    (76, &["ছিয়াত্তর"]),
    (77, &["সাতাত্তর"]),
    (78, &["আটাত্তর"]),
    (79, &["ঊনআশি", "উনআশি", "ঊনাশি", "উনাশি"]),
    (80, &["আশি"]),
    (81, &["একাশি"]),
    (82, &["বিরাশি"]),
    (83, &["তিরাশি"]),
    (84, &["চুরাশি"]),
    (85, &["পঁচাশি"]),
    (86, &["ছিয়াশি"]),
    (87, &["সাতাশি"]),
    (88, &["অষ্টআশি", "অষ্টাশি", "আটাশি"]),
    (89, &["ঊননব্বই", "উননব্বই"]),
    (90, &["নব্বই"]),
    (91, &["একানব্বই"]),
    (92, &["বিরানব্বই"]),
    (93, &["তিরানব্বই"]),
    (94, &["চুরানব্বই"]),
    (95, &["পঁচানব্বই"]),
    (96, &["ছিয়ানব্বই"]),
    (97, &["সাতানব্বই"]),
    (98, &["আটানব্বই"]),
    (99, &["নিরানব্বই"]),
];

const HUNDRED: [&str; 3] = ["শো", "শত", "শ"];
const LAKH: [&str; 2] = ["লাখ", "লক্ষ"];
/// Halves: দেড় is one and a half, আড়াই two and a half.
const FRACTIONS: [(&str, u64); 2] = [("দেড়", 3), ("আড়াই", 5)];
/// Quarters added to the count after them: সাড়ে তিন হাজার is 3500.
const QUARTERS: [(&str, i64); 3] = [("সাড়ে", 2), ("সোয়া", 1), ("পৌনে", -1)];
/// Attached to the last number: তিনটা, দশটি, তিনটায়.
const CLASSIFIERS: [&str; 8] = ["টিতে", "টাতে", "টায়", "টার", "টির", "জন", "টা", "টি"];
/// After these, a number is a time of day: বিকেল তিনটায়.
const TIME_WORDS: [&str; 15] = [
    "সকাল",
    "সকালে",
    "দুপুর",
    "দুপুরে",
    "বিকেল",
    "বিকেলে",
    "বিকাল",
    "বিকালে",
    "সন্ধ্যা",
    "সন্ধ্যায়",
    "রাত",
    "রাতে",
    "ভোর",
    "ভোরে",
    "বেলা",
];
/// Any number before these is written in digits.
const UNITS: [&str; 33] = [
    "টাকা",
    "পয়সা",
    "ডলার",
    "রুপি",
    "ইউরো",
    "পাউন্ড",
    "তারিখ",
    "সাল",
    "সন",
    "শতাংশ",
    "পার্সেন্ট",
    "কেজি",
    "কিলো",
    "গ্রাম",
    "লিটার",
    "কিলোমিটার",
    "কিমি",
    "মিটার",
    "সেন্টিমিটার",
    "ফুট",
    "ইঞ্চি",
    "ডিগ্রি",
    "মণ",
    "নম্বর",
    "নং",
    "বিঘা",
    "কাঠা",
    "শতক",
    "একর",
    "জিবি",
    "এমবি",
    "টন",
    "মিলি",
];
/// Numbers of ten or more before these are written in digits.
const COUNTS: [&str; 14] = [
    "জন",
    "টি",
    "টা",
    "বার",
    "বছর",
    "দিন",
    "মাস",
    "সপ্তাহ",
    "ঘণ্টা",
    "ঘন্টা",
    "মিনিট",
    "সেকেন্ড",
    "পৃষ্ঠা",
    "পাতা",
];
/// Endings a unit word may carry: টাকার, টাকায়, সালে, তারিখে.
const UNIT_ENDINGS: [&str; 11] = ["", "ের", "এর", "র", "ে", "য়", "তে", "ও", "ই", "টা", "টি"];

/// Spelling-independent form of a word for lookups: the nukta letters
/// written either way, no joiners or apostrophes (দু'শো).
fn key(w: &str) -> String {
    let mut s = String::with_capacity(w.len());
    for c in w.chars() {
        match c {
            '\u{09DC}' => s.push_str("\u{09A1}\u{09BC}"),
            '\u{09DD}' => s.push_str("\u{09A2}\u{09BC}"),
            '\u{09DF}' => s.push_str("\u{09AF}\u{09BC}"),
            '\u{200C}' | '\u{200D}' | '\'' | '’' => {}
            _ => s.push(c),
        }
    }
    s
}

fn words() -> &'static HashMap<String, u64> {
    static MAP: OnceLock<HashMap<String, u64>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for (v, spellings) in WORDS {
            for w in *spellings {
                m.insert(key(w), *v);
            }
        }
        m
    })
}

fn in_list(k: &str, list: &[&str]) -> bool {
    list.iter().any(|w| key(w) == k)
}

fn unit_value(k: &str) -> Option<u64> {
    words().get(k).copied()
}

fn fraction(k: &str) -> Option<u64> {
    FRACTIONS.iter().find(|(w, _)| key(w) == k).map(|(_, h)| *h)
}

fn quarter(k: &str) -> Option<i64> {
    QUARTERS.iter().find(|(w, _)| key(w) == k).map(|(_, q)| *q)
}

/// A scale word on its own: শো 100, হাজার 1000, লাখ, কোটি.
fn scale(k: &str) -> Option<u64> {
    if in_list(k, &HUNDRED) {
        Some(100)
    } else if k == key("হাজার") {
        Some(1_000)
    } else if in_list(k, &LAKH) {
        Some(100_000)
    } else if k == key("কোটি") {
        Some(10_000_000)
    } else {
        None
    }
}

/// A count with শো attached: পাঁচশো (5, 100), উনিশশো, দেড়শো (halves 3).
/// Returns the count in halves.
fn attached_hundred(k: &str) -> Option<u64> {
    for h in HUNDRED {
        if let Some(head) = k.strip_suffix(&key(h)) {
            if let Some(v) = unit_value(head).filter(|v| *v >= 1) {
                return Some(v * 2);
            }
            if let Some(f) = fraction(head) {
                return Some(f);
            }
        }
    }
    None
}

fn unit_like(k: &str, list: &[&str]) -> bool {
    list.iter().any(|u| {
        let u = key(u);
        UNIT_ENDINGS
            .iter()
            .any(|e| k.strip_prefix(u.as_str()) == Some(&key(e)))
    })
}

/// Any number word, with or without a classifier: used to keep ranges
/// such as "দুই তিন হাজার" as they were said.
fn is_number_word(k: &str) -> bool {
    let core = CLASSIFIERS
        .iter()
        .find_map(|c| k.strip_suffix(&key(c)).filter(|h| !h.is_empty()))
        .unwrap_or(k);
    unit_value(core).is_some() || fraction(core).is_some() || attached_hundred(core).is_some()
}

#[derive(Debug, Default, Clone)]
struct Tok {
    lead: String,
    core: String,
    trail: String,
    ws: String,
}

fn is_lead(c: char) -> bool {
    matches!(c, '"' | '\'' | '(' | '[' | '“' | '‘' | '«')
}

fn is_trail(c: char) -> bool {
    matches!(
        c,
        '।' | '॥'
            | ','
            | '.'
            | '?'
            | '!'
            | ';'
            | ':'
            | '"'
            | '\''
            | ')'
            | ']'
            | '”'
            | '’'
            | '»'
            | '…'
    )
}

fn tokenize(text: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut word = String::new();
    let mut ws = String::new();
    let flush = |word: &mut String, ws: &mut String, out: &mut Vec<Tok>| {
        let lead_len: usize = word
            .chars()
            .take_while(|c| is_lead(*c))
            .map(char::len_utf8)
            .sum();
        let rest = &word[lead_len..];
        let trail_len: usize = rest
            .chars()
            .rev()
            .take_while(|c| is_trail(*c))
            .map(char::len_utf8)
            .sum();
        let (core, trail) = rest.split_at(rest.len() - trail_len);
        out.push(Tok {
            lead: word[..lead_len].to_string(),
            core: core.to_string(),
            trail: trail.to_string(),
            ws: std::mem::take(ws),
        });
        word.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() {
            ws.push(c);
        } else {
            if !ws.is_empty() {
                flush(&mut word, &mut ws, &mut out);
            }
            word.push(c);
        }
    }
    if !word.is_empty() || !ws.is_empty() {
        flush(&mut word, &mut ws, &mut out);
    }
    out
}

/// A number said in words, found at a token.
#[derive(Debug)]
struct Parsed {
    value: u64,
    /// One past the last token used.
    end: usize,
    /// Classifier attached to the last word (তিনটা → "টা").
    suffix: String,
    /// Said with শো, হাজার, লাখ or কোটি after a count.
    scaled: bool,
    /// The first scale and whether its count was whole (for সাড়ে).
    first_scale: u64,
    /// The word used for 100,000 (লাখ or লক্ষ).
    lakh: Option<String>,
}

fn parse(toks: &[Tok], start: usize) -> Option<Parsed> {
    let mut total2: u64 = 0; // in halves
    let mut count2: Option<u64> = None;
    let mut last_scale = u64::MAX;
    let mut first_scale = 0;
    let mut scaled = false;
    let mut lakh = None;
    let mut suffix = String::new();
    let mut end = start;
    let mut j = start;
    while j < toks.len() {
        if j > start && (!toks[j - 1].trail.is_empty() || !toks[j].lead.is_empty()) {
            break;
        }
        let k = key(&toks[j].core);
        let mut add_scale = |s: u64, c2: u64, word: &str| -> bool {
            if s >= last_scale || (c2 % 2 == 1 && s >= 100_000) {
                return false;
            }
            total2 += c2 * s;
            if first_scale == 0 {
                first_scale = s;
            }
            if s == 100_000 {
                lakh = Some(word.to_string());
            }
            last_scale = s;
            scaled = true;
            true
        };
        if let Some(v) = unit_value(&k) {
            if count2.is_some() {
                break;
            }
            count2 = Some(v * 2);
        } else if let Some(h) = fraction(&k) {
            if count2.is_some() {
                break;
            }
            count2 = Some(h);
        } else if let Some(c2) = attached_hundred(&k) {
            if count2.is_some() || !add_scale(100, c2, "") {
                break;
            }
        } else if let Some(s) = scale(&k) {
            let Some(c2) = count2 else { break };
            if !add_scale(s, c2, &toks[j].core) {
                break;
            }
            count2 = None;
        } else {
            // A classifier on the last word ends the number: তিনটায়.
            let split = CLASSIFIERS.iter().find_map(|c| {
                let head = k.strip_suffix(&key(c))?;
                (!head.is_empty()).then(|| (head.to_string(), toks[j].core.clone(), *c))
            });
            let Some((head, _, c)) = split else { break };
            if let Some(v) = unit_value(&head) {
                if count2.is_some() {
                    break;
                }
                count2 = Some(v * 2);
            } else if let Some(c2) = attached_hundred(&head) {
                if count2.is_some() || !add_scale(100, c2, "") {
                    break;
                }
            } else {
                break;
            }
            suffix = c.to_string();
            j += 1;
            end = j;
            break;
        }
        j += 1;
        end = j;
    }
    if end == start {
        return None;
    }
    if let Some(c2) = count2 {
        if c2 % 2 == 1 {
            // দেড় or আড়াই with no scale after it: not a whole number.
            return None;
        }
        total2 += c2;
    }
    Some(Parsed {
        value: total2 / 2,
        end,
        suffix,
        scaled,
        first_scale,
        lakh,
    })
}

fn digits(n: u64, style: Digits) -> String {
    let s = n.to_string();
    match style {
        Digits::English => s,
        _ => s
            .chars()
            .map(|c| BN_DIGITS[c.to_digit(10).unwrap_or(0) as usize])
            .collect(),
    }
}

/// Under a lakh: 1500, 25,000. From a lakh up: ৫ লাখ ৫০,০০০, ২ কোটি.
fn format(v: u64, lakh_word: &str, style: Digits) -> String {
    let small = |n: u64| {
        if n >= 10_000 {
            format!("{},{}", digits(n / 1000, style), {
                let r = digits(n % 1000 + 1000, style);
                r.chars().skip(1).collect::<String>()
            })
        } else {
            digits(n, style)
        }
    };
    if v < 100_000 {
        return small(v);
    }
    let crore = v / 10_000_000;
    let lakh = (v / 100_000) % 100;
    let rest = v % 100_000;
    let mut parts = Vec::new();
    if crore > 0 {
        parts.push(format!("{} কোটি", small(crore)));
    }
    if lakh > 0 {
        parts.push(format!("{} {lakh_word}", digits(lakh, style)));
    }
    if rest > 0 {
        parts.push(small(rest));
    }
    parts.join(" ")
}

fn letters(text: &str) -> (usize, usize) {
    let bn = text
        .chars()
        .filter(|c| ('\u{0980}'..='\u{09FF}').contains(c) && !('\u{09E6}'..='\u{09EF}').contains(c))
        .count();
    let latin = text.chars().filter(char::is_ascii_alphabetic).count();
    (bn, latin)
}

fn latin_word(core: &str) -> bool {
    let (bn, latin) = letters(core);
    latin > 0 && bn == 0
}

/// A phone number or code said digit by digit: six or more number words
/// in a row, at least four of them single digits.
fn phone(toks: &[Tok], start: usize, style: Digits) -> Option<(usize, String)> {
    let mut j = start;
    let mut singles = 0;
    let mut out = String::new();
    while j < toks.len() {
        if j > start && (!toks[j - 1].trail.is_empty() || !toks[j].lead.is_empty()) {
            break;
        }
        let Some(v) = unit_value(&key(&toks[j].core)) else {
            break;
        };
        if v < 10 {
            singles += 1;
        }
        out.push_str(&digits(v, style));
        j += 1;
    }
    (j - start >= 6 && singles >= 4).then_some((j, out))
}

/// Writes spoken Bangla numbers as digits and makes the digits match the
/// chosen style. Text that is not mostly Bangla is returned as it was.
pub fn apply(text: &str, style: Digits) -> String {
    if style == Digits::Off {
        return text.to_string();
    }
    let (bn, latin) = letters(text);
    if bn == 0 || bn < latin {
        return text.to_string();
    }
    let toks = tokenize(text);
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        if let Some((end, number)) = phone(&toks, i, style) {
            out.push(Tok {
                lead: toks[i].lead.clone(),
                core: number,
                trail: toks[end - 1].trail.clone(),
                ws: toks[end - 1].ws.clone(),
            });
            i = end;
            continue;
        }
        if let Some((from, end, core)) = number_at(&toks, i, style) {
            out.extend(toks[i..from].iter().cloned());
            out.push(Tok {
                lead: toks[from].lead.clone(),
                core,
                trail: toks[end - 1].trail.clone(),
                ws: toks[end - 1].ws.clone(),
            });
            i = end;
            continue;
        }
        out.push(toks[i].clone());
        i += 1;
    }
    let n = out.len();
    let mut s = String::with_capacity(text.len());
    for idx in 0..n {
        let t = &out[idx];
        let core = match style {
            Digits::Bangla if t.core.chars().any(|c| c.is_ascii_digit()) => {
                let near_latin = (idx > 0 && latin_word(&out[idx - 1].core))
                    || (idx + 1 < n && latin_word(&out[idx + 1].core));
                let safe = !t
                    .core
                    .chars()
                    .any(|c| c.is_ascii_alphabetic() || c == '@' || c == '/');
                if safe && !near_latin {
                    t.core
                        .chars()
                        .map(|c| {
                            c.to_digit(10)
                                .filter(|_| c.is_ascii_digit())
                                .map_or(c, |d| BN_DIGITS[d as usize])
                        })
                        .collect()
                } else {
                    t.core.clone()
                }
            }
            Digits::English => t
                .core
                .chars()
                .map(|c| {
                    BN_DIGITS
                        .iter()
                        .position(|d| *d == c)
                        .map_or(c, |d| char::from(b'0' + d as u8))
                })
                .collect(),
            _ => t.core.clone(),
        };
        s.push_str(&t.lead);
        s.push_str(&core);
        s.push_str(&t.trail);
        s.push_str(&t.ws);
    }
    s
}

/// A number said in words at token `i` that should be digits: returns the
/// first token to replace (after a kept সাড়ে), one past the last, and the
/// new text.
fn number_at(toks: &[Tok], i: usize, style: Digits) -> Option<(usize, usize, String)> {
    let q = quarter(&key(&toks[i].core))
        .filter(|_| i + 1 < toks.len() && toks[i].trail.is_empty() && toks[i + 1].lead.is_empty());
    let start = if q.is_some() { i + 1 } else { i };
    let p = parse(toks, start)?;
    // Part of a range or a list of numbers: leave it as said.
    if i > 0 && toks[i - 1].trail.is_empty() && is_number_word(&key(&toks[i - 1].core)) {
        return None;
    }
    let prev = (i > 0 && toks[i - 1].trail.is_empty()).then(|| key(&toks[i - 1].core));
    let time = q.is_some() || prev.as_deref().is_some_and(|k| in_list(k, &TIME_WORDS));
    let next = (p.suffix.is_empty() && toks[p.end - 1].trail.is_empty() && p.end < toks.len())
        .then(|| key(&toks[p.end].core));
    let convert = p.scaled
        || (!p.suffix.is_empty() && (p.value >= 10 || time))
        || next.as_deref().is_some_and(|k| unit_like(k, &UNITS))
        || (p.value >= 10 && next.as_deref().is_some_and(|k| unit_like(k, &COUNTS)));
    if !convert {
        return None;
    }
    let lakh = p.lakh.clone().unwrap_or_else(|| "লাখ".into());
    match q {
        // সাড়ে তিন হাজার → 3500, পৌনে দুইশো → 175.
        Some(q) if p.scaled && (p.first_scale == 100 || p.first_scale == 1_000) => {
            let v4 = p.value as i64 * 4 + q * p.first_scale as i64;
            (v4 > 0).then(|| {
                (
                    i,
                    p.end,
                    format!("{}{}", format(v4 as u64 / 4, &lakh, style), p.suffix),
                )
            })
        }
        _ => Some((
            start,
            p.end,
            format!("{}{}", format(p.value, &lakh, style), p.suffix),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bn(s: &str) -> String {
        apply(s, Digits::Bangla)
    }

    /// Writes a number the way it is said, for round trips.
    fn say(v: u64) -> String {
        let word = |n: u64| WORDS[n as usize].1[0].to_string();
        let mut parts = Vec::new();
        let crore = v / 10_000_000;
        let lakh = (v / 100_000) % 100;
        let thousand = (v / 1_000) % 100;
        let hundred = (v / 100) % 10;
        let rest = v % 100;
        if crore > 0 {
            parts.push(format!("{} কোটি", word(crore)));
        }
        if lakh > 0 {
            parts.push(format!("{} লাখ", word(lakh)));
        }
        if thousand > 0 {
            parts.push(format!("{} হাজার", word(thousand)));
        }
        if hundred > 0 {
            parts.push(format!("{}শো", word(hundred)));
        }
        if rest > 0 || parts.is_empty() {
            parts.push(word(rest));
        }
        parts.join(" ")
    }

    #[test]
    fn every_word_from_zero_to_ninety_nine_is_known() {
        for (v, spellings) in WORDS {
            for w in *spellings {
                assert_eq!(
                    bn(&format!("{w} টাকা")),
                    format!("{} টাকা", digits(*v, Digits::Bangla)),
                    "{w}"
                );
            }
        }
        assert_eq!(WORDS.len(), 100);
        assert!(WORDS.iter().enumerate().all(|(i, (v, _))| i as u64 == *v));
    }

    #[test]
    fn numbers_said_in_words_round_trip_to_digits() {
        let mut values: Vec<u64> = (0..10_000).collect();
        let mut v = 10_000u64;
        while v < 999_999_999 {
            values.push(v);
            v = v * 7 / 5 + 13;
        }
        values.extend([100_000, 550_000, 20_320_500, 100_000_000, 9_999_999]);
        for v in values {
            let said = say(v);
            assert_eq!(
                bn(&format!("{said} টাকা")),
                format!("{} টাকা", format(v, "লাখ", Digits::Bangla)),
                "{v}: {said}"
            );
        }
    }

    #[test]
    fn money_dates_years_and_measurements() {
        assert_eq!(bn("দাম পাঁচশো টাকা।"), "দাম ৫০০ টাকা।");
        assert_eq!(bn("দেড় হাজার টাকার জিনিস"), "১৫০০ টাকার জিনিস");
        assert_eq!(bn("পাঁচ লাখ পঞ্চাশ হাজার টাকা"), "৫ লাখ ৫০,০০০ টাকা");
        assert_eq!(bn("দুই কোটি তিন লক্ষ টাকা"), "২ কোটি ৩ লক্ষ টাকা");
        assert_eq!(bn("পঁচিশ হাজার টাকা"), "২৫,০০০ টাকা");
        assert_eq!(bn("পাঁচ তারিখে আসবেন"), "৫ তারিখে আসবেন");
        assert_eq!(bn("দুই হাজার চব্বিশ সালে"), "২০২৪ সালে");
        assert_eq!(bn("উনিশশো একাত্তর সালে"), "১৯৭১ সালে");
        assert_eq!(bn("আড়াইশো গ্রাম চিনি"), "২৫০ গ্রাম চিনি");
        assert_eq!(bn("সাড়ে তিন হাজার টাকা"), "৩৫০০ টাকা");
        assert_eq!(bn("পৌনে দুইশো টাকা"), "১৭৫ টাকা");
        assert_eq!(bn("সাড়ে পাঁচ কেজি"), "সাড়ে ৫ কেজি");
        assert_eq!(bn("এক টাকা"), "১ টাকা");
    }

    #[test]
    fn times_counts_and_phone_numbers() {
        assert_eq!(bn("বিকেল তিনটায় আসবেন"), "বিকেল ৩টায় আসবেন");
        assert_eq!(bn("বিকেল সাড়ে পাঁচটায়"), "বিকেল সাড়ে ৫টায়");
        assert_eq!(bn("সাড়ে তিনটা বাজে"), "সাড়ে ৩টা বাজে");
        assert_eq!(bn("পঁচিশ জন এসেছে"), "২৫ জন এসেছে");
        assert_eq!(bn("দশটা বই"), "১০টা বই");
        assert_eq!(
            bn("আমার নম্বর শূন্য এক সাত এক দুই তিন চার পাঁচ ছয় সাত আট"),
            "আমার নম্বর ০১৭১২৩৪৫৬৭৮"
        );
    }

    #[test]
    fn words_that_should_stay_words() {
        for s in [
            "একটা কথা বলি",
            "এটা ঠিক নয়",
            "দুই বার বলেছি",
            "হাজার হাজার মানুষ",
            "দশ কথার এক কথা",
            "তিনজন এসেছে",
            "দেড় লাখ টাকা",
            "দুই তিন হাজার টাকা",
            "আমার বয়স পঁচিশ",
            "তিনটা আপেল",
        ] {
            assert_eq!(bn(s), s);
        }
    }

    #[test]
    fn the_digit_style_is_a_choice() {
        assert_eq!(apply("পাঁচশো টাকা", Digits::English), "500 টাকা");
        assert_eq!(apply("৫০০ টাকা দিন", Digits::English), "500 টাকা দিন");
        assert_eq!(apply("পাঁচশো টাকা", Digits::Off), "পাঁচশো টাকা");
        assert_eq!(bn("500 টাকা দিয়েছি"), "৫০০ টাকা দিয়েছি");
        assert_eq!(bn("সময় 3:30 টায়"), "সময় ৩:৩০ টায়");
        assert_eq!(Digits::from_setting("bn"), Digits::Bangla);
        assert_eq!(Digits::from_setting("anything"), Digits::Bangla);
        assert_eq!(Digits::from_setting("en"), Digits::English);
    }

    #[test]
    fn english_words_and_their_numbers_are_left_alone() {
        assert_eq!(bn("আমি Windows 11 চালাই"), "আমি Windows 11 চালাই");
        assert_eq!(bn("iPhone 15 কিনেছি"), "iPhone 15 কিনেছি");
        assert_eq!(bn("I paid five hundred taka"), "I paid five hundred taka");
        assert_eq!(bn("Room 204"), "Room 204");
        assert_eq!(bn("লিংক https://a.b/c1 দেখুন"), "লিংক https://a.b/c1 দেখুন");
        assert_eq!(bn("  দুই হাজার টাকা\n"), "  ২০০০ টাকা\n");
    }

    #[test]
    fn nukta_letters_match_however_they_are_written() {
        // ছয় and পয়সা with য় as one letter and as য + nukta.
        assert_eq!(bn("\u{099B}\u{09DF} টাকা"), "৬ টাকা");
        assert_eq!(bn("\u{099B}\u{09AF}\u{09BC} টাকা"), "৬ টাকা");
    }
}
