use crate::config::TalkMode;
use crate::logger;
use crate::platform::WindowWake;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleMute,
    ToggleDenoise,
}

/// Parses a human-readable hotkey spec like `"Ctrl+Shift+M"` or `"Alt+F8"` into a `HotKey`.
pub fn parse_hotkey(spec: &str) -> Option<HotKey> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        match part.to_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" => mods |= Modifiers::ALT,
            "super" | "win" | "meta" | "cmd" => mods |= Modifiers::SUPER,
            other => {
                key_code = parse_key_code(other);
            }
        }
    }

    let code = key_code?;
    let opt_mods = if mods.is_empty() { None } else { Some(mods) };
    Some(HotKey::new(opt_mods, code))
}

fn parse_key_code(k: &str) -> Option<Code> {
    match k {
        "a" => Some(Code::KeyA),
        "b" => Some(Code::KeyB),
        "c" => Some(Code::KeyC),
        "d" => Some(Code::KeyD),
        "e" => Some(Code::KeyE),
        "f" => Some(Code::KeyF),
        "g" => Some(Code::KeyG),
        "h" => Some(Code::KeyH),
        "i" => Some(Code::KeyI),
        "j" => Some(Code::KeyJ),
        "k" => Some(Code::KeyK),
        "l" => Some(Code::KeyL),
        "m" => Some(Code::KeyM),
        "n" => Some(Code::KeyN),
        "o" => Some(Code::KeyO),
        "p" => Some(Code::KeyP),
        "q" => Some(Code::KeyQ),
        "r" => Some(Code::KeyR),
        "s" => Some(Code::KeyS),
        "t" => Some(Code::KeyT),
        "u" => Some(Code::KeyU),
        "v" => Some(Code::KeyV),
        "w" => Some(Code::KeyW),
        "x" => Some(Code::KeyX),
        "y" => Some(Code::KeyY),
        "z" => Some(Code::KeyZ),
        "0" => Some(Code::Digit0),
        "1" => Some(Code::Digit1),
        "2" => Some(Code::Digit2),
        "3" => Some(Code::Digit3),
        "4" => Some(Code::Digit4),
        "5" => Some(Code::Digit5),
        "6" => Some(Code::Digit6),
        "7" => Some(Code::Digit7),
        "8" => Some(Code::Digit8),
        "9" => Some(Code::Digit9),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "space" => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "capslock" | "caps" => Some(Code::CapsLock),
        "insert" | "ins" => Some(Code::Insert),
        "delete" | "del" => Some(Code::Delete),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "pageup" | "pgup" => Some(Code::PageUp),
        "pagedown" | "pgdn" => Some(Code::PageDown),
        "backquote" | "`" | "~" => Some(Code::Backquote),
        "minus" | "-" => Some(Code::Minus),
        "equal" | "=" => Some(Code::Equal),
        "pause" => Some(Code::Pause),
        "scrolllock" => Some(Code::ScrollLock),
        "numpad0" | "num0" => Some(Code::Numpad0),
        "numpad1" | "num1" => Some(Code::Numpad1),
        "numpad2" | "num2" => Some(Code::Numpad2),
        "numpad3" | "num3" => Some(Code::Numpad3),
        "numpad4" | "num4" => Some(Code::Numpad4),
        "numpad5" | "num5" => Some(Code::Numpad5),
        "numpad6" | "num6" => Some(Code::Numpad6),
        "numpad7" | "num7" => Some(Code::Numpad7),
        "numpad8" | "num8" => Some(Code::Numpad8),
        "numpad9" | "num9" => Some(Code::Numpad9),
        _ => None,
    }
}

