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

/// A sample this close to full scale (a hair under 32767) is clipped.
const CLIPPED: i16 = 32440;

/// How many of the PCM16 samples in `pcm` are clipped, and how many there are.
pub fn count_clipped(pcm: &[u8]) -> (usize, usize) {
    let mut clipped = 0;
    let mut total = 0;
    for b in pcm.as_chunks::<2>().0 {
        total += 1;
        if i16::from_le_bytes(*b).unsigned_abs() >= CLIPPED as u16 {
            clipped += 1;
        }
    }
    (clipped, total)
}

/// What a few seconds of the microphone say about its level. `peak` is the
/// highest 100 ms level (RMS, 0 to 1), which says whether anything came in;
/// "loud" needs clipped samples (0.2% or more of them), because the RMS of
/// clipped speech stays far below 1.
pub fn verdict(peak: f32, clipped: usize, total: usize) -> &'static str {
    if peak < 0.005 {
        "silent"
    } else if peak < 0.05 {
        "quiet"
    } else if total > 0 && clipped * 500 >= total {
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

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn clipped_samples_are_counted_at_full_scale_either_way() {
        assert_eq!(count_clipped(&pcm(&[0, 1000, -1000])), (0, 3));
        assert_eq!(
            count_clipped(&pcm(&[32767, -32768, 32440, -32440, 32439])),
            (4, 5)
        );
        assert_eq!(count_clipped(&[]), (0, 0));
        // A stray odd byte is ignored.
        assert_eq!(count_clipped(&[0xFF, 0x7F, 0x01]), (1, 1));
    }

    #[test]
    fn level_verdicts() {
        assert_eq!(verdict(0.0, 0, 64_000), "silent");
        assert_eq!(verdict(0.02, 0, 64_000), "quiet");
        assert_eq!(verdict(0.3, 0, 64_000), "good");
        // A few clipped samples in a long test are not "too loud".
        assert_eq!(verdict(0.3, 10, 64_000), "good");
        // 0.2% or more is.
        assert_eq!(verdict(0.3, 128, 64_000), "loud");
        // Clipped speech has a chunk level far below 1: it is still loud.
        assert_eq!(verdict(0.81, 9_000, 64_000), "loud");
        // Nothing heard is never "loud".
        assert_eq!(verdict(0.0, 0, 0), "silent");
    }
}
