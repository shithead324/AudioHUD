//! Audio capture (WASAPI loopback + microphone), FFT and bar analysis.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

use crate::settings::Settings;

pub const FFT_N: usize = 2048;

// ---------------------------------------------------------------------------
// Shared sample ring buffers (one for system audio, one for the mic)
// ---------------------------------------------------------------------------

struct Ring {
    buf: [f32; FFT_N],
    pos: usize,
    rate: u32,
    last: Option<Instant>,
}

pub struct Source {
    ring: Mutex<Ring>,
}

impl Source {
    const fn new() -> Self {
        Source {
            ring: Mutex::new(Ring {
                buf: [0.0; FFT_N],
                pos: 0,
                rate: 48000,
                last: None,
            }),
        }
    }

    fn push(&self, samples: &[f32], rate: u32) {
        let mut guard = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let r = &mut *guard;
        r.rate = rate;
        for &s in samples {
            let p = r.pos;
            r.buf[p] = s;
            r.pos = (p + 1) % FFT_N;
        }
        r.last = Some(Instant::now());
    }

    /// Copies the newest FFT_N samples (oldest first). Returns the sample rate,
    /// or None if no audio has arrived recently (= silence).
    fn snapshot(&self, out: &mut [f32]) -> Option<u32> {
        let guard = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let r = &*guard;
        match r.last {
            Some(t) if t.elapsed() < Duration::from_millis(120) => {}
            _ => return None,
        }
        for i in 0..FFT_N {
            out[i] = r.buf[(r.pos + i) % FFT_N];
        }
        Some(r.rate)
    }
}

static LOOPBACK: Source = Source::new();
static MIC: Source = Source::new();

// ---------------------------------------------------------------------------
// Capture threads
// ---------------------------------------------------------------------------

/// Handle to a running capture thread. Dropping it stops the thread.
pub struct Capture {
    stop: Arc<AtomicBool>,
}

impl Capture {
    /// `mic = false` -> system audio (loopback of the default output device).
    /// `mic = true`  -> default microphone.
    pub fn start(mic: bool) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || unsafe { capture_thread(mic, &flag) });
        Capture { stop }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

unsafe fn capture_thread(mic: bool, stop: &AtomicBool) {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let sink = if mic { &MIC } else { &LOOPBACK };
    while !stop.load(Ordering::Relaxed) {
        let wait_ms = match run_session(mic, stop, sink) {
            Ok(()) => 100,
            Err(_) => 1000, // no device / permission denied / etc. -> retry slowly
        };
        let mut waited = 0;
        while waited < wait_ms && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
            waited += 50;
        }
    }
    CoUninitialize();
}

unsafe fn default_device_id(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    let dev = e.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
    let id = dev.GetId().ok()?;
    let s = id.to_string().ok();
    CoTaskMemFree(Some(id.0 as *const _));
    s
}

