use crate::i18n::Text;
use crate::icon::{generate_rgba, TrayState};
use crate::platform::WindowWake;
use eframe::egui;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    OpenLogs,
    ToggleMute,
    ToggleDenoise,
    Quit,
}

#[derive(Debug, Clone)]
pub struct TrayLabels {
    pub open: String,
    pub mute: String,
    pub denoise: String,
    pub logs: String,
    pub quit: String,
}

impl From<&Text> for TrayLabels {
    fn from(t: &Text) -> Self {
        Self {
            open: t.tray_open.to_string(),
            mute: t.tray_mute.to_string(),
            denoise: t.tray_denoise.to_string(),
            logs: t.tray_logs.to_string(),
            quit: t.tray_quit.to_string(),
        }
    }
}

pub fn wake_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    #[cfg(target_os = "linux")]
    if crate::platform::is_wayland() {
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
            egui::UserAttentionType::Informational,
        ));
    }
    ctx.request_repaint();
}

// ── Windows / Non-Linux implementation (`tray-icon`) ────────────────────────

#[cfg(not(target_os = "linux"))]
pub struct TrayController {
    tray: Option<tray_icon::TrayIcon>,
    state: Option<TrayState>,
    item_open: tray_icon::menu::MenuItem,
    item_mute: tray_icon::menu::MenuItem,
    item_dn: tray_icon::menu::MenuItem,
    item_logs: tray_icon::menu::MenuItem,
    item_quit: tray_icon::menu::MenuItem,
    stop_thread: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(target_os = "linux"))]
impl TrayController {
    pub fn new(
        labels: TrayLabels,
        initial_state: TrayState,
        tx: Sender<TrayCommand>,
        wake: WindowWake,
    ) -> Self {
        use std::time::Duration;
        use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
        use tray_icon::{
            Icon as TrayIconImg, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
        };

        let menu = Menu::new();
        let item_open = MenuItem::new(&labels.open, true, None);
        let item_mute = MenuItem::new(&labels.mute, true, None);
        let item_dn = MenuItem::new(&labels.denoise, true, None);
        let item_logs = MenuItem::new(&labels.logs, true, None);
        let item_quit = MenuItem::new(&labels.quit, true, None);
        let _ = menu.append(&item_open);
        let _ = menu.append(&item_mute);
        let _ = menu.append(&item_dn);
        let _ = menu.append(&item_logs);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let id_open: MenuId = item_open.id().clone();
        let id_mute: MenuId = item_mute.id().clone();
        let id_dn: MenuId = item_dn.id().clone();
        let id_logs: MenuId = item_logs.id().clone();
        let id_quit: MenuId = item_quit.id().clone();

        let tray_rgba = generate_rgba(32, Some(initial_state));
        let tray = match TrayIconImg::from_rgba(tray_rgba, 32, 32) {
            Ok(icon) => match TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("ClearWave")
                .with_icon(icon)
                .build()
            {
                Ok(t) => Some(t),
                Err(err) => {
                    crate::logger::warn("TRAY", format!("Failed to create tray icon: {err}"));
                    None
                }
            },
            Err(err) => {
                crate::logger::warn("TRAY", format!("Failed to build tray icon image: {err}"));
                None
            }
        };

static QUIT_WATCHDOG_SPAWNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

        if tray.is_some() {
            let stop_thread = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_bg = stop_thread.clone();
            let _ = std::thread::Builder::new()
                .name("clearwave-tray".to_string())
                .spawn(move || while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                    while let Ok(ev) = MenuEvent::receiver().try_recv() {
                        if ev.id == id_open {
                            let _ = tx.send(TrayCommand::ShowWindow);
                            wake.wake_from_bg();
                        } else if ev.id == id_mute {
                            let _ = tx.send(TrayCommand::ToggleMute);
                            wake.wake_from_bg();
                        } else if ev.id == id_dn {
                            let _ = tx.send(TrayCommand::ToggleDenoise);
                            wake.wake_from_bg();
                        } else if ev.id == id_logs {
                            let _ = tx.send(TrayCommand::OpenLogs);
                            wake.wake_from_bg();
                        } else if ev.id == id_quit {
                            let _ = tx.send(TrayCommand::Quit);
                            wake.wake_from_bg();
                            if !QUIT_WATCHDOG_SPAWNED
                                .swap(true, std::sync::atomic::Ordering::SeqCst)
                            {
                                let _ = std::thread::Builder::new()
                                    .name("clearwave-tray-quit-watchdog".to_string())
                                    .spawn(|| {
                                        std::thread::sleep(Duration::from_millis(5000));
                                        crate::logger::flush();
                                        std::process::exit(0);
                                    });
                            }
                        }
                    }
                    let mut show_requested = false;
                    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                        match ev {
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            }
                            | TrayIconEvent::DoubleClick {
                                button: MouseButton::Left,
                                ..
                            } => {
                                show_requested = true;
                            }
                            _ => {}
                        }
                    }
                    if show_requested {
                        let _ = tx.send(TrayCommand::ShowWindow);
                        wake.wake_from_bg();
                    }
                    std::thread::sleep(Duration::from_millis(25));
                });
            Self {
                tray,
                state: Some(initial_state),
                item_open,
                item_mute,
                item_dn,
                item_logs,
                item_quit,
                stop_thread,
            }
        } else {
            Self {
                tray,
                state: Some(initial_state),
                item_open,
                item_mute,
                item_dn,
                item_logs,
                item_quit,
                stop_thread: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            }
        }
    }

    pub fn set_state(&mut self, desired: TrayState) {
        if self.state != Some(desired) {
            self.state = Some(desired);
            if let Some(tray) = &self.tray {
                let rgba = generate_rgba(32, Some(desired));
                if let Ok(img) = tray_icon::Icon::from_rgba(rgba, 32, 32) {
                    let _ = tray.set_icon(Some(img));
                }
            }
        }
    }

    pub fn set_labels(&mut self, labels: TrayLabels) {
        self.item_open.set_text(&labels.open);
        self.item_mute.set_text(&labels.mute);
        self.item_dn.set_text(&labels.denoise);
        self.item_logs.set_text(&labels.logs);
        self.item_quit.set_text(&labels.quit);
    }

    pub fn is_available(&self) -> bool {
        self.tray.is_some()
    }

    pub fn shutdown(&mut self) {
        self.stop_thread
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.tray = None;
    }
}

