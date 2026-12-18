//! Sync of the dictionary, snippets and corrections between your PCs,
//! through one file in a folder that OneDrive, Google Drive, Dropbox or any
//! other cloud client already syncs. Vocalis has no server: it only reads
//! and writes that file, and the cloud client moves it.
//!
//! The file is a backup file (`backup.rs`: Argon2id and AES-256-GCM) of the
//! kind "vocalis-sync" that holds the three lists only: never API keys,
//! settings, History or recordings. The password, where the file is and the
//! lists as they were after the last sync are kept on this PC, encrypted
//! with DPAPI (`sync.bin`).
//!
//! Merging is three-way, against the lists as they were after the last sync
//! here, so a word deleted on one PC is deleted on the other instead of
//! coming back. When both PCs changed the same entry differently, this PC's
//! version wins and the conflict is counted.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::backup;
#[cfg(not(test))]
use crate::backup::seal;
// Full-cost Argon2id is tested in `backup.rs`; here it would only be slow.
#[cfg(test)]
use crate::backup::seal_cheap as seal;
use crate::dpapi;
use crate::store::{self, Store};
use crate::types::{Correction, Settings, Snippet, now_ms};

pub const KIND: &str = "vocalis-sync";
pub const FILE_NAME: &str = "Vocalis sync.vocalis-sync";
const STATE_FILE: &str = "sync.bin";
const ENTROPY: &[u8] = b"vocalis-sync-state";
/// How often the background loop looks at the lists here.
const TICK: Duration = Duration::from_secs(5);
/// How often it looks at the file for changes made on another PC.
const LOOK: Duration = Duration::from_secs(30);
/// How long it waits after a failed sync before trying again by itself.
const BACKOFF: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------- the lists

/// What is synced.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lists {
    pub dictionary: Vec<String>,
    pub snippets: Vec<Snippet>,
    pub corrections: Vec<Correction>,
}

impl Lists {
    pub fn of(s: &Settings) -> Self {
        Lists {
            dictionary: s.dictionary.clone(),
            snippets: s.snippets.clone(),
            corrections: s.corrections.clone(),
        }
    }

    /// The file's lists, cleaned by the same rules as lists the person types.
    fn from_payload(v: &Value) -> Self {
        let mut input = Map::new();
        for k in ["dictionary", "snippets", "corrections"] {
            input.insert(k.into(), v[k].clone());
        }
        Lists::of(&store::sanitize(&Value::Object(input), &store::defaults()))
    }

    fn partial(&self) -> Value {
        json!({
            "dictionary": self.dictionary,
            "snippets": self.snippets,
            "corrections": self.corrections,
        })
    }

    fn payload(&self) -> Value {
        let mut v = self.partial();
        if let Some(o) = v.as_object_mut() {
            o.insert("kind".into(), json!(KIND));
            o.insert("version".into(), json!(1));
            o.insert("app".into(), json!(env!("CARGO_PKG_VERSION")));
            o.insert("createdAt".into(), json!(now_ms()));
        }
        v
    }
}

fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The same entries, in any order. Order alone never rewrites the file, or
/// two PCs that keep the lists in different orders would write it in turn
/// forever.
fn same(a: &Lists, b: &Lists) -> bool {
    fn sorted<T: Clone + Ord>(v: &[T]) -> Vec<T> {
        let mut v = v.to_vec();
        v.sort();
        v
    }
    let snip = |l: &Lists| {
        sorted(
            &l.snippets
                .iter()
                .map(|s| (s.trigger.clone(), s.text.clone()))
                .collect::<Vec<_>>(),
        )
    };
    let corr = |l: &Lists| {
        sorted(
            &l.corrections
                .iter()
                .map(|c| (c.from.clone(), c.to.clone()))
                .collect::<Vec<_>>(),
        )
    };
    sorted(&a.dictionary) == sorted(&b.dictionary) && snip(a) == snip(b) && corr(a) == corr(b)
}

