//! Decides when the keyboard hook must be installed again.
//!
//! Windows silently drops a low-level keyboard hook that answers too slowly,
//! and a hook can stop working after sleep. Nothing tells the program, so the
//! shortcut just stops reacting. This module is the pure decision part (no
//! Windows calls, so it can be tested): `hotkeys.rs` calls `tick` every few
//! seconds and does what it answers.
//!
//! How it tells a dead hook from a working one: when the person has used the
//! keyboard or mouse, a tagged key is injected (`hotkeys.rs`). A live hook
//! sees it and counts it. If the count did not move within a second, the hook
//! is dead. Nothing is injected while the PC is idle, so Vocalis never keeps
//! a PC awake. A tick that comes much later than planned means the PC slept,
//! and the hook is installed again without asking.

/// How often `tick` is called.
pub const TICK_MS: i64 = 2_000;
/// A tick this late means the PC was asleep (or locked) in between.
const RESUME_GAP_MS: i64 = 20_000;
/// Fewest ms between two test keys.
const BEAT_GAP_MS: i64 = 30_000;
/// How long a test key has to be seen.
const BEAT_WAIT_MS: i64 = 1_000;
/// Reinstalls in a row that did not help, before Vocalis stops trying.
const GIVE_UP_AFTER: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The test key never arrived.
    Dead,
    /// The PC slept or was locked.
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Idle,
    /// Inject the test key, then tell `beat_sent` how it went.
    SendBeat,
    Reinstall(Why),
}

/// What the caller saw since the last tick.
#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// Wall clock, ms.
    pub now: i64,
    /// The person used the keyboard or mouse since the last tick.
    pub input: bool,
    /// Keys are held or a dictation is going on: leave the hook alone.
    pub busy: bool,
    /// Test keys the hook has counted so far.
    pub beats: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    /// How long ago a test key last proved the hook works.
    pub verified_ms_ago: Option<i64>,
    pub reinstalls: u32,
    pub last_reason: Option<Why>,
    /// Several reinstalls in a row did not help.
    pub gave_up: bool,
}

#[derive(Debug)]
pub struct HookWatch {
    last_tick: Option<i64>,
    last_beat: Option<i64>,
    /// (when the test key went out, beats counted then)
    waiting: Option<(i64, u64)>,
    verified_at: Option<i64>,
    reinstalls: u32,
    streak: u32,
    last_reason: Option<Why>,
}

impl Default for HookWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl HookWatch {
    pub fn new() -> Self {
        HookWatch {
            last_tick: None,
            last_beat: None,
            waiting: None,
            verified_at: None,
            reinstalls: 0,
            streak: 0,
            last_reason: None,
        }
    }

    fn reinstall(&mut self, why: Why) -> Step {
        self.waiting = None;
        self.last_beat = None; // test the new hook at the next chance
        self.verified_at = None;
        self.reinstalls += 1;
        self.last_reason = Some(why);
        Step::Reinstall(why)
    }

    pub fn tick(&mut self, t: Tick) -> Step {
        let odd = self
            .last_tick
            .is_some_and(|last| !(0..=RESUME_GAP_MS).contains(&(t.now - last)));
        self.last_tick = Some(t.now);
        if odd {
            // Asleep, or the clock was set back: start over.
            self.streak = 0;
            return self.reinstall(Why::Resume);
        }
        if let Some((sent, seen)) = self.waiting {
            if t.beats > seen {
                self.waiting = None;
                self.verified_at = Some(t.now);
                self.streak = 0;
            } else if t.now - sent >= BEAT_WAIT_MS {
                self.streak += 1;
                return self.reinstall(Why::Dead);
            }
            return Step::Idle;
        }
        if self.streak >= GIVE_UP_AFTER || t.busy || !t.input {
            return Step::Idle;
        }
        if self.last_beat.is_none_or(|b| t.now - b >= BEAT_GAP_MS) {
            return Step::SendBeat;
        }
        Step::Idle
    }

    /// The test key was injected (`ok`), or Windows refused it (a locked
    /// screen, a higher-privileged window): then nothing can be said.
    pub fn beat_sent(&mut self, now: i64, ok: bool, beats_before: u64) {
        self.last_beat = Some(now);
        self.waiting = ok.then_some((now, beats_before));
    }

    /// A test the person asked for answered at once, outside the schedule.
    pub fn verified(&mut self, now: i64, alive: bool) {
        self.waiting = None;
        if alive {
            self.verified_at = Some(now);
            self.streak = 0;
        }
    }

