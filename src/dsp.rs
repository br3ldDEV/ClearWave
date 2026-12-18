use crate::config::{DenoiserKind, InputChannelMode, VoiceChangerPreset};
#[cfg(feature = "deepfilter")]
use deep_filter_rt::tract::DfTract;
#[cfg(feature = "deepfilter")]
use ndarray::Array2;
use nnnoiseless::DenoiseState;
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

pub const SR: u32 = 48_000;
pub const FRAME: usize = 480; // 10 ms at 48 kHz (native for both DeepFilterNet3 & RNNoise)
pub const DB_MIN: f32 = -90.0;
pub const DB_MAX: f32 = 0.0;

#[inline]
pub fn rms_db(x: &[f32]) -> f32 {
    if x.is_empty() {
        return DB_MIN;
    }
    let sum_sq: f32 = x
        .iter()
        .map(|&v| if v.is_finite() { v * v } else { 0.0 })
        .sum();
    let rms = (sum_sq / x.len() as f32).sqrt();
    if !rms.is_finite() {
        return DB_MIN;
    }
    (20.0 * (rms + 1e-9).log10()).clamp(DB_MIN, DB_MAX)
}

/// Sample-accurate circular delay line used for Latency-Aligned Dry/Wet mixing.
/// Eliminates the slapback echo / comb-filtering that otherwise occurs when mixing
/// 0 ms dry audio with a 10–30 ms delayed AI denoiser output.
pub struct SampleDelayLine {
    buf: Vec<f32>,
    pos: usize,
    delay: usize,
}

impl SampleDelayLine {
    pub fn new(delay_samples: usize) -> Self {
        Self {
            buf: vec![0.0; delay_samples.max(1)],
            pos: 0,
            delay: delay_samples,
        }
    }

    pub fn set_delay(&mut self, delay_samples: usize) {
        if self.delay == delay_samples {
            return;
        }
        self.delay = delay_samples;
        self.buf.clear();
        self.buf.resize(delay_samples.max(1), 0.0);
        self.pos = 0;
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }

    #[inline]
    pub fn process_frame(&mut self, input: &[f32; FRAME], output: &mut [f32; FRAME]) {
        if self.delay == 0 {
            output.copy_from_slice(input);
            return;
        }
        let len = self.delay;
        let mut p = self.pos;
        for i in 0..FRAME {
            output[i] = self.buf[p];
            self.buf[p] = input[i];
            p += 1;
            if p >= len {
                p = 0;
            }
        }
        self.pos = p;
    }
}

/// Transparent 1st-order DC blocker (~10 Hz cutoff at 48 kHz).
/// Removes microphone / ADC DC offset even when the user disables the HPF,
/// preventing gate/mute clicks and preserving headroom.
pub struct DcBlocker {
    x1: f64,
    y1: f64,
}

impl DcBlocker {
    pub fn new() -> Self {
        Self { x1: 0.0, y1: 0.0 }
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        const R: f64 = 0.9987;
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s as f64 } else { 0.0 };
            let y = x - self.x1 + R * self.y1;
            self.x1 = x;
            if y.is_finite() {
                self.y1 = y;
                *s = y as f32;
            } else {
                self.x1 = 0.0;
                self.y1 = 0.0;
                *s = 0.0;
            }
        }
    }
}

/// Transparent studio peak limiter (1:1 linear below ceiling, fast attack, smooth release,
/// soft-clip safety guard at 0.985 so loud plosives never digitally clip).
/// Returns `true` if limiting engaged on this block.
pub struct PeakLimiter {
    env: f32,
}

impl PeakLimiter {
    pub fn new() -> Self {
        Self { env: 0.0 }
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) -> bool {
        const THRESHOLD: f32 = 0.88; // ~-1.1 dBFS: 100% transparent below this
        const SAFETY_START: f32 = 0.92;
        const SAFETY_HEADROOM: f32 = 0.065; // Asymptotic ceiling = 0.985
        const ATTACK: f32 = 0.35; // ~0.14 ms fast transient catch
        const RELEASE: f32 = 0.00042; // ~50 ms smooth recovery at 48 kHz

        let mut engaged = false;
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let ax = x.abs();
            if ax > self.env {
                self.env += ATTACK * (ax - self.env);
            } else {
                self.env += RELEASE * (ax - self.env);
            }
            if !self.env.is_finite() {
                self.env = 0.0;
            }

            let gain = if self.env > THRESHOLD {
                engaged = true;
                THRESHOLD / self.env
            } else {
                1.0
            };
            let y = x * gain;
            let ay = y.abs();
            *s = if ay <= SAFETY_START {
                y
            } else {
                engaged = true;
                let over = ay - SAFETY_START;
                let soft = SAFETY_START + SAFETY_HEADROOM * (over / SAFETY_HEADROOM).tanh();
                y.signum() * soft
            };
        }
        engaged
    }
}

/// Gentle headroom guard used before AI denoisers: 1:1 linear below 0.92,
/// smoothly rounds extreme peaks into [-0.99, 0.99] instead of harsh hard-clipping.
#[inline]
pub fn soft_headroom_guard(x: f32) -> f32 {
    const START: f32 = 0.92;
    const HEADROOM: f32 = 0.07;
    let ax = x.abs();
    if ax <= START {
        x
    } else {
        let over = ax - START;
        x.signum() * (START + HEADROOM * (over / HEADROOM).tanh())
    }
}

/// Adaptive multi-channel to mono microphone downmixer supporting Auto, Left (Ch1),
/// Right (Ch2), and Mono Mix (L+R) modes for stereo & dual-XLR audio interfaces.
pub struct StereoDownmixer {
    mode: InputChannelMode,
    env_l: f32,
    env_r: f32,
    w_l: f32,
    w_r: f32,
}

impl StereoDownmixer {
    pub fn new() -> Self {
        Self {
            mode: InputChannelMode::Auto,
            env_l: 0.0,
            env_r: 0.0,
            w_l: 0.5,
            w_r: 0.5,
        }
    }

    pub fn set_mode(&mut self, mode: InputChannelMode) {
        self.mode = mode;
    }

    pub fn downmix_f32(&mut self, data: &[f32], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend_from_slice(data);
            return;
        }
        match self.mode {
            InputChannelMode::Left => {
                for frame in data.chunks_exact(ch) {
                    out.push(frame[0]);
                }
                return;
            }
            InputChannelMode::Right => {
                for frame in data.chunks_exact(ch) {
                    out.push(frame[1]);
                }
                return;
            }
            InputChannelMode::MonoMix => {
                for frame in data.chunks_exact(ch) {
                    out.push((frame[0] + frame[1]) * 0.5);
                }
                return;
            }
            InputChannelMode::Auto => {}
        }

        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let frames = data.len() / ch;
        for frame in data.chunks_exact(ch) {
            sum_l += if frame[0].is_finite() { frame[0].abs() } else { 0.0 };
            sum_r += if frame[1].is_finite() { frame[1].abs() } else { 0.0 };
        }
        let inv_n = 1.0 / frames.max(1) as f32;
        self.update_weights(sum_l * inv_n, sum_r * inv_n);

        for frame in data.chunks_exact(ch) {
            out.push(frame[0] * self.w_l + frame[1] * self.w_r);
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn downmix_i16(&mut self, data: &[i16], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend(data.iter().map(|&s| s as f32 / 32768.0));
            return;
        }
        match self.mode {
            InputChannelMode::Left => {
                for frame in data.chunks_exact(ch) {
                    out.push(frame[0] as f32 / 32768.0);
                }
                return;
            }
            InputChannelMode::Right => {
                for frame in data.chunks_exact(ch) {
                    out.push(frame[1] as f32 / 32768.0);
                }
                return;
            }
            InputChannelMode::MonoMix => {
                for frame in data.chunks_exact(ch) {
                    let l = frame[0] as f32 / 32768.0;
                    let r = frame[1] as f32 / 32768.0;
                    out.push((l + r) * 0.5);
                }
                return;
            }
            InputChannelMode::Auto => {}
        }

        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let frames = data.len() / ch;
        for frame in data.chunks_exact(ch) {
            sum_l += (frame[0] as f32 / 32768.0).abs();
            sum_r += (frame[1] as f32 / 32768.0).abs();
        }
        let inv_n = 1.0 / frames.max(1) as f32;
        self.update_weights(sum_l * inv_n, sum_r * inv_n);

        for frame in data.chunks_exact(ch) {
            let l = frame[0] as f32 / 32768.0;
            let r = frame[1] as f32 / 32768.0;
            out.push(l * self.w_l + r * self.w_r);
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn downmix_u16(&mut self, data: &[u16], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend(data.iter().map(|&s| (s as f32 / 65535.0) * 2.0 - 1.0));
            return;
        }
        match self.mode {
            InputChannelMode::Left => {
                for frame in data.chunks_exact(ch) {
                    out.push((frame[0] as f32 / 65535.0) * 2.0 - 1.0);
                }
                return;
            }
            InputChannelMode::Right => {
                for frame in data.chunks_exact(ch) {
                    out.push((frame[1] as f32 / 65535.0) * 2.0 - 1.0);
                }
                return;
            }
            InputChannelMode::MonoMix => {
                for frame in data.chunks_exact(ch) {
                    let l = (frame[0] as f32 / 65535.0) * 2.0 - 1.0;
                    let r = (frame[1] as f32 / 65535.0) * 2.0 - 1.0;
                    out.push((l + r) * 0.5);
                }
                return;
            }
            InputChannelMode::Auto => {}
        }

        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let frames = data.len() / ch;
        for frame in data.chunks_exact(ch) {
            sum_l += ((frame[0] as f32 / 65535.0) * 2.0 - 1.0).abs();
            sum_r += ((frame[1] as f32 / 65535.0) * 2.0 - 1.0).abs();
        }
        let inv_n = 1.0 / frames.max(1) as f32;
        self.update_weights(sum_l * inv_n, sum_r * inv_n);

        for frame in data.chunks_exact(ch) {
            let l = (frame[0] as f32 / 65535.0) * 2.0 - 1.0;
            let r = (frame[1] as f32 / 65535.0) * 2.0 - 1.0;
            out.push(l * self.w_l + r * self.w_r);
        }
    }

    fn update_weights(&mut self, avg_l: f32, avg_r: f32) {
        if !self.env_l.is_finite() {
            self.env_l = 0.0;
        }
        if !self.env_r.is_finite() {
            self.env_r = 0.0;
        }
        let al = if avg_l.is_finite() { avg_l } else { 0.0 };
        let ar = if avg_r.is_finite() { avg_r } else { 0.0 };
        self.env_l = self.env_l * 0.92 + al * 0.08;
        self.env_r = self.env_r * 0.92 + ar * 0.08;
        const ACTIVE_FLOOR: f32 = 1e-4;
        let (target_l, target_r) = if self.env_l > ACTIVE_FLOOR && self.env_l > self.env_r * 4.5 {
            (1.0, 0.0)
        } else if self.env_r > ACTIVE_FLOOR && self.env_r > self.env_l * 4.5 {
            (0.0, 1.0)
        } else {
            (0.5, 0.5)
        };
        self.w_l += 0.15 * (target_l - self.w_l);
        self.w_r += 0.15 * (target_r - self.w_r);
    }
}

/// 2nd-order Direct Form II Transposed Biquad in `f64` precision (NaN-safe).
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn set_coeffs(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_low_shelf(&mut self, freq_hz: f64, gain_db: f64) {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * freq_hz / (SR as f64);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / std::f64::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.set_coeffs(b0, b1, b2, a0, a1, a2);
    }

    fn set_peaking(&mut self, freq_hz: f64, q: f64, gain_db: f64) {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * freq_hz / (SR as f64);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        self.set_coeffs(b0, b1, b2, a0, a1, a2);
    }

    fn set_high_shelf(&mut self, freq_hz: f64, gain_db: f64) {
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * freq_hz / (SR as f64);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / std::f64::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.set_coeffs(b0, b1, b2, a0, a1, a2);
    }

    fn set_high_pass(&mut self, freq_hz: f64, q: f64) {
        let w0 = 2.0 * std::f64::consts::PI * freq_hz / (SR as f64);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.set_coeffs(b0, b1, b2, a0, a1, a2);
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn set_low_pass(&mut self, freq_hz: f64, q: f64) {
        let w0 = 2.0 * std::f64::consts::PI * freq_hz / (SR as f64);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.set_coeffs(b0, b1, b2, a0, a1, a2);
    }

    fn reset_state(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let x64 = if x.is_finite() { x as f64 } else { 0.0 };
        let y = self.b0 * x64 + self.z1;
        self.z1 = self.b1 * x64 - self.a1 * y + self.z2;
        self.z2 = self.b2 * x64 - self.a2 * y;
        if y.is_finite() && self.z1.is_finite() && self.z2.is_finite() {
            y as f32
        } else {
            self.z1 = 0.0;
            self.z2 = 0.0;
            0.0
        }
    }

    fn process_in_place(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            *s = self.tick(*s);
        }
    }
}

/// 2nd-order Butterworth high-pass filter (Direct Form II Transposed).
pub struct HighPassFilter {
    cutoff: f32,
    bq: Biquad,
}

impl HighPassFilter {
    pub fn new(cutoff_hz: f32) -> Self {
        let mut s = Self {
            cutoff: 0.0,
            bq: Biquad::identity(),
        };
        s.set_cutoff(cutoff_hz);
        s
    }

