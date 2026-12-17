//! Quality Lab: run the person's corrected dictations through each engine
//! again and measure how close each comes to their own corrections.
//!
//! The ground truth is what the person fixed in History (their saved
//! recording and their corrected text). A run hands each engine's text back
//! to the page that asked, so the person can see where it differs from their
//! correction; nothing here logs or stores a dictation's words.
//!
//! History can also run one dictation again with another style or model, to
//! compare it with the text it has now. That is not saved either.

use super::*;

/// At most this many dictations are used (the newest corrected ones).
pub const MAX_ENTRIES: usize = 20;
/// Fewer than this say too little about an engine.
pub const MIN_ENTRIES: usize = 3;
/// The engines compared, as Settings names them. "local" (the model on this
/// PC, then a text-only tidy) joins them when a local model is downloaded.
pub const ENGINES: [&str; 3] = ["hybrid", "audio", "live-raw"];

// Rough public prices in US dollars per million tokens, for a Flash-class
// model. They only size the warning before a run; plans differ and free
// keys are not charged.
const USD_AUDIO_IN: f64 = 1.0;
const USD_TEXT_IN: f64 = 0.30;
const USD_OUT: f64 = 2.5;
/// Gemini reads audio at 32 tokens a second; the instructions add about this.
const AUDIO_TOKENS_PER_SEC: f64 = 32.0;
const PROMPT_TOKENS: f64 = 1200.0;
/// Hybrid usually needs one request, sometimes two.
const HYBRID_CALLS: f64 = 1.3;
/// Pause between requests, to stay under rate limits.
const GAP_MS: u64 = if cfg!(test) { 1 } else { 300 };
/// The styles a dictation can be run again with, as Settings names them.
pub const STYLES: [&str; 6] = ["auto", "formal", "casual", "code", "brief", "verbatim"];

fn norm(text: &str) -> Vec<String> {
    memory::words(text)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect()
}

/// Edit distance between two word lists.
fn distance(a: &[String], b: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = (diag + usize::from(x != y)).min(up + 1).min(row[j] + 1);
            diag = up;
        }
    }
    row[b.len()]
}

/// Word error rate: the words to change, add or drop to turn `heard` into
/// `reference`, as a share of the reference. Case and punctuation are not
/// counted. None when the reference has no words.
pub fn wer(reference: &str, heard: &str) -> Option<f64> {
    let r = norm(reference);
    if r.is_empty() {
        return None;
    }
    Some(distance(&r, &norm(heard)) as f64 / r.len() as f64)
}

fn median(v: &mut [u64]) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// What was measured for one engine.
#[derive(Default, Clone, Debug)]
struct Tally {
    wers: Vec<f64>,
    ms: Vec<u64>,
    calls: usize,
    errors: usize,
}

impl Tally {
    fn json(&mut self, engine: &str) -> Value {
        let n = self.wers.len();
        json!({
            "engine": engine,
            "n": n,
            "wer": if n == 0 { Value::Null } else { json!(self.wers.iter().sum::<f64>() / n as f64) },
            "medianMs": median(&mut self.ms),
            "calls": self.calls,
            "errors": self.errors,
        })
    }
}

/// Requests and tokens, added up to size the warning before a run.
#[derive(Default)]
struct Cost {
    calls: f64,
    text_in: f64,
    audio_in: f64,
    out: f64,
}

impl Cost {
    /// One request that listens to the recording.
    fn listen(&mut self, e: &HistoryEntry) {
        self.calls += 1.0;
        self.audio_in += e.duration_ms as f64 / 1000.0 * AUDIO_TOKENS_PER_SEC;
        self.text_in += PROMPT_TOKENS;
        self.out += prompts::count_words(&e.text) as f64 * 2.0 + 30.0;
    }

    /// Tidying up the live words: usually one request, sometimes two.
    fn tidy(&mut self, e: &HistoryEntry) {
        let said = prompts::count_words(&e.text) as f64;
        self.calls += HYBRID_CALLS;
        self.text_in += HYBRID_CALLS * (PROMPT_TOKENS + prompts::count_words(&e.raw) as f64 * 2.0);
        self.out += HYBRID_CALLS * (said * 2.0 + 30.0);
    }

    fn json(&self) -> Value {
        let usd = self.audio_in / 1e6 * USD_AUDIO_IN
            + self.text_in / 1e6 * USD_TEXT_IN
            + self.out / 1e6 * USD_OUT;
        json!({
            "calls": self.calls.ceil() as u64,
            "tokens": (self.audio_in + self.text_in + self.out).round() as u64,
            // Rounded up to a hundredth of a cent, so a small run can say
            // "under 1 cent" instead of a whole one.
            "usd": (usd * 10_000.0).ceil() / 10_000.0,
        })
    }
}

