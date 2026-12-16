//! What has keyboard focus and what is written around the cursor, through UI
//! Automation. One module for the typing safety guard (#114), field context
//! (#115) and suggested corrections (#118).
//!
//! * `focused_field` says what kind of field is in front and whether it takes
//!   text. It never reads the text.
//! * `text_around` reads at most `max` characters on each side of the cursor,
//!   only inside that field (Chromium and Firefox let a text range run on
//!   into the rest of the page), never in a password field, and only in a
//!   field that says it takes text.
//!
//! Every call goes to one worker thread and waits at most `limit`: the first
//! call into an app can take 30–700 ms, and a hung app must never hold up a
//! dictation. A call that runs out of time returns `None`, and its answer is
//! dropped when it comes.

use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BOOL, Interface};

/// What kind of field has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// A text box: a single line, a text area, an editable web element.
    Edit,
    /// A whole document: Notepad, Word, a code editor.
    Document,
    /// A console or Windows Terminal: takes keys, but is not prose.
    Terminal,
    /// Anything else: a button, a list, a window, a custom control.
    Other,
}

/// Whether typed text would land in the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editable {
    Yes,
    No,
    /// UI Automation does not say (a custom control, a game, an app that
    /// draws its own text box). Treat it as Yes unless told otherwise.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// The exe that owns the field, for example `chrome.exe`.
    pub process: String,
    /// UI Automation's framework id: `Win32`, `Chrome`, `Gecko`, `XAML`, `Qt`...
    pub framework: String,
    pub kind: FieldKind,
    pub editable: Editable,
    pub password: bool,
}

/// The text just before and just after the cursor (or the selection).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Around {
    pub before: String,
    pub after: String,
}

// ---------------------------------------------------------------- pure logic

/// What UI Automation reports about the focused element.
#[derive(Debug, Clone, Default)]
pub(crate) struct Facts {
    pub control_type: i32,
    pub class: String,
    pub enabled: bool,
    pub focusable: bool,
    /// From the Value pattern; `None` when the element has none (Word).
    pub read_only: Option<bool>,
    pub has_text: bool,
    /// UI Automation's framework id, as in `Field::framework`.
    pub framework: String,
}

const EDIT: i32 = 50004;
const DOCUMENT: i32 = 50030;
const COMBO_BOX: i32 = 50003;
/// Control types that never take typed text.
const NOT_TEXT: [i32; 15] = [
    50000, // button
    50002, // check box
    50005, // hyperlink
    50006, // image
    50007, // list item
    50008, // list
    50009, // menu
    50011, // menu item
    50013, // radio button
    50015, // slider
    50018, // tab
    50019, // tab item
    50024, // tree item
    50023, // tree
    50014, // scroll bar
];
/// Window classes of consoles and Windows Terminal.
const TERMINAL_CLASSES: [&str; 2] = ["TermControl", "ConsoleWindowClass"];

pub(crate) fn classify(f: &Facts) -> (FieldKind, Editable) {
    if TERMINAL_CLASSES.contains(&f.class.as_str()) {
        let e = if f.enabled {
            Editable::Yes
        } else {
            Editable::No
        };
        return (FieldKind::Terminal, e);
    }
    let kind = match f.control_type {
        EDIT => FieldKind::Edit,
        DOCUMENT => FieldKind::Document,
        COMBO_BOX if f.read_only == Some(false) => FieldKind::Edit,
        _ => FieldKind::Other,
    };
    let editable = if !f.enabled {
        Editable::No
    } else if kind == FieldKind::Other {
        if NOT_TEXT.contains(&f.control_type) {
            Editable::No
        } else {
            Editable::Unknown
        }
    } else {
        match f.read_only {
            // Firefox reports the read-only page, not the field, when the
            // page put the cursor in a field as it loaded (a search box, a
            // login form), and it has no caret to tell them apart. Not known.
            Some(true) if kind == FieldKind::Document && f.framework == "Gecko" => {
                Editable::Unknown
            }
            Some(true) => Editable::No,
            Some(false) => Editable::Yes,
            // Word: no Value pattern. A focusable document with text in it
            // is where the person types.
            None if f.has_text && f.focusable => Editable::Yes,
            None => Editable::Unknown,
        }
    };
    (kind, editable)
}

/// The last `max` characters of `before` and the first `max` of `after`,
/// with Windows line ends made `\n`.
pub(crate) fn trim(before: &str, after: &str, max: usize) -> Around {
    let before = before.replace("\r\n", "\n").replace('\r', "\n");
    let after = after.replace("\r\n", "\n").replace('\r', "\n");
    let skip = before.chars().count().saturating_sub(max);
    Around {
        before: before.chars().skip(skip).collect(),
        after: after.chars().take(max).collect(),
    }
}

// ---------------------------------------------------------------- worker

enum Ask {
    Field,
    Around(usize),
}

type Reply = Option<(Field, Option<Around>)>;

struct Job {
    ask: Ask,
    until: Instant,
    reply: Sender<Reply>,
}

