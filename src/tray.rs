use crate::i18n::Text;
use crate::icon::{generate_rgba, TrayState};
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

fn wake_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

// ── Windows / Non-Linux implementation (`tray-icon`) ────────────────────────

#[cfg(not(target_os = "linux"))]
pub struct TrayController {
    tray: Option<tray_icon::TrayIcon>,
    state: Option<TrayState>,
}

#[cfg(not(target_os = "linux"))]
impl TrayController {
    pub fn new(labels: TrayLabels, tx: Sender<TrayCommand>, ctx: egui::Context) -> Self {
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

        let tray_rgba = generate_rgba(32, Some(TrayState::Active));
        let tray = TrayIconImg::from_rgba(tray_rgba, 32, 32)
            .ok()
            .and_then(|icon| {
                TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_tooltip("ClearWave")
                    .with_icon(icon)
                    .build()
                    .ok()
            });

        std::thread::spawn(move || loop {
            if let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id == id_open {
                    let _ = tx.send(TrayCommand::ShowWindow);
                    wake_window(&ctx);
                } else if ev.id == id_mute {
                    let _ = tx.send(TrayCommand::ToggleMute);
                    ctx.request_repaint();
                } else if ev.id == id_dn {
                    let _ = tx.send(TrayCommand::ToggleDenoise);
                    ctx.request_repaint();
                } else if ev.id == id_logs {
                    let _ = tx.send(TrayCommand::OpenLogs);
                    wake_window(&ctx);
                } else if ev.id == id_quit {
                    let _ = tx.send(TrayCommand::Quit);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_millis(350));
                    std::process::exit(0);
                }
            }
            if let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = ev
                {
                    let _ = tx.send(TrayCommand::ShowWindow);
                    wake_window(&ctx);
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        });

        Self {
            tray,
            state: Some(TrayState::Active),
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

    pub fn set_labels(&mut self, _labels: TrayLabels) {}

    pub fn is_available(&self) -> bool {
        self.tray.is_some()
    }

    pub fn shutdown(&mut self) {
        self.tray = None;
    }
}

// ── Linux StatusNotifierItem implementation (`ksni`, pure Rust over D-Bus) ─

#[cfg(target_os = "linux")]
struct LinuxTray {
    state: TrayState,
    labels: TrayLabels,
    tx: Sender<TrayCommand>,
    ctx: egui::Context,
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
        wake_window(&self.ctx);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: self.labels.open.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ShowWindow);
                    wake_window(&this.ctx);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.mute.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleMute);
                    this.ctx.request_repaint();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.denoise.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::ToggleDenoise);
                    this.ctx.request_repaint();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.logs.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::OpenLogs);
                    wake_window(&this.ctx);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.labels.quit.clone(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.send(TrayCommand::Quit);
                    this.ctx
                        .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    this.ctx.request_repaint();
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
}

#[cfg(target_os = "linux")]
impl TrayController {
    pub fn new(labels: TrayLabels, tx: Sender<TrayCommand>, ctx: egui::Context) -> Self {
        use ksni::blocking::TrayMethods;
        let tray = LinuxTray {
            state: TrayState::Active,
            labels,
            tx,
            ctx,
        };
        let handle = match tray.spawn() {
            Ok(h) => {
                crate::logger::info("TRAY", "StatusNotifierItem tray icon initialized");
                Some(h)
            }
            Err(err) => {
                crate::logger::warn("TRAY", format!("System tray unavailable: {err}"));
                None
            }
        };
        Self {
            handle,
            state: Some(TrayState::Active),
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
    }

    pub fn shutdown(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
    }
}
