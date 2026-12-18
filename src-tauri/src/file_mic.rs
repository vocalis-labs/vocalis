//! Development builds only: VOCALIS_FAKE_MIC=<16 kHz mono PCM16 WAV> plays
//! the file as the microphone, in real time, for end-to-end tests.

use super::Mic;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

struct FileMic(Arc<AtomicBool>, Option<std::thread::JoinHandle<f32>>);

impl Mic for FileMic {
    fn stop(mut self: Box<Self>) -> f32 {
        self.0.store(true, Ordering::SeqCst);
        self.1.take().and_then(|h| h.join().ok()).unwrap_or(0.0)
    }
}

pub fn start(
    path: &str,
    mut on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
    mut on_level: Box<dyn FnMut(f32) + Send>,
) -> Result<Box<dyn Mic>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let at = bytes
        .windows(4)
        .position(|w| w == b"data")
        .ok_or("not a wav")?
        + 8;
    let pcm = bytes[at..].to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let h = std::thread::spawn(move || {
        let mut peak = 0f32;
        for c in pcm.chunks(3200) {
            if s2.load(Ordering::SeqCst) {
                break;
            }
            let n = c.len() / 2;
            let rms = (c
                .chunks(2)
                .map(|b| {
                    let v = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
                    v * v
                })
                .sum::<f32>()
                / n.max(1) as f32)
                .sqrt();
            peak = peak.max(rms);
            on_level(rms);
            on_chunk(c.to_vec());
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // A real microphone keeps going after the speaker stops: silence
        // until the recording is stopped, so pauses can be heard.
        while !s2.load(Ordering::SeqCst) {
            on_level(0.0);
            on_chunk(vec![0; 3200]);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        peak
    });
    Ok(Box::new(FileMic(stop, Some(h))))
}