    pub fn set_cutoff(&mut self, cutoff_hz: f32) {
        if !cutoff_hz.is_finite() {
            return;
        }
        let c = cutoff_hz.clamp(20.0, 300.0);
        if (c - self.cutoff).abs() < 0.2 {
            return;
        }
        self.cutoff = c;
        self.bq
            .set_high_pass(c as f64, std::f64::consts::FRAC_1_SQRT_2);
    }

    pub fn reset(&mut self) {
        self.bq.reset();
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        self.bq.process_in_place(buf);
    }
}

/// 3-Band Voice Equalizer (Low Shelf 160 Hz / Mid Peak 1000 Hz / High Shelf 4500 Hz).
pub struct VoiceEq {
    low_db: f32,
    mid_db: f32,
    high_db: f32,
    low: Biquad,
    mid: Biquad,
    high: Biquad,
}

impl VoiceEq {
    pub fn new() -> Self {
        Self {
            low_db: 0.0,
            mid_db: 0.0,
            high_db: 0.0,
            low: Biquad::identity(),
            mid: Biquad::identity(),
            high: Biquad::identity(),
        }
    }

    pub fn set_gains(&mut self, low_db: f32, mid_db: f32, high_db: f32) {
        let l = low_db.clamp(-12.0, 12.0);
        let m = mid_db.clamp(-12.0, 12.0);
        let h = high_db.clamp(-12.0, 12.0);
        if (l - self.low_db).abs() > 0.05 {
            self.low_db = l;
            if l.abs() < 0.05 {
                self.low = Biquad::identity();
            } else {
                self.low.set_low_shelf(160.0, l as f64);
            }
        }
        if (m - self.mid_db).abs() > 0.05 {
            self.mid_db = m;
            if m.abs() < 0.05 {
                self.mid = Biquad::identity();
            } else {
                self.mid.set_peaking(1000.0, 1.0, m as f64);
            }
        }
        if (h - self.high_db).abs() > 0.05 {
            self.high_db = h;
            if h.abs() < 0.05 {
                self.high = Biquad::identity();
            } else {
                self.high.set_high_shelf(4500.0, h as f64);
            }
        }
    }

    pub fn reset(&mut self) {
        self.low.reset();
        self.mid.reset();
        self.high.reset();
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        if self.low_db.abs() >= 0.05 {
            self.low.process_in_place(buf);
        }
        if self.mid_db.abs() >= 0.05 {
            self.mid.process_in_place(buf);
        }
        if self.high_db.abs() >= 0.05 {
            self.high.process_in_place(buf);
        }
    }
}

/// Split-band dynamic De-Esser targeting harsh sibilants (4.8–10 kHz).
/// Uses a 5.2 kHz sidechain detector driving a smooth dynamic RBJ high-shelf cut,
/// leaving fundamental vocal frequencies untouched and returning gain reduction in dB.
pub struct DeEsser {
    hp_sidechain: Biquad,
    shelf: Biquad,
    env_sib: f32,
    env_full: f32,
    cut_db: f32,
    last_shelf_db: f32,
}

impl DeEsser {
    pub fn new() -> Self {
        let mut hp = Biquad::identity();
        hp.set_high_pass(5200.0, 0.707);
        Self {
            hp_sidechain: hp,
            shelf: Biquad::identity(),
            env_sib: 0.0,
            env_full: 0.0,
            cut_db: 0.0,
            last_shelf_db: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.hp_sidechain.reset();
        self.shelf = Biquad::identity();
        self.env_sib = 0.0;
        self.env_full = 0.0;
        self.cut_db = 0.0;
        self.last_shelf_db = 0.0;
    }

    /// Processes `buf` in place with `amount` in `0.0..=1.0`.
    /// Returns high-band gain reduction in dB (`>= 0.0`).
    pub fn process_in_place(&mut self, buf: &mut [f32], amount: f32) -> f32 {
        let amt = amount.clamp(0.0, 1.0);
        if amt < 0.01 {
            self.cut_db = 0.0;
            if self.last_shelf_db.abs() > 0.05 {
                self.shelf = Biquad::identity();
                self.last_shelf_db = 0.0;
            }
            return 0.0;
        }
        // Threshold lowers as amount increases (-18 dB at 0.0 -> -36 dB at 1.0)
        let thresh = 10.0f32.powf((-18.0 - 18.0 * amt) / 20.0);
        let max_cut_db = 12.0 * amt;
        const ATT: f32 = 0.025; // ~0.8 ms attack at 48 kHz
        const REL: f32 = 0.0008; // ~26 ms release at 48 kHz

        let mut peak_cut = 0.0f32;
        for (idx, s) in buf.iter_mut().enumerate() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let hi = self.hp_sidechain.tick(x);
            let a_hi = hi.abs();
            let a_full = x.abs();

            if a_hi > self.env_sib {
                self.env_sib += ATT * (a_hi - self.env_sib);
            } else {
                self.env_sib += REL * (a_hi - self.env_sib);
            }
            if a_full > self.env_full {
                self.env_full += ATT * (a_full - self.env_full);
            } else {
                self.env_full += REL * (a_full - self.env_full);
            }

            let is_sibilant = self.env_sib > thresh && self.env_sib > self.env_full * 0.25;
            let target_cut_db = if is_sibilant {
                let over_db = 20.0 * (self.env_sib / thresh.max(1e-6)).log10();
                (over_db * (0.65 + 0.55 * amt)).clamp(0.0, max_cut_db)
            } else {
                0.0
            };

            let alpha = if target_cut_db > self.cut_db {
                0.035
            } else {
                0.0015
            };
            self.cut_db += alpha * (target_cut_db - self.cut_db);
            if self.cut_db > peak_cut {
                peak_cut = self.cut_db;
            }

            // Update dynamic high-shelf every 32 samples (~0.67 ms) for click-free tracking
            if (idx & 31) == 0 {
                if self.cut_db < 0.08 {
                    if self.last_shelf_db >= 0.08 {
                        self.shelf = Biquad::identity();
                        self.last_shelf_db = 0.0;
                    }
                } else if (self.cut_db - self.last_shelf_db).abs() > 0.12 {
                    self.last_shelf_db = self.cut_db;
                    self.shelf.set_high_shelf(4600.0, -(self.cut_db as f64));
                }
            }

            *s = if self.last_shelf_db >= 0.08 {
                self.shelf.tick(x)
            } else {
                x
            };
        }
        peak_cut
    }
}

/// Gentle soft-knee voice compressor / auto-leveler (AGC) operating on 10 ms blocks.
pub struct VoiceCompressor {
    threshold_db: f32,
    knee_db: f32,
    ratio: f32,
    makeup_db: f32,
    env_db: f32,
    gain_lin: f32,
}

impl VoiceCompressor {
    pub fn new() -> Self {
        Self {
            threshold_db: -18.0,
            knee_db: 6.0,
            ratio: 2.8,
            makeup_db: 4.5,
            env_db: -48.0,
            gain_lin: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.env_db = -48.0;
        self.gain_lin = 1.0;
    }

    /// Processes `buf` in place and returns downward gain reduction in dB (`>= 0.0`).
    pub fn process_in_place(&mut self, buf: &mut [f32], speech_active: bool) -> f32 {
        let lvl = rms_db(buf);
        let peak = buf
            .iter()
            .fold(0.0f32, |m, &v| if v.is_finite() { m.max(v.abs()) } else { m });

        if speech_active {
            let alpha = if lvl > self.env_db { 0.35 } else { 0.07 };
            self.env_db = (1.0 - alpha) * self.env_db + alpha * lvl;
        } else {
            // Gently drift envelope toward neutral speech floor so next phrase doesn't pump
            self.env_db = 0.96 * self.env_db + 0.04 * -30.0;
        }

        // Musical soft-knee downward compression above threshold
        let over = self.env_db - self.threshold_db;
        let half_knee = self.knee_db * 0.5;
        let slope = 1.0 - 1.0 / self.ratio;
        let reduction_db = if over <= -half_knee {
            0.0
        } else if over >= half_knee {
            over * slope
        } else {
            let x = over + half_knee;
            slope * (x * x) / (2.0 * self.knee_db)
        };

        // Smooth upward makeup boost for quiet speech (no abrupt cliff at -42 dB)
        let boost_db = if speech_active && self.env_db < self.threshold_db {
            let t = ((self.env_db + 48.0) / 10.0).clamp(0.0, 1.0);
            let smooth = t * t * (3.0 - 2.0 * t);
            let raw_boost = ((self.threshold_db - self.env_db) * 0.30).min(self.makeup_db);
            raw_boost * smooth
        } else {
            0.0
        };

        let target_db = boost_db - reduction_db;
        let mut target_lin = if speech_active {
            10.0f32.powf(target_db / 20.0).clamp(0.28, 2.0)
        } else {
            // Relax smoothly toward unity gain during silence to avoid pumping
            1.0
        };

        // Prevent upward makeup gain from driving loud peaks into the limiter
        if peak > 1e-4 && target_lin * peak > 0.85 {
            target_lin = (0.85 / peak).max(0.28);
        }

        let g0 = self.gain_lin;
        let smooth_alpha = if target_lin < g0 { 0.35 } else { 0.14 };
        let g1 = g0 + smooth_alpha * (target_lin - g0);
        self.gain_lin = g1;

        let n = buf.len().max(1) as f32;
        for (i, s) in buf.iter_mut().enumerate() {
            let t = i as f32 / n;
            *s *= g0 + (g1 - g0) * t;
        }
        reduction_db.max(0.0)
    }
}

/// Fast pure-Rust FFT Wiener / decision-directed spectral denoiser (Soft or Strong)
/// with 3-bin frequency smoothing to eliminate underwater "musical noise" artifacts.
pub struct SpectralDenoiser {
    strength: f32,
    floor: f32,
    win: Vec<f32>,
    prev: [f32; FRAME],
    tail: [f32; FRAME],
    ps: Vec<f32>,
    prev_power: Vec<f32>,
    noise: Vec<f32>,
    raw_gain: Vec<f32>,
    gain: Vec<f32>,
    initialized: bool,
    fft_fwd: Arc<dyn Fft<f32>>,
    fft_inv: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
}

impl SpectralDenoiser {
    pub fn new(strength: f32, floor: f32) -> Self {
        let n2 = FRAME * 2;
        let win: Vec<f32> = (0..n2)
            .map(|i| (PI * (i as f32 + 0.5) / n2 as f32).sin())
            .collect();
        let mut planner = FftPlanner::<f32>::new();
        let fft_fwd = planner.plan_fft_forward(n2);
        let fft_inv = planner.plan_fft_inverse(n2);
        Self {
            strength,
            floor,
            win,
            prev: [0.0; FRAME],
            tail: [0.0; FRAME],
            ps: vec![1e-6; n2],
            prev_power: vec![1e-6; n2],
            noise: vec![1e-6; n2],
            raw_gain: vec![1.0; n2],
            gain: vec![1.0; n2],
            initialized: false,
            fft_fwd,
            fft_inv,
            buf: vec![Complex::new(0.0, 0.0); n2],
        }
    }

