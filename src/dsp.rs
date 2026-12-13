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

/// Gentle voice compressor / auto-leveler (AGC) operating on 10 ms blocks.
pub struct VoiceCompressor {
    threshold_db: f32,
    ratio: f32,
    makeup_db: f32,
    env_db: f32,
    gain_lin: f32,
}

impl VoiceCompressor {
    pub fn new() -> Self {
        Self {
            threshold_db: -20.0,
            ratio: 3.0,
            makeup_db: 4.5,
            env_db: -60.0,
            gain_lin: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.env_db = -60.0;
        self.gain_lin = 1.0;
    }

    pub fn process_in_place(&mut self, buf: &mut [f32], speech_active: bool) {
        let lvl = rms_db(buf);
        if speech_active {
            let alpha = if lvl > self.env_db { 0.35 } else { 0.06 };
            self.env_db = (1.0 - alpha) * self.env_db + alpha * lvl;
        } else {
            self.env_db = 0.98 * self.env_db + 0.02 * self.threshold_db;
        }

        let over = self.env_db - self.threshold_db;
        let reduction_db = if over > 0.0 {
            over * (1.0 - 1.0 / self.ratio)
        } else {
            0.0
        };

        let boost_db = if speech_active && self.env_db > -42.0 && self.env_db < self.threshold_db {
            ((self.threshold_db - self.env_db) * 0.35).min(self.makeup_db)
        } else {
            0.0
        };

        let target_db = boost_db - reduction_db;
        let target_lin = 10.0f32.powf(target_db / 20.0).clamp(0.25, 2.2);

        let g0 = self.gain_lin;
        let g1 = 0.7 * g0 + 0.3 * target_lin;
        self.gain_lin = g1;

        let n = buf.len().max(1) as f32;
        for (i, s) in buf.iter_mut().enumerate() {
            let t = i as f32 / n;
            *s *= g0 + (g1 - g0) * t;
        }
    }
}

/// Fast pure-Rust FFT spectral subtraction denoiser (Soft or Strong).
pub struct SpectralDenoiser {
    strength: f32,
    floor: f32,
    win: Vec<f32>,
    prev: [f32; FRAME],
    tail: [f32; FRAME],
    ps: Vec<f32>,
    noise: Vec<f32>,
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
            noise: vec![1e-6; n2],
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
                self.noise[i] = p;
                self.gain[i] = 1.0;
            } else {
                self.ps[i] = 0.8 * self.ps[i] + 0.2 * p;
                self.noise[i] = self.ps[i].min(self.noise[i] * 1.002);
                let g = (1.0 - self.strength * self.noise[i] / self.ps[i]).clamp(self.floor, 1.0);
                self.gain[i] = 0.5 * self.gain[i] + 0.5 * g;
            }
            self.buf[i] *= self.gain[i];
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

/// Lightweight stateful linear resampler for non-48 kHz devices.
#[cfg(not(target_os = "linux"))]
pub struct LinearResampler {
    ratio: f64,
    phase: f64,
    last: f32,
}

#[cfg(not(target_os = "linux"))]
impl LinearResampler {
    pub fn new(in_sr: u32, out_sr: u32) -> Self {
        Self {
            ratio: in_sr as f64 / out_sr.max(1) as f64,
            phase: 0.0,
            last: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if input.is_empty() {
            return;
        }
        if (self.ratio - 1.0).abs() < 1e-6 {
            out.extend_from_slice(input);
            self.last = *input.last().unwrap_or(&0.0);
            return;
        }
        while self.phase < input.len() as f64 {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - idx as f64) as f32;
            let s0 = if idx < 0 {
                self.last
            } else {
                input[idx as usize]
            };
            let s1 = if (idx + 1) as usize >= input.len() {
                *input.last().unwrap()
            } else if idx + 1 < 0 {
                self.last
            } else {
                input[(idx + 1) as usize]
            };
            out.push(s0 + (s1 - s0) * frac);
            self.phase += self.ratio;
        }
        self.phase -= input.len() as f64;
        self.last = *input.last().unwrap_or(&0.0);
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
}
