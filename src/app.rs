use crate::audio::{
    audio_server_label, cleanup_platform_audio, default_input_name, default_output_name,
    ensure_virtual_device, find_virtual_cable, has_virtual_cable, list_input_devices,
    list_output_devices, AudioEngine,
};
use crate::config::{AppConfig, DenoiserKind, Lang, Preset};
use crate::dsp::{DB_MAX, DB_MIN};
use crate::hotkeys::{HotkeyAction, HotkeyController};
use crate::i18n::text;
use crate::icon::{grid_for_mood, pixel_rgba, MascotMood, TrayState};
use crate::logger::{self, DiagnosticHeader, LogLevel};
use crate::platform;
use crate::tray::{TrayCommand, TrayController, TrayLabels};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BG: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x22);
const CARD: Color32 = Color32::from_rgb(0x26, 0x28, 0x2c);
const INPUT_BG: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
const BORDER: Color32 = Color32::from_rgb(0x36, 0x39, 0x40);
const TEXT: Color32 = Color32::from_rgb(0xf2, 0xf3, 0xf5);
const MUTED_TXT: Color32 = Color32::from_rgb(0x94, 0x9b, 0xa4);
const BLURPLE: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
const GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x59);
const GOLD: Color32 = Color32::from_rgb(0xf0, 0xb2, 0x32);
const RED: Color32 = Color32::from_rgb(0xda, 0x37, 0x3c);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    WarnPlus,
    ErrorOnly,
}

pub struct ClearWaveApp {
    cfg: AppConfig,
    engine: AudioEngine,
    inputs: Vec<String>,
    outputs: Vec<String>,
    has_vbcable: bool,
    advanced_open: bool,
    autostart: bool,

    // Logs & Diagnostics UI state
    logs_open: bool,
    log_filter: LogFilter,
    debug_logs: bool,
    copied_until: Option<Instant>,

    // Live UI animation states
    smooth_level: f32,
    peak_level: f32,
    peak_vel: f32,
    anim_phase: f32,

    // Recording & playback
    rec_started: Option<Instant>,
    rec_saved_hint: bool,
    playing_processed: Option<bool>,

    // Tray & hotkeys
    tray: TrayController,
    hotkeys: HotkeyController,
    tray_rx: Receiver<TrayCommand>,
    hk_rx: Receiver<HotkeyAction>,
    quitting: bool,
    hidden_to_tray: bool,
}

impl ClearWaveApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start_in_tray: bool) -> Self {
        configure_fonts_and_style(&cc.egui_ctx);

        let mut cfg = AppConfig::load();
        let inputs = list_input_devices();
        let outputs = list_output_devices();
        let has_vbcable = has_virtual_cable(&outputs);
        logger::info(
            "AUDIO",
            format!(
                "Detected {} input(s), {} output(s), virtual_cable={}",
                inputs.len(),
                outputs.len(),
                has_vbcable
            ),
        );

        if cfg.mic.is_empty() || !inputs.contains(&cfg.mic) {
            cfg.mic = default_input_name()
                .or_else(|| inputs.first().cloned())
                .unwrap_or_default();
        }
        if cfg.monitor.is_empty() || !outputs.contains(&cfg.monitor) {
            cfg.monitor = default_output_name()
                .or_else(|| outputs.first().cloned())
                .unwrap_or_default();
        }
        if cfg.output.is_empty() {
            cfg.output = find_virtual_cable(&outputs).unwrap_or_default();
        } else if cfg.output != "__none__" && !outputs.contains(&cfg.output) {
            cfg.output = find_virtual_cable(&outputs).unwrap_or_default();
        }

        let mut engine = AudioEngine::new(&cfg);
        let out_arg = if cfg.output.is_empty() || cfg.output == "__none__" {
            None
        } else {
            Some(cfg.output.as_str())
        };
        engine.start(&cfg.mic, out_arg, &cfg.monitor);

        // Setup cross-platform system tray & global hotkeys
        let t = text(cfg.lang);
        let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
        let tray = TrayController::new(TrayLabels::from(t), tray_tx, cc.egui_ctx.clone());

        let (hk_tx, hk_rx) = mpsc::channel::<HotkeyAction>();
        let hotkeys = HotkeyController::new(cfg.hotkeys_enabled, hk_tx, cc.egui_ctx.clone());

        if start_in_tray {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        let autostart = platform::autostart_get();
        Self {
            cfg,
            engine,
            inputs,
            outputs,
            has_vbcable,
            advanced_open: false,
            autostart,
            logs_open: false,
            log_filter: LogFilter::All,
            debug_logs: logger::is_debug_enabled(),
            copied_until: None,
            smooth_level: 0.0,
            peak_level: 0.0,
            peak_vel: 0.0,
            anim_phase: 0.0,
            rec_started: None,
            rec_saved_hint: false,
            playing_processed: None,
            tray,
            hotkeys,
            tray_rx,
            hk_rx,
            quitting: false,
            hidden_to_tray: start_in_tray,
        }
    }

    fn restart_audio(&mut self) {
        self.engine.update_params(&self.cfg);
        let out_arg = if self.cfg.output.is_empty() || self.cfg.output == "__none__" {
            None
        } else {
            Some(self.cfg.output.as_str())
        };
        self.engine.start(&self.cfg.mic, out_arg, &self.cfg.monitor);
    }

