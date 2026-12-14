use crate::audio::{
    audio_server_label, cleanup_platform_audio, default_input_name, default_output_name,
    ensure_virtual_device, find_virtual_cable, has_virtual_cable, is_virtual_device_name,
    list_input_devices, list_output_devices, AudioEngine,
};
use crate::config::{AppConfig, DenoiserKind, Lang, Preset};
use crate::dsp::{DB_MAX, DB_MIN};
use crate::hotkeys::{HotkeyAction, HotkeyController};
use crate::i18n::{text, Text};
use crate::icon::{grid_for_mood, pixel_rgba, MascotMood, TrayState};
use crate::logger::{self, DiagnosticHeader, LogLevel};
use crate::platform;
use crate::theme::{
    AccentPreset, CornerStyle, Palette, ThemePreset, UiCustomization, VisualizerStyle,
};
use crate::tray::{wake_window, TrayCommand, TrayController, TrayLabels};
use crate::updater::{
    self, ReleaseInfo, UpdateEvent, UpdateStage, CURRENT_VERSION, RELEASES_PAGE_URL,
};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    WarnPlus,
    ErrorOnly,
}

#[derive(Debug, Clone)]
enum UpdateUiState {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Busy(ReleaseInfo, UpdateStage),
    Error(Option<ReleaseInfo>, String),
}

pub struct ClearWaveApp {
    cfg: AppConfig,
    applied_ui: UiCustomization,
    engine: AudioEngine,
    inputs: Vec<String>,
    outputs: Vec<String>,
    has_vbcable: bool,
    advanced_open: bool,
    customize_open: bool,
    autostart: bool,

    // Logs & Diagnostics UI state
    logs_open: bool,
    log_filter: LogFilter,
    debug_logs: bool,
    copied_until: Option<Instant>,

    // Auto-update state
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,
    update_state: UpdateUiState,
    update_notes_open: bool,
    manual_update_check: bool,

    // Live UI animation & resize tracking
    smooth_level: f32,
    peak_level: f32,
    peak_vel: f32,
    anim_phase: f32,
    last_screen_size: Vec2,

    // Recording & playback
    rec_started: Option<Instant>,
    rec_saved_hint: bool,
    playing_processed: Option<bool>,

    // Tray & hotkeys
    window_wake: platform::WindowWake,
    tray: TrayController,
    hotkeys: HotkeyController,
    tray_rx: Receiver<TrayCommand>,
    hk_rx: Receiver<HotkeyAction>,
    quitting: bool,
    hidden_to_tray: bool,
    pending_focus_frames: u8,
}

impl ClearWaveApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start_in_tray: bool) -> Self {
        configure_fonts(&cc.egui_ctx);

        let mut cfg = AppConfig::load();
        cfg.ui.apply_to_ctx(&cc.egui_ctx);
        let applied_ui = cfg.ui.clone();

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
        if cfg.monitor.is_empty()
            || !outputs.contains(&cfg.monitor)
            || is_virtual_device_name(&cfg.monitor)
        {
            cfg.monitor = default_output_name()
                .or_else(|| {
                    outputs
                        .iter()
                        .find(|d| !is_virtual_device_name(d))
                        .cloned()
                })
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

        // Setup cross-platform system tray, single-instance wakeup IPC & global hotkeys
        let t = text(cfg.lang);
        let window_wake = platform::WindowWake::new(cc);
        let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
        let ipc_tx = tray_tx.clone();
        let ipc_wake = window_wake.clone();
        platform::spawn_show_listener(move || {
            let _ = ipc_tx.send(TrayCommand::ShowWindow);
            ipc_wake.wake_from_bg();
        });

        #[cfg(target_os = "linux")]
        {
            let sig_tx = tray_tx.clone();
            let sig_wake = window_wake.clone();
            let _ = std::thread::Builder::new()
                .name("clearwave-signal-watch".to_string())
                .spawn(move || loop {
                    if platform::terminate_requested() {
                        let _ = sig_tx.send(TrayCommand::Quit);
                        sig_wake.wake_from_bg();
                        std::thread::sleep(Duration::from_millis(1200));
                        cleanup_platform_audio();
                        logger::flush();
                        std::process::exit(0);
                    }
                    std::thread::sleep(Duration::from_millis(150));
                });
        }

        let initial_tray_state = if cfg.denoise {
            TrayState::Active
        } else {
            TrayState::Bypass
        };
        let tray = TrayController::new(
            TrayLabels::from(t),
            initial_tray_state,
            tray_tx,
            window_wake.clone(),
        );

        let (hk_tx, hk_rx) = mpsc::channel::<HotkeyAction>();
        let hotkeys =
            HotkeyController::new(cfg.hotkeys_enabled, hk_tx, window_wake.clone());

        let (update_tx, update_rx) = mpsc::channel::<UpdateEvent>();
        let update_state = if cfg.auto_check_updates {
            updater::check_for_updates_async(update_tx.clone(), window_wake.clone(), true);
            UpdateUiState::Checking
        } else {
            UpdateUiState::Idle
        };

        let mut hidden_to_tray = false;
        if start_in_tray {
            if tray.is_available() {
                if platform::is_wayland() {
                    // winit's set_visible(false) is a no-op on Wayland; minimize cleanly
                    // without suppressing UI rendering when restored from the panel/dock.
                    cc.egui_ctx
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                } else {
                    cc.egui_ctx
                        .send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    hidden_to_tray = true;
                    window_wake.set_hidden(true);
                    #[cfg(windows)]
                    window_wake.schedule_hidden_poke(Duration::from_millis(80));
                }
            } else {
                logger::warn(
                    "TRAY",
                    "--tray requested, but no system tray is active; keeping window visible",
                );
            }
        }

        let autostart = platform::autostart_get();
        Self {
            cfg,
            applied_ui,
            engine,
            inputs,
            outputs,
            has_vbcable,
            advanced_open: false,
            customize_open: false,
            autostart,
            logs_open: false,
            log_filter: LogFilter::All,
            debug_logs: logger::is_debug_enabled(),
            copied_until: None,
            update_tx,
            update_rx,
            update_state,
            update_notes_open: false,
            manual_update_check: false,
            smooth_level: 0.0,
            peak_level: 0.0,
            peak_vel: 0.0,
            anim_phase: 0.0,
            last_screen_size: Vec2::ZERO,
            rec_started: None,
            rec_saved_hint: false,
            playing_processed: None,
            window_wake,
            tray,
            hotkeys,
            tray_rx,
            hk_rx,
            quitting: false,
            hidden_to_tray,
            pending_focus_frames: 0,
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
        #[cfg(target_os = "linux")]
        if !self.has_vbcable {
            let _ = ensure_virtual_device();
        }
        self.inputs = list_input_devices();
        self.outputs = list_output_devices();
        self.has_vbcable = has_virtual_cable(&self.outputs);
        if !self.inputs.contains(&self.cfg.mic) {
            self.cfg.mic = default_input_name()
                .or_else(|| self.inputs.first().cloned())
                .unwrap_or_default();
        }
        if !self.outputs.contains(&self.cfg.monitor) || is_virtual_device_name(&self.cfg.monitor) {
            self.cfg.monitor = default_output_name()
                .or_else(|| {
                    self.outputs
                        .iter()
                        .find(|d| !is_virtual_device_name(d))
                        .cloned()
                })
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
        logger::info(
            "USER",
            if next {
                "Microphone muted"
            } else {
                "Microphone unmuted"
            },
        );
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

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if platform::is_wayland() {
            // Wayland does not support hiding top-level windows via set_visible(false);
            // minimize instead and keep rendering enabled so restoring never shows a blank window.
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            return;
        }
        self.hidden_to_tray = true;
        self.pending_focus_frames = 0;
        self.window_wake.set_hidden(true);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        #[cfg(windows)]
        {
            // After ShowWindow(SW_HIDE) + WM_KILLFOCUS settle, deliver one native WM_PAINT
            // so eframe resets ControlFlow::Poll back to ControlFlow::Wait (0% idle CPU).
            self.window_wake
                .schedule_hidden_poke(Duration::from_millis(80));
            if let Some(started) = self.rec_started {
                let remaining = Duration::from_secs(8)
                    .saturating_sub(started.elapsed())
                    .saturating_add(Duration::from_millis(50));
                self.window_wake.schedule_hidden_poke(remaining);
            }
        }
    }

    fn restore_from_tray(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = false;
        self.window_wake.set_hidden(false);
        wake_window(ctx);
        #[cfg(target_os = "linux")]
        if !platform::is_wayland() {
            // On X11, set_visible(true) transitions to Visibility::YesWait until MapNotify
            // arrives, so same-frame Focus is ignored by winit; retry focus after mapping.
            self.pending_focus_frames = 3;
        }
    }

    fn trigger_update_check(&mut self, _ctx: &egui::Context) {
        self.manual_update_check = true;
        self.update_state = UpdateUiState::Checking;
        updater::check_for_updates_async(
            self.update_tx.clone(),
            self.window_wake.clone(),
            false,
        );
    }

    fn start_self_update(&mut self, info: ReleaseInfo, _ctx: &egui::Context) {
        self.update_state = UpdateUiState::Busy(info.clone(), UpdateStage::Downloading);
        updater::perform_self_update_async(info, self.update_tx.clone(), self.window_wake.clone());
    }

    fn shutdown_and_exit(&mut self, ctx: &egui::Context) {
        if self.quitting {
            return;
        }
        let was_hidden = self.hidden_to_tray;
        logger::info("APP", "Shutting down ClearWave");
        self.quitting = true;
        self.cfg.save();
        self.engine.stop();
        self.tray.shutdown();
        cleanup_platform_audio();
        logger::flush();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        #[cfg(windows)]
        if was_hidden {
            // Deliver one more WM_PAINT so eframe processes ViewportEvent::Close immediately
            // without flashing the hidden window on screen.
            self.window_wake
                .schedule_hidden_poke(Duration::from_millis(20));
        }
        #[cfg(not(windows))]
        let _ = was_hidden;
        // Watchdog in case the windowing backend stalls on Close
        let _ = std::thread::Builder::new()
            .name("clearwave-exit-watchdog".to_string())
            .spawn(|| {
                std::thread::sleep(Duration::from_millis(800));
                std::process::exit(0);
            });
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
                    self.restore_from_tray(ctx);
                }
                TrayCommand::OpenLogs => {
                    self.logs_open = true;
                    self.restore_from_tray(ctx);
                }
                TrayCommand::ToggleMute => self.toggle_mute(),
                TrayCommand::ToggleDenoise => self.toggle_denoise(),
                TrayCommand::Quit => {
                    self.shutdown_and_exit(ctx);
                    return;
                }
            }
        }
        while let Ok(ev) = self.update_rx.try_recv() {
            match ev {
                UpdateEvent::UpToDate => {
                    self.update_state = if self.manual_update_check {
                        UpdateUiState::UpToDate
                    } else {
                        UpdateUiState::Idle
                    };
                    self.manual_update_check = false;
                }
                UpdateEvent::Available(info) => {
                    if self.manual_update_check {
                        if !self.cfg.dismissed_update_version.is_empty() {
                            self.cfg.dismissed_update_version.clear();
                            self.cfg.save();
                        }
                        self.manual_update_check = false;
                    }
                    self.update_state = UpdateUiState::Available(info);
                }
                UpdateEvent::Progress(stage) => {
                    if let UpdateUiState::Busy(info, _) | UpdateUiState::Available(info) =
                        self.update_state.clone()
                    {
                        self.update_state = UpdateUiState::Busy(info, stage);
                    }
                }
                UpdateEvent::ReadyToRestart => {
                    self.shutdown_and_exit(ctx);
                    return;
                }
                UpdateEvent::Error(err) => {
                    let prev_info = match &self.update_state {
                        UpdateUiState::Busy(info, _)
                        | UpdateUiState::Available(info)
                        | UpdateUiState::Error(Some(info), _) => Some(info.clone()),
                        _ => None,
                    };
                    if self.manual_update_check || prev_info.is_some() {
                        self.update_state = UpdateUiState::Error(prev_info, err);
                    } else {
                        self.update_state = UpdateUiState::Idle;
                    }
                    self.manual_update_check = false;
                }
            }
        }
    }

    fn apply_ui_if_changed(&mut self, ctx: &egui::Context) {
        if self.cfg.ui != self.applied_ui {
            self.cfg.ui.apply_to_ctx(ctx);
            self.applied_ui = self.cfg.ui.clone();
            self.cfg.save();
            ctx.request_repaint();
        }
    }
}