/// Runs one capture session until stop, an error, or the default device changes.
unsafe fn run_session(mic: bool, stop: &AtomicBool, sink: &Source) -> Result<()> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let flow = if mic { eCapture } else { eRender };
    let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole)?;
    let start_id = default_device_id(&enumerator, flow);

    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let fmt = client.GetMixFormat()?;
    let channels = ((*fmt).nChannels as usize).max(1);
    let bits = (*fmt).wBitsPerSample;
    let rate = (*fmt).nSamplesPerSec;

    let flags = if mic { 0 } else { AUDCLNT_STREAMFLAGS_LOOPBACK };
    let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, fmt, None);
    CoTaskMemFree(Some(fmt as *const _));
    init?;

    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;

    let mut scratch: Vec<f32> = Vec::with_capacity(4096);
    let mut last_check = Instant::now();

    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));

            loop {
                let frames_avail = capture.GetNextPacketSize()?;
                if frames_avail == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames: u32 = 0;
                let mut buf_flags: u32 = 0;
                capture.GetBuffer(&mut data, &mut frames, &mut buf_flags, None, None)?;

                let n = frames as usize;
                scratch.clear();
                if buf_flags & 2 != 0 || data.is_null() {
                    // AUDCLNT_BUFFERFLAGS_SILENT
                    scratch.resize(n, 0.0);
                } else if bits == 32 {
                    let bytes = std::slice::from_raw_parts(data, n * channels * 4);
                    for frame in bytes.chunks_exact(channels * 4) {
                        let mut sum = 0.0f32;
                        for c in frame.chunks_exact(4) {
                            sum += f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                        }
                        scratch.push(sum / channels as f32);
                    }
                } else if bits == 16 {
                    let bytes = std::slice::from_raw_parts(data, n * channels * 2);
                    for frame in bytes.chunks_exact(channels * 2) {
                        let mut sum = 0.0f32;
                        for c in frame.chunks_exact(2) {
                            sum += i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0;
                        }
                        scratch.push(sum / channels as f32);
                    }
                }
                capture.ReleaseBuffer(frames)?;
                if !scratch.is_empty() {
                    sink.push(&scratch, rate);
                }
            }

            // Follow the default device if the user switches output/input.
            if last_check.elapsed() > Duration::from_secs(2) {
                last_check = Instant::now();
                if default_device_id(&enumerator, flow) != start_id {
                    return Ok(());
                }
            }
        }
        Ok(())
    })();

    let _ = client.Stop();
    result
}

// ---------------------------------------------------------------------------
// FFT (radix-2, in place)
// ---------------------------------------------------------------------------

struct Fft {
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<usize>,
}

impl Fft {
    fn new() -> Self {
        let n = FFT_N;
        let bits = n.trailing_zeros();
        let rev = (0..n)
            .map(|i| (i.reverse_bits() >> (usize::BITS - bits)) as usize)
            .collect();
        let mut cos = Vec::with_capacity(n / 2);
        let mut sin = Vec::with_capacity(n / 2);
        for k in 0..n / 2 {
            let a = 2.0 * std::f32::consts::PI * k as f32 / n as f32;
            cos.push(a.cos());
            sin.push(a.sin());
        }
        Fft { cos, sin, rev }
    }

