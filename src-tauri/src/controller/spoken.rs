//! Voice commands and voice macros said as a whole dictation
//! ([`crate::voice_commands`], [`crate::macros`]).
//!
//! "Scratch that" takes the last dictation back out under the same rules as
//! Fix last: the same app is in front, nothing was typed after it, and
//! Vocalis knows exactly how to remove what it put in. Otherwise the text is
//! left alone and the pill says why.

use super::*;
use crate::macros;
use crate::types::{Macro, MacroStep};
use crate::voice_commands::{self, Command};

/// Keys pressed this long before the recording started are the shortcut
/// that started it, not typing.
const SHORTCUT_MS: i64 = 1500;

impl Controller {
    /// Carries out `heard` if the whole of it is a voice command. True when
    /// it was one, whether or not anything could be removed.
    pub(super) async fn voice_command(&self, s: &Arc<Session>, heard: &str) -> bool {
        if s.mode() != "dictate" || s.capture.lock().unwrap().is_some() {
            return false;
        }
        let scratch = self.settings().voice_commands
            && voice_commands::parse(heard) == Some(Command::ScratchThat);
        if !scratch {
            let found = macros::find(self.store.lock().unwrap().macros(), heard).cloned();
            let Some(m) = found else {
                return false;
            };
            Self::wait_turn(s).await;
            let ok = self.run_macro(&m).await;
            s.release();
            if ok {
                self.show_result("done", "Macro done");
            } else {
                self.show_result("error", "The macro could not finish");
            }
            return true;
        }
        // A dictation still going in ahead of this one is the one to remove.
        Self::wait_turn(s).await;
        let message = self.scratch_that(s).await;
        s.release();
        match message {
            Ok(()) => self.show_result("done", "Taken back"),
            Err(why) => self.show_result("info", why),
        }
        true
    }

    /// Runs a macro's steps in the app in front. False if a step failed;
    /// the steps after it are not run.
    async fn run_macro(&self, m: &Macro) -> bool {
        let settings = self.settings();
        let n = self.native.clone();
        let steps = m.steps.clone();
        let ok = rt::spawn_blocking(move || {
            let method = if paste_only(n.active_app().as_ref()) {
                "paste".to_string()
            } else {
                settings.insert_method.clone()
            };
            steps.iter().all(|step| match step {
                MacroStep::Keys { .. } => {
                    macros::keys_of(step).is_some_and(|(vk, mods)| n.press_keys(vk, &mods))
                }
                MacroStep::Text { text } => {
                    n.insert_text(text, settings.restore_clipboard, &method) != "failed"
                }
                MacroStep::Wait { ms } => {
                    std::thread::sleep(std::time::Duration::from_millis(u64::from(*ms)));
                    true
                }
            })
        })
        .await
        .unwrap_or(false);
        // What a macro did is not a dictation: Fix last and "scratch that"
        // must not take back the text before it.
        self.state.lock().unwrap().last_insert = None;
        ok
    }

    async fn scratch_that(&self, s: &Session) -> Result<(), &'static str> {
        let li = self.state.lock().unwrap().last_insert.clone();
        let Some(li) = li else {
            return Err("Nothing to take back");
        };
        let front = self.native.active_app();
        if li.pid == 0 || front.as_ref().is_none_or(|a| a.pid != li.pid) {
            return Err("The last dictation went into another app");
        }
        let typed_at = self.native.last_user_key_at();
        if typed_at > li.at && typed_at < s.started_ms - SHORTCUT_MS {
            return Err("You typed after the last dictation, so it is left alone");
        }
        let undo = li.undo;
        if undo == Undo::None {
            return Err("The last dictation cannot be taken back safely");
        }
        let n = self.native.clone();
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
            return Err("Could not remove the text");
        }
        let mut st = self.state.lock().unwrap();
        st.last_insert = None;
        st.last_text.clear();
        Ok(())
    }
}