    fn refresh_devices(&mut self) {
        self.inputs = list_input_devices();
        self.outputs = list_output_devices();
        self.has_vbcable = has_virtual_cable(&self.outputs);
        if !self.inputs.contains(&self.cfg.mic) {
            self.cfg.mic = default_input_name()
                .or_else(|| self.inputs.first().cloned())
                .unwrap_or_default();
        }
        if !self.outputs.contains(&self.cfg.monitor) {
            self.cfg.monitor = default_output_name()
                .or_else(|| self.outputs.first().cloned())
                .unwrap_or_default();
        }
        if self.cfg.output != "__none__" && !self.outputs.contains(&self.cfg.output) {
            self.cfg.output = find_virtual_cable(&self.outputs).unwrap_or_default();
        }
        self.cfg.save();
        self.restart_audio();
    }

    fn sync_params(&self) {
        self.engine.update_params(&self.cfg);
        self.cfg.save();
    }

    fn toggle_mute(&mut self) {
        let next = !self.engine.live.muted.load(Ordering::Relaxed);
        self.engine.live.set_muted(next, self.cfg.mute_beep);
        logger::info("USER", if next { "Microphone muted" } else { "Microphone unmuted" });
        self.update_tray_icon();
    }

    fn toggle_denoise(&mut self) {
        self.cfg.denoise = !self.cfg.denoise;
        logger::info(
            "USER",
            if self.cfg.denoise {
                "Noise suppression enabled"
            } else {
                "Noise suppression disabled"
            },
        );
        self.sync_params();
        self.update_tray_icon();
    }

    fn sync_hotkeys(&mut self) {
        self.hotkeys.set_enabled(self.cfg.hotkeys_enabled);
    }

    fn update_tray_icon(&mut self) {
        let muted = self.engine.live.muted.load(Ordering::Relaxed);
        let desired = if muted {
            TrayState::Muted
        } else if self.cfg.denoise {
            TrayState::Active
        } else {
            TrayState::Bypass
        };
        self.tray.set_state(desired);
    }

    fn shutdown_and_exit(&mut self, ctx: &egui::Context) {
        logger::info("APP", "Shutting down ClearWave");
        self.quitting = true;
        self.cfg.save();
        self.engine.stop();
        self.tray.shutdown();
        cleanup_platform_audio();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        std::thread::sleep(Duration::from_millis(120));
        std::process::exit(0);
    }

    fn process_bg_events(&mut self, ctx: &egui::Context) {
        if platform::terminate_requested() && !self.quitting {
            self.shutdown_and_exit(ctx);
            return;
        }
        while let Ok(act) = self.hk_rx.try_recv() {
            match act {
                HotkeyAction::ToggleMute => self.toggle_mute(),
                HotkeyAction::ToggleDenoise => self.toggle_denoise(),
            }
        }
        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                TrayCommand::ShowWindow => {
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCommand::OpenLogs => {
                    self.hidden_to_tray = false;
                    self.logs_open = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCommand::ToggleMute => self.toggle_mute(),
                TrayCommand::ToggleDenoise => self.toggle_denoise(),
                TrayCommand::Quit => {
                    self.shutdown_and_exit(ctx);
                }
            }
        }
    }
}