impl eframe::App for ClearWaveApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_bg_events(ctx);
        if self.quitting {
            return;
        }

        // If the OS or window manager restored/focused the window externally,
        // never stay stuck in the hidden early-return state showing a blank frame.
        let gained_focus = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(true)))
        });
        if self.hidden_to_tray && gained_focus {
            self.hidden_to_tray = false;
            self.window_wake.set_hidden(false);
        }

        if self.pending_focus_frames > 0 && !self.hidden_to_tray {
            self.pending_focus_frames -= 1;
            if self.pending_focus_frames == 0 && !ctx.input(|i| i.focused) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }

        // Respect close_to_tray setting & real system tray availability
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.cfg.close_to_tray && self.tray.is_available() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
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
            self.engine.stop_playback();
            self.playing_processed = None;
        }

        // Sleep quietly when hidden (on Windows, avoid request_repaint_after while hidden
        // so eframe never enters a 100% CPU ControlFlow::Poll spin).
        if self.hidden_to_tray {
            #[cfg(windows)]
            if let Some(started) = self.rec_started {
                let remaining = Duration::from_secs(8)
                    .saturating_sub(started.elapsed())
                    .saturating_add(Duration::from_millis(50));
                self.window_wake.schedule_hidden_poke(remaining);
            }
            #[cfg(not(windows))]
            if self.rec_started.is_some() || self.playing_processed.is_some() {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            return;
        }

        // Force clean immediate relayout on window maximize/fullscreen/restore transitions
        let screen_rect = ctx.screen_rect();
        if (screen_rect.size() - self.last_screen_size).length_sq() > 1.0 {
            self.last_screen_size = screen_rect.size();
            ctx.request_repaint();
        }

        self.apply_ui_if_changed(ctx);
        let pal = self.cfg.ui.palette();
        let compact = self.cfg.ui.compact_mode;
        let t = text(self.cfg.lang);

        let raw_level_db = self.engine.live.level_db();
        let level_db = if raw_level_db.is_finite() {
            raw_level_db.clamp(DB_MIN, DB_MAX)
        } else {
            DB_MIN
        };
        let gate_open = self.engine.live.gate_open.load(Ordering::Relaxed);
        let muted = self.engine.live.muted.load(Ordering::Relaxed);
        let latency_ms = self.engine.live.latency_ms();
        let active_engine = *self.engine.live.active_engine.lock().unwrap();
        let waveform = *self.engine.live.waveform.lock().unwrap();
        let err_msg = self.engine.live.error.lock().unwrap().clone();

        // Update meter physics (NaN-safe)
        let target = ((level_db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
        let alpha = if target > self.smooth_level { 0.45 } else { 0.18 };
        if !self.smooth_level.is_finite() {
            self.smooth_level = 0.0;
        }
        self.smooth_level = (self.smooth_level + (target - self.smooth_level) * alpha).clamp(0.0, 1.0);
        if !self.peak_level.is_finite() || self.smooth_level >= self.peak_level {
            self.peak_level = self.smooth_level;
            self.peak_vel = 0.0;
        } else {
            self.peak_vel += 0.0014;
            self.peak_level = (self.peak_level - self.peak_vel).max(self.smooth_level);
        }
        self.anim_phase += if gate_open && !muted { 0.14 } else { 0.05 };
        if self.anim_phase > 10_000.0 {
            self.anim_phase = 0.0;
        }
        self.update_tray_icon();

        let margin_x = if compact { 12 } else { 16 };
        let margin_y = if compact { 10 } else { 14 };
        let panel_frame = egui::Frame::NONE
            .fill(pal.bg)
            .inner_margin(egui::Margin::symmetric(margin_x, margin_y));

        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ctx, |ui| {
                // Strictly clamp content width to current viewport width so maximize -> restore
                // NEVER ratchets or hides right-aligned controls.
                let panel_w = ui.available_width().max(240.0);
                let max_col_w = panel_w.min(680.0);

                egui::ScrollArea::vertical()
                    .id_salt("main_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width().min(panel_w).max(240.0);
                        let content_w = avail_w.min(max_col_w);
                        let side_pad = ((avail_w - content_w) * 0.5).max(0.0);

                        ui.horizontal(|ui| {
                            if side_pad > 0.5 {
                                ui.add_space(side_pad);
                            }
                            ui.allocate_ui_with_layout(
                                Vec2::new(content_w, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_min_width(content_w);
                                    ui.set_max_width(content_w);
                                    self.render_main_ui(
                                        ui,
                                        ctx,
                                        content_w,
                                        &pal,
                                        t,
                                        level_db,
                                        gate_open,
                                        muted,
                                        latency_ms,
                                        active_engine,
                                        &waveform,
                                        &err_msg,
                                    );
                                },
                            );
                        });
                    });
            });

        // ── FLOATING LOG VIEWER & DIAGNOSTICS WINDOW ──
        if self.logs_open {
            self.render_logs_window(ctx, &pal, t, active_engine, latency_ms);
        }

        // ── FLOATING UPDATE RELEASE NOTES MODAL ──
        if self.update_notes_open {
            self.render_update_notes_window(ctx, &pal, t);
        }

        // Keep smooth animation only while visible and not transitioning to hidden/quitting
        if !self.hidden_to_tray && !self.quitting {
            ctx.request_repaint_after(Duration::from_millis(22));
        }
    }
}

