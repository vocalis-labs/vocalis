//! Makes quiet or distant speech loud and clear enough for the recognizer.
//!
//! A voice from across the room reaches the microphone at a small fraction of
//! its usual level, buried in hum. Both the live stream and the clips sent to
//! the text model go through here first: a high-pass filter removes hum and
//! rumble below 120 Hz, a gain brings speech up to a steady level (never down), and a
//! soft limiter keeps the loudest moments from clipping. The recording kept
//! in History stays as it was heard.

/// RMS that speech is brought up to (about -21 dBFS).
const TARGET: f32 = 3000.0;
/// At most +24 dB for a whole clip, +22 dB for the live stream.
const MAX_GAIN: f32 = 16.0;
const MAX_LIVE_GAIN: f32 = 12.0;
/// Peaks above this are bent down smoothly, never past `CEILING`.
const KNEE: f32 = 24000.0;
const CEILING: f32 = 32000.0;
/// 50 ms of samples.
const FRAME: usize = 800;

/// Second-order high-pass section (RBJ cookbook, Q = 0.707) at 120 Hz for
/// 16 kHz audio.
#[derive(Default, Clone)]
struct Biquad {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    // b0 = b2 = (1 + cos w) / 2a0, b1 = -(1 + cos w) / a0, w = 2π·120/16000.
    const B0: f32 = 0.967_227;
    const B1: f32 = -1.934_454;
    const A1: f32 = -1.933_38;
    const A2: f32 = 0.935_528;
    fn run(&mut self, x: f32) -> f32 {
        let y =
            Self::B0 * (x + self.x2) + Self::B1 * self.x1 - Self::A1 * self.y1 - Self::A2 * self.y2;
        (self.x2, self.x1, self.y2, self.y1) = (self.x1, x, self.y1, y);
        y
    }
}

/// Two sections: 24 dB per octave below 120 Hz. A microphone's hum and
/// rumble can be as loud as a distant voice, yet nearly all of it sits below
/// 150 Hz, where speech carries little that matters for understanding it.
#[derive(Default, Clone)]
struct HighPass(Biquad, Biquad);

impl HighPass {
    fn run(&mut self, x: f32) -> f32 {
        self.1.run(self.0.run(x))
    }
}

fn samples(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b) as f32)
        .collect()
}

