use crate::config::{AppConfig, DenoiserKind};
use crate::dsp::{
    rms_db, soft_headroom_guard, ChimeSynth, DcBlocker, Denoiser, HighPassFilter, PeakLimiter,
    VoiceCompressor, DB_MIN, FRAME, SR,
};
use crate::logger;
use ringbuf::traits::*;
use ringbuf::HeapRb;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[path = "audio_linux.rs"]
mod backend;

#[cfg(not(target_os = "linux"))]
mod backend {
    use crate::dsp::{CubicResampler, StereoDownmixer, FRAME, SR};
    use crate::logger;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{Device, SampleFormat, Stream, StreamConfig};
    use ringbuf::traits::*;
    use ringbuf::{HeapProd, HeapRb};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;

    pub type InputHandle = Stream;
    pub type OutputHandle = Stream;
    pub type PlaybackHandle = Stream;

    pub fn init_platform_audio() {}
    pub fn cleanup_platform_audio() {}
    pub fn ensure_virtual_device() -> Result<(), String> {
        Ok(())
    }
    pub fn audio_server_label() -> String {
        #[cfg(windows)]
        {
            "WASAPI".to_string()
        }
        #[cfg(not(windows))]
        {
            "CPAL".to_string()
        }
    }

    pub fn list_input_devices() -> Vec<String> {
        let host = cpal::default_host();
        let Ok(devs) = host.input_devices() else {
            return Vec::new();
        };
        devs.filter_map(|d| d.name().ok()).collect()
    }

    pub fn list_output_devices() -> Vec<String> {
        let host = cpal::default_host();
        let Ok(devs) = host.output_devices() else {
            return Vec::new();
        };
        devs.filter_map(|d| d.name().ok()).collect()
    }

    pub fn default_input_name() -> Option<String> {
        cpal::default_host()
            .default_input_device()
            .and_then(|d| d.name().ok())
    }

    pub fn default_output_name() -> Option<String> {
        cpal::default_host()
            .default_output_device()
            .and_then(|d| d.name().ok())
    }

    pub fn is_virtual_device_name(name: &str) -> bool {
        let l = name.to_lowercase();
        l.contains("cable input")
            || l.contains("vb-audio")
            || l.contains("voicemeeter")
            || l.contains("virtual audio")
    }

    pub fn has_virtual_cable(outputs: &[String]) -> bool {
        outputs.iter().any(|n| is_virtual_device_name(n))
    }

    pub fn find_virtual_cable(outputs: &[String]) -> Option<String> {
        outputs
            .iter()
            .find(|n| n.to_lowercase().contains("cable input"))
            .cloned()
    }

    fn find_input_device(name: &str) -> Option<Device> {
        let host = cpal::default_host();
        if !name.is_empty() {
            if let Ok(mut devs) = host.input_devices() {
                if let Some(d) = devs.find(|d| d.name().ok().as_deref() == Some(name)) {
                    return Some(d);
                }
            }
        }
        host.default_input_device()
    }

    fn find_output_device(name: &str) -> Option<Device> {
        let host = cpal::default_host();
        if !name.is_empty() {
            if let Ok(mut devs) = host.output_devices() {
                if let Some(d) = devs.find(|d| d.name().ok().as_deref() == Some(name)) {
                    return Some(d);
                }
            }
        }
        host.default_output_device()
    }

    fn pick_input_config(dev: &Device) -> Result<(StreamConfig, SampleFormat), String> {
        let def = dev
            .default_input_config()
            .map_err(|e| format!("Input config error: {e}"))?;
        let fmt = def.sample_format();
        let cfg = StreamConfig {
            channels: def.channels(),
            sample_rate: def.sample_rate(),
            buffer_size: cpal::BufferSize::Default,
        };
        Ok((cfg, fmt))
    }

    fn pick_output_config(dev: &Device) -> Result<(StreamConfig, SampleFormat), String> {
        let def = dev
            .default_output_config()
            .map_err(|e| format!("Output config error: {e}"))?;
        let fmt = def.sample_format();
        let cfg = StreamConfig {
            channels: def.channels(),
            sample_rate: def.sample_rate(),
            buffer_size: cpal::BufferSize::Default,
        };
        Ok((cfg, fmt))
    }