impl ClearWaveApp {
    #[allow(clippy::too_many_arguments)]
    fn render_main_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        content_w: f32,
        pal: &Palette,
        t: &Text,
        level_db: f32,
        gate_open: bool,
        muted: bool,
        latency_ms: f32,
        active_engine: crate::config::DenoiserKind,
        waveform: &[f32; 48],
        err_msg: &str,
    ) {
        let compact = self.cfg.ui.compact_mode;
        let gap_y = if compact { 6.0 } else { 8.0 };

        // ── 1. HEADER ──
        let header_h = if self.cfg.ui.show_mascot { 48.0 } else { 38.0 };
        bounded_row(ui, content_w, header_h, |ui| {
            if self.cfg.ui.show_mascot {
                draw_animated_logo(ui, self.anim_phase, self.smooth_level, gate_open, muted, pal);
                ui.add_space(6.0);
            }
            ui.vertical(|ui| {
                ui.add_space(1.0);
                ui.label(
                    egui::RichText::new("ClearWave")
                        .size(if compact { 16.5 } else { 18.0 })
                        .strong()
                        .color(pal.text),
                );
                let (badge_txt, badge_col) = if muted {
                    (
                        format!("● {} • {}", t.muted_badge, active_engine.short_name()),
                        pal.red,
                    )
                } else {
                    (
                        format!("● {} • ~{:.0} ms", active_engine.short_name(), latency_ms),
                        if self.cfg.denoise { pal.green } else { pal.gold },
                    )
                };
                ui.label(egui::RichText::new(badge_txt).size(11.5).color(badge_col));
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let lang_label = match self.cfg.lang {
                    Lang::Ru => "EN",
                    Lang::En => "RU",
                };
                if small_btn(ui, lang_label, 30.0, pal, false).clicked() {
                    self.cfg.lang = match self.cfg.lang {
                        Lang::Ru => Lang::En,
                        Lang::En => Lang::Ru,
                    };
                    self.cfg.save();
                    self.tray.set_labels(TrayLabels::from(text(self.cfg.lang)));
                }
                if icon_btn_palette(ui, pal, self.customize_open)
                    .on_hover_text(t.customize_tip)
                    .clicked()
                {
                    self.customize_open = !self.customize_open;
                }
                if small_btn(ui, "↻", 26.0, pal, false)
                    .on_hover_text(t.refresh_tip)
                    .clicked()
                {
                    self.refresh_devices();
                }
                if self.tray.is_available() {
                    if icon_btn_tray(ui, pal)
                        .on_hover_text(t.hide_to_tray_tip)
                        .clicked()
                    {
                        self.hide_to_tray(ctx);
                    }
                }
            });
        });

        ui.add_space(gap_y);

        // ── UPDATE NOTIFICATION BANNER ──
        if self.render_update_banner(ui, ctx, content_w, pal, t) {
            ui.add_space(gap_y);
        }

        // ── VB-CABLE / VIRTUAL MIC WARNING (only when missing) ──
        if !self.has_vbcable {
            egui::Frame::NONE
                .fill(pal.warn_bg)
                .stroke(Stroke::new(1.0_f32, pal.warn_border))
                .corner_radius(CornerRadius::same(pal.card_radius))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    let inner_w = (content_w - 20.0).max(160.0);
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(t.vbcable_warn)
                                .size(11.5)
                                .color(pal.gold),
                        );
                        ui.add_space(6.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(t.install_vbcable)
                                        .size(11.5)
                                        .color(crate::theme::contrasting_text(pal.gold))
                                        .strong(),
                                )
                                .fill(pal.gold)
                                .corner_radius(CornerRadius::same(pal.small_radius)),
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
                    });
                });
            ui.add_space(gap_y);
        }

        // ── 2. LIVE VISUALIZER + THRESHOLD BAR ──
        card_box(ui, content_w, pal, compact, false, |ui, inner_w| {
            draw_visualizer(
                ui,
                inner_w,
                self.cfg.ui.visualizer,
                waveform,
                self.smooth_level,
                self.peak_level,
                level_db,
                gate_open,
                muted,
                self.anim_phase,
                pal,
            );
            ui.add_space(if compact { 4.0 } else { 6.0 });
            if draw_threshold_bar(
                ui,
                inner_w,
                &mut self.cfg.threshold_db,
                level_db,
                gate_open,
                !self.cfg.auto_gate,
                muted,
                pal,
            ) {
                self.sync_params();
            }
        });

        ui.add_space(gap_y);

        // ── INLINE INTERFACE CUSTOMIZATION DRAWER (LIVE PREVIEW!) ──
        if self.customize_open {
            self.render_customize_card(ui, content_w, pal, t);
            ui.add_space(gap_y);
        }

        // ── 3. PRIMARY ACTIONS: MUTE + MIC TEST ──
        let btn_h = if compact { 30.0 } else { 34.0 };
        bounded_row(ui, content_w, btn_h, |ui| {
            let gap = ui.spacing().item_spacing.x;
            let w_mute = ((content_w - gap) * 0.62).max(100.0);
            let w_test = (content_w - gap - w_mute).max(70.0);

            let (m_txt, m_fill, m_fg) = if muted {
                (t.muted, pal.red, crate::theme::contrasting_text(pal.red))
            } else {
                (t.mute, pal.input_bg, pal.text)
            };
            let m_btn = egui::Button::new(
                egui::RichText::new(m_txt).size(13.0).strong().color(m_fg),
            )
            .fill(m_fill)
            .stroke(Stroke::new(1.0_f32, if muted { pal.red } else { pal.border }))
            .corner_radius(CornerRadius::same(pal.btn_radius))
            .min_size(Vec2::new(w_mute, btn_h));
            if ui.add_sized([w_mute, btn_h], m_btn).clicked() {
                self.toggle_mute();
            }

            let mon_on = self.engine.live.monitor_on.load(Ordering::Relaxed);
            let (t_txt, t_fill, t_fg) = if mon_on {
                (t.stop, pal.red, crate::theme::contrasting_text(pal.red))
            } else {
                (t.test_mic, pal.accent, pal.accent_text)
            };
            let t_btn = egui::Button::new(
                egui::RichText::new(t_txt).size(13.0).strong().color(t_fg),
            )
            .fill(t_fill)
            .corner_radius(CornerRadius::same(pal.btn_radius))
            .min_size(Vec2::new(w_test, btn_h));
            if ui.add_sized([w_test, btn_h], t_btn).clicked() {
                self.engine.live.monitor_on.store(!mon_on, Ordering::Relaxed);
            }
        });

        ui.add_space(gap_y);

        // ── 4. PRESETS STRIP (optional via customization) ──
        if self.cfg.ui.show_presets {
            let ph = if compact { 25.0 } else { 28.0 };
            bounded_row(ui, content_w, ph, |ui| {
                let gap = ui.spacing().item_spacing.x;
                let pw = ((content_w - 2.0 * gap) / 3.0).max(60.0);
                for (preset, label) in [
                    (Preset::Calls, t.preset_calls),
                    (Preset::Gaming, t.preset_gaming),
                    (Preset::Stream, t.preset_stream),
                ] {
                    let btn = egui::Button::new(
                        egui::RichText::new(label).size(12.0).color(pal.text),
                    )
                    .fill(pal.input_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.btn_radius));
                    if ui.add_sized([pw, ph], btn).clicked() {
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
            ui.add_space(gap_y);
        }

        // ── 5. NOISE SUPPRESSION CARD ──
        card_box(ui, content_w, pal, compact, false, |ui, inner_w| {
            let mut changed = false;
            bounded_row(ui, inner_w, 22.0, |ui| {
                ui.label(
                    egui::RichText::new(t.denoise)
                        .size(13.5)
                        .strong()
                        .color(pal.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_toggle(ui, &mut self.cfg.denoise, pal) {
                        changed = true;
                    }
                });
            });

            ui.add_space(if compact { 4.0 } else { 6.0 });
            bounded_row(ui, inner_w, 24.0, |ui| {
                ui.label(egui::RichText::new(t.engine).size(12.0).color(pal.muted_txt));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cb_w = (inner_w - 80.0).clamp(130.0, 220.0);
                    egui::ComboBox::from_id_salt("engine_combo")
                        .width(cb_w)
                        .selected_text(self.cfg.denoiser.label())
                        .show_ui(ui, |ui| {
                            for kind in DenoiserKind::ALL {
                                if ui
                                    .selectable_value(&mut self.cfg.denoiser, kind, kind.label())
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
            });

            ui.add_space(4.0);
            bounded_row(ui, inner_w, 22.0, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{}  {:.0}%",
                        t.strength,
                        self.cfg.denoise_mix * 100.0
                    ))
                    .size(12.0)
                    .color(pal.muted_txt),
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

        ui.add_space(gap_y);

        // ── 6. VOICE CLEANUP, LATENCY & VOLUME CARD (STATELESS 2-COL LAYOUT) ──
        card_box(ui, content_w, pal, compact, false, |ui, inner_w| {
            let mut changed = false;
            let mut restart_needed = false;

            // Replaces egui::Grid completely so column widths NEVER stick after maximize -> restore
            let (hpf_ch, agc_ch) = toggle_pair_row(
                ui,
                inner_w,
                pal,
                t.hpf,
                &mut self.cfg.hpf_enabled,
                t.agc,
                &mut self.cfg.compressor_enabled,
            );
            if hpf_ch || agc_ch {
                changed = true;
            }
            ui.add_space(if compact { 4.0 } else { 6.0 });
            let (ll_ch, ag_ch) = toggle_pair_row(
                ui,
                inner_w,
                pal,
                t.ultra_low,
                &mut self.cfg.ultra_low_latency,
                t.auto_gate,
                &mut self.cfg.auto_gate,
            );
            if ll_ch {
                changed = true;
                restart_needed = true;
            }
            if ag_ch {
                changed = true;
            }

            ui.add_space(if compact { 6.0 } else { 8.0 });
            let col_gap = 12.0;
            let col_w = ((inner_w - col_gap) * 0.5).max(100.0);
            bounded_row(ui, inner_w, 38.0, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 38.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(col_w);
                        let mut g = (self.cfg.mic_gain * 100.0).round();
                        ui.label(
                            egui::RichText::new(format!("{}  {:.0}%", t.mic_vol, g))
                                .size(11.5)
                                .color(pal.muted_txt),
                        );
                        ui.spacing_mut().slider_width = (col_w - 8.0).max(60.0);
                        if ui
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
                    },
                );
                ui.add_space(col_gap);
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 38.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(col_w);
                        let mut mg = (self.cfg.monitor_gain * 100.0).round();
                        ui.label(
                            egui::RichText::new(format!("{}  {:.0}%", t.mon_vol, mg))
                                .size(11.5)
                                .color(pal.muted_txt),
                        );
                        ui.spacing_mut().slider_width = (col_w - 8.0).max(60.0);
                        if ui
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
                    },
                );
            });

            if restart_needed {
                self.cfg.save();
                self.restart_audio();
            } else if changed {
                self.sync_params();
            }
        });

        ui.add_space(gap_y);

        // ── 7. DEVICES CARD ──
        card_box(ui, content_w, pal, compact, false, |ui, inner_w| {
            let mut dev_changed = false;
            let label_w = 88.0;
            let cw = (inner_w - label_w - ui.spacing().item_spacing.x).max(110.0);
            let max_chars = ((cw / 7.2) as usize).clamp(18, 48);

            bounded_row(ui, inner_w, 24.0, |ui| {
                left_label(ui, label_w, t.mic, 12.0, pal.muted_txt);
                egui::ComboBox::from_id_salt("mic_cb")
                    .width(cw)
                    .selected_text(truncate(&self.cfg.mic, max_chars))
                    .show_ui(ui, |ui| {
                        for d in &self.inputs {
                            if ui.selectable_value(&mut self.cfg.mic, d.clone(), d).changed() {
                                dev_changed = true;
                            }
                        }
                    });
            });
            ui.add_space(4.0);
            bounded_row(ui, inner_w, 24.0, |ui| {
                left_label(ui, label_w, t.output, 12.0, pal.muted_txt);
                let out_label = if self.cfg.output.is_empty() || self.cfg.output == "__none__" {
                    t.no_out.to_string()
                } else {
                    truncate(&self.cfg.output, max_chars)
                };
                egui::ComboBox::from_id_salt("out_cb")
                    .width(cw)
                    .selected_text(out_label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut self.cfg.output, "__none__".to_string(), t.no_out)
                            .changed()
                        {
                            dev_changed = true;
                        }
                        for d in &self.outputs {
                            if ui
                                .selectable_value(&mut self.cfg.output, d.clone(), d)
                                .changed()
                            {
                                dev_changed = true;
                            }
                        }
                    });
            });
            ui.add_space(4.0);
            bounded_row(ui, inner_w, 24.0, |ui| {
                left_label(ui, label_w, t.monitor, 12.0, pal.muted_txt);
                let mon_candidates: Vec<&String> = self
                    .outputs
                    .iter()
                    .filter(|d| !is_virtual_device_name(d))
                    .collect();
                let list_ref: Vec<&String> = if mon_candidates.is_empty() {
                    self.outputs.iter().collect()
                } else {
                    mon_candidates
                };
                egui::ComboBox::from_id_salt("mon_cb")
                    .width(cw)
                    .selected_text(truncate(&self.cfg.monitor, max_chars))
                    .show_ui(ui, |ui| {
                        for d in list_ref {
                            if ui
                                .selectable_value(&mut self.cfg.monitor, d.clone(), d)
                                .changed()
                            {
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

        ui.add_space(gap_y);

        // ── 8. COLLAPSIBLE ADVANCED & RECORDING TEST ──
        let arrow = if self.advanced_open { "▾" } else { "▸" };
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(format!("{arrow} {}", t.advanced))
                        .size(12.5)
                        .color(pal.muted_txt),
                )
                .fill(Color32::TRANSPARENT),
            )
            .clicked()
        {
            self.advanced_open = !self.advanced_open;
        }

        if self.advanced_open {
            ui.add_space(4.0);
            card_box(ui, content_w, pal, compact, false, |ui, inner_w| {
                let mut changed = false;

                bounded_row(ui, inner_w, 22.0, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{}  {:.0} Hz",
                            t.hpf_cutoff, self.cfg.hpf_cutoff
                        ))
                        .size(12.0)
                        .color(pal.muted_txt),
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

                bounded_row(ui, inner_w, 22.0, |ui| {
                    ui.label(
                        egui::RichText::new(format!("{}  {} ms", t.gate_hold, self.cfg.hold_ms))
                            .size(12.0)
                            .color(pal.muted_txt),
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

                bounded_row(ui, inner_w, 22.0, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{}  {} ms",
                            t.gate_release, self.cfg.release_ms
                        ))
                        .size(12.0)
                        .color(pal.muted_txt),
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
                if ui
                    .checkbox(&mut self.cfg.hotkeys_enabled, t.hotkeys)
                    .changed()
                {
                    self.sync_hotkeys();
                    changed = true;
                }
                let tray_ok = self.tray.is_available();
                let close_resp = ui
                    .add_enabled(
                        tray_ok || self.cfg.close_to_tray,
                        egui::Checkbox::new(&mut self.cfg.close_to_tray, t.close_to_tray),
                    )
                    .on_hover_text(if tray_ok {
                        t.close_to_tray_tip
                    } else {
                        t.tray_unavailable_hint
                    });
                if close_resp.changed() {
                    if !tray_ok {
                        self.cfg.close_to_tray = false;
                    }
                    changed = true;
                }
                if ui.checkbox(&mut self.autostart, t.autostart).changed() {
                    platform::autostart_set(self.autostart);
                    logger::info("APP", format!("Autostart set to {}", self.autostart));
                }
                if ui
                    .checkbox(&mut self.cfg.auto_check_updates, t.auto_check_updates)
                    .changed()
                {
                    changed = true;
                }

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(format!("≡ {}", t.logs_btn))
                                    .size(12.0)
                                    .color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        self.logs_open = !self.logs_open;
                    }

                    let checking = matches!(
                        self.update_state,
                        UpdateUiState::Checking | UpdateUiState::Busy(_, _)
                    );
                    let upd_lbl = if matches!(self.update_state, UpdateUiState::Checking) {
                        t.checking_updates
                    } else {
                        t.check_updates_btn
                    };
                    if ui
                        .add_enabled(
                            !checking,
                            egui::Button::new(
                                egui::RichText::new(upd_lbl).size(12.0).color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        self.trigger_update_check(ctx);
                    }

                    ui.label(
                        egui::RichText::new(format!("v{CURRENT_VERSION}"))
                            .size(11.0)
                            .color(pal.muted_txt),
                    );
                });

                if matches!(self.update_state, UpdateUiState::UpToDate) {
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(format!("✓ {} (v{CURRENT_VERSION})", t.up_to_date))
                            .size(11.0)
                            .color(pal.green),
                    );
                }

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                // 8s Before/After Recording Controls (wraps cleanly on narrow windows)
                ui.horizontal_wrapped(|ui| {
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
                                egui::RichText::new(rec_label)
                                    .size(12.0)
                                    .color(pal.accent_text),
                            )
                            .fill(pal.accent)
                            .corner_radius(CornerRadius::same(pal.small_radius)),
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
                            egui::Button::new(
                                egui::RichText::new(raw_lbl).size(12.0).color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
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
                            egui::Button::new(
                                egui::RichText::new(proc_lbl).size(12.0).color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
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
                            egui::Button::new(
                                egui::RichText::new(t.open_folder)
                                    .size(12.0)
                                    .color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        let desk = platform::desktop_dir();
                        platform::open_shell(&desk.to_string_lossy());
                    }
                });

                if self.rec_saved_hint {
                    ui.add_space(3.0);
                    ui.label(egui::RichText::new(t.saved_to).size(11.0).color(pal.green));
                }

                if changed {
                    self.sync_params();
                }
            });
        }

        if !err_msg.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(err_msg).size(11.5).color(pal.red));
        }
    }

    /// Renders the live Interface Customization card directly below the visualizer.
    fn render_customize_card(
        &mut self,
        ui: &mut egui::Ui,
        content_w: f32,
        pal: &Palette,
        t: &Text,
    ) {
        let lang = self.cfg.lang;
        card_box(ui, content_w, pal, self.cfg.ui.compact_mode, true, |ui, inner_w| {
            // Header row
            bounded_row(ui, inner_w, 24.0, |ui| {
                ui.label(
                    egui::RichText::new(t.customize_title)
                        .size(13.0)
                        .strong()
                        .color(pal.text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(t.done)
                                    .size(11.5)
                                    .strong()
                                    .color(pal.accent_text),
                            )
                            .fill(pal.accent)
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        self.customize_open = false;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(t.reset_ui)
                                    .size(11.5)
                                    .color(pal.muted_txt),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        self.cfg.ui = UiCustomization::default();
                    }
                });
            });

            ui.add_space(6.0);

            // 1. Themes (2 rows of 3 clickable color-swatch tiles)
            ui.label(
                egui::RichText::new(t.theme_label)
                    .size(11.5)
                    .color(pal.muted_txt),
            );
            ui.add_space(3.0);
            let gap = 6.0;
            let tile_w = ((inner_w - 2.0 * gap) / 3.0).max(80.0);
            for chunk in ThemePreset::ALL.chunks(3) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &preset in chunk {
                        let sel = self.cfg.ui.theme == preset;
                        if theme_tile(ui, tile_w, preset, lang, sel, pal).clicked() {
                            self.cfg.ui.theme = preset;
                        }
                    }
                });
                ui.add_space(4.0);
            }

            ui.add_space(3.0);

            // 2. Accent color swatches + custom RGB picker
            ui.label(
                egui::RichText::new(t.accent_label)
                    .size(11.5)
                    .color(pal.muted_txt),
            );
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                for &acc in &AccentPreset::SWATCHES {
                    let swatch_col = acc.color(self.cfg.ui.theme, self.cfg.ui.custom_accent_rgb);
                    let sel = self.cfg.ui.accent == acc;
                    if accent_dot(ui, swatch_col, sel, pal)
                        .on_hover_text(acc.tip(lang))
                        .clicked()
                    {
                        self.cfg.ui.accent = acc;
                    }
                }
                let mut rgb = self.cfg.ui.custom_accent_rgb;
                let resp = ui
                    .color_edit_button_srgb(&mut rgb)
                    .on_hover_text(AccentPreset::Custom.tip(lang));
                if resp.changed() {
                    self.cfg.ui.custom_accent_rgb = rgb;
                    self.cfg.ui.accent = AccentPreset::Custom;
                }
            });

            ui.add_space(6.0);

            // 3. Visualizer Style (3 segmented buttons)
            bounded_row(ui, inner_w, 24.0, |ui| {
                ui.label(
                    egui::RichText::new(t.visualizer_label)
                        .size(11.5)
                        .color(pal.muted_txt),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for &style in VisualizerStyle::ALL.iter().rev() {
                        let sel = self.cfg.ui.visualizer == style;
                        if seg_pill(ui, style.label(lang), sel, pal).clicked() {
                            self.cfg.ui.visualizer = style;
                        }
                    }
                });
            });

            ui.add_space(4.0);

            // 4. Corner Style (3 segmented buttons)
            bounded_row(ui, inner_w, 24.0, |ui| {
                ui.label(
                    egui::RichText::new(t.corners_label)
                        .size(11.5)
                        .color(pal.muted_txt),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for &cs in CornerStyle::ALL.iter().rev() {
                        let sel = self.cfg.ui.corners == cs;
                        if seg_pill(ui, cs.label(lang), sel, pal).clicked() {
                            self.cfg.ui.corners = cs;
                        }
                    }
                });
            });

            ui.add_space(4.0);

            // 5. UI Scale slider (85% - 130%)
            bounded_row(ui, inner_w, 22.0, |ui| {
                let mut pct = (self.cfg.ui.sanitized_scale() * 100.0).round();
                ui.label(
                    egui::RichText::new(format!("{}  {:.0}%", t.ui_scale_label, pct))
                        .size(11.5)
                        .color(pal.muted_txt),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Slider::new(&mut pct, 85.0..=130.0)
                                .step_by(5.0)
                                .show_value(false)
                                .trailing_fill(true),
                        )
                        .changed()
                    {
                        self.cfg.ui.ui_scale = (pct / 100.0).clamp(0.85, 1.30);
                    }
                });
            });

            ui.add_space(4.0);

            // 6. Layout toggles
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.cfg.ui.compact_mode, t.compact_mode);
                ui.checkbox(&mut self.cfg.ui.show_mascot, t.show_mascot);
                ui.checkbox(&mut self.cfg.ui.show_presets, t.show_presets);
            });
        });
    }

    /// Renders the auto-update banner if a newer release is available, busy, or errored.
    /// Returns `true` if the banner was rendered.
    fn render_update_banner(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        content_w: f32,
        pal: &Palette,
        t: &Text,
    ) -> bool {
        let state = self.update_state.clone();
        match state {
            UpdateUiState::Available(info) => {
                if !self.manual_update_check && self.cfg.dismissed_update_version == info.version {
                    return false;
                }
                let banner_bg = lerp_color(pal.card, pal.accent, if pal.is_light { 0.12 } else { 0.18 });
                egui::Frame::NONE
                    .fill(banner_bg)
                    .stroke(Stroke::new(1.0_f32, pal.accent))
                    .corner_radius(CornerRadius::same(pal.card_radius))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        let inner_w = (content_w - 20.0).max(160.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        bounded_row(ui, inner_w, 22.0, |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "★ {} v{}",
                                    t.update_available, info.version
                                ))
                                .size(12.0)
                                .strong()
                                .color(pal.text),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("✕")
                                                .size(11.0)
                                                .color(pal.muted_txt),
                                        )
                                        .fill(Color32::TRANSPARENT),
                                    )
                                    .on_hover_text(t.update_dismiss_tip)
                                    .clicked()
                                {
                                    self.cfg.dismissed_update_version = info.version.clone();
                                    self.manual_update_check = false;
                                    self.cfg.save();
                                }
                            });
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if info.can_self_update {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(t.update_now)
                                                .size(11.5)
                                                .strong()
                                                .color(pal.accent_text),
                                        )
                                        .fill(pal.accent)
                                        .corner_radius(CornerRadius::same(pal.small_radius)),
                                    )
                                    .clicked()
                                {
                                    self.start_self_update(info.clone(), ctx);
                                }
                            } else {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(t.update_open_release)
                                                .size(11.5)
                                                .strong()
                                                .color(pal.accent_text),
                                        )
                                        .fill(pal.accent)
                                        .corner_radius(CornerRadius::same(pal.small_radius)),
                                    )
                                    .clicked()
                                {
                                    platform::open_shell(&info.html_url);
                                }
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(t.update_notes)
                                            .size(11.5)
                                            .color(pal.text),
                                    )
                                    .fill(pal.input_bg)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(pal.small_radius)),
                                )
                                .clicked()
                            {
                                self.update_notes_open = true;
                            }
                        });
                        if !info.can_self_update {
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(t.update_manual_hint)
                                    .size(10.5)
                                    .color(pal.muted_txt),
                            );
                        }
                    });
                true
            }
            UpdateUiState::Busy(info, stage) => {
                let status_txt = match stage {
                    UpdateStage::Downloading => t.update_downloading,
                    UpdateStage::Verifying => t.update_verifying,
                    UpdateStage::Installing => t.update_installing,
                };
                egui::Frame::NONE
                    .fill(pal.card)
                    .stroke(Stroke::new(1.0_f32, pal.accent))
                    .corner_radius(CornerRadius::same(pal.card_radius))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        let inner_w = (content_w - 20.0).max(160.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(format!("v{}: {status_txt}", info.version))
                                    .size(12.0)
                                    .color(pal.text),
                            );
                        });
                    });
                true
            }
            UpdateUiState::Error(maybe_info, err) => {
                egui::Frame::NONE
                    .fill(pal.warn_bg)
                    .stroke(Stroke::new(1.0_f32, pal.red))
                    .corner_radius(CornerRadius::same(pal.card_radius))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        let inner_w = (content_w - 20.0).max(160.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(truncate(&err, 90))
                                    .size(11.0)
                                    .color(pal.red),
                            );
                            let url = maybe_info
                                .as_ref()
                                .map(|i| i.html_url.as_str())
                                .unwrap_or(RELEASES_PAGE_URL);
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(t.update_open_release)
                                            .size(11.0)
                                            .color(pal.text),
                                    )
                                    .fill(pal.input_bg)
                                    .corner_radius(CornerRadius::same(pal.small_radius)),
                                )
                                .clicked()
                            {
                                platform::open_shell(url);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("✕")
                                            .size(11.0)
                                            .color(pal.muted_txt),
                                    )
                                    .fill(Color32::TRANSPARENT),
                                )
                                .clicked()
                            {
                                self.update_state = match maybe_info {
                                    Some(info) => UpdateUiState::Available(info),
                                    None => UpdateUiState::Idle,
                                };
                            }
                        });
                    });
                true
            }
            UpdateUiState::Idle | UpdateUiState::Checking | UpdateUiState::UpToDate => false,
        }
    }

    fn render_update_notes_window(&mut self, ctx: &egui::Context, pal: &Palette, t: &Text) {
        let maybe_info = match &self.update_state {
            UpdateUiState::Available(i)
            | UpdateUiState::Busy(i, _)
            | UpdateUiState::Error(Some(i), _) => Some(i.clone()),
            _ => None,
        };
        let Some(info) = maybe_info else {
            self.update_notes_open = false;
            return;
        };

        let mut open = self.update_notes_open;
        let max_sz = (ctx.screen_rect().size() - Vec2::splat(20.0)).max(Vec2::new(260.0, 200.0));
        egui::Window::new(t.update_modal_title)
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            .constrain_to(ctx.screen_rect())
            .default_size([380.0, 300.0])
            .min_size([260.0, 180.0])
            .max_size(max_sz)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.card_radius)),
            )
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(format!("ClearWave {}", info.tag_name))
                        .size(15.0)
                        .strong()
                        .color(pal.text),
                );
                if info.asset_size > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "v{CURRENT_VERSION} -> v{} ({:.1} MB)",
                            info.version,
                            info.asset_size as f64 / (1024.0 * 1024.0)
                        ))
                        .size(11.5)
                        .color(pal.muted_txt),
                    );
                }
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(pal.console_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.small_radius))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let h = (ui.available_height() - 40.0).max(90.0);
                        egui::ScrollArea::vertical()
                            .max_height(h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let notes = if info.body.trim().is_empty() {
                                    "—"
                                } else {
                                    info.body.trim()
                                };
                                ui.label(
                                    egui::RichText::new(notes)
                                        .size(11.5)
                                        .color(pal.console_info),
                                );
                            });
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let busy = matches!(self.update_state, UpdateUiState::Busy(_, _));
                    if info.can_self_update {
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(
                                    egui::RichText::new(t.update_now)
                                        .size(12.0)
                                        .strong()
                                        .color(pal.accent_text),
                                )
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(pal.small_radius)),
                            )
                            .clicked()
                        {
                            self.start_self_update(info.clone(), ctx);
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(t.update_open_release)
                                    .size(12.0)
                                    .color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        platform::open_shell(&info.html_url);
                    }
                });
            });
        self.update_notes_open = open;
    }

    fn render_logs_window(
        &mut self,
        ctx: &egui::Context,
        pal: &Palette,
        t: &Text,
        active_engine: DenoiserKind,
        latency_ms: f32,
    ) {
        let mut open = self.logs_open;
        let dsp_ms = self.engine.live.dsp_ms();
        let xruns = self.engine.live.xruns();
        let in_sr = self.engine.live.in_sample_rate.load(Ordering::Relaxed);
        let out_sr = self.engine.live.out_sample_rate.load(Ordering::Relaxed);
        let copied_active = self
            .copied_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false);

        let max_sz = (ctx.screen_rect().size() - Vec2::splat(16.0)).max(Vec2::new(280.0, 200.0));
        egui::Window::new(t.logs_title)
            .open(&mut open)
            .resizable(true)
            .constrain_to(ctx.screen_rect())
            .default_size([390.0, 340.0])
            .min_size([280.0, 200.0])
            .max_size(max_sz)
            .collapsible(false)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(pal.bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.card_radius)),
            )
            .show(ctx, |ui| {
                // Live Audio Health Strip
                egui::Frame::NONE
                    .fill(pal.card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.small_radius))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let dsp_col = if dsp_ms > 7.5 {
                                pal.red
                            } else if dsp_ms > 5.0 {
                                pal.gold
                            } else {
                                pal.green
                            };
                            ui.label(
                                egui::RichText::new(format!("DSP: {:.2} / 10 ms", dsp_ms))
                                    .size(11.5)
                                    .strong()
                                    .color(dsp_col),
                            );
                            ui.label(egui::RichText::new("•").size(11.5).color(pal.muted_txt));
                            let xrun_col = if xruns == 0 { pal.green } else { pal.gold };
                            ui.label(
                                egui::RichText::new(format!("XRuns: {xruns}"))
                                    .size(11.5)
                                    .strong()
                                    .color(xrun_col),
                            );
                            ui.label(egui::RichText::new("•").size(11.5).color(pal.muted_txt));
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1}k -> {:.1}k Hz",
                                    in_sr as f32 / 1000.0,
                                    out_sr as f32 / 1000.0
                                ))
                                .size(11.5)
                                .color(pal.muted_txt),
                            );
                            ui.label(egui::RichText::new("•").size(11.5).color(pal.muted_txt));
                            ui.label(
                                egui::RichText::new(audio_server_label())
                                    .size(11.5)
                                    .color(pal.muted_txt),
                            );
                        });
                    });

                ui.add_space(6.0);

                // Filters + Debug toggle
                ui.horizontal_wrapped(|ui| {
                    for (flt, lbl) in [
                        (LogFilter::All, t.logs_all),
                        (LogFilter::WarnPlus, t.logs_warn),
                        (LogFilter::ErrorOnly, t.logs_err),
                    ] {
                        let sel = self.log_filter == flt;
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(lbl).size(11.5).color(if sel {
                                        pal.accent_text
                                    } else {
                                        pal.muted_txt
                                    }),
                                )
                                .fill(if sel { pal.accent } else { pal.input_bg })
                                .corner_radius(CornerRadius::same(pal.small_radius)),
                            )
                            .clicked()
                        {
                            self.log_filter = flt;
                        }
                    }
                    if ui.checkbox(&mut self.debug_logs, t.logs_debug).changed() {
                        logger::set_debug_enabled(self.debug_logs);
                        logger::info("APP", format!("Debug logging={}", self.debug_logs));
                    }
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
                    .fill(pal.console_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(pal.small_radius))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let h = (ui.available_height() - 38.0).max(90.0);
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
                                        LogLevel::Debug => pal.muted_txt,
                                        LogLevel::Info => pal.console_info,
                                        LogLevel::Warn => pal.gold,
                                        LogLevel::Error => pal.red,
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
                                            .color(pal.muted_txt),
                                    );
                                }
                            });
                    });

                ui.add_space(6.0);

                // Bottom Action Buttons
                ui.horizontal_wrapped(|ui| {
                    let copy_txt = if copied_active {
                        t.logs_copied
                    } else {
                        t.logs_copy
                    };
                    let copy_bg = if copied_active { pal.green } else { pal.accent };
                    let copy_fg = crate::theme::contrasting_text(copy_bg);
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(copy_txt)
                                    .size(12.0)
                                    .strong()
                                    .color(copy_fg),
                            )
                            .fill(copy_bg)
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        let out_disp =
                            if self.cfg.output.is_empty() || self.cfg.output == "__none__" {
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
                            egui::Button::new(
                                egui::RichText::new(t.logs_folder)
                                    .size(12.0)
                                    .color(pal.text),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        let dir = logger::logs_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        platform::open_shell(&dir.to_string_lossy());
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(t.logs_clear)
                                    .size(12.0)
                                    .color(pal.muted_txt),
                            )
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(pal.small_radius)),
                        )
                        .clicked()
                    {
                        logger::clear_memory();
                    }
                });
            });
        self.logs_open = open;
    }
}

