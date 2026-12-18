use crate::theme::UiCustomization;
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

impl Preset {
    pub fn id(self) -> &'static str {
        match self {
            Preset::Calls => "calls",
            Preset::Gaming => "gaming",
            Preset::Stream => "stream",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.to_lowercase().as_str() {
            "calls" | "созвоны" => Some(Preset::Calls),
            "gaming" | "игры" => Some(Preset::Gaming),
            "stream" | "стрим" => Some(Preset::Stream),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EqPreset {
    #[default]
    Flat,
    Podcast,
    Radio,
    Crisp,
    Warm,
    Custom,
}

impl EqPreset {
    pub const BUILTIN: [EqPreset; 5] = [
        EqPreset::Flat,
        EqPreset::Podcast,
        EqPreset::Radio,
        EqPreset::Crisp,
        EqPreset::Warm,
    ];

    pub fn gains(self) -> (f32, f32, f32) {
        match self {
            EqPreset::Flat => (0.0, 0.0, 0.0),
            EqPreset::Podcast => (3.5, -1.5, 3.0),
            EqPreset::Radio => (4.5, 1.5, 4.0),
            EqPreset::Crisp => (-1.0, 0.5, 4.5),
            EqPreset::Warm => (4.0, -1.0, -1.0),
            EqPreset::Custom => (0.0, 0.0, 0.0),
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (EqPreset::Flat, Lang::Ru) => "Ровный",
            (EqPreset::Flat, Lang::En) => "Flat",
            (EqPreset::Podcast, Lang::Ru) => "Подкаст",
            (EqPreset::Podcast, Lang::En) => "Podcast",
            (EqPreset::Radio, Lang::Ru) => "Радио",
            (EqPreset::Radio, Lang::En) => "Radio",
            (EqPreset::Crisp, Lang::Ru) => "Чёткий",
            (EqPreset::Crisp, Lang::En) => "Crisp",
            (EqPreset::Warm, Lang::Ru) => "Тёплый",
            (EqPreset::Warm, Lang::En) => "Warm",
            (EqPreset::Custom, Lang::Ru) => "Свой",
            (EqPreset::Custom, Lang::En) => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InputChannelMode {
    #[default]
    Auto,
    Left,
    Right,
    MonoMix,
}

impl InputChannelMode {
    pub const ALL: [InputChannelMode; 4] = [
        InputChannelMode::Auto,
        InputChannelMode::Left,
        InputChannelMode::Right,
        InputChannelMode::MonoMix,
    ];

    pub fn to_u8(self) -> u8 {
        match self {
            InputChannelMode::Auto => 0,
            InputChannelMode::Left => 1,
            InputChannelMode::Right => 2,
            InputChannelMode::MonoMix => 3,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => InputChannelMode::Left,
            2 => InputChannelMode::Right,
            3 => InputChannelMode::MonoMix,
            _ => InputChannelMode::Auto,
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (InputChannelMode::Auto, Lang::Ru) => "Авто",
            (InputChannelMode::Auto, Lang::En) => "Auto",
            (InputChannelMode::Left, Lang::Ru) => "Левый (Ch1)",
            (InputChannelMode::Left, Lang::En) => "Left (Ch1)",
            (InputChannelMode::Right, Lang::Ru) => "Правый (Ch2)",
            (InputChannelMode::Right, Lang::En) => "Right (Ch2)",
            (InputChannelMode::MonoMix, Lang::Ru) => "Моно (L+R)",
            (InputChannelMode::MonoMix, Lang::En) => "Mono (L+R)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TalkMode {
    #[default]
    VoiceActivity,
    PushToTalk,
    PushToMute,
}

impl TalkMode {
    pub const ALL: [TalkMode; 3] = [
        TalkMode::VoiceActivity,
        TalkMode::PushToTalk,
        TalkMode::PushToMute,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (TalkMode::VoiceActivity, Lang::Ru) => "Голос (VAD)",
            (TalkMode::VoiceActivity, Lang::En) => "Voice (VAD)",
            (TalkMode::PushToTalk, Lang::Ru) => "Push-to-Talk",
            (TalkMode::PushToTalk, Lang::En) => "Push-to-Talk",
            (TalkMode::PushToMute, Lang::Ru) => "Push-to-Mute",
            (TalkMode::PushToMute, Lang::En) => "Push-to-Mute",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceChangerPreset {
    #[default]
    Deep,
    High,
    Robot,
    Radio,
    Cave,
    Anonymous,
    Custom,
}

impl VoiceChangerPreset {
    pub const BUILTIN: [VoiceChangerPreset; 6] = [
        VoiceChangerPreset::Deep,
        VoiceChangerPreset::High,
        VoiceChangerPreset::Robot,
        VoiceChangerPreset::Radio,
        VoiceChangerPreset::Cave,
        VoiceChangerPreset::Anonymous,
    ];

    /// Default `(pitch_semitones, formant_shift)` for each built-in voice preset.
    pub fn params(self) -> (f32, f32) {
        match self {
            VoiceChangerPreset::Deep => (-4.5, -0.35),
            VoiceChangerPreset::High => (5.0, 0.35),
            VoiceChangerPreset::Robot => (0.0, 0.0),
            VoiceChangerPreset::Radio => (0.0, 0.15),
            VoiceChangerPreset::Cave => (-1.0, -0.10),
            VoiceChangerPreset::Anonymous => (0.0, -0.55),
            VoiceChangerPreset::Custom => (0.0, 0.0),
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (VoiceChangerPreset::Deep, Lang::Ru) => "Бас / Демон",
            (VoiceChangerPreset::Deep, Lang::En) => "Deep / Bass",
            (VoiceChangerPreset::High, Lang::Ru) => "Высокий",
            (VoiceChangerPreset::High, Lang::En) => "High / Helium",
            (VoiceChangerPreset::Robot, Lang::Ru) => "Робот",
            (VoiceChangerPreset::Robot, Lang::En) => "Robot",
            (VoiceChangerPreset::Radio, Lang::Ru) => "Рация",
            (VoiceChangerPreset::Radio, Lang::En) => "Radio",
            (VoiceChangerPreset::Cave, Lang::Ru) => "Пещера",
            (VoiceChangerPreset::Cave, Lang::En) => "Cave",
            (VoiceChangerPreset::Anonymous, Lang::Ru) => "Аноним",
            (VoiceChangerPreset::Anonymous, Lang::En) => "Anonymous",
            (VoiceChangerPreset::Custom, Lang::Ru) => "Свой",
            (VoiceChangerPreset::Custom, Lang::En) => "Custom",
        }
    }
}

/// Capturable DSP settings for custom presets and JSON export/import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetSettings {
    pub denoise: bool,
    pub denoiser: DenoiserKind,
    pub denoise_mix: f32,
    pub hpf_enabled: bool,
    pub hpf_cutoff: f32,
    pub compressor_enabled: bool,
    pub eq_enabled: bool,
    pub eq_preset: EqPreset,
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
    pub auto_gate: bool,
    pub threshold_db: f32,
    pub hold_ms: u32,
    pub release_ms: u32,
    pub ultra_low_latency: bool,
    pub mic_gain: f32,
    pub input_channel_mode: InputChannelMode,
    pub phase_invert: bool,
    pub talk_mode: TalkMode,
}

impl Default for PresetSettings {
    fn default() -> Self {
        Self::from(&AppConfig::default())
    }
}

impl From<&AppConfig> for PresetSettings {
    fn from(c: &AppConfig) -> Self {
        Self {
            denoise: c.denoise,
            denoiser: c.denoiser,
            denoise_mix: c.denoise_mix,
            hpf_enabled: c.hpf_enabled,
            hpf_cutoff: c.hpf_cutoff,
            compressor_enabled: c.compressor_enabled,
            eq_enabled: c.eq_enabled,
            eq_preset: c.eq_preset,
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
            auto_gate: c.auto_gate,
            threshold_db: c.threshold_db,
            hold_ms: c.hold_ms,
            release_ms: c.release_ms,
            ultra_low_latency: c.ultra_low_latency,
            mic_gain: c.mic_gain,
            input_channel_mode: c.input_channel_mode,
            phase_invert: c.phase_invert,
            talk_mode: c.talk_mode,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomPreset {
    pub name: String,
    #[serde(default)]
    pub settings: PresetSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProfileRule {
    pub process_name: String,
    pub preset_name: String,
    #[serde(default)]
    pub custom_preset: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

pub fn default_app_profile_rules() -> Vec<AppProfileRule> {
    vec![
        AppProfileRule {
            process_name: "obs64".to_string(),
            preset_name: "stream".to_string(),
            custom_preset: false,
            enabled: true,
        },
        AppProfileRule {
            process_name: "discord".to_string(),
            preset_name: "calls".to_string(),
            custom_preset: false,
            enabled: true,
        },
        AppProfileRule {
            process_name: "cs2".to_string(),
            preset_name: "gaming".to_string(),
            custom_preset: false,
            enabled: true,
        },
    ]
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
    // v1.3.0 DSP features
    pub eq_enabled: bool,
    pub eq_preset: EqPreset,
    pub eq_low_db: f32,
    pub eq_mid_db: f32,
    pub eq_high_db: f32,
    pub deesser_enabled: bool,
    pub deesser_amount: f32,
    pub dereverb: f32,
    pub aec_enabled: bool,
    pub aec_strength: f32,
    // v1.4.0 Voice Changer
    pub voice_changer_enabled: bool,
    pub voice_changer_preset: VoiceChangerPreset,
    pub voice_changer_pitch: f32,
    pub voice_changer_formant: f32,
    pub voice_changer_mix: f32,
    pub input_channel_mode: InputChannelMode,
    pub phase_invert: bool,
    // Gate & Latency
    pub auto_gate: bool,
    pub threshold_db: f32,
    pub hold_ms: u32,
    pub release_ms: u32,
    pub ultra_low_latency: bool,
    pub wasapi_low_latency: bool,
    pub feedback_auto_mute: bool,
    pub hotplug_enabled: bool,
    // Gain & Chime
    pub mic_gain: f32,
    pub monitor_gain: f32,
    pub mute_beep: bool,
    // Hotkeys & PTT
    pub hotkeys_enabled: bool,
    pub talk_mode: TalkMode,
    pub hotkey_mute: String,
    pub hotkey_denoise: String,
    pub hotkey_voice_changer: String,
    pub hotkey_ptt: String,
    pub ptt_release_delay_ms: u32,
    // Presets & Auto-Profiles
    pub custom_presets: Vec<CustomPreset>,
    pub auto_profiles_enabled: bool,
    pub app_profile_rules: Vec<AppProfileRule>,
    // App Behavior & Wizard
    pub close_to_tray: bool,
    pub auto_check_updates: bool,
    pub dismissed_update_version: String,
    pub wizard_completed: bool,
    pub ui: UiCustomization,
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
            eq_enabled: false,
            eq_preset: EqPreset::Flat,
            eq_low_db: 0.0,
            eq_mid_db: 0.0,
            eq_high_db: 0.0,
            deesser_enabled: false,
            deesser_amount: 0.5,
            dereverb: 0.0,
            aec_enabled: false,
            aec_strength: 0.70,
            voice_changer_enabled: false,
            voice_changer_preset: VoiceChangerPreset::Deep,
            voice_changer_pitch: -4.5,
            voice_changer_formant: -0.35,
            voice_changer_mix: 1.0,
            input_channel_mode: InputChannelMode::Auto,
            phase_invert: false,
            auto_gate: true,
            threshold_db: -50.0,
            hold_ms: 350,
            release_ms: 180,
            ultra_low_latency: true,
            wasapi_low_latency: true,
            feedback_auto_mute: true,
            hotplug_enabled: true,
            mic_gain: 1.0,
            monitor_gain: 1.0,
            mute_beep: true,
            hotkeys_enabled: true,
            talk_mode: TalkMode::VoiceActivity,
            hotkey_mute: "Ctrl+Shift+M".to_string(),
            hotkey_denoise: "Ctrl+Shift+N".to_string(),
            hotkey_voice_changer: "Ctrl+Shift+V".to_string(),
            hotkey_ptt: "F9".to_string(),
            ptt_release_delay_ms: 200,
            custom_presets: Vec::new(),
            auto_profiles_enabled: false,
            app_profile_rules: default_app_profile_rules(),
            close_to_tray: false,
            auto_check_updates: true,
            dismissed_update_version: String::new(),
            wizard_completed: false,
            ui: UiCustomization::default(),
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
                self.eq_enabled = false;
                self.deesser_enabled = false;
                self.dereverb = 0.15;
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
                self.eq_enabled = false;
                self.deesser_enabled = false;
                self.dereverb = 0.0;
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
                self.eq_enabled = true;
                self.apply_eq_preset(EqPreset::Podcast);
                self.deesser_enabled = true;
                self.deesser_amount = 0.45;
                self.dereverb = 0.20;
                self.auto_gate = false;
                self.threshold_db = -48.0;
                self.hold_ms = 450;
                self.release_ms = 240;
                self.ultra_low_latency = false;
            }
        }
    }

    pub fn apply_eq_preset(&mut self, preset: EqPreset) {
        self.eq_preset = preset;
        if preset != EqPreset::Custom {
            let (l, m, h) = preset.gains();
            self.eq_low_db = l;
            self.eq_mid_db = m;
            self.eq_high_db = h;
        }
    }

    pub fn apply_voice_changer_preset(&mut self, preset: VoiceChangerPreset) {
        self.voice_changer_preset = preset;
        if preset != VoiceChangerPreset::Custom {
            let (pitch, formant) = preset.params();
            self.voice_changer_pitch = pitch;
            self.voice_changer_formant = formant;
        }
    }

    pub fn apply_preset_settings(&mut self, s: &PresetSettings) {
fn clamp_finite(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

        self.denoise = s.denoise;
        self.denoiser = s.denoiser;
        self.denoise_mix = clamp_finite(s.denoise_mix, 0.0, 1.0, 1.0);
        self.hpf_enabled = s.hpf_enabled;
        self.hpf_cutoff = clamp_finite(s.hpf_cutoff, 60.0, 150.0, 80.0);
        self.compressor_enabled = s.compressor_enabled;
        self.eq_enabled = s.eq_enabled;
        self.eq_preset = s.eq_preset;
        self.eq_low_db = clamp_finite(s.eq_low_db, -12.0, 12.0, 0.0);
        self.eq_mid_db = clamp_finite(s.eq_mid_db, -12.0, 12.0, 0.0);
        self.eq_high_db = clamp_finite(s.eq_high_db, -12.0, 12.0, 0.0);
        self.deesser_enabled = s.deesser_enabled;
        self.deesser_amount = clamp_finite(s.deesser_amount, 0.0, 1.0, 0.4);
        self.dereverb = clamp_finite(s.dereverb, 0.0, 1.0, 0.0);
        self.aec_enabled = s.aec_enabled;
        self.aec_strength = clamp_finite(s.aec_strength, 0.0, 1.0, 0.7);
        self.voice_changer_enabled = s.voice_changer_enabled;
        self.voice_changer_preset = s.voice_changer_preset;
        self.voice_changer_pitch = clamp_finite(s.voice_changer_pitch, -12.0, 12.0, 0.0);
        self.voice_changer_formant = clamp_finite(s.voice_changer_formant, -1.0, 1.0, 0.0);
        self.voice_changer_mix = clamp_finite(s.voice_changer_mix, 0.0, 1.0, 1.0);
        self.auto_gate = s.auto_gate;
        self.threshold_db = clamp_finite(s.threshold_db, -90.0, 0.0, -45.0);
        self.hold_ms = s.hold_ms.clamp(50, 1000);
        self.release_ms = s.release_ms.clamp(40, 600);
        self.ultra_low_latency = s.ultra_low_latency;
        self.mic_gain = clamp_finite(s.mic_gain, 0.0, 2.0, 1.0);
        self.input_channel_mode = s.input_channel_mode;
        self.phase_invert = s.phase_invert;
        self.talk_mode = s.talk_mode;
    }

    /// Applies either a built-in preset id (`calls`/`gaming`/`stream`) or a named custom preset.
    /// Returns `true` if a matching preset was found and applied.
    pub fn apply_named_preset(&mut self, name: &str, custom: bool) -> bool {
        if let Some(p) = Preset::from_id(name).filter(|_| !custom) {
            self.apply_preset(p);
            return true;
        }
        if let Some(found) = self
            .custom_presets
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .cloned()
        {
            self.apply_preset_settings(&found.settings);
            return true;
        }
        false
    }

    pub fn save_custom_preset(&mut self, name: String) {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let settings = PresetSettings::from(&*self);
        if let Some(existing) = self
            .custom_presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&trimmed))
        {
            existing.name = trimmed;
            existing.settings = settings;
        } else {
            self.custom_presets.push(CustomPreset {
                name: trimmed,
                settings,
            });
        }
    }

    pub fn export_current_preset_json(&self, name: &str) -> Result<String, String> {
        let preset = CustomPreset {
            name: if name.trim().is_empty() {
                "ClearWave Preset".to_string()
            } else {
                name.trim().to_string()
            },
            settings: PresetSettings::from(self),
        };
        serde_json::to_string_pretty(&preset).map_err(|e| format!("Export error: {e}"))
    }

    pub fn import_preset_json(&mut self, json: &str) -> Result<String, String> {
        const INVALID: &str = "Invalid ClearWave preset JSON";
        let value: serde_json::Value = serde_json::from_str(json).map_err(|_| INVALID)?;
        let obj = value.as_object().ok_or(INVALID)?;
        let (name, fields) = if obj.contains_key("name") || obj.contains_key("settings") {
            // A malformed named preset must never fall back to default DSP settings.
            if obj.len() != 2 {
                return Err(INVALID.into());
            }
            let name = obj.get("name").and_then(|v| v.as_str()).ok_or(INVALID)?.trim();
            let settings = obj.get("settings").and_then(|v| v.as_object()).ok_or(INVALID)?;
            (if name.is_empty() { "Imported" } else { name }, settings)
        } else {
            ("Imported", obj)
        };
        // Partial legacy presets keep unspecified values, especially the activation mode.
        let mut merged = serde_json::to_value(PresetSettings::from(&*self)).map_err(|_| INVALID)?;
        if fields.is_empty() {
            return Err(INVALID.into());
        }
        for (key, value) in fields {
            *merged.get_mut(key).ok_or(INVALID)? = value.clone();
        }
        let settings: PresetSettings = serde_json::from_value(merged).map_err(|_| INVALID)?;
        self.apply_preset_settings(&settings);
        self.save_custom_preset(name.to_owned());
        Ok(name.to_owned())
    }

    pub fn persistent_settings(&self, before_profile: Option<&PresetSettings>) -> Self {
        let mut cfg = self.clone();
        if let Some(settings) = before_profile {
            cfg.apply_preset_settings(settings);
        }
        cfg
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
            let parsed_val = serde_json::from_str::<serde_json::Value>(&text);
            match parsed_val {
                Ok(val) => {
                    let has_wizard_key = val
                        .as_object()
                        .is_some_and(|obj| obj.contains_key("wizard_completed"));
                    if let Ok(mut cfg) = serde_json::from_value::<AppConfig>(val) {
                        // Existing v1.0-v1.2 users already configured ClearWave; don't force the wizard on upgrade
                        if !has_wizard_key && !cfg.mic.is_empty() {
                            cfg.wizard_completed = true;
                        }
                        return cfg;
                    }
                }
                Err(err) => {
                    let backup = path.with_extension("json.bak");
                    let _ = std::fs::copy(&path, &backup);
                    crate::logger::error(
                        "CFG",
                        format!(
                            "Failed to parse {} ({err}); backed up to {} and using defaults",
                            path.display(),
                            backup.display()
                        ),
                    );
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        use std::io::Write;
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let write_ok = std::fs::File::create(&tmp).and_then(|mut f| {
            f.write_all(text.as_bytes())?;
            f.sync_all()
        });
        if let Err(err) = write_ok {
            let _ = std::fs::remove_file(&tmp);
            crate::logger::warn("CFG", format!("Failed to write config temp file: {err}"));
            return;
        }
        let mut renamed = false;
        for attempt in 0..3 {
            if std::fs::rename(&tmp, &path).is_ok() {
                renamed = true;
                break;
            }
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
        if !renamed {
            let _ = std::fs::remove_file(&tmp);
            crate::logger::warn(
                "CFG",
                format!("Failed to atomically replace {}", path.display()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{AccentPreset, ThemePreset, VisualizerStyle};

    #[test]
    fn malformed_import_does_not_change_ptt_or_saved_presets() {
        let mut cfg = AppConfig {
            talk_mode: TalkMode::PushToTalk,
            ..AppConfig::default()
        };
        cfg.save_custom_preset("Imported".into());
        let original = serde_json::to_value(&cfg).unwrap();
        for json in [
            r#"{"name":"bad","settings":{"mic_gain":"oops"}}"#,
            r#"{"name":"bad"}"#,
            r#"{"name":"bad","settings":{}}"#,
            r#"{"unrelated":true}"#,
            "{}",
            "null",
        ] {
            assert!(cfg.import_preset_json(json).is_err(), "{json}");
            assert_eq!(serde_json::to_value(&cfg).unwrap(), original);
        }
        cfg.import_preset_json(r#"{"mic_gain":0.75}"#).unwrap();
        assert_eq!(cfg.mic_gain, 0.75);
        assert_eq!(cfg.talk_mode, TalkMode::PushToTalk);
    }

    #[test]
    fn custom_and_builtin_presets_with_the_same_name_are_independent() {
        for name in ["Gaming", "Calls", "Stream", "Игры", "Созвоны", "Стрим"] {
            let mut cfg = AppConfig { denoise: false, ..AppConfig::default() };
            cfg.save_custom_preset(name.into());
            assert!(cfg.apply_named_preset(name, false));
            assert!(cfg.denoise);
            assert!(cfg.apply_named_preset(name, true));
            assert!(!cfg.denoise);
        }
    }

    #[test]
    fn auto_profile_is_not_persisted_but_unrelated_edits_are() {
        let mut cfg = AppConfig::default();
        let before = PresetSettings::from(&cfg);
        cfg.apply_preset(Preset::Stream);
        cfg.talk_mode = TalkMode::PushToMute;
        cfg.monitor_gain = 0.25;
        let saved = cfg.persistent_settings(Some(&before));
        assert_eq!(PresetSettings::from(&saved), before);
        assert_eq!(saved.monitor_gain, 0.25);
        assert_eq!(cfg.talk_mode, TalkMode::PushToMute);
        assert_eq!(cfg.persistent_settings(None).talk_mode, TalkMode::PushToMute);
    }

    #[test]
    fn loads_v1_0_0_config_without_new_fields() {
        let legacy_json = r#"{
            "lang": "en",
            "mic": "USB Mic",
            "denoise": true,
            "denoiser": "rn_noise"
        }"#;
        let cfg: AppConfig = serde_json::from_str(legacy_json).expect("v1.0.0 config must parse");
        assert_eq!(cfg.lang, Lang::En);
        assert_eq!(cfg.mic, "USB Mic");
        assert_eq!(cfg.denoiser, DenoiserKind::RnNoise);
        assert!(!cfg.close_to_tray);
        assert!(cfg.auto_check_updates);
        assert_eq!(cfg.ui.theme, ThemePreset::DiscordDark);
        assert_eq!(cfg.ui.accent, AccentPreset::ThemeDefault);
        assert_eq!(cfg.ui.visualizer, VisualizerStyle::Bars);
        assert_eq!(cfg.eq_preset, EqPreset::Flat);
        assert_eq!(cfg.talk_mode, TalkMode::VoiceActivity);
        assert_eq!(cfg.hotkey_mute, "Ctrl+Shift+M");
        assert_eq!(cfg.input_channel_mode, InputChannelMode::Auto);
    }

    #[test]
    fn custom_preset_export_and_import_roundtrip() {
        let mut cfg = AppConfig::default();
        cfg.eq_enabled = true;
        cfg.apply_eq_preset(EqPreset::Radio);
        cfg.deesser_enabled = true;
        cfg.deesser_amount = 0.65;
        cfg.dereverb = 0.4;
        cfg.aec_enabled = true;
        cfg.input_channel_mode = InputChannelMode::Right;
        cfg.phase_invert = true;

        let json = cfg.export_current_preset_json("My Voice").unwrap();
        let mut cfg2 = AppConfig::default();
        let imported_name = cfg2.import_preset_json(&json).unwrap();
        assert_eq!(imported_name, "My Voice");
        assert!(cfg2.eq_enabled);
        assert_eq!(cfg2.eq_preset, EqPreset::Radio);
        assert!((cfg2.eq_low_db - 4.5).abs() < 1e-4);
        assert!(cfg2.deesser_enabled);
        assert!((cfg2.dereverb - 0.4).abs() < 1e-4);
        assert!(cfg2.aec_enabled);
        assert_eq!(cfg2.input_channel_mode, InputChannelMode::Right);
        assert!(cfg2.phase_invert);
        assert_eq!(cfg2.custom_presets.len(), 1);
    }
}