    pub fn process(&mut self, input: &[f32; FRAME], output: &mut [f32; FRAME]) {
        let n2 = FRAME * 2;
        for i in 0..FRAME {
            self.buf[i] = Complex::new(self.prev[i] * self.win[i], 0.0);
            self.buf[FRAME + i] = Complex::new(input[i] * self.win[FRAME + i], 0.0);
        }
        self.prev.copy_from_slice(input);

        self.fft_fwd.process(&mut self.buf);

        for i in 0..n2 {
            let p = self.buf[i].norm_sqr() + 1e-12;
            if !self.initialized {
                self.ps[i] = p;
                self.prev_power[i] = p;
                self.noise[i] = p;
                self.raw_gain[i] = 1.0;
                self.gain[i] = 1.0;
            } else {
                self.ps[i] = 0.78 * self.ps[i] + 0.22 * p;
                self.noise[i] = self.ps[i].min(self.noise[i] * 1.002).max(1e-12);
                let snr_post = p / self.noise[i];
                let snr_prev = (self.gain[i] * self.gain[i] * self.prev_power[i]) / self.noise[i];
                let snr_prio = 0.78 * snr_prev + 0.22 * (snr_post - 1.0).max(0.0);
                self.raw_gain[i] =
                    (snr_prio / (snr_prio + self.strength * 0.65)).clamp(self.floor, 1.0);
                self.prev_power[i] = p;
            }
        }

        // 3-bin frequency smoothing suppresses isolated chirping ("musical noise") bins
        if self.initialized {
            for i in 0..n2 {
                let g_prev = self.raw_gain[(i + n2 - 1) % n2];
                let g_cur = self.raw_gain[i];
                let g_next = self.raw_gain[(i + 1) % n2];
                let g_smooth = 0.20 * g_prev + 0.60 * g_cur + 0.20 * g_next;
                // Asymmetric temporal smoothing: fast speech attack, smooth noise decay
                let alpha = if g_smooth > self.gain[i] { 0.65 } else { 0.28 };
                self.gain[i] += alpha * (g_smooth - self.gain[i]);
                self.buf[i] *= self.gain[i];
            }
        }
        self.initialized = true;

        self.fft_inv.process(&mut self.buf);

        let inv_scale = 1.0 / n2 as f32;
        for i in 0..FRAME {
            let y0 = self.buf[i].re * inv_scale * self.win[i];
            let y1 = self.buf[FRAME + i].re * inv_scale * self.win[FRAME + i];
            output[i] = y0 + self.tail[i];
            self.tail[i] = y1;
        }
    }
}

/// Multi-frame late-reverberation suppressor (room echo reduction).
/// Tracks delayed spectral energy (>30 ms after speech transients) and attenuates
/// boxy late room tails while preserving direct voice attacks.
pub struct SpectralDereverb {
    win: Vec<f32>,
    previous_raw: Option<[f32; FRAME]>,
    prev: [f32; FRAME],
    tail: [f32; FRAME],
    hist_power: Vec<Vec<f32>>,
    hist_pos: usize,
    reverb_psd: Vec<f32>,
    raw_gain: Vec<f32>,
    gain: Vec<f32>,
    fft_fwd: Arc<dyn Fft<f32>>,
    fft_inv: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
}

impl SpectralDereverb {
    pub fn new() -> Self {
        let n2 = FRAME * 2;
        let win: Vec<f32> = (0..n2)
            .map(|i| (PI * (i as f32 + 0.5) / n2 as f32).sin())
            .collect();
        let mut planner = FftPlanner::<f32>::new();
        let fft_fwd = planner.plan_fft_forward(n2);
        let fft_inv = planner.plan_fft_inverse(n2);
        Self {
            win,
            previous_raw: None,
            prev: [0.0; FRAME],
            tail: [0.0; FRAME],
            hist_power: vec![vec![0.0; n2]; 3], // 30 ms early-reflection preservation window
            hist_pos: 0,
            reverb_psd: vec![0.0; n2],
            raw_gain: vec![1.0; n2],
            gain: vec![1.0; n2],
            fft_fwd,
            fft_inv,
            buf: vec![Complex::new(0.0, 0.0); n2],
        }
    }

    /// The overlap-add output belongs to the preceding frame. Keep the
    /// "before" recording on the same timeline, including after a bypass.
    pub fn process_pair(
        &mut self,
        raw: &mut [f32; FRAME],
        processed: &mut [f32; FRAME],
        amount: f32,
    ) {
        if amount > 0.01 {
            *raw = self.previous_raw.replace(*raw).unwrap_or([0.0; FRAME]);
            self.process_in_place(processed, amount);
        } else if self.previous_raw.take().is_some() {
            self.prev.fill(0.0);
            self.tail.fill(0.0);
            for frame in &mut self.hist_power {
                frame.fill(0.0);
            }
            self.reverb_psd.fill(0.0);
            self.gain.fill(1.0);
        }
    }