    fn run(&self, re: &mut [f32], im: &mut [f32]) {
        let n = FFT_N;
        for i in 0..n {
            let j = self.rev[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            let mut start = 0;
            while start < n {
                for k in 0..half {
                    let wr = self.cos[k * step];
                    let wi = -self.sin[k * step];
                    let a = start + k;
                    let b = a + half;
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
                start += len;
            }
            len <<= 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Analyzer: audio -> smoothed bar heights (0..1)
// ---------------------------------------------------------------------------

pub struct Analyzer {
    fft: Fft,
    window: Vec<f32>,
    samples: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    mag: Vec<f32>,
    lin: Vec<f32>,
    /// Smoothed bar heights in 0..=1, index 0 = lowest frequency.
    pub vals: Vec<f32>,
}

impl Analyzer {
    pub fn new() -> Self {
        let window = (0..FFT_N)
            .map(|i| {
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FFT_N as f32 - 1.0)).cos()
            })
            .collect();
        Analyzer {
            fft: Fft::new(),
            window,
            samples: vec![0.0; FFT_N],
            re: vec![0.0; FFT_N],
            im: vec![0.0; FFT_N],
            mag: vec![0.0; FFT_N / 2],
            lin: Vec::new(),
            vals: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.vals.iter_mut().for_each(|v| *v = 0.0);
    }

    /// Frequency edges (Hz) of bar `i` out of `n`, spaced logarithmically
    /// across `f_min..f_max`.
    fn band_edges(i: usize, n: usize, f_min: f32, f_max: f32) -> (f32, f32) {
        let ratio = (f_max / f_min).powf(1.0 / n as f32);
        (f_min * ratio.powi(i as i32), f_min * ratio.powi(i as i32 + 1))
    }

    /// FFT of `self.samples` and adds each bar's band magnitude into `self.lin`.
    /// Only the user's frequency range `st.freq_min..st.freq_max` is analysed.
    fn accumulate(&mut self, rate: u32, n: usize, st: &Settings) {
        for i in 0..FFT_N {
            self.re[i] = self.samples[i] * self.window[i];
            self.im[i] = 0.0;
        }
        self.fft.run(&mut self.re, &mut self.im);
        // Normalized so a full-scale sine reads ~1.0
        let norm = 4.0 / FFT_N as f32;
        for k in 0..FFT_N / 2 {
            self.mag[k] = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt() * norm;
        }

        let bin_hz = rate as f32 / FFT_N as f32;
        // Never look above ~Nyquist (keeps every band inside the FFT output),
        // and keep the range valid even if the lower edge is above that limit.
        let f_max = (st.freq_max as f32).min(rate as f32 * 0.45);
        let f_min = (st.freq_min as f32).min(f_max / 1.1);
        for i in 0..n {
            let (lo, hi) = Self::band_edges(i, n, f_min, f_max);
            let (lo_b, hi_b) = (lo / bin_hz, hi / bin_hz);
            let m = if hi_b - lo_b < 1.0 {
                // Narrow (bass) band: interpolate between neighbouring bins.
                let c = (lo_b + hi_b) * 0.5;
                let k = (c.floor() as usize).min(FFT_N / 2 - 2);
                let frac = c - k as f32;
                self.mag[k] * (1.0 - frac) + self.mag[k + 1] * frac
            } else {
                let a = (lo_b.ceil() as usize).max(1);
                let b = (hi_b.floor() as usize).min(FFT_N / 2 - 1);
                let mut peak = 0.0f32;
                for k in a..=b.max(a) {
                    peak = peak.max(self.mag[k]);
                }
                peak
            };
            self.lin[i] += m;
        }
    }

    /// Advances one frame. `dt` = seconds since the previous frame.
    pub fn update(&mut self, dt: f32, st: &Settings) {
        let n = st.bars as usize;
        self.lin.clear();
        self.lin.resize(n, 0.0);
        if self.vals.len() != n {
            self.vals.clear();
            self.vals.resize(n, 0.0);
        }

        let mut any = false;
        if let Some(rate) = LOOPBACK.snapshot(&mut self.samples) {
            self.accumulate(rate, n, st);
            any = true;
        }
        if st.mic {
            if let Some(rate) = MIC.snapshot(&mut self.samples) {
                self.accumulate(rate, n, st);
                any = true;
            }
        }

        let gain_db = (st.sensitivity as f32 - 50.0) * 0.4;
        let (f_min, f_max) = (st.freq_min as f32, st.freq_max as f32);
        let gate_db = st.gate_db as f32;
        let release = (st.smoothing_ms as f32 / 1000.0).max(0.005);
        const ATTACK: f32 = 0.008; // seconds - fast, so beats hit sharply

        for i in 0..n {
            // Raw level of this bar's band in dB relative to full scale
            // (a full-scale sine = 0 dB). Independent of the sensitivity setting.
            let level_db = 20.0 * self.lin[i].max(1e-7).log10();
            let target = if !any || (st.gate && level_db < gate_db) {
                // Silence, or quieter than the loudness threshold: bar stays off.
                0.0
            } else {
                let (lo, hi) = Self::band_edges(i, n, f_min, f_max);
                let fc = (lo * hi).sqrt();
                let db = level_db
                    + 2.0 * (fc / 500.0).log2() // gentle treble tilt
                    + gain_db;
                ((db + 80.0) / 72.0).clamp(0.0, 1.0).powf(1.3)
            };
            let cur = self.vals[i];
            let tau = if target > cur { ATTACK } else { release };
            let k = 1.0 - (-dt / tau).exp();
            let next = cur + (target - cur) * k;
            self.vals[i] = if next < 0.002 { 0.0 } else { next };
        }
    }
}
