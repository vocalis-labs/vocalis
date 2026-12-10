//! Automatic updates from GitHub Releases.
//!
//! An installed Vocalis checks a minute after it starts and then every six
//! hours. A newer release is downloaded in the background, its signature is
//! checked against the public key in `tauri.conf.json` (an update that does
//! not match is refused), and it is installed once nothing is being dictated.
//! The installer runs silently and starts Vocalis again.
//!
//! A stable install follows stable releases only. A beta install follows the
//! newest release of either kind, so it moves to the stable release once that
//! is newer. The portable build cannot replace itself: it only says that a
//! new version exists and opens the release page.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

/// The manifest of the release GitHub marks "Latest", which is always stable.
const STABLE_MANIFEST: &str =
    "https://github.com/vocalis-labs/vocalis/releases/latest/download/latest.json";
/// Recent releases, betas included, to find the newest one for a beta install.
const RELEASES_API: &str = "https://api.github.com/repos/vocalis-labs/vocalis/releases?per_page=30";
/// Every manifest and installer must come from this repository's releases.
const DOWNLOAD_PREFIX: &str = "https://github.com/vocalis-labs/vocalis/releases/download/";
pub const RELEASES_PAGE: &str = "https://github.com/vocalis-labs/vocalis/releases";

const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const IDLE_POLL: Duration = Duration::from_secs(15);

/// Written just before the installer runs, read once by the next start.
pub const MARK_FILE: &str = "updated.json";

/// What Settings shows about updates.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    /// Found, waiting for the person: automatic updates are off, or this is
    /// the portable build (`portable`), which cannot update itself.
    Available {
        version: String,
        portable: bool,
    },
    Downloading {
        version: String,
    },
    /// Downloaded and verified; installs as soon as nothing is being dictated.
    Ready {
        version: String,
    },
    Failed {
        message: String,
    },
    /// A development build, which never updates.
    Off,
}

/// What the rest of the app tells the updater.
pub struct Hooks {
    /// A dictation, a voice check or anything else that must not be cut off.
    pub busy: Box<dyn Fn() -> bool + Send + Sync>,
    /// The "Install updates automatically" setting.
    pub automatic: Box<dyn Fn() -> bool + Send + Sync>,
    /// Whether the main window is open, so it can open again after the update.
    pub window_open: Box<dyn Fn() -> bool + Send + Sync>,
    /// The status changed.
    pub changed: Box<dyn Fn(&Status) + Send + Sync>,
    /// Save everything and release the keyboard hook; the process ends next.
    pub before_exit: Arc<dyn Fn() + Send + Sync>,
    pub data_dir: std::path::PathBuf,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();
static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

fn set(s: Status) {
    *STATUS.lock().unwrap() = s.clone();
    if let Some(h) = HOOKS.get() {
        (h.changed)(&s);
    }
}

/// How this copy of Vocalis may update.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Installed,
    Portable,
    Dev,
}

fn kind() -> Kind {
    if cfg!(debug_assertions) {
        return Kind::Dev;
    }
    // The installer puts uninstall.exe next to vocalis.exe; the portable zip does not.
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("uninstall.exe").is_file()))
        .unwrap_or(false);
    if installed {
        Kind::Installed
    } else {
        Kind::Portable
    }
}

/// Starts the background checks.
pub fn start(app: AppHandle, hooks: Hooks) {
    if HOOKS.set(hooks).is_err() {
        return;
    }
    if kind() == Kind::Dev {
        set(Status::Off);
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            run(&app, false).await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// "Check now" in Settings.
pub fn check_now(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(&app, false).await });
}

/// "Install now" in Settings or the tray. The portable build opens the
/// release page instead.
pub fn install_now(app: &AppHandle) {
    if kind() == Kind::Portable {
        crate::win::open_url(RELEASES_PAGE);
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(&app, true).await });
}

