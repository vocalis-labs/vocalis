//! The creator and contributors shown on About, read live from GitHub.
//!
//! The list combines the project's all-contributors file (everyone credited,
//! code or not) with GitHub's list of code contributors, so a new
//! contributor shows up without a new app version. Profile pictures are
//! downloaded here and handed to the page as `data:` images, so the page
//! itself never loads anything from the internet. Without a connection,
//! About shows the list built into this version, with initials.

use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The person who created Vocalis (a GitHub login).
pub const CREATOR: &str = "Sakebul-islam";

/// The all-contributors file as it was when this version was built.
const BUILT_IN: &str = include_str!("../../.all-contributorsrc");
const LIVE_LIST: &str =
    "https://raw.githubusercontent.com/vocalis-labs/vocalis/main/.all-contributorsrc";
const CODE_CONTRIBUTORS: &str =
    "https://api.github.com/repos/vocalis-labs/vocalis/contributors?per_page=100";
const AVATAR_HOST: &str = "https://avatars.githubusercontent.com/";
const MAX_PEOPLE: usize = 100;
const MAX_AVATAR_BYTES: usize = 256 * 1024;
/// GitHub allows 60 unauthenticated requests an hour: ask at most hourly.
const KEEP_FOR: Duration = Duration::from_secs(60 * 60);

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        // About should not wait long: a slow GitHub shows the built-in list.
        .timeout(Duration::from_secs(8))
        .user_agent(concat!("Vocalis/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
});

static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
/// Logins whose GitHub profile About may open (built in, plus loaded ones).
static KNOWN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| {
    let mut set: HashSet<String> = parse_rc(BUILT_IN).into_iter().map(|p| p.login).collect();
    set.insert(CREATOR.to_string());
    Mutex::new(set)
});

#[derive(Debug, Clone, PartialEq)]
struct Person {
    login: String,
    name: String,
    avatar_url: Option<String>,
    contributions: Vec<String>,
}

/// A GitHub login: 1-39 letters, digits and single inner hyphens.
pub fn valid_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 39
        && !login.starts_with('-')
        && !login.ends_with('-')
        && !login.contains("--")
        && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// True for the GitHub profile of the creator or a contributor.
pub fn is_known_login(login: &str) -> bool {
    KNOWN
        .lock()
        .unwrap()
        .iter()
        .any(|k| k.eq_ignore_ascii_case(login))
}