    pub fn process_in_place(&mut self, buf: &mut [f32; FRAME], amount: f32) {
        let amt = amount.clamp(0.0, 1.0);
        if amt < 0.01 {
            return;
        }
        let n2 = FRAME * 2;
        for i in 0..FRAME {
            self.buf[i] = Complex::new(self.prev[i] * self.win[i], 0.0);
            self.buf[FRAME + i] = Complex::new(buf[i] * self.win[FRAME + i], 0.0);
        }
        self.prev.copy_from_slice(buf);

        self.fft_fwd.process(&mut self.buf);

        let floor = 1.0 - 0.80 * amt; // At 100%, allows up to ~-14 dB late-tail suppression
        let over_sub = 0.55 * amt;
        const DECAY: f32 = 0.87; // ~80–150 ms room decay tracking

        let delayed_idx = self.hist_pos;
        for i in 0..n2 {
            let p = self.buf[i].norm_sqr() + 1e-12;
            let delayed_p = self.hist_power[delayed_idx][i];
            self.hist_power[delayed_idx][i] = p;
            self.reverb_psd[i] = DECAY * self.reverb_psd[i] + (1.0 - DECAY) * delayed_p;
            let clean_p = (p - over_sub * self.reverb_psd[i]).max(0.0);
            self.raw_gain[i] = (clean_p / p).sqrt().clamp(floor, 1.0);
        }
        self.hist_pos = (self.hist_pos + 1) % self.hist_power.len();

        // 3-bin smoothing + fast speech attack / smooth tail decay
        for i in 0..n2 {
            let g_prev = self.raw_gain[(i + n2 - 1) % n2];
            let g_cur = self.raw_gain[i];
            let g_next = self.raw_gain[(i + 1) % n2];
            let g_sm = 0.20 * g_prev + 0.60 * g_cur + 0.20 * g_next;
            let alpha = if g_sm > self.gain[i] { 0.75 } else { 0.32 };
            self.gain[i] += alpha * (g_sm - self.gain[i]);
            self.buf[i] *= self.gain[i];
        }

        self.fft_inv.process(&mut self.buf);
        let inv_scale = 1.0 / n2 as f32;
        for i in 0..FRAME {
            let y0 = self.buf[i].re * inv_scale * self.win[i];
            let y1 = self.buf[FRAME + i].re * inv_scale * self.win[FRAME + i];
            buf[i] = y0 + self.tail[i];
            self.tail[i] = y1;
        }
    }
}

/// Partitioned Block Frequency-Domain Adaptive Filter (PBFDAF) Acoustic Echo Canceller (AEC).
/// Zero extra framing latency (overlap-save), 16 partitions = 160 ms acoustic echo tail,
/// double-talk protection, causal gradient constraint, and gentle residual echo suppression.
pub struct EchoCanceller {
    partitions: usize,
    n2: usize,
    fft_fwd: Arc<dyn Fft<f32>>,
    fft_inv: Arc<dyn Fft<f32>>,
    far_prev: [f32; FRAME],
    x_hist: Vec<Vec<Complex<f32>>>,
    head: usize,
    weights: Vec<Vec<Complex<f32>>>,
    far_power: Vec<f32>,
    tmp: Vec<Complex<f32>>,
    y_spec: Vec<Complex<f32>>,
    e_spec: Vec<Complex<f32>>,
    res_gain: f32,
    smooth_erle_db: f32,
}

impl EchoCanceller {
    pub fn new() -> Self {
        let partitions = 16usize; // 16 * 10 ms = 160 ms acoustic echo tail
        let n2 = FRAME * 2;
        let mut planner = FftPlanner::<f32>::new();
        let fft_fwd = planner.plan_fft_forward(n2);
        let fft_inv = planner.plan_fft_inverse(n2);
        Self {
            partitions,
            n2,
            fft_fwd,
            fft_inv,
            far_prev: [0.0; FRAME],
            x_hist: vec![vec![Complex::new(0.0, 0.0); n2]; partitions],
            head: 0,
            weights: vec![vec![Complex::new(0.0, 0.0); n2]; partitions],
            far_power: vec![1e-4; n2],
            tmp: vec![Complex::new(0.0, 0.0); n2],
            y_spec: vec![Complex::new(0.0, 0.0); n2],
            e_spec: vec![Complex::new(0.0, 0.0); n2],
            res_gain: 1.0,
            smooth_erle_db: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.far_prev.fill(0.0);
        for x in &mut self.x_hist {
            x.fill(Complex::new(0.0, 0.0));
        }
        for w in &mut self.weights {
            w.fill(Complex::new(0.0, 0.0));
        }
        self.far_power.fill(1e-4);
        self.res_gain = 1.0;
        self.smooth_erle_db = 0.0;
    }

    /// Cancels `far_end` (system playback reference) echo from `mic` into `out`.
    /// `strength` in `0.0..=1.0` controls adaptation aggressiveness and residual suppression.
    /// Returns smoothed ERLE (Echo Return Loss Enhancement) in dB.
    pub fn process(
        &mut self,
        mic: &[f32; FRAME],
        far_end: &[f32; FRAME],
        out: &mut [f32; FRAME],
        strength: f32,
    ) -> f32 {
        let strn = strength.clamp(0.0, 1.0);
        let n2 = self.n2;
        let inv_n2 = 1.0 / n2 as f32;

        // 1. Overlap-save FFT of far-end reference [far_prev | far_end]
        for i in 0..FRAME {
            let fp = if self.far_prev[i].is_finite() {
                self.far_prev[i]
            } else {
                0.0
            };
            let fc = if far_end[i].is_finite() {
                far_end[i]
            } else {
                0.0
            };
            self.tmp[i] = Complex::new(fp, 0.0);
            self.tmp[FRAME + i] = Complex::new(fc, 0.0);
        }
        self.far_prev.copy_from_slice(far_end);
        self.fft_fwd.process(&mut self.tmp);

        self.head = if self.head == 0 {
            self.partitions - 1
        } else {
            self.head - 1
        };
        self.x_hist[self.head].copy_from_slice(&self.tmp);

        // 2. Partitioned frequency-domain convolution: Y = sum_p W[p] * X[p]
        self.y_spec.fill(Complex::new(0.0, 0.0));
        let mut total_far_spec_energy = 0.0f32;
        for p in 0..self.partitions {
            let x_idx = (self.head + p) % self.partitions;
            let x_p = &self.x_hist[x_idx];
            let w_p = &self.weights[p];
            for k in 0..n2 {
                self.y_spec[k] += w_p[k] * x_p[k];
            }
        }
        for k in 0..n2 {
            let mut bin_p = 0.0f32;
            for p in 0..self.partitions {
                bin_p += self.x_hist[p][k].norm_sqr();
            }
            self.far_power[k] = 0.72 * self.far_power[k] + 0.28 * bin_p;
            total_far_spec_energy += bin_p;
        }
        let far_rms = (total_far_spec_energy / (n2 as f32 * n2 as f32 * self.partitions as f32)).sqrt();

        // 3. Inverse FFT -> take valid second half [FRAME..2*FRAME] as echo estimate
        self.tmp.copy_from_slice(&self.y_spec);
        self.fft_inv.process(&mut self.tmp);

        let mut mic_sq = 0.0f32;
        let mut err_sq = 0.0f32;
        let mut echo_sq = 0.0f32;
        let mut err = [0.0f32; FRAME];
        for i in 0..FRAME {
            let m = if mic[i].is_finite() { mic[i] } else { 0.0 };
            let y = self.tmp[FRAME + i].re * inv_n2;
            let e = m - y;
            err[i] = e;
            mic_sq += m * m;
            err_sq += e * e;
            echo_sq += y * y;
        }

        // Divergence safety guard
        if err_sq > mic_sq * 1.8 && mic_sq > 1e-6 {
            for w_p in &mut self.weights {
                for c in w_p.iter_mut() {
                    *c *= 0.5;
                }
            }
            out.copy_from_slice(mic);
            self.smooth_erle_db *= 0.85;
            return self.smooth_erle_db;
        }

        // 4. NLMS Adaptation with Double-Talk Protection when far-end is active
        if far_rms > 1e-4 {
            for i in 0..FRAME {
                self.e_spec[i] = Complex::new(0.0, 0.0);
                self.e_spec[FRAME + i] = Complex::new(err[i], 0.0);
            }
            self.fft_fwd.process(&mut self.e_spec);

            // Double-talk detector: slow down adaptation when near-end voice dominates far-end
            let mic_rms = (mic_sq / FRAME as f32).sqrt();
            let double_talk = mic_rms > far_rms * 2.2 && err_sq > echo_sq * 1.5;
            let mu = if double_talk {
                0.04 * (0.4 + 0.6 * strn)
            } else {
                0.55 * (0.5 + 0.5 * strn)
            };
            let reg = 1e-3 * (n2 as f32);

            for p in 0..self.partitions {
                let x_idx = (self.head + p) % self.partitions;
                let x_p = &self.x_hist[x_idx];
                let w_p = &mut self.weights[p];
                for k in 0..n2 {
                    let step = mu / (self.far_power[k] + reg);
                    let grad = x_p[k].conj() * self.e_spec[k];
                    let updated = w_p[k] * 0.9997 + grad * step;
                    w_p[k] = if updated.re.is_finite() && updated.im.is_finite() {
                        updated
                    } else {
                        Complex::new(0.0, 0.0)
                    };
                }
                // Causal gradient constraint: zero-pad upper half of impulse response
                self.tmp.copy_from_slice(w_p);
                self.fft_inv.process(&mut self.tmp);
                for i in 0..FRAME {
                    self.tmp[i] = Complex::new(self.tmp[i].re * inv_n2, 0.0);
                }
                for i in FRAME..n2 {
                    self.tmp[i] = Complex::new(0.0, 0.0);
                }
                self.fft_fwd.process(&mut self.tmp);
                w_p.copy_from_slice(&self.tmp);
            }
        }

        // 5. Gentle Residual Echo Suppressor (only during far-end single-talk)
        let target_res = if far_rms > 1e-4 && strn > 0.05 && echo_sq > 1e-7 {
            let ratio = err_sq / (echo_sq + err_sq + 1e-9);
            // If residual is small relative to estimated echo, suppress gently
            let suppress = (1.0 - strn * 0.75 * (1.0 - ratio)).clamp(0.15, 1.0);
            suppress
        } else {
            1.0
        };
        let g0 = self.res_gain;
        let alpha = if target_res < g0 { 0.35 } else { 0.25 };
        let g1 = g0 + alpha * (target_res - g0);
        self.res_gain = g1;

        let inv_f = 1.0 / FRAME as f32;
        let mut out_sq = 0.0f32;
        for i in 0..FRAME {
            let g = g0 + (g1 - g0) * (i as f32 * inv_f);
            let y = err[i] * g;
            out[i] = y;
            out_sq += y * y;
        }

        // 6. Compute smoothed ERLE in dB when far-end is active
        if far_rms > 2e-4 && mic_sq > 1e-7 {
            let inst_erle = (10.0 * ((mic_sq + 1e-9) / (out_sq + 1e-9)).log10()).clamp(0.0, 35.0);
            self.smooth_erle_db = self.smooth_erle_db * 0.80 + inst_erle * 0.20;
        } else {
            self.smooth_erle_db *= 0.90;
        }
        self.smooth_erle_db
    }
}

/// Real-time acoustic / loopback howling detector for Feedback Loop Guard.
/// Triggers when sustained high-level clipping or narrowband self-oscillation persists.
pub struct FeedbackDetector {
    sustained_hot_frames: u32,
}

impl FeedbackDetector {
    pub fn new() -> Self {
        Self {
            sustained_hot_frames: 0,
        }
    }

    pub fn reset(&mut self) {
        self.sustained_hot_frames = 0;
    }

