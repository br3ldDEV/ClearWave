use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiserKind {
    DeepFilterNet3,
    RnNoise,
    SpectralSoft,
    SpectralStrong,
}

impl DenoiserKind {
    pub const ALL: [DenoiserKind; 4] = [
        DenoiserKind::DeepFilterNet3,
        DenoiserKind::RnNoise,
        DenoiserKind::SpectralSoft,
        DenoiserKind::SpectralStrong,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DenoiserKind::DeepFilterNet3 => "DeepFilterNet3 (AI)",
            DenoiserKind::RnNoise => "RNNoise (AI)",
            DenoiserKind::SpectralSoft => "Spectral (Soft)",
            DenoiserKind::SpectralStrong => "Spectral (Strong)",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            DenoiserKind::DeepFilterNet3 => "DeepFilter3",
            DenoiserKind::RnNoise => "RNNoise",
            DenoiserKind::SpectralSoft => "Spectral",
            DenoiserKind::SpectralStrong => "Spectral+",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Ru,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Calls,
    Gaming,
    Stream,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub lang: Lang,
    pub mic: String,
    pub output: String,
    pub monitor: String,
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
    pub hotkeys_enabled: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            lang: Lang::Ru,
            mic: String::new(),
            output: String::new(),
            monitor: String::new(),
            denoise: true,
            denoiser: DenoiserKind::DeepFilterNet3,
            denoise_mix: 1.0,
            hpf_enabled: true,
            hpf_cutoff: 80.0,
            compressor_enabled: false,
            auto_gate: true,
            threshold_db: -50.0,
            hold_ms: 350,
            release_ms: 180,
            ultra_low_latency: true,
            mic_gain: 1.0,
            monitor_gain: 1.0,
            mute_beep: true,
            hotkeys_enabled: true,
        }
    }
}

impl AppConfig {
    pub fn apply_preset(&mut self, preset: Preset) {
        match preset {
            Preset::Calls => {
                self.denoise = true;
                self.denoiser = DenoiserKind::DeepFilterNet3;
                self.denoise_mix = 0.85;
                self.hpf_enabled = true;
                self.hpf_cutoff = 80.0;
                self.compressor_enabled = true;
                self.auto_gate = true;
                self.hold_ms = 380;
                self.release_ms = 200;
                self.ultra_low_latency = false;
            }
            Preset::Gaming => {
                self.denoise = true;
                self.denoiser = DenoiserKind::RnNoise;
                self.denoise_mix = 1.0;
                self.hpf_enabled = true;
                self.hpf_cutoff = 100.0;
                self.compressor_enabled = false;
                self.auto_gate = true;
                self.hold_ms = 220;
                self.release_ms = 130;
                self.ultra_low_latency = true;
            }
            Preset::Stream => {
                self.denoise = true;
                self.denoiser = DenoiserKind::DeepFilterNet3;
                self.denoise_mix = 0.70;
                self.hpf_enabled = true;
                self.hpf_cutoff = 70.0;
                self.compressor_enabled = true;
                self.auto_gate = false;
                self.threshold_db = -48.0;
                self.hold_ms = 450;
                self.release_ms = 240;
                self.ultra_low_latency = false;
            }
        }
    }

    pub fn config_path() -> PathBuf {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let portable_arg = std::env::args().any(|a| a == "--portable");
        if let Some(dir) = exe_dir {
            if portable_arg || dir.join("portable.flag").exists() {
                return dir.join("config.json");
            }
        }
        crate::platform::config_dir().join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str(&text) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }
}
