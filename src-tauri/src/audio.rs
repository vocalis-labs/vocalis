//! Microphone capture with cpal (WASAPI on Windows).
//!
//! Replaces the Electron overlay recorder (overlay.js + recorder-worklet.js):
//! 16 kHz mono PCM16 little-endian in 100 ms chunks (1600 samples, 3200
//! bytes), the last one shorter. Each chunk's RMS level counts towards the
//! session peak exactly like the worklet's per-chunk `level` did, so the
//! controller's SILENCE_PEAK threshold keeps its meaning. The meter gets an
//! RMS level every 50 ms.
//!
//! The cpal stream is not Send, so it is created, owned and dropped on a
//! dedicated thread that also downmixes, resamples and chunks the audio.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const OUT_RATE: u32 = 16_000;
/// 100 ms at 16 kHz (3200 bytes of PCM16).
const CHUNK_SAMPLES: usize = 1600;
/// 50 ms at 16 kHz, for the level meter.
const LEVEL_SAMPLES: usize = 800;
/// Input frames per resampler call (about 21 ms at 48 kHz).
const RESAMPLER_CHUNK: usize = 1024;
/// After stop, keep reading the device this long so audio still sitting in
/// the WASAPI buffer (the end of the last word) is not lost.
const STOP_TAIL: Duration = Duration::from_millis(60);

/// Names of the capture devices, for the settings picker.
pub fn list_inputs() -> Vec<String> {
    let host = cpal::default_host();
    let mut out: Vec<String> = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for d in devices {
            if let Ok(desc) = d.description() {
                let name = desc.name().to_string();
                if !name.is_empty() && !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// Name of the Windows default capture device.
pub fn default_input_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .and_then(|d| d.description().ok())
        .map(|d| d.name().to_string())
}

#[derive(Debug, Clone)]
pub enum MicError {
    /// Windows Settings > Privacy > Microphone is off for desktop apps.
    Denied,
    /// No capture device.
    NotFound,
    /// Device in exclusive use by another app.
    Busy,
    Other(String),
}

impl MicError {
    /// Same texts as MIC_ERRORS in src/main/controller.js.
    pub fn message(&self) -> String {
        match self {
            MicError::Denied => "Microphone access is off. Allow desktop apps to use the microphone in Windows Settings > Privacy > Microphone",
            MicError::NotFound => "No microphone found",
            MicError::Busy => "The microphone is being used by another app",
            MicError::Other(_) => "Could not start the microphone",
        }
        .to_string()
    }
}

impl std::fmt::Display for MicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MicError::Other(detail) => write!(f, "{}: {detail}", self.message()),
            _ => f.write_str(&self.message()),
        }
    }
}

impl std::error::Error for MicError {}

fn map_error(e: &cpal::Error) -> MicError {
    use cpal::ErrorKind as K;
    match e.kind() {
        K::PermissionDenied => MicError::Denied,
        K::DeviceBusy => MicError::Busy,
        K::DeviceNotAvailable => MicError::NotFound,
        _ => {
            let text = e.to_string();
            if is_access_denied(&text) {
                MicError::Denied
            } else if text.contains("0x8889000A") || text.contains("-2004287478") {
                // AUDCLNT_E_DEVICE_IN_USE, in case a wrapper hid the kind.
                MicError::Busy
            } else if text.contains("0x80070490") || text.contains("-2147023728") {
                // E_NOTFOUND (ERROR_NOT_FOUND as HRESULT)
                MicError::NotFound
            } else {
                MicError::Other(text)
            }
        }
    }
}

/// WASAPI reports the privacy switch as E_ACCESSDENIED (0x80070005), which
/// cpal folds into BackendError with the HRESULT in the message.
fn is_access_denied(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("0x80070005")
        || lower.contains("-2147024891")
        || lower.contains("e_accessdenied")
        || lower.contains("access is denied")
}

pub struct RecordingSummary {
    /// Highest per-100 ms-chunk RMS level (0..1).
    pub peak: f32,
}