impl eframe::App for ClearWaveApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_bg_events(ctx);

        // Minimize to tray instead of quitting on X button (if tray is available)
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            if self.tray.is_available() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.hidden_to_tray = true;
                return;
            } else {
                self.shutdown_and_exit(ctx);
                return;
            }
        }

        // Complete 8-second recording automatically
        if let Some(started) = self.rec_started {
            if started.elapsed() >= Duration::from_secs(8) {
                self.rec_started = None;
                let desk = platform::desktop_dir();
                let ok = self.engine.finish_recording(
                    &desk.join("ClearWave_before.wav"),
                    &desk.join("ClearWave_after.wav"),
                );
                self.rec_saved_hint = ok;
            }
        }

        if self.playing_processed.is_some() && !self.engine.is_playing() {
            self.playing_processed = None;
        }

        // Keep smooth 30–60 FPS animation while visible; sleep quietly when hidden
        if self.hidden_to_tray {
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(22));

        let t = text(self.cfg.lang);
        let level_db = self.engine.live.level_db();
        let gate_open = self.engine.live.gate_open.load(Ordering::Relaxed);
        let muted = self.engine.live.muted.load(Ordering::Relaxed);
        let latency_ms = self.engine.live.latency_ms();
        let active_engine = *self.engine.live.active_engine.lock().unwrap();
        let waveform = *self.engine.live.waveform.lock().unwrap();
        let err_msg = self.engine.live.error.lock().unwrap().clone();

        // Update meter physics
        let target = ((level_db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
        let alpha = if target > self.smooth_level { 0.45 } else { 0.18 };
        self.smooth_level += (target - self.smooth_level) * alpha;
        if self.smooth_level >= self.peak_level {
            self.peak_level = self.smooth_level;
            self.peak_vel = 0.0;
        } else {
            self.peak_vel += 0.0014;
            self.peak_level = (self.peak_level - self.peak_vel).max(self.smooth_level);
        }
        self.anim_phase += if gate_open && !muted { 0.14 } else { 0.05 };
        self.update_tray_icon();

        let panel_frame = egui::Frame::NONE
            .fill(BG)
            .inner_margin(egui::Margin::symmetric(16, 14));

        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // ── 1. HEADER ──
                        ui.horizontal(|ui| {
                            draw_animated_logo(ui, self.anim_phase, self.smooth_level, gate_open, muted);
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.add_space(1.0);
                                ui.label(
                                    egui::RichText::new("ClearWave")
                                        .size(18.0)
                                        .strong()
                                        .color(TEXT),
                                );
                                let (badge_txt, badge_col) = if muted {
                                    (
                                        format!("● {} • {}", t.muted_badge, active_engine.short_name()),
                                        RED,
                                    )
                                } else {
                                    (
                                        format!(
                                            "● {} • ~{:.0} ms",
                                            active_engine.short_name(),
                                            latency_ms
                                        ),
                                        if self.cfg.denoise { GREEN } else { GOLD },
                                    )
                                };
                                ui.label(egui::RichText::new(badge_txt).size(11.5).color(badge_col));
                            });

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let lang_label = match self.cfg.lang {
                                    Lang::Ru => "EN",
                                    Lang::En => "RU",
                                };
                                if small_btn(ui, lang_label, 34.0).clicked() {
                                    self.cfg.lang = match self.cfg.lang {
                                        Lang::Ru => Lang::En,
                                        Lang::En => Lang::Ru,
                                    };
                                    self.cfg.save();
                                    self.tray.set_labels(TrayLabels::from(text(self.cfg.lang)));
                                }
                                if small_btn(ui, "↻", 30.0)
                                    .on_hover_text(t.refresh_tip)
                                    .clicked()
                                {
                                    self.refresh_devices();
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // ── VB-CABLE WARNING (only when missing) ──
                        if !self.has_vbcable {
                            egui::Frame::NONE
                                .fill(Color32::from_rgb(0x2e, 0x28, 0x1b))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x5c, 0x4b, 0x22)))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(t.vbcable_warn)
                                                .size(11.5)
                                                .color(GOLD),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new(t.install_vbcable)
                                                                .size(11.5)
                                                                .color(Color32::BLACK)
                                                                .strong(),
                                                        )
                                                        .fill(GOLD)
                                                        .corner_radius(CornerRadius::same(5)),
                                                    )
                                                    .clicked()
                                                {
                                                    #[cfg(target_os = "linux")]
                                                    {
                                                        if let Err(err) = ensure_virtual_device() {
                                                            logger::error("AUDIO", &err);
                                                            *self.engine.live.error.lock().unwrap() = err;
                                                        }
                                                        self.refresh_devices();
                                                    }
                                                    #[cfg(not(target_os = "linux"))]
                                                    {
                                                        let _ = ensure_virtual_device();
                                                        platform::open_shell("https://vb-audio.com/Cable/");
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(8.0);
                        }

                        // ── 2. LIVE VISUALIZER + THRESHOLD BAR ──
                        card(ui, |ui| {
                            draw_waveform_meter(
                                ui,
                                &waveform,
                                self.smooth_level,
                                self.peak_level,
                                gate_open,
                                muted,
                                self.anim_phase,
                            );
                            ui.add_space(6.0);
                            if draw_threshold_bar(
                                ui,
                                &mut self.cfg.threshold_db,
                                level_db,
                                gate_open,
                                !self.cfg.auto_gate,
                                muted,
                            ) {
                                self.sync_params();
                            }
                        });

                        ui.add_space(8.0);

                        // ── 3. PRIMARY ACTIONS: MUTE + MIC TEST ──
                        ui.horizontal(|ui| {
                            let w = (ui.available_width() - 8.0) * 0.64;
                            let (m_txt, m_fill) = if muted {
                                (t.muted, RED)
                            } else {
                                (t.mute, INPUT_BG)
                            };
                            let m_btn = egui::Button::new(
                                egui::RichText::new(m_txt).size(13.0).strong().color(TEXT),
                            )
                            .fill(m_fill)
                            .stroke(Stroke::new(1.0_f32, if muted { RED } else { BORDER }))
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(w, 34.0));
                            if ui.add(m_btn).clicked() {
                                self.toggle_mute();
                            }

                            let mon_on = self.engine.live.monitor_on.load(Ordering::Relaxed);
                            let (t_txt, t_fill) = if mon_on {
                                (t.stop, RED)
                            } else {
                                (t.test_mic, BLURPLE)
                            };
                            let t_btn = egui::Button::new(
                                egui::RichText::new(t_txt).size(13.0).strong().color(TEXT),
                            )
                            .fill(t_fill)
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(ui.available_width(), 34.0));
                            if ui.add(t_btn).clicked() {
                                self.engine.live.monitor_on.store(!mon_on, Ordering::Relaxed);
                            }
                        });

                        ui.add_space(8.0);

                        // ── 4. PRESETS STRIP ──
                        ui.horizontal(|ui| {
                            let pw = (ui.available_width() - 12.0) / 3.0;
                            for (preset, label) in [
                                (Preset::Calls, t.preset_calls),
                                (Preset::Gaming, t.preset_gaming),
                                (Preset::Stream, t.preset_stream),
                            ] {
                                let btn = egui::Button::new(
                                    egui::RichText::new(label).size(12.0).color(TEXT),
                                )
                                .fill(INPUT_BG)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(pw, 28.0));
                                if ui.add(btn).clicked() {
                                    let prev_ll = self.cfg.ultra_low_latency;
                                    self.cfg.apply_preset(preset);
                                    if prev_ll != self.cfg.ultra_low_latency {
                                        self.cfg.save();
                                        self.restart_audio();
                                    } else {
                                        self.sync_params();
                                    }
                                }
                            }
                        });

                        ui.add_space(8.0);

                        // ── 5. NOISE SUPPRESSION CARD ──
                        card(ui, |ui| {
                            let mut changed = false;
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(t.denoise).size(13.5).strong().color(TEXT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if pill_toggle(ui, &mut self.cfg.denoise) {
                                        changed = true;
                                    }
                                });
                            });

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(t.engine).size(12.0).color(MUTED_TXT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    egui::ComboBox::from_id_salt("engine_combo")
                                        .width(210.0)
                                        .selected_text(self.cfg.denoiser.label())
                                        .show_ui(ui, |ui| {
                                            for kind in DenoiserKind::ALL {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.cfg.denoiser,
                                                        kind,
                                                        kind.label(),
                                                    )
                                                    .changed()
                                                {
                                                    changed = true;
                                                }
                                            }
                                        });
                                });
                            });

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}  {:.0}%",
                                        t.strength,
                                        self.cfg.denoise_mix * 100.0
                                    ))
                                    .size(12.0)
                                    .color(MUTED_TXT),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mut pct = (self.cfg.denoise_mix * 100.0).round();
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut pct, 0.0..=100.0)
                                                .show_value(false)
                                                .trailing_fill(true),
                                        )
                                        .changed()
                                    {
                                        self.cfg.denoise_mix = pct / 100.0;
                                        changed = true;
                                    }
                                });
                            });

                            if changed {
                                self.sync_params();
                                self.update_tray_icon();
                            }
                        });

                        ui.add_space(8.0);

                        // ── 6. VOICE CLEANUP, LATENCY & VOLUME CARD ──
                        card(ui, |ui| {
                            let mut changed = false;
                            let mut restart_needed = false;

                            egui::Grid::new("quick_toggles_grid")
                                .num_columns(2)
                                .spacing([16.0, 8.0])
                                .min_col_width((ui.available_width() - 16.0) * 0.5)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(t.hpf).size(12.5).color(TEXT));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if pill_toggle(ui, &mut self.cfg.hpf_enabled) {
                                                changed = true;
                                            }
                                        });
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(t.agc).size(12.5).color(TEXT));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if pill_toggle(ui, &mut self.cfg.compressor_enabled) {
                                                changed = true;
                                            }
                                        });
                                    });
                                    ui.end_row();

                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(t.ultra_low).size(12.5).color(TEXT));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if pill_toggle(ui, &mut self.cfg.ultra_low_latency) {
                                                changed = true;
                                                restart_needed = true;
                                            }
                                        });
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(t.auto_gate).size(12.5).color(TEXT));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if pill_toggle(ui, &mut self.cfg.auto_gate) {
                                                changed = true;
                                            }
                                        });
                                    });
                                    ui.end_row();
                                });

                            ui.add_space(8.0);
                            ui.columns(2, |cols| {
                                let mut g = (self.cfg.mic_gain * 100.0).round();
                                cols[0].label(
                                    egui::RichText::new(format!("{}  {:.0}%", t.mic_vol, g))
                                        .size(11.5)
                                        .color(MUTED_TXT),
                                );
                                if cols[0]
                                    .add(
                                        egui::Slider::new(&mut g, 0.0..=200.0)
                                            .show_value(false)
                                            .trailing_fill(true),
                                    )
                                    .changed()
                                {
                                    self.cfg.mic_gain = g / 100.0;
                                    changed = true;
                                }

                                let mut mg = (self.cfg.monitor_gain * 100.0).round();
                                cols[1].label(
                                    egui::RichText::new(format!("{}  {:.0}%", t.mon_vol, mg))
                                        .size(11.5)
                                        .color(MUTED_TXT),
                                );
                                if cols[1]
                                    .add(
                                        egui::Slider::new(&mut mg, 0.0..=200.0)
                                            .show_value(false)
                                            .trailing_fill(true),
                                    )
                                    .changed()
                                {
                                    self.cfg.monitor_gain = mg / 100.0;
                                    changed = true;
                                }
                            });

                            if restart_needed {
                                self.cfg.save();
                                self.restart_audio();
                            } else if changed {
                                self.sync_params();
                            }
                        });

                        ui.add_space(8.0);

                        // ── 7. DEVICES CARD ──
                        card(ui, |ui| {
                            let mut dev_changed = false;
                            let cw = (ui.available_width() - 95.0).max(160.0);

                            ui.horizontal(|ui| {
                                ui.add_sized([90.0, 20.0], egui::Label::new(egui::RichText::new(t.mic).size(12.0).color(MUTED_TXT)));
                                egui::ComboBox::from_id_salt("mic_cb")
                                    .width(cw)
                                    .selected_text(truncate(&self.cfg.mic, 32))
                                    .show_ui(ui, |ui| {
                                        for d in &self.inputs {
                                            if ui.selectable_value(&mut self.cfg.mic, d.clone(), d).changed() {
                                                dev_changed = true;
                                            }
                                        }
                                    });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add_sized([90.0, 20.0], egui::Label::new(egui::RichText::new(t.output).size(12.0).color(MUTED_TXT)));
                                let out_label = if self.cfg.output.is_empty() || self.cfg.output == "__none__" {
                                    t.no_out.to_string()
                                } else {
                                    truncate(&self.cfg.output, 32)
                                };
                                egui::ComboBox::from_id_salt("out_cb")
                                    .width(cw)
                                    .selected_text(out_label)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_value(
                                                &mut self.cfg.output,
                                                "__none__".to_string(),
                                                t.no_out,
                                            )
                                            .changed()
                                        {
                                            dev_changed = true;
                                        }
                                        for d in &self.outputs {
                                            if ui.selectable_value(&mut self.cfg.output, d.clone(), d).changed() {
                                                dev_changed = true;
                                            }
                                        }
                                    });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add_sized([90.0, 20.0], egui::Label::new(egui::RichText::new(t.monitor).size(12.0).color(MUTED_TXT)));
                                egui::ComboBox::from_id_salt("mon_cb")
                                    .width(cw)
                                    .selected_text(truncate(&self.cfg.monitor, 32))
                                    .show_ui(ui, |ui| {
                                        for d in &self.outputs {
                                            if ui.selectable_value(&mut self.cfg.monitor, d.clone(), d).changed() {
                                                dev_changed = true;
                                            }
                                        }
                                    });
                            });

                            if dev_changed {
                                self.cfg.save();
                                self.restart_audio();
                            }
                        });

                        ui.add_space(8.0);

                        // ── 8. COLLAPSIBLE ADVANCED & RECORDING TEST ──
                        let arrow = if self.advanced_open { "▾" } else { "▸" };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{arrow} {}", t.advanced))
                                        .size(12.5)
                                        .color(MUTED_TXT),
                                )
                                .fill(Color32::TRANSPARENT),
                            )
                            .clicked()
                        {
                            self.advanced_open = !self.advanced_open;
                        }

                        if self.advanced_open {
                            ui.add_space(4.0);
                            card(ui, |ui| {
                                let mut changed = false;

                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{}  {:.0} Hz",
                                            t.hpf_cutoff, self.cfg.hpf_cutoff
                                        ))
                                        .size(12.0)
                                        .color(MUTED_TXT),
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut self.cfg.hpf_cutoff, 60.0..=150.0)
                                                    .step_by(5.0)
                                                    .show_value(false)
                                                    .trailing_fill(true),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                });

                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{}  {} ms",
                                            t.gate_hold, self.cfg.hold_ms
                                        ))
                                        .size(12.0)
                                        .color(MUTED_TXT),
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut self.cfg.hold_ms, 50..=1000)
                                                    .step_by(25.0)
                                                    .show_value(false)
                                                    .trailing_fill(true),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                });

                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{}  {} ms",
                                            t.gate_release, self.cfg.release_ms
                                        ))
                                        .size(12.0)
                                        .color(MUTED_TXT),
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut self.cfg.release_ms, 40..=600)
                                                    .step_by(20.0)
                                                    .show_value(false)
                                                    .trailing_fill(true),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });
                                });

                                ui.add_space(4.0);
                                if ui.checkbox(&mut self.cfg.mute_beep, t.mute_beep).changed() {
                                    changed = true;
                                }
                                if ui.checkbox(&mut self.cfg.hotkeys_enabled, t.hotkeys).changed() {
                                    self.sync_hotkeys();
                                    changed = true;
                                }
                                if ui.checkbox(&mut self.autostart, t.autostart).changed() {
                                    platform::autostart_set(self.autostart);
                                    logger::info("APP", format!("Autostart set to {}", self.autostart));
                                }

                                ui.add_space(4.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(format!("📋 {}", t.logs_btn))
                                                .size(12.0)
                                                .color(TEXT),
                                        )
                                        .fill(INPUT_BG)
                                        .stroke(Stroke::new(1.0_f32, BORDER))
                                        .corner_radius(CornerRadius::same(5)),
                                    )
                                    .clicked()
                                {
                                    self.logs_open = !self.logs_open;
                                }

                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(6.0);

                                // 8s Before/After Recording Controls
                                ui.horizontal(|ui| {
                                    let rec_busy = self.rec_started.is_some();
                                    let rec_label = if let Some(st) = self.rec_started {
                                        let left = 8u64.saturating_sub(st.elapsed().as_secs());
                                        format!("{} {}s…", t.recording, left.max(1))
                                    } else {
                                        t.rec_8s.to_string()
                                    };
                                    if ui
                                        .add_enabled(
                                            !rec_busy,
                                            egui::Button::new(
                                                egui::RichText::new(rec_label).size(12.0).color(TEXT),
                                            )
                                            .fill(BLURPLE)
                                            .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        self.engine.stop_playback();
                                        self.playing_processed = None;
                                        self.rec_saved_hint = false;
                                        self.engine.start_recording();
                                        self.rec_started = Some(Instant::now());
                                    }

                                    let has_rec = self.engine.has_recording();
                                    let raw_lbl = if self.playing_processed == Some(false) {
                                        t.stop
                                    } else {
                                        t.play_before
                                    };
                                    if ui
                                        .add_enabled(
                                            has_rec && !rec_busy,
                                            egui::Button::new(egui::RichText::new(raw_lbl).size(12.0))
                                                .fill(INPUT_BG)
                                                .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        if self.playing_processed == Some(false) {
                                            self.engine.stop_playback();
                                            self.playing_processed = None;
                                        } else {
                                            self.engine.play_recording(false);
                                            self.playing_processed = Some(false);
                                        }
                                    }

                                    let proc_lbl = if self.playing_processed == Some(true) {
                                        t.stop
                                    } else {
                                        t.play_after
                                    };
                                    if ui
                                        .add_enabled(
                                            has_rec && !rec_busy,
                                            egui::Button::new(egui::RichText::new(proc_lbl).size(12.0))
                                                .fill(INPUT_BG)
                                                .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        if self.playing_processed == Some(true) {
                                            self.engine.stop_playback();
                                            self.playing_processed = None;
                                        } else {
                                            self.engine.play_recording(true);
                                            self.playing_processed = Some(true);
                                        }
                                    }

                                    if ui
                                        .add_enabled(
                                            self.rec_saved_hint,
                                            egui::Button::new(egui::RichText::new(t.open_folder).size(12.0))
                                                .fill(INPUT_BG)
                                                .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        let desk = platform::desktop_dir();
                                        platform::open_shell(&desk.to_string_lossy());
                                    }
                                });

                                if self.rec_saved_hint {
                                    ui.add_space(3.0);
                                    ui.label(egui::RichText::new(t.saved_to).size(11.0).color(GREEN));
                                }

                                if changed {
                                    self.sync_params();
                                }
                            });
                        }

                        if !err_msg.is_empty() {
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(err_msg).size(11.5).color(RED));
                        }
                    });
            });

        // ── FLOATING LOG VIEWER & DIAGNOSTICS WINDOW ──
        if self.logs_open {
            let mut open = self.logs_open;
            let dsp_ms = self.engine.live.dsp_ms();
            let xruns = self.engine.live.xruns();
            let in_sr = self.engine.live.in_sample_rate.load(Ordering::Relaxed);
            let out_sr = self.engine.live.out_sample_rate.load(Ordering::Relaxed);
            let copied_active = self
                .copied_until
                .map(|until| Instant::now() < until)
                .unwrap_or(false);

            egui::Window::new(t.logs_title)
                .open(&mut open)
                .resizable(true)
                .default_size([400.0, 340.0])
                .min_size([340.0, 220.0])
                .collapsible(false)
                .frame(
                    egui::Frame::window(&ctx.style())
                        .fill(BG)
                        .stroke(Stroke::new(1.0_f32, BORDER)),
                )
                .show(ctx, |ui| {
                    // Live Audio Health Strip
                    egui::Frame::NONE
                        .fill(CARD)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let dsp_col = if dsp_ms > 7.5 {
                                    RED
                                } else if dsp_ms > 5.0 {
                                    GOLD
                                } else {
                                    GREEN
                                };
                                ui.label(
                                    egui::RichText::new(format!("DSP: {:.2} / 10 ms", dsp_ms))
                                        .size(11.5)
                                        .strong()
                                        .color(dsp_col),
                                );
                                ui.label(egui::RichText::new("•").size(11.5).color(MUTED_TXT));
                                let xrun_col = if xruns == 0 { GREEN } else { GOLD };
                                ui.label(
                                    egui::RichText::new(format!("XRuns: {xruns}"))
                                        .size(11.5)
                                        .strong()
                                        .color(xrun_col),
                                );
                                ui.label(egui::RichText::new("•").size(11.5).color(MUTED_TXT));
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{:.1}k -> {:.1}k Hz",
                                        in_sr as f32 / 1000.0,
                                        out_sr as f32 / 1000.0
                                    ))
                                    .size(11.5)
                                    .color(MUTED_TXT),
                                );
                                ui.label(egui::RichText::new("•").size(11.5).color(MUTED_TXT));
                                ui.label(
                                    egui::RichText::new(audio_server_label())
                                        .size(11.5)
                                        .color(MUTED_TXT),
                                );
                            });
                        });

                    ui.add_space(6.0);

                    // Filters + Debug toggle
                    ui.horizontal(|ui| {
                        for (flt, lbl) in [
                            (LogFilter::All, t.logs_all),
                            (LogFilter::WarnPlus, t.logs_warn),
                            (LogFilter::ErrorOnly, t.logs_err),
                        ] {
                            let sel = self.log_filter == flt;
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(lbl)
                                            .size(11.5)
                                            .color(if sel { Color32::WHITE } else { MUTED_TXT }),
                                    )
                                    .fill(if sel { BLURPLE } else { INPUT_BG })
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                self.log_filter = flt;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.checkbox(&mut self.debug_logs, t.logs_debug).changed() {
                                logger::set_debug_enabled(self.debug_logs);
                                logger::info("APP", format!("Debug logging={}", self.debug_logs));
                            }
                        });
                    });

                    ui.add_space(6.0);

                    // Scrollable Monospace Log Console
                    let entries = logger::snapshot_entries();
                    let min_lvl = match self.log_filter {
                        LogFilter::All => LogLevel::Debug,
                        LogFilter::WarnPlus => LogLevel::Warn,
                        LogFilter::ErrorOnly => LogLevel::Error,
                    };

                    egui::Frame::NONE
                        .fill(Color32::from_rgb(0x16, 0x17, 0x1a))
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            let h = (ui.available_height() - 36.0).max(110.0);
                            egui::ScrollArea::vertical()
                                .max_height(h)
                                .auto_shrink([false, false])
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    let mut shown = 0usize;
                                    for e in &entries {
                                        if e.level < min_lvl {
                                            continue;
                                        }
                                        shown += 1;
                                        let lvl_col = match e.level {
                                            LogLevel::Debug => MUTED_TXT,
                                            LogLevel::Info => Color32::from_rgb(0xdc, 0xde, 0xe4),
                                            LogLevel::Warn => GOLD,
                                            LogLevel::Error => RED,
                                        };
                                        ui.label(
                                            egui::RichText::new(e.format_line())
                                                .monospace()
                                                .size(11.0)
                                                .color(lvl_col),
                                        );
                                    }
                                    if shown == 0 {
                                        ui.label(
                                            egui::RichText::new(t.logs_empty)
                                                .size(11.5)
                                                .color(MUTED_TXT),
                                        );
                                    }
                                });
                        });

                    ui.add_space(6.0);

                    // Bottom Action Buttons
                    ui.horizontal(|ui| {
                        let copy_txt = if copied_active { t.logs_copied } else { t.logs_copy };
                        let copy_bg = if copied_active { GREEN } else { BLURPLE };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(copy_txt).size(12.0).strong().color(TEXT),
                                )
                                .fill(copy_bg)
                                .corner_radius(CornerRadius::same(5)),
                            )
                            .clicked()
                        {
                            let out_disp = if self.cfg.output.is_empty() || self.cfg.output == "__none__" {
                                "none"
                            } else {
                                self.cfg.output.as_str()
                            };
                            let report = logger::build_github_report(&DiagnosticHeader {
                                engine: active_engine.label(),
                                mic: &self.cfg.mic,
                                output: out_disp,
                                monitor: &self.cfg.monitor,
                                in_sr,
                                out_sr,
                                dsp_ms,
                                latency_ms,
                                xruns,
                                ultra_low: self.cfg.ultra_low_latency,
                            });
                            ctx.copy_text(report);
                            self.copied_until = Some(Instant::now() + Duration::from_secs(2));
                        }

                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(t.logs_folder).size(12.0).color(TEXT))
                                    .fill(INPUT_BG)
                                    .corner_radius(CornerRadius::same(5)),
                            )
                            .clicked()
                        {
                            let dir = logger::logs_dir();
                            let _ = std::fs::create_dir_all(&dir);
                            platform::open_shell(&dir.to_string_lossy());
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(t.logs_clear).size(12.0).color(MUTED_TXT))
                                        .fill(INPUT_BG)
                                        .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                logger::clear_memory();
                            }
                        });
                    });
                });
            self.logs_open = open;
        }
    }
}