/// Three-way merge of one list. Keeps this PC's order, then adds what is new
/// on the other side in its order. Returns the list and how many entries
/// both sides changed differently.
fn merge3<T: Clone + PartialEq>(
    base: &[T],
    here: &[T],
    there: &[T],
    key_of: impl Fn(&T) -> String,
) -> (Vec<T>, usize) {
    fn index<'a, T>(list: &'a [T], key_of: &impl Fn(&T) -> String) -> HashMap<String, &'a T> {
        let mut m = HashMap::new();
        for x in list {
            m.entry(key_of(x)).or_insert(x);
        }
        m
    }
    let (b, h, t) = (
        index(base, &key_of),
        index(here, &key_of),
        index(there, &key_of),
    );
    let mut out = Vec::new();
    let mut done = HashSet::new();
    let mut conflicts = 0;
    for x in here {
        let k = key_of(x);
        if !done.insert(k.clone()) {
            continue;
        }
        let l = h[&k];
        let keep = match (t.get(&k), b.get(&k)) {
            (Some(r), _) if *r == l => Some(l),
            (Some(r), Some(old)) if *old == l => Some(*r),
            (Some(r), Some(old)) if *old == *r => Some(l),
            (Some(_), _) => {
                conflicts += 1;
                Some(l)
            }
            // Deleted there, unchanged here.
            (None, Some(old)) if *old == l => None,
            // Changed here and deleted there, or new here.
            (None, _) => Some(l),
        };
        if let Some(v) = keep {
            out.push(v.clone());
        }
    }
    for x in there {
        let k = key_of(x);
        if !done.insert(k.clone()) {
            continue;
        }
        let r = t[&k];
        match b.get(&k) {
            // Deleted here, unchanged there.
            Some(old) if *old == r => {}
            // Changed there and deleted here, or new there.
            _ => out.push(r.clone()),
        }
    }
    (out, conflicts)
}

/// Merges the three lists. Returns them and the number of conflicts.
pub fn merge(base: &Lists, here: &Lists, there: &Lists) -> (Lists, usize) {
    let (dictionary, a) = merge3(&base.dictionary, &here.dictionary, &there.dictionary, |w| {
        key(w)
    });
    let (snippets, b) = merge3(&base.snippets, &here.snippets, &there.snippets, |s| {
        key(&s.trigger)
    });
    let (corrections, c) = merge3(
        &base.corrections,
        &here.corrections,
        &there.corrections,
        |c| key(&c.from),
    );
    (
        Lists {
            dictionary,
            snippets,
            corrections,
        },
        a + b + c,
    )
}

// ---------------------------------------------------------------- this PC's state

/// Kept on this PC only, DPAPI-encrypted.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub file: PathBuf,
    pub password: String,
    /// The lists as they were after the last sync here.
    pub base: Lists,
    /// The file's modified time (ms) and size after the last sync here.
    pub seen: Option<(u64, u64)>,
    pub last_ok: i64,
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

fn load(dir: &Path) -> Option<State> {
    let buf = std::fs::read(state_path(dir)).ok()?;
    let plain = dpapi::unprotect(&buf, ENTROPY)?;
    serde_json::from_slice(&plain).ok()
}

fn save(dir: &Path, st: &State) -> bool {
    let Ok(mut plain) = serde_json::to_vec(st) else {
        return false;
    };
    let sealed = dpapi::protect(&plain, ENTROPY);
    plain.fill(0);
    sealed.is_some_and(|b| store::write_atomic(&state_path(dir), &b).is_ok())
}

fn stamp(file: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(file).ok()?;
    let at = m
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some((at, m.len()))
}

/// What the page shows.
#[derive(Clone, Default)]
struct Status {
    error: Option<&'static str>,
    conflicts: usize,
    failed_at: Option<Instant>,
    busy: bool,
}

struct Shared {
    dir: PathBuf,
    state: Option<State>,
    status: Status,
    /// Run at the next tick, whatever changed.
    soon: bool,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn shared() -> MutexGuard<'static, Option<Shared>> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------- one sync

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The lists here changed.
    pub changed_here: bool,
    /// The file was written.
    pub wrote: bool,
    pub conflicts: usize,
}

