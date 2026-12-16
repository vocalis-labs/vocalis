//! Apps where Vocalis works differently: the list in `compat/apps.json` at
//! the top of the repository. It is built into the app, so the signed
//! release covers it, and anyone can add an app by pull request. The tests
//! below check every change to it.

use serde::Deserialize;
use std::collections::HashSet;
use std::sync::LazyLock;

const SOURCE: &str = include_str!("../../compat/apps.json");

/// Where reports of an app that does not work go.
const NEW_ISSUE: &str = "https://github.com/vocalis-labs/vocalis/issues/new";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[allow(dead_code)]
    about: String,
    apps: Vec<App>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Lower-case executable name, e.g. "notepad.exe".
    pub process: String,
    pub name: String,
    /// Paste the text: the app garbles typed keys.
    #[serde(default)]
    pub paste: bool,
    /// A terminal: Ctrl+C stops the running program, and it is not prose.
    #[serde(default)]
    pub terminal: bool,
    /// Never read the text around the cursor here.
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    #[allow(dead_code)]
    pub why: String,
}

static APPS: LazyLock<Vec<App>> = LazyLock::new(|| match parse(SOURCE) {
    Ok(apps) => apps,
    Err(e) => {
        // The tests stop a bad list from being merged; this is a last resort.
        eprintln!("[vocalis] compat/apps.json: {e}");
        Vec::new()
    }
});

fn parse(src: &str) -> Result<Vec<App>, String> {
    let list: List = serde_json::from_str(src).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    for a in &list.apps {
        let p = &a.process;
        let ok_name = p.len() > 4
            && p.ends_with(".exe")
            && p.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_')
            });
        if !ok_name {
            return Err(format!(
                "\"{p}\": use the lower-case file name, like \"notepad.exe\""
            ));
        }
        if a.name.trim().is_empty() || a.name.len() > 60 {
            return Err(format!("\"{p}\": give a name of up to 60 characters"));
        }
        if !(a.paste || a.terminal || a.private) {
            return Err(format!("\"{p}\": set paste, terminal or private"));
        }
        if !seen.insert(p.as_str()) {
            return Err(format!("\"{p}\" is listed twice"));
        }
    }
    Ok(list.apps)
}

fn find(process: &str) -> Option<&'static App> {
    APPS.iter().find(|a| a.process == process)
}

/// Whether text is pasted in this app instead of typed.
pub fn paste_only(process: &str) -> bool {
    find(process).is_some_and(|a| a.paste)
}

pub fn is_terminal(process: &str) -> bool {
    find(process).is_some_and(|a| a.terminal)
}

/// Whether the text around the cursor may be read in this app.
pub fn may_read_near_cursor(process: &str) -> bool {
    find(process).is_none_or(|a| !a.terminal && !a.private)
}

/// What Vocalis already does differently in this app, for a report.
fn listed_as(process: &str) -> String {
    match find(process) {
        None => "not listed".into(),
        Some(a) => [
            (a.paste, "paste"),
            (a.terminal, "terminal"),
            (a.private, "private"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, k)| *k)
        .collect::<Vec<_>>()
        .join(", "),
    }
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A new GitHub issue about an app that does not work with Vocalis, filled
/// in with the app's file name and name, the Vocalis version and how text
/// goes in. Never the window title or anything dictated.
pub fn report_url(process: &str, name: &str, how_text_goes_in: &str) -> String {
    let name = if name.is_empty() { process } else { name };
    let fields = [
        ("template", "app.yml".to_string()),
        ("title", format!("Doesn't work in {name} ({process})")),
        ("app", process.to_string()),
        ("vocalis", env!("CARGO_PKG_VERSION").to_string()),
        ("method", how_text_goes_in.to_string()),
        ("listed", listed_as(process)),
    ];
    let query: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect();
    format!("{NEW_ISSUE}?{}", query.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_in_the_repository_is_valid() {
        let apps = parse(SOURCE).expect("compat/apps.json");
        assert!(apps.len() >= 18, "{}", apps.len());
        assert_eq!(APPS.len(), apps.len());
    }

    #[test]
    fn the_list_says_how_each_app_is_handled() {
        assert!(paste_only("notepad.exe"));
        assert!(!paste_only("code.exe"));
        assert!(is_terminal("windowsterminal.exe") && is_terminal("pwsh.exe"));
        assert!(!is_terminal("notepad.exe"));
        assert!(!may_read_near_cursor("keepassxc.exe"));
        assert!(!may_read_near_cursor("cmd.exe"));
        assert!(may_read_near_cursor("notepad.exe") && may_read_near_cursor("chrome.exe"));
    }

    #[test]
    fn mistakes_in_the_list_are_caught() {
        let one = |app: &str| parse(&format!(r#"{{"about":"","apps":[{app}]}}"#));
        assert!(one(r#"{"process":"Notepad.exe","name":"N","paste":true}"#).is_err());
        assert!(one(r#"{"process":"notepad","name":"N","paste":true}"#).is_err());
        assert!(one(r#"{"process":"c:\\x\\a.exe","name":"N","paste":true}"#).is_err());
        assert!(one(r#"{"process":"a.exe","name":"","paste":true}"#).is_err());
        assert!(one(r#"{"process":"a.exe","name":"A"}"#).is_err(), "no flag");
        assert!(one(r#"{"process":"a.exe","name":"A","paste":true,"typo":1}"#).is_err());
        assert!(one(r#"{"process":"a.exe","name":"A","paste":true},{"process":"a.exe","name":"A","private":true}"#).is_err());
        assert!(one(r#"{"process":"my-app_2.exe","name":"A","terminal":true}"#).is_ok());
    }

    #[test]
    fn a_report_carries_the_app_and_versions_only() {
        let url = report_url("notepad.exe", "Notepad", "type");
        assert!(
            url.starts_with("https://github.com/vocalis-labs/vocalis/issues/new?template=app.yml&")
        );
        assert!(url.contains("&app=notepad.exe&"));
        assert!(url.contains("title=Doesn%27t%20work%20in%20Notepad%20%28notepad.exe%29"));
        assert!(url.contains(&format!("vocalis={}", env!("CARGO_PKG_VERSION"))));
        assert!(url.contains("&method=type&listed=paste"));
        let other = report_url("some app.exe", "", "paste");
        assert!(
            other.contains("title=Doesn%27t%20work%20in%20some%20app.exe%20%28some%20app.exe%29")
        );
        assert!(other.ends_with("listed=not%20listed"));
    }
}