enum Msg {
    Data(Vec<f32>),
    Stop,
}

/// A running capture. Dropping it without `stop()` cancels: the microphone
/// is released and no further callbacks are made (a callback already
/// running at that moment still finishes).
pub struct Recorder {
    tx: mpsc::Sender<Msg>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<f32>>,
}

impl Recorder {
    /// device: a name from list_inputs() or "default" (unknown name -> default device).
    pub fn start(
        device: &str,
        on_chunk: impl FnMut(Vec<u8>) + Send + 'static,
        on_level: impl FnMut(f32) + Send + 'static,
        on_lost: impl Fn() + Send + Sync + 'static,
    ) -> Result<Recorder, MicError> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), MicError>>(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let data_tx = tx.clone();
        let device = device.to_string();
        let cancel2 = cancel.clone();
        let thread = std::thread::Builder::new()
            .name("vocalis-mic".into())
            .spawn(move || {
                let (stream, rate) = match open_stream(&device, data_tx, Arc::new(on_lost)) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return 0.0;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(map_error(&e)));
                    return 0.0;
                }
                let mut pipe =
                    match Pipeline::new(rate, Box::new(on_chunk), Box::new(on_level), cancel2) {
                        Ok(p) => p,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return 0.0;
                        }
                    };
                let _ = ready_tx.send(Ok(()));
                drop(ready_tx);

                // Recording: process until stop (or until the Recorder is gone).
                while let Ok(Msg::Data(v)) = rx.recv() {
                    pipe.push(&v);
                }
                if !pipe.cancelled() {
                    // Tail: collect what the device still holds.
                    let deadline = Instant::now() + STOP_TAIL;
                    loop {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            break;
                        }
                        match rx.recv_timeout(left) {
                            Ok(Msg::Data(v)) => pipe.push(&v),
                            Ok(Msg::Stop) => {}
                            Err(_) => break,
                        }
                    }
                }
                drop(stream); // releases the microphone; no more callbacks
                while let Ok(m) = rx.try_recv() {
                    if let Msg::Data(v) = m {
                        pipe.push(&v);
                    }
                }
                pipe.finish()
            })
            .map_err(|e| MicError::Other(format!("could not start the audio thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Recorder {
                tx,
                cancel,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(MicError::Other(
                    "the audio thread ended unexpectedly".into(),
                ))
            }
        }
    }

    /// Stops recording. Blocks until every sample, including the final short
    /// chunk, has been delivered to `on_chunk`.
    pub fn stop(mut self) -> RecordingSummary {
        let _ = self.tx.send(Msg::Stop);
        let peak = self
            .thread
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or(0.0);
        RecordingSummary { peak }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.cancel.store(true, Ordering::SeqCst);
            let _ = self.tx.send(Msg::Stop);
            // Not joined: the thread drops the stream and exits on its own.
        }
    }
}

fn find_device(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    if !name.is_empty()
        && name != "default"
        && let Ok(devices) = host.input_devices()
    {
        for d in devices {
            if d.description().map(|x| x.name() == name).unwrap_or(false) {
                return Some(d);
            }
        }
    }
    host.default_input_device()
}