    /// Analyzes one 10 ms frame. Returns `true` when sustained feedback oscillation is detected.
    pub fn analyze(&mut self, frame: &[f32; FRAME]) -> bool {
        let db = rms_db(frame);
        let mut clips = 0u32;
        let mut zc = 0u32;
        let mut prev = frame[0];
        for &s in frame.iter() {
            if s.abs() > 0.92 {
                clips += 1;
            }
            if (s >= 0.0) != (prev >= 0.0) {
                zc += 1;
            }
            prev = s;
        }
        // Sustained loud near-clipping OR steady high-frequency howling (> -8 dBFS continuously)
        let hot = (db > -6.5 && clips > 40) || (db > -8.5 && zc > 30 && zc < 260 && clips > 15);
        if hot {
            self.sustained_hot_frames = self.sustained_hot_frames.saturating_add(1);
        } else {
            self.sustained_hot_frames = self.sustained_hot_frames.saturating_sub(3);
        }
        // 45 frames = 450 ms of uninterrupted howling/rail feedback
        self.sustained_hot_frames >= 45
    }
}

pub enum Denoiser {
    #[cfg(feature = "deepfilter")]
    DeepFilterNet3 {
        model: Box<DfTract>,
        noisy: Array2<f32>,
        enhanced: Array2<f32>,
    },
    RnNoise {
        state: Box<DenoiseState<'static>>,
        tmp_in: [f32; FRAME],
        tmp_out: [f32; FRAME],
    },
    Spectral(SpectralDenoiser),
}

impl Denoiser {
    pub fn create(kind: DenoiserKind) -> Result<Self, String> {
        match kind {
            #[cfg(feature = "deepfilter")]
            DenoiserKind::DeepFilterNet3 => {
                let model = Box::new(DfTract::default());
                let ch = model.ch.max(1);
                let hop = model.hop_size;
                if hop != FRAME {
                    return Err(format!("Unexpected DeepFilterNet hop_size: {hop}"));
                }
                let noisy = Array2::<f32>::zeros((ch, hop));
                let enhanced = Array2::<f32>::zeros((ch, hop));
                Ok(Self::DeepFilterNet3 {
                    model,
                    noisy,
                    enhanced,
                })
            }
            #[cfg(not(feature = "deepfilter"))]
            DenoiserKind::DeepFilterNet3 => {
                Err("DeepFilterNet3 support was disabled at compile time".to_string())
            }
            DenoiserKind::RnNoise => Ok(Self::RnNoise {
                state: DenoiseState::new(),
                tmp_in: [0.0; FRAME],
                tmp_out: [0.0; FRAME],
            }),
            DenoiserKind::SpectralSoft => Ok(Self::Spectral(SpectralDenoiser::new(1.6, 0.22))),
            DenoiserKind::SpectralStrong => Ok(Self::Spectral(SpectralDenoiser::new(2.7, 0.07))),
        }
    }

    /// Exact algorithmic sample delay of the denoiser (STFT overlap + model lookahead).
    /// Used to align the Dry signal in Dry/Wet mixing so zero slapback echo occurs.
    pub fn delay_samples(&self) -> usize {
        match self {
            #[cfg(feature = "deepfilter")]
            Denoiser::DeepFilterNet3 { model, .. } => model.delay(),
            Denoiser::RnNoise { .. } => FRAME,
            Denoiser::Spectral(_) => FRAME,
        }
    }

    /// Optional DeepFilterNet3 post-filter beta tuning (helps tighten room tails).
    pub fn set_post_filter_beta(&mut self, beta: f32) {
        #[cfg(feature = "deepfilter")]
        if let Denoiser::DeepFilterNet3 { model, .. } = self {
            let target = beta.clamp(0.0, 0.05);
            if (model.post_filter_beta - target).abs() > 0.002 {
                model.set_pf_beta(target);
            }
        }
        #[cfg(not(feature = "deepfilter"))]
        let _ = beta;
    }

    /// Processes one 480-sample frame at 48 kHz.
    /// Returns optional VAD speech probability in `0.0..=1.0`.
    pub fn process(&mut self, input: &[f32; FRAME], output: &mut [f32; FRAME]) -> Option<f32> {
        match self {
            #[cfg(feature = "deepfilter")]
            Denoiser::DeepFilterNet3 {
                model,
                noisy,
                enhanced,
            } => {
                if let Some(slice) = noisy.as_slice_mut() {
                    let len = FRAME.min(slice.len());
                    slice[..len].copy_from_slice(&input[..len]);
                }
                match model.process(noisy.view(), enhanced.view_mut()) {
                    Ok(lsnr) => {
                        if let Some(out_slice) = enhanced.as_slice() {
                            let len = FRAME.min(out_slice.len());
                            output[..len].copy_from_slice(&out_slice[..len]);
                        } else {
                            output.copy_from_slice(input);
                        }
                        // Map local SNR (-15..+15 dB) to a smooth 0..1 voice probability
                        let prob = ((lsnr + 8.0) / 14.0).clamp(0.0, 1.0);
                        Some(prob)
                    }
                    Err(_) => {
                        output.copy_from_slice(input);
                        None
                    }
                }
            }
            Denoiser::RnNoise {
                state,
                tmp_in,
                tmp_out,
            } => {
                // nnnoiseless expects i16-range float samples (-32768..32767)
                for i in 0..FRAME {
                    tmp_in[i] = input[i].clamp(-1.0, 1.0) * 32767.0;
                }
                let vad = state.process_frame(tmp_out, tmp_in);
                for i in 0..FRAME {
                    output[i] = (tmp_out[i] / 32768.0).clamp(-1.5, 1.5);
                }
                Some(vad)
            }
            Denoiser::Spectral(spec) => {
                spec.process(input, output);
                None
            }
        }
    }
}

/// Real-Time Voice Changer (v1.4.0): ultra-low-latency, zero-allocation granular pitch shifter,
/// 3-band formant filter bank, and preset character FX (Deep, High, Robot, Radio, Cave, Anonymous, Custom).
pub struct VoiceChanger {
    active: bool,
    last_preset: VoiceChangerPreset,
    smooth_mix: f32,
    smooth_pitch: f32,
    smooth_formant: f32,
    last_formant_coeff: f32,

    // Dual-grain Hann-windowed circular pitch shifter (~26.7 ms window)
    pitch_buf: Vec<f32>,
    pitch_write: usize,
    pitch_phasor: f32,

    // 3-band formant-shaping biquad bank
    formant_lo: Biquad,
    formant_mid: Biquad,
    formant_hi: Biquad,

    // Preset character FX filters & delay lines
    deep_shelf: Biquad,
    high_lo_cut: Biquad,
    high_hi_shelf: Biquad,

    robot_phase: f32,
    robot_comb: Vec<f32>,
    robot_pos: usize,
    robot_lp: f32,

    radio_hpf: Biquad,
    radio_lpf: Biquad,
    radio_env: f32,
    radio_rng: u32,

    cave_combs: [Vec<f32>; 3],
    cave_pos: [usize; 3],
    cave_lp: [f32; 3],
    cave_ap: Vec<f32>,
    cave_ap_pos: usize,