fn configure_fonts_and_style(ctx: &egui::Context) {
    // Load crisp native UI font with full Cyrillic + Latin support (Segoe UI on Windows, Noto/DejaVu/Ubuntu on Linux)
    if let Some(bytes) = platform::load_system_ui_font() {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "system_ui".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(prop) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            prop.insert(0, "system_ui".to_owned());
        }
        ctx.set_fonts(fonts);
    }

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG;
    visuals.panel_fill = BG;
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = CARD;
    visuals.selection.bg_fill = BLURPLE;
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.inactive.bg_fill = INPUT_BG;
    visuals.widgets.inactive.weak_bg_fill = INPUT_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x35, 0x37, 0x3c);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BLURPLE);
    visuals.widgets.active.bg_fill = BLURPLE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    ctx.set_visuals(visuals);
}

fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(CARD)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn small_btn(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(12.0).color(TEXT))
            .fill(INPUT_BG)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(width, 28.0)),
    )
}

/// Smoothly animated Discord-style pill toggle switch.
fn pill_toggle(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let desired = Vec2::new(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *on = !*on;
        changed = true;
        resp.mark_changed();
    }
    let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = lerp_color(Color32::from_rgb(0x6d, 0x71, 0x7a), GREEN, how_on);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), bg);
    let r = rect.height() * 0.38;
    let cx = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), how_on);
    p.circle_filled(Pos2::new(cx, rect.center().y), r, Color32::WHITE);
    changed
}