/// A rough size and cost for running the dictations through every engine.
fn estimate(entries: &[HistoryEntry]) -> Value {
    let mut c = Cost::default();
    for e in entries {
        c.listen(e);
        if !e.raw.is_empty() {
            c.tidy(e);
        }
    }
    c.json()
}

/// Running one dictation again tidies its live words, or listens to the
/// recording when there are none.
fn estimate_one(e: &HistoryEntry) -> Value {
    let mut c = Cost::default();
    if e.raw.trim().is_empty() {
        c.listen(e);
    } else {
        c.tidy(e);
    }
    c.json()
}

/// A model name as Gemini spells them: no spaces, not absurdly long.
fn plausible_model(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 100
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._/".contains(c))
}

impl Controller {
    /// Asks a run in progress to stop after the request it is waiting for.
    pub fn lab_stop(&self) {
        self.lab_stop.store(true, Ordering::SeqCst);
    }

    /// The dictations the lab would use: corrected by the person, with their
    /// recording kept. Newest first.
    fn lab_entries(&self) -> Vec<HistoryEntry> {
        self.store
            .lock()
            .unwrap()
            .query_history("", usize::MAX)
            .into_iter()
            .filter(|e| e.edited == Some(true) && e.has_audio && !e.text.trim().is_empty())
            .take(MAX_ENTRIES)
            .collect()
    }