    pub fn open_output_sink(
        name: &str,
        _stream_desc: &str,
        prime_blocks: usize,
        xrun_counter: Option<Arc<AtomicU32>>,
    ) -> Result<(OutputHandle, HeapProd<f32>, u32), String> {
        let Some(dev) = find_output_device(name) else {
            return Err(format!("Output device not found: '{name}'"));
        };
        let (cfg, fmt) = pick_output_config(&dev)?;
        let ch = cfg.channels.max(1) as usize;
        let out_sr = cfg.sample_rate.0;
        let rb = HeapRb::<f32>::new(FRAME * 14);
        let (prod, mut cons) = rb.split();

        let prime_samples = FRAME * prime_blocks.max(1);
        let mut primed = false;
        let mut resampler = CubicResampler::new(SR, out_sr);
        let mut src_chunk = Vec::<f32>::with_capacity(FRAME * 2);
        let mut resampled = Vec::<f32>::with_capacity(FRAME * 2);
        let mut pending = VecDeque::<f32>::with_capacity(FRAME * 4);

        let mut fill_mono = move |frames_needed: usize, dst_mono: &mut Vec<f32>| {
            dst_mono.clear();
            if !primed {
                if cons.occupied_len() >= prime_samples {
                    primed = true;
                } else {
                    dst_mono.resize(frames_needed, 0.0);
                    return;
                }
            }
            while pending.len() < frames_needed {
                src_chunk.clear();
                let avail = cons.occupied_len().min(FRAME);
                if avail == 0 {
                    break;
                }
                for _ in 0..avail {
                    if let Some(v) = cons.try_pop() {
                        src_chunk.push(v);
                    }
                }
                resampler.process(&src_chunk, &mut resampled);
                pending.extend(resampled.iter().copied());
            }
            let mut starved = false;
            for _ in 0..frames_needed {
                if let Some(v) = pending.pop_front() {
                    dst_mono.push(v);
                } else {
                    primed = false;
                    starved = true;
                    dst_mono.push(0.0);
                }
            }
            if starved {
                if let Some(c) = &xrun_counter {
                    c.fetch_add(1, Ordering::Relaxed);
                }
            }
        };

        let mut mono_buf = Vec::<f32>::with_capacity(2048);
        let err_fn = |err| logger::error("AUDIO", format!("Output stream error: {err}"));

        let stream = match fmt {
            SampleFormat::F32 => dev.build_output_stream(
                &cfg,
                move |data: &mut [f32], _| {
                    let frames = data.len() / ch;
                    fill_mono(frames, &mut mono_buf);
                    for (i, frame) in data.chunks_exact_mut(ch).enumerate() {
                        let s = mono_buf[i];
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_output_stream(
                &cfg,
                move |data: &mut [i16], _| {
                    let frames = data.len() / ch;
                    fill_mono(frames, &mut mono_buf);
                    for (i, frame) in data.chunks_exact_mut(ch).enumerate() {
                        let s = (mono_buf[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => dev.build_output_stream(
                &cfg,
                move |data: &mut [u16], _| {
                    let frames = data.len() / ch;
                    fill_mono(frames, &mut mono_buf);
                    for (i, frame) in data.chunks_exact_mut(ch).enumerate() {
                        let s = ((mono_buf[i].clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported output sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open output stream: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start output stream: {e}"))?;

        logger::info(
            "AUDIO",
            format!(
                "Output opened: '{name}' ({out_sr} Hz, {}ch, {fmt:?}, prime={prime_blocks})",
                cfg.channels
            ),
        );
        Ok((stream, prod, out_sr))
    }

    pub fn open_input_stream(
        mic_name: &str,
        mut in_prod: HeapProd<f32>,
        ultra_low: bool,
    ) -> Result<(InputHandle, u32), String> {
        let Some(in_dev) = find_input_device(mic_name) else {
            return Err("No input microphone found".to_string());
        };
        let (in_cfg, in_fmt) = pick_input_config(&in_dev)?;

        let in_ch = in_cfg.channels.max(1) as usize;
        let in_sr = in_cfg.sample_rate.0;
        logger::info(
            "AUDIO",
            format!(
                "Input opened: '{}' ({in_sr} Hz, {in_ch}ch, {in_fmt:?}, mode={})",
                in_dev.name().unwrap_or_else(|_| mic_name.to_string()),
                if ultra_low { "Ultra-Low" } else { "Balanced" }
            ),
        );

        let mut in_resampler = CubicResampler::new(in_sr, SR);
        let mut downmixer = StereoDownmixer::new();
        let mut mono_tmp = Vec::<f32>::with_capacity(2048);
        let mut resamp_tmp = Vec::<f32>::with_capacity(2048);
        let err_fn = |err| logger::error("AUDIO", format!("Input stream error: {err}"));

        let in_stream = match in_fmt {
            SampleFormat::F32 => in_dev.build_input_stream(
                &in_cfg,
                move |data: &[f32], _| {
                    downmixer.downmix_f32(data, in_ch, &mut mono_tmp);
                    in_resampler.process(&mono_tmp, &mut resamp_tmp);
                    let _ = in_prod.push_slice(&resamp_tmp);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => in_dev.build_input_stream(
                &in_cfg,
                move |data: &[i16], _| {
                    downmixer.downmix_i16(data, in_ch, &mut mono_tmp);
                    in_resampler.process(&mono_tmp, &mut resamp_tmp);
                    let _ = in_prod.push_slice(&resamp_tmp);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => in_dev.build_input_stream(
                &in_cfg,
                move |data: &[u16], _| {
                    downmixer.downmix_u16(data, in_ch, &mut mono_tmp);
                    in_resampler.process(&mono_tmp, &mut resamp_tmp);
                    let _ = in_prod.push_slice(&resamp_tmp);
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported input sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open microphone: {e}"))?;

        in_stream
            .play()
            .map_err(|e| format!("Failed to start microphone: {e}"))?;

        Ok((in_stream, in_sr))
    }

    pub fn open_playback_stream(
        mon_name: &str,
        samples: Vec<f32>,
        gain: f32,
        play_active: Arc<AtomicBool>,
    ) -> Option<PlaybackHandle> {
        let dev = find_output_device(mon_name)?;
        let (cfg, fmt) = pick_output_config(&dev).ok()?;
        let ch = cfg.channels.max(1) as usize;
        let out_sr = cfg.sample_rate.0;
        let mut resampler = CubicResampler::new(SR, out_sr);
        let mut converted = Vec::new();
        resampler.process(&samples, &mut converted);

        let mut pos = 0usize;
        play_active.store(true, Ordering::SeqCst);
        let active_cb = Arc::clone(&play_active);
        let err_fn = |err| logger::error("AUDIO", format!("Playback error: {err}"));

        let stream = match fmt {
            SampleFormat::F32 => dev.build_output_stream(
                &cfg,
                move |data: &mut [f32], _| {
                    for frame in data.chunks_exact_mut(ch) {
                        let s = if pos < converted.len() {
                            let v = (converted[pos] * gain).clamp(-1.0, 1.0);
                            pos += 1;
                            v
                        } else {
                            active_cb.store(false, Ordering::Relaxed);
                            0.0
                        };
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_output_stream(
                &cfg,
                move |data: &mut [i16], _| {
                    for frame in data.chunks_exact_mut(ch) {
                        let s = if pos < converted.len() {
                            let v = ((converted[pos] * gain).clamp(-1.0, 1.0) * 32767.0) as i16;
                            pos += 1;
                            v
                        } else {
                            active_cb.store(false, Ordering::Relaxed);
                            0
                        };
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => dev.build_output_stream(
                &cfg,
                move |data: &mut [u16], _| {
                    for frame in data.chunks_exact_mut(ch) {
                        let s = if pos < converted.len() {
                            let v = (((converted[pos] * gain).clamp(-1.0, 1.0) * 0.5 + 0.5)
                                * 65535.0) as u16;
                            pos += 1;
                            v
                        } else {
                            active_cb.store(false, Ordering::Relaxed);
                            32768
                        };
                        for slot in frame.iter_mut() {
                            *slot = s;
                        }
                    }
                },
                err_fn,
                None,
            ),
            _ => return None,
        };

        if let Ok(s) = stream {
            if s.play().is_ok() {
                return Some(s);
            }
        }
        play_active.store(false, Ordering::Relaxed);
        None
    }
}

pub use backend::{
    audio_server_label, cleanup_platform_audio, default_input_name, default_output_name,
    ensure_virtual_device, find_virtual_cable, has_virtual_cable, init_platform_audio,
    is_virtual_device_name, list_input_devices, list_output_devices,
};

#[derive(Clone, Debug)]
pub struct AudioParams {
    pub denoise: bool,
    pub denoiser: DenoiserKind,
    pub denoise_mix: f32,
    pub hpf_enabled: bool,
    pub hpf_cutoff: f32,
    pub compressor_enabled: bool,
    pub auto_gate: bool,
    pub threshold_db: f32,
    pub hold_ms: u32,
    pub release_ms: u32,
    pub ultra_low_latency: bool,
    pub mic_gain: f32,
    pub monitor_gain: f32,
    pub mute_beep: bool,
}

impl From<&AppConfig> for AudioParams {
    fn from(c: &AppConfig) -> Self {
        Self {
            denoise: c.denoise,
            denoiser: c.denoiser,
            denoise_mix: c.denoise_mix,
            hpf_enabled: c.hpf_enabled,
            hpf_cutoff: c.hpf_cutoff,
            compressor_enabled: c.compressor_enabled,
            auto_gate: c.auto_gate,
            threshold_db: c.threshold_db,
            hold_ms: c.hold_ms,
            release_ms: c.release_ms,
            ultra_low_latency: c.ultra_low_latency,
            mic_gain: c.mic_gain,
            monitor_gain: c.monitor_gain,
            mute_beep: c.mute_beep,
        }
    }
}

pub struct LiveState {
    pub level_db_bits: AtomicU32,
    pub gate_open: AtomicBool,
    pub muted: AtomicBool,
    pub monitor_on: AtomicBool,
    pub chime_trigger: AtomicU32, // 0 = none, 1 = muted beep, 2 = unmuted beep
    pub latency_ms_bits: AtomicU32,
    pub dsp_time_us: AtomicU32,
    pub xrun_count: Arc<AtomicU32>,
    pub in_sample_rate: AtomicU32,
    pub out_sample_rate: AtomicU32,
    pub active_engine: Mutex<DenoiserKind>,
    pub error: Mutex<String>,
    pub waveform: Mutex<[f32; 48]>,
    pub rec_active: AtomicBool,
    pub rec_samples_raw: Mutex<Vec<f32>>,
    pub rec_samples_proc: Mutex<Vec<f32>>,
    pub last_raw: Mutex<Vec<f32>>,
    pub last_proc: Mutex<Vec<f32>>,
}

impl LiveState {
    pub fn new(initial_engine: DenoiserKind) -> Self {
        Self {
            level_db_bits: AtomicU32::new(DB_MIN.to_bits()),
            gate_open: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            monitor_on: AtomicBool::new(false),
            chime_trigger: AtomicU32::new(0),
            latency_ms_bits: AtomicU32::new(0.0f32.to_bits()),
            dsp_time_us: AtomicU32::new(0),
            xrun_count: Arc::new(AtomicU32::new(0)),
            in_sample_rate: AtomicU32::new(SR),
            out_sample_rate: AtomicU32::new(SR),
            active_engine: Mutex::new(initial_engine),
            error: Mutex::new(String::new()),
            waveform: Mutex::new([0.0; 48]),
            rec_active: AtomicBool::new(false),
            rec_samples_raw: Mutex::new(Vec::new()),
            rec_samples_proc: Mutex::new(Vec::new()),
            last_raw: Mutex::new(Vec::new()),
            last_proc: Mutex::new(Vec::new()),
        }
    }

    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level_db_bits.load(Ordering::Relaxed))
    }

    pub fn latency_ms(&self) -> f32 {
        f32::from_bits(self.latency_ms_bits.load(Ordering::Relaxed))
    }

    pub fn dsp_ms(&self) -> f32 {
        self.dsp_time_us.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn xruns(&self) -> u32 {
        self.xrun_count.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool, play_beep: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        if play_beep {
            self.chime_trigger
                .store(if muted { 1 } else { 2 }, Ordering::Relaxed);
        }
    }
}

pub struct AudioEngine {
    pub params: Arc<Mutex<AudioParams>>,
    pub live: Arc<LiveState>,
    alive: Arc<AtomicBool>,
    in_stream: Option<backend::InputHandle>,
    out_stream: Option<backend::OutputHandle>,
    mon_stream: Option<backend::OutputHandle>,
    play_stream: Option<backend::PlaybackHandle>,
    play_active: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    last_monitor_name: String,
    out_prod_slot: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>,
    mon_prod_slot: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>,
}

impl AudioEngine {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            params: Arc::new(Mutex::new(AudioParams::from(cfg))),
            live: Arc::new(LiveState::new(cfg.denoiser)),
            alive: Arc::new(AtomicBool::new(false)),
            in_stream: None,
            out_stream: None,
            mon_stream: None,
            play_stream: None,
            play_active: Arc::new(AtomicBool::new(false)),
            worker: None,
            last_monitor_name: String::new(),
            out_prod_slot: Arc::new(Mutex::new(None)),
            mon_prod_slot: Arc::new(Mutex::new(None)),
        }
    }

    pub fn update_params(&self, cfg: &AppConfig) {
        if let Ok(mut p) = self.params.lock() {
            *p = AudioParams::from(cfg);
        }
        let lookahead_ms = if cfg.ultra_low_latency { 0.0 } else { 10.0 };
        let prime_blocks = if cfg.ultra_low_latency { 1 } else { 2 };
        let est_ms = 10.0 + 10.0 + lookahead_ms + (prime_blocks as f32 * 10.0);
        self.live
            .latency_ms_bits
            .store(est_ms.to_bits(), Ordering::Relaxed);
    }

    pub fn start(&mut self, mic_name: &str, out_name: Option<&str>, mon_name: &str) {
        self.stop();
        self.last_monitor_name = mon_name.to_string();
        if let Ok(mut e) = self.live.error.lock() {
            e.clear();
        }

        let ultra_low = self
            .params
            .lock()
            .map(|p| p.ultra_low_latency)
            .unwrap_or(true);
        let prime_blocks = if ultra_low { 1 } else { 2 };

        // Optional primary virtual-cable / virtual-mic output
        self.live.xrun_count.store(0, Ordering::Relaxed);
        self.live.out_sample_rate.store(SR, Ordering::Relaxed);
        if let Some(name) = out_name {
            match backend::open_output_sink(
                name,
                "Virtual Mic Output",
                prime_blocks,
                Some(Arc::clone(&self.live.xrun_count)),
            ) {
                Ok((stream, prod, sr)) => {
                    self.live.out_sample_rate.store(sr, Ordering::Relaxed);
                    self.out_stream = Some(stream);
                    *self.out_prod_slot.lock().unwrap() = Some(prod);
                }
                Err(err) => {
                    logger::error("AUDIO", format!("Output '{name}' failed: {err}"));
                    *self.live.error.lock().unwrap() = err;
                }
            }
        } else {
            logger::info("AUDIO", "Output disabled (test-only mode)");
        }

        // Open monitor stream immediately (low-latency 1-block prime) so mute chime & mic test work instantly
        if !mon_name.is_empty() {
            match backend::open_output_sink(mon_name, "Monitor Output", 1, None) {
                Ok((stream, prod, sr)) => {
                    logger::debug("AUDIO", format!("Monitor opened: '{mon_name}' ({sr} Hz)"));
                    self.mon_stream = Some(stream);
                    *self.mon_prod_slot.lock().unwrap() = Some(prod);
                }
                Err(err) => {
                    logger::warn("AUDIO", format!("Monitor '{mon_name}' failed: {err}"));
                }
            }
        }

        let in_rb = HeapRb::<f32>::new(FRAME * 24);
        let (in_prod, mut in_cons) = in_rb.split();

        let (in_stream, in_sr) = match backend::open_input_stream(mic_name, in_prod, ultra_low) {
            Ok(v) => v,
            Err(err) => {
                logger::error("AUDIO", &err);
                // Avoid leaving output/monitor streams running without an active worker
                self.stop();
                *self.live.error.lock().unwrap() = err;
                return;
            }
        };
        self.live.in_sample_rate.store(in_sr, Ordering::Relaxed);
        self.in_stream = Some(in_stream);

        // Estimate end-to-end internal latency (in ~10ms + 10ms DSP frame + lookahead + output prime)
        let lookahead_ms = if ultra_low { 0.0 } else { 10.0 };
        let est_ms = 10.0 + 10.0 + lookahead_ms + (prime_blocks as f32 * 10.0);
        self.live
            .latency_ms_bits
            .store(est_ms.to_bits(), Ordering::Relaxed);

        self.alive.store(true, Ordering::SeqCst);
        let alive = Arc::clone(&self.alive);
        let params = Arc::clone(&self.params);
        let live = Arc::clone(&self.live);
        let out_slot = Arc::clone(&self.out_prod_slot);
        let mon_slot = Arc::clone(&self.mon_prod_slot);

        self.worker = Some(thread::spawn(move || {
            let init_kind = params
                .lock()
                .map(|p| p.denoiser)
                .unwrap_or(DenoiserKind::DeepFilterNet3);
            let mut active_kind = init_kind;
            let mut failed_kind: Option<DenoiserKind> = None;
            let t_init = Instant::now();
            let mut denoiser = match Denoiser::create(init_kind) {
                Ok(d) => {
                    logger::info(
                        "DSP",
                        format!(
                            "Initialized {} in {:.1} ms",
                            init_kind.label(),
                            t_init.elapsed().as_secs_f32() * 1000.0
                        ),
                    );
                    d
                }
                Err(err) => {
                    logger::error(
                        "DSP",
                        format!("Failed to init {}: {err} -> fallback to RNNoise", init_kind.label()),
                    );
                    *live.error.lock().unwrap() = format!("Denoiser fallback: {err}");
                    active_kind = DenoiserKind::RnNoise;
                    Denoiser::create(DenoiserKind::RnNoise)
                        .unwrap_or_else(|_| Denoiser::create(DenoiserKind::SpectralSoft).unwrap())
                }
            };
            *live.active_engine.lock().unwrap() = active_kind;

            let mut dc_block = DcBlocker::new();
            let mut hpf = HighPassFilter::new(80.0);
            let mut comp = VoiceCompressor::new();
            let mut limiter = PeakLimiter::new();
            let mut chime = ChimeSynth::new();

            let mut raw_frame = [0.0f32; FRAME];
            let mut clean_frame = [0.0f32; FRAME];
            let mut dn_frame = [0.0f32; FRAME];
            let mut out_frame = [0.0f32; FRAME];
            let mut mon_frame = [0.0f32; FRAME];

            let mut delay_line: VecDeque<([f32; FRAME], [f32; FRAME])> = VecDeque::with_capacity(4);
            let mut level_db = DB_MIN;
            let mut floor_db: Option<f32> = None;
            let mut blocks_seen: u64 = 0;
            let mut gate_open = false;
            let mut hold_left: i32 = 0;
            let mut gate_g: f32 = 0.0;
            let init_p = params.lock().map(|p| p.clone()).ok();
            let mut prev_mic_gain: f32 = init_p.as_ref().map(|p| p.mic_gain).unwrap_or(1.0);
            let mut prev_wet_mix: f32 = init_p
                .as_ref()
                .map(|p| if p.denoise { p.denoise_mix.clamp(0.0, 1.0) } else { 0.0 })
                .unwrap_or(1.0);
            let mut prev_mon_gain: f32 = init_p.as_ref().map(|p| p.monitor_gain).unwrap_or(1.0);
            let mut wave_hist = [0.0f32; 48];
            let mut wave_idx = 0usize;
            let mut smooth_dsp_us: f32 = 0.0;
            let mut slow_frames: u32 = 0;
            let mut last_xruns_logged: u32 = 0;
            let mut last_health_check = Instant::now();

            while alive.load(Ordering::Relaxed) {
                if in_cons.occupied_len() < FRAME {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                // Drop excess backlog if input burst occurs so latency stays ultra-low
                while in_cons.occupied_len() > FRAME * 4 {
                    in_cons.skip(FRAME);
                    live.xrun_count.fetch_add(1, Ordering::Relaxed);
                }

                let read = in_cons.pop_slice(&mut raw_frame);
                if read < FRAME {
                    continue;
                }
                let t_frame = Instant::now();

                let p = params.lock().unwrap().clone();

                // Hot-swap denoiser seamlessly if changed (guard against retrying a failing engine at 100 Hz)
                if p.denoiser != active_kind && failed_kind != Some(p.denoiser) {
                    let t_sw = Instant::now();
                    match Denoiser::create(p.denoiser) {
                        Ok(new_d) => {
                            denoiser = new_d;
                            active_kind = p.denoiser;
                            failed_kind = None;
                            floor_db = None;
                            blocks_seen = 0;
                            comp.reset();
                            *live.active_engine.lock().unwrap() = active_kind;
                            live.error.lock().unwrap().clear();
                            logger::info(
                                "DSP",
                                format!(
                                    "Switched denoiser -> {} ({:.1} ms)",
                                    active_kind.label(),
                                    t_sw.elapsed().as_secs_f32() * 1000.0
                                ),
                            );
                        }
                        Err(err) => {
                            failed_kind = Some(p.denoiser);
                            logger::error(
                                "DSP",
                                format!("Switch to {} failed: {err}", p.denoiser.label()),
                            );
                            *live.error.lock().unwrap() = err;
                        }
                    }
                } else if p.denoiser == active_kind {
                    failed_kind = None;
                }

                // Trigger mute chime if requested
                let ch_req = live.chime_trigger.swap(0, Ordering::Relaxed);
                if ch_req == 1 && p.mute_beep {
                    chime.trigger(true);
                } else if ch_req == 2 && p.mute_beep {
                    chime.trigger(false);
                }

                // 1. Sanitize non-finite driver samples, remove DC offset, and apply smooth ramped input gain
                for s in raw_frame.iter_mut() {
                    if !s.is_finite() {
                        *s = 0.0;
                    }
                }
                dc_block.process_in_place(&mut raw_frame);
                let g_in0 = prev_mic_gain;
                let g_in1 = if p.mic_gain.is_finite() {
                    p.mic_gain.clamp(0.0, 4.0)
                } else {
                    1.0
                };
                prev_mic_gain = g_in1;
                let inv_frame = 1.0 / FRAME as f32;
                for (i, s) in raw_frame.iter_mut().enumerate() {
                    let g = g_in0 + (g_in1 - g_in0) * (i as f32 * inv_frame);
                    *s = (*s * g).clamp(-4.0, 4.0);
                }
                clean_frame.copy_from_slice(&raw_frame);

                // 2. High-Pass Filter (before headroom guard & denoiser so sub-bass rumble doesn't trigger clipping)
                if p.hpf_enabled {
                    hpf.set_cutoff(p.hpf_cutoff);
                    hpf.process_in_place(&mut clean_frame);
                }
                // Soft headroom guard before AI denoiser (linear 1:1 below 0.92, avoids harsh hard clipping)
                for s in clean_frame.iter_mut() {
                    *s = soft_headroom_guard(*s);
                }

                // 3. AI / Spectral Denoiser + Click-free Dry/Wet crossfade (even on bypass toggle)
                let target_mix = if p.denoise {
                    p.denoise_mix.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mix0 = prev_wet_mix;
                let mix1 = target_mix;
                prev_wet_mix = mix1;
                let prob = if mix0 > 0.001 || mix1 > 0.001 {
                    let pr = denoiser.process(&clean_frame, &mut dn_frame);
                    if mix0 < 0.999 || mix1 < 0.999 {
                        for i in 0..FRAME {
                            let mix = mix0 + (mix1 - mix0) * (i as f32 * inv_frame);
                            dn_frame[i] = dn_frame[i] * mix + clean_frame[i] * (1.0 - mix);
                        }
                    }
                    if p.denoise { pr } else { None }
                } else {
                    dn_frame.copy_from_slice(&clean_frame);
                    None
                };

                // 4. Level & Adaptive Noise Gate
                let lvl = rms_db(&dn_frame);
                level_db = lvl.max(level_db - 0.85);
                blocks_seen += 1;
                if blocks_seen > 10 {
                    let lf = lvl.max(-85.0);
                    floor_db = Some(match floor_db {
                        None => lf,
                        Some(f) => (f + 0.05).min(lf),
                    });
                }

                let was_open = gate_open;
                let mut voice = if p.auto_gate {
                    if let Some(pr) = prob {
                        pr > if was_open { 0.18 } else { 0.48 }
                    } else if let Some(fl) = floor_db {
                        lvl > fl + if was_open { 6.0 } else { 10.0 }
                    } else {
                        false
                    }
                } else {
                    lvl > p.threshold_db - if was_open { 4.0 } else { 0.0 }
                };

                let hold_blocks = (p.hold_ms / 10).max(1) as i32;
                if voice {
                    hold_left = hold_blocks;
                } else if hold_left > 0 {
                    hold_left -= 1;
                    voice = true;
                }

                let muted = live.muted.load(Ordering::Relaxed);
                gate_open = voice && !muted;

                // Update live telemetry & mini-waveform
                live.level_db_bits
                    .store(level_db.to_bits(), Ordering::Relaxed);
                live.gate_open.store(gate_open, Ordering::Relaxed);
                let norm = ((lvl + 75.0) / 70.0).clamp(0.0, 1.0);
                wave_hist[wave_idx] = norm;
                wave_idx = (wave_idx + 1) % wave_hist.len();
                if let Ok(mut wf) = live.waveform.try_lock() {
                    for i in 0..48 {
                        wf[i] = wave_hist[(wave_idx + i) % 48];
                    }
                }

                // 5. Optional Lookahead (0 blocks in Ultra-Low Latency, 1 block in Balanced)
                let lookahead = if p.ultra_low_latency { 0 } else { 1 };
                let (xd, mut yd) = if lookahead == 0 {
                    delay_line.clear();
                    (raw_frame, dn_frame)
                } else {
                    delay_line.push_back((raw_frame, dn_frame));
                    if delay_line.len() <= lookahead {
                        continue;
                    }
                    delay_line.pop_front().unwrap()
                };

                // 6. Voice Compressor / AGC
                if p.compressor_enabled {
                    comp.process_in_place(&mut yd, voice);
                }

                // 7. Natural Gate / Mute Envelope (2 ms cosine attack + exponential release) + Studio Peak Limiter
                let g0 = gate_g;
                if muted {
                    let g1 = (g0 - 0.35).max(0.0);
                    gate_g = g1;
                    for i in 0..FRAME {
                        let ramp = g0 + (g1 - g0) * (i as f32 * inv_frame);
                        out_frame[i] = yd[i] * ramp;
                    }
                } else if voice {
                    // Fast 2 ms (96-sample) half-cosine attack preserves initial consonants without clicks
                    const ATTACK_SAMPLES: usize = 96;
                    gate_g = 1.0;
                    if g0 < 0.999 {
                        for i in 0..FRAME {
                            let ramp = if i < ATTACK_SAMPLES {
                                let t = i as f32 / ATTACK_SAMPLES as f32;
                                let s = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                                g0 + (1.0 - g0) * s
                            } else {
                                1.0
                            };
                            out_frame[i] = yd[i] * ramp;
                        }
                    } else {
                        out_frame.copy_from_slice(&yd);
                    }
                } else {
                    // Exponential dB-linear release sounds smooth and natural on word tails
                    const COMFORT_FLOOR: f32 = 0.02;
                    let rel_ms = p.release_ms.max(20) as f32;
                    let decay = 0.0316_f32.powf(10.0 / rel_ms); // ~30 dB attenuation over release_ms
                    let g1 = (g0 * decay).max(COMFORT_FLOOR);
                    gate_g = g1;
                    let step_ratio = if g0 > 1e-6 {
                        (g1 / g0).powf(inv_frame)
                    } else {
                        1.0
                    };
                    let mut g = g0;
                    for i in 0..FRAME {
                        out_frame[i] = yd[i] * g;
                        g *= step_ratio;
                    }
                }
                limiter.process_in_place(&mut out_frame);

                // 8. Before / After 8s Recording buffer
                if live.rec_active.load(Ordering::Relaxed) {
                    if let Ok(mut r) = live.rec_samples_raw.try_lock() {
                        r.extend_from_slice(&xd);
                    }
                    if let Ok(mut pr) = live.rec_samples_proc.try_lock() {
                        pr.extend_from_slice(&out_frame);
                    }
                }

                // 9. Push to Virtual Cable / Virtual Mic Output
                if let Ok(mut guard) = out_slot.try_lock() {
                    if let Some(prod) = guard.as_mut() {
                        if prod.occupied_len() < FRAME * 6 {
                            let _ = prod.push_slice(&out_frame);
                        }
                    }
                }

                // 10. Push to Monitor Output (if testing OR chime is playing)
                let mon_on = live.monitor_on.load(Ordering::Relaxed);
                let mg0 = prev_mon_gain;
                let mg1 = if p.monitor_gain.is_finite() {
                    p.monitor_gain.clamp(0.0, 2.5)
                } else {
                    1.0
                };
                prev_mon_gain = mg1;
                if mon_on {
                    for i in 0..FRAME {
                        let mg = mg0 + (mg1 - mg0) * (i as f32 * inv_frame);
                        mon_frame[i] = soft_headroom_guard(out_frame[i] * mg);
                    }
                } else {
                    mon_frame.fill(0.0);
                }
                chime.mix_into(&mut mon_frame);
                if mon_on || mon_frame.iter().any(|&v| v.abs() > 1e-6) {
                    if let Ok(mut guard) = mon_slot.try_lock() {
                        if let Some(prod) = guard.as_mut() {
                            if prod.occupied_len() < FRAME * 4 {
                                let _ = prod.push_slice(&mon_frame);
                            }
                        }
                    }
                }

                // 11. Zero-spam real-time DSP load & XRun health aggregation
                let frame_us = t_frame.elapsed().as_micros() as f32;
                smooth_dsp_us = if smooth_dsp_us == 0.0 {
                    frame_us
                } else {
                    smooth_dsp_us * 0.92 + frame_us * 0.08
                };
                live.dsp_time_us
                    .store(smooth_dsp_us as u32, Ordering::Relaxed);
                if frame_us > 8_000.0 {
                    slow_frames += 1;
                }
                if last_health_check.elapsed() >= Duration::from_secs(5) {
                    let cur_xruns = live.xrun_count.load(Ordering::Relaxed);
                    let delta_x = cur_xruns.saturating_sub(last_xruns_logged);
                    if delta_x > 0 {
                        logger::warn(
                            "AUDIO",
                            format!("{delta_x} buffer underrun/overrun(s) in last 5s (total: {cur_xruns})"),
                        );
                        last_xruns_logged = cur_xruns;
                    }
                    if slow_frames > 0 {
                        logger::warn(
                            "DSP",
                            format!(
                                "High CPU load: avg {:.2} ms / 10 ms ({slow_frames} slow frames in last 5s)",
                                smooth_dsp_us / 1000.0
                            ),
                        );
                        slow_frames = 0;
                    }
                    last_health_check = Instant::now();
                }
            }
        }));
    }

    pub fn stop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        self.stop_playback();
        self.in_stream = None;
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        *self.out_prod_slot.lock().unwrap() = None;
        *self.mon_prod_slot.lock().unwrap() = None;
        self.out_stream = None;
        self.mon_stream = None;
        self.live
            .level_db_bits
            .store(DB_MIN.to_bits(), Ordering::Relaxed);
        self.live.gate_open.store(false, Ordering::Relaxed);
    }

    pub fn start_recording(&self) {
        logger::info("USER", "Started 8s before/after recording");
        self.live.rec_samples_raw.lock().unwrap().clear();
        self.live.rec_samples_proc.lock().unwrap().clear();
        self.live.rec_active.store(true, Ordering::SeqCst);
    }

    pub fn finish_recording(&self, path_raw: &Path, path_proc: &Path) -> bool {
        self.live.rec_active.store(false, Ordering::SeqCst);
        let raw = std::mem::take(&mut *self.live.rec_samples_raw.lock().unwrap());
        let proc_s = std::mem::take(&mut *self.live.rec_samples_proc.lock().unwrap());
        if raw.is_empty() {
            logger::warn("USER", "Recording finished with 0 samples");
            return false;
        }
        let r1 = write_wav(path_raw, &raw);
        let r2 = write_wav(path_proc, &proc_s);
        let saved_ok = r1.is_ok() && r2.is_ok();
        if let Err(e) = r1 {
            logger::error(
                "USER",
                format!("Failed to save raw WAV to {}: {e}", path_raw.display()),
            );
        }
        if let Err(e) = r2 {
            logger::error(
                "USER",
                format!(
                    "Failed to save processed WAV to {}: {e}",
                    path_proc.display()
                ),
            );
        }
        if saved_ok {
            logger::info(
                "USER",
                format!(
                    "Saved {:.1}s recording -> {}, {}",
                    raw.len() as f32 / SR as f32,
                    path_raw.display(),
                    path_proc.display()
                ),
            );
        }
        *self.live.last_raw.lock().unwrap() = raw;
        *self.live.last_proc.lock().unwrap() = proc_s;
        saved_ok
    }

    pub fn has_recording(&self) -> bool {
        !self.live.last_raw.lock().unwrap().is_empty()
    }

    pub fn is_playing(&self) -> bool {
        self.play_active.load(Ordering::Relaxed)
    }

    pub fn play_recording(&mut self, processed: bool) {
        self.stop_playback();
        let samples = if processed {
            self.live.last_proc.lock().unwrap().clone()
        } else {
            self.live.last_raw.lock().unwrap().clone()
        };
        if samples.is_empty() {
            return;
        }
        let gain = self.params.lock().map(|p| p.monitor_gain).unwrap_or(1.0);
        self.play_stream = backend::open_playback_stream(
            &self.last_monitor_name,
            samples,
            gain,
            Arc::clone(&self.play_active),
        );
    }

    pub fn stop_playback(&mut self) {
        self.play_active.store(false, Ordering::SeqCst);
        self.play_stream = None;
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn write_wav(path: &Path, samples: &[f32]) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        writer.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)?;
    }
    writer.finalize()
}

/// Self-test verifying DeepFilterNet3, RNNoise, Spectral, HPF, and Compressor work cleanly.
pub fn run_selftest() -> Result<String, String> {
    let t0 = Instant::now();
    let input = [0.01f32; FRAME];
    let mut output = [0.0f32; FRAME];

    #[cfg(feature = "deepfilter")]
    let p_df = {
        let mut df = Denoiser::create(DenoiserKind::DeepFilterNet3)?;
        df.process(&input, &mut output)
    };
    #[cfg(not(feature = "deepfilter"))]
    let p_df: Option<f32> = None;

    let mut rn = Denoiser::create(DenoiserKind::RnNoise)?;
    let p_rn = rn.process(&input, &mut output);

    let mut sp = Denoiser::create(DenoiserKind::SpectralSoft)?;
    sp.process(&input, &mut output);

    let mut dc = DcBlocker::new();
    dc.process_in_place(&mut output);

    let mut hpf = HighPassFilter::new(80.0);
    hpf.process_in_place(&mut output);

    let mut comp = VoiceCompressor::new();
    comp.process_in_place(&mut output, true);

    let mut limiter = PeakLimiter::new();
    limiter.process_in_place(&mut output);

    Ok(format!(
        "ClearWave SELFTEST OK in {:.1} ms | DeepFilterNet3 prob={:?} | RNNoise prob={:?}",
        t0.elapsed().as_secs_f32() * 1000.0,
        p_df,
        p_rn
    ))
}