/// Animated ClearWave pixel-art Cyan Wave-Drop mascot in the header.
/// Reacts live to voice (:| idle, :o speaking with cyan ripple, -_- muted).
fn draw_animated_logo(ui: &mut egui::Ui, phase: f32, level: f32, voice: bool, muted: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(48.0, 48.0), Sense::hover());
    let p = ui.painter();

    // Expanding soundwave ripple ring when speaking, calm red ring when muted
    if muted {
        p.circle_stroke(
            rect.center(),
            21.0,
            Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(0xda, 0x37, 0x3c, 130)),
        );
    } else if voice && level > 0.06 {
        let ripple = (phase * 0.35) % 1.0;
        let glow_r = 15.0 + ripple * 9.0;
        let alpha = ((1.0 - ripple) * (80.0 + level * 140.0)).clamp(0.0, 220.0) as u8;
        p.circle_stroke(
            rect.center(),
            glow_r,
            Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(0x22, 0xd3, 0xee, alpha)),
        );
    }

    let mood = if muted {
        MascotMood::Muted
    } else if voice && level > 0.12 {
        MascotMood::Speaking
    } else {
        MascotMood::Idle
    };

    let bob = phase.sin() * if voice && !muted { 2.4 } else { 1.2 };
    let px = 2.5_f32; // 16 * 2.5 = 40x40 crisp pixel sprite
    let origin_x = (rect.center().x - 8.0 * px).round();
    let origin_y = (rect.center().y - 8.0 * px + bob).round();

    let grid = grid_for_mood(mood);
    for (gy, row) in grid.iter().enumerate() {
        for (gx, &ch) in row.as_bytes().iter().enumerate() {
            if let Some([r, g, b, a]) = pixel_rgba(ch, muted) {
                let x0 = origin_x + gx as f32 * px;
                let y0 = origin_y + gy as f32 * px;
                p.rect_filled(
                    Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(px, px)),
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(r, g, b, a),
                );
            }
        }
    }
}