fn parse_rc(text: &str) -> Vec<Person> {
    let rc: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let Some(list) = rc["contributors"].as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|c| {
            let login = c["login"].as_str().filter(|l| valid_login(l))?;
            Some(Person {
                login: login.to_string(),
                name: c["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(login)
                    .chars()
                    .take(80)
                    .collect(),
                avatar_url: c["avatar_url"].as_str().map(String::from),
                contributions: c["contributions"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .take(20)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .take(MAX_PEOPLE)
        .collect()
}

/// GitHub's code contributors, without bots.
fn parse_code_contributors(v: &Value) -> Vec<Person> {
    let Some(list) = v.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter(|c| c["type"].as_str() == Some("User"))
        .filter_map(|c| {
            let login = c["login"].as_str().filter(|l| valid_login(l))?;
            Some(Person {
                login: login.to_string(),
                name: login.to_string(),
                avatar_url: c["avatar_url"].as_str().map(String::from),
                contributions: vec!["code".into()],
            })
        })
        .take(MAX_PEOPLE)
        .collect()
}

/// The all-contributors list first, in its order, then code contributors
/// it does not name yet. Logins compare without case.
fn merge(listed: Vec<Person>, code: Vec<Person>) -> Vec<Person> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for mut p in listed {
        if seen.insert(p.login.to_ascii_lowercase()) {
            if p.avatar_url.is_none()
                && let Some(c) = code.iter().find(|c| c.login.eq_ignore_ascii_case(&p.login))
            {
                p.avatar_url.clone_from(&c.avatar_url);
            }
            out.push(p);
        }
    }
    for p in code {
        if seen.insert(p.login.to_ascii_lowercase()) {
            out.push(p);
        }
    }
    out.truncate(MAX_PEOPLE);
    out
}

/// A small copy of an avatar URL, if it is on GitHub's avatar host.
fn avatar_src(url: &str) -> Option<String> {
    if !url.starts_with(AVATAR_HOST) || url.len() > 300 {
        return None;
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    Some(format!("{url}{sep}s=96"))
}

async fn get_json(url: &str) -> Option<Value> {
    let res = CLIENT
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body = res.bytes().await.ok()?;
    if body.len() > 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

async fn get_text(url: &str) -> Option<String> {
    let res = CLIENT.get(url).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let body = res.bytes().await.ok()?;
    (body.len() <= 1024 * 1024).then(|| String::from_utf8_lossy(&body).into_owned())
}

/// The picture as a `data:` URL, or None.
async fn avatar(url: Option<String>) -> Option<String> {
    let src = avatar_src(url.as_deref()?)?;
    let res = CLIENT.get(&src).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let kind = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return None;
    }
    let bytes = res.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    Some(format!(
        "data:{kind};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

fn person_json(p: &Person, avatar: Option<String>) -> Value {
    json!({
        "login": p.login,
        "name": p.name,
        "contributions": p.contributions,
        "avatar": avatar,
    })
}

/// `{creator, contributors: [{login, name, contributions, avatar}], live}`.
/// `live` is false when GitHub could not be reached and the built-in list
/// is shown instead. Kept for an hour after a successful load.
pub async fn load() -> Value {
    if let Some((at, v)) = CACHE.lock().unwrap().as_ref()
        && at.elapsed() < KEEP_FOR
    {
        return v.clone();
    }

    let user_url = format!("https://api.github.com/users/{CREATOR}");
    let (rc, code, user) = tokio::join!(
        get_text(LIVE_LIST),
        get_json(CODE_CONTRIBUTORS),
        get_json(&user_url),
    );
    let live = rc.is_some() || code.is_some();
    let listed = rc
        .as_deref()
        .map(parse_rc)
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| parse_rc(BUILT_IN));
    let code = code
        .as_ref()
        .map(parse_code_contributors)
        .unwrap_or_default();
    let people = merge(listed, code);

    let creator = people
        .iter()
        .find(|p| p.login.eq_ignore_ascii_case(CREATOR))
        .cloned()
        .unwrap_or_else(|| Person {
            login: CREATOR.into(),
            name: CREATOR.into(),
            avatar_url: None,
            contributions: Vec::new(),
        });
    let creator_name = user
        .as_ref()
        .and_then(|u| u["name"].as_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| n.chars().take(80).collect())
        .unwrap_or_else(|| creator.name.clone());
    let creator_avatar_url = user
        .as_ref()
        .and_then(|u| u["avatar_url"].as_str())
        .map(String::from)
        .or_else(|| creator.avatar_url.clone());

    // All pictures at once.
    let mut tasks = tokio::task::JoinSet::new();
    for (i, p) in people.iter().enumerate() {
        let url = p.avatar_url.clone();
        tasks.spawn(async move { (i, avatar(url).await) });
    }
    let creator_task = tokio::spawn(avatar(creator_avatar_url));
    let mut pics = vec![None; people.len()];
    while let Some(Ok((i, pic))) = tasks.join_next().await {
        pics[i] = pic;
    }
    let creator_pic = creator_task.await.ok().flatten();

    {
        let mut known = KNOWN.lock().unwrap();
        known.extend(people.iter().map(|p| p.login.clone()));
    }
    let creator_json = person_json(
        &Person {
            name: creator_name,
            ..creator
        },
        creator_pic,
    );
    let list: Vec<Value> = people
        .iter()
        .zip(pics)
        .map(|(p, pic)| person_json(p, pic))
        .collect();
    let out = json!({ "creator": creator_json, "contributors": list, "live": live });
    if live {
        *CACHE.lock().unwrap() = Some((Instant::now(), out.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_list_has_the_creator() {
        let list = parse_rc(BUILT_IN);
        assert!(list.iter().any(|p| p.login == CREATOR));
        assert!(is_known_login("sakebul-islam"));
        assert!(!is_known_login("someone-else"));
    }

    #[test]
    fn logins_are_checked() {
        for ok in ["a", "Sakebul-islam", "x1-y2"] {
            assert!(valid_login(ok), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "a/b",
            "a b",
            "../x",
            &"a".repeat(40),
        ] {
            assert!(!valid_login(bad), "{bad}");
        }
    }

    #[test]
    fn listed_people_come_first_and_bots_are_left_out() {
        let listed = parse_rc(
            r#"{"contributors":[
                {"login":"Ana","name":"Ana B","contributions":["doc"]},
                {"login":"bad/login","name":"X"}
            ]}"#,
        );
        let code = parse_code_contributors(&json!([
            {"login":"ana","type":"User","avatar_url":"https://avatars.githubusercontent.com/u/1?v=4"},
            {"login":"dependabot[bot]","type":"Bot"},
            {"login":"Ben","type":"User","avatar_url":"https://avatars.githubusercontent.com/u/2?v=4"}
        ]));
        let people = merge(listed, code);
        let logins: Vec<&str> = people.iter().map(|p| p.login.as_str()).collect();
        assert_eq!(logins, ["Ana", "Ben"]);
        assert_eq!(people[0].name, "Ana B");
        assert_eq!(people[0].contributions, ["doc"]);
        // The picture comes from GitHub when the list has none.
        assert_eq!(
            people[0].avatar_url.as_deref(),
            Some("https://avatars.githubusercontent.com/u/1?v=4")
        );
        assert_eq!(people[1].contributions, ["code"]);
    }

    #[test]
    fn pictures_only_from_githubs_avatar_host() {
        assert_eq!(
            avatar_src("https://avatars.githubusercontent.com/u/1?v=4").as_deref(),
            Some("https://avatars.githubusercontent.com/u/1?v=4&s=96")
        );
        assert_eq!(
            avatar_src("https://avatars.githubusercontent.com/u/1").as_deref(),
            Some("https://avatars.githubusercontent.com/u/1?s=96")
        );
        assert!(avatar_src("https://evil.example/u/1").is_none());
        assert!(avatar_src("http://avatars.githubusercontent.com/u/1").is_none());
        assert!(avatar_src("https://avatars.githubusercontent.com.evil.example/x").is_none());
    }
}