// ── Layout & Custom Widgets ─────────────────────────────────────────────────

fn configure_fonts(ctx: &egui::Context) {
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
}

/// Strictly bounded horizontal row whose width never exceeds `width`.
fn bounded_row(ui: &mut egui::Ui, width: f32, height: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            add_contents(ui);
        },
    );
}

/// Stateless card container pinned to `outer_w`, passing exact `inner_w` to its body.
fn card_box(
    ui: &mut egui::Ui,
    outer_w: f32,
    pal: &Palette,
    compact: bool,
    accent_border: bool,
    add_contents: impl FnOnce(&mut egui::Ui, f32),
) {
    let pad_x = if compact { 10i8 } else { 12i8 };
    let pad_y = if compact { 8i8 } else { 10i8 };
    let border_col = if accent_border { pal.accent } else { pal.border };
    egui::Frame::NONE
        .fill(pal.card)
        .stroke(Stroke::new(1.0_f32, border_col))
        .corner_radius(CornerRadius::same(pal.card_radius))
        .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            let inner_w = (outer_w - (pad_x as f32) * 2.0).max(160.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            add_contents(ui, inner_w);
        });
}

/// Left-aligned, truncated label constrained to an exact width.
fn left_label(ui: &mut egui::Ui, width: f32, text: &str, size: f32, color: Color32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 20.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.add(egui::Label::new(egui::RichText::new(text).size(size).color(color)).truncate());
        },
    );
}