/// Live 48-segment Discord audio meter + subtle waveform ribbon + peak hold.
fn draw_waveform_meter(
    ui: &mut egui::Ui,
    waveform: &[f32; 48],
    level: f32,
    peak: f32,
    gate_open: bool,
    muted: bool,
    phase: f32,
) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
    let p = ui.painter();

    let n = 48usize;
    let step = rect.width() / n as f32;
    let lit = (level * n as f32).round() as usize;
    let peak_i = (peak * n as f32) as usize;

    for i in 0..n {
        let wf_h = (waveform[i] * rect.height() * 0.92).max(4.0);
        let x0 = rect.left() + i as f32 * step + 1.0;
        let bw = (step - 2.2).max(2.0);
        let seg = Rect::from_center_size(Pos2::new(x0 + bw * 0.5, rect.center().y), Vec2::new(bw, wf_h));

        let col = if muted {
            if i < lit {
                let pulse = (165.0 + 55.0 * phase.sin()) as u8;
                Color32::from_rgb(pulse, 55, 60)
            } else {
                Color32::from_rgb(0x3a, 0x3d, 0x45)
            }
        } else if i < lit {
            let ratio = i as f32 / n as f32;
            if ratio > 0.85 {
                RED
            } else if ratio > 0.65 {
                GOLD
            } else if gate_open {
                GREEN
            } else {
                Color32::from_rgb(0x4b, 0x9b, 0x67)
            }
        } else if i == peak_i && peak_i > 1 {
            Color32::from_rgb(0xe8, 0xea, 0xee)
        } else {
            Color32::from_rgb(0x3a, 0x3d, 0x45)
        };
        p.rect_filled(seg, CornerRadius::same(2), col);
    }
}

