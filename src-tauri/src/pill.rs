//! How the recording pill looks: five ready-made looks, or one of the
//! person's own.
//!
//! The pill page gets the look already resolved ([`resolve`]); the window
//! code uses its size and position. Colours reach the page's styles, so only
//! `#rrggbb` is ever accepted.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One look of the pill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PillLook {
    /// `#rrggbb`
    pub background: String,
    /// Text and wave, `#rrggbb`.
    pub text: String,
    /// The recording lamp, `#rrggbb`.
    pub lamp: String,
    /// "small" | "normal" | "large"
    pub size: String,
    /// "bottom" | "top" of the screen
    pub position: String,
    /// "round" | "square" (rounded corners)
    pub shape: String,
}

/// The saved choice: a ready-made look by id, or "custom" for `custom`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PillSettings {
    pub preset: String,
    pub custom: PillLook,
}

impl Default for PillSettings {
    fn default() -> Self {
        PillSettings {
            preset: "classic".into(),
            custom: preset("classic").unwrap_or_else(classic),
        }
    }
}

pub const SIZES: [&str; 3] = ["small", "normal", "large"];
pub const POSITIONS: [&str; 2] = ["bottom", "top"];
pub const SHAPES: [&str; 2] = ["round", "square"];

/// id, name, background, text, lamp, size, position, shape.
type Preset = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// The ready-made looks, in the order Settings shows them.
pub const PRESETS: [Preset; 5] = [
    (
        "classic", "Classic", "#1c1a17", "#f3efe7", "#ef5a3f", "normal", "bottom", "round",
    ),
    (
        "light", "Light", "#fbf9f5", "#1c1a17", "#e0482b", "normal", "bottom", "round",
    ),
    (
        "ocean", "Ocean", "#102a43", "#e6f0fa", "#3ec6e0", "normal", "bottom", "round",
    ),
    (
        "compact", "Compact", "#1c1a17", "#f3efe7", "#ef5a3f", "small", "top", "round",
    ),
    (
        "contrast",
        "High contrast",
        "#000000",
        "#ffffff",
        "#ffd400",
        "large",
        "bottom",
        "square",
    ),
];

fn look_of(p: &Preset) -> PillLook {
    PillLook {
        background: p.2.into(),
        text: p.3.into(),
        lamp: p.4.into(),
        size: p.5.into(),
        position: p.6.into(),
        shape: p.7.into(),
    }
}

fn classic() -> PillLook {
    look_of(&PRESETS[0])
}

/// A ready-made look by id.
pub fn preset(id: &str) -> Option<PillLook> {
    PRESETS.iter().find(|p| p.0 == id).map(look_of)
}

/// The look to draw: the ready-made one, or the person's own.
pub fn resolve(s: &PillSettings) -> PillLook {
    if s.preset == "custom" {
        s.custom.clone()
    } else {
        preset(&s.preset).unwrap_or_else(classic)
    }
}

/// How much bigger the pill (and its window) is than normal.
pub fn scale(look: &PillLook) -> f64 {
    match look.size.as_str() {
        "small" => 0.85,
        "large" => 1.25,
        _ => 1.0,
    }
}

/// Exactly `#rrggbb`, lower-cased; anything else is refused.
fn hex(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    let ok = s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit());
    ok.then(|| s.to_ascii_lowercase())
}

fn one_of(v: Option<&Value>, list: &[&str]) -> Option<String> {
    let s = v?.as_str()?;
    list.contains(&s).then(|| s.to_string())
}

/// Takes the parts of `input` that are valid; the rest stays as in `current`.
pub fn sanitize(input: &Value, current: &PillSettings) -> PillSettings {
    let mut out = current.clone();
    let Some(o) = input.as_object() else {
        return out;
    };
    if let Some(p) = o.get("preset").and_then(Value::as_str)
        && (p == "custom" || preset(p).is_some())
    {
        out.preset = p.to_string();
    }
    if let Some(c) = o.get("custom").and_then(Value::as_object) {
        let l = &mut out.custom;
        if let Some(v) = hex(c.get("background")) {
            l.background = v;
        }
        if let Some(v) = hex(c.get("text")) {
            l.text = v;
        }
        if let Some(v) = hex(c.get("lamp")) {
            l.lamp = v;
        }
        if let Some(v) = one_of(c.get("size"), &SIZES) {
            l.size = v;
        }
        if let Some(v) = one_of(c.get("position"), &POSITIONS) {
            l.position = v;
        }
        if let Some(v) = one_of(c.get("shape"), &SHAPES) {
            l.shape = v;
        }
    }
    out
}