/// Stateless 2-column toggle row (replaces `egui::Grid` so resize/unmaximize never sticks!).
#[allow(clippy::too_many_arguments)]
fn toggle_pair_row(
    ui: &mut egui::Ui,
    row_w: f32,
    pal: &Palette,
    left_text: &str,
    left_val: &mut bool,
    right_text: &str,
    right_val: &mut bool,
) -> (bool, bool) {
    let gap = 14.0;
    let col_w = ((row_w - gap) * 0.5).max(100.0);
    let mut left_changed = false;
    let mut right_changed = false;
    bounded_row(ui, row_w, 22.0, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        bounded_row(ui, col_w, 22.0, |ui| {
            let lbl_w = (col_w - 44.0).max(40.0);
            left_label(ui, lbl_w, left_text, 12.0, pal.text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_toggle(ui, left_val, pal) {
                    left_changed = true;
                }
            });
        });
        ui.add_space(gap);
        bounded_row(ui, col_w, 22.0, |ui| {
            let lbl_w = (col_w - 44.0).max(40.0);
            left_label(ui, lbl_w, right_text, 12.0, pal.text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_toggle(ui, right_val, pal) {
                    right_changed = true;
                }
            });
        });
    });
    (left_changed, right_changed)
}

fn small_btn(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    pal: &Palette,
    active: bool,
) -> egui::Response {
    let fill = if active { pal.accent } else { pal.input_bg };
    let fg = if active { pal.accent_text } else { pal.text };
    let border = if active { pal.accent } else { pal.border };
    ui.add(
        egui::Button::new(egui::RichText::new(label).size(12.0).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(pal.btn_radius))
            .min_size(Vec2::new(width, 26.0)),
    )
}