/// Builds (but does not play) the input stream. Returns it with its rate.
fn open_stream(
    name: &str,
    tx: mpsc::Sender<Msg>,
    on_lost: Arc<dyn Fn() + Send + Sync>,
) -> Result<(cpal::Stream, u32), MicError> {
    let host = cpal::default_host();
    let device = find_device(&host, name).ok_or(MicError::NotFound)?;
    let supported = device.default_input_config().map_err(|e| map_error(&e))?;
    let channels = supported.channels().max(1) as usize;
    let rate = supported.sample_rate();
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, config, channels, tx, on_lost),
        SampleFormat::F64 => build::<f64>(&device, config, channels, tx, on_lost),
        SampleFormat::I16 => build::<i16>(&device, config, channels, tx, on_lost),
        SampleFormat::I24 => build::<cpal::I24>(&device, config, channels, tx, on_lost),
        SampleFormat::I32 => build::<i32>(&device, config, channels, tx, on_lost),
        SampleFormat::I8 => build::<i8>(&device, config, channels, tx, on_lost),
        SampleFormat::U8 => build::<u8>(&device, config, channels, tx, on_lost),
        SampleFormat::U16 => build::<u16>(&device, config, channels, tx, on_lost),
        other => {
            return Err(MicError::Other(format!(
                "unsupported sample format {other}"
            )));
        }
    }
    .map_err(|e| map_error(&e))?;
    Ok((stream, rate))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    tx: mpsc::Sender<Msg>,
    on_lost: Arc<dyn Fn() + Send + Sync>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let scale = 1.0 / channels as f32;
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            // Downmix: average of all channels (what Web Audio did for
            // channelCount: 1).
            let mono: Vec<f32> = if channels == 1 {
                data.iter()
                    .map(|&s| <f32 as FromSample<T>>::from_sample_(s))
                    .collect()
            } else {
                data.chunks_exact(channels)
                    .map(|f| {
                        f.iter()
                            .map(|&s| <f32 as FromSample<T>>::from_sample_(s))
                            .sum::<f32>()
                            * scale
                    })
                    .collect()
            };
            let _ = tx.send(Msg::Data(mono));
        },
        {
            let told = AtomicBool::new(false);
            move |err: cpal::Error| {
                // Xruns are ignored. The device going away is reported once,
                // so the recording can carry on with another microphone;
                // stop() still flushes what was captured.
                if matches!(err.kind(), cpal::ErrorKind::DeviceNotAvailable)
                    && !told.swap(true, Ordering::SeqCst)
                {
                    on_lost();
                }
            }
        },
        None,
    )
}

type ChunkFn = Box<dyn FnMut(Vec<u8>) + Send>;
type LevelFn = Box<dyn FnMut(f32) + Send>;

/// Mono f32 at the device rate in -> 16 kHz PCM16 chunks + levels out.
struct Pipeline {
    in_rate: u32,
    resampler: Option<Fft<f32>>,
    /// Mono input waiting for a full resampler chunk.
    pending: Vec<f32>,
    /// Scratch output of one resampler call.
    scratch: Vec<f32>,
    /// Total input frames received.
    in_total: u64,
    /// Output frames kept (after the resampler delay was dropped).
    out_total: u64,
    /// Resampler delay still to drop, in output frames.
    skip: usize,
    /// 16 kHz samples not yet sent as a chunk.
    out: Vec<f32>,
    level_sum: f32,
    level_n: usize,
    peak: f32,
    on_chunk: ChunkFn,
    on_level: LevelFn,
    cancel: Arc<AtomicBool>,
}

