//! Hears whether a phrase ends with a rising voice, as a question asked by
//! tone alone often does ("You're coming tomorrow?"). The live transcript
//! carries no tone, so without this such a question is written as a
//! statement.
//!
//! A pitch track of the last seconds of speech, worked out on the PC: the
//! voice counts as rising when it ends near or above the speaker's usual
//! pitch and climbs over the last 300 ms. Plain arithmetic, no model.

/// 16 kHz, 16-bit mono, as recorded.
const RATE: usize = 16_000;
/// 40 ms analysis window, a new one every 10 ms.
const WIN: usize = 640;
const HOP: usize = 160;
/// Voice pitch range searched, in Hz.
const F_MIN: usize = 70;
const F_MAX: usize = 400;
/// Quieter windows are not voice.
const MIN_RMS: f32 = 300.0;
/// How alike a window must be to itself one period later to count as voiced.
const MIN_PERIODICITY: f32 = 0.6;
/// Seconds of speech before the end that set the speaker's usual pitch.
const LOOK_BACK_S: usize = 4;
/// The last stretch of voice, in windows (300 ms).
const TAIL: usize = 30;
/// The end may lie at most this far below the usual pitch (semitones) …
const END_FLOOR: f32 = -1.5;
/// … and must climb at least this much over the last stretch.
const MIN_RISE: f32 = 1.0;

fn samples(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32)
        .collect()
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// The pitch of each window in Hz, 0 where there is no voice.
fn pitch_track(x: &[f32]) -> Vec<f32> {
    let (lo, hi) = (RATE / F_MAX, RATE / F_MIN);
    let mut out = Vec::new();
    let mut start = 0;
    while start + WIN + hi <= x.len() {
        let f = &x[start..start + WIN + hi];
        let a = &f[..WIN];
        if rms(a) < MIN_RMS {
            out.push(0.0);
            start += HOP;
            continue;
        }
        let mean = f.iter().sum::<f32>() / f.len() as f32;
        let f: Vec<f32> = f.iter().map(|v| v - mean).collect();
        let a = &f[..WIN];
        let ea: f32 = a.iter().map(|v| v * v).sum();
        let (mut best, mut best_lag) = (0.0f32, 0usize);
        for lag in lo..hi {
            let b = &f[lag..lag + WIN];
            let (dot, eb) = a
                .iter()
                .zip(b)
                .fold((0.0f32, 0.0f32), |(d, e), (p, q)| (d + p * q, e + q * q));
            let c = dot / ((ea * eb).sqrt() + 1e-9);
            if c > best {
                best = c;
                best_lag = lag;
            }
        }
        out.push(if best > MIN_PERIODICITY {
            RATE as f32 / best_lag as f32
        } else {
            0.0
        });
        start += HOP;
    }
    out
}

/// Whether the voice rises at the end of `pcm` (16 kHz, 16-bit mono).
/// False when there is too little voice to tell.
pub fn rises_at_end(pcm: &[u8]) -> bool {
    let x = samples(pcm);
    // Up to the last loud window: trailing silence says nothing.
    let Some(end) = (0..x.len() / HOP)
        .rev()
        .find(|&i| rms(&x[i * HOP..((i * HOP) + WIN).min(x.len())]) >= MIN_RMS)
        .map(|i| ((i * HOP) + WIN + RATE / F_MIN).min(x.len()))
    else {
        return false;
    };
    let from = end.saturating_sub(LOOK_BACK_S * RATE);
    let track = pitch_track(&x[from..end]);
    let voiced: Vec<(usize, f32)> = track
        .iter()
        .enumerate()
        .filter(|(_, f)| **f > 0.0)
        .map(|(i, f)| (i, 12.0 * (f / 100.0).log2()))
        .collect();
    if voiced.len() < 10 {
        return false;
    }
    let usual = median(&mut voiced.iter().map(|v| v.1).collect::<Vec<_>>());
    let last = voiced[voiced.len() - 1].0;
    let tail: Vec<f32> = voiced
        .iter()
        .filter(|v| v.0 + TAIL >= last)
        .map(|v| v.1)
        .collect();
    let k = (tail.len() / 3).max(3).min(tail.len());
    let start = median(&mut tail[..k].to_vec());
    let finish = median(&mut tail[tail.len() - k..].to_vec());
    finish - usual > END_FLOOR && finish - start > MIN_RISE
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voiced sound (a pitch with harmonics) whose pitch follows `hz(t)`,
    /// `secs` long, then 300 ms of silence.
    fn voice(secs: f32, hz: impl Fn(f32) -> f32) -> Vec<u8> {
        let n = (secs * RATE as f32) as usize;
        let mut phase = 0.0f32;
        let mut out = Vec::with_capacity((n + RATE / 3) * 2);
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            phase += std::f32::consts::TAU * hz(t) / RATE as f32;
            let v =
                6000.0 * phase.sin() + 3000.0 * (2.0 * phase).sin() + 1500.0 * (3.0 * phase).sin();
            out.extend_from_slice(&(v as i16).to_le_bytes());
        }
        out.extend(std::iter::repeat_n(0u8, RATE / 3 * 2));
        out
    }

    /// 1.6 s around 140 Hz, then the last 0.4 s glides to `to` Hz.
    fn phrase(to: f32) -> Vec<u8> {
        voice(2.0, move |t| {
            let base = 140.0 + 8.0 * (t * 5.0).sin();
            if t < 1.6 {
                base
            } else {
                base + (to - base) * (t - 1.6) / 0.4
            }
        })
    }

    #[test]
    fn a_rising_end_is_heard_and_a_falling_or_level_one_is_not() {
        assert!(rises_at_end(&phrase(200.0)), "rising to 200 Hz");
        assert!(!rises_at_end(&phrase(100.0)), "falling to 100 Hz");
        assert!(!rises_at_end(&phrase(140.0)), "level");
    }

    #[test]
    fn silence_noise_and_tiny_clips_are_never_questions() {
        assert!(!rises_at_end(&[]));
        assert!(!rises_at_end(&[0u8; 3]));
        assert!(!rises_at_end(&vec![0u8; RATE * 4]));
        // White-ish noise: loud, but no pitch.
        let mut seed = 1u32;
        let noise: Vec<u8> = (0..RATE * 2)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (((seed >> 16) as i16) / 4).to_le_bytes()
            })
            .collect();
        assert!(!rises_at_end(&noise));
    }

    #[test]
    fn only_the_last_seconds_count() {
        // A long rise early on, then a falling end: a statement.
        let mut pcm = phrase(220.0);
        pcm.extend(phrase(100.0));
        pcm.extend(phrase(100.0));
        pcm.extend(phrase(100.0));
        assert!(!rises_at_end(&pcm));
        // And the other way round.
        let mut pcm = phrase(100.0);
        pcm.extend(phrase(100.0));
        pcm.extend(phrase(210.0));
        assert!(rises_at_end(&pcm));
    }
}
