//! What the Diagnostics page shows: four checks and the timing of the last
//! dictations.
//!
//! Everything here is a number or a short fixed sentence. Never text that was
//! dictated, app names, window titles or the API key. The page asks for the
//! checks itself; nothing is sent anywhere on a schedule.

use std::collections::VecDeque;

use serde::Serialize;
use serde_json::{Value, json};

use crate::gemini::GeminiError;
use crate::hookwatch::{Health, Why};
use crate::hotkeys::HookCheck;

/// Dictations kept for the page.
pub const KEEP: usize = 20;

/// How long one dictation took. No words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timing {
    /// When it finished (ms since 1970).
    pub at: i64,
    /// How long the person spoke.
    pub recorded_ms: u64,
    /// From the end of the recording to the text being typed.
    pub wait_ms: u64,
    /// "hybrid", "audio", "stream", ...
    pub engine: String,
}

/// The last `KEEP` timings, in memory only.
#[derive(Default)]
pub struct Timings(VecDeque<Timing>);

impl Timings {
    pub fn push(&mut self, t: Timing) {
        self.0.push_back(t);
        while self.0.len() > KEEP {
            self.0.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Timing> {
        self.0.iter().rev().cloned().collect()
    }
}

/// Middle value of the waits, or None for no dictations.
pub fn median_wait(list: &[Timing]) -> Option<u64> {
    let mut w: Vec<u64> = list.iter().map(|t| t.wait_ms).collect();
    if w.is_empty() {
        return None;
    }
    w.sort_unstable();
    Some(w[w.len() / 2])
}

fn check(state: &str, detail: impl Into<String>) -> Value {
    json!({ "state": state, "detail": detail.into() })
}

/// `state` is "ok", "bad" or "unknown" (could not be tested).
pub fn key_check(has_key: bool, result: &Result<(Vec<String>, Vec<String>), GeminiError>) -> Value {
    if !has_key {
        return check("bad", "No API key is saved. Add one in Settings.");
    }
    match result {
        Ok(_) => check("ok", "Gemini accepted your key."),
        Err(e) => check("bad", format!("{}.", e.message.trim_end_matches('.'))),
    }
}

pub fn model_check(
    result: &Result<(Vec<String>, Vec<String>), GeminiError>,
    text_model: &str,
    live_model: &str,
) -> Value {
    let Ok((text, live)) = result else {
        return check(
            "unknown",
            "Not tested: Gemini could not be reached with your key.",
        );
    };
    let has = |list: &[String], m: &str| list.iter().any(|x| x == m);
    match (has(text, text_model), has(live, live_model)) {
        (true, true) => check("ok", "The models you chose are available."),
        (false, true) => check(
            "bad",
            format!("{text_model} is not available for your key. Choose another in Settings."),
        ),
        (true, false) => check(
            "bad",
            format!("{live_model} is not available for your key. Choose another in Settings."),
        ),
        (false, false) => check(
            "bad",
            "Neither model you chose is available for your key. Choose others in Settings.",
        ),
    }
}

pub fn mic_check(devices: &[String], chosen: &str) -> Value {
    if devices.is_empty() {
        return check(
            "bad",
            "No microphone found. Plug one in and check Windows Settings > Privacy > Microphone.",
        );
    }
    if chosen != "default" && !devices.iter().any(|d| d == chosen) {
        return check(
            "bad",
            "The microphone you chose is not connected. Choose another in Settings.",
        );
    }
    let n = devices.len();
    check(
        "ok",
        if n == 1 {
            "1 microphone found.".to_string()
        } else {
            format!("{n} microphones found.")
        },
    )
}

/// `check`: the test just made (None if the hook never started).
pub fn hook_check(check_now: Option<HookCheck>, health: Option<(Health, bool)>) -> Value {
    let (Some(c), Some((h, installed))) = (check_now, health) else {
        return check("bad", "The shortcut hook did not start. Restart Vocalis.");
    };
    let again = match (h.reinstalls, h.last_reason) {
        (0, _) => String::new(),
        (n, Some(Why::Resume)) => {
            format!(" Installed again {n} time(s) since Vocalis started, after sleep.")
        }
        (n, _) => format!(" Installed again {n} time(s) since Vocalis started."),
    };
    if !installed {
        return check(
            "bad",
            format!("The shortcut hook is not installed; trying again.{again}"),
        );
    }
    match c {
        HookCheck::Working => check("ok", format!("The shortcut hook is working.{again}")),
        HookCheck::Reinstalled => check(
            "bad",
            "The shortcut hook did not answer, so it was installed again. Check once more.",
        ),
        HookCheck::Unknown => check(
            "unknown",
            format!(
                "Could not test now (locked screen or a window with higher privileges).{again}"
            ),
        ),
    }
}

/// The page before any check was asked for.
pub fn timings_only(timings: &[Timing]) -> Value {
    json!({ "timings": timings, "medianWaitMs": median_wait(timings) })
}

pub fn report(checks: [(&str, Value); 4], timings: &[Timing]) -> Value {
    let mut out = serde_json::Map::new();
    for (k, v) in checks {
        out.insert(k.to_string(), v);
    }
    out.insert(
        "timings".into(),
        serde_json::to_value(timings).unwrap_or_default(),
    );
    out.insert("medianWaitMs".into(), json!(median_wait(timings)));
    Value::Object(out)
}

// ---------------------------------------------------------------- the saved report

/// Settings that say how Vocalis is set up and hold nothing personal. An
/// allowlist: a new setting stays out of the report until it is added here.
/// Never the word lists, Modes and their text, keys, server addresses,
/// microphone names or anything with a path.
const REPORT_SETTINGS: &[&str] = &[
    "engine",
    "liveModel",
    "textModel",
    "provider",
    "openaiModel",
    "openaiAudio",
    "anthropicModel",
    "languages",
    "outputLanguage",
    "englishWords",
    "cleanup",
    "defaultStyle",
    "termPacks",
    "banglaDates",
    "bnNumbers",
    "learnFromEdits",
    "historyEnabled",
    "historyRetentionDays",
    "keepAudio",
    "audioRetentionDays",
    "insertMethod",
    "restoreClipboard",
    "typingGuard",
    "fieldContext",
    "inlineCommands",
    "historyLock",
    "voiceCommands",
    "questionTone",
    "localApi",
    "speechEngine",
    "pauseDetection",
    "localModel",
    "trailingSpace",
    "sounds",
    "livePreview",
    "streamTyping",
    "muteAudio",
    "launchAtLogin",
    "uiLanguage",
    "autoUpdate",
    "maxRecordSeconds",
    "silenceStopSeconds",
    "toggleMode",
    "paused",
    "hotkeys",
];

/// A report the person saves and attaches to a bug report themselves.
/// `settings` is the whole settings object; only `REPORT_SETTINGS` are kept.
pub fn bundle(settings: &Value, facts: Value, checks: Value, timings: &[Timing]) -> Value {
    let kept: serde_json::Map<String, Value> = REPORT_SETTINGS
        .iter()
        .filter_map(|k| settings.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect();
    json!({
        "kind": "vocalis-diagnostics",
        "version": 1,
        "about": "Made by Vocalis for a bug report. No dictated text, keys, word lists, snippets, Modes, app names, window titles or paths.",
        "facts": facts,
        "settings": kept,
        "checks": checks,
        "timings": timings,
        "medianWaitMs": median_wait(timings),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gemini::Kind;

    fn t(wait: u64) -> Timing {
        Timing {
            at: 1,
            recorded_ms: 2000,
            wait_ms: wait,
            engine: "hybrid".into(),
        }
    }

    #[test]
    fn the_windows_version_is_the_real_one() {
        let v = crate::win::windows_version();
        let major: u32 = v.split('.').next().unwrap().parse().unwrap();
        assert!(major >= 10, "{v}");
    }

    #[test]
    fn the_report_keeps_only_harmless_settings() {
        let mut settings = serde_json::to_value(crate::store::defaults()).unwrap();
        settings["dictionary"] = json!(["Zentrix"]);
        settings["snippets"] = json!([{ "trigger": "addr", "text": "House 7" }]);
        settings["openaiBaseUrl"] = json!("http://10.0.0.5:8080/v1");
        settings["micDeviceId"] = json!("Studio mic of Rahim");
        let r = bundle(&settings, json!({ "app": "1.0" }), json!({}), &[t(500)]);
        let text = r.to_string();
        for secret in ["Zentrix", "House 7", "10.0.0.5", "Rahim"] {
            assert!(!text.contains(secret), "{secret}");
        }
        let kept = r["settings"].as_object().unwrap();
        assert!(kept.contains_key("speechEngine") && kept.contains_key("hotkeys"));
        for gone in [
            "dictionary",
            "snippets",
            "corrections",
            "modes",
            "appStyles",
            "micDeviceId",
            "openaiBaseUrl",
            "pill",
        ] {
            assert!(!kept.contains_key(gone), "{gone}");
        }
        // Every name in the list is a real setting, so none is silently lost.
        for k in REPORT_SETTINGS {
            assert!(settings.get(*k).is_some(), "{k}");
        }
        assert_eq!(r["medianWaitMs"], 500);
    }

    fn state(v: &Value) -> &str {
        v["state"].as_str().unwrap()
    }

    #[test]
    fn only_the_last_twenty_are_kept_newest_first() {
        let mut ts = Timings::default();
        for i in 0..30 {
            ts.push(t(i));
        }
        let l = ts.list();
        assert_eq!(l.len(), KEEP);
        assert_eq!(l[0].wait_ms, 29);
        assert_eq!(l[KEEP - 1].wait_ms, 10);
        ts.clear();
        assert!(ts.list().is_empty());
    }

    #[test]
    fn the_median_is_the_middle_wait() {
        assert_eq!(median_wait(&[]), None);
        assert_eq!(median_wait(&[t(900)]), Some(900));
        assert_eq!(median_wait(&[t(5000), t(100), t(300)]), Some(300));
    }

    #[test]
    fn key_and_model_checks_say_what_to_do() {
        let ok: Result<_, GeminiError> = Ok((
            vec!["gemini-3.5-flash-lite".to_string()],
            vec!["gemini-3.5-transcribe-live".to_string()],
        ));
        assert_eq!(state(&key_check(true, &ok)), "ok");
        assert_eq!(state(&key_check(false, &ok)), "bad");
        assert_eq!(
            state(&model_check(
                &ok,
                "gemini-3.5-flash-lite",
                "gemini-3.5-transcribe-live"
            )),
            "ok"
        );
        let m = model_check(&ok, "gemini-old", "gemini-3.5-transcribe-live");
        assert_eq!(state(&m), "bad");
        assert!(m["detail"].as_str().unwrap().contains("gemini-old"));
        assert_eq!(state(&model_check(&ok, "a", "b")), "bad");

        let err: Result<(Vec<String>, Vec<String>), _> =
            Err(GeminiError::new("No internet connection", Kind::Network));
        let k = key_check(true, &err);
        assert_eq!(state(&k), "bad");
        assert_eq!(k["detail"], "No internet connection.");
        assert_eq!(state(&model_check(&err, "a", "b")), "unknown");
    }

    #[test]
    fn mic_check_covers_missing_and_chosen_devices() {
        let two = vec!["Microphone (USB)".to_string(), "Headset".to_string()];
        assert_eq!(state(&mic_check(&[], "default")), "bad");
        assert_eq!(mic_check(&two, "default")["detail"], "2 microphones found.");
        assert_eq!(state(&mic_check(&two, "Headset")), "ok");
        assert_eq!(state(&mic_check(&two, "Gone")), "bad");
        assert_eq!(
            mic_check(&two[..1], "default")["detail"],
            "1 microphone found."
        );
        // The names themselves are not repeated.
        assert!(!mic_check(&two, "Gone").to_string().contains("Gone"));
    }

    #[test]
    fn hook_check_covers_every_answer() {
        let h = |reinstalls, last_reason| {
            (
                Health {
                    verified_ms_ago: None,
                    reinstalls,
                    last_reason,
                    gave_up: false,
                },
                true,
            )
        };
        assert_eq!(state(&hook_check(None, None)), "bad");
        let ok = hook_check(Some(HookCheck::Working), Some(h(0, None)));
        assert_eq!(state(&ok), "ok");
        assert_eq!(ok["detail"], "The shortcut hook is working.");
        let again = hook_check(Some(HookCheck::Working), Some(h(2, Some(Why::Resume))));
        assert!(again["detail"].as_str().unwrap().contains("2 time(s)"));
        assert_eq!(
            state(&hook_check(
                Some(HookCheck::Reinstalled),
                Some(h(1, Some(Why::Dead)))
            )),
            "bad"
        );
        assert_eq!(
            state(&hook_check(Some(HookCheck::Unknown), Some(h(0, None)))),
            "unknown"
        );
        let (health, _) = h(0, None);
        assert_eq!(
            state(&hook_check(Some(HookCheck::Working), Some((health, false)))),
            "bad"
        );
    }

    #[test]
    fn the_report_holds_numbers_and_fixed_sentences_only() {
        let timings = [t(1200), t(800)];
        let r = report(
            [
                ("key", key_check(true, &Ok((vec![], vec![])))),
                ("model", model_check(&Ok((vec![], vec![])), "a", "b")),
                ("mic", mic_check(&["USB mic".to_string()], "default")),
                ("hook", hook_check(None, None)),
            ],
            &timings,
        );
        assert_eq!(r["timings"][0]["waitMs"], 1200);
        assert_eq!(r["medianWaitMs"], 1200);
        // A timing has exactly these fields.
        let mut keys: Vec<_> = r["timings"][0]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(keys, ["at", "engine", "recordedMs", "waitMs"]);
    }
}