/// The version the tray offers to install, if any.
pub fn offer() -> Option<String> {
    match status() {
        Status::Available { version, .. } => Some(version),
        _ => None,
    }
}

async fn run(app: &AppHandle, install: bool) {
    let Some(hooks) = HOOKS.get() else { return };
    if kind() == Kind::Dev || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let before = status();
    set(Status::Checking);
    match check(app).await {
        Err(e) => {
            // A background check that fails offline keeps what we knew.
            set(match before {
                Status::Available { .. } if !install => before,
                _ => Status::Failed { message: e },
            });
        }
        Ok(None) => set(Status::UpToDate),
        Ok(Some(update)) => {
            let version = update.version.clone();
            let portable = kind() == Kind::Portable;
            if portable || !(install || (hooks.automatic)()) {
                set(Status::Available { version, portable });
            } else if let Err(e) = download_and_install(&update, hooks).await {
                set(Status::Failed { message: e });
            }
        }
    }
    RUNNING.store(false, Ordering::SeqCst);
}

async fn check(app: &AppHandle) -> Result<Option<Update>, String> {
    let current = app.package_info().version.clone();
    let manifest = manifest_url(&current).await;
    let before_exit = HOOKS.get().map(|h| h.before_exit.clone());
    let mut builder = app
        .updater_builder()
        .endpoints(vec![
            manifest
                .parse()
                .map_err(|_| "bad update address".to_string())?,
        ])
        .map_err(short)?
        .timeout(Duration::from_secs(30));
    if let Some(f) = before_exit {
        builder = builder.on_before_exit(move || f());
    }
    let update = builder
        .build()
        .map_err(short)?
        .check()
        .await
        .map_err(short)?;
    match update {
        Some(u) if !u.download_url.as_str().starts_with(DOWNLOAD_PREFIX) => {
            Err("the update is not on the Vocalis release page".into())
        }
        other => Ok(other),
    }
}

async fn download_and_install(update: &Update, hooks: &Hooks) -> Result<(), String> {
    let version = update.version.clone();
    set(Status::Downloading {
        version: version.clone(),
    });
    // The download is checked against the signature before it is returned.
    let bytes = update.download(|_, _| {}, || {}).await.map_err(short)?;
    set(Status::Ready {
        version: version.clone(),
    });
    // Wait until nothing has been going on for two checks in a row.
    let mut quiet = 0;
    while quiet < 2 {
        tokio::time::sleep(IDLE_POLL).await;
        quiet = if (hooks.busy)() { 0 } else { quiet + 1 };
    }
    write_mark(
        &hooks.data_dir,
        &Mark {
            version: version.clone(),
            show: (hooks.window_open)(),
        },
    );
    // Runs the installer silently and ends this process; the installer starts
    // Vocalis again. Only an error comes back.
    update.install(bytes).map_err(short)
}

/// Picks the manifest a copy of this version should follow.
async fn manifest_url(current: &Version) -> String {
    if current.pre.is_empty() {
        return STABLE_MANIFEST.into();
    }
    let releases = async {
        reqwest::Client::new()
            .get(RELEASES_API)
            .header("User-Agent", "Vocalis")
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<Value>()
            .await
            .ok()
    };
    releases
        .await
        .and_then(|r| newest_manifest(&r))
        .unwrap_or_else(|| STABLE_MANIFEST.into())
}

/// From GitHub's list of releases, the `latest.json` of the newest published
/// release, betas included.
fn newest_manifest(releases: &Value) -> Option<String> {
    releases
        .as_array()?
        .iter()
        .filter(|r| r["draft"] != Value::Bool(true))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
            let url = r["assets"]
                .as_array()?
                .iter()
                .find(|a| a["name"] == "latest.json")?["browser_download_url"]
                .as_str()?;
            url.starts_with(DOWNLOAD_PREFIX)
                .then(|| (version, url.to_string()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, url)| url)
}

/// Left for the next start: which version was installed, and whether the
/// main window was open so it opens again.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub version: String,
    pub show: bool,
}

