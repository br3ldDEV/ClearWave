use crate::config::TalkMode;
use crate::logger;
use crate::platform::WindowWake;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleMute,
    ToggleDenoise,
    ToggleVoiceChanger,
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
                if key_code.is_some() {
                    return None;
                }
                key_code = Some(parse_key_code(other)?);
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

#[cfg(any(windows, test))]
fn parse_ptt_vk(spec: &str) -> i32 {
    let last = spec.trim().to_lowercase();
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
        "shift" => 0x10,
        "ctrl" | "control" => 0x11,
        "alt" => 0x12,
        "leftshift" => 0xA0,
        "rightshift" => 0xA1,
        "leftctrl" => 0xA2,
        "rightctrl" => 0xA3,
        "leftalt" => 0xA4,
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
        "minus" | "-" => 0xBD,
        "equal" | "=" => 0xBB,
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

// Serialize binding changes with background key events so a late press can't
// reopen the mic after disabling shortcuts. The DSP only reads the atomic.
struct PttState {
    held: Arc<AtomicBool>,
    enabled: bool,
    #[cfg(any(windows, test))]
    keys: Vec<i32>,
}

impl PttState {
    fn new(held: Arc<AtomicBool>, enabled: bool, mode: TalkMode, spec: &str) -> Self {
        held.store(false, Ordering::Relaxed);
        #[cfg(any(windows, test))]
        let keys: Vec<i32> = spec
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(parse_ptt_vk)
            .collect();
        Self {
            held,
            enabled: enabled && mode != TalkMode::VoiceActivity && !spec.trim().is_empty(),
            #[cfg(any(windows, test))]
            keys,
        }
    }

    fn set(&self, pressed: bool) -> bool {
        let next = self.enabled && pressed;
        self.held.swap(next, Ordering::Relaxed) != next
    }

    #[cfg(any(windows, test))]
    fn poll(&self, pressed: impl Fn(i32) -> bool) -> bool {
        let all_down =
            self.enabled && !self.keys.is_empty() && self.keys.iter().all(|&vk| vk != 0 && pressed(vk));
        self.set(all_down)
    }
}

#[cfg(any(target_os = "linux", test))]
fn to_xkb_keysym(k: &str) -> Option<&'static str> {
    match k {
        "f1" => Some("F1"),
        "f2" => Some("F2"),
        "f3" => Some("F3"),
        "f4" => Some("F4"),
        "f5" => Some("F5"),
        "f6" => Some("F6"),
        "f7" => Some("F7"),
        "f8" => Some("F8"),
        "f9" => Some("F9"),
        "f10" => Some("F10"),
        "f11" => Some("F11"),
        "f12" => Some("F12"),
        "tab" => Some("Tab"),
        "space" => Some("space"),
        "capslock" | "caps" => Some("Caps_Lock"),
        "insert" | "ins" => Some("Insert"),
        "delete" | "del" => Some("Delete"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" | "pgup" => Some("Page_Up"),
        "pagedown" | "pgdn" => Some("Page_Down"),
        "backquote" | "`" | "~" => Some("grave"),
        "minus" | "-" => Some("minus"),
        "equal" | "=" => Some("equal"),
        "pause" => Some("Pause"),
        "scrolllock" => Some("Scroll_Lock"),
        "numpad0" | "num0" => Some("KP_0"),
        "numpad1" | "num1" => Some("KP_1"),
        "numpad2" | "num2" => Some("KP_2"),
        "numpad3" | "num3" => Some("KP_3"),
        "numpad4" | "num4" => Some("KP_4"),
        "numpad5" | "num5" => Some("KP_5"),
        "numpad6" | "num6" => Some("KP_6"),
        "numpad7" | "num7" => Some("KP_7"),
        "numpad8" | "num8" => Some("KP_8"),
        "numpad9" | "num9" => Some("KP_9"),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn to_wayland_trigger(spec: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut key: Option<String> = None;
    for raw in spec.split('+') {
        let p = raw.trim();
        let lower = p.to_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => out.push_str("<Control>"),
            "shift" => out.push_str("<Shift>"),
            "alt" => out.push_str("<Alt>"),
            "super" | "win" | "meta" | "cmd" => out.push_str("<Super>"),
            "" => {}
            other => {
                if key.is_some() {
                    return fallback.to_string();
                }
                if let Some(sym) = to_xkb_keysym(other) {
                    key = Some(sym.to_string());
                } else if other.len() == 1 {
                    let b = other.as_bytes()[0];
                    if b.is_ascii_lowercase() || b.is_ascii_digit() {
                        key = Some(other.to_string());
                    } else {
                        return fallback.to_string();
                    }
                } else {
                    return fallback.to_string();
                }
            }
        }
    }
    match key {
        Some(k) => {
            out.push_str(&k);
            out
        }
        None => fallback.to_string(),
    }
}

#[cfg(target_os = "linux")]
struct PortalCancel {
    cancelled: AtomicBool,
    waker: Mutex<Option<std::task::Waker>>,
}

#[cfg(target_os = "linux")]
impl PortalCancel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(false),
            waker: Mutex::new(None),
        })
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(w) = self.waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            w.wake();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[cfg(target_os = "linux")]
struct WaitCancel(Arc<PortalCancel>);