/// Interactive Discord-style input sensitivity / threshold bar.
fn draw_threshold_bar(
    ui: &mut egui::Ui,
    threshold_db: &mut f32,
    level_db: f32,
    gate_open: bool,
    manual: bool,
    muted: bool,
) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::click_and_drag());
    let m = 8.0;
    let x0 = rect.left() + m;
    let x1 = rect.right() - m;
    let span_x = (x1 - x0).max(1.0);
    let cy = rect.center().y;
    let bar_h = 6.0;

    let mut changed = false;
    if manual && (resp.clicked() || resp.dragged()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let frac = ((pos.x - x0) / span_x).clamp(0.0, 1.0);
            *threshold_db = (DB_MIN + frac * (DB_MAX - DB_MIN)).round();
            changed = true;
        }
    }

    let db_to_x = |db: f32| {
        let f = ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
        x0 + f * span_x
    };

    let hx = db_to_x(*threshold_db);
    let lx = db_to_x(level_db);
    let p = ui.painter();

    if manual {
        p.rect_filled(
            Rect::from_min_max(Pos2::new(x0, cy - bar_h * 0.5), Pos2::new(hx, cy + bar_h * 0.5)),
            CornerRadius::same(3),
            Color32::from_rgb(0x5a, 0x47, 0x1d),
        );
        p.rect_filled(
            Rect::from_min_max(Pos2::new(hx, cy - bar_h * 0.5), Pos2::new(x1, cy + bar_h * 0.5)),
            CornerRadius::same(3),
            Color32::from_rgb(0x1d, 0x4f, 0x31),
        );
        if !muted {
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, cy - bar_h * 0.5),
                    Pos2::new(lx.min(hx), cy + bar_h * 0.5),
                ),
                CornerRadius::same(3),
                GOLD,
            );
            if lx > hx {
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(hx, cy - bar_h * 0.5),
                        Pos2::new(lx, cy + bar_h * 0.5),
                    ),
                    CornerRadius::same(3),
                    GREEN,
                );
            }
        }
        p.circle_filled(Pos2::new(hx, cy), 7.5, Color32::WHITE);
    } else {
        p.rect_filled(
            Rect::from_min_max(Pos2::new(x0, cy - bar_h * 0.5), Pos2::new(x1, cy + bar_h * 0.5)),
            CornerRadius::same(3),
            Color32::from_rgb(0x34, 0x36, 0x3c),
        );
        if !muted {
            p.rect_filled(
                Rect::from_min_max(Pos2::new(x0, cy - bar_h * 0.5), Pos2::new(lx, cy + bar_h * 0.5)),
                CornerRadius::same(3),
                if gate_open { GREEN } else { GOLD },
            );
        }
    }

    changed
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
    )
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