/// Custom vector-painted 3-dot color palette button (no missing emoji font issues on Linux).
fn icon_btn_palette(ui: &mut egui::Ui, pal: &Palette, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::click());
    let p = ui.painter();
    let fill = if active {
        pal.accent
    } else if resp.hovered() {
        pal.hover_bg
    } else {
        pal.input_bg
    };
    let border = if active || resp.hovered() {
        pal.accent
    } else {
        pal.border
    };
    p.rect_filled(rect, CornerRadius::same(pal.btn_radius), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(pal.btn_radius),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );

    let c = rect.center();
    let d1 = if active { pal.accent_text } else { Color32::from_rgb(0x22, 0xd3, 0xee) };
    let d2 = if active { pal.accent_text } else { Color32::from_rgb(0xf4, 0x3f, 0x5e) };
    let d3 = if active { pal.accent_text } else { Color32::from_rgb(0xf5, 0x9e, 0x0b) };
    p.circle_filled(Pos2::new(c.x, c.y - 4.5), 2.5, d1);
    p.circle_filled(Pos2::new(c.x - 4.3, c.y + 3.2), 2.5, d2);
    p.circle_filled(Pos2::new(c.x + 4.3, c.y + 3.2), 2.5, d3);
    resp
}

/// Custom vector-painted "minimize to tray" button (downward arrow into tray bar).
fn icon_btn_tray(ui: &mut egui::Ui, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::click());
    let p = ui.painter();
    let fill = if resp.hovered() {
        pal.hover_bg
    } else {
        pal.input_bg
    };
    let border = if resp.hovered() { pal.accent } else { pal.border };
    p.rect_filled(rect, CornerRadius::same(pal.btn_radius), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(pal.btn_radius),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    let stroke = Stroke::new(1.6_f32, pal.text);
    // Downward stem + chevron + bottom tray line
    p.line_segment([Pos2::new(c.x, c.y - 5.5), Pos2::new(c.x, c.y + 1.5)], stroke);
    p.line_segment(
        [Pos2::new(c.x - 3.5, c.y - 1.5), Pos2::new(c.x, c.y + 2.0)],
        stroke,
    );
    p.line_segment(
        [Pos2::new(c.x + 3.5, c.y - 1.5), Pos2::new(c.x, c.y + 2.0)],
        stroke,
    );
    p.line_segment(
        [Pos2::new(c.x - 5.5, c.y + 5.5), Pos2::new(c.x + 5.5, c.y + 5.5)],
        stroke,
    );
    resp
}