/// Converts a key spec (including `Mouse4` / `Mouse5` / `CapsLock` / `RightCtrl` / `F1`..`F12`)
/// into a Win32 Virtual-Key code for low-latency Push-to-Talk polling.
pub fn parse_ptt_vk(spec: &str) -> i32 {
    let last = spec
        .trim()
        .split('+')
        .next_back()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if last.len() == 1 {
        let ch = last.as_bytes()[0];
        if ch.is_ascii_lowercase() {
            return ch.to_ascii_uppercase() as i32;
        }
        if ch.is_ascii_digit() {
            return ch as i32;
        }
    }
    match last.as_str() {
        "mouse4" | "xbutton1" => 0x05,
        "mouse5" | "xbutton2" => 0x06,
        "mouse3" | "middle" => 0x04,
        "tab" => 0x09,
        "shift" | "leftshift" => 0xA0,
        "rightshift" => 0xA1,
        "ctrl" | "leftctrl" => 0xA2,
        "rightctrl" => 0xA3,
        "alt" | "leftalt" => 0xA4,
        "rightalt" => 0xA5,
        "capslock" | "caps" => 0x14,
        "space" => 0x20,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "pause" => 0x13,
        "scrolllock" => 0x91,
        "backquote" | "`" | "~" => 0xC0,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        "numpad0" | "num0" => 0x60,
        "numpad1" | "num1" => 0x61,
        "numpad2" | "num2" => 0x62,
        "numpad3" | "num3" => 0x63,
        "numpad4" | "num4" => 0x64,
        "numpad5" | "num5" => 0x65,
        "numpad6" | "num6" => 0x66,
        "numpad7" | "num7" => 0x67,
        "numpad8" | "num8" => 0x68,
        "numpad9" | "num9" => 0x69,
        _ => 0,
    }
}

#[cfg(target_os = "linux")]
fn to_wayland_trigger(spec: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut key = String::new();
    for raw in spec.split('+') {
        let p = raw.trim();
        match p.to_lowercase().as_str() {
            "ctrl" | "control" => out.push_str("<Control>"),
            "shift" => out.push_str("<Shift>"),
            "alt" => out.push_str("<Alt>"),
            "super" | "win" | "meta" => out.push_str("<Super>"),
            "" => {}
            other => key = other.to_string(),
        }
    }
    if key.is_empty() {
        fallback.to_string()
    } else {
        out.push_str(&key);
        out
    }
}

pub struct HotkeyController {
    enabled: Arc<AtomicBool>,
    manager: Option<GlobalHotKeyManager>,
    hk_mute: Option<HotKey>,
    hk_denoise: Option<HotKey>,
    #[cfg(not(windows))]
    hk_ptt: Option<HotKey>,
    mute_id: Arc<AtomicU32>,
    denoise_id: Arc<AtomicU32>,
    #[cfg(not(windows))]
    ptt_id: Arc<AtomicU32>,
    ptt_vk: Arc<AtomicI32>,
    ptt_mode_active: Arc<AtomicBool>,
    ptt_held: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    wayland_portal_started: bool,
    #[cfg(target_os = "linux")]
    tx: Sender<HotkeyAction>,
    #[cfg(target_os = "linux")]
    wake: WindowWake,
    #[cfg(target_os = "linux")]
    last_specs: (String, String, String),
}