    /// The engines a run compares now.
    fn engines_now(&self, settings: &Settings) -> Vec<&'static str> {
        let mut v = ENGINES.to_vec();
        let model = crate::local::chosen(&settings.local_model, &settings.languages);
        if self.ai.local_ready(model) {
            v.push("local");
        }
        v
    }

    /// What a run would involve, to show before asking for consent.
    pub fn lab_plan(&self) -> Value {
        let entries = self.lab_entries();
        let mut plan = estimate(&entries);
        plan["ok"] = json!(true);
        plan["entries"] = json!(entries.len());
        plan["enough"] = json!(entries.len() >= MIN_ENTRIES);
        plan["min"] = json!(MIN_ENTRIES);
        plan["engines"] = json!(self.engines_now(&self.settings()));
        plan
    }

    /// Runs every engine over the corrected dictations. `consent` must be
    /// true: the recordings are sent to the AI provider again. `progress` is
    /// told (done, total) after each dictation.
    pub async fn lab_run(
        &self,
        consent: bool,
        progress: impl Fn(usize, usize) + Send + Sync,
    ) -> Value {
        if !consent {
            return json!({ "ok": false, "error": "Agree to the test first" });
        }
        if self.is_recording() || self.busy() {
            return json!({ "ok": false, "error": "Finish dictating first" });
        }
        if self.lab_running.swap(true, Ordering::SeqCst) {
            return json!({ "ok": false, "error": "The test is already running" });
        }
        self.lab_stop.store(false, Ordering::SeqCst);
        let out = self.lab_loop(&progress).await;
        self.lab_running.store(false, Ordering::SeqCst);
        out
    }

    async fn lab_loop(&self, progress: &(impl Fn(usize, usize) + Send + Sync)) -> Value {
        let entries = self.lab_entries();
        if entries.len() < MIN_ENTRIES {
            return json!({ "ok": false, "error": "Correct a few more dictations in History first" });
        }
        let base = self.settings();
        let engines = self.engines_now(&base);
        let mut tallies: Vec<Tally> = vec![Tally::default(); engines.len()];
        // Each dictation with what every engine wrote, for the page only.
        let mut details: Vec<Value> = Vec::new();
        let mut stopped = false;
        let mut failure: Option<String> = None;
        let total = entries.len();
        'entries: for (done, entry) in entries.iter().enumerate() {
            if self.lab_stop.load(Ordering::SeqCst) {
                stopped = true;
                break;
            }
            let pcm = self.store.lock().unwrap().load_audio(&entry.id);
            let Some(pcm) = pcm else { continue };
            let mut outputs: Vec<Value> = Vec::new();
            for (i, engine) in engines.iter().enumerate() {
                // Without the live words of the day there is nothing for
                // these two to work from.
                if matches!(*engine, "hybrid" | "live-raw") && entry.raw.trim().is_empty() {
                    continue;
                }
                let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
                let s = Arc::new(Session::new(id, "dictate", None, None, None, 1.0));
                let mut settings = base.clone();
                let local = *engine == "local";
                if local {
                    settings.speech_engine = "local".into();
                } else {
                    settings.engine = engine.to_string();
                    settings.speech_engine = "gemini".into();
                }
                let style =
                    prompts::resolve_style(None, &settings.app_styles, &settings.default_style);
                let before = self.ai_calls.load(Ordering::SeqCst);
                *self.last_ai_error.lock().unwrap() = None;
                let t0 = Instant::now();
                // The local model writes the recording on this PC; only
                // its text goes on, as in a local dictation.
                let heard = if local {
                    let job = LocalJob {
                        model: crate::local::chosen(&settings.local_model, &settings.languages)
                            .to_string(),
                        pcm: Arc::new(pcm.clone()),
                        languages: settings.languages.clone(),
                        words: settings.dictionary.clone(),
                    };
                    self.ai
                        .local_transcribe(job, s.cancel.clone())
                        .await
                        .map_err(|e| GeminiError::new(e, Kind::Api))
                } else {
                    Ok(entry.raw.trim().to_string())
                };
                let r = match heard {
                    Ok(heard) if local && heard.is_empty() => Ok(Outcome {
                        text: String::new(),
                        language: String::new(),
                        engine: "local",
                        warning: None,
                        style: String::new(),
                    }),
                    Ok(heard) => {
                        self.run_dictation(
                            &s,
                            &pcm,
                            &heard,
                            &settings,
                            &style,
                            &entry.app,
                            *engine == "audio",
                        )
                        .await
                    }
                    Err(e) => Err(e),
                };
                let ms = t0.elapsed().as_millis() as u64;
                let t = &mut tallies[i];
                t.calls += self.ai_calls.load(Ordering::SeqCst) - before;
                let last = self.last_ai_error.lock().unwrap().clone();
                let fatal = |e: &Option<GeminiError>| {
                    e.as_ref()
                        .is_some_and(|e| matches!(e.kind, Kind::Auth | Kind::Quota | Kind::Blocked))
                };
                match r {
                    Ok(o) if o.warning.is_none() => {
                        let w = wer(&entry.text, &o.text);
                        if let Some(w) = w {
                            t.wers.push(w);
                            t.ms.push(ms);
                        }
                        outputs.push(json!({ "engine": engine, "text": o.text, "wer": w }));
                    }
                    Ok(_) => {
                        t.errors += 1;
                        outputs.push(json!({ "engine": engine, "text": null, "wer": null }));
                        // The engine fell back to the raw words: not a fair
                        // score, and if it was the key or quota, stop here.
                        if fatal(&last) {
                            failure = last.map(|e| e.message);
                            break 'entries;
                        }
                    }
                    Err(e) => {
                        t.errors += 1;
                        outputs.push(json!({ "engine": engine, "text": null, "wer": null }));
                        if fatal(&Some(e.clone())) {
                            failure = Some(e.message);
                            break 'entries;
                        }
                    }
                }
                if *engine != "live-raw" {
                    sleep(GAP_MS).await;
                }
            }
            if !outputs.is_empty() {
                details.push(json!({
                    "id": entry.id,
                    "ts": entry.ts,
                    "app": entry.app,
                    "reference": entry.text,
                    "outputs": outputs,
                }));
            }
            progress(done + 1, total);
        }
        let results: Vec<Value> = engines
            .iter()
            .zip(tallies.iter_mut())
            .map(|(e, t)| t.json(e))
            .collect();
        json!({
            "ok": true,
            "entries": total,
            "stopped": stopped,
            "failure": failure,
            "results": results,
            "details": details,
        })
    }

    /// What running one dictation again would cost, to show before asking.
    pub fn rerun_plan(&self, id: &str) -> Value {
        let Some(e) = self.store.lock().unwrap().get_history(id).cloned() else {
            return json!({ "ok": false, "error": "This dictation no longer exists" });
        };
        if !e.has_audio {
            return json!({ "ok": false, "error": "The recording for this dictation was not kept" });
        }
        let mut plan = estimate_one(&e);
        plan["ok"] = json!(true);
        plan
    }

    /// Runs one dictation from History again with another style and, with
    /// Gemini, another model (empty keeps the one in Settings). Nothing is
    /// typed or saved: the text goes back to the page to compare. `consent`
    /// must be true, since the recording or its words go to the provider.
    pub async fn rerun_entry(&self, id: &str, style: &str, model: &str, consent: bool) -> Value {
        if !consent {
            return json!({ "ok": false, "error": "Agree to send the recording first" });
        }
        if !STYLES.contains(&style) {
            return json!({ "ok": false, "error": "Unknown style" });
        }
        let model = model.trim();
        if !model.is_empty() && !plausible_model(model) {
            return json!({ "ok": false, "error": "Unknown model" });
        }
        if self.is_recording() || self.busy() {
            return json!({ "ok": false, "error": "Finish dictating first" });
        }
        if self.lab_running.swap(true, Ordering::SeqCst) {
            return json!({ "ok": false, "error": "Another run is still going" });
        }
        let out = self.rerun_once(id, style, model).await;
        self.lab_running.store(false, Ordering::SeqCst);
        out
    }

    async fn rerun_once(&self, id: &str, style: &str, model: &str) -> Value {
        let (entry, pcm) = {
            let store = self.store.lock().unwrap();
            let Some(e) = store.get_history(id).cloned() else {
                return json!({ "ok": false, "error": "This dictation no longer exists" });
            };
            let pcm = if e.has_audio {
                store.load_audio(id)
            } else {
                None
            };
            (e, pcm)
        };
        let Some(pcm) = pcm else {
            return json!({ "ok": false, "error": "The recording for this dictation was not kept" });
        };
        let live = entry.raw.trim();
        let mut settings = self.settings();
        // The chosen style decides, even when clean-up is off in Settings.
        settings.cleanup = true;
        settings.engine = if live.is_empty() { "audio" } else { "hybrid" }.into();
        if !model.is_empty() {
            settings.text_model = model.to_string();
        }
        let sid = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let s = Arc::new(Session::new(sid, "dictate", None, None, None, 1.0));
        *self.last_ai_error.lock().unwrap() = None;
        let r = self
            .run_dictation(
                &s,
                &pcm,
                live,
                &settings,
                style,
                &entry.app,
                live.is_empty(),
            )
            .await;
        match r {
            Ok(o) if o.warning.is_none() && !o.text.trim().is_empty() => json!({
                "ok": true,
                "text": o.text.trim(),
                "style": style,
                "model": if settings.provider == "gemini" { settings.text_model.clone() } else { String::new() },
                "provider": settings.provider,
            }),
            Ok(o) if o.warning.is_none() => {
                json!({ "ok": false, "error": "No speech detected in the recording" })
            }
            // It fell back to the live words: say why instead.
            Ok(_) => {
                let why = self.last_ai_error.lock().unwrap().clone();
                json!({ "ok": false, "error": why.map_or_else(|| "Something went wrong".to_string(), |e| e.message) })
            }
            Err(e) => json!({ "ok": false, "error": e.message }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_error_rate_counts_changed_added_and_dropped_words() {
        assert_eq!(wer("one two three four", "one two three four"), Some(0.0));
        assert_eq!(wer("one two three four", "one two tree four"), Some(0.25));
        assert_eq!(wer("one two three four", "one two three"), Some(0.25));
        assert_eq!(wer("one two", "one two three four"), Some(1.0));
        assert_eq!(wer("one two", ""), Some(1.0));
        assert_eq!(wer("", "anything"), None);
    }

    #[test]
    fn word_error_rate_ignores_case_and_punctuation() {
        assert_eq!(
            wer("Hello, World! It's fine.", "hello world it's fine"),
            Some(0.0)
        );
    }

    #[test]
    fn word_error_rate_works_on_bangla() {
        let said = "আমি আজ ঢাকায় যাচ্ছি";
        assert_eq!(wer(said, said), Some(0.0));
        assert_eq!(wer(said, "আমি আজ ঢাকা যাচ্ছি"), Some(0.25));
    }

    #[test]
    fn one_run_again_tidies_the_live_words_or_listens() {
        let mut e = HistoryEntry {
            has_audio: true,
            text: "one two three".into(),
            duration_ms: 10_000,
            ..Default::default()
        };
        assert_eq!(estimate_one(&e)["calls"], 1);
        e.raw = "one two three".into();
        assert_eq!(estimate_one(&e)["calls"], 2);
        // Running every engine costs more than running one.
        assert!(estimate(&[e.clone()])["usd"].as_f64() >= estimate_one(&e)["usd"].as_f64());
        // One short dictation costs well under a cent.
        assert!(estimate_one(&e)["usd"].as_f64().unwrap() < 0.01);
    }

    #[test]
    fn only_plausible_model_names_are_sent() {
        assert!(plausible_model("gemini-2.5-flash-lite"));
        assert!(plausible_model("models/gemini-flash-latest"));
        assert!(!plausible_model(""));
        assert!(!plausible_model("gemini flash"));
        assert!(!plausible_model(&"a".repeat(101)));
    }

    #[test]
    fn median_is_the_middle_value() {
        assert_eq!(median(&mut []), 0);
        assert_eq!(median(&mut [9]), 9);
        assert_eq!(median(&mut [30, 10, 20]), 20);
    }
}