fn worker() -> Option<&'static Sender<Job>> {
    static TX: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("uia".into())
            .spawn(move || {
                let Some(uia) = (unsafe { automation() }) else {
                    return;
                };
                for job in rx {
                    // Its caller has stopped waiting: skip it.
                    if Instant::now() > job.until {
                        continue;
                    }
                    let r = unsafe {
                        match job.ask {
                            Ask::Field => focused(&uia).map(|(f, _)| (f, None)),
                            Ask::Around(max) => focused(&uia).map(|(f, e)| {
                                // Only a field that says it takes text: an
                                // unknown one may be a page that is only read.
                                let a = if f.password || f.editable != Editable::Yes {
                                    None
                                } else {
                                    around(&e, max)
                                };
                                (f, a)
                            }),
                        }
                    };
                    let _ = job.reply.send(r);
                }
            })
            .ok()
            .map(|_| tx)
    })
    .as_ref()
}

fn ask(ask: Ask, limit: Duration) -> Reply {
    let (tx, rx) = mpsc::channel();
    let until = Instant::now() + limit;
    worker()?
        .send(Job {
            ask,
            until,
            reply: tx,
        })
        .ok()?;
    rx.recv_timeout(limit).ok().flatten()
}

/// The field that has keyboard focus, or `None` when UI Automation cannot
/// tell within `limit`.
pub fn focused_field(limit: Duration) -> Option<Field> {
    ask(Ask::Field, limit).map(|(f, _)| f)
}

/// The focused field and up to `max` characters on each side of the cursor.
/// The text is `None` for a password field, a field that does not say it
/// takes text, or one that does not expose its text.
pub fn text_around(max: usize, limit: Duration) -> Option<(Field, Option<Around>)> {
    ask(Ask::Around(max), limit)
}

/// Starts the worker and UI Automation ahead of the first dictation.
pub fn warm_up() {
    let _ = focused_field(Duration::from_millis(1));
}

// ---------------------------------------------------------------- UI Automation

unsafe fn automation() -> Option<IUIAutomation> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
            .ok()?;
        // Give up on an app that does not answer, instead of the default 20 s.
        if let Ok(u2) = uia.cast::<IUIAutomation2>() {
            let _ = u2.SetConnectionTimeout(1000);
            let _ = u2.SetTransactionTimeout(1000);
        }
        Some(uia)
    }
}

unsafe fn focused(uia: &IUIAutomation) -> Option<(Field, IUIAutomationElement)> {
    unsafe {
        let e = uia.GetFocusedElement().ok()?;
        let framework = e
            .CurrentFrameworkId()
            .map(|b| String::from_utf16_lossy(&b))
            .unwrap_or_default();
        let read_only = e
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()
            .and_then(|v| v.CurrentIsReadOnly().ok())
            .map(|b| b.as_bool());
        let facts = Facts {
            control_type: e.CurrentControlType().map(|c| c.0).unwrap_or(0),
            class: e
                .CurrentClassName()
                .map(|b| String::from_utf16_lossy(&b))
                .unwrap_or_default(),
            enabled: e.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
            focusable: e
                .CurrentIsKeyboardFocusable()
                .map(|b| b.as_bool())
                .unwrap_or(false),
            read_only,
            has_text: e
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .is_ok(),
            framework: framework.clone(),
        };
        let (kind, editable) = classify(&facts);
        let pid = e.CurrentProcessId().unwrap_or(0) as u32;
        let field = Field {
            process: crate::active_app::process_name(pid).unwrap_or_default(),
            framework,
            kind,
            editable,
            password: e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false),
        };
        Some((field, e))
    }
}