impl HotkeyController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        enabled: bool,
        mute_spec: &str,
        denoise_spec: &str,
        ptt_spec: &str,
        talk_mode: TalkMode,
        ptt_held: Arc<AtomicBool>,
        tx: Sender<HotkeyAction>,
        wake: WindowWake,
    ) -> Self {
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        let ptt_mode_active = Arc::new(AtomicBool::new(talk_mode != TalkMode::VoiceActivity));
        let ptt_vk = Arc::new(AtomicI32::new(parse_ptt_vk(ptt_spec)));

        #[cfg(target_os = "linux")]
        if crate::platform::is_wayland() {
            let mut ctrl = Self {
                enabled: enabled_flag,
                manager: None,
                hk_mute: None,
                hk_denoise: None,
                hk_ptt: None,
                mute_id: Arc::new(AtomicU32::new(0)),
                denoise_id: Arc::new(AtomicU32::new(0)),
                ptt_id: Arc::new(AtomicU32::new(0)),
                ptt_vk,
                ptt_mode_active,
                ptt_held,
                wayland_portal_started: false,
                tx,
                wake,
                last_specs: (
                    mute_spec.to_string(),
                    denoise_spec.to_string(),
                    ptt_spec.to_string(),
                ),
            };
            if enabled {
                ctrl.start_wayland_portal();
            }
            return ctrl;
        }

        let manager = GlobalHotKeyManager::new().ok();
        let hk_mute = parse_hotkey(mute_spec);
        let hk_denoise = parse_hotkey(denoise_spec);
        #[cfg(not(windows))]
        let hk_ptt = if talk_mode != TalkMode::VoiceActivity {
            parse_hotkey(ptt_spec)
        } else {
            None
        };

        let mute_id = Arc::new(AtomicU32::new(hk_mute.map(|h| h.id()).unwrap_or(0)));
        let denoise_id = Arc::new(AtomicU32::new(hk_denoise.map(|h| h.id()).unwrap_or(0)));
        #[cfg(not(windows))]
        let ptt_id = Arc::new(AtomicU32::new(hk_ptt.map(|h| h.id()).unwrap_or(0)));
        #[cfg(windows)]
        let ptt_id = Arc::new(AtomicU32::new(0));

        #[cfg(target_os = "linux")]
        let tx_clone = tx.clone();
        #[cfg(target_os = "linux")]
        let wake_clone = wake.clone();

        if let Some(mgr) = &manager {
            if enabled {
                if let Some(hk) = hk_mute {
                    let _ = mgr.register(hk);
                }
                if let Some(hk) = hk_denoise {
                    let _ = mgr.register(hk);
                }
                #[cfg(not(windows))]
                if let Some(hk) = hk_ptt {
                    let _ = mgr.register(hk);
                }
            }

            let m_id = Arc::clone(&mute_id);
            let d_id = Arc::clone(&denoise_id);
            let p_id = Arc::clone(&ptt_id);
            let p_vk = Arc::clone(&ptt_vk);
            let p_mode = Arc::clone(&ptt_mode_active);
            let p_held = Arc::clone(&ptt_held);
            let flag_bg = Arc::clone(&enabled_flag);
            let _ = std::thread::Builder::new()
                .name("clearwave-hotkeys".to_string())
                .spawn(move || loop {
                    let mut woke = false;
                    let mid = m_id.load(Ordering::Relaxed);
                    let did = d_id.load(Ordering::Relaxed);
                    let pid = p_id.load(Ordering::Relaxed);

                    while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                        if !flag_bg.load(Ordering::Relaxed) {
                            continue;
                        }
                        if ev.state == HotKeyState::Pressed {
                            if mid != 0 && ev.id == mid {
                                let _ = tx.send(HotkeyAction::ToggleMute);
                                woke = true;
                            } else if did != 0 && ev.id == did {
                                let _ = tx.send(HotkeyAction::ToggleDenoise);
                                woke = true;
                            } else if pid != 0 && ev.id == pid {
                                p_held.store(true, Ordering::Relaxed);
                                woke = true;
                            }
                        } else if ev.state == HotKeyState::Released && pid != 0 && ev.id == pid {
                            p_held.store(false, Ordering::Relaxed);
                            woke = true;
                        }
                    }

                    // On Windows, poll Win32 GetAsyncKeyState for zero-hook Push-to-Talk / Push-to-Mute
                    // (supports single keys, modifier keys, AND Mouse4 / Mouse5 side buttons!)
                    #[cfg(windows)]
                    {
                        if p_mode.load(Ordering::Relaxed) {
                            let vk = p_vk.load(Ordering::Relaxed);
                            let pressed = crate::platform::is_virtual_key_pressed(vk);
                            let prev = p_held.swap(pressed, Ordering::Relaxed);
                            if prev != pressed {
                                woke = true;
                            }
                        } else if p_held.swap(false, Ordering::Relaxed) {
                            woke = true;
                        }
                    }
                    #[cfg(not(windows))]
                    let _ = (&p_vk, &p_mode);

                    if woke {
                        wake.wake_from_bg();
                    }
                    std::thread::sleep(Duration::from_millis(15));
                });

            logger::info(
                "HOTKEY",
                format!(
                    "Global hotkeys initialized (Mute={mute_spec}, Denoise={denoise_spec}, PTT={ptt_spec})"
                ),
            );
        } else {
            logger::warn("HOTKEY", "Global hotkey manager unavailable");
        }

        Self {
            enabled: enabled_flag,
            manager,
            hk_mute,
            hk_denoise,
            #[cfg(not(windows))]
            hk_ptt,
            mute_id,
            denoise_id,
            #[cfg(not(windows))]
            ptt_id,
            ptt_vk,
            ptt_mode_active,
            ptt_held,
            #[cfg(target_os = "linux")]
            wayland_portal_started: false,
            #[cfg(target_os = "linux")]
            tx: tx_clone,
            #[cfg(target_os = "linux")]
            wake: wake_clone,
            #[cfg(target_os = "linux")]
            last_specs: (
                mute_spec.to_string(),
                denoise_spec.to_string(),
                ptt_spec.to_string(),
            ),
        }
    }

    #[cfg(target_os = "linux")]
    fn start_wayland_portal(&mut self) {
        if self.wayland_portal_started {
            return;
        }
        self.wayland_portal_started = true;
        let tx_portal = self.tx.clone();
        let wake_portal = self.wake.clone();
        let flag_portal = Arc::clone(&self.enabled);
        let ptt_held = Arc::clone(&self.ptt_held);
        let specs = self.last_specs.clone();
        let _ = std::thread::Builder::new()
            .name("clearwave-wayland-hotkeys".to_string())
            .spawn(move || {
                if let Err(err) =
                    run_wayland_portal_hotkeys(flag_portal, ptt_held, specs, tx_portal, wake_portal)
                {
                    logger::info(
                        "HOTKEY",
                        format!(
                            "Wayland GlobalShortcuts portal unavailable ({err}); \
                             global shortcuts require a portal-capable compositor (KDE Plasma 6 / GNOME / Hyprland)"
                        ),
                    );
                }
            });
    }

    /// Rebinds Mute, Denoise, and Push-to-Talk hotkeys live without restarting ClearWave.
    pub fn rebind(
        &mut self,
        enabled: bool,
        mute_spec: &str,
        denoise_spec: &str,
        ptt_spec: &str,
        talk_mode: TalkMode,
    ) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.ptt_mode_active
            .store(talk_mode != TalkMode::VoiceActivity, Ordering::Relaxed);
        self.ptt_vk.store(parse_ptt_vk(ptt_spec), Ordering::Relaxed);
        if talk_mode == TalkMode::VoiceActivity {
            self.ptt_held.store(false, Ordering::Relaxed);
        }

        #[cfg(target_os = "linux")]
        {
            self.last_specs = (
                mute_spec.to_string(),
                denoise_spec.to_string(),
                ptt_spec.to_string(),
            );
            if crate::platform::is_wayland() {
                if enabled && !self.wayland_portal_started {
                    self.start_wayland_portal();
                }
                return;
            }
        }

        if let Some(mgr) = &self.manager {
            // Unregister previous bindings
            if let Some(old) = self.hk_mute.take() {
                let _ = mgr.unregister(old);
            }
            if let Some(old) = self.hk_denoise.take() {
                let _ = mgr.unregister(old);
            }
            #[cfg(not(windows))]
            if let Some(old) = self.hk_ptt.take() {
                let _ = mgr.unregister(old);
            }

            let new_mute = parse_hotkey(mute_spec);
            let new_denoise = parse_hotkey(denoise_spec);
            self.mute_id
                .store(new_mute.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);
            self.denoise_id
                .store(new_denoise.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);

            #[cfg(not(windows))]
            let new_ptt = if talk_mode != TalkMode::VoiceActivity {
                parse_hotkey(ptt_spec)
            } else {
                None
            };
            #[cfg(not(windows))]
            self.ptt_id
                .store(new_ptt.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);

            if enabled {
                if let Some(hk) = new_mute {
                    let _ = mgr.register(hk);
                }
                if let Some(hk) = new_denoise {
                    let _ = mgr.register(hk);
                }
                #[cfg(not(windows))]
                if let Some(hk) = new_ptt {
                    let _ = mgr.register(hk);
                }
            }
            self.hk_mute = new_mute;
            self.hk_denoise = new_denoise;
            #[cfg(not(windows))]
            {
                self.hk_ptt = new_ptt;
            }
            logger::info(
                "HOTKEY",
                format!(
                    "Rebound hotkeys (enabled={enabled}, Mute={mute_spec}, Denoise={denoise_spec}, PTT={ptt_spec}, mode={talk_mode:?})"
                ),
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn run_wayland_portal_hotkeys(
    enabled: Arc<AtomicBool>,
    ptt_held: Arc<AtomicBool>,
    specs: (String, String, String),
    tx: Sender<HotkeyAction>,
    wake: WindowWake,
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

        let trig_mute = to_wayland_trigger(&specs.0, "<Control><Shift>m");
        let trig_denoise = to_wayland_trigger(&specs.1, "<Control><Shift>n");
        let trig_ptt = to_wayland_trigger(&specs.2, "F9");

        let shortcuts = [
            NewShortcut::new("toggle-mute", "Toggle Microphone Mute")
                .preferred_trigger(trig_mute.as_str()),
            NewShortcut::new("toggle-denoise", "Toggle Noise Suppression")
                .preferred_trigger(trig_denoise.as_str()),
            NewShortcut::new("push-to-talk", "Push-to-Talk / Push-to-Mute")
                .preferred_trigger(trig_ptt.as_str()),
        ];

        let _bound = proxy
            .bind_shortcuts(&session, &shortcuts, None, Default::default())
            .await
            .map_err(|e| format!("bind shortcuts: {e}"))?
            .response()
            .map_err(|e| format!("bind response: {e}"))?;

        logger::info(
            "HOTKEY",
            format!("Wayland GlobalShortcuts portal active ({trig_mute} / {trig_denoise} / {trig_ptt})"),
        );

        let activated = proxy
            .receive_activated()
            .await
            .map_err(|e| format!("activated stream: {e}"))?;
        let deactivated = proxy
            .receive_deactivated()
            .await
            .map_err(|e| format!("deactivated stream: {e}"))?;

        enum PortalEv {
            Act(String),
            Deact(String),
        }

        let act_stream = activated.map(|e| PortalEv::Act(e.shortcut_id().to_string()));
        let deact_stream = deactivated.map(|e| PortalEv::Deact(e.shortcut_id().to_string()));
        let merged = futures_lite::stream::or(act_stream, deact_stream);
        futures_lite::pin!(merged);

        while let Some(ev) = merged.next().await {
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            match ev {
                PortalEv::Act(id) => match id.as_str() {
                    "toggle-mute" => {
                        let _ = tx.send(HotkeyAction::ToggleMute);
                        wake.wake_from_bg();
                    }
                    "toggle-denoise" => {
                        let _ = tx.send(HotkeyAction::ToggleDenoise);
                        wake.wake_from_bg();
                    }
                    "push-to-talk" => {
                        ptt_held.store(true, Ordering::Relaxed);
                        wake.wake_from_bg();
                    }
                    _ => {}
                },
                PortalEv::Deact(id) => {
                    if id == "push-to-talk" {
                        ptt_held.store(false, Ordering::Relaxed);
                        wake.wake_from_bg();
                    }
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_custom_hotkey_and_ptt_bindings() {
        assert!(parse_hotkey("Ctrl+Shift+M").is_some());
        assert!(parse_hotkey("Alt+F8").is_some());
        assert!(parse_hotkey("F9").is_some());
        assert!(parse_hotkey("Ctrl+Alt+Space").is_some());
        assert!(parse_hotkey("").is_none());

        assert_eq!(parse_ptt_vk("Mouse4"), 0x05);
        assert_eq!(parse_ptt_vk("Mouse5"), 0x06);
        assert_eq!(parse_ptt_vk("V"), b'V' as i32);
        assert_eq!(parse_ptt_vk("F9"), 0x78);
        assert_eq!(parse_ptt_vk("CapsLock"), 0x14);
    }
}