/// The ready-made looks for Settings: `[{id, name, look}]`.
pub fn presets_json() -> Value {
    Value::Array(
        PRESETS
            .iter()
            .map(|p| serde_json::json!({ "id": p.0, "name": p.1, "look": look_of(p) }))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_is_todays_look() {
        let s = PillSettings::default();
        assert_eq!(s.preset, "classic");
        let l = resolve(&s);
        assert_eq!(
            (l.background.as_str(), l.text.as_str(), l.lamp.as_str()),
            ("#1c1a17", "#f3efe7", "#ef5a3f")
        );
        assert_eq!(
            (l.size.as_str(), l.position.as_str(), l.shape.as_str()),
            ("normal", "bottom", "round")
        );
        assert_eq!(scale(&l), 1.0);
    }

    #[test]
    fn five_ready_made_looks_with_valid_values() {
        assert_eq!(PRESETS.len(), 5);
        for p in &PRESETS {
            let l = look_of(p);
            for c in [&l.background, &l.text, &l.lamp] {
                assert_eq!(hex(Some(&json!(c))).as_deref(), Some(c.as_str()), "{}", p.0);
            }
            assert!(SIZES.contains(&l.size.as_str()));
            assert!(POSITIONS.contains(&l.position.as_str()));
            assert!(SHAPES.contains(&l.shape.as_str()));
        }
        assert_eq!(scale(&preset("compact").unwrap()), 0.85);
        assert_eq!(scale(&preset("contrast").unwrap()), 1.25);
        assert_eq!(preset("compact").unwrap().position, "top");
    }

    #[test]
    fn custom_draws_the_persons_own_look() {
        let s = sanitize(
            &json!({ "preset": "custom", "custom": {
                "background": "#123ABC", "text": "#ffffff", "lamp": "#00ff00",
                "size": "large", "position": "top", "shape": "square" } }),
            &PillSettings::default(),
        );
        let l = resolve(&s);
        assert_eq!(l.background, "#123abc");
        assert_eq!(
            (l.size.as_str(), l.position.as_str(), l.shape.as_str()),
            ("large", "top", "square")
        );
        // Back to a ready-made look: the own look is kept for later.
        let s = sanitize(&json!({ "preset": "ocean" }), &s);
        assert_eq!(resolve(&s).background, "#102a43");
        assert_eq!(s.custom.background, "#123abc");
    }

    #[test]
    fn colours_other_than_rrggbb_never_reach_the_page() {
        let before = PillSettings::default();
        for bad in [
            json!("red"),
            json!("#fff"),
            json!("#12345g"),
            json!("#123456; background: url(x)"),
            json!("rgb(1,2,3)"),
            json!(5),
            json!(null),
        ] {
            let s = sanitize(
                &json!({ "custom": { "background": bad, "text": bad, "lamp": bad } }),
                &before,
            );
            assert_eq!(s.custom, before.custom, "{bad}");
        }
    }

    #[test]
    fn unknown_choices_are_ignored() {
        let before = PillSettings::default();
        let s = sanitize(
            &json!({ "preset": "neon", "custom": { "size": "huge", "position": "left", "shape": "star" } }),
            &before,
        );
        assert_eq!(s, before);
        assert_eq!(sanitize(&json!("classic"), &before), before);
        // An unknown saved preset still draws a look.
        let odd = PillSettings {
            preset: "gone".into(),
            ..before
        };
        assert_eq!(resolve(&odd), preset("classic").unwrap());
    }

    #[test]
    fn settings_get_id_name_and_look() {
        let v = presets_json();
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 5);
        assert_eq!(a[0]["id"], "classic");
        assert_eq!(a[4]["name"], "High contrast");
        assert_eq!(a[2]["look"]["lamp"], "#3ec6e0");
    }
}
