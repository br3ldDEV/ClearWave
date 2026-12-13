use crate::logger;
use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleMute,
    ToggleDenoise,
}

pub struct HotkeyController {
    enabled: Arc<AtomicBool>,
    manager: Option<GlobalHotKeyManager>,
    hk_mute: Option<HotKey>,
    hk_denoise: Option<HotKey>,
}

impl HotkeyController {
    pub fn new(enabled: bool, tx: Sender<HotkeyAction>, ctx: egui::Context) -> Self {
        let enabled_flag = Arc::new(AtomicBool::new(enabled));

        #[cfg(target_os = "linux")]
        if crate::platform::is_wayland() {
            // Try native Wayland XDG Desktop Portal GlobalShortcuts first
            let tx_portal = tx.clone();
            let ctx_portal = ctx.clone();
            let flag_portal = Arc::clone(&enabled_flag);
            std::thread::Builder::new()
                .name("clearwave-wayland-hotkeys".to_string())
                .spawn(move || {
                    if let Err(err) = run_wayland_portal_hotkeys(flag_portal, tx_portal, ctx_portal)
                    {
                        logger::info(
                            "HOTKEY",
                            format!(
                                "Wayland GlobalShortcuts portal unavailable ({err}); \
                                 global shortcuts require a portal-capable compositor (KDE Plasma 6 / GNOME / Hyprland)"
                            ),
                        );
                    }
                })
                .ok();

            return Self {
                enabled: enabled_flag,
                manager: None,
                hk_mute: None,
                hk_denoise: None,
            };
        }

        // Windows & Linux X11 global hotkeys via `global-hotkey`
        let manager = GlobalHotKeyManager::new().ok();
        let hk_mute = Some(HotKey::new(
            Some(Modifiers::CONTROL | Modifiers::SHIFT),
            Code::KeyM,
        ));
        let hk_denoise = Some(HotKey::new(
            Some(Modifiers::CONTROL | Modifiers::SHIFT),
            Code::KeyN,
        ));

        if let Some(mgr) = &manager {
            if enabled {
                if let Some(hk) = hk_mute {
                    let _ = mgr.register(hk);
                }
                if let Some(hk) = hk_denoise {
                    let _ = mgr.register(hk);
                }
            }
            let mute_id = hk_mute.map(|h| h.id());
            let dn_id = hk_denoise.map(|h| h.id());
            let flag_bg = Arc::clone(&enabled_flag);
            std::thread::Builder::new()
                .name("clearwave-hotkeys".to_string())
                .spawn(move || loop {
                    if let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                        if ev.state == HotKeyState::Pressed && flag_bg.load(Ordering::Relaxed) {
                            if Some(ev.id) == mute_id {
                                let _ = tx.send(HotkeyAction::ToggleMute);
                                ctx.request_repaint();
                            } else if Some(ev.id) == dn_id {
                                let _ = tx.send(HotkeyAction::ToggleDenoise);
                                ctx.request_repaint();
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(25));
                })
                .ok();
            logger::info("HOTKEY", "Global hotkeys initialized (Ctrl+Shift+M / Ctrl+Shift+N)");
        } else {
            logger::warn("HOTKEY", "Global hotkey manager unavailable");
        }

        Self {
            enabled: enabled_flag,
            manager,
            hk_mute,
            hk_denoise,
        }
    }

    pub fn set_enabled(&mut self, enable: bool) {
        self.enabled.store(enable, Ordering::Relaxed);
        if let Some(mgr) = &self.manager {
            if enable {
                if let Some(hk) = self.hk_mute {
                    let _ = mgr.register(hk);
                }
                if let Some(hk) = self.hk_denoise {
                    let _ = mgr.register(hk);
                }
            } else {
                if let Some(hk) = self.hk_mute {
                    let _ = mgr.unregister(hk);
                }
                if let Some(hk) = self.hk_denoise {
                    let _ = mgr.unregister(hk);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn run_wayland_portal_hotkeys(
    enabled: Arc<AtomicBool>,
    tx: Sender<HotkeyAction>,
    ctx: egui::Context,
) -> Result<(), String> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_lite::StreamExt;

    futures_lite::future::block_on(async move {
        let proxy = GlobalShortcuts::new()
            .await
            .map_err(|e| format!("proxy init: {e}"))?;
        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(|e| format!("session create: {e}"))?;

        let shortcuts = [
            NewShortcut::new("toggle-mute", "Toggle Microphone Mute")
                .preferred_trigger("<Control><Shift>m"),
            NewShortcut::new("toggle-denoise", "Toggle Noise Suppression")
                .preferred_trigger("<Control><Shift>n"),
        ];

        let _bound = proxy
            .bind_shortcuts(&session, &shortcuts, None, Default::default())
            .await
            .map_err(|e| format!("bind shortcuts: {e}"))?
            .response()
            .map_err(|e| format!("bind response: {e}"))?;

        logger::info(
            "HOTKEY",
            "Wayland GlobalShortcuts portal active (Ctrl+Shift+M / Ctrl+Shift+N)",
        );

        let mut activated = proxy
            .receive_activated()
            .await
            .map_err(|e| format!("activated stream: {e}"))?;

        while let Some(ev) = activated.next().await {
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            match ev.shortcut_id() {
                "toggle-mute" => {
                    let _ = tx.send(HotkeyAction::ToggleMute);
                    ctx.request_repaint();
                }
                "toggle-denoise" => {
                    let _ = tx.send(HotkeyAction::ToggleDenoise);
                    ctx.request_repaint();
                }
                _ => {}
            }
        }
        Ok(())
    })
}