fn write_mark(dir: &Path, mark: &Mark) {
    if let Ok(s) = serde_json::to_string(mark) {
        let _ = std::fs::write(dir.join(MARK_FILE), s);
    }
}

/// Reads and removes the mark. It counts only when this is the version the
/// update installed, so a failed install is never announced.
pub fn take_mark(dir: &Path, current: &Version) -> Option<Mark> {
    let path = dir.join(MARK_FILE);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let mark: Mark = serde_json::from_str(&text).ok()?;
    (Version::parse(&mark.version).ok()? == *current).then_some(mark)
}

/// A short, readable reason for Settings.
fn short(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    let s = s.lines().next().unwrap_or("").trim();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, draft: bool, manifest: bool) -> Value {
        let assets = if manifest {
            json!([
                { "name": "Vocalis_x64-setup.exe", "browser_download_url": format!("{DOWNLOAD_PREFIX}{tag}/Vocalis_x64-setup.exe") },
                { "name": "latest.json", "browser_download_url": format!("{DOWNLOAD_PREFIX}{tag}/latest.json") }
            ])
        } else {
            json!([])
        };
        json!({ "tag_name": tag, "draft": draft, "assets": assets })
    }

    #[test]
    fn beta_follows_the_newest_release_of_either_kind() {
        let list = json!([
            release("v1.2.0-beta.1", false, true),
            release("v1.1.0", false, true),
            release("v1.1.1", false, true),
        ]);
        assert_eq!(
            newest_manifest(&list).unwrap(),
            format!("{DOWNLOAD_PREFIX}v1.2.0-beta.1/latest.json")
        );
        // A stable release is newer than its own betas.
        let list = json!([
            release("v1.2.0-beta.3", false, true),
            release("v1.2.0", false, true)
        ]);
        assert_eq!(
            newest_manifest(&list).unwrap(),
            format!("{DOWNLOAD_PREFIX}v1.2.0/latest.json")
        );
    }

    #[test]
    fn drafts_old_releases_and_foreign_links_are_skipped() {
        let mut foreign = release("v9.0.0", false, true);
        foreign["assets"][1]["browser_download_url"] = json!("https://evil.example/latest.json");
        let list = json!([
            release("v3.0.0", true, true),
            release("v2.0.0", false, false),
            foreign,
            release("not-a-version", false, true),
            release("v1.1.1-beta.1", false, true),
        ]);
        assert_eq!(
            newest_manifest(&list).unwrap(),
            format!("{DOWNLOAD_PREFIX}v1.1.1-beta.1/latest.json")
        );
        assert_eq!(newest_manifest(&json!([])), None);
        assert_eq!(newest_manifest(&json!({ "message": "rate limited" })), None);
    }

    #[test]
    fn the_mark_counts_only_for_the_installed_version() {
        let dir = std::env::temp_dir().join(format!("vocalis-mark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = Version::parse("1.2.0").unwrap();
        write_mark(
            &dir,
            &Mark {
                version: "1.2.0".into(),
                show: true,
            },
        );
        assert_eq!(
            take_mark(&dir, &v),
            Some(Mark {
                version: "1.2.0".into(),
                show: true
            })
        );
        assert_eq!(take_mark(&dir, &v), None, "read once");
        write_mark(
            &dir,
            &Mark {
                version: "1.3.0".into(),
                show: false,
            },
        );
        assert_eq!(take_mark(&dir, &v), None, "install did not happen");
        assert!(!dir.join(MARK_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_serializes_for_the_page() {
        assert_eq!(
            serde_json::to_value(Status::Available {
                version: "1.2.0".into(),
                portable: true
            })
            .unwrap(),
            json!({ "state": "available", "version": "1.2.0", "portable": true })
        );
        assert_eq!(
            serde_json::to_value(Status::UpToDate).unwrap(),
            json!({ "state": "upToDate" })
        );
    }
}