    pub fn health(&self, now: i64) -> Health {
        Health {
            verified_ms_ago: self.verified_at.map(|v| (now - v).max(0)),
            reinstalls: self.reinstalls,
            last_reason: self.last_reason,
            gave_up: self.streak >= GIVE_UP_AFTER,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sim {
        w: HookWatch,
        now: i64,
        beats: u64,
        /// The hook counts the test keys it is sent.
        alive: bool,
        /// Windows lets the test key through.
        can_send: bool,
        sent: u32,
        installs: Vec<Why>,
    }

    impl Sim {
        fn new() -> Sim {
            Sim {
                w: HookWatch::new(),
                now: 1_000_000,
                beats: 0,
                alive: true,
                can_send: true,
                sent: 0,
                installs: vec![],
            }
        }
        /// One tick `ms` after the last one.
        fn tick(&mut self, ms: i64, input: bool, busy: bool) -> Step {
            self.now += ms;
            let step = self.w.tick(Tick {
                now: self.now,
                input,
                busy,
                beats: self.beats,
            });
            match step {
                Step::SendBeat => {
                    let before = self.beats;
                    if self.can_send {
                        self.sent += 1;
                        if self.alive {
                            self.beats += 1;
                        }
                    }
                    self.w.beat_sent(self.now, self.can_send, before);
                }
                Step::Reinstall(why) => {
                    self.installs.push(why);
                    // A new hook works again unless the test says otherwise.
                    self.alive = true;
                }
                Step::Idle => {}
            }
            step
        }
        fn typing(&mut self, ticks: usize) {
            for _ in 0..ticks {
                self.tick(TICK_MS, true, false);
            }
        }
    }

    #[test]
    fn an_idle_pc_is_never_poked() {
        let mut s = Sim::new();
        for _ in 0..500 {
            assert_eq!(s.tick(TICK_MS, false, false), Step::Idle);
        }
        assert_eq!(s.sent, 0, "no test key while nobody uses the PC");
    }

    #[test]
    fn the_first_input_after_a_pause_tests_the_hook_once() {
        let mut s = Sim::new();
        assert_eq!(s.tick(TICK_MS, true, false), Step::SendBeat);
        s.typing(5);
        assert_eq!(s.sent, 1, "a second test waits 30 s");
        assert!(s.w.health(s.now).verified_ms_ago.is_some());
        // 30 s later, still typing: tested again.
        s.typing(15);
        assert_eq!(s.sent, 2);
        assert!(s.installs.is_empty());
    }

    #[test]
    fn a_dead_hook_is_installed_again_and_then_tested() {
        let mut s = Sim::new();
        s.alive = false;
        assert_eq!(s.tick(TICK_MS, true, false), Step::SendBeat);
        // Not decided before a second has passed.
        assert_eq!(s.tick(500, true, false), Step::Idle);
        assert_eq!(s.tick(500, true, false), Step::Reinstall(Why::Dead));
        // The new hook is tested at the next input, not 30 s later.
        assert_eq!(s.tick(TICK_MS, true, false), Step::SendBeat);
        s.tick(TICK_MS, true, false);
        let h = s.w.health(s.now);
        assert_eq!(h.reinstalls, 1);
        assert_eq!(h.last_reason, Some(Why::Dead));
        assert!(h.verified_ms_ago.is_some() && !h.gave_up);
    }

    #[test]
    fn a_test_key_windows_refuses_proves_nothing() {
        let mut s = Sim::new();
        s.can_send = false;
        s.alive = false;
        for _ in 0..40 {
            s.tick(TICK_MS, true, false);
        }
        assert!(s.installs.is_empty(), "no verdict without a test key");
        assert_eq!(s.w.health(s.now).verified_ms_ago, None);
    }

    #[test]
    fn nothing_is_tested_while_keys_are_held() {
        let mut s = Sim::new();
        s.alive = false;
        for _ in 0..20 {
            assert_eq!(s.tick(TICK_MS, true, true), Step::Idle);
        }
        assert_eq!(s.sent, 0);
    }

    #[test]
    fn waking_from_sleep_installs_the_hook_again_without_a_test() {
        let mut s = Sim::new();
        s.typing(3);
        assert_eq!(
            s.tick(8 * 3_600_000, false, false),
            Step::Reinstall(Why::Resume)
        );
        assert_eq!(s.w.health(s.now).verified_ms_ago, None);
        // The first input after waking tests the new hook.
        assert_eq!(s.tick(TICK_MS, true, false), Step::SendBeat);
        // Waking up does not need the PC to be in use.
        assert_eq!(s.tick(21_000, false, false), Step::Reinstall(Why::Resume));
    }

    #[test]
    fn a_clock_set_back_starts_over() {
        let mut s = Sim::new();
        s.typing(3);
        assert_eq!(s.tick(-60_000, true, false), Step::Reinstall(Why::Resume));
    }

    #[test]
    fn it_gives_up_when_reinstalling_does_not_help() {
        let mut s = Sim::new();
        let mut total = 0;
        for _ in 0..200 {
            s.alive = false; // every new hook is dead too
            if let Step::Reinstall(_) = s.tick(TICK_MS, true, false) {
                total += 1;
            }
        }
        assert_eq!(total, GIVE_UP_AFTER, "then it leaves the hook alone");
        assert!(s.w.health(s.now).gave_up);
        // Waking from sleep makes it try again.
        s.alive = true;
        assert_eq!(s.tick(60_000, true, false), Step::Reinstall(Why::Resume));
        assert!(!s.w.health(s.now).gave_up);
    }

    #[test]
    fn a_hook_that_works_again_resets_the_count() {
        let mut s = Sim::new();
        // Two reinstalls that did not help, then one that did.
        while s.installs.len() < 2 {
            s.alive = false;
            s.tick(TICK_MS, true, false);
        }
        s.alive = true;
        s.typing(20);
        assert!(!s.w.health(s.now).gave_up);
        // The count starts again: three more tries, then it stops.
        for _ in 0..200 {
            s.alive = false;
            s.tick(TICK_MS, true, false);
        }
        assert_eq!(s.installs.len(), 2 + GIVE_UP_AFTER as usize);
    }

    #[test]
    fn a_manual_check_updates_the_health() {
        let mut s = Sim::new();
        s.w.verified(s.now, true);
        assert_eq!(s.w.health(s.now + 5).verified_ms_ago, Some(5));
        s.w.verified(s.now, false);
        assert_eq!(s.w.health(s.now + 5).verified_ms_ago, Some(5), "unchanged");
    }
}
