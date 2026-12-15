//! Which microphone to use: the person's order of preference against what
//! is plugged in now, and what to say about a Bluetooth headset.

/// The device to open. The first name in `priority` that is connected wins;
/// otherwise the single choice from Settings, if it is connected; otherwise
/// the Windows default.
pub fn pick(priority: &[String], chosen: &str, present: &[String]) -> String {
    let here = |n: &str| present.iter().any(|p| p == n);
    priority
        .iter()
        .find(|n| here(n))
        .cloned()
        .or_else(|| (chosen != "default" && here(chosen)).then(|| chosen.to_string()))
        .unwrap_or_else(|| "default".to_string())
}

/// A headset microphone over Bluetooth: Windows switches the whole headset to
/// a narrow call mode while it is open, so speech sounds muffled and music
/// turns tinny. Names come from Windows, so this is a best guess.
pub fn is_bluetooth_headset(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("bluetooth")
        || n.contains("hands-free")
        || n.contains("handsfree")
        || n.contains("airpods")
        || n.contains("hfp")
}

/// What a few seconds of the microphone say about its level. `peak` is 0 to 1.
pub fn verdict(peak: f32) -> &'static str {
    if peak < 0.005 {
        "silent"
    } else if peak < 0.05 {
        "quiet"
    } else if peak > 0.98 {
        "loud"
    } else {
        "good"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_first_connected_choice_wins() {
        let present = v(&["Laptop mic", "USB mic"]);
        assert_eq!(
            pick(&v(&["USB mic", "Laptop mic"]), "default", &present),
            "USB mic"
        );
        // The first is unplugged: the next one.
        assert_eq!(
            pick(&v(&["Headset", "Laptop mic"]), "default", &present),
            "Laptop mic"
        );
        // None connected: the single choice, then the default.
        assert_eq!(pick(&v(&["Headset"]), "USB mic", &present), "USB mic");
        assert_eq!(pick(&v(&["Headset"]), "Gone mic", &present), "default");
        assert_eq!(pick(&[], "default", &present), "default");
        assert_eq!(pick(&[], "USB mic", &[]), "default");
    }

    #[test]
    fn bluetooth_headsets_are_recognised_by_name() {
        for n in [
            "Headset (Sam's Buds Hands-Free AG Audio)",
            "Headset (AirPods Pro)",
            "Bluetooth Headset",
            "Headset Microphone (HFP)",
        ] {
            assert!(is_bluetooth_headset(n), "{n}");
        }
        for n in [
            "Microphone Array (Realtek Audio)",
            "USB Audio Device",
            "Blue Yeti",
        ] {
            assert!(!is_bluetooth_headset(n), "{n}");
        }
    }

    #[test]
    fn level_verdicts() {
        assert_eq!(verdict(0.0), "silent");
        assert_eq!(verdict(0.02), "quiet");
        assert_eq!(verdict(0.3), "good");
        assert_eq!(verdict(1.0), "loud");
    }
}
