//! Quality Lab: run the person's corrected dictations through each engine
//! again and measure how close each comes to their own corrections.
//!
//! The ground truth is what the person fixed in History (their saved
//! recording and their corrected text). Only numbers come out: nothing here
//! shows, logs or stores a dictation's words.

use super::*;

/// At most this many dictations are used (the newest corrected ones).
pub const MAX_ENTRIES: usize = 20;
/// Fewer than this say too little about an engine.
pub const MIN_ENTRIES: usize = 3;
/// The engines compared, as Settings names them.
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

/// A rough size and cost for running the dictations through every engine.
fn estimate(entries: &[HistoryEntry]) -> Value {
    let (mut calls, mut text_in, mut audio_in, mut out) = (0.0, 0.0, 0.0, 0.0);
    for e in entries {
        let secs = e.duration_ms as f64 / 1000.0;
        let said = prompts::count_words(&e.text) as f64;
        // Audio only: one request that listens.
        calls += 1.0;
        audio_in += secs * AUDIO_TOKENS_PER_SEC;
        text_in += PROMPT_TOKENS;
        out += said * 2.0 + 30.0;
        if !e.raw.is_empty() {
            calls += HYBRID_CALLS;
            text_in += HYBRID_CALLS * (PROMPT_TOKENS + prompts::count_words(&e.raw) as f64 * 2.0);
            out += HYBRID_CALLS * (said * 2.0 + 30.0);
        }
    }
    let usd = audio_in / 1e6 * USD_AUDIO_IN + text_in / 1e6 * USD_TEXT_IN + out / 1e6 * USD_OUT;
    json!({
        "calls": calls.ceil() as u64,
        "tokens": (audio_in + text_in + out).round() as u64,
        "usd": (usd * 100.0).ceil() / 100.0,
    })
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

    /// What a run would involve, to show before asking for consent.
    pub fn lab_plan(&self) -> Value {
        let entries = self.lab_entries();
        let mut plan = estimate(&entries);
        plan["ok"] = json!(true);
        plan["entries"] = json!(entries.len());
        plan["enough"] = json!(entries.len() >= MIN_ENTRIES);
        plan["min"] = json!(MIN_ENTRIES);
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
        let mut tallies: Vec<Tally> = vec![Tally::default(); ENGINES.len()];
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
            for (i, engine) in ENGINES.iter().enumerate() {
                // Without the live words of the day there is nothing for
                // these two to work from.
                if *engine != "audio" && entry.raw.trim().is_empty() {
                    continue;
                }
                let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
                let s = Arc::new(Session::new(id, "dictate", None, None, None, 1.0));
                let mut settings = base.clone();
                settings.engine = engine.to_string();
                let style =
                    prompts::resolve_style(None, &settings.app_styles, &settings.default_style);
                let before = self.ai_calls.load(Ordering::SeqCst);
                *self.last_ai_error.lock().unwrap() = None;
                let t0 = Instant::now();
                let r = self
                    .run_dictation(
                        &s,
                        &pcm,
                        entry.raw.trim(),
                        &settings,
                        &style,
                        &entry.app,
                        *engine == "audio",
                    )
                    .await;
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
                        if let Some(w) = wer(&entry.text, &o.text) {
                            t.wers.push(w);
                            t.ms.push(ms);
                        }
                    }
                    Ok(_) => {
                        t.errors += 1;
                        // The engine fell back to the raw words: not a fair
                        // score, and if it was the key or quota, stop here.
                        if fatal(&last) {
                            failure = last.map(|e| e.message);
                            break 'entries;
                        }
                    }
                    Err(e) => {
                        t.errors += 1;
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
            progress(done + 1, total);
        }
        let results: Vec<Value> = ENGINES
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
        })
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
    fn median_is_the_middle_value() {
        assert_eq!(median(&mut []), 0);
        assert_eq!(median(&mut [9]), 9);
        assert_eq!(median(&mut [30, 10, 20]), 20);
    }
}