/// The text around the selection (or the caret), clamped to the field.
unsafe fn around(e: &IUIAutomationElement, max: usize) -> Option<Around> {
    unsafe {
        let tp = e
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let doc = tp.DocumentRange().ok()?;
        let sel = match tp.GetSelection() {
            Ok(a) if a.Length().unwrap_or(0) > 0 => a.GetElement(0).ok(),
            _ => None,
        };
        let sel = match sel {
            Some(s) => s,
            None => {
                let tp2 = e
                    .GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
                    .ok()?;
                let mut active = BOOL(0);
                tp2.GetCaretRange(&mut active).ok()?
            }
        };
        let n = i32::try_from(max).unwrap_or(i32::MAX);
        let start = TextPatternRangeEndpoint_Start;
        let end = TextPatternRangeEndpoint_End;

        let b = sel.Clone().ok()?;
        b.MoveEndpointByRange(end, &sel, start).ok()?;
        b.MoveEndpointByUnit(start, TextUnit_Character, -n).ok()?;
        if b.CompareEndpoints(start, &doc, start).ok()? < 0 {
            b.MoveEndpointByRange(start, &doc, start).ok()?;
        }
        let a = sel.Clone().ok()?;
        a.MoveEndpointByRange(start, &sel, end).ok()?;
        a.MoveEndpointByUnit(end, TextUnit_Character, n).ok()?;
        if a.CompareEndpoints(end, &doc, end).ok()? > 0 {
            a.MoveEndpointByRange(end, &doc, end).ok()?;
        }
        let cap = n.saturating_mul(2);
        let before = String::from_utf16_lossy(&b.GetText(cap).ok()?);
        let after = String::from_utf16_lossy(&a.GetText(cap).ok()?);
        Some(trim(&before, &after, max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(control_type: i32, read_only: Option<bool>) -> Facts {
        Facts {
            control_type,
            class: String::new(),
            enabled: true,
            focusable: true,
            read_only,
            has_text: true,
            framework: "Chrome".into(),
        }
    }

    #[test]
    fn text_boxes_and_documents_take_text_unless_read_only() {
        assert_eq!(
            classify(&facts(EDIT, Some(false))),
            (FieldKind::Edit, Editable::Yes)
        );
        assert_eq!(
            classify(&facts(EDIT, Some(true))),
            (FieldKind::Edit, Editable::No)
        );
        assert_eq!(
            classify(&facts(DOCUMENT, Some(false))),
            (FieldKind::Document, Editable::Yes)
        );
        // A web page that is only read.
        assert_eq!(
            classify(&facts(DOCUMENT, Some(true))),
            (FieldKind::Document, Editable::No)
        );
    }

    #[test]
    fn a_read_only_firefox_page_is_not_known() {
        // Firefox reports the page when the page itself focused a field as it
        // loaded, so its "read-only" says nothing about the field.
        let mut f = facts(DOCUMENT, Some(true));
        f.framework = "Gecko".into();
        assert_eq!(classify(&f), (FieldKind::Document, Editable::Unknown));
        // Its real fields keep their answer.
        let mut f = facts(EDIT, Some(true));
        f.framework = "Gecko".into();
        assert_eq!(classify(&f), (FieldKind::Edit, Editable::No));
    }

    #[test]
    fn a_word_document_without_a_value_pattern_takes_text() {
        assert_eq!(
            classify(&facts(DOCUMENT, None)),
            (FieldKind::Document, Editable::Yes)
        );
        let mut f = facts(DOCUMENT, None);
        f.has_text = false;
        assert_eq!(classify(&f), (FieldKind::Document, Editable::Unknown));
    }

    #[test]
    fn an_editable_combo_box_is_a_text_box() {
        // The search box of the new Outlook.
        assert_eq!(
            classify(&facts(COMBO_BOX, Some(false))),
            (FieldKind::Edit, Editable::Yes)
        );
        assert_eq!(
            classify(&facts(COMBO_BOX, None)),
            (FieldKind::Other, Editable::Unknown)
        );
    }

    #[test]
    fn buttons_and_lists_take_no_text_but_custom_controls_may() {
        assert_eq!(
            classify(&facts(50000, None)),
            (FieldKind::Other, Editable::No)
        );
        assert_eq!(
            classify(&facts(50008, None)),
            (FieldKind::Other, Editable::No)
        );
        // Telegram's chat area is a "group"; a game is a "pane".
        assert_eq!(
            classify(&facts(50026, None)),
            (FieldKind::Other, Editable::Unknown)
        );
        assert_eq!(
            classify(&facts(50033, None)),
            (FieldKind::Other, Editable::Unknown)
        );
    }

    #[test]
    fn terminals_are_known_by_their_class() {
        let mut f = facts(50020, None);
        f.class = "TermControl".into();
        assert_eq!(classify(&f), (FieldKind::Terminal, Editable::Yes));
        f.class = "ConsoleWindowClass".into();
        assert_eq!(classify(&f), (FieldKind::Terminal, Editable::Yes));
    }

    #[test]
    fn a_disabled_field_takes_no_text() {
        let mut f = facts(EDIT, Some(false));
        f.enabled = false;
        assert_eq!(classify(&f), (FieldKind::Edit, Editable::No));
    }

    #[test]
    fn trim_keeps_the_characters_next_to_the_cursor() {
        let a = trim("one two three", "four five six", 5);
        assert_eq!(a.before, "three");
        assert_eq!(a.after, "four ");
        // Counted in characters, not bytes: Bangla stays whole.
        let a = trim("আমি বাংলায়", "লিখি", 3);
        assert_eq!(a.before.chars().count(), 3);
        assert_eq!(a.after, "লিখ");
        let a = trim("line one\r\nline two", "\r\nnext", 100);
        assert_eq!(a.before, "line one\nline two");
        assert_eq!(a.after, "\nnext");
    }

    /// Reads the field in front. For a manual check: focus a field holding
    /// the text in VOCALIS_CTX_TEXT, then run
    /// `cargo test reads_the_focused_field -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the real focused field"]
    fn reads_the_focused_field() {
        let limit = Duration::from_millis(1500);
        let (field, around) = text_around(400, limit).expect("a focused field");
        println!(
            "process={} framework={} kind={:?} editable={:?} password={}",
            field.process, field.framework, field.kind, field.editable, field.password
        );
        let a = around.expect("text around the cursor");
        println!(
            "before={} after={} chars",
            a.before.chars().count(),
            a.after.chars().count()
        );
        if let Ok(text) = std::env::var("VOCALIS_CTX_TEXT") {
            let text = text.replace("\r\n", "\n");
            let joined = format!("{}{}", a.before, a.after);
            assert!(
                text.contains(&joined),
                "the text read runs outside the field"
            );
            println!("inside the field: yes");
        }
    }
}
