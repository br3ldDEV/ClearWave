#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod config;
mod dsp;
mod hotkeys;
mod i18n;
mod icon;
mod logger;
mod platform;
mod theme;
mod tray;
mod updater;

use app::ClearWaveApp;
use eframe::egui;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--selftest") {
        let log_path = std::env::temp_dir().join("clearwave-selftest.log");
        match audio::run_selftest() {
            Ok(msg) => {
                let _ = std::fs::write(&log_path, &msg);
                println!("{msg}");
                std::process::exit(0);
            }
            Err(err) => {
                let _ = std::fs::write(&log_path, &err);
                eprintln!("SELFTEST FAILED: {err}");
                std::process::exit(1);
            }
        }
    }

    // Prevent launching duplicate instances (signals existing instance to show its window)
    let _single = match platform::SingleInstance::acquire() {
        platform::AcquireResult::Acquired(guard) => guard,
        platform::AcquireResult::AlreadyRunning => return Ok(()),
        platform::AcquireResult::Error(err) => {
            logger::init();
            logger::error("APP", format!("SingleInstance failed: {err}"));
            eprintln!("ClearWave SingleInstance error: {err}");
            std::process::exit(1);
        }
    };

    updater::cleanup_old_binaries();
    platform::install_signal_handlers();
    logger::init();
    logger::info(
        "APP",
        format!(
            "Starting ClearWave v{} ({} / {}, tray={}, portable={})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            platform::session_label(),
            args.iter().any(|a| a == "--tray"),
            args.iter().any(|a| a == "--portable")
        ),
    );

    // Initialize platform audio (e.g. create PipeWire/PulseAudio virtual mic on Linux)
    audio::init_platform_audio();

    let start_in_tray = args.iter().any(|a| a == "--tray");
    let initial_cfg = config::AppConfig::load();
    let use_custom_titlebar = initial_cfg.ui.custom_titlebar && !platform::is_wayland();
    let icon_rgba = icon::generate_rgba(64, None);
    let icon_data = egui::IconData {
        rgba: icon_rgba,
        width: 64,
        height: 64,
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("ClearWave")
        .with_app_id("io.github.clearwave.ClearWave")
        .with_inner_size([440.0, 640.0])
        .with_min_inner_size([400.0, 520.0])
        .with_decorations(!use_custom_titlebar)
        .with_transparent(false)
        .with_icon(Arc::new(icon_data));
    // Avoid stealing focus when launched with `--tray` (eframe 0.31 briefly calls
    // set_visible(true) after frame 1 before applying ViewportCommand::Visible(false)).
    if start_in_tray {
        viewport = viewport.with_active(false);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let res = eframe::run_native(
        "ClearWave",
        options,
        Box::new(move |cc| Ok(Box::new(ClearWaveApp::new(cc, start_in_tray)))),
    );

    audio::cleanup_platform_audio();
    logger::flush();
    res
}
