//! Fix last: change, restore or remove the dictation just typed.
//!
//! The window opens on a shortcut. Vocalis only touches the app's text when
//! it is certain to remove exactly what it typed: the same app is in front,
//! nothing was typed after the dictation, and the insertion is one it knows
//! how to take back. Otherwise the window can still save a fix to History
//! and learn from it.

use super::*;

/// What the window was opened for.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub id: String,
    pub target: Option<AppInfo>,
    pub raw: String,
    pub undo: Undo,
    pub can_replace: bool,
}

/// Saves the person's fix to a dictation and works out the word corrections
/// to learn from it. Shared by History and the Fix-last window.
pub fn save_edit(store: &mut Store, id: &str, text: &str) -> Result<Vec<Correction>, &'static str> {
    if text.len() > 100_000 {
        return Err("Invalid edit");
    }
    let Some(entry) = store.get_history(id).cloned() else {
        return Err("This dictation no longer exists");
    };
    let after = text.trim().to_string();
    if after.is_empty() {
        return Err("The text cannot be empty");
    }
    let before = if entry.text.is_empty() {
        entry.raw.clone()
    } else {
        entry.text.clone()
    };
    let words = prompts::count_words(&after);
    let a2 = after.clone();
    store.update_history(id, move |h| {
        h.text = a2;
        h.words = words;
        h.edited = Some(true);
    });
    let s = store.settings().clone();
    let mut learned = vec![];
    if s.learn_from_edits && !before.is_empty() && before != after {
        learned = memory::learn_corrections(&before, &after);
        if !learned.is_empty() {
            let merged = memory::merge_corrections(&s.corrections, &learned, 300);
            let fixes =
                memory::note_word_fixes(&s.word_fixes, &learned, &s.dictionary, &s.dismissed_words);
            store.update_settings(&json!({ "corrections": merged, "wordFixes": fixes }));
        }
    }
    Ok(learned)
}

impl Controller {
    /// Called as the shortcut is pressed, before the window takes focus:
    /// what the last dictation was, and whether it is safe to change it in
    /// the app. None if there is nothing to fix.
    pub fn fix_open(&self) -> Value {
        if self.is_recording() {
            return json!({ "ok": false, "error": "Finish recording first" });
        }
        let li = self.state.lock().unwrap().last_insert.clone();
        let Some(li) = li else {
            return json!({ "ok": false, "error": "Nothing dictated yet" });
        };
        let (text, raw, app_name) = {
            let store = self.store.lock().unwrap();
            match store.get_history(&li.id) {
                Some(e) => (e.text.clone(), e.raw.clone(), e.app.clone()),
                None => (
                    self.state.lock().unwrap().last_text.clone(),
                    String::new(),
                    String::new(),
                ),
            }
        };
        if text.is_empty() {
            return json!({ "ok": false, "error": "Nothing dictated yet" });
        }
        let front = self.native.active_app();
        let same_app = li.pid != 0 && front.as_ref().is_some_and(|a| a.pid == li.pid);
        let typed_since = self.native.last_user_key_at() > li.at;
        let why = if !same_app {
            "Switch back to the app you dictated in to change the text there."
        } else if typed_since {
            "You typed after this dictation, so the text in the app is left alone."
        } else if li.undo == Undo::None {
            "This one cannot be taken back safely."
        } else {
            ""
        };
        let can_replace = why.is_empty();
        self.state.lock().unwrap().fix = Some(Snapshot {
            id: li.id.clone(),
            target: front,
            raw: raw.clone(),
            undo: li.undo,
            can_replace,
        });
        json!({
            "ok": true,
            "text": text,
            "raw": if raw != text { raw } else { String::new() },
            "app": app_name,
            "canReplace": can_replace,
            "why": why,
        })
    }

    /// `action` is "undo", "raw" or "edit". Returns { ok, replaced, learned }.
    pub async fn fix_apply(&self, action: &str, text: &str) -> Value {
        let Some(snap) = self.state.lock().unwrap().fix.clone() else {
            return json!({ "ok": false, "error": "Open Fix last again" });
        };
        let new_text = match action {
            "undo" => String::new(),
            "raw" => snap.raw.trim().to_string(),
            "edit" => text.trim().to_string(),
            _ => return json!({ "ok": false, "error": "Unknown action" }),
        };
        if action != "undo" && new_text.is_empty() {
            let why = if action == "raw" {
                "The original text was not kept"
            } else {
                "The text cannot be empty"
            };
            return json!({ "ok": false, "error": why });
        }
        if action != "edit" && !snap.can_replace {
            return json!({ "ok": false, "error": "The text in the app is left alone" });
        }
        let mut learned = vec![];
        if action == "edit" {
            let mut store = self.store.lock().unwrap();
            match save_edit(&mut store, &snap.id, &new_text) {
                Ok(l) => learned = l,
                // History is off or the entry is gone: the fix still goes in.
                Err("This dictation no longer exists") => {}
                Err(e) => return json!({ "ok": false, "error": e }),
            }
        }
        let mut replaced = false;
        if snap.can_replace
            && let Some(target) = snap.target.clone()
        {
            let n = self.native.clone();
            let t = target.clone();
            let back = rt::spawn_blocking(move || n.focus_app(&t))
                .await
                .unwrap_or(false);
            if !back {
                return json!({ "ok": false, "error": "Could not switch back to the app" });
            }
            sleep(150).await;
            let n = self.native.clone();
            let undo = snap.undo;
            let removed = rt::spawn_blocking(move || match undo {
                Undo::Keys(k) => n.erase(k),
                Undo::CtrlZ => {
                    n.undo();
                    true
                }
                Undo::None => false,
            })
            .await
            .unwrap_or(false);
            if !removed {
                return json!({ "ok": false, "error": "Could not remove the text" });
            }
            sleep(80).await;
            let settings = self.settings();
            if new_text.is_empty() {
                self.state.lock().unwrap().last_insert = None;
            }
            if !new_text.is_empty() {
                let inserted = as_inserted("dictate", &settings, &new_text);
                let pure = is_pure_paste(Some(&target), &settings);
                let method = if paste_only(Some(&target)) {
                    "paste".to_string()
                } else {
                    settings.insert_method.clone()
                };
                let n = self.native.clone();
                let ins = inserted.clone();
                // The clipboard is always put back after a paste.
                let how = rt::spawn_blocking(move || n.insert_text(&ins, true, &method))
                    .await
                    .unwrap_or("failed");
                let mut st = self.state.lock().unwrap();
                st.last_text = variables::plain(&new_text);
                st.last_insert = Some(LastInsert {
                    id: snap.id.clone(),
                    pid: target.pid,
                    how,
                    at: now_ms(),
                    undo: undo_for(Some(how), &inserted, pure),
                });
            }
            replaced = true;
        }
        self.state.lock().unwrap().fix = None;
        self.ui.event(UiEvent::History);
        json!({ "ok": true, "replaced": replaced, "learned": learned })
    }
}