/// One round: read the file, merge, change the lists here and write the
/// file when needed. Blocking (Argon2id): call off the async threads.
pub fn sync_once(store: &Mutex<Store>, st: &mut State) -> Result<Report, &'static str> {
    let there = match std::fs::read(&st.file) {
        Ok(buf) if buf.len() > backup::MAX_FILE => {
            return Err(backup::BackupError::TooBig.message());
        }
        Ok(buf) => Some(Lists::from_payload(
            &backup::open_kind(&buf, &st.password, KIND).map_err(|e| e.message())?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("The sync file could not be read."),
    };
    let (here, merged, conflicts) = {
        let mut s = store.lock().unwrap_or_else(PoisonError::into_inner);
        let here = Lists::of(s.settings());
        let (merged, conflicts) = match &there {
            Some(t) => merge(&st.base, &here, t),
            None => (here.clone(), 0),
        };
        let merged = if merged != here {
            // The store cleans and caps the lists; what it keeps is synced.
            Lists::of(&s.update_settings(&merged.partial()))
        } else {
            merged
        };
        (here, merged, conflicts)
    };
    let wrote = !there.as_ref().is_some_and(|t| same(t, &merged));
    if wrote {
        let file = seal(&merged.payload(), &st.password).map_err(|e| e.message())?;
        store::write_atomic(&st.file, &file).map_err(|_| "The sync file could not be saved.")?;
    }
    st.base = merged.clone();
    st.seen = stamp(&st.file);
    st.last_ok = now_ms();
    Ok(Report {
        changed_here: merged != here,
        wrote,
        conflicts,
    })
}

// ---------------------------------------------------------------- the commands' side

/// Reads this PC's sync state at start-up.
pub fn init(dir: &Path) {
    *shared() = Some(Shared {
        dir: dir.to_path_buf(),
        state: load(dir),
        status: Status::default(),
        soon: true,
    });
}

/// Checks a file and password before syncing with them: an existing file
/// must open with the password. Blocking.
pub fn check(file: &Path, password: &str) -> Result<(), &'static str> {
    if password.chars().count() < backup::MIN_PASSWORD {
        return Err(backup::BackupError::ShortPassword.message());
    }
    match std::fs::read(file) {
        Ok(buf) if buf.len() > backup::MAX_FILE => Err(backup::BackupError::TooBig.message()),
        Ok(buf) => backup::open_kind(&buf, password, KIND)
            .map(|_| ())
            .map_err(|e| match e {
                backup::BackupError::NotBackup => "This file is not a Vocalis sync file.",
                e => e.message(),
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("The sync file could not be read."),
    }
}

/// Starts syncing with `file` and syncs once. The first sync adds what each
/// side has and loses nothing.
pub fn start(
    store: &Mutex<Store>,
    file: PathBuf,
    password: String,
) -> Result<Report, &'static str> {
    let mut st = State {
        file,
        password,
        ..State::default()
    };
    let report = sync_once(store, &mut st)?;
    let mut g = shared();
    let sh = g.as_mut().ok_or("Sync is not ready yet. Try again")?;
    if !save(&sh.dir, &st) {
        return Err("Sync settings could not be saved on this PC.");
    }
    sh.state = Some(st);
    sh.status = Status {
        conflicts: report.conflicts,
        ..Status::default()
    };
    Ok(report)
}

/// Stops syncing on this PC. The file in the cloud folder stays.
pub fn stop() {
    if let Some(sh) = shared().as_mut() {
        sh.state = None;
        sh.status = Status::default();
        let _ = std::fs::remove_file(state_path(&sh.dir));
    }
}

/// Syncs at the next tick.
pub fn soon() {
    if let Some(sh) = shared().as_mut() {
        sh.soon = true;
        sh.status.failed_at = None;
    }
}

pub fn status() -> Value {
    let g = shared();
    let Some(sh) = g.as_ref() else {
        return json!({ "on": false });
    };
    let Some(st) = sh.state.as_ref() else {
        return json!({ "on": false });
    };
    json!({
        "on": true,
        "name": st.file.file_name().map(|n| n.to_string_lossy().into_owned()),
        "folder": st.file.parent().map(|p| p.display().to_string()),
        "lastOk": st.last_ok,
        "error": sh.status.error,
        "conflicts": sh.status.conflicts,
        "busy": sh.status.busy,
    })
}

/// The background loop: syncs when the lists here changed, when the file
/// changed (looked at every 30 seconds), or when asked. Calls `changed`
/// after the lists here changed, and `status` after every round.
pub fn spawn(
    store: Arc<Mutex<Store>>,
    changed: impl Fn() + Send + 'static,
    status_changed: impl Fn() + Send + 'static,
) {
    std::thread::Builder::new()
        .name("vocalis-sync".into())
        .spawn(move || {
            let mut looked = Instant::now() - LOOK;
            loop {
                std::thread::sleep(TICK);
                // Never holds this module's lock and the store's together.
                let (mut st, soon, waiting) = {
                    let g = shared();
                    let Some(sh) = g.as_ref() else { continue };
                    let Some(st) = sh.state.clone() else {
                        continue;
                    };
                    let waiting = sh.status.failed_at.is_some_and(|at| at.elapsed() < BACKOFF);
                    (st, sh.soon, waiting)
                };
                let here = Lists::of(
                    store
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .settings(),
                ) != st.base;
                let there = looked.elapsed() >= LOOK && {
                    looked = Instant::now();
                    stamp(&st.file) != st.seen
                };
                if !(soon || (!waiting && (here || there))) {
                    continue;
                }
                {
                    let mut g = shared();
                    let Some(sh) = g.as_mut() else { continue };
                    sh.soon = false;
                    sh.status.busy = true;
                }
                let file = st.file.clone();
                let result = sync_once(&store, &mut st);
                let changed_here = matches!(&result, Ok(r) if r.changed_here);
                {
                    let mut g = shared();
                    let Some(sh) = g.as_mut() else { continue };
                    sh.status.busy = false;
                    // Stopped, or started again with another file, meanwhile.
                    if sh.state.as_ref().map(|s| &s.file) == Some(&file) {
                        match result {
                            Ok(r) => {
                                save(&sh.dir, &st);
                                sh.state = Some(st);
                                sh.status = Status {
                                    conflicts: r.conflicts,
                                    ..Status::default()
                                };
                            }
                            Err(why) => {
                                sh.status.error = Some(why);
                                sh.status.failed_at = Some(Instant::now());
                            }
                        }
                    }
                }
                if changed_here {
                    changed();
                }
                status_changed();
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: &str, x: &str) -> Snippet {
        Snippet {
            trigger: t.into(),
            text: x.into(),
        }
    }

    fn words(w: &[&str]) -> Lists {
        Lists {
            dictionary: w.iter().map(|x| x.to_string()).collect(),
            ..Lists::default()
        }
    }

    #[test]
    fn adds_from_both_sides_on_the_first_sync() {
        let (m, c) = merge(
            &Lists::default(),
            &words(&["Dhaka", "Vocalis"]),
            &words(&["vocalis", "Sylhet"]),
        );
        assert_eq!(m.dictionary, ["Dhaka", "Vocalis", "Sylhet"]);
        assert_eq!(
            c, 1,
            "the same word written differently is a conflict; here wins"
        );
    }

    #[test]
    fn a_deletion_on_either_side_is_kept() {
        let base = words(&["a", "b", "c"]);
        let (m, _) = merge(&base, &words(&["a", "c"]), &words(&["a", "b", "c"]));
        assert_eq!(m.dictionary, ["a", "c"], "deleted here");
        let (m, _) = merge(&base, &words(&["a", "b", "c"]), &words(&["b", "c"]));
        assert_eq!(m.dictionary, ["b", "c"], "deleted there");
    }

    #[test]
    fn a_change_wins_over_no_change_and_here_wins_a_conflict() {
        let base = Lists {
            snippets: vec![s("addr", "Old Road 1"), s("sig", "Thanks")],
            ..Lists::default()
        };
        let here = Lists {
            snippets: vec![s("addr", "Old Road 1"), s("sig", "Best, Sakib")],
            ..Lists::default()
        };
        let there = Lists {
            snippets: vec![s("addr", "New Road 9"), s("sig", "Regards")],
            ..Lists::default()
        };
        let (m, c) = merge(&base, &here, &there);
        assert_eq!(
            m.snippets,
            [s("addr", "New Road 9"), s("sig", "Best, Sakib")]
        );
        assert_eq!(c, 1);
    }

    #[test]
    fn changed_on_one_side_and_deleted_on_the_other_is_kept() {
        let c = |f: &str, t: &str| Correction {
            from: f.into(),
            to: t.into(),
        };
        let base = Lists {
            corrections: vec![c("vocalist", "Vocalis")],
            ..Lists::default()
        };
        let edited = Lists {
            corrections: vec![c("vocalist", "Vocalis app")],
            ..Lists::default()
        };
        let (m, _) = merge(&base, &edited, &Lists::default());
        assert_eq!(m.corrections, edited.corrections);
        let (m, _) = merge(&base, &Lists::default(), &edited);
        assert_eq!(m.corrections, edited.corrections);
    }

    #[test]
    fn merging_twice_changes_nothing() {
        let base = words(&["a"]);
        let (m, _) = merge(&base, &words(&["a", "b"]), &words(&["a", "c"]));
        let (again, c) = merge(&m, &m, &m);
        assert_eq!((again, c), (m, 0));
    }

    fn rig() -> (std::path::PathBuf, Mutex<Store>) {
        let dir =
            std::env::temp_dir().join(format!("vocalis-sync-{}", now_ms() ^ (rand_u() as i64)));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Mutex::new(Store::open(dir.join("data")));
        (dir, store)
    }

    fn rand_u() -> u32 {
        let mut b = [0u8; 4];
        store::os_random(&mut b);
        u32::from_le_bytes(b)
    }

    #[test]
    fn two_pcs_sync_through_one_file() {
        let (dir, a) = rig();
        let (_, b) = rig();
        let file = dir.join(FILE_NAME);
        a.lock()
            .unwrap()
            .update_settings(&json!({ "dictionary": ["Dhaka"] }));
        b.lock()
            .unwrap()
            .update_settings(&json!({ "dictionary": ["Sylhet"] }));
        let mut sa = State {
            file: file.clone(),
            password: "correct horse".into(),
            ..State::default()
        };
        let mut sb = State {
            file: file.clone(),
            password: "correct horse".into(),
            ..State::default()
        };
        assert!(
            sync_once(&a, &mut sa).unwrap().wrote,
            "first PC creates the file"
        );
        let r = sync_once(&b, &mut sb).unwrap();
        assert!(r.changed_here && r.wrote);
        assert_eq!(b.lock().unwrap().settings().dictionary, ["Sylhet", "Dhaka"]);
        let r = sync_once(&a, &mut sa).unwrap();
        assert!(
            r.changed_here && !r.wrote,
            "same entries in another order: not written"
        );
        assert_eq!(a.lock().unwrap().settings().dictionary, ["Dhaka", "Sylhet"]);
        // A deletion on one PC reaches the other.
        a.lock()
            .unwrap()
            .update_settings(&json!({ "dictionary": ["Sylhet"] }));
        sync_once(&a, &mut sa).unwrap();
        sync_once(&b, &mut sb).unwrap();
        assert_eq!(b.lock().unwrap().settings().dictionary, ["Sylhet"]);
        // Nothing changed: nothing is written.
        assert_eq!(sync_once(&b, &mut sb).unwrap(), Report::default());
        // Only the lists are in the file, and a wrong password cannot open it.
        let buf = std::fs::read(&file).unwrap();
        assert_eq!(
            backup::open_kind(&buf, "wrong password", KIND),
            Err(backup::BackupError::WrongPassword)
        );
        let v = backup::open_kind(&buf, "correct horse", KIND).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "app",
                "corrections",
                "createdAt",
                "dictionary",
                "kind",
                "snippets",
                "version"
            ]
        );
        // A backup file is not a sync file, and the other way round.
        assert_eq!(
            backup::open(&buf, "correct horse"),
            Err(backup::BackupError::NotBackup)
        );
        assert_eq!(
            check(&file, "wrong password"),
            Err(backup::BackupError::WrongPassword.message())
        );
        assert_eq!(check(&file, "correct horse"), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
