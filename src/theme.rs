use crate::config::Lang;
use eframe::egui::{self, Color32, CornerRadius, Stroke};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    DiscordDark,
    MidnightOled,
    NordFrost,
    CatppuccinMocha,
    CyberpunkNeon,
    DaylightLight,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 6] = [
        ThemePreset::DiscordDark,
        ThemePreset::MidnightOled,
        ThemePreset::NordFrost,
        ThemePreset::CatppuccinMocha,
        ThemePreset::CyberpunkNeon,
        ThemePreset::DaylightLight,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (ThemePreset::DiscordDark, _) => "Discord Dark",
            (ThemePreset::MidnightOled, _) => "Midnight OLED",
            (ThemePreset::NordFrost, _) => "Nord Frost",
            (ThemePreset::CatppuccinMocha, _) => "Catppuccin",
            (ThemePreset::CyberpunkNeon, _) => "Cyberpunk",
            (ThemePreset::DaylightLight, Lang::Ru) => "Светлая",
            (ThemePreset::DaylightLight, Lang::En) => "Daylight Light",
        }
    }

    pub fn default_accent(self) -> Color32 {
        match self {
            ThemePreset::DiscordDark => Color32::from_rgb(0x58, 0x65, 0xf2),
            ThemePreset::MidnightOled => Color32::from_rgb(0x22, 0xd3, 0xee),
            ThemePreset::NordFrost => Color32::from_rgb(0x88, 0xc0, 0xd0),
            ThemePreset::CatppuccinMocha => Color32::from_rgb(0xcb, 0xa6, 0xf7),
            ThemePreset::CyberpunkNeon => Color32::from_rgb(0xff, 0x2a, 0x85),
            ThemePreset::DaylightLight => Color32::from_rgb(0x4f, 0x46, 0xe5),
        }
    }

    pub fn preview_swatch(self) -> [Color32; 3] {
        match self {
            ThemePreset::DiscordDark => [
                Color32::from_rgb(0x1e, 0x1f, 0x22),
                Color32::from_rgb(0x26, 0x28, 0x2c),
                self.default_accent(),
            ],
            ThemePreset::MidnightOled => [
                Color32::from_rgb(0x0b, 0x0d, 0x12),
                Color32::from_rgb(0x14, 0x18, 0x22),
                self.default_accent(),
            ],
            ThemePreset::NordFrost => [
                Color32::from_rgb(0x2e, 0x34, 0x40),
                Color32::from_rgb(0x3b, 0x42, 0x52),
                self.default_accent(),
            ],
            ThemePreset::CatppuccinMocha => [
                Color32::from_rgb(0x1e, 0x1e, 0x2e),
                Color32::from_rgb(0x29, 0x29, 0x3e),
                self.default_accent(),
            ],
            ThemePreset::CyberpunkNeon => [
                Color32::from_rgb(0x12, 0x0f, 0x1d),
                Color32::from_rgb(0x1e, 0x17, 0x33),
                self.default_accent(),
            ],
            ThemePreset::DaylightLight => [
                Color32::from_rgb(0xf2, 0xf3, 0xf5),
                Color32::from_rgb(0xff, 0xff, 0xff),
                self.default_accent(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    ThemeDefault,
    Blurple,
    Cyan,
    Emerald,
    Rose,
    Amber,
    Violet,
    Custom,
}

impl AccentPreset {
    pub const SWATCHES: [AccentPreset; 7] = [
        AccentPreset::ThemeDefault,
        AccentPreset::Blurple,
        AccentPreset::Cyan,
        AccentPreset::Emerald,
        AccentPreset::Rose,
        AccentPreset::Amber,
        AccentPreset::Violet,
    ];

    pub fn color(self, theme: ThemePreset, custom_rgb: [u8; 3]) -> Color32 {
        match self {
            AccentPreset::ThemeDefault => theme.default_accent(),
            AccentPreset::Blurple => Color32::from_rgb(0x58, 0x65, 0xf2),
            AccentPreset::Cyan => Color32::from_rgb(0x22, 0xd3, 0xee),
            AccentPreset::Emerald => Color32::from_rgb(0x23, 0xa5, 0x59),
            AccentPreset::Rose => Color32::from_rgb(0xf4, 0x3f, 0x5e),
            AccentPreset::Amber => Color32::from_rgb(0xf5, 0x9e, 0x0b),
            AccentPreset::Violet => Color32::from_rgb(0x8b, 0x5c, 0xf6),
            AccentPreset::Custom => Color32::from_rgb(custom_rgb[0], custom_rgb[1], custom_rgb[2]),
        }
    }

    pub fn tip(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (AccentPreset::ThemeDefault, Lang::Ru) => "По теме",
            (AccentPreset::ThemeDefault, Lang::En) => "Theme default",
            (AccentPreset::Blurple, _) => "Blurple",
            (AccentPreset::Cyan, _) => "Cyan",
            (AccentPreset::Emerald, _) => "Emerald",
            (AccentPreset::Rose, _) => "Rose",
            (AccentPreset::Amber, _) => "Amber",
            (AccentPreset::Violet, _) => "Violet",
            (AccentPreset::Custom, Lang::Ru) => "Свой цвет",
            (AccentPreset::Custom, Lang::En) => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualizerStyle {
    Bars,
    Waveform,
    MinimalVu,
}

impl VisualizerStyle {
    pub const ALL: [VisualizerStyle; 3] = [
        VisualizerStyle::Bars,
        VisualizerStyle::Waveform,
        VisualizerStyle::MinimalVu,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (VisualizerStyle::Bars, Lang::Ru) => "Полосы",
            (VisualizerStyle::Bars, Lang::En) => "Bars",
            (VisualizerStyle::Waveform, Lang::Ru) => "Волна",
            (VisualizerStyle::Waveform, Lang::En) => "Waveform",
            (VisualizerStyle::MinimalVu, Lang::Ru) => "Шкала VU",
            (VisualizerStyle::MinimalVu, Lang::En) => "VU Meter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    Sharp,
    Default,
    Rounded,
}

impl CornerStyle {
    pub const ALL: [CornerStyle; 3] = [
        CornerStyle::Sharp,
        CornerStyle::Default,
        CornerStyle::Rounded,
    ];

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (CornerStyle::Sharp, Lang::Ru) => "Строгие",
            (CornerStyle::Sharp, Lang::En) => "Sharp",
            (CornerStyle::Default, Lang::Ru) => "Стандарт",
            (CornerStyle::Default, Lang::En) => "Default",
            (CornerStyle::Rounded, Lang::Ru) => "Мягкие",
            (CornerStyle::Rounded, Lang::En) => "Rounded",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiCustomization {
    pub theme: ThemePreset,
    pub accent: AccentPreset,
    pub custom_accent_rgb: [u8; 3],
    pub visualizer: VisualizerStyle,
    pub corners: CornerStyle,
    pub ui_scale: f32,
    pub compact_mode: bool,
    pub show_mascot: bool,
    pub show_presets: bool,
    pub custom_titlebar: bool,
}

impl Default for UiCustomization {
    fn default() -> Self {
        Self {
            theme: ThemePreset::DiscordDark,
            accent: AccentPreset::ThemeDefault,
            custom_accent_rgb: [0x22, 0xd3, 0xee],
            visualizer: VisualizerStyle::Bars,
            corners: CornerStyle::Default,
            ui_scale: 1.0,
            compact_mode: false,
            show_mascot: true,
            show_presets: true,
            custom_titlebar: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_light: bool,
    pub bg: Color32,
    pub card: Color32,
    pub input_bg: Color32,
    pub hover_bg: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted_txt: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub green: Color32,
    pub gold: Color32,
    pub red: Color32,
    pub meter_idle: Color32,
    pub meter_peak: Color32,
    pub meter_gate_closed: Color32,
    pub warn_bg: Color32,
    pub warn_border: Color32,
    pub console_bg: Color32,
    pub console_info: Color32,
    pub toggle_off: Color32,
    pub card_radius: u8,
    pub btn_radius: u8,
    pub small_radius: u8,
}

impl UiCustomization {
    pub fn sanitized_scale(&self) -> f32 {
        if self.ui_scale.is_finite() {
            self.ui_scale.clamp(0.85, 1.30)
        } else {
            1.0
        }
    }

    pub fn palette(&self) -> Palette {
        let accent = self.accent.color(self.theme, self.custom_accent_rgb);
        let accent_text = contrasting_text(accent);

        let (card_radius, btn_radius, small_radius) = match self.corners {
            CornerStyle::Sharp => (3, 2, 2),
            CornerStyle::Default => (8, 6, 5),
            CornerStyle::Rounded => (14, 10, 8),
        };

        match self.theme {
            ThemePreset::DiscordDark => Palette {
                is_light: false,
                bg: Color32::from_rgb(0x1e, 0x1f, 0x22),
                card: Color32::from_rgb(0x26, 0x28, 0x2c),
                input_bg: Color32::from_rgb(0x2b, 0x2d, 0x31),
                hover_bg: Color32::from_rgb(0x35, 0x37, 0x3c),
                border: Color32::from_rgb(0x36, 0x39, 0x40),
                text: Color32::from_rgb(0xf2, 0xf3, 0xf5),
                muted_txt: Color32::from_rgb(0x94, 0x9b, 0xa4),
                accent,
                accent_text,
                green: Color32::from_rgb(0x23, 0xa5, 0x59),
                gold: Color32::from_rgb(0xf0, 0xb2, 0x32),
                red: Color32::from_rgb(0xda, 0x37, 0x3c),
                meter_idle: Color32::from_rgb(0x3a, 0x3d, 0x45),
                meter_peak: Color32::from_rgb(0xe8, 0xea, 0xee),
                meter_gate_closed: Color32::from_rgb(0x4b, 0x9b, 0x67),
                warn_bg: Color32::from_rgb(0x2e, 0x28, 0x1b),
                warn_border: Color32::from_rgb(0x5c, 0x4b, 0x22),
                console_bg: Color32::from_rgb(0x16, 0x17, 0x1a),
                console_info: Color32::from_rgb(0xdc, 0xde, 0xe4),
                toggle_off: Color32::from_rgb(0x6d, 0x71, 0x7a),
                card_radius,
                btn_radius,
                small_radius,
            },
            ThemePreset::MidnightOled => Palette {
                is_light: false,
                bg: Color32::from_rgb(0x09, 0x0b, 0x10),
                card: Color32::from_rgb(0x12, 0x15, 0x1f),
                input_bg: Color32::from_rgb(0x18, 0x1c, 0x28),
                hover_bg: Color32::from_rgb(0x22, 0x27, 0x38),
                border: Color32::from_rgb(0x26, 0x2d, 0x40),
                text: Color32::from_rgb(0xf4, 0xf6, 0xfb),
                muted_txt: Color32::from_rgb(0x8a, 0x94, 0xa8),
                accent,
                accent_text,
                green: Color32::from_rgb(0x10, 0xb9, 0x81),
                gold: Color32::from_rgb(0xf5, 0x9e, 0x0b),
                red: Color32::from_rgb(0xef, 0x44, 0x44),
                meter_idle: Color32::from_rgb(0x21, 0x26, 0x36),
                meter_peak: Color32::from_rgb(0xf0, 0xf4, 0xff),
                meter_gate_closed: Color32::from_rgb(0x2e, 0x8b, 0x6e),
                warn_bg: Color32::from_rgb(0x24, 0x1d, 0x0f),
                warn_border: Color32::from_rgb(0x5a, 0x43, 0x16),
                console_bg: Color32::from_rgb(0x05, 0x06, 0x09),
                console_info: Color32::from_rgb(0xd6, 0xdc, 0xeb),
                toggle_off: Color32::from_rgb(0x4b, 0x55, 0x6b),
                card_radius,
                btn_radius,
                small_radius,
            },
            ThemePreset::NordFrost => Palette {
                is_light: false,
                bg: Color32::from_rgb(0x2e, 0x34, 0x40),
                card: Color32::from_rgb(0x3b, 0x42, 0x52),
                input_bg: Color32::from_rgb(0x43, 0x4c, 0x5e),
                hover_bg: Color32::from_rgb(0x4c, 0x56, 0x6a),
                border: Color32::from_rgb(0x4c, 0x56, 0x6a),
                text: Color32::from_rgb(0xec, 0xef, 0xf4),
                muted_txt: Color32::from_rgb(0xb8, 0xc2, 0xd1),
                accent,
                accent_text,
                green: Color32::from_rgb(0xa3, 0xbe, 0x8c),
                gold: Color32::from_rgb(0xeb, 0xcb, 0x8b),
                red: Color32::from_rgb(0xbf, 0x61, 0x6a),
                meter_idle: Color32::from_rgb(0x4c, 0x56, 0x6a),
                meter_peak: Color32::from_rgb(0xec, 0xef, 0xf4),
                meter_gate_closed: Color32::from_rgb(0x7c, 0x99, 0x76),
                warn_bg: Color32::from_rgb(0x3f, 0x39, 0x2c),
                warn_border: Color32::from_rgb(0x73, 0x63, 0x42),
                console_bg: Color32::from_rgb(0x24, 0x29, 0x33),
                console_info: Color32::from_rgb(0xd8, 0xde, 0xe9),
                toggle_off: Color32::from_rgb(0x6c, 0x77, 0x8c),
                card_radius,
                btn_radius,
                small_radius,
            },
            ThemePreset::CatppuccinMocha => Palette {
                is_light: false,
                bg: Color32::from_rgb(0x1e, 0x1e, 0x2e),
                card: Color32::from_rgb(0x28, 0x28, 0x3d),
                input_bg: Color32::from_rgb(0x31, 0x32, 0x44),
                hover_bg: Color32::from_rgb(0x45, 0x47, 0x5a),
                border: Color32::from_rgb(0x45, 0x47, 0x5a),
                text: Color32::from_rgb(0xcd, 0xd6, 0xf4),
                muted_txt: Color32::from_rgb(0xa6, 0xad, 0xc8),
                accent,
                accent_text,
                green: Color32::from_rgb(0xa6, 0xe3, 0xa1),
                gold: Color32::from_rgb(0xf9, 0xe2, 0xaf),
                red: Color32::from_rgb(0xf3, 0x8b, 0xa8),
                meter_idle: Color32::from_rgb(0x45, 0x47, 0x5a),
                meter_peak: Color32::from_rgb(0xf5, 0xe0, 0xdc),
                meter_gate_closed: Color32::from_rgb(0x78, 0xb5, 0x88),
                warn_bg: Color32::from_rgb(0x33, 0x2d, 0x24),
                warn_border: Color32::from_rgb(0x6e, 0x5e, 0x3d),
                console_bg: Color32::from_rgb(0x18, 0x18, 0x25),
                console_info: Color32::from_rgb(0xba, 0xc2, 0xde),
                toggle_off: Color32::from_rgb(0x6c, 0x70, 0x86),
                card_radius,
                btn_radius,
                small_radius,
            },
            ThemePreset::CyberpunkNeon => Palette {
                is_light: false,
                bg: Color32::from_rgb(0x11, 0x0d, 0x1c),
                card: Color32::from_rgb(0x1b, 0x14, 0x2e),
                input_bg: Color32::from_rgb(0x24, 0x1b, 0x3d),
                hover_bg: Color32::from_rgb(0x32, 0x24, 0x54),
                border: Color32::from_rgb(0x43, 0x2d, 0x6e),
                text: Color32::from_rgb(0xf8, 0xf2, 0xff),
                muted_txt: Color32::from_rgb(0xa8, 0x99, 0xc9),
                accent,
                accent_text,
                green: Color32::from_rgb(0x00, 0xf5, 0xa0),
                gold: Color32::from_rgb(0xff, 0xd1, 0x66),
                red: Color32::from_rgb(0xff, 0x38, 0x64),
                meter_idle: Color32::from_rgb(0x33, 0x25, 0x52),
                meter_peak: Color32::from_rgb(0x22, 0xd3, 0xee),
                meter_gate_closed: Color32::from_rgb(0x25, 0xb8, 0x8c),
                warn_bg: Color32::from_rgb(0x31, 0x23, 0x1b),
                warn_border: Color32::from_rgb(0x78, 0x55, 0x24),
                console_bg: Color32::from_rgb(0x0b, 0x08, 0x14),
                console_info: Color32::from_rgb(0xe2, 0xd6, 0xf8),
                toggle_off: Color32::from_rgb(0x62, 0x51, 0x87),
                card_radius,
                btn_radius,
                small_radius,
            },
            ThemePreset::DaylightLight => Palette {
                is_light: true,
                bg: Color32::from_rgb(0xf0, 0xf2, 0xf5),
                card: Color32::from_rgb(0xff, 0xff, 0xff),
                input_bg: Color32::from_rgb(0xe8, 0xeb, 0xf0),
                hover_bg: Color32::from_rgb(0xdc, 0xe1, 0xe8),
                border: Color32::from_rgb(0xd0, 0xd7, 0xe2),
                text: Color32::from_rgb(0x1a, 0x1d, 0x24),
                muted_txt: Color32::from_rgb(0x5b, 0x64, 0x72),
                accent,
                accent_text,
                green: Color32::from_rgb(0x16, 0x8a, 0x49),
                gold: Color32::from_rgb(0xc7, 0x82, 0x0a),
                red: Color32::from_rgb(0xc9, 0x2a, 0x30),
                meter_idle: Color32::from_rgb(0xd6, 0xdc, 0xe6),
                meter_peak: Color32::from_rgb(0x1a, 0x1d, 0x24),
                meter_gate_closed: Color32::from_rgb(0x5a, 0xa8, 0x7a),
                warn_bg: Color32::from_rgb(0xff, 0xf6, 0xdf),
                warn_border: Color32::from_rgb(0xe5, 0xc3, 0x6b),
                console_bg: Color32::from_rgb(0xf7, 0xf8, 0xfa),
                console_info: Color32::from_rgb(0x28, 0x2e, 0x38),
                toggle_off: Color32::from_rgb(0xb4, 0xbc, 0xc9),
                card_radius,
                btn_radius,
                small_radius,
            },
        }
    }

    pub fn apply_to_ctx(&self, ctx: &egui::Context) {
        let pal = self.palette();
        let mut visuals = if pal.is_light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        visuals.window_fill = pal.bg;
        visuals.panel_fill = pal.bg;
        visuals.extreme_bg_color = pal.input_bg;
        visuals.faint_bg_color = pal.card;
        visuals.selection.bg_fill = pal.accent;
        visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent_text);
        visuals.widgets.noninteractive.bg_fill = pal.card;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
        visuals.widgets.inactive.bg_fill = pal.input_bg;
        visuals.widgets.inactive.weak_bg_fill = pal.input_bg;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(pal.small_radius);
        visuals.widgets.hovered.bg_fill = pal.hover_bg;
        visuals.widgets.hovered.weak_bg_fill = pal.hover_bg;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(pal.small_radius);
        visuals.widgets.active.bg_fill = pal.accent;
        visuals.widgets.active.weak_bg_fill = pal.accent;
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.accent_text);
        visuals.widgets.active.corner_radius = CornerRadius::same(pal.small_radius);
        visuals.widgets.open.bg_fill = pal.input_bg;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text);
        visuals.window_corner_radius = CornerRadius::same(pal.card_radius);

        ctx.set_visuals(visuals);
        ctx.set_zoom_factor(self.sanitized_scale());
    }
}

pub fn contrasting_text(bg: Color32) -> Color32 {
    // Perceived luminance (Rec. 709)
    let lum = 0.2126 * (bg.r() as f32) + 0.7152 * (bg.g() as f32) + 0.0722 * (bg.b() as f32);
    if lum > 155.0 {
        Color32::from_rgb(0x14, 0x16, 0x1a)
    } else {
        Color32::WHITE
    }
}