impl Pipeline {
    fn new(
        in_rate: u32,
        on_chunk: ChunkFn,
        on_level: LevelFn,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, MicError> {
        let resampler = if in_rate == OUT_RATE {
            None
        } else {
            Some(
                Fft::<f32>::new(
                    in_rate as usize,
                    OUT_RATE as usize,
                    RESAMPLER_CHUNK,
                    1,
                    FixedSync::Input,
                )
                .map_err(|e| MicError::Other(format!("resampler: {e}")))?,
            )
        };
        let skip = resampler.as_ref().map(|r| r.output_delay()).unwrap_or(0);
        let scratch = vec![
            0.0;
            resampler
                .as_ref()
                .map(|r| r.output_frames_max())
                .unwrap_or(0)
        ];
        Ok(Pipeline {
            in_rate,
            resampler,
            pending: Vec::with_capacity(RESAMPLER_CHUNK * 2),
            scratch,
            in_total: 0,
            out_total: 0,
            skip,
            out: Vec::with_capacity(CHUNK_SAMPLES * 2),
            level_sum: 0.0,
            level_n: 0,
            peak: 0.0,
            on_chunk,
            on_level,
            cancel,
        })
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn push(&mut self, mono: &[f32]) {
        if self.cancelled() {
            return;
        }
        self.in_total += mono.len() as u64;
        if self.resampler.is_none() {
            self.emit_samples(mono, u64::MAX);
            self.send_full_chunks();
            return;
        }
        self.pending.extend_from_slice(mono);
        loop {
            let need = self
                .resampler
                .as_ref()
                .map(|r| r.input_frames_next())
                .unwrap_or(usize::MAX);
            if self.pending.len() < need {
                break;
            }
            self.run_resampler(need, None);
            self.pending.drain(..need);
        }
        self.send_full_chunks();
    }

    /// Runs one resampler call over `pending[..frames]` (or a partial chunk).
    fn run_resampler(&mut self, frames: usize, partial: Option<usize>) {
        let Some(r) = self.resampler.as_mut() else {
            return;
        };
        let need = r.input_frames_next();
        let zeros;
        let input: &[f32] = if partial.is_some() {
            // The adapter must cover a full chunk; the tail is read as silence.
            let mut v = self.pending[..frames.min(self.pending.len())].to_vec();
            v.resize(need, 0.0);
            zeros = v;
            &zeros
        } else {
            &self.pending[..frames]
        };
        let Ok(inp) = InterleavedSlice::new(input, 1, need) else {
            return;
        };
        let cap = self.scratch.len();
        let Ok(mut outp) = InterleavedSlice::new_mut(&mut self.scratch, 1, cap) else {
            return;
        };
        let indexing = partial.map(|p| Indexing {
            input_offset: 0,
            output_offset: 0,
            partial_len: Some(p),
            active_channels_mask: None,
        });
        let written = match r.process_into_buffer(&inp, &mut outp, indexing.as_ref()) {
            Ok((_, w)) => w,
            Err(_) => return,
        };
        let produced: Vec<f32> = self.scratch[..written].to_vec();
        let mut slice = &produced[..];
        if self.skip > 0 {
            let s = self.skip.min(slice.len());
            self.skip -= s;
            slice = &slice[s..];
        }
        let expected = self.expected_out();
        self.emit_samples(slice, expected);
    }

    /// Output frames that correspond to all input received so far.
    fn expected_out(&self) -> u64 {
        ((self.in_total as f64) * OUT_RATE as f64 / self.in_rate as f64).round() as u64
    }

    /// Appends 16 kHz samples (at most up to `limit` in total) and feeds the meter.
    fn emit_samples(&mut self, samples: &[f32], limit: u64) {
        let room = limit
            .saturating_sub(self.out_total)
            .min(samples.len() as u64) as usize;
        for &s in &samples[..room] {
            self.out.push(s);
            let c = s.clamp(-1.0, 1.0);
            self.level_sum += c * c;
            self.level_n += 1;
            if self.level_n == LEVEL_SAMPLES {
                let level = (self.level_sum / LEVEL_SAMPLES as f32).sqrt();
                self.level_sum = 0.0;
                self.level_n = 0;
                if !self.cancelled() {
                    (self.on_level)(level);
                }
            }
        }
        self.out_total += room as u64;
    }

    fn send_full_chunks(&mut self) {
        while self.out.len() >= CHUNK_SAMPLES {
            let rest = self.out.split_off(CHUNK_SAMPLES);
            let chunk = std::mem::replace(&mut self.out, rest);
            self.send_chunk(&chunk);
        }
    }

    fn send_chunk(&mut self, samples: &[f32]) {
        if samples.is_empty() || self.cancelled() {
            return;
        }
        let (bytes, level) = to_pcm16(samples);
        if level > self.peak {
            self.peak = level;
        }
        (self.on_chunk)(bytes);
    }

    /// Pushes the resampler's remaining output and sends the final chunk.
    fn finish(mut self) -> f32 {
        if self.cancelled() {
            return self.peak;
        }
        if self.resampler.is_some() {
            let expected = self.expected_out();
            // What is left of the input, as a partial chunk.
            let left = self.pending.len();
            self.run_resampler(left, Some(left));
            self.pending.clear();
            // Then silence until the delayed tail has come out.
            let mut guard = 0;
            while self.out_total < expected && guard < 64 {
                self.run_resampler(0, Some(0));
                guard += 1;
            }
        }
        self.send_full_chunks();
        let last = std::mem::take(&mut self.out);
        self.send_chunk(&last);
        self.peak
    }
}

/// Same conversion as recorder-worklet.js: clamp, scale asymmetrically,
/// truncate. Returns the bytes and the chunk's RMS.
fn to_pcm16(samples: &[f32]) -> (Vec<u8>, f32) {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    let mut sum = 0.0f32;
    for &x in samples {
        let s = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
        sum += s * s;
        let v = if s < 0.0 { s * 32768.0 } else { s * 32767.0 } as i16;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    (bytes, (sum / samples.len().max(1) as f32).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn run(in_rate: u32, input: &[f32], sizes: &[usize]) -> (Vec<Vec<u8>>, Vec<f32>, f32) {
        let chunks = Arc::new(Mutex::new(Vec::new()));
        let levels = Arc::new(Mutex::new(Vec::new()));
        let c2 = chunks.clone();
        let l2 = levels.clone();
        let mut p = Pipeline::new(
            in_rate,
            Box::new(move |b| c2.lock().unwrap().push(b)),
            Box::new(move |l| l2.lock().unwrap().push(l)),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let mut i = 0;
        let mut k = 0;
        while i < input.len() {
            let n = sizes[k % sizes.len()].min(input.len() - i);
            p.push(&input[i..i + n]);
            i += n;
            k += 1;
        }
        let peak = p.finish();
        let c = chunks.lock().unwrap().clone();
        let l = levels.lock().unwrap().clone();
        (c, l, peak)
    }

    fn decode(chunks: &[Vec<u8>]) -> Vec<f32> {
        chunks
            .iter()
            .flat_map(|c| {
                c.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            })
            .collect()
    }

    fn sine(rate: u32, freq: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    /// Goertzel power at `freq`.
    fn power(x: &[f32], rate: f32, freq: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * freq / rate;
        let c = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &v in x {
            let s = v + c * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        s1 * s1 + s2 * s2 - c * s1 * s2
    }

    fn check_rate(rate: u32) {
        let secs = 1.537; // not a whole number of chunks
        let n = (rate as f32 * secs) as usize;
        let input = sine(rate, 1000.0, 0.5, n);
        // Irregular callback sizes, like a real device.
        let (chunks, levels, peak) = run(rate, &input, &[480, 441, 7, 1000, 256, 3333]);
        let expected = ((n as f64) * 16000.0 / rate as f64).round() as usize;
        let total: usize = chunks.iter().map(|c| c.len() / 2).sum();
        assert_eq!(total, expected, "rate {rate}: sample count");
        for c in &chunks[..chunks.len() - 1] {
            assert_eq!(c.len(), 3200, "rate {rate}: full chunks are 3200 bytes");
        }
        assert!(chunks.last().unwrap().len() <= 3200);
        assert_eq!(levels.len(), expected / LEVEL_SAMPLES);
        let out = decode(&chunks);
        // Aligned with the input (delay removed): compare with the ideal
        // 16 kHz sine away from the very start and end (filter ringing).
        // rubato's reported delay is whole frames; the true FFT delay can be
        // up to half a frame more, so fit the phase (a*sin + b*cos) first.
        let margin = 200;
        let w = 2.0 * std::f64::consts::PI * 1000.0 / 16000.0;
        let (mut ss, mut sc, mut cc, mut ys, mut yc) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
        for (i, &y) in out.iter().enumerate().take(out.len() - margin).skip(margin) {
            let (s, c) = ((w * i as f64).sin(), (w * i as f64).cos());
            let y = y as f64;
            ss += s * s;
            sc += s * c;
            cc += c * c;
            ys += y * s;
            yc += y * c;
        }
        let det = ss * cc - sc * sc;
        let a = (ys * cc - yc * sc) / det;
        let b = (yc * ss - ys * sc) / det;
        let amp = (a * a + b * b).sqrt();
        let delay = -(b.atan2(a)) / w; // in output samples
        assert!((amp - 0.5).abs() < 0.005, "rate {rate}: amplitude {amp}");
        assert!(delay.abs() <= 0.51, "rate {rate}: delay {delay} samples");
        let mut max_err = 0.0f64;
        for (i, &y) in out.iter().enumerate().take(out.len() - margin).skip(margin) {
            let fit = a * (w * i as f64).sin() + b * (w * i as f64).cos();
            max_err = max_err.max((y as f64 - fit).abs());
        }
        eprintln!("rate {rate}: amp {amp:.4}, delay {delay:.3} samples, max err {max_err:.5}");
        assert!(max_err < 0.002, "rate {rate}: max error {max_err}");
        // Frequency preserved: almost all energy at 1 kHz.
        let p1 = power(&out[margin..out.len() - margin], 16000.0, 1000.0);
        let p2 = power(&out[margin..out.len() - margin], 16000.0, 1050.0);
        assert!(p1 > 1000.0 * p2, "rate {rate}: tone not at 1 kHz");
        // RMS of a 0.5 sine is 0.354.
        assert!((peak - 0.3535).abs() < 0.01, "rate {rate}: peak {peak}");
        // No clicks: the largest step between neighbours stays that of the sine.
        let max_step = out
            .windows(2)
            .skip(margin)
            .take(out.len() - 2 * margin)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        let ideal_step = 0.5 * 2.0 * std::f32::consts::PI * 1000.0 / 16000.0;
        assert!(
            max_step < ideal_step * 1.02,
            "rate {rate}: step {max_step} vs {ideal_step}"
        );
    }

    #[test]
    fn resample_48k() {
        check_rate(48000);
    }
    #[test]
    fn resample_44k1() {
        check_rate(44100);
    }
    #[test]
    fn resample_96k() {
        check_rate(96000);
    }
    #[test]
    fn resample_8k_up() {
        check_rate(8000);
    }
    #[test]
    fn passthrough_16k() {
        check_rate(16000);
    }

    #[test]
    fn short_input_still_flushed() {
        // 30 ms at 48 kHz: less than one resampler chunk and less than one
        // output chunk must still come out.
        let input = sine(48000, 440.0, 0.3, 1440);
        let (chunks, _, _) = run(48000, &input, &[1440]);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len(), 480 * 2);
    }

    #[test]
    fn empty_input() {
        let (chunks, levels, peak) = run(48000, &[], &[1]);
        assert!(chunks.is_empty());
        assert!(levels.is_empty());
        assert_eq!(peak, 0.0);
    }

    #[test]
    fn pcm_conversion_matches_worklet() {
        let (b, _) = to_pcm16(&[1.0, -1.0, 0.5, -0.5, 2.0, -2.0, 0.0]);
        let v: Vec<i16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| i16::from_le_bytes(*x))
            .collect();
        assert_eq!(v, vec![32767, -32768, 16383, -16384, 32767, -32768, 0]);
    }

    #[test]
    fn mic_error_texts() {
        assert_eq!(MicError::NotFound.message(), "No microphone found");
        assert_eq!(
            MicError::Busy.message(),
            "The microphone is being used by another app"
        );
        assert!(
            MicError::Denied
                .message()
                .starts_with("Microphone access is off.")
        );
        assert_eq!(
            MicError::Other("x".into()).message(),
            "Could not start the microphone"
        );
        assert!(is_access_denied(
            "Failed to build audio client: Access is denied. (0x80070005)"
        ));
    }

    #[test]
    fn recorder_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Recorder>();
    }
}