#[cfg(not(target_os = "linux"))]
impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ── Linux StatusNotifierItem implementation (`ksni`, pure Rust over D-Bus) ─

#[cfg(target_os = "linux")]
struct LinuxTray {
    state: TrayState,
    labels: TrayLabels,
    tx: Sender<TrayCommand>,
    wake: WindowWake,
}

#[cfg(target_os = "linux")]
fn rgba_to_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut argb = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        // StatusNotifierItem expects network byte order ARGB32: [A, R, G, B]
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    argb
}

/// Checks whether a desktop StatusNotifierWatcher actually owns its D-Bus name.
/// Without a watcher (e.g., vanilla GNOME without AppIndicator extension or a
/// minimal Wayland compositor without a tray bar), `ksni::spawn()` still succeeds
/// even though no icon will ever be rendered to the user.
#[cfg(target_os = "linux")]
fn probe_status_notifier_watcher() -> bool {
    futures_lite::future::block_on(async {
        let Ok(conn) = zbus::Connection::session().await else {
            return false;
        };
        let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
            return false;
        };
        for name in [
            "org.kde.StatusNotifierWatcher",
            "org.freedesktop.StatusNotifierWatcher",
        ] {
            if let Ok(bus_name) = zbus::names::BusName::try_from(name) {
                if dbus.name_has_owner(bus_name).await.unwrap_or(false) {
                    return true;
                }
            }
        }
        false
    })
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String {
        "io.github.clearwave.ClearWave".into()
    }

    fn title(&self) -> String {
        "ClearWave".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let rgba = generate_rgba(32, Some(self.state));
        vec![ksni::Icon {
            width: 32,
            height: 32,
            data: rgba_to_argb32(&rgba),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ShowWindow);
        self.wake.wake_from_bg();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: self.labels.open.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ShowWindow);
                    this.wake.wake_from_bg();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.mute.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleMute);
                    this.wake.wake_from_bg();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.denoise.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleDenoise);
                    this.wake.wake_from_bg();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.logs.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::OpenLogs);
                    this.wake.wake_from_bg();
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.labels.quit.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::Quit);
                    this.wake.wake_from_bg();
                    // Fallback for Wayland compositors that pause egui update() while minimized
                    static LINUX_QUIT_WATCHDOG: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !LINUX_QUIT_WATCHDOG.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        let _ = std::thread::Builder::new()
                            .name("clearwave-quit-watchdog".to_string())
                            .spawn(|| {
                                std::thread::sleep(std::time::Duration::from_millis(3000));
                                crate::audio::cleanup_platform_audio();
                                crate::logger::flush();
                                std::process::exit(0);
                            });
                    }
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(target_os = "linux")]
pub struct TrayController {
    handle: Option<ksni::blocking::Handle<LinuxTray>>,
    state: Option<TrayState>,
    watcher_present: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop_probe: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(target_os = "linux")]
impl TrayController {
    pub fn new(
        labels: TrayLabels,
        initial_state: TrayState,
        tx: Sender<TrayCommand>,
        wake: WindowWake,
    ) -> Self {
        use ksni::blocking::TrayMethods;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let watcher_present = Arc::new(AtomicBool::new(probe_status_notifier_watcher()));
        let stop_probe = Arc::new(AtomicBool::new(false));

        let tray = LinuxTray {
            state: initial_state,
            labels,
            tx,
            wake,
        };
        let handle = match tray.spawn() {
            Ok(h) => {
                if watcher_present.load(Ordering::Relaxed) {
                    crate::logger::info("TRAY", "StatusNotifierItem tray icon initialized");
                } else {
                    crate::logger::warn(
                        "TRAY",
                        "No StatusNotifierWatcher detected on D-Bus (tray icon may not be visible on this desktop)",
                    );
                }
                Some(h)
            }
            Err(err) => {
                crate::logger::warn("TRAY", format!("System tray unavailable: {err}"));
                None
            }
        };

        if handle.is_some() {
            let wp = Arc::clone(&watcher_present);
            let sp = Arc::clone(&stop_probe);
            let _ = std::thread::Builder::new()
                .name("clearwave-tray-probe".to_string())
                .spawn(move || {
                    while !sp.load(Ordering::Relaxed) {
                        for _ in 0..50 {
                            if sp.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        wp.store(probe_status_notifier_watcher(), Ordering::Relaxed);
                    }
                });
        }

        Self {
            handle,
            state: Some(initial_state),
            watcher_present,
            stop_probe,
        }
    }

    pub fn set_state(&mut self, desired: TrayState) {
        if self.state != Some(desired) {
            self.state = Some(desired);
            if let Some(h) = &self.handle {
                let _ = h.update(|tray: &mut LinuxTray| {
                    tray.state = desired;
                });
            }
        }
    }

    pub fn set_labels(&mut self, labels: TrayLabels) {
        if let Some(h) = &self.handle {
            let _ = h.update(|tray: &mut LinuxTray| {
                tray.labels = labels;
            });
        }
    }

    pub fn is_available(&self) -> bool {
        self.handle.is_some()
            && self
                .watcher_present
                .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn shutdown(&mut self) {
        self.stop_probe
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}