fn seg_pill(ui: &mut egui::Ui, label: &str, selected: bool, pal: &Palette) -> egui::Response {
    ui.add(
        egui::Button::new(
            egui::RichText::new(label)
                .size(11.0)
                .color(if selected { pal.accent_text } else { pal.text }),
        )
        .fill(if selected { pal.accent } else { pal.input_bg })
        .stroke(Stroke::new(
            1.0_f32,
            if selected { pal.accent } else { pal.border },
        ))
        .corner_radius(CornerRadius::same(pal.small_radius)),
    )
}

fn theme_tile(
    ui: &mut egui::Ui,
    width: f32,
    preset: ThemePreset,
    lang: Lang,
    selected: bool,
    pal: &Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
    let p = ui.painter();
    let bg = if resp.hovered() {
        pal.hover_bg
    } else {
        pal.input_bg
    };
    let border = if selected {
        Stroke::new(1.6_f32, pal.accent)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, pal.accent)
    } else {
        Stroke::new(1.0_f32, pal.border)
    };
    p.rect_filled(rect, CornerRadius::same(pal.small_radius), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(pal.small_radius),
        border,
        egui::StrokeKind::Inside,
    );

    let [c0, c1, c2] = preset.preview_swatch();
    let dot_y = rect.top() + 10.0;
    let start_x = rect.left() + 10.0;
    for (i, col) in [c0, c1, c2].iter().enumerate() {
        let cx = start_x + (i as f32) * 9.5;
        p.circle_filled(Pos2::new(cx, dot_y), 3.6, *col);
        p.circle_stroke(Pos2::new(cx, dot_y), 3.6, Stroke::new(0.7_f32, pal.border));
    }
    p.text(
        Pos2::new(rect.left() + 7.0, rect.bottom() - 10.0),
        egui::Align2::LEFT_CENTER,
        preset.label(lang),
        egui::FontId::proportional(10.5),
        if selected { pal.text } else { pal.muted_txt },
    );
    resp
}

fn accent_dot(ui: &mut egui::Ui, col: Color32, selected: bool, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), Sense::click());
    let p = ui.painter();
    let c = rect.center();
    p.circle_filled(c, 7.5, col);
    if selected {
        p.circle_stroke(c, 9.8, Stroke::new(1.8_f32, pal.text));
    } else if resp.hovered() {
        p.circle_stroke(c, 9.2, Stroke::new(1.2_f32, pal.muted_txt));
    }
    resp
}

/// Smoothly animated Discord-style pill toggle switch.
fn pill_toggle(ui: &mut egui::Ui, on: &mut bool, pal: &Palette) -> bool {
    let desired = Vec2::new(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *on = !*on;
        changed = true;
        resp.mark_changed();
    }
    let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = lerp_color(pal.toggle_off, pal.green, how_on);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), bg);
    let r = rect.height() * 0.38;
    let cx = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), how_on);
    p.circle_filled(Pos2::new(cx, rect.center().y), r, Color32::WHITE);
    changed
}

