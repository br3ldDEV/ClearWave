use crate::config::{AppConfig, DenoiserKind, InputChannelMode, TalkMode, VoiceChangerPreset};
use crate::dsp::{
    rms_db, soft_headroom_guard, ChimeSynth, DcBlocker, DeEsser, Denoiser, EchoCanceller,
    FeedbackDetector, HighPassFilter, PeakLimiter, SampleDelayLine, SpectralDereverb,
    VoiceChanger, VoiceCompressor, VoiceEq, DB_MIN, FRAME, SR,
};
use crate::logger;
use ringbuf::traits::*;
use ringbuf::HeapRb;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[path = "audio_linux.rs"]
mod backend;

#[cfg(not(target_os = "linux"))]
mod backend {
    use crate::config::InputChannelMode;
    use crate::dsp::{CubicResampler, StereoDownmixer, FRAME, SR};
    use crate::logger;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig, SupportedBufferSize};
    use ringbuf::traits::*;
    use ringbuf::{HeapCons, HeapProd, HeapRb};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
    use std::sync::Arc;

    pub type InputHandle = Stream;
    pub type OutputHandle = Stream;
    pub type PlaybackHandle = Stream;
    pub type LoopbackHandle = Stream;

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
                return devs.find(|d| d.name().ok().as_deref() == Some(name));
            }
            return None;
        }
        host.default_input_device()
    }

    fn find_output_device(name: &str) -> Option<Device> {
        let host = cpal::default_host();
        if !name.is_empty() {
            if let Ok(mut devs) = host.output_devices() {
                return devs.find(|d| d.name().ok().as_deref() == Some(name));
            }
            return None;
        }
        host.default_output_device()
    }

    fn pick_low_latency_buffer(
        supported: SupportedBufferSize,
        sr: u32,
        low_latency: bool,
    ) -> BufferSize {
        if !low_latency {
            return BufferSize::Default;
        }
        match supported {
            SupportedBufferSize::Range { min, max } => {
                // Target ~10 ms hardware period clamped to driver's supported range
                let target = (sr / 100).max(128).clamp(min, max);
                BufferSize::Fixed(target)
            }
            SupportedBufferSize::Unknown => BufferSize::Default,
        }
    }

    fn pick_input_config(
        dev: &Device,
        low_latency: bool,
    ) -> Result<(StreamConfig, SampleFormat), String> {
        let def = dev
            .default_input_config()
            .map_err(|e| format!("Input config error: {e}"))?;
        let fmt = def.sample_format();
        let buf = pick_low_latency_buffer(*def.buffer_size(), def.sample_rate().0, low_latency);
        let cfg = StreamConfig {
            channels: def.channels(),
            sample_rate: def.sample_rate(),
            buffer_size: buf,
        };
        Ok((cfg, fmt))
    }

    fn pick_output_config(
        dev: &Device,
        low_latency: bool,
    ) -> Result<(StreamConfig, SampleFormat), String> {
        let def = dev
            .default_output_config()
            .map_err(|e| format!("Output config error: {e}"))?;
        let fmt = def.sample_format();
        let buf = pick_low_latency_buffer(*def.buffer_size(), def.sample_rate().0, low_latency);
        let cfg = StreamConfig {
            channels: def.channels(),
            sample_rate: def.sample_rate(),
            buffer_size: buf,
        };
        Ok((cfg, fmt))
    }

    fn build_output_for_cfg(
        dev: &Device,
        cfg: &StreamConfig,
        fmt: SampleFormat,
        prime_blocks: usize,
        xrun_counter: Option<Arc<AtomicU32>>,
        stream_err: Option<Arc<AtomicBool>>,
    ) -> Result<(Stream, HeapProd<f32>), String> {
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

        let mut mono_buf = Vec::<f32>::with_capacity(FRAME);
        let err_fn = move |err| {
            logger::error("AUDIO", format!("Output stream error: {err}"));
            if let Some(flag) = &stream_err {
                flag.store(true, Ordering::Relaxed);
            }
        };

        let stream = match fmt {
            SampleFormat::F32 => dev.build_output_stream(
                cfg,
                move |data: &mut [f32], _| {
                    for chunk in data.chunks_mut(FRAME * ch) {
                        let frames = chunk.len() / ch;
                        fill_mono(frames, &mut mono_buf);
                        for (i, frame) in chunk.chunks_exact_mut(ch).enumerate() {
                            let s = mono_buf[i];
                            for slot in frame.iter_mut() {
                                *slot = s;
                            }
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_output_stream(
                cfg,
                move |data: &mut [i16], _| {
                    for chunk in data.chunks_mut(FRAME * ch) {
                        let frames = chunk.len() / ch;
                        fill_mono(frames, &mut mono_buf);
                        for (i, frame) in chunk.chunks_exact_mut(ch).enumerate() {
                            let s = (mono_buf[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                            for slot in frame.iter_mut() {
                                *slot = s;
                            }
                        }
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => dev.build_output_stream(
                cfg,
                move |data: &mut [u16], _| {
                    for chunk in data.chunks_mut(FRAME * ch) {
                        let frames = chunk.len() / ch;
                        fill_mono(frames, &mut mono_buf);
                        for (i, frame) in chunk.chunks_exact_mut(ch).enumerate() {
                            let s = ((mono_buf[i].clamp(-1.0, 1.0) * 32767.0) + 32768.0)
                                .clamp(0.0, 65535.0) as u16;
                            for slot in frame.iter_mut() {
                                *slot = s;
                            }
                        }
                    }
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported output sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open output stream: {e}"))?;

        Ok((stream, prod))
    }

    pub fn open_output_sink(
        name: &str,
        _stream_desc: &str,
        prime_blocks: usize,
        low_latency_buf: bool,
        xrun_counter: Option<Arc<AtomicU32>>,
        stream_err: Option<Arc<AtomicBool>>,
    ) -> Result<(OutputHandle, HeapProd<f32>, u32), String> {
        let Some(dev) = find_output_device(name) else {
            return Err(format!("Output device not found: '{name}'"));
        };
        let (mut cfg, fmt) = pick_output_config(&dev, low_latency_buf)?;
        let out_sr = cfg.sample_rate.0;

        let (stream, prod) = match build_output_for_cfg(
            &dev,
            &cfg,
            fmt,
            prime_blocks,
            xrun_counter.clone(),
            stream_err.clone(),
        ) {
            Ok(v) => v,
            Err(_) if !matches!(cfg.buffer_size, BufferSize::Default) => {
                // Safe fallback if driver rejects fixed low-latency WASAPI buffer
                cfg.buffer_size = BufferSize::Default;
                build_output_for_cfg(&dev, &cfg, fmt, prime_blocks, xrun_counter, stream_err)?
            }
            Err(e) => return Err(e),
        };

        stream
            .play()
            .map_err(|e| format!("Failed to start output stream: {e}"))?;

        logger::info(
            "AUDIO",
            format!(
                "Output opened: '{name}' ({out_sr} Hz, {}ch, {fmt:?}, buf={:?}, prime={prime_blocks})",
                cfg.channels, cfg.buffer_size
            ),
        );
        Ok((stream, prod, out_sr))
    }

    fn build_input_for_cfg(
        in_dev: &Device,
        in_cfg: &StreamConfig,
        in_fmt: SampleFormat,
        channel_mode: Arc<AtomicU8>,
        stream_err: Arc<AtomicBool>,
    ) -> Result<(Stream, HeapCons<f32>), String> {
        let in_ch = in_cfg.channels.max(1) as usize;
        let in_sr = in_cfg.sample_rate.0;
        let rb = HeapRb::<f32>::new(FRAME * 24);
        let (mut in_prod, in_cons) = rb.split();

        let mut in_resampler = CubicResampler::new(in_sr, SR);
        let mut downmixer = StereoDownmixer::new();
        let mut mono_tmp = Vec::<f32>::with_capacity(FRAME);
        let mut resamp_tmp = Vec::<f32>::with_capacity(FRAME * 4);
        let err_fn = move |err| {
            logger::error("AUDIO", format!("Input stream error: {err}"));
            stream_err.store(true, Ordering::Relaxed);
        };

        let in_stream = match in_fmt {
            SampleFormat::F32 => in_dev.build_input_stream(
                in_cfg,
                move |data: &[f32], _| {
                    downmixer
                        .set_mode(InputChannelMode::from_u8(channel_mode.load(Ordering::Relaxed)));
                    for chunk in data.chunks(FRAME * in_ch) {
                        downmixer.downmix_f32(chunk, in_ch, &mut mono_tmp);
                        in_resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = in_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => in_dev.build_input_stream(
                in_cfg,
                move |data: &[i16], _| {
                    downmixer
                        .set_mode(InputChannelMode::from_u8(channel_mode.load(Ordering::Relaxed)));
                    for chunk in data.chunks(FRAME * in_ch) {
                        downmixer.downmix_i16(chunk, in_ch, &mut mono_tmp);
                        in_resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = in_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => in_dev.build_input_stream(
                in_cfg,
                move |data: &[u16], _| {
                    downmixer
                        .set_mode(InputChannelMode::from_u8(channel_mode.load(Ordering::Relaxed)));
                    for chunk in data.chunks(FRAME * in_ch) {
                        downmixer.downmix_u16(chunk, in_ch, &mut mono_tmp);
                        in_resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = in_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported input sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open microphone: {e}"))?;

        Ok((in_stream, in_cons))
    }

    pub fn open_input_stream(
        mic_name: &str,
        ultra_low: bool,
        low_latency_buf: bool,
        channel_mode: Arc<AtomicU8>,
        stream_err: Arc<AtomicBool>,
    ) -> Result<(InputHandle, HeapCons<f32>, u32), String> {
        let Some(in_dev) = find_input_device(mic_name) else {
            return Err("No input microphone found".to_string());
        };
        let (mut in_cfg, in_fmt) = pick_input_config(&in_dev, low_latency_buf)?;
        let in_sr = in_cfg.sample_rate.0;

        // Try Fixed low-latency buffer directly; only fall back to Default if the driver rejects it
        let (in_stream, in_cons) = match build_input_for_cfg(
            &in_dev,
            &in_cfg,
            in_fmt,
            Arc::clone(&channel_mode),
            Arc::clone(&stream_err),
        ) {
            Ok(v) => v,
            Err(_) if !matches!(in_cfg.buffer_size, BufferSize::Default) => {
                in_cfg.buffer_size = BufferSize::Default;
                build_input_for_cfg(&in_dev, &in_cfg, in_fmt, channel_mode, stream_err)?
            }
            Err(e) => return Err(e),
        };

        logger::info(
            "AUDIO",
            format!(
                "Input opened: '{}' ({in_sr} Hz, {}ch, {in_fmt:?}, buf={:?}, mode={})",
                in_dev.name().unwrap_or_else(|_| mic_name.to_string()),
                in_cfg.channels,
                in_cfg.buffer_size,
                if ultra_low { "Ultra-Low" } else { "Balanced" }
            ),
        );

        in_stream
            .play()
            .map_err(|e| format!("Failed to start microphone: {e}"))?;

        Ok((in_stream, in_cons, in_sr))
    }

    /// Opens WASAPI system loopback capture on the selected speaker/monitor output device
    /// to supply a far-end reference signal for Acoustic Echo Cancellation (AEC).
    pub fn open_loopback_stream(
        monitor_name: &str,
        mut far_prod: HeapProd<f32>,
    ) -> Result<LoopbackHandle, String> {
        let Some(dev) = find_output_device(monitor_name) else {
            return Err(format!("AEC reference device not found: '{monitor_name}'"));
        };
        let (cfg, fmt) = pick_output_config(&dev, false)?;
        let ch = cfg.channels.max(1) as usize;
        let sr = cfg.sample_rate.0;

        let mut resampler = CubicResampler::new(sr, SR);
        let mut mono_tmp = Vec::<f32>::with_capacity(FRAME);
        let mut resamp_tmp = Vec::<f32>::with_capacity(FRAME * 4);
        let err_fn = |err| logger::warn("AUDIO", format!("AEC loopback stream error: {err}"));

        // In cpal WASAPI, calling `build_input_stream` on an output device captures loopback audio!
        let stream = match fmt {
            SampleFormat::F32 => dev.build_input_stream(
                &cfg,
                move |data: &[f32], _| {
                    for chunk in data.chunks(FRAME * ch) {
                        mono_tmp.clear();
                        for frame in chunk.chunks_exact(ch) {
                            let sum: f32 = frame.iter().copied().sum();
                            mono_tmp.push(sum / ch as f32);
                        }
                        resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = far_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_input_stream(
                &cfg,
                move |data: &[i16], _| {
                    for chunk in data.chunks(FRAME * ch) {
                        mono_tmp.clear();
                        for frame in chunk.chunks_exact(ch) {
                            let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                            mono_tmp.push(sum / ch as f32);
                        }
                        resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = far_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => dev.build_input_stream(
                &cfg,
                move |data: &[u16], _| {
                    for chunk in data.chunks(FRAME * ch) {
                        mono_tmp.clear();
                        for frame in chunk.chunks_exact(ch) {
                            let sum: f32 = frame
                                .iter()
                                .map(|&s| (s as f32 / 65535.0) * 2.0 - 1.0)
                                .sum();
                            mono_tmp.push(sum / ch as f32);
                        }
                        resampler.process(&mono_tmp, &mut resamp_tmp);
                        let _ = far_prod.push_slice(&resamp_tmp);
                    }
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported AEC loopback format: {other:?}")),
        }
        .map_err(|e| format!("Failed to open WASAPI loopback for AEC: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start AEC loopback: {e}"))?;

        logger::info(
            "AUDIO",
            format!("AEC loopback opened: '{monitor_name}' ({sr} Hz, {ch}ch)"),
        );
        Ok(stream)
    }

    pub fn open_playback_stream(
        mon_name: &str,
        samples: Vec<f32>,
        gain: f32,
        play_active: Arc<AtomicBool>,
    ) -> Option<PlaybackHandle> {
        let dev = find_output_device(mon_name)?;
        let (cfg, fmt) = pick_output_config(&dev, false).ok()?;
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
                            let v = (((converted[pos] * gain).clamp(-1.0, 1.0) * 32767.0)
                                + 32768.0)
                                .clamp(0.0, 65535.0) as u16;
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
            _ => {
                play_active.store(false, Ordering::Relaxed);
                return None;
            }
        }
        .ok()?;

        if stream.play().is_err() {
            play_active.store(false, Ordering::Relaxed);
            return None;
        }
        Some(stream)
    }
}

pub use backend::{
    audio_server_label, cleanup_platform_audio, default_input_name, default_output_name,
    ensure_virtual_device, find_virtual_cable, has_virtual_cable, init_platform_audio,
    is_virtual_device_name, list_input_devices, list_output_devices,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackRisk {
    VirtualCableLoop,
    OutputEqualsMonitor,
}

/// Returns `true` if the given input device name is a virtual loopback / mix endpoint
/// rather than a physical microphone.
pub fn is_loopback_input_name(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("cable output")
        || l.contains("vb-audio")
        || l.contains("voicemeeter out")
        || l.contains("clearwave virtual mic")
        || l.contains("stereo mix")
        || l.contains("стерео микшер")
        || l.contains("what u hear")
        || l.contains("loopback")
}

/// Checks if the selected input/output/monitor routing creates an acoustic or virtual feedback loop.
pub fn detect_routing_feedback(mic: &str, output: &str, monitor: &str) -> Option<FeedbackRisk> {
    let mic_is_loopback = is_loopback_input_name(mic);

    let out_active = !output.is_empty() && output != "__none__";
    if out_active && mic_is_loopback && is_virtual_device_name(output) {
        return Some(FeedbackRisk::VirtualCableLoop);
    }
    if out_active && !monitor.is_empty() && output == monitor && !is_virtual_device_name(output) {
        return Some(FeedbackRisk::OutputEqualsMonitor);
    }
    None
}

#[derive(Clone)]
pub struct AudioParams {
    pub denoise: bool,
    pub denoiser: DenoiserKind,
    pub denoise_mix: f32,
    pub hpf_enabled: bool,
    pub hpf_cutoff: f32,
    pub compressor_enabled: bool,
    pub eq_enabled: bool,
    pub eq_low_db: f32,
    pub eq_mid_db: f32,
    pub eq_high_db: f32,
    pub deesser_enabled: bool,
    pub deesser_amount: f32,
    pub dereverb: f32,
    pub aec_enabled: bool,
    pub aec_strength: f32,
    pub voice_changer_enabled: bool,
    pub voice_changer_preset: VoiceChangerPreset,
    pub voice_changer_pitch: f32,
    pub voice_changer_formant: f32,
    pub voice_changer_mix: f32,
    pub phase_invert: bool,
    pub auto_gate: bool,
    pub threshold_db: f32,
    pub hold_ms: u32,
    pub release_ms: u32,
    pub ultra_low_latency: bool,
    pub wasapi_low_latency: bool,
    pub feedback_auto_mute: bool,
    pub mic_gain: f32,
    pub monitor_gain: f32,
    pub mute_beep: bool,
    pub talk_mode: TalkMode,
    pub ptt_release_delay_ms: u32,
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
            eq_enabled: c.eq_enabled,
            eq_low_db: c.eq_low_db,
            eq_mid_db: c.eq_mid_db,
            eq_high_db: c.eq_high_db,
            deesser_enabled: c.deesser_enabled,
            deesser_amount: c.deesser_amount,
            dereverb: c.dereverb,
            aec_enabled: c.aec_enabled,
            aec_strength: c.aec_strength,
            voice_changer_enabled: c.voice_changer_enabled,
            voice_changer_preset: c.voice_changer_preset,
            voice_changer_pitch: c.voice_changer_pitch,
            voice_changer_formant: c.voice_changer_formant,
            voice_changer_mix: c.voice_changer_mix,
            phase_invert: c.phase_invert,
            auto_gate: c.auto_gate,
            threshold_db: c.threshold_db,
            hold_ms: c.hold_ms,
            release_ms: c.release_ms,
            ultra_low_latency: c.ultra_low_latency,
            wasapi_low_latency: c.wasapi_low_latency,
            feedback_auto_mute: c.feedback_auto_mute,
            mic_gain: c.mic_gain,
            monitor_gain: c.monitor_gain,
            mute_beep: c.mute_beep,
            talk_mode: c.talk_mode,
            ptt_release_delay_ms: c.ptt_release_delay_ms,
        }
    }
}

fn estimate_latency_ms(
    denoiser: DenoiserKind,
    dereverb: f32,
    voice_changer_enabled: bool,
    voice_changer_mix: f32,
    ultra_low_latency: bool,
    wasapi_low_latency: bool,
) -> f32 {
    let io_ms = if wasapi_low_latency { 10.0 } else { 15.0 };
    let denoiser_ms = match denoiser {
        DenoiserKind::DeepFilterNet3 => 30.0,
        DenoiserKind::RnNoise | DenoiserKind::SpectralSoft | DenoiserKind::SpectralStrong => 10.0,
    };
    let dereverb_ms = if dereverb > 0.01 { 10.0 } else { 0.0 };
    let vc_ms = if voice_changer_enabled && voice_changer_mix >= 0.005 {
        5.0
    } else {
        0.0
    };
    let lookahead_ms = if ultra_low_latency { 0.0 } else { 10.0 };
    let prime_blocks = if ultra_low_latency { 1 } else { 2 };
    io_ms + denoiser_ms + dereverb_ms + vc_ms + lookahead_ms + (prime_blocks as f32 * 10.0)
}

pub struct LiveState {
    pub level_db_bits: AtomicU32,
    pub raw_level_db_bits: AtomicU32,
    pub nr_db_bits: AtomicU32,
    pub comp_gr_db_bits: AtomicU32,
    pub deesser_gr_db_bits: AtomicU32,
    pub aec_erle_db_bits: AtomicU32,
    pub aec_active: AtomicBool,
    pub limiter_active: AtomicBool,
    pub feedback_detected: AtomicBool,
    pub stream_error_flag: Arc<AtomicBool>,
    pub channel_mode_atomic: Arc<AtomicU8>,
    pub gate_open: AtomicBool,
    pub muted: AtomicBool,
    pub effective_muted: AtomicBool,
    pub ptt_held: Arc<AtomicBool>,
    pub ptt_open: AtomicBool,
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
    pub fn new(initial_engine: DenoiserKind, initial_ch_mode: InputChannelMode) -> Self {
        Self {
            level_db_bits: AtomicU32::new(DB_MIN.to_bits()),
            raw_level_db_bits: AtomicU32::new(DB_MIN.to_bits()),
            nr_db_bits: AtomicU32::new(0.0f32.to_bits()),
            comp_gr_db_bits: AtomicU32::new(0.0f32.to_bits()),
            deesser_gr_db_bits: AtomicU32::new(0.0f32.to_bits()),
            aec_erle_db_bits: AtomicU32::new(0.0f32.to_bits()),
            aec_active: AtomicBool::new(false),
            limiter_active: AtomicBool::new(false),
            feedback_detected: AtomicBool::new(false),
            stream_error_flag: Arc::new(AtomicBool::new(false)),
            channel_mode_atomic: Arc::new(AtomicU8::new(initial_ch_mode.to_u8())),
            gate_open: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            effective_muted: AtomicBool::new(false),
            ptt_held: Arc::new(AtomicBool::new(false)),
            ptt_open: AtomicBool::new(false),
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

    pub fn raw_level_db(&self) -> f32 {
        f32::from_bits(self.raw_level_db_bits.load(Ordering::Relaxed))
    }

    pub fn nr_db(&self) -> f32 {
        f32::from_bits(self.nr_db_bits.load(Ordering::Relaxed))
    }

    pub fn comp_gr_db(&self) -> f32 {
        f32::from_bits(self.comp_gr_db_bits.load(Ordering::Relaxed))
    }

    pub fn deesser_gr_db(&self) -> f32 {
        f32::from_bits(self.deesser_gr_db_bits.load(Ordering::Relaxed))
    }

    pub fn aec_erle_db(&self) -> f32 {
        f32::from_bits(self.aec_erle_db_bits.load(Ordering::Relaxed))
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

/// Keep the denoiser idle during bypass, then discard its buffered output
/// until it contains only frames captured since resuming.
struct WetMix {
    previous: f32,
    warmup_samples: usize,
}

impl WetMix {
    fn new(previous: f32) -> Self {
        Self { previous, warmup_samples: 0 }
    }

    fn process(
        &mut self,
        denoiser: &mut Denoiser,
        input: &[f32; FRAME],
        dry: &[f32; FRAME],
        output: &mut [f32; FRAME],
        target: f32,
    ) -> Option<f32> {
        let start = self.previous;
        if start <= 0.001 && target <= 0.001 {
            self.warmup_samples = denoiser.delay_samples();
            output.copy_from_slice(dry);
            return None;
        }
        let prob = denoiser.process(input, output);
        if self.warmup_samples > 0 {
            self.warmup_samples = self.warmup_samples.saturating_sub(FRAME);
            output.copy_from_slice(dry);
            return None;
        }
        self.previous = target;
        if start < 0.999 || target < 0.999 {
            for i in 0..FRAME {
                let mix = start + (target - start) * (i as f32 / FRAME as f32);
                output[i] = output[i] * mix + dry[i] * (1.0 - mix);
            }
        }
        prob
    }
}

pub struct AudioEngine {
    pub params: Arc<Mutex<AudioParams>>,
    pub live: Arc<LiveState>,
    alive: Arc<AtomicBool>,
    in_stream: Option<backend::InputHandle>,
    out_stream: Option<backend::OutputHandle>,
    mon_stream: Option<backend::OutputHandle>,
    loopback_stream: Option<backend::LoopbackHandle>,
    play_stream: Option<backend::PlaybackHandle>,
    play_active: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    last_monitor_name: String,
    out_prod_slot: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>,
    mon_prod_slot: Arc<Mutex<Option<ringbuf::HeapProd<f32>>>>,
    window_wake: Arc<Mutex<Option<crate::platform::WindowWake>>>,
}

impl AudioEngine {
    pub fn new(cfg: &AppConfig) -> Self {
        Self {
            params: Arc::new(Mutex::new(AudioParams::from(cfg))),
            live: Arc::new(LiveState::new(cfg.denoiser, cfg.input_channel_mode)),
            alive: Arc::new(AtomicBool::new(false)),
            in_stream: None,
            out_stream: None,
            mon_stream: None,
            loopback_stream: None,
            play_stream: None,
            play_active: Arc::new(AtomicBool::new(false)),
            worker: None,
            last_monitor_name: String::new(),
            out_prod_slot: Arc::new(Mutex::new(None)),
            mon_prod_slot: Arc::new(Mutex::new(None)),
            window_wake: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_window_wake(&mut self, wake: crate::platform::WindowWake) {
        if let Ok(mut guard) = self.window_wake.lock() {
            *guard = Some(wake);
        }
    }

    pub fn update_params(&self, cfg: &AppConfig) {
        self.live
            .channel_mode_atomic
            .store(cfg.input_channel_mode.to_u8(), Ordering::Relaxed);
        if let Ok(mut p) = self.params.lock() {
            *p = AudioParams::from(cfg);
        }
        let est_ms = estimate_latency_ms(
            cfg.denoiser,
            cfg.dereverb,
            cfg.voice_changer_enabled,
            cfg.voice_changer_mix,
            cfg.ultra_low_latency,
            cfg.wasapi_low_latency,
        );
        self.live
            .latency_ms_bits
            .store(est_ms.to_bits(), Ordering::Relaxed);
    }

    pub fn start(&mut self, mic_name: &str, out_name: Option<&str>, mon_name: &str) {
        self.stop();
        self.last_monitor_name = mon_name.to_string();
        self.live.stream_error_flag.store(false, Ordering::Relaxed);
        self.live.feedback_detected.store(false, Ordering::Relaxed);
        self.live.aec_active.store(false, Ordering::Relaxed);
        if let Ok(mut e) = self.live.error.lock() {
            e.clear();
        }

        let (
            ultra_low,
            low_lat_buf,
            aec_enabled,
            fb_auto_mute,
            denoiser_kind,
            dereverb_amt,
            vc_enabled,
            vc_mix,
        ) = self
            .params
            .lock()
            .map(|p| {
                (
                    p.ultra_low_latency,
                    p.wasapi_low_latency,
                    p.aec_enabled,
                    p.feedback_auto_mute,
                    p.denoiser,
                    p.dereverb,
                    p.voice_changer_enabled,
                    p.voice_changer_mix,
                )
            })
            .unwrap_or((
                true,
                true,
                false,
                true,
                DenoiserKind::DeepFilterNet3,
                0.0,
                false,
                0.0,
            ));
        let prime_blocks = if ultra_low { 1 } else { 2 };

        // Feedback Loop Guard: refuse dangerous virtual-cable loop before opening streams
        let routing_risk = detect_routing_feedback(mic_name, out_name.unwrap_or(""), mon_name);
        let safe_out_name = if routing_risk == Some(FeedbackRisk::VirtualCableLoop) {
            logger::warn(
                "AUDIO",
                format!(
                    "Feedback Loop Guard blocked virtual cable loop: mic='{mic_name}' -> out='{}'",
                    out_name.unwrap_or("")
                ),
            );
            if fb_auto_mute {
                self.live.set_muted(true, false);
            }
            None
        } else {
            out_name
        };

        // Optional primary virtual-cable / virtual-mic output
        self.live.xrun_count.store(0, Ordering::Relaxed);
        self.live.out_sample_rate.store(SR, Ordering::Relaxed);
        if let Some(name) = safe_out_name {
            match backend::open_output_sink(
                name,
                "Virtual Mic Output",
                prime_blocks,
                low_lat_buf,
                Some(Arc::clone(&self.live.xrun_count)),
                Some(Arc::clone(&self.live.stream_error_flag)),
            ) {
                Ok((stream, prod, sr)) => {
                    self.live.out_sample_rate.store(sr, Ordering::Relaxed);
                    self.out_stream = Some(stream);
                    *self.out_prod_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(prod);
                }
                Err(err) => {
                    logger::error("AUDIO", format!("Output '{name}' failed: {err}"));
                    *self.live.error.lock().unwrap_or_else(|e| e.into_inner()) = err;
                }
            }
        } else {
            logger::info("AUDIO", "Output disabled (test-only mode)");
        }

        // Open monitor stream immediately (low-latency 1-block prime) so mute chime & mic test work instantly
        if !mon_name.is_empty() {
            match backend::open_output_sink(
                mon_name,
                "Monitor Output",
                1,
                low_lat_buf,
                None,
                None,
            ) {
                Ok((stream, prod, sr)) => {
                    logger::debug("AUDIO", format!("Monitor opened: '{mon_name}' ({sr} Hz)"));
                    self.mon_stream = Some(stream);
                    *self.mon_prod_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(prod);
                }
                Err(err) => {
                    logger::warn("AUDIO", format!("Monitor '{mon_name}' failed: {err}"));
                }
            }
        }

        // Optional AEC far-end system playback loopback reference
        let far_rb = HeapRb::<f32>::new(FRAME * 16);
        let (far_prod, mut far_cons) = far_rb.split();
        if aec_enabled && !mon_name.is_empty() {
            match backend::open_loopback_stream(mon_name, far_prod) {
                Ok(stream) => {
                    self.loopback_stream = Some(stream);
                    self.live.aec_active.store(true, Ordering::Relaxed);
                }
                Err(err) => {
                    logger::warn("AUDIO", format!("AEC loopback unavailable: {err}"));
                }
            }
        }

        let (in_stream, mut in_cons, in_sr) = match backend::open_input_stream(
            mic_name,
            ultra_low,
            low_lat_buf,
            Arc::clone(&self.live.channel_mode_atomic),
            Arc::clone(&self.live.stream_error_flag),
        ) {
            Ok(v) => v,
            Err(err) => {
                logger::error("AUDIO", &err);
                self.stop();
                *self.live.error.lock().unwrap_or_else(|e| e.into_inner()) = err;
                return;
            }
        };
        self.live.in_sample_rate.store(in_sr, Ordering::Relaxed);
        self.in_stream = Some(in_stream);

        let est_ms = estimate_latency_ms(
            denoiser_kind,
            dereverb_amt,
            vc_enabled,
            vc_mix,
            ultra_low,
            low_lat_buf,
        );
        self.live
            .latency_ms_bits
            .store(est_ms.to_bits(), Ordering::Relaxed);

        self.alive.store(true, Ordering::SeqCst);
        let alive = Arc::clone(&self.alive);
        let params = Arc::clone(&self.params);
        let live = Arc::clone(&self.live);
        let out_slot = Arc::clone(&self.out_prod_slot);
        let mon_slot = Arc::clone(&self.mon_prod_slot);
        let window_wake = Arc::clone(&self.window_wake);

        self.worker = Some(thread::spawn(move || {
            crate::platform::boost_audio_thread_priority();

            let init_kind = params
                .lock()
                .map(|p| p.denoiser)
                .unwrap_or(DenoiserKind::DeepFilterNet3);
            let mut active_kind = init_kind;
            let mut failed_kind: Option<DenoiserKind> = None;
            let mut dsp_err_active = false;
            let t_init = Instant::now();
            let mut denoiser = match Denoiser::create(init_kind) {
                Ok(d) => {
                    logger::info(
                        "DSP",
                        format!(
                            "Initialized {} in {:.1} ms (delay={} samples)",
                            init_kind.label(),
                            t_init.elapsed().as_secs_f32() * 1000.0,
                            d.delay_samples()
                        ),
                    );
                    d
                }
                Err(err) => {
                    logger::error(
                        "DSP",
                        format!(
                            "Failed to init {}: {err} -> fallback to RNNoise",
                            init_kind.label()
                        ),
                    );
                    *live.error.lock().unwrap_or_else(|e| e.into_inner()) =
                        format!("Denoiser fallback: {err}");
                    dsp_err_active = true;
                    active_kind = DenoiserKind::RnNoise;
                    Denoiser::create(DenoiserKind::RnNoise)
                        .unwrap_or_else(|_| Denoiser::create(DenoiserKind::SpectralSoft).unwrap())
                }
            };
            *live.active_engine.lock().unwrap_or_else(|e| e.into_inner()) = active_kind;

            // Sample-accurate delay lines for Latency-Aligned Dry/Wet & Before/After WAV sync
            let mut dry_delay = SampleDelayLine::new(denoiser.delay_samples());
            let mut raw_delay = SampleDelayLine::new(denoiser.delay_samples());

            let mut dc_block = DcBlocker::new();
            let mut aec = EchoCanceller::new();
            let mut fb_det = FeedbackDetector::new();
            let mut hpf = HighPassFilter::new(80.0);
            let mut dereverb = SpectralDereverb::new();
            let mut voice_changer = VoiceChanger::new();
            let mut eq = VoiceEq::new();
            let mut deesser = DeEsser::new();
            let mut comp = VoiceCompressor::new();
            let mut limiter = PeakLimiter::new();
            let mut chime = ChimeSynth::new();

            let mut raw_frame = [0.0f32; FRAME];
            let mut far_frame = [0.0f32; FRAME];
            let mut aec_frame = [0.0f32; FRAME];
            let mut clean_frame = [0.0f32; FRAME];
            let mut aligned_dry = [0.0f32; FRAME];
            let mut aligned_raw = [0.0f32; FRAME];
            let mut dn_frame = [0.0f32; FRAME];
            let mut out_frame = [0.0f32; FRAME];
            let mut mon_frame = [0.0f32; FRAME];

            let mut delay_line: VecDeque<([f32; FRAME], [f32; FRAME])> = VecDeque::with_capacity(4);
            let mut level_db = DB_MIN;
            let mut floor_db: Option<f32> = None;
            let mut blocks_seen: u64 = 0;
            let mut gate_open = false;
            let mut hold_left: i32 = 0;
            let mut ptt_hold_left: i32 = 0;
            let mut gate_g: f32 = 0.0;
            let mut smooth_nr_db: f32 = 0.0;
            let mut smooth_comp_gr: f32 = 0.0;
            let mut smooth_deesser_gr: f32 = 0.0;
            let mut limiter_hold: u8 = 0;

            let init_p = params.lock().map(|p| p.clone()).ok();
            let mut prev_mic_gain: f32 = init_p.as_ref().map(|p| p.mic_gain).unwrap_or(1.0);
            let mut wet_mix = WetMix::new(init_p
                .as_ref()
                .map(|p| if p.denoise { p.denoise_mix.clamp(0.0, 1.0) } else { 0.0 })
                .unwrap_or(1.0));
            let mut prev_mon_gain: f32 = init_p.as_ref().map(|p| p.monitor_gain).unwrap_or(1.0);
            let mut prev_hpf_enabled: bool = init_p.as_ref().map(|p| p.hpf_enabled).unwrap_or(false);
            let mut prev_eq_enabled: bool = init_p.as_ref().map(|p| p.eq_enabled).unwrap_or(false);
            let mut prev_deesser_enabled: bool = init_p.as_ref().map(|p| p.deesser_enabled).unwrap_or(false);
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
                while in_cons.occupied_len() > FRAME * 4 {
                    in_cons.skip(FRAME);
                    live.xrun_count.fetch_add(1, Ordering::Relaxed);
                }

                let read = in_cons.pop_slice(&mut raw_frame);
                if read < FRAME {
                    continue;
                }
                let t_frame = Instant::now();
                let p = params.lock().unwrap_or_else(|e| e.into_inner()).clone();

                // Hot-swap denoiser seamlessly if changed
                if p.denoiser != active_kind && failed_kind != Some(p.denoiser) {
                    let t_sw = Instant::now();
                    match Denoiser::create(p.denoiser) {
                        Ok(new_d) => {
                            let new_delay = new_d.delay_samples();
                            denoiser = new_d;
                            dry_delay.set_delay(new_delay);
                            raw_delay.set_delay(new_delay);
                            active_kind = p.denoiser;
                            failed_kind = None;
                            floor_db = None;
                            blocks_seen = 0;
                            comp.reset();
                            *live.active_engine.lock().unwrap_or_else(|e| e.into_inner()) = active_kind;
                            if dsp_err_active {
                                live.error.lock().unwrap_or_else(|e| e.into_inner()).clear();
                                dsp_err_active = false;
                            }
                            logger::info(
                                "DSP",
                                format!(
                                    "Switched denoiser -> {} ({:.1} ms, delay={new_delay} samples)",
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
                            *live.error.lock().unwrap_or_else(|e| e.into_inner()) = err;
                            dsp_err_active = true;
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

                // 1. Sanitize driver samples, remove DC offset, phase invert, smooth input gain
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
                let sign = if p.phase_invert { -1.0f32 } else { 1.0f32 };
                let inv_frame = 1.0 / FRAME as f32;
                for (i, s) in raw_frame.iter_mut().enumerate() {
                    let g = (g_in0 + (g_in1 - g_in0) * (i as f32 * inv_frame)) * sign;
                    *s = (*s * g).clamp(-4.0, 4.0);
                }
                let raw_db = rms_db(&raw_frame);
                live.raw_level_db_bits
                    .store(raw_db.to_bits(), Ordering::Relaxed);

                // 1b. Real-time Feedback / Howling Guard
                if fb_det.analyze(&raw_frame) {
                    if !live.feedback_detected.swap(true, Ordering::Relaxed) {
                        logger::warn("AUDIO", "Sustained acoustic/loopback feedback detected!");
                    }
                    if p.feedback_auto_mute && !live.muted.load(Ordering::Relaxed) {
                        live.set_muted(true, false);
                        live.monitor_on.store(false, Ordering::Relaxed);
                        fb_det.reset();
                        if let Ok(guard) = window_wake.lock() {
                            if let Some(wake) = guard.as_ref() {
                                wake.wake_from_bg();
                            }
                        }
                    }
                }

                // 1c. Acoustic Echo Cancellation (AEC) using system loopback reference
                if p.aec_enabled && live.aec_active.load(Ordering::Relaxed) {
                    while far_cons.occupied_len() > FRAME * 3 {
                        far_cons.skip(FRAME);
                    }
                    if far_cons.occupied_len() >= FRAME {
                        let _ = far_cons.pop_slice(&mut far_frame);
                    } else {
                        far_frame.fill(0.0);
                    }
                    let erle = aec.process(&raw_frame, &far_frame, &mut aec_frame, p.aec_strength);
                    live.aec_erle_db_bits
                        .store(erle.to_bits(), Ordering::Relaxed);
                    clean_frame.copy_from_slice(&aec_frame);
                } else {
                    if far_cons.occupied_len() > 0 {
                        far_cons.skip(far_cons.occupied_len());
                        aec.reset();
                    }
                    live.aec_erle_db_bits
                        .store(0.0f32.to_bits(), Ordering::Relaxed);
                    clean_frame.copy_from_slice(&raw_frame);
                }

                // 2. High-Pass Filter + Soft Headroom Guard
                if p.hpf_enabled {
                    hpf.set_cutoff(p.hpf_cutoff);
                    hpf.process_in_place(&mut clean_frame);
                } else if prev_hpf_enabled {
                    hpf.reset();
                }
                prev_hpf_enabled = p.hpf_enabled;
                for s in clean_frame.iter_mut() {
                    *s = soft_headroom_guard(*s);
                }

                // 3. Latency-Aligned Dry Delay Line + AI / Spectral Denoiser + Click-free Dry/Wet
                // Aligns `clean_frame` to the exact algorithmic delay of the active denoiser
                // (e.g. 1440 samples / 30 ms for DeepFilterNet3, 480 samples / 10 ms for RNNoise),
                // completely eliminating the slapback echo when Dry/Wet < 100%!
                dry_delay.process_frame(&clean_frame, &mut aligned_dry);
                raw_delay.process_frame(&raw_frame, &mut aligned_raw);

                denoiser.set_post_filter_beta(p.dereverb * 0.035);

                let target_mix = if p.denoise {
                    p.denoise_mix.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let prob = wet_mix.process(
                    &mut denoiser, &clean_frame, &aligned_dry, &mut dn_frame, target_mix,
                ).filter(|_| p.denoise);
                let inst_nr = (rms_db(&aligned_dry) - rms_db(&dn_frame)).clamp(0.0, 40.0);
                smooth_nr_db = smooth_nr_db * 0.78 + inst_nr * 0.22;
                live.nr_db_bits
                    .store(smooth_nr_db.to_bits(), Ordering::Relaxed);

                // 3b. Room Dereverb (late reverberation suppression)
                dereverb.process_pair(&mut aligned_raw, &mut dn_frame, p.dereverb);

                // 4. Level, Adaptive Noise Gate & Talk Mode (VAD / PTT / PTM)
                let lvl = rms_db(&dn_frame);
                level_db = lvl.max(level_db - 0.85);
                blocks_seen += 1;
                if blocks_seen > 10 {
                    let lf = lvl.max(-85.0);
                    floor_db = Some(match floor_db {
                        None => lf,
                        Some(f) if lf < f => lf,
                        Some(f) if !gate_open => (f + 0.004).min(lf),
                        Some(f) => f,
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

                let ptt_held = live.ptt_held.load(Ordering::Relaxed);
                let ptt_hold_blocks = (p.ptt_release_delay_ms / 10) as i32;
                if ptt_held {
                    ptt_hold_left = ptt_hold_blocks;
                } else if ptt_hold_left > 0 {
                    ptt_hold_left -= 1;
                }
                let ptt_active = ptt_held || ptt_hold_left > 0;
                live.ptt_open.store(ptt_active, Ordering::Relaxed);

                let user_muted = live.muted.load(Ordering::Relaxed);
                let effective_muted = match p.talk_mode {
                    TalkMode::VoiceActivity => user_muted,
                    TalkMode::PushToTalk => {
                        if ptt_active {
                            voice = true;
                        }
                        user_muted || !ptt_active
                    }
                    TalkMode::PushToMute => user_muted || ptt_held,
                };
                gate_open = voice && !effective_muted;

                // Update live telemetry & mini-waveform
                live.effective_muted.store(effective_muted, Ordering::Relaxed);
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
                    (aligned_raw, dn_frame)
                } else {
                    delay_line.push_back((aligned_raw, dn_frame));
                    if delay_line.len() <= lookahead {
                        continue;
                    }
                    delay_line.pop_front().unwrap()
                };

                // 6. Real-Time Voice Changer (pitch, formant & character FX)
                let vc_mix = if p.voice_changer_enabled {
                    p.voice_changer_mix.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                voice_changer.process_in_place(
                    &mut yd,
                    p.voice_changer_preset,
                    p.voice_changer_pitch,
                    p.voice_changer_formant,
                    vc_mix,
                );

                // 6a. 3-Band Voice Equalizer
                if p.eq_enabled {
                    eq.set_gains(p.eq_low_db, p.eq_mid_db, p.eq_high_db);
                    eq.process_in_place(&mut yd);
                } else if prev_eq_enabled {
                    eq.reset();
                }
                prev_eq_enabled = p.eq_enabled;

                // 6b. Split-Band De-Esser
                if p.deesser_enabled {
                    let de_gr = deesser.process_in_place(&mut yd, p.deesser_amount);
                    smooth_deesser_gr = smooth_deesser_gr * 0.7 + de_gr * 0.3;
                } else {
                    if prev_deesser_enabled {
                        deesser.reset();
                    }
                    smooth_deesser_gr *= 0.8;
                }
                prev_deesser_enabled = p.deesser_enabled;
                live.deesser_gr_db_bits
                    .store(smooth_deesser_gr.to_bits(), Ordering::Relaxed);

                // 6c. Voice Compressor / AGC
                if p.compressor_enabled {
                    let c_gr = comp.process_in_place(&mut yd, voice && !effective_muted);
                    smooth_comp_gr = smooth_comp_gr * 0.75 + c_gr * 0.25;
                } else {
                    smooth_comp_gr *= 0.8;
                }
                live.comp_gr_db_bits
                    .store(smooth_comp_gr.to_bits(), Ordering::Relaxed);

                // 7. Natural Gate / Mute Envelope + Studio Peak Limiter
                let g0 = gate_g;
                if effective_muted {
                    let g1 = (g0 - 0.35).max(0.0);
                    gate_g = g1;
                    for i in 0..FRAME {
                        let ramp = g0 + (g1 - g0) * (i as f32 * inv_frame);
                        out_frame[i] = yd[i] * ramp;
                    }
                } else if voice {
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
                    const COMFORT_FLOOR: f32 = 0.02;
                    let rel_ms = p.release_ms.max(20) as f32;
                    let decay = 0.0316_f32.powf(10.0 / rel_ms);
                    let g1 = (g0 * decay).max(COMFORT_FLOOR);
                    gate_g = g1;
                    if g0 > 1e-6 {
                        let step_ratio = (g1 / g0).powf(inv_frame);
                        let mut g = g0;
                        for i in 0..FRAME {
                            out_frame[i] = yd[i] * g;
                            g *= step_ratio;
                        }
                    } else {
                        for i in 0..FRAME {
                            let g = g0 + (g1 - g0) * (i as f32 * inv_frame);
                            out_frame[i] = yd[i] * g;
                        }
                    }
                }
                let lim_hit = limiter.process_in_place(&mut out_frame);
                if lim_hit {
                    limiter_hold = 15; // Keep UI LED lit for ~150 ms
                } else {
                    limiter_hold = limiter_hold.saturating_sub(1);
                }
                live.limiter_active
                    .store(limiter_hold > 0, Ordering::Relaxed);

                // 8. Before / After 8s Recording buffer (time-aligned!)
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
                        } else {
                            live.xrun_count.fetch_add(1, Ordering::Relaxed);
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
                            format!(
                                "{delta_x} buffer underrun/overrun(s) in last 5s (total: {cur_xruns})"
                            ),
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
        self.loopback_stream = None;
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        *self.out_prod_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.mon_prod_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.out_stream = None;
        self.mon_stream = None;
        self.live
            .level_db_bits
            .store(DB_MIN.to_bits(), Ordering::Relaxed);
        self.live.gate_open.store(false, Ordering::Relaxed);
        self.live.effective_muted.store(false, Ordering::Relaxed);
        self.live.aec_active.store(false, Ordering::Relaxed);
    }

    pub fn start_recording(&self) {
        logger::info("USER", "Started 8s before/after recording");
        self.live.rec_samples_raw.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.live.rec_samples_proc.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.live.rec_active.store(true, Ordering::SeqCst);
    }

    pub fn finish_recording(&self, path_raw: &Path, path_proc: &Path) -> bool {
        self.live.rec_active.store(false, Ordering::SeqCst);
        let raw = std::mem::take(&mut *self.live.rec_samples_raw.lock().unwrap_or_else(|e| e.into_inner()));
        let proc_s = std::mem::take(&mut *self.live.rec_samples_proc.lock().unwrap_or_else(|e| e.into_inner()));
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
        *self.live.last_raw.lock().unwrap_or_else(|e| e.into_inner()) = raw;
        *self.live.last_proc.lock().unwrap_or_else(|e| e.into_inner()) = proc_s;
        saved_ok
    }

    pub fn has_recording(&self) -> bool {
        !self.live.last_raw.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    pub fn is_playing(&self) -> bool {
        self.play_active.load(Ordering::Relaxed)
    }

    pub fn play_recording(&mut self, processed: bool) {
        self.stop_playback();
        let samples = if processed {
            self.live.last_proc.lock().unwrap_or_else(|e| e.into_inner()).clone()
        } else {
            self.live.last_raw.lock().unwrap_or_else(|e| e.into_inner()).clone()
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

/// Self-test verifying all v1.3.0 DSP engines and effects work cleanly.
pub fn run_selftest() -> Result<String, String> {
    let t0 = Instant::now();
    let input = [0.01f32; FRAME];
    let mut output = [0.0f32; FRAME];

    #[cfg(feature = "deepfilter")]
    let (p_df, df_delay) = {
        let mut df = Denoiser::create(DenoiserKind::DeepFilterNet3)?;
        let d = df.delay_samples();
        (df.process(&input, &mut output), d)
    };
    #[cfg(not(feature = "deepfilter"))]
    let (p_df, df_delay): (Option<f32>, usize) = (None, 0);

    let mut rn = Denoiser::create(DenoiserKind::RnNoise)?;
    let p_rn = rn.process(&input, &mut output);

    let mut sp = Denoiser::create(DenoiserKind::SpectralSoft)?;
    sp.process(&input, &mut output);

    let mut dl = SampleDelayLine::new(df_delay.max(FRAME));
    let mut delayed = [0.0f32; FRAME];
    dl.process_frame(&input, &mut delayed);

    let mut dc = DcBlocker::new();
    dc.process_in_place(&mut output);

    let mut aec = EchoCanceller::new();
    let mut aec_out = [0.0f32; FRAME];
    let _ = aec.process(&input, &input, &mut aec_out, 0.7);

    let mut hpf = HighPassFilter::new(80.0);
    hpf.process_in_place(&mut output);

    let mut derev = SpectralDereverb::new();
    derev.process_in_place(&mut output, 0.4);

    let mut vc = VoiceChanger::new();
    for preset in VoiceChangerPreset::BUILTIN {
        let (pitch, formant) = preset.params();
        let mut vc_buf = output;
        vc.process_in_place(&mut vc_buf, preset, pitch, formant, 1.0);
        if !vc_buf.iter().all(|s| s.is_finite()) {
            return Err(format!("VoiceChanger selftest failed for preset {preset:?}"));
        }
    }

    let mut eq = VoiceEq::new();
    eq.set_gains(3.0, -1.0, 3.0);
    eq.process_in_place(&mut output);

    let mut de = DeEsser::new();
    let _ = de.process_in_place(&mut output, 0.5);

    let mut comp = VoiceCompressor::new();
    let _ = comp.process_in_place(&mut output, true);

    let mut limiter = PeakLimiter::new();
    let _ = limiter.process_in_place(&mut output);

    Ok(format!(
        "ClearWave v{} SELFTEST OK in {:.1} ms | DeepFilterNet3 prob={:?} (delay={df_delay}) | RNNoise prob={:?}",
        env!("CARGO_PKG_VERSION"),
        t0.elapsed().as_secs_f32() * 1000.0,
        p_df,
        p_rn
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_denoise_does_not_replay_pre_bypass_audio() {
        let mut denoiser = Denoiser::create(DenoiserKind::SpectralSoft).unwrap();
        let mut mix = WetMix::new(1.0);
        let silence = [0.0; FRAME];
        let mut impulse = silence;
        impulse[170] = 0.6;
        let mut out = silence;
        mix.process(&mut denoiser, &impulse, &silence, &mut out, 0.0);
        for _ in 0..100 {
            mix.process(&mut denoiser, &silence, &silence, &mut out, 0.0);
        }
        for _ in 0..3 {
            mix.process(&mut denoiser, &silence, &silence, &mut out, 1.0);
            assert!(out.iter().all(|v| v.abs() < 0.001));
        }
        mix.process(&mut denoiser, &impulse, &silence, &mut out, 1.0);
        mix.process(&mut denoiser, &silence, &silence, &mut out, 1.0);
        assert!(out[170].abs() > 0.05);
    }

    #[test]
    fn feedback_guard_detects_virtual_loop_and_output_monitor_echo() {
        #[cfg(target_os = "linux")]
        let cable = "ClearWave Virtual Mic";
        #[cfg(not(target_os = "linux"))]
        let cable = "CABLE Input (VB-Audio Virtual Cable)";
        assert_eq!(
            detect_routing_feedback(
                "CABLE Output (VB-Audio Virtual Cable)",
                cable,
                "Speakers"
            ),
            Some(FeedbackRisk::VirtualCableLoop)
        );
        assert_eq!(
            detect_routing_feedback("USB Mic", "Speakers (Realtek)", "Speakers (Realtek)"),
            Some(FeedbackRisk::OutputEqualsMonitor)
        );
        assert_eq!(
            detect_routing_feedback(
                "USB Mic",
                cable,
                "Headphones"
            ),
            None
        );
    }

    #[test]
    fn loopback_input_name_matches_virtual_and_mix_inputs_only() {
        for loopback in [
            "Stereo Mix (Realtek High Definition Audio)",
            "Стерео микшер (Realtek Audio)",
            "CABLE Output (VB-Audio Virtual Cable)",
            "VB-Audio Point",
            "VoiceMeeter Output (VB-Audio VoiceMeeter VAIO)",
            "ClearWave Virtual Mic",
            "What U Hear (Sound Blaster)",
            "Monitor Loopback",
        ] {
            assert!(
                is_loopback_input_name(loopback),
                "expected loopback input match for '{loopback}'"
            );
        }

        for mic in [
            "HyperX QuadCast S",
            "Blue Yeti Stereo Microphone",
            "Shure MV7 USB Microphone",
            "Microphone (Realtek(R) Audio)",
            "Focusrite Scarlett 2i2 USB",
        ] {
            assert!(
                !is_loopback_input_name(mic),
                "regular mic '{mic}' must not be flagged as loopback"
            );
        }
    }
}