fn limit(x: f32) -> i16 {
    let a = x.abs();
    let y = if a <= KNEE {
        a
    } else {
        KNEE + (CEILING - KNEE) * ((a - KNEE) / (CEILING - KNEE)).tanh()
    };
    (y.copysign(x)).round() as i16
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

fn percentile(sorted: &[f32], p: usize) -> f32 {
    sorted
        .get((sorted.len() * p / 100).min(sorted.len().saturating_sub(1)))
        .copied()
        .unwrap_or(0.0)
}

/// Loudness (RMS) of each whole 50 ms frame after the high-pass filter, so
/// hum does not count as speech. Keeps its filter between calls; pass whole
/// frames.
#[derive(Default)]
pub struct Levels(HighPass);

impl Levels {
    pub fn push(&mut self, pcm: &[u8]) -> Vec<f64> {
        let s: Vec<f32> = samples(pcm).into_iter().map(|x| self.0.run(x)).collect();
        s.as_chunks::<FRAME>()
            .0
            .iter()
            .map(|f| rms(f) as f64)
            .collect()
    }
}

/// `Levels` of a whole recording.
pub fn levels(pcm: &[u8]) -> Vec<f64> {
    Levels::default().push(pcm)
}

/// A whole clip, ready for the recognizer: filtered and brought up to a
/// steady speech level. A clip with no speech in it comes back unchanged.
pub fn enhance(pcm: &[u8]) -> Vec<u8> {
    let mut hp = HighPass::default();
    let s: Vec<f32> = samples(pcm).into_iter().map(|x| hp.run(x)).collect();
    let mut frames: Vec<f32> = s.chunks(FRAME).map(rms).collect();
    frames.sort_by(|a, b| a.total_cmp(b));
    let floor = percentile(&frames, 10);
    let voiced: Vec<f32> = frames
        .iter()
        .copied()
        .filter(|&r| r > (floor * 2.5).max(30.0))
        .collect();
    if voiced.len() < 4 {
        return pcm.to_vec();
    }
    let level = percentile(&voiced, 90);
    let gain = (TARGET / level).clamp(1.0, MAX_GAIN);
    s.iter()
        .flat_map(|&x| limit(x * gain).to_le_bytes())
        .collect()
}

/// The same for the live stream, chunk by chunk: it follows the speaker's
/// level (quickly up, slowly down) and ignores the room's own noise.
#[derive(Default)]
pub struct Agc {
    hp: HighPass,
    /// Recent speech level; 0 until speech is heard.
    level: f32,
    /// Quietest recent chunk: the room.
    floor: f32,
    gain: f32,
}

impl Agc {
    pub fn new() -> Self {
        Self {
            gain: 1.0,
            ..Default::default()
        }
    }

    pub fn process(&mut self, pcm: &[u8]) -> Vec<u8> {
        let s: Vec<f32> = samples(pcm).into_iter().map(|x| self.hp.run(x)).collect();
        if s.is_empty() {
            return Vec::new();
        }
        let r = rms(&s);
        self.floor = if self.floor == 0.0 || r < self.floor {
            r.max(1.0)
        } else {
            // Rises slowly, so a long stretch of speech is not taken for
            // the room; any pause brings it straight back down.
            self.floor * 0.995 + r * 0.005
        };
        if r > (self.floor * 2.5).max(30.0) {
            self.level = if self.level == 0.0 {
                r
            } else if r > self.level {
                self.level * 0.4 + r * 0.6
            } else {
                self.level * 0.9 + r * 0.1
            };
        }
        let want = if self.level == 0.0 {
            1.0
        } else {
            (TARGET / self.level).clamp(1.0, MAX_LIVE_GAIN)
        };
        let from = self.gain;
        let to = if want < from {
            want
        } else {
            from + (want - from) * 0.3
        };
        self.gain = to;
        let n = s.len() as f32;
        s.iter()
            .enumerate()
            .flat_map(|(i, &x)| limit(x * (from + (to - from) * i as f32 / n)).to_le_bytes())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 300 Hz tone of `amp` for `secs`, with `quiet` seconds of silence
    /// before and after.
    fn tone(amp: f32, secs: f32, quiet: f32) -> Vec<u8> {
        let n = |t: f32| (t * 16000.0) as usize;
        let mut out = vec![0u8; n(quiet) * 2];
        for i in 0..n(secs) {
            let v = (i as f32 / 16000.0 * 300.0 * std::f32::consts::TAU).sin() * amp;
            out.extend_from_slice(&(v as i16).to_le_bytes());
        }
        out.extend(vec![0u8; n(quiet) * 2]);
        out
    }

    fn level(pcm: &[u8]) -> f32 {
        let s = samples(pcm);
        let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        peak / std::f32::consts::SQRT_2
    }

    #[test]
    fn a_distant_voice_is_brought_up_to_speech_level() {
        let far = tone(300.0, 2.0, 0.5);
        let out = enhance(&far);
        assert_eq!(out.len(), far.len());
        let l = level(&out);
        assert!((2600.0..=3400.0).contains(&l), "{l}");
    }

    #[test]
    fn a_voice_already_loud_is_left_alone_and_never_clips() {
        let loud = tone(20000.0, 1.0, 0.2);
        let out = enhance(&loud);
        let peak = samples(&out).iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak <= CEILING && peak > 19000.0, "{peak}");
    }

    #[test]
    fn a_very_faint_voice_is_raised_at_most_24_db() {
        let faint = tone(50.0, 1.0, 0.2);
        let l = level(&enhance(&faint));
        assert!(
            l <= 50.0 / std::f32::consts::SQRT_2 * MAX_GAIN * 1.05,
            "{l}"
        );
        assert!(l > 400.0, "{l}");
    }

    #[test]
    fn hum_does_not_count_as_speech() {
        // 50 Hz hum at the level of a quiet voice, then the voice on top.
        let hum: Vec<u8> = (0..16000)
            .flat_map(|i| {
                (((i as f32 / 16000.0 * 50.0 * std::f32::consts::TAU).sin() * 300.0) as i16)
                    .to_le_bytes()
            })
            .collect();
        let l = levels(&hum);
        let quiet = l[4..].iter().fold(0.0f64, |m, &x| m.max(x));
        assert!(quiet < 30.0, "hum left after the filter: {quiet}");
        let voice = levels(&tone(300.0, 1.0, 0.0));
        assert!(voice[4..].iter().all(|&x| x > 180.0), "speech band kept");
    }

    #[test]
    fn silence_stays_silent() {
        let quiet = vec![0u8; 32000];
        assert_eq!(enhance(&quiet), quiet);
        let mut agc = Agc::new();
        assert!(agc.process(&quiet).iter().all(|&b| b == 0));
    }

    #[test]
    fn the_live_stream_follows_a_quiet_speaker() {
        // As in a dictation: a moment of quiet, then the voice.
        let far = tone(300.0, 3.0, 0.5);
        let far = &far[..far.len() - 16000];
        let mut agc = Agc::new();
        let mut last = Vec::new();
        for chunk in far.chunks(3200) {
            last = agc.process(chunk);
        }
        // 212 RMS needs +23 dB; the live stream stops at +22 dB.
        let l = level(&last);
        assert!((2200.0..=3500.0).contains(&l), "{l}");
        // A loud word afterwards is turned down at once, not clipped.
        let loud = tone(16000.0, 0.1, 0.0);
        let out = agc.process(&loud);
        let peak = samples(&out).iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak <= CEILING, "{peak}");
    }

    #[test]
    fn room_noise_alone_is_not_pumped_up() {
        // Steady low hiss with no speech: the floor follows it, so the
        // stream is not raised to speech level.
        let mut agc = Agc::new();
        let hiss: Vec<u8> = (0..16000 * 3)
            .flat_map(|i: i32| ((((i * 7919) % 61) - 30) as i16).to_le_bytes())
            .collect();
        let mut last = Vec::new();
        for chunk in hiss.chunks(3200) {
            last = agc.process(chunk);
        }
        assert!(level(&last) < 200.0, "{}", level(&last));
    }
}