#[cfg(target_os = "linux")]
impl std::future::Future for WaitCancel {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.0.is_cancelled() {
            return std::task::Poll::Ready(());
        }
        *self.0.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        if self.0.is_cancelled() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    }
}

pub struct HotkeyController {
    enabled: Arc<AtomicBool>,
    manager: Option<GlobalHotKeyManager>,
    hk_mute: Option<HotKey>,
    hk_denoise: Option<HotKey>,
    hk_vc: Option<HotKey>,
    #[cfg(not(windows))]
    hk_ptt: Option<HotKey>,
    mute_id: Arc<AtomicU32>,
    denoise_id: Arc<AtomicU32>,
    vc_id: Arc<AtomicU32>,
    #[cfg(not(windows))]
    ptt_id: Arc<AtomicU32>,
    ptt: Arc<Mutex<PttState>>,
    #[cfg(target_os = "linux")]
    wayland_portal_gen: Arc<AtomicU32>,
    #[cfg(target_os = "linux")]
    wayland_portal_alive: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    wayland_portal_cancel: Option<Arc<PortalCancel>>,
    #[cfg(target_os = "linux")]
    wayland_portal_specs: Option<(String, String, String, String)>,
    #[cfg(target_os = "linux")]
    tx: Sender<HotkeyAction>,
    #[cfg(target_os = "linux")]
    wake: WindowWake,
    #[cfg(target_os = "linux")]
    last_specs: (String, String, String, String),
}

#[cfg(target_os = "linux")]
impl Drop for HotkeyController {
    fn drop(&mut self) {
        if let Some(cancel) = self.wayland_portal_cancel.take() {
            cancel.cancel();
        }
    }
}

