use crate::config::DenoiserKind;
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
pub struct PeakLimiter {
    env: f32,
}

impl PeakLimiter {
    pub fn new() -> Self {
        Self { env: 0.0 }
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        const THRESHOLD: f32 = 0.88; // ~-1.1 dBFS: 100% transparent below this
        const SAFETY_START: f32 = 0.92;
        const SAFETY_HEADROOM: f32 = 0.065; // Asymptotic ceiling = 0.985
        const ATTACK: f32 = 0.35; // ~0.14 ms fast transient catch
        const RELEASE: f32 = 0.00042; // ~50 ms smooth recovery at 48 kHz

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
                THRESHOLD / self.env
            } else {
                1.0
            };
            let y = x * gain;
            let ay = y.abs();
            *s = if ay <= SAFETY_START {
                y
            } else {
                let over = ay - SAFETY_START;
                let soft = SAFETY_START + SAFETY_HEADROOM * (over / SAFETY_HEADROOM).tanh();
                y.signum() * soft
            };
        }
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

/// Adaptive multi-channel to mono microphone downmixer.
/// - Stereo-duplicated / dual-mic inputs: averages L+R (-3 dB uncorrelated noise, 0 dB voice).
/// - Single-channel XLR interfaces (mic on Ch1 or Ch2 only): smoothly tracks active channel
///   so Ch2 mics are heard and Ch1 mics don't lose 6 dB.
#[cfg(not(target_os = "linux"))]
pub struct StereoDownmixer {
    env_l: f32,
    env_r: f32,
    w_l: f32,
    w_r: f32,
}

#[cfg(not(target_os = "linux"))]
impl StereoDownmixer {
    pub fn new() -> Self {
        Self {
            env_l: 0.0,
            env_r: 0.0,
            w_l: 0.5,
            w_r: 0.5,
        }
    }

    pub fn downmix_f32(&mut self, data: &[f32], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend_from_slice(data);
            return;
        }
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let frames = data.len() / ch;
        for frame in data.chunks_exact(ch) {
            sum_l += frame[0].abs();
            sum_r += frame[1].abs();
        }
        let inv_n = 1.0 / frames.max(1) as f32;
        self.update_weights(sum_l * inv_n, sum_r * inv_n);

        for frame in data.chunks_exact(ch) {
            out.push(frame[0] * self.w_l + frame[1] * self.w_r);
        }
    }

    pub fn downmix_i16(&mut self, data: &[i16], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend(data.iter().map(|&s| s as f32 / 32768.0));
            return;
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

    pub fn downmix_u16(&mut self, data: &[u16], ch: usize, out: &mut Vec<f32>) {
        out.clear();
        if ch <= 1 {
            out.extend(data.iter().map(|&s| (s as f32 / 65535.0) * 2.0 - 1.0));
            return;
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
        self.env_l = self.env_l * 0.92 + avg_l * 0.08;
        self.env_r = self.env_r * 0.92 + avg_r * 0.08;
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

/// 2nd-order Butterworth high-pass filter (Direct Form II Transposed).
pub struct HighPassFilter {
    cutoff: f32,
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl HighPassFilter {
    pub fn new(cutoff_hz: f32) -> Self {
        let mut s = Self {
            cutoff: 0.0,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        };
        s.set_cutoff(cutoff_hz);
        s
    }

    pub fn set_cutoff(&mut self, cutoff_hz: f32) {
        let c = cutoff_hz.clamp(20.0, 300.0);
        if (c - self.cutoff).abs() < 0.2 {
            return;
        }
        self.cutoff = c;
        let w0 = 2.0 * std::f64::consts::PI * (c as f64) / (SR as f64);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub fn process_in_place(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s as f64 } else { 0.0 };
            let y = self.b0 * x + self.z1;
            self.z1 = self.b1 * x - self.a1 * y + self.z2;
            self.z2 = self.b2 * x - self.a2 * y;
            if y.is_finite() && self.z1.is_finite() && self.z2.is_finite() {
                *s = y as f32;
            } else {
                self.z1 = 0.0;
                self.z2 = 0.0;
                *s = 0.0;
            }
        }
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

    pub fn process_in_place(&mut self, buf: &mut [f32], speech_active: bool) {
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
                let g_prev = self.raw_gain[i.saturating_sub(1)];
                let g_cur = self.raw_gain[i];
                let g_next = self.raw_gain[(i + 1).min(n2 - 1)];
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
            ratio: in_sr as f64 / out_sr.max(1) as f64,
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
        if consume > 0 && consume <= self.buf.len() {
            self.buf.drain(..consume);
            self.pos -= consume as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_db_handles_non_finite_samples() {
        let bad = [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.1];
        let db = rms_db(&bad);
        assert!(db.is_finite());
        assert!((DB_MIN..=DB_MAX).contains(&db));
    }

    #[test]
    fn hpf_recovers_from_nan_and_sweeps_smoothly() {
        let mut hpf = HighPassFilter::new(80.0);
        let mut buf = [0.1f32; FRAME];
        buf[10] = f32::NAN;
        hpf.process_in_place(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));

        // Sweeping cutoff preserves filter continuity (no abrupt zero reset)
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
        lim.process_in_place(&mut normal);
        for (a, b) in orig.iter().zip(normal.iter()) {
            assert!((a - b).abs() < 1e-6, "normal speech must be 1:1 linear");
        }

        let mut loud = [2.5f32; FRAME];
        lim.process_in_place(&mut loud);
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
        // Check sample-to-sample derivative stays smooth (no boundary step clicks)
        let max_step = all_out[100..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_step < 0.04, "unexpected discontinuity: {max_step}");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn stereo_downmixer_handles_single_channel_and_stereo_mics() {
        let mut dm = StereoDownmixer::new();
        let mut out = Vec::new();
        // Mic plugged into channel 2 only (common on 2-in USB XLR interfaces)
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
}