    anon_chorus: Vec<f32>,
    anon_write: usize,
    anon_lfo: f32,
    anon_scoop: Biquad,
}

const VC_PITCH_BUF_LEN: usize = 4096;
const VC_PITCH_BUF_MASK: usize = VC_PITCH_BUF_LEN - 1;
const VC_PITCH_WIN: usize = 1280; // ~26.7 ms at 48 kHz
const VC_ROBOT_COMB_LEN: usize = 240; // 5.0 ms at 48 kHz
const VC_CAVE_COMB_LENS: [usize; 3] = [1392, 1968, 2736]; // ~29 ms, ~41 ms, ~57 ms
const VC_CAVE_AP_LEN: usize = 360; // 7.5 ms allpass diffuser
const VC_CHORUS_BUF_LEN: usize = 2048;
const VC_CHORUS_BUF_MASK: usize = VC_CHORUS_BUF_LEN - 1;

impl VoiceChanger {
    pub fn new() -> Self {
        let mut deep_shelf = Biquad::identity();
        deep_shelf.set_low_shelf(130.0, 3.5);

        let mut high_lo_cut = Biquad::identity();
        high_lo_cut.set_low_shelf(200.0, -2.5);
        let mut high_hi_shelf = Biquad::identity();
        high_hi_shelf.set_high_shelf(3600.0, 3.0);

        let mut radio_hpf = Biquad::identity();
        radio_hpf.set_high_pass(340.0, std::f64::consts::FRAC_1_SQRT_2);
        let mut radio_lpf = Biquad::identity();
        radio_lpf.set_low_pass(3200.0, std::f64::consts::FRAC_1_SQRT_2);

        let mut anon_scoop = Biquad::identity();
        anon_scoop.set_peaking(1100.0, 1.1, -4.5);

        Self {
            active: false,
            last_preset: VoiceChangerPreset::Deep,
            smooth_mix: 0.0,
            smooth_pitch: 0.0,
            smooth_formant: 0.0,
            last_formant_coeff: 0.0,
            pitch_buf: vec![0.0; VC_PITCH_BUF_LEN],
            pitch_write: 0,
            pitch_phasor: 0.0,
            formant_lo: Biquad::identity(),
            formant_mid: Biquad::identity(),
            formant_hi: Biquad::identity(),
            deep_shelf,
            high_lo_cut,
            high_hi_shelf,
            robot_phase: 0.0,
            robot_comb: vec![0.0; VC_ROBOT_COMB_LEN],
            robot_pos: 0,
            robot_lp: 0.0,
            radio_hpf,
            radio_lpf,
            radio_env: 0.0,
            radio_rng: 0x1234_5678,
            cave_combs: [
                vec![0.0; VC_CAVE_COMB_LENS[0]],
                vec![0.0; VC_CAVE_COMB_LENS[1]],
                vec![0.0; VC_CAVE_COMB_LENS[2]],
            ],
            cave_pos: [0; 3],
            cave_lp: [0.0; 3],
            cave_ap: vec![0.0; VC_CAVE_AP_LEN],
            cave_ap_pos: 0,
            anon_chorus: vec![0.0; VC_CHORUS_BUF_LEN],
            anon_write: 0,
            anon_lfo: 0.0,
            anon_scoop,
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.smooth_mix = 0.0;
        self.smooth_pitch = 0.0;
        self.smooth_formant = 0.0;
        self.last_formant_coeff = 0.0;
        self.pitch_buf.fill(0.0);
        self.pitch_write = 0;
        self.pitch_phasor = 0.0;
        self.formant_lo = Biquad::identity();
        self.formant_mid = Biquad::identity();
        self.formant_hi = Biquad::identity();
        self.deep_shelf.reset_state();
        self.high_lo_cut.reset_state();
        self.high_hi_shelf.reset_state();
        self.robot_phase = 0.0;
        self.robot_comb.fill(0.0);
        self.robot_pos = 0;
        self.robot_lp = 0.0;
        self.radio_hpf.reset_state();
        self.radio_lpf.reset_state();
        self.radio_env = 0.0;
        for c in &mut self.cave_combs {
            c.fill(0.0);
        }
        self.cave_pos = [0; 3];
        self.cave_lp = [0.0; 3];
        self.cave_ap.fill(0.0);
        self.cave_ap_pos = 0;
        self.anon_chorus.fill(0.0);
        self.anon_write = 0;
        self.anon_lfo = 0.0;
        self.anon_scoop.reset_state();
    }

    #[inline]
    fn read_pitch_hermite(&self, delay: f32) -> f32 {
        let d_floor = delay.floor() as usize;
        let t = delay - d_floor as f32;
        let base = self.pitch_write + VC_PITCH_BUF_LEN - d_floor;
        let xm1 = self.pitch_buf[(base + 1) & VC_PITCH_BUF_MASK];
        let x0 = self.pitch_buf[base & VC_PITCH_BUF_MASK];
        let x1 = self.pitch_buf[(base - 1) & VC_PITCH_BUF_MASK];
        let x2 = self.pitch_buf[(base - 2) & VC_PITCH_BUF_MASK];
        let c0 = x0;
        let c1 = 0.5 * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    fn update_formant_filters(&mut self, formant: f32) {
        let fs = formant.clamp(-1.0, 1.0);
        if fs.abs() < 0.01 {
            if self.last_formant_coeff.abs() >= 0.01 {
                self.formant_lo = Biquad::identity();
                self.formant_mid = Biquad::identity();
                self.formant_hi = Biquad::identity();
                self.last_formant_coeff = 0.0;
            }
            return;
        }
        if (fs - self.last_formant_coeff).abs() < 0.008 {
            return;
        }
        self.last_formant_coeff = fs;
        let fs64 = fs as f64;
        // Band 1: lower vocal tract / chest resonance shelf
        let f1 = 280.0 * 2.0_f64.powf(0.35 * fs64);
        self.formant_lo.set_low_shelf(f1, -6.5 * fs64);
        // Band 2: shifted F2 mouth resonance peak
        let f2 = 1400.0 * 2.0_f64.powf(0.65 * fs64);
        self.formant_mid.set_peaking(f2, 1.4, 4.5 * fs64.abs());
        // Band 3: upper vocal tract / presence brightness tilt
        let f3 = 3200.0 * 2.0_f64.powf(0.35 * fs64);
        self.formant_hi.set_high_shelf(f3, 7.0 * fs64);
    }

    fn reset_preset_fx_state(&mut self) {
        self.deep_shelf.reset_state();
        self.high_lo_cut.reset_state();
        self.high_hi_shelf.reset_state();
        self.robot_comb.fill(0.0);
        self.robot_pos = 0;
        self.robot_lp = 0.0;
        self.radio_hpf.reset_state();
        self.radio_lpf.reset_state();
        self.radio_env = 0.0;
        for c in &mut self.cave_combs {
            c.fill(0.0);
        }
        self.cave_pos = [0; 3];
        self.cave_lp = [0.0; 3];
        self.cave_ap.fill(0.0);
        self.cave_ap_pos = 0;
        self.anon_chorus.fill(0.0);
        self.anon_write = 0;
        self.anon_scoop.reset_state();
    }

    pub fn process_in_place(
        &mut self,
        buf: &mut [f32; FRAME],
        preset: VoiceChangerPreset,
        pitch_semitones: f32,
        formant_shift: f32,
        mix: f32,
    ) {
        let target_mix = if mix.is_finite() {
            mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let target_pitch = if pitch_semitones.is_finite() {
            pitch_semitones.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        let target_formant = if formant_shift.is_finite() {
            formant_shift.clamp(-1.0, 1.0)
        } else {
            0.0
        };

        // Fast zero-CPU transparent bypass when inactive and mix is effectively 0
        if target_mix < 0.005 && self.smooth_mix < 0.005 {
            if self.active {
                self.reset();
            }
            return;
        }

        let entering = !self.active;
        if entering {
            self.active = true;
            self.last_preset = preset;
            self.smooth_pitch = target_pitch;
            self.smooth_formant = target_formant;
            self.update_formant_filters(target_formant);
        } else if preset != self.last_preset {
            self.last_preset = preset;
            self.reset_preset_fx_state();
        }

        let mix_start = self.smooth_mix;
        let mix_end = if target_mix < 0.005 { 0.0 } else { target_mix };
        self.smooth_mix = mix_end;

        let pitch_start = self.smooth_pitch;
        let pitch_end = pitch_start + 0.35 * (target_pitch - pitch_start);
        self.smooth_pitch = if (target_pitch - pitch_end).abs() < 0.01 {
            target_pitch
        } else {
            pitch_end
        };

        let formant_start = self.smooth_formant;
        let formant_end = formant_start + 0.35 * (target_formant - formant_start);
        self.smooth_formant = if (target_formant - formant_end).abs() < 0.005 {
            target_formant
        } else {
            formant_end
        };
        self.update_formant_filters(self.smooth_formant);

        let inv_frame = 1.0 / FRAME as f32;
        let win_f = VC_PITCH_WIN as f32;
        const CAVE_FB: [f32; 3] = [0.58, 0.55, 0.52];
        const RADIO_BIAS: f32 = 0.13909245; // 0.14_f32.tanh()

        for (i, sample) in buf.iter_mut().enumerate() {
            let t = i as f32 * inv_frame;
            let dry = if sample.is_finite() { *sample } else { 0.0 };

            // 1. Dual-grain Hann-windowed granular pitch shifter
            self.pitch_write = (self.pitch_write + 1) & VC_PITCH_BUF_MASK;
            self.pitch_buf[self.pitch_write] = dry;

            let pitch_cur = pitch_start + (self.smooth_pitch - pitch_start) * t;
            let abs_pitch = pitch_cur.abs();
            let mut wet = if abs_pitch < 0.02 {
                dry
            } else {
                let ratio = 2.0_f32.powf(pitch_cur / 12.0);
                let phase_inc = (1.0 - ratio) / win_f;
                self.pitch_phasor += phase_inc;
                if self.pitch_phasor >= 1.0 {
                    self.pitch_phasor -= 1.0;
                } else if self.pitch_phasor < 0.0 {
                    self.pitch_phasor += 1.0;
                }
                let p0 = self.pitch_phasor;
                let p1 = if p0 >= 0.5 { p0 - 0.5 } else { p0 + 0.5 };
                let d0 = 2.0 + p0 * win_f;
                let d1 = 2.0 + p1 * win_f;
                let g0 = self.read_pitch_hermite(d0);
                let g1 = self.read_pitch_hermite(d1);
                // Complementary Hann weights: w0 + w1 == 1.0 exactly
                let w0 = 0.5 - 0.5 * (2.0 * PI * p0).cos();
                let w1 = 1.0 - w0;
                let grain_out = g0 * w0 + g1 * w1;
                if abs_pitch < 0.25 {
                    let blend = (abs_pitch - 0.02) / 0.23;
                    dry + blend * (grain_out - dry)
                } else {
                    grain_out
                }
            };

            // 2. 3-band formant filter bank
            if self.last_formant_coeff.abs() >= 0.01 {
                wet = self.formant_lo.tick(wet);
                wet = self.formant_mid.tick(wet);
                wet = self.formant_hi.tick(wet);
            }

            // 3. Preset-specific character FX
            wet = match preset {
                VoiceChangerPreset::Deep => {
                    let warm = self.deep_shelf.tick(wet);
                    (warm * 1.35).tanh() / 1.35
                }
                VoiceChangerPreset::High => {
                    let thin = self.high_lo_cut.tick(wet);
                    self.high_hi_shelf.tick(thin)
                }
                VoiceChangerPreset::Robot => {
                    self.robot_phase += 140.0 / SR as f32;
                    if self.robot_phase >= 1.0 {
                        self.robot_phase -= 1.0;
                    }
                    let carrier = (2.0 * PI * self.robot_phase).sin();
                    let ring = wet * (0.28 + 0.72 * carrier);
                    let cd = self.robot_comb[self.robot_pos];
                    self.robot_lp = self.robot_lp * 0.25 + cd * 0.75;
                    let fb = ring + self.robot_lp * 0.58;
                    self.robot_comb[self.robot_pos] = if fb.is_finite() {
                        fb.clamp(-2.0, 2.0)
                    } else {
                        0.0
                    };
                    self.robot_pos += 1;
                    if self.robot_pos >= VC_ROBOT_COMB_LEN {
                        self.robot_pos = 0;
                    }
                    (0.55 * ring + 0.45 * cd) * 1.15
                }
                VoiceChangerPreset::Radio => {
                    let bp = self.radio_lpf.tick(self.radio_hpf.tick(wet));
                    let driven = ((bp * 2.4 + 0.14).tanh() - RADIO_BIAS) * 0.72;
                    let a = bp.abs();
                    if a > self.radio_env {
                        self.radio_env += 0.02 * (a - self.radio_env);
                    } else {
                        self.radio_env += 0.0005 * (a - self.radio_env);
                    }
                    self.radio_rng = self
                        .radio_rng
                        .wrapping_mul(1664525)
                        .wrapping_add(1013904223);
                    let white = ((self.radio_rng >> 8) as f32 / 16_777_216.0) * 2.0 - 1.0;
                    let hiss_gate = ((self.radio_env - 0.006) / 0.025).clamp(0.0, 1.0);
                    driven + white * (0.0075 * hiss_gate)
                }
                VoiceChangerPreset::Cave => {
                    let mut comb_sum = 0.0f32;
                    for c in 0..3 {
                        let pos = self.cave_pos[c];
                        let delayed = self.cave_combs[c][pos];
                        self.cave_lp[c] = self.cave_lp[c] * 0.42 + delayed * 0.58;
                        let fb = wet + self.cave_lp[c] * CAVE_FB[c];
                        self.cave_combs[c][pos] = if fb.is_finite() {
                            fb.clamp(-2.0, 2.0)
                        } else {
                            0.0
                        };
                        let next_pos = pos + 1;
                        self.cave_pos[c] = if next_pos >= VC_CAVE_COMB_LENS[c] {
                            0
                        } else {
                            next_pos
                        };
                        comb_sum += delayed;
                    }
                    comb_sum *= 0.36;
                    let ap_d = self.cave_ap[self.cave_ap_pos];
                    let ap_in = comb_sum + ap_d * 0.5;
                    let ap_out = ap_d - ap_in * 0.5;
                    self.cave_ap[self.cave_ap_pos] = if ap_in.is_finite() {
                        ap_in.clamp(-2.0, 2.0)
                    } else {
                        0.0
                    };
                    self.cave_ap_pos += 1;
                    if self.cave_ap_pos >= VC_CAVE_AP_LEN {
                        self.cave_ap_pos = 0;
                    }
                    0.58 * wet + 0.48 * ap_out
                }
                VoiceChangerPreset::Anonymous => {
                    let scooped = self.anon_scoop.tick(wet);
                    self.anon_write = (self.anon_write + 1) & VC_CHORUS_BUF_MASK;
                    self.anon_chorus[self.anon_write] = scooped;
                    self.anon_lfo += 1.15 / SR as f32;
                    if self.anon_lfo >= 1.0 {
                        self.anon_lfo -= 1.0;
                    }
                    let d = 720.0 + 105.0 * (2.0 * PI * self.anon_lfo).sin();
                    let df = d.floor() as usize;
                    let frac = d - df as f32;
                    let i0 = (self.anon_write + VC_CHORUS_BUF_LEN - df) & VC_CHORUS_BUF_MASK;
                    let i1 = (i0 + VC_CHORUS_BUF_LEN - 1) & VC_CHORUS_BUF_MASK;
                    let chorused =
                        self.anon_chorus[i0] + frac * (self.anon_chorus[i1] - self.anon_chorus[i0]);
                    0.68 * scooped + 0.36 * chorused
                }
                VoiceChangerPreset::Custom => wet,
            };

            let m = mix_start + (mix_end - mix_start) * t;
            let out = dry * (1.0 - m) + wet * m;
            *sample = if out.is_finite() {
                out.clamp(-1.5, 1.5)
            } else {
                0.0
            };
        }

        // Cleanly reset internal delay lines/filters once fade-out to bypass finishes
        if mix_end < 0.005 {
            self.reset();
        }
    }
}

/// Pleasant Discord-like mute/unmute tone played softly to headphones only.
pub struct ChimeSynth {
    samples: Vec<f32>,
    pos: usize,
}

impl ChimeSynth {
    pub fn new() -> Self {
        Self {
            samples: Vec::new(),
            pos: 0,
        }
    }

    pub fn trigger(&mut self, muted: bool) {
        let (f1, f2) = if muted { (587.3, 415.3) } else { (440.0, 659.3) };
        let seg = (SR as usize * 55) / 1000;
        let total = seg * 2;
        self.samples.clear();
        self.samples.reserve(total);
        for i in 0..total {
            let freq = if i < seg { f1 } else { f2 };
            let local = (i % seg) as f32 / seg as f32;
            let env = (local * PI).sin();
            let t = i as f32 / SR as f32;
            self.samples.push((2.0 * PI * freq * t).sin() * env * 0.14);
        }
        self.pos = 0;
    }

    pub fn mix_into(&mut self, buf: &mut [f32]) {
        if self.pos >= self.samples.len() {
            return;
        }
        let avail = (self.samples.len() - self.pos).min(buf.len());
        for i in 0..avail {
            buf[i] = (buf[i] + self.samples[self.pos + i]).clamp(-1.0, 1.0);
        }
        self.pos += avail;
    }
}

/// High-quality 4-point Cubic Hermite (Catmull-Rom) stateful resampler for non-48 kHz devices.
/// Preserves high-frequency vocal crispness and eliminates chunk-boundary clicks (0.04 ms latency).
#[cfg(not(target_os = "linux"))]
pub struct CubicResampler {
    ratio: f64,
    pos: f64,
    buf: Vec<f32>,
}

#[cfg(not(target_os = "linux"))]
impl CubicResampler {
    pub fn new(in_sr: u32, out_sr: u32) -> Self {
        let mut buf = Vec::with_capacity(FRAME * 4);
        buf.extend_from_slice(&[0.0, 0.0, 0.0]);
        Self {
            ratio: in_sr.max(1) as f64 / out_sr.max(1) as f64,
            pos: 1.0,
            buf,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if input.is_empty() {
            return;
        }
        if (self.ratio - 1.0).abs() < 1e-6 {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let len_f = self.buf.len() as f64;
        while self.pos + 2.0 < len_f {
            let i = self.pos.floor() as usize;
            let t = (self.pos - i as f64) as f32;
            let xm1 = self.buf[i - 1];
            let x0 = self.buf[i];
            let x1 = self.buf[i + 1];
            let x2 = self.buf[i + 2];

            // 4-point Catmull-Rom Hermite polynomial
            let c0 = x0;
            let c1 = 0.5 * (x1 - xm1);
            let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
            let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
            out.push(((c3 * t + c2) * t + c1) * t + c0);
            self.pos += self.ratio;
        }
        let consume = (self.pos.floor() as usize).saturating_sub(1);
        if consume > 0 {
            let drain = consume.min(self.buf.len());
            self.buf.drain(..drain);
            self.pos -= drain as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dereverb_keeps_recordings_aligned_and_clears_history_on_bypass() {
        let mut fx = SpectralDereverb::new();
        for (amount, input, expected) in [
            (0.0, 0.5, 0.5),
            (0.15, 0.5, 0.0),
            (0.15, 0.4, 0.5),
            (0.0, 0.0, 0.0),
            (0.15, 0.0, 0.0),
        ] {
            let mut raw = [0.0; FRAME];
            raw[170] = input;
            let mut processed = raw;
            fx.process_pair(&mut raw, &mut processed, amount);
            assert_eq!(raw[170], expected);
            assert!((processed[170] - expected).abs() < 0.001);
        }
    }

    #[test]
    fn rms_db_handles_non_finite_samples() {
        let bad = [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.1];
        let db = rms_db(&bad);
        assert!(db.is_finite());
        assert!((DB_MIN..=DB_MAX).contains(&db));
    }

    #[test]
    fn sample_delay_line_aligns_exact_sample_offset() {
        let mut dl = SampleDelayLine::new(1440); // 3 frames (DeepFilterNet3 delay)
        let mut inp = [0.0f32; FRAME];
        let mut out = [0.0f32; FRAME];
        inp[42] = 1.0;

        dl.process_frame(&inp, &mut out);
        assert_eq!(out[42], 0.0);
        inp[42] = 0.0;
        dl.process_frame(&inp, &mut out);
        assert_eq!(out[42], 0.0);
        dl.process_frame(&inp, &mut out);
        assert_eq!(out[42], 0.0);
        dl.process_frame(&inp, &mut out);
        assert!((out[42] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn spectral_and_rnnoise_delay_matches_delay_samples() {
        for kind in [DenoiserKind::SpectralSoft, DenoiserKind::RnNoise] {
            let mut dn = Denoiser::create(kind).unwrap();
            let expected_delay = dn.delay_samples();
            let mut dl = SampleDelayLine::new(expected_delay);

            // Feed a 400 Hz burst after warm-up and check peak cross-correlation lag is near 0
            let total_frames = 20;
            let mut dry_all = Vec::with_capacity(total_frames * FRAME);
            let mut wet_all = Vec::with_capacity(total_frames * FRAME);
            for f in 0..total_frames {
                let mut inp = [0.0f32; FRAME];
                if (6..12).contains(&f) {
                    for i in 0..FRAME {
                        let t = (f * FRAME + i) as f32 / SR as f32;
                        inp[i] = (2.0 * PI * 400.0 * t).sin() * 0.4;
                    }
                }
                let mut dry_aligned = [0.0f32; FRAME];
                let mut wet = [0.0f32; FRAME];
                dl.process_frame(&inp, &mut dry_aligned);
                let _ = dn.process(&inp, &mut wet);
                dry_all.extend_from_slice(&dry_aligned);
                wet_all.extend_from_slice(&wet);
            }

            // Correlation at lag 0 must beat a 10 ms (480-sample) shifted lag
            let corr = |lag: isize| -> f32 {
                let mut s = 0.0f32;
                for i in 1000..(dry_all.len() - 1000) {
                    let j = (i as isize + lag) as usize;
                    s += dry_all[i] * wet_all[j];
                }
                s
            };
            assert!(
                corr(0) > corr(480) && corr(0) > corr(-480),
                "{kind:?} aligned dry/wet should peak at lag 0 (lag0={}, +480={}, -480={})",
                corr(0),
                corr(480),
                corr(-480)
            );
        }
    }

    #[test]
    fn hpf_recovers_from_nan_and_sweeps_smoothly() {
        let mut hpf = HighPassFilter::new(80.0);
        let mut buf = [0.1f32; FRAME];
        buf[10] = f32::NAN;
        hpf.process_in_place(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));

        let mut sine = [0.0f32; FRAME];
        for (i, s) in sine.iter_mut().enumerate() {
            *s = (2.0 * PI * 440.0 * i as f32 / SR as f32).sin() * 0.5;
        }
        hpf.process_in_place(&mut sine);
        hpf.set_cutoff(100.0);
        hpf.process_in_place(&mut sine);
        assert!(sine.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn voice_eq_boosts_high_and_is_flat_at_zero() {
        let mut eq = VoiceEq::new();
        let mut tone = [0.0f32; FRAME];
        for (i, s) in tone.iter_mut().enumerate() {
            *s = (2.0 * PI * 6000.0 * i as f32 / SR as f32).sin() * 0.2;
        }
        let orig = tone;
        eq.set_gains(0.0, 0.0, 0.0);
        eq.process_in_place(&mut tone);
        for (a, b) in orig.iter().zip(tone.iter()) {
            assert!((a - b).abs() < 1e-6);
        }

        eq.set_gains(0.0, 0.0, 6.0);
        let mut boosted = orig;
        eq.process_in_place(&mut boosted);
        assert!(rms_db(&boosted) > rms_db(&orig) + 3.0);
    }

    #[test]
    fn deesser_attenuates_sibilance_and_preserves_vowels() {
        let mut de = DeEsser::new();
        let mut vowel = [0.0f32; FRAME];
        for (i, s) in vowel.iter_mut().enumerate() {
            *s = (2.0 * PI * 350.0 * i as f32 / SR as f32).sin() * 0.3;
        }
        let vowel_in_db = rms_db(&vowel);
        let mut gr = 0.0;
        for _ in 0..4 {
            gr = de.process_in_place(&mut vowel, 0.8);
        }
        assert!(gr < 0.5, "de-esser should not trigger on 350 Hz vowel: {gr}");
        assert!((rms_db(&vowel) - vowel_in_db).abs() < 1.0);

        let mut sib = [0.0f32; FRAME];
        for (i, s) in sib.iter_mut().enumerate() {
            *s = (2.0 * PI * 7200.0 * i as f32 / SR as f32).sin() * 0.3;
        }
        let sib_in_db = rms_db(&sib);
        let mut sib_gr = 0.0;
        for _ in 0..5 {
            let mut blk = sib;
            sib_gr = de.process_in_place(&mut blk, 0.85);
            if sib_gr > 2.0 {
                assert!(rms_db(&blk) < sib_in_db - 2.0);
            }
        }
        assert!(sib_gr > 2.5, "de-esser must attenuate 7.2 kHz sibilance, got {sib_gr} dB");
    }

    #[test]
    fn dereverb_reduces_late_room_tail() {
        let mut dr = SpectralDereverb::new();
        let mut frame = [0.0f32; FRAME];
        // Loud transient followed by decaying echo tail
        for f in 0..16 {
            let amp = if f < 3 {
                0.45
            } else {
                0.45 * 0.82f32.powi((f - 2) as i32)
            };
            for i in 0..FRAME {
                let t = (f * FRAME + i) as f32 / SR as f32;
                frame[i] = (2.0 * PI * 500.0 * t).sin() * amp;
            }
            let raw_db = rms_db(&frame);
            dr.process_in_place(&mut frame, 0.9);
            assert!(frame.iter().all(|s| s.is_finite()));
            if f == 12 {
                assert!(
                    rms_db(&frame) < raw_db - 1.5,
                    "late reverb tail should be attenuated (raw={raw_db}, out={})",
                    rms_db(&frame)
                );
            }
        }
    }

    #[test]
    fn echo_canceller_suppresses_delayed_speaker_echo() {
        let mut aec = EchoCanceller::new();
        let delay = 240usize; // 5 ms acoustic delay from speakers to mic
        let mut far_delay = vec![0.0f32; delay + FRAME * 60];
        let mut seed = 987654321u32;
        for s in far_delay.iter_mut().skip(delay) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let u = ((seed >> 8) as f32 / 16_777_216.0) * 2.0 - 1.0;
            *s = u * 0.35;
        }

        let mut last_erle = 0.0f32;
        let mut out = [0.0f32; FRAME];
        for f in 0..55 {
            let mut far = [0.0f32; FRAME];
            let mut mic = [0.0f32; FRAME];
            for i in 0..FRAME {
                let idx = f * FRAME + i;
                far[i] = far_delay[delay + idx];
                // Simulated speaker echo at 60% amplitude delayed by 240 samples
                mic[i] = far_delay[idx] * 0.6;
            }
            last_erle = aec.process(&mic, &far, &mut out, 0.8);
            assert!(out.iter().all(|s| s.is_finite()));
        }
        assert!(
            last_erle > 10.0,
            "AEC should achieve >10 dB ERLE on simulated speaker echo, got {last_erle:.1} dB"
        );
    }

    #[test]
    fn dc_blocker_removes_offset_and_preserves_voice() {
        let mut dc = DcBlocker::new();
        let mut buf = [0.25f32; FRAME];
        for _ in 0..80 {
            buf.fill(0.25);
            dc.process_in_place(&mut buf);
        }
        assert!(buf.last().unwrap().abs() < 0.01);

        let mut dc_ac = DcBlocker::new();
        let mut sine = [0.0f32; FRAME];
        for (i, s) in sine.iter_mut().enumerate() {
            *s = (2.0 * PI * 440.0 * i as f32 / SR as f32).sin() * 0.5;
        }
        dc_ac.process_in_place(&mut sine);
        let peak = sine.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(peak > 0.45 && peak < 0.55);
    }

    #[test]
    fn peak_limiter_is_transparent_at_normal_levels_and_bounds_peaks() {
        let mut lim = PeakLimiter::new();
        let mut normal = [0.0f32; FRAME];
        for (i, s) in normal.iter_mut().enumerate() {
            *s = (2.0 * PI * 440.0 * i as f32 / SR as f32).sin() * 0.4;
        }
        let orig = normal;
        assert!(!lim.process_in_place(&mut normal));
        for (a, b) in orig.iter().zip(normal.iter()) {
            assert!((a - b).abs() < 1e-6, "normal speech must be 1:1 linear");
        }

        let mut loud = [2.5f32; FRAME];
        assert!(lim.process_in_place(&mut loud));
        assert!(loud.iter().all(|s| s.is_finite() && s.abs() <= 0.99));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn cubic_resampler_is_smooth_across_chunk_boundaries() {
        let mut r = CubicResampler::new(44_100, 48_000);
        let mut all_out = Vec::new();
        let mut tmp = Vec::new();
        let mut phase = 0.0f32;
        for _ in 0..8 {
            let mut chunk = [0.0f32; 441];
            for s in chunk.iter_mut() {
                *s = (2.0 * PI * 440.0 * phase / 44_100.0).sin() * 0.5;
                phase += 1.0;
            }
            r.process(&chunk, &mut tmp);
            all_out.extend_from_slice(&tmp);
        }
        assert!(all_out.len() > 3500);
        let max_step = all_out[100..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_step < 0.04, "unexpected discontinuity: {max_step}");
    }

    #[test]
    fn stereo_downmixer_handles_modes_and_single_channel_mics() {
        let mut dm = StereoDownmixer::new();
        let mut out = Vec::new();
        let mut ch2_only = Vec::with_capacity(FRAME * 2);
        for _ in 0..FRAME {
            ch2_only.push(0.0);
            ch2_only.push(0.5);
        }
        for _ in 0..40 {
            dm.downmix_f32(&ch2_only, 2, &mut out);
        }
        assert!(
            (*out.last().unwrap() - 0.5).abs() < 0.03,
            "ch2-only mic should retain full gain, got {}",
            out.last().unwrap()
        );

        dm.set_mode(InputChannelMode::Left);
        dm.downmix_f32(&ch2_only, 2, &mut out);
        assert!(out.iter().all(|&s| s.abs() < 1e-6));

        dm.set_mode(InputChannelMode::Right);
        dm.downmix_f32(&ch2_only, 2, &mut out);
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6));

        dm.set_mode(InputChannelMode::MonoMix);
        dm.downmix_f32(&ch2_only, 2, &mut out);
        assert!(out.iter().all(|&s| (s - 0.25).abs() < 1e-6));
    }

    #[test]
    fn spectral_denoiser_reduces_steady_noise() {
        let mut sp = SpectralDenoiser::new(2.2, 0.1);
        let mut input = [0.0f32; FRAME];
        let mut output = [0.0f32; FRAME];
        let mut seed = 12345u32;
        for _ in 0..30 {
            for s in input.iter_mut() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let u = ((seed >> 8) as f32 / 16_777_216.0) * 2.0 - 1.0;
                *s = u * 0.05;
            }
            sp.process(&input, &mut output);
        }
        assert!(output.iter().all(|s| s.is_finite()));
        assert!(rms_db(&output) < rms_db(&input) - 3.0);
    }

    #[test]
    fn voice_changer_presets_are_finite_transparent_at_zero_and_transform_audio() {
        // 1. Transparent at mix = 0.0
        let mut vc = VoiceChanger::new();
        let mut tone = [0.0f32; FRAME];
        for (i, s) in tone.iter_mut().enumerate() {
            *s = (2.0 * PI * 220.0 * i as f32 / SR as f32).sin() * 0.35;
        }
        let orig = tone;
        vc.process_in_place(&mut tone, VoiceChangerPreset::Deep, -4.5, -0.35, 0.0);
        for (a, b) in orig.iter().zip(tone.iter()) {
            assert!((a - b).abs() < 1e-6, "mix=0.0 must be bit-exact transparent");
        }

        // 2. All built-in presets produce finite audio and alter the signal
        for preset in VoiceChangerPreset::BUILTIN {
            let mut v = VoiceChanger::new();
            let (pitch, formant) = preset.params();
            let mut last_diff = 0.0f32;
            for f in 0..8 {
                let mut blk = [0.0f32; FRAME];
                for i in 0..FRAME {
                    let t = (f * FRAME + i) as f32 / SR as f32;
                    blk[i] = (2.0 * PI * 220.0 * t).sin() * 0.3
                        + (2.0 * PI * 880.0 * t).sin() * 0.15;
                }
                let raw = blk;
                v.process_in_place(&mut blk, preset, pitch, formant, 1.0);
                assert!(
                    blk.iter().all(|s| s.is_finite()),
                    "preset {preset:?} produced non-finite samples"
                );
                let diff: f32 = blk
                    .iter()
                    .zip(raw.iter())
                    .map(|(a, b)| (a - b).abs())
                    .sum::<f32>()
                    / FRAME as f32;
                last_diff = diff;
            }
            assert!(
                last_diff > 0.01,
                "preset {preset:?} should noticeably transform audio (diff={last_diff})"
            );
        }

        // 3. Pitch shift up by +12 semitones roughly doubles zero-crossing rate on a 250 Hz sine
        let mut vp = VoiceChanger::new();
        let mut shifted = [0.0f32; FRAME];
        for f in 0..8 {
            for i in 0..FRAME {
                let t = (f * FRAME + i) as f32 / SR as f32;
                shifted[i] = (2.0 * PI * 250.0 * t).sin() * 0.4;
            }
            vp.process_in_place(&mut shifted, VoiceChangerPreset::Custom, 12.0, 0.0, 1.0);
        }
        let zc = shifted
            .windows(2)
            .filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0))
            .count();
        // 250 Hz -> ~5 zero crossings per 10 ms; +12 st (500 Hz) -> ~10 zero crossings per 10 ms
        assert!(
            (8..=13).contains(&zc),
            "expected ~10 zero crossings for +12 st shifted 250 Hz sine, got {zc}"
        );
    }

    #[test]
    fn deesser_resets_shelf_cleanly_after_sibilance_decays() {
        let mut de = DeEsser::new();
        let mut sib = [0.0f32; FRAME];
        for (i, s) in sib.iter_mut().enumerate() {
            *s = (2.0 * PI * 7200.0 * i as f32 / SR as f32).sin() * 0.35;
        }
        for _ in 0..6 {
            let mut blk = sib;
            de.process_in_place(&mut blk, 0.85);
        }
        assert!(de.last_shelf_db >= 0.08, "de-esser should engage on 7.2 kHz sibilance");

        // Feed silence until envelope decays well below 0.08 dB
        let mut silence = [0.0f32; FRAME];
        for _ in 0..60 {
            silence.fill(0.0);
            de.process_in_place(&mut silence, 0.85);
        }
        assert_eq!(
            de.last_shelf_db, 0.0,
            "de-esser must reset last_shelf_db to 0.0 after sibilance decays"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn cubic_resampler_guards_zero_input_sample_rate() {
        let mut r = CubicResampler::new(0, 48_000);
        let input = [0.1f32; 64];
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert!(out.iter().all(|s| s.is_finite()));
    }
}