impl HotkeyController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        enabled: bool,
        mute_spec: &str,
        denoise_spec: &str,
        vc_spec: &str,
        ptt_spec: &str,
        talk_mode: TalkMode,
        ptt_held: Arc<AtomicBool>,
        tx: Sender<HotkeyAction>,
        wake: WindowWake,
    ) -> Self {
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        let ptt = Arc::new(Mutex::new(PttState::new(ptt_held, enabled, talk_mode, ptt_spec)));

        #[cfg(target_os = "linux")]
        if crate::platform::is_wayland() {
            let mut ctrl = Self {
                enabled: enabled_flag,
                manager: None,
                hk_mute: None,
                hk_denoise: None,
                hk_vc: None,
                hk_ptt: None,
                mute_id: Arc::new(AtomicU32::new(0)),
                denoise_id: Arc::new(AtomicU32::new(0)),
                vc_id: Arc::new(AtomicU32::new(0)),
                ptt_id: Arc::new(AtomicU32::new(0)),
                ptt,
                wayland_portal_gen: Arc::new(AtomicU32::new(0)),
                wayland_portal_alive: Arc::new(AtomicBool::new(false)),
                wayland_portal_cancel: None,
                wayland_portal_specs: None,
                tx,
                wake,
                last_specs: (
                    mute_spec.to_string(),
                    denoise_spec.to_string(),
                    vc_spec.to_string(),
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
        let hk_vc = parse_hotkey(vc_spec);
        #[cfg(not(windows))]
        let hk_ptt = if talk_mode != TalkMode::VoiceActivity {
            parse_hotkey(ptt_spec)
        } else {
            None
        };

        let mute_id = Arc::new(AtomicU32::new(hk_mute.map(|h| h.id()).unwrap_or(0)));
        let denoise_id = Arc::new(AtomicU32::new(hk_denoise.map(|h| h.id()).unwrap_or(0)));
        let vc_id = Arc::new(AtomicU32::new(hk_vc.map(|h| h.id()).unwrap_or(0)));
        #[cfg(not(windows))]
        let ptt_id = Arc::new(AtomicU32::new(hk_ptt.map(|h| h.id()).unwrap_or(0)));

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
                if let Some(hk) = hk_vc {
                    let _ = mgr.register(hk);
                }
                #[cfg(not(windows))]
                if let Some(hk) = hk_ptt {
                    let _ = mgr.register(hk);
                }
            }
            logger::info(
                "HOTKEY",
                format!(
                    "Global hotkeys initialized (Mute={mute_spec}, Denoise={denoise_spec}, VC={vc_spec}, PTT={ptt_spec})"
                ),
            );
        } else {
            #[cfg(windows)]
            logger::warn(
                "HOTKEY",
                "Global hotkey manager unavailable; Windows PTT/PTM polling remains active",
            );
            #[cfg(not(windows))]
            logger::warn("HOTKEY", "Global hotkey manager unavailable");
        }

        let has_manager = manager.is_some();
        if has_manager || cfg!(windows) {
            let m_id = Arc::clone(&mute_id);
            let d_id = Arc::clone(&denoise_id);
            let v_id = Arc::clone(&vc_id);
            #[cfg(not(windows))]
            let p_id = Arc::clone(&ptt_id);
            let ptt_bg = Arc::clone(&ptt);
            let flag_bg = Arc::clone(&enabled_flag);
            let _ = std::thread::Builder::new()
                .name("clearwave-hotkeys".to_string())
                .spawn(move || loop {
                    let mut woke = false;

                    if has_manager {
                        let mid = m_id.load(Ordering::Relaxed);
                        let did = d_id.load(Ordering::Relaxed);
                        let vid = v_id.load(Ordering::Relaxed);

                        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                            if !flag_bg.load(Ordering::Relaxed) {
                                continue;
                            }
                            if ev.state == HotKeyState::Pressed {
                                if mid != 0 && ev.id == mid {
                                    let _ = tx.send(HotkeyAction::ToggleMute);
                                    woke = true;
                                    continue;
                                } else if did != 0 && ev.id == did {
                                    let _ = tx.send(HotkeyAction::ToggleDenoise);
                                    woke = true;
                                    continue;
                                } else if vid != 0 && ev.id == vid {
                                    let _ = tx.send(HotkeyAction::ToggleVoiceChanger);
                                    woke = true;
                                    continue;
                                }
                            }
                            #[cfg(not(windows))]
                            {
                                let state = ptt_bg.lock().unwrap_or_else(|e| e.into_inner());
                                let pid = p_id.load(Ordering::Relaxed);
                                if pid != 0 && ev.id == pid {
                                    woke |= state.set(ev.state == HotKeyState::Pressed);
                                }
                            }
                        }
                    }

                    // On Windows, poll Win32 GetAsyncKeyState for zero-hook Push-to-Talk / Push-to-Mute
                    // (supports single keys, modifier keys, AND Mouse4 / Mouse5 side buttons!)
                    #[cfg(windows)]
                    {
                        woke |= ptt_bg
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .poll(crate::platform::is_virtual_key_pressed);
                    }

                    if woke {
                        wake.wake_from_bg();
                    }
                    std::thread::sleep(Duration::from_millis(15));
                });
        }

        Self {
            enabled: enabled_flag,
            manager,
            hk_mute,
            hk_denoise,
            hk_vc,
            #[cfg(not(windows))]
            hk_ptt,
            mute_id,
            denoise_id,
            vc_id,
            #[cfg(not(windows))]
            ptt_id,
            ptt,
            #[cfg(target_os = "linux")]
            wayland_portal_gen: Arc::new(AtomicU32::new(0)),
            #[cfg(target_os = "linux")]
            wayland_portal_alive: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "linux")]
            wayland_portal_cancel: None,
            #[cfg(target_os = "linux")]
            wayland_portal_specs: None,
            #[cfg(target_os = "linux")]
            tx: tx_clone,
            #[cfg(target_os = "linux")]
            wake: wake_clone,
            #[cfg(target_os = "linux")]
            last_specs: (
                mute_spec.to_string(),
                denoise_spec.to_string(),
                vc_spec.to_string(),
                ptt_spec.to_string(),
            ),
        }
    }

    #[cfg(target_os = "linux")]
    fn start_wayland_portal(&mut self) {
        if self.wayland_portal_cancel.is_some()
            && self.wayland_portal_alive.load(Ordering::Acquire)
            && self.wayland_portal_specs.as_ref() == Some(&self.last_specs)
        {
            return;
        }
        if let Some(prev) = self.wayland_portal_cancel.take() {
            prev.cancel();
        }
        let generation = self.wayland_portal_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let cancel = PortalCancel::new();
        self.wayland_portal_cancel = Some(Arc::clone(&cancel));
        self.wayland_portal_specs = Some(self.last_specs.clone());
        self.wayland_portal_alive.store(true, Ordering::Release);

        let tx_portal = self.tx.clone();
        let wake_portal = self.wake.clone();
        let flag_portal = Arc::clone(&self.enabled);
        let ptt = Arc::clone(&self.ptt);
        let gen_counter = Arc::clone(&self.wayland_portal_gen);
        let alive_flag = Arc::clone(&self.wayland_portal_alive);
        let specs = self.last_specs.clone();
        let _ = std::thread::Builder::new()
            .name("clearwave-wayland-hotkeys".to_string())
            .spawn(move || {
                let result = run_wayland_portal_hotkeys(
                    flag_portal,
                    &ptt,
                    specs,
                    tx_portal,
                    wake_portal,
                    cancel,
                );
                if gen_counter.load(Ordering::Acquire) == generation {
                    alive_flag.store(false, Ordering::Release);
                    ptt.lock().unwrap_or_else(|e| e.into_inner()).set(false);
                }
                if let Err(err) = result {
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

    /// Rebinds Mute, Denoise, Voice Changer, and Push-to-Talk hotkeys live without restarting ClearWave.
    pub fn rebind(
        &mut self,
        enabled: bool,
        mute_spec: &str,
        denoise_spec: &str,
        vc_spec: &str,
        ptt_spec: &str,
        talk_mode: TalkMode,
    ) {
        let mut state = self.ptt.lock().unwrap_or_else(|e| e.into_inner());
        *state = PttState::new(Arc::clone(&state.held), enabled, talk_mode, ptt_spec);
        self.enabled.store(enabled, Ordering::Relaxed);

        #[cfg(target_os = "linux")]
        {
            self.last_specs = (
                mute_spec.to_string(),
                denoise_spec.to_string(),
                vc_spec.to_string(),
                ptt_spec.to_string(),
            );
            if crate::platform::is_wayland() {
                drop(state);
                if enabled {
                    self.start_wayland_portal();
                } else {
                    if let Some(cancel) = self.wayland_portal_cancel.take() {
                        cancel.cancel();
                    }
                    self.wayland_portal_alive.store(false, Ordering::Release);
                    self.wayland_portal_specs = None;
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
            if let Some(old) = self.hk_vc.take() {
                let _ = mgr.unregister(old);
            }
            #[cfg(not(windows))]
            if let Some(old) = self.hk_ptt.take() {
                let _ = mgr.unregister(old);
            }

            let new_mute = parse_hotkey(mute_spec);
            let new_denoise = parse_hotkey(denoise_spec);
            let new_vc = parse_hotkey(vc_spec);
            self.mute_id
                .store(new_mute.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);
            self.denoise_id
                .store(new_denoise.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);
            self.vc_id
                .store(new_vc.map(|h| h.id()).unwrap_or(0), Ordering::Relaxed);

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
                if let Some(hk) = new_vc {
                    let _ = mgr.register(hk);
                }
                #[cfg(not(windows))]
                if let Some(hk) = new_ptt {
                    let _ = mgr.register(hk);
                }
            }
            self.hk_mute = new_mute;
            self.hk_denoise = new_denoise;
            self.hk_vc = new_vc;
            #[cfg(not(windows))]
            {
                self.hk_ptt = new_ptt;
            }
            logger::info(
                "HOTKEY",
                format!(
                    "Rebound hotkeys (enabled={enabled}, Mute={mute_spec}, Denoise={denoise_spec}, VC={vc_spec}, PTT={ptt_spec}, mode={talk_mode:?})"
                ),
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn run_wayland_portal_hotkeys(
    enabled: Arc<AtomicBool>,
    ptt: &Mutex<PttState>,
    specs: (String, String, String, String),
    tx: Sender<HotkeyAction>,
    wake: WindowWake,
    cancel: Arc<PortalCancel>,
) -> Result<(), String> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_lite::StreamExt;

    futures_lite::future::block_on(async move {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let proxy = GlobalShortcuts::new()
            .await
            .map_err(|e| format!("proxy init: {e}"))?;
        if cancel.is_cancelled() {
            return Ok(());
        }
        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(|e| format!("session create: {e}"))?;
        if cancel.is_cancelled() {
            return Ok(());
        }

        let trig_mute = to_wayland_trigger(&specs.0, "<Control><Shift>m");
        let trig_denoise = to_wayland_trigger(&specs.1, "<Control><Shift>n");
        let trig_vc = to_wayland_trigger(&specs.2, "<Control><Shift>v");
        let trig_ptt = to_wayland_trigger(&specs.3, "F9");

        let shortcuts = [
            NewShortcut::new("toggle-mute", "Toggle Microphone Mute")
                .preferred_trigger(trig_mute.as_str()),
            NewShortcut::new("toggle-denoise", "Toggle Noise Suppression")
                .preferred_trigger(trig_denoise.as_str()),
            NewShortcut::new("toggle-voice-changer", "Toggle Voice Changer")
                .preferred_trigger(trig_vc.as_str()),
            NewShortcut::new("push-to-talk", "Push-to-Talk / Push-to-Mute")
                .preferred_trigger(trig_ptt.as_str()),
        ];

        let _bound = proxy
            .bind_shortcuts(&session, &shortcuts, None, Default::default())
            .await
            .map_err(|e| format!("bind shortcuts: {e}"))?
            .response()
            .map_err(|e| format!("bind response: {e}"))?;
        if cancel.is_cancelled() {
            return Ok(());
        }

        logger::info(
            "HOTKEY",
            format!(
                "Wayland GlobalShortcuts portal active ({trig_mute} / {trig_denoise} / {trig_vc} / {trig_ptt})"
            ),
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

        enum LoopStep {
            Event(Option<PortalEv>),
            Cancelled,
        }

        let act_stream = activated.map(|e| PortalEv::Act(e.shortcut_id().to_string()));
        let deact_stream = deactivated.map(|e| PortalEv::Deact(e.shortcut_id().to_string()));
        let merged = futures_lite::stream::or(act_stream, deact_stream);
        futures_lite::pin!(merged);

        loop {
            if cancel.is_cancelled() {
                break;
            }
            let wait_cancel = WaitCancel(Arc::clone(&cancel));
            let step = futures_lite::future::or(
                async { LoopStep::Event(merged.next().await) },
                async {
                    wait_cancel.await;
                    LoopStep::Cancelled
                },
            )
            .await;
            let ev = match step {
                LoopStep::Event(Some(ev)) => ev,
                LoopStep::Event(None) | LoopStep::Cancelled => break,
            };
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
                    "toggle-voice-changer" => {
                        let _ = tx.send(HotkeyAction::ToggleVoiceChanger);
                        wake.wake_from_bg();
                    }
                    "push-to-talk" => {
                        ptt.lock().unwrap_or_else(|e| e.into_inner()).set(true);
                        wake.wake_from_bg();
                    }
                    _ => {}
                },
                PortalEv::Deact(id) => {
                    if id == "push-to-talk" {
                        ptt.lock().unwrap_or_else(|e| e.into_inner()).set(false);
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
    fn ptt_requires_the_whole_chord_and_supports_punctuation() {
        let held = Arc::new(AtomicBool::new(false));
        let state = PttState::new(held.clone(), true, TalkMode::PushToTalk, "Ctrl+Shift+V");
        assert!(!state.poll(|k| k == 0x56));
        assert!(state.poll(|k| matches!(k, 0x11 | 0x10 | 0x56)));
        assert!(held.load(Ordering::Relaxed));
        assert!(state.poll(|k| k != 0x11));
        assert!(!held.load(Ordering::Relaxed));
        assert_eq!(parse_ptt_vk("Minus"), 0xBD);
        assert_eq!(parse_ptt_vk("Equal"), 0xBB);
        let invalid = PttState::new(held, true, TalkMode::PushToTalk, "bogus+V");
        assert!(!invalid.poll(|_| true));
    }

    #[test]
    fn disabling_or_rebinding_ptt_clears_held_without_release_event() {
        let held = Arc::new(AtomicBool::new(false));
        let state = PttState::new(held.clone(), true, TalkMode::PushToTalk, "F9");
        assert!(state.set(true));
        let disabled = PttState::new(held.clone(), false, TalkMode::PushToTalk, "F9");
        assert!(!held.load(Ordering::Relaxed));
        assert!(!disabled.set(true));
        assert!(!disabled.poll(|_| true));
        let state = PttState::new(held.clone(), true, TalkMode::PushToTalk, "F9");
        assert!(state.set(true));
        let _new = PttState::new(held.clone(), true, TalkMode::PushToTalk, "F8");
        assert!(!held.load(Ordering::Relaxed));
    }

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

    #[test]
    fn maps_wayland_xkb_triggers_with_correct_case() {
        assert_eq!(to_wayland_trigger("F9", "F9"), "F9");
        assert_eq!(to_wayland_trigger("f12", "F9"), "F12");
        assert_eq!(
            to_wayland_trigger("Ctrl+Shift+M", "<Control><Shift>m"),
            "<Control><Shift>m"
        );
        assert_eq!(
            to_wayland_trigger("Ctrl+Shift+V", "<Control><Shift>v"),
            "<Control><Shift>v"
        );
        assert_eq!(
            to_wayland_trigger("Alt+PageUp", "F9"),
            "<Alt>Page_Up"
        );
        assert_eq!(to_wayland_trigger("PgDn", "F9"), "Page_Down");
        assert_eq!(to_wayland_trigger("CapsLock", "F9"), "Caps_Lock");
        assert_eq!(to_wayland_trigger("Backquote", "F9"), "grave");
        assert_eq!(to_wayland_trigger("~", "F9"), "grave");
        assert_eq!(to_wayland_trigger("Numpad5", "F9"), "KP_5");
        assert_eq!(to_wayland_trigger("num0", "F9"), "KP_0");
        assert_eq!(to_wayland_trigger("Super+Tab", "F9"), "<Super>Tab");
        assert_eq!(to_wayland_trigger("Ctrl+Alt+Space", "F9"), "<Control><Alt>space");
        assert_eq!(to_wayland_trigger("Insert", "F9"), "Insert");
        assert_eq!(to_wayland_trigger("Del", "F9"), "Delete");
        assert_eq!(to_wayland_trigger("Home", "F9"), "Home");
        assert_eq!(to_wayland_trigger("End", "F9"), "End");
        assert_eq!(to_wayland_trigger("-", "F9"), "minus");
        assert_eq!(to_wayland_trigger("=", "F9"), "equal");
        assert_eq!(to_wayland_trigger("Pause", "F9"), "Pause");
        assert_eq!(to_wayland_trigger("ScrollLock", "F9"), "Scroll_Lock");
        assert_eq!(to_wayland_trigger("Ctrl+5", "F9"), "<Control>5");
        assert_eq!(to_wayland_trigger("", "<Control><Shift>v"), "<Control><Shift>v");
        assert_eq!(to_wayland_trigger("Ctrl+Shift+", "<Control><Shift>v"), "<Control><Shift>v");
    }

    #[test]
    fn voice_changer_hotkey_action_and_parsing() {
        let vc_hk = parse_hotkey("Ctrl+Shift+V").expect("Ctrl+Shift+V must parse");
        let mute_hk = parse_hotkey("Ctrl+Shift+M").expect("Ctrl+Shift+M must parse");
        assert_ne!(vc_hk.id(), mute_hk.id());
        assert_ne!(HotkeyAction::ToggleVoiceChanger, HotkeyAction::ToggleMute);
        assert_ne!(HotkeyAction::ToggleVoiceChanger, HotkeyAction::ToggleDenoise);
    }
}