/// Animated ClearWave pixel-art Cyan Wave-Drop mascot in the header.
fn draw_animated_logo(
    ui: &mut egui::Ui,
    phase: f32,
    level: f32,
    voice: bool,
    muted: bool,
    pal: &Palette,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(48.0, 48.0), Sense::hover());
    let p = ui.painter();

    if muted {
        p.circle_stroke(
            rect.center(),
            21.0,
            Stroke::new(
                2.0_f32,
                Color32::from_rgba_unmultiplied(pal.red.r(), pal.red.g(), pal.red.b(), 140),
            ),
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
    let px = 2.5_f32;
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

/// Dispatches to the selected live audio visualizer style.
#[allow(clippy::too_many_arguments)]
fn draw_visualizer(
    ui: &mut egui::Ui,
    w: f32,
    style: VisualizerStyle,
    waveform: &[f32; 48],
    level: f32,
    peak: f32,
    level_db: f32,
    gate_open: bool,
    muted: bool,
    phase: f32,
    pal: &Palette,
) {
    match style {
        VisualizerStyle::Bars => {
            draw_bars_meter(ui, w, waveform, level, peak, gate_open, muted, phase, pal)
        }
        VisualizerStyle::Waveform => {
            draw_wave_ribbon(ui, w, waveform, level, gate_open, muted, phase, pal)
        }
        VisualizerStyle::MinimalVu => {
            draw_minimal_vu(ui, w, level, peak, level_db, gate_open, muted, pal)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bars_meter(
    ui: &mut egui::Ui,
    w: f32,
    waveform: &[f32; 48],
    level: f32,
    peak: f32,
    gate_open: bool,
    muted: bool,
    phase: f32,
    pal: &Palette,
) {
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
        let seg = Rect::from_center_size(
            Pos2::new(x0 + bw * 0.5, rect.center().y),
            Vec2::new(bw, wf_h),
        );

        let col = if muted {
            if i < lit {
                let pulse = (165.0 + 55.0 * phase.sin()) as u8;
                Color32::from_rgb(pulse, 55, 60)
            } else {
                pal.meter_idle
            }
        } else if i < lit {
            let ratio = i as f32 / n as f32;
            if ratio > 0.85 {
                pal.red
            } else if ratio > 0.65 {
                pal.gold
            } else if gate_open {
                pal.green
            } else {
                pal.meter_gate_closed
            }
        } else if i == peak_i && peak_i > 1 {
            pal.meter_peak
        } else {
            pal.meter_idle
        };
        p.rect_filled(seg, CornerRadius::same(2), col);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wave_ribbon(
    ui: &mut egui::Ui,
    w: f32,
    waveform: &[f32; 48],
    level: f32,
    gate_open: bool,
    muted: bool,
    phase: f32,
    pal: &Palette,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(pal.small_radius), pal.input_bg);

    let cy = rect.center().y;
    p.line_segment(
        [Pos2::new(rect.left() + 4.0, cy), Pos2::new(rect.right() - 4.0, cy)],
        Stroke::new(1.0_f32, pal.border),
    );

    let line_col = if muted {
        pal.red
    } else if gate_open {
        pal.accent
    } else {
        pal.meter_gate_closed
    };

    let n = waveform.len();
    let pad = 6.0;
    let span = (rect.width() - pad * 2.0).max(1.0);
    let mut upper = Vec::with_capacity(n);
    let mut lower = Vec::with_capacity(n);
    for (i, &val) in waveform.iter().enumerate() {
        let frac = i as f32 / (n - 1) as f32;
        let x = rect.left() + pad + frac * span;
        let wave_mod = (frac * 12.0 + phase * 0.6).sin() * 0.12 * level;
        let amp = ((val * 0.85 + wave_mod.abs()) * rect.height() * 0.44)
            .clamp(1.0, rect.height() * 0.46);
        upper.push(Pos2::new(x, cy - amp));
        lower.push(Pos2::new(x, cy + amp));
    }

    // Soft vertical fill ribbons + crisp outer waveform lines
    let fill_col = Color32::from_rgba_unmultiplied(line_col.r(), line_col.g(), line_col.b(), 65);
    for i in 0..n {
        p.line_segment([upper[i], lower[i]], Stroke::new(2.0_f32, fill_col));
    }
    p.add(egui::Shape::line(upper, Stroke::new(1.8_f32, line_col)));
    p.add(egui::Shape::line(lower, Stroke::new(1.8_f32, line_col)));
}

#[allow(clippy::too_many_arguments)]
fn draw_minimal_vu(
    ui: &mut egui::Ui,
    w: f32,
    level: f32,
    peak: f32,
    level_db: f32,
    gate_open: bool,
    muted: bool,
    pal: &Palette,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
    let p = ui.painter();

    let bar_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + 3.0),
        Pos2::new(rect.right(), rect.top() + 17.0),
    );
    p.rect_filled(bar_rect, CornerRadius::same(4), pal.meter_idle);

    let fill_w = (bar_rect.width() * level.clamp(0.0, 1.0)).max(0.0);
    if fill_w > 1.0 {
        let fill_col = if muted {
            pal.red
        } else if level > 0.85 {
            pal.red
        } else if level > 0.65 {
            pal.gold
        } else if gate_open {
            pal.green
        } else {
            pal.meter_gate_closed
        };
        let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
        p.rect_filled(fill_rect, CornerRadius::same(4), fill_col);
    }

    if peak > 0.02 {
        let px = bar_rect.left() + bar_rect.width() * peak.clamp(0.0, 1.0);
        p.line_segment(
            [Pos2::new(px, bar_rect.top()), Pos2::new(px, bar_rect.bottom())],
            Stroke::new(2.0_f32, pal.meter_peak),
        );
    }

    // dB scale ticks + live dB readout
    let tick_y = rect.bottom() - 6.0;
    for db in [-75.0_f32, -50.0, -25.0, -6.0] {
        let f = ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0);
        let x = bar_rect.left() + f * bar_rect.width();
        p.text(
            Pos2::new(x, tick_y),
            egui::Align2::CENTER_CENTER,
            format!("{db:.0}"),
            egui::FontId::proportional(9.5),
            pal.muted_txt,
        );
    }
    p.text(
        Pos2::new(rect.right(), tick_y),
        egui::Align2::RIGHT_CENTER,
        format!("{level_db:.0} dB"),
        egui::FontId::proportional(10.0),
        pal.text,
    );
}

/// Interactive Discord-style input sensitivity / threshold bar.
#[allow(clippy::too_many_arguments)]
fn draw_threshold_bar(
    ui: &mut egui::Ui,
    w: f32,
    threshold_db: &mut f32,
    level_db: f32,
    gate_open: bool,
    manual: bool,
    muted: bool,
    pal: &Palette,
) -> bool {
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
        let gold_track = lerp_color(pal.meter_idle, pal.gold, 0.35);
        let green_track = lerp_color(pal.meter_idle, pal.green, 0.35);
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, cy - bar_h * 0.5),
                Pos2::new(hx, cy + bar_h * 0.5),
            ),
            CornerRadius::same(3),
            gold_track,
        );
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(hx, cy - bar_h * 0.5),
                Pos2::new(x1, cy + bar_h * 0.5),
            ),
            CornerRadius::same(3),
            green_track,
        );
        if !muted {
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, cy - bar_h * 0.5),
                    Pos2::new(lx.min(hx), cy + bar_h * 0.5),
                ),
                CornerRadius::same(3),
                pal.gold,
            );
            if lx > hx {
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(hx, cy - bar_h * 0.5),
                        Pos2::new(lx, cy + bar_h * 0.5),
                    ),
                    CornerRadius::same(3),
                    pal.green,
                );
            }
        }
        p.circle_filled(Pos2::new(hx, cy), 7.5, Color32::WHITE);
        p.circle_stroke(Pos2::new(hx, cy), 7.5, Stroke::new(1.0_f32, pal.border));
    } else {
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, cy - bar_h * 0.5),
                Pos2::new(x1, cy + bar_h * 0.5),
            ),
            CornerRadius::same(3),
            pal.meter_idle,
        );
        if !muted {
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, cy - bar_h * 0.5),
                    Pos2::new(lx, cy + bar_h * 0.5),
                ),
                CornerRadius::same(3),
                if gate_open { pal.green } else { pal.gold },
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test for the Linux fullscreen/maximize -> restore bug:
    /// Ensures that after expanding from 440x620 to 1920x1080 and returning to 440x620,
    /// all header buttons, primary actions, presets, and toggle switches stay inside 0..=440.
    #[test]
    fn layout_shrinks_cleanly_after_fullscreen_restore() {
        let ctx = egui::Context::default();
        let ui_cfg = UiCustomization::default();
        ui_cfg.apply_to_ctx(&ctx);
        let pal = ui_cfg.palette();
        let t = text(Lang::Ru);

        let mut hpf = true;
        let mut agc = false;
        let mut ultra_low = true;
        let mut auto_gate = true;
        let mut denoise = true;
        let mut threshold_db = -50.0_f32;
        let waveform = [0.25_f32; 48];

        let mut run_frame = |size: [f32; 2]| -> Vec<(&'static str, Rect)> {
            let mut rects = Vec::new();
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::from(size))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                let panel_frame = egui::Frame::NONE
                    .fill(pal.bg)
                    .inner_margin(egui::Margin::symmetric(16, 14));
                egui::CentralPanel::default()
                    .frame(panel_frame)
                    .show(ctx, |ui| {
                        let panel_w = ui.available_width().max(240.0);
                        let max_col_w = panel_w.min(680.0);
                        egui::ScrollArea::vertical()
                            .id_salt("main_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let avail_w = ui.available_width().min(panel_w).max(240.0);
                                let content_w = avail_w.min(max_col_w);
                                let side_pad = ((avail_w - content_w) * 0.5).max(0.0);
                                ui.horizontal(|ui| {
                                    if side_pad > 0.5 {
                                        ui.add_space(side_pad);
                                    }
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(content_w, 0.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_min_width(content_w);
                                            ui.set_max_width(content_w);

                                            bounded_row(ui, content_w, 48.0, |ui| {
                                                ui.label("ClearWave");
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        let r_en = small_btn(ui, "EN", 32.0, &pal, false).rect;
                                                        let r_pal = icon_btn_palette(ui, &pal, false).rect;
                                                        let r_ref = small_btn(ui, "↻", 28.0, &pal, false).rect;
                                                        rects.push(("EN", r_en));
                                                        rects.push(("Palette", r_pal));
                                                        rects.push(("Refresh", r_ref));
                                                    },
                                                );
                                            });

                                            card_box(ui, content_w, &pal, false, false, |ui, iw| {
                                                draw_visualizer(
                                                    ui, iw, VisualizerStyle::Bars, &waveform,
                                                    0.4, 0.5, -35.0, true, false, 0.5, &pal,
                                                );
                                                draw_threshold_bar(
                                                    ui, iw, &mut threshold_db, -35.0, true, false, false, &pal,
                                                );
                                            });

                                            bounded_row(ui, content_w, 34.0, |ui| {
                                                let gap = ui.spacing().item_spacing.x;
                                                let w1 = ((content_w - gap) * 0.62).max(100.0);
                                                let w2 = (content_w - gap - w1).max(70.0);
                                                let r1 = ui.add_sized([w1, 34.0], egui::Button::new(t.mute)).rect;
                                                let r2 = ui.add_sized([w2, 34.0], egui::Button::new(t.test_mic)).rect;
                                                rects.push(("Mute", r1));
                                                rects.push(("MicTest", r2));
                                            });

                                            card_box(ui, content_w, &pal, false, false, |ui, iw| {
                                                bounded_row(ui, iw, 22.0, |ui| {
                                                    ui.label(t.denoise);
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            pill_toggle(ui, &mut denoise, &pal);
                                                        },
                                                    );
                                                });
                                                let _ = toggle_pair_row(
                                                    ui, iw, &pal,
                                                    t.hpf, &mut hpf,
                                                    t.agc, &mut agc,
                                                );
                                                let _ = toggle_pair_row(
                                                    ui, iw, &pal,
                                                    t.ultra_low, &mut ultra_low,
                                                    t.auto_gate, &mut auto_gate,
                                                );
                                                rects.push(("CardInner", ui.min_rect()));
                                            });
                                        },
                                    );
                                });
                            });
                    });
            });
            rects
        };

        // 1. Initial 440x620
        for _ in 0..3 {
            let _ = run_frame([440.0, 620.0]);
        }
        // 2. Fullscreen / Maximized 1920x1080
        for _ in 0..5 {
            let _ = run_frame([1920.0, 1080.0]);
        }
        // 3. Restored back to 440x620
        let mut final_rects = Vec::new();
        for _ in 0..4 {
            final_rects = run_frame([440.0, 620.0]);
        }

        for (name, rect) in final_rects {
            assert!(
                rect.left() >= 0.0 && rect.right() <= 440.5,
                "Widget '{name}' escaped restored 440px viewport: {rect:?}"
            );
        }
    }
}
