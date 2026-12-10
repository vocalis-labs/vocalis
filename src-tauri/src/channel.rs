//! Release channel of this build, taken from its version: "1.2.0" is stable,
//! "1.2.0-beta.1" is a beta (see CONTRIBUTING.md > Versions and releases).
//! Betas say so wherever the app shows its name, so nobody mistakes one for
//! a stable release.

use semver::Version;

/// "Beta", "Alpha" or "RC" for a pre-release, None for a stable build.
pub fn label(v: &Version) -> Option<String> {
    let pre = v.pre.as_str();
    if pre.is_empty() {
        return None;
    }
    let kind = pre.split('.').next().unwrap_or(pre).to_ascii_lowercase();
    Some(match kind.as_str() {
        "rc" => "RC".to_string(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        }
    })
}

/// "1.1.0" for stable, "1.1.1 Beta 1" for "1.1.1-beta.1".
pub fn version_label(v: &Version) -> String {
    let base = format!("{}.{}.{}", v.major, v.minor, v.patch);
    match label(v) {
        None => base,
        Some(kind) => {
            let n: Vec<&str> = v.pre.as_str().split('.').skip(1).collect();
            if n.is_empty() {
                format!("{base} {kind}")
            } else {
                format!("{base} {kind} {}", n.join("."))
            }
        }
    }
}

/// Window and tray name: "Vocalis" or "Vocalis Beta".
pub fn app_name(v: &Version) -> String {
    match label(v) {
        None => "Vocalis".to_string(),
        Some(kind) => format!("Vocalis {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn stable_builds_have_no_label() {
        assert_eq!(label(&v("1.1.0")), None);
        assert_eq!(version_label(&v("1.1.0")), "1.1.0");
        assert_eq!(app_name(&v("1.1.0")), "Vocalis");
    }

    #[test]
    fn betas_say_so_everywhere() {
        assert_eq!(label(&v("1.1.1-beta.1")).as_deref(), Some("Beta"));
        assert_eq!(version_label(&v("1.1.1-beta.1")), "1.1.1 Beta 1");
        assert_eq!(version_label(&v("2.0.0-beta.12")), "2.0.0 Beta 12");
        assert_eq!(app_name(&v("1.1.1-beta.1")), "Vocalis Beta");
    }

    #[test]
    fn other_pre_releases_are_named_too() {
        assert_eq!(version_label(&v("2.0.0-rc.2")), "2.0.0 RC 2");
        assert_eq!(version_label(&v("2.0.0-alpha")), "2.0.0 Alpha");
        assert_eq!(app_name(&v("2.0.0-rc.1")), "Vocalis RC");
    }
}
