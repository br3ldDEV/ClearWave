use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "linux")]
static TERMINATE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns true if a termination signal (SIGINT/SIGTERM) was received on Linux.
#[cfg(target_os = "linux")]
pub fn terminate_requested() -> bool {
    TERMINATE_REQUESTED.load(Ordering::Relaxed)
}

#[cfg(not(target_os = "linux"))]
pub fn terminate_requested() -> bool {
    false
}

/// Installs SIGINT / SIGTERM handlers on Linux so the app can exit cleanly
/// and unload any virtual PulseAudio/PipeWire microphone modules.
#[cfg(target_os = "linux")]
pub fn install_signal_handlers() {
    extern "C" fn handle_signal(_sig: libc::c_int) {
        TERMINATE_REQUESTED.store(true, Ordering::SeqCst);
    }
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn install_signal_handlers() {}

/// Returns whether the current desktop session is running under Wayland.
#[cfg(target_os = "linux")]
pub fn is_wayland() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var("XDG_SESSION_TYPE")
        .map(|s| s.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn is_wayland() -> bool {
    false
}

/// Human-readable display/session tag for diagnostic reports.
pub fn session_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows"
    }
    #[cfg(target_os = "linux")]
    {
        if is_wayland() {
            "Wayland"
        } else if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            "X11"
        } else {
            "Headless"
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        std::env::consts::OS
    }
}

/// Returns the platform-appropriate per-user configuration directory for ClearWave.
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("ClearWave");
            }
        }
        PathBuf::from(".")
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("clearwave");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".config").join("clearwave");
            }
        }
        PathBuf::from(".")
    }
}

/// Returns the user's Desktop directory (falling back to home directory).
pub fn desktop_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let desk = PathBuf::from(&profile).join("Desktop");
            if desk.is_dir() {
                return desk;
            }
            return PathBuf::from(profile);
        }
        PathBuf::from(".")
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg_desk) = std::env::var("XDG_DESKTOP_DIR") {
            let p = PathBuf::from(xdg_desk);
            if p.is_dir() {
                return p;
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                // Parse ~/.config/user-dirs.dirs to support localized Desktop names (e.g. "Рабочий стол")
                let cfg_base = std::env::var("XDG_CONFIG_HOME")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(&home).join(".config"));
                if let Ok(text) = std::fs::read_to_string(cfg_base.join("user-dirs.dirs")) {
                    for line in text.lines() {
                        let line = line.trim();
                        if let Some(rest) = line.strip_prefix("XDG_DESKTOP_DIR=") {
                            let val = rest.trim().trim_matches('"');
                            let expanded = if let Some(rel) = val.strip_prefix("$HOME/") {
                                PathBuf::from(&home).join(rel)
                            } else if val == "$HOME" {
                                PathBuf::from(&home)
                            } else {
                                PathBuf::from(val)
                            };
                            if expanded.is_dir() {
                                return expanded;
                            }
                        }
                    }
                }
                let desk = PathBuf::from(&home).join("Desktop");
                if desk.is_dir() {
                    return desk;
                }
                return PathBuf::from(home);
            }
        }
        PathBuf::from(".")
    }
}

/// Loads a crisp system sans-serif UI font with Cyrillic + Latin coverage.
pub fn load_system_ui_font() -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        let win_dir = std::env::var("WINDIR")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("SystemRoot").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| r"C:\Windows".to_string());
        std::fs::read(PathBuf::from(win_dir).join("Fonts").join("segoeui.ttf")).ok()
    }
    #[cfg(target_os = "linux")]
    {
        const CANDIDATES: &[&str] = &[
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
            "/usr/share/fonts/cantarell/Cantarell-Regular.otf",
            "/usr/share/fonts/adobe-source-sans-pro/SourceSansPro-Regular.otf",
        ];
        for path in CANDIDATES {
            if let Ok(bytes) = std::fs::read(path) {
                return Some(bytes);
            }
        }
        // Fallback via fontconfig (covers NixOS, Guix, custom font setups, Fedora/Arch variants)
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:lang=ru"])
            .output()
        {
            if out.status.success() {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !path.is_empty() {
                    if let Ok(bytes) = std::fs::read(&path) {
                        return Some(bytes);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens a URL or directory in the user's default browser / file manager.
#[cfg(windows)]
pub fn open_shell(target: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op = to_wide("open");
    let file = to_wide(target);
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(target_os = "linux")]
pub fn open_shell(target: &str) {
    use std::process::{Command, Stdio};
    let _ = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn open_shell(_target: &str) {}

// ── Autostart ───────────────────────────────────────────────────────────────

#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const APP_VALUE: &str = "ClearWave";

#[cfg(windows)]
pub fn autostart_get() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(APP_VALUE);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return false;
        }
        let res = RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        RegCloseKey(hkey);
        res == ERROR_SUCCESS
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_file() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("autostart").join("clearwave.desktop"))
}

#[cfg(target_os = "linux")]
pub fn autostart_get() -> bool {
    let Some(path) = linux_autostart_file() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    !text.lines().any(|l| {
        let t = l.trim();
        t.eq_ignore_ascii_case("Hidden=true")
            || t.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn autostart_get() -> bool {
    false
}

#[cfg(windows)]
pub fn autostart_set(enable: bool) {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(APP_VALUE);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        let rc = if enable {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        } else {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" --tray", exe.display());
                let wide = to_wide(&cmd);
                let byte_len = (wide.len() * 2) as u32;
                let _ = RegSetValueExW(
                    hkey,
                    val.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    byte_len,
                );
            }
        } else {
            let _ = RegDeleteValueW(hkey, val.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

#[cfg(target_os = "linux")]
pub fn autostart_set(enable: bool) {
    let Some(path) = linux_autostart_file() else {
        return;
    };
    if enable {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let exe = std::env::var("APPIMAGE")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::current_exe().ok().map(|p| p.display().to_string()))
            .unwrap_or_else(|| "clearwave".to_string());
        let escaped = exe
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`")
            .replace('%', "%%");
        let desktop = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Version=1.0\n\
             Name=ClearWave\n\
             Comment=Ultra-low-latency microphone noise suppression\n\
             Exec=\"{escaped}\" --tray\n\
             Icon=clearwave\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;\n\
             StartupWMClass=io.github.clearwave.ClearWave\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        let _ = std::fs::write(path, desktop);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn autostart_set(_enable: bool) {}

// ── Single Instance Guard & Wake-Up IPC ─────────────────────────────────────

#[cfg(windows)]
const SHOW_EVENT_NAME: &str = "Local\\ClearWaveAppShowWindowEvent";

#[cfg(target_os = "linux")]
fn linux_runtime_dir() -> PathBuf {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::geteuid() };
    if let Some(dir) = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
    {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && m.uid() == uid) {
            return dir;
        }
    }
    let fallback = std::env::temp_dir().join(format!("clearwave-runtime-{uid}"));
    let _ = std::fs::create_dir(&fallback);
    if let Ok(meta) = std::fs::symlink_metadata(&fallback) {
        if meta.is_dir() && meta.uid() == uid {
            let _ = std::fs::set_permissions(&fallback, std::fs::Permissions::from_mode(0o700));
            return fallback;
        }
    }
    fallback
}

#[cfg(target_os = "linux")]
fn linux_ipc_socket_path() -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    linux_runtime_dir().join(format!("clearwave-{uid}.sock"))
}

pub enum AcquireResult {
    Acquired(SingleInstance),
    AlreadyRunning,
    Error(String),
}

/// Prevents launching duplicate instances of ClearWave and wakes the existing window if hidden.
#[cfg(windows)]
pub struct SingleInstance {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl SingleInstance {
    pub fn acquire() -> AcquireResult {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::{
            CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        let name = to_wide("Local\\ClearWaveAppSingleInstanceMutex");
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if h.is_null() {
                let err = GetLastError();
                return AcquireResult::Error(format!("CreateMutexW failed (win32 error {err})"));
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                // Allow the already-running instance to bring its window to the foreground
                AllowSetForegroundWindow(ASFW_ANY);
                // Signal the already-running instance to show & focus its window
                let ev_name = to_wide(SHOW_EVENT_NAME);
                let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
                if !ev.is_null() {
                    SetEvent(ev);
                    CloseHandle(ev);
                }
                return AcquireResult::AlreadyRunning;
            }
            AcquireResult::Acquired(Self { handle: h })
        }
    }
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
pub fn spawn_show_listener(on_show: impl Fn() + Send + 'static) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

    let _ = std::thread::Builder::new()
        .name("clearwave-ipc".to_string())
        .spawn(move || {
            let ev_name = to_wide(SHOW_EVENT_NAME);
            let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, ev_name.as_ptr()) };
            if ev.is_null() {
                return;
            }
            loop {
                let res = unsafe { WaitForSingleObject(ev, INFINITE) };
                if res == WAIT_OBJECT_0 {
                    on_show();
                } else {
                    break;
                }
            }
            unsafe {
                CloseHandle(ev);
            }
        });
}

#[cfg(target_os = "linux")]
pub struct SingleInstance {
    _file: std::fs::File,
    sock_path: PathBuf,
}

#[cfg(target_os = "linux")]
impl SingleInstance {
    pub fn acquire() -> AcquireResult {
        use std::fs::OpenOptions;
        use std::io::Write;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        use std::os::unix::io::AsRawFd;
        use std::os::unix::net::UnixStream;

        let lock_dir = linux_runtime_dir();
        let uid = unsafe { libc::geteuid() };
        if let Ok(meta) = std::fs::symlink_metadata(&lock_dir) {
            if !meta.is_dir() || meta.uid() != uid {
                return AcquireResult::Error("Runtime lock directory ownership check failed".to_string());
            }
        }
        let lock_path = lock_dir.join(format!("clearwave-{uid}.lock"));
        let sock_path = linux_ipc_socket_path();

        let file = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(e) => return AcquireResult::Error(format!("Failed to open lock file: {e}")),
        };
        if let Ok(meta) = file.metadata() {
            if meta.uid() != uid {
                return AcquireResult::Error("Lock file ownership check failed".to_string());
            }
        }

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            // Wake the running instance if it is minimized to tray
            if let Ok(mut stream) = UnixStream::connect(&sock_path) {
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(250)));
                let _ = stream.write_all(b"SHOW\n");
            }
            return AcquireResult::AlreadyRunning;
        }
        AcquireResult::Acquired(Self {
            _file: file,
            sock_path,
        })
    }
}

#[cfg(target_os = "linux")]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

#[cfg(target_os = "linux")]
pub fn spawn_show_listener(on_show: impl Fn() + Send + 'static) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;

    let uid = unsafe { libc::geteuid() };
    let sock_path = linux_ipc_socket_path();
    if let Ok(meta) = std::fs::symlink_metadata(&sock_path) {
        if meta.uid() != uid {
            return;
        }
    }
    let _ = std::fs::remove_file(&sock_path);
    let Ok(listener) = UnixListener::bind(&sock_path) else {
        return;
    };
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
    let _ = std::thread::Builder::new()
        .name("clearwave-ipc".to_string())
        .spawn(move || {
            for conn in listener.incoming() {
                if conn.is_ok() {
                    on_show();
                }
            }
        });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub struct SingleInstance;

#[cfg(not(any(windows, target_os = "linux")))]
impl SingleInstance {
    pub fn acquire() -> AcquireResult {
        AcquireResult::Acquired(Self)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn spawn_show_listener(_on_show: impl Fn() + Send + 'static) {}

// ── Cross-Platform Hidden-Window Wake Helper ────────────────────────────────

/// Handle that reliably wakes `eframe::App::update()` from background threads,
/// including on Windows when the root window is hidden to tray (`SW_HIDE`) or
/// minimized (`SW_MINIMIZE`).
///
/// On Windows, `eframe 0.31` + `winit 0.30` only executes `App::update()` and
/// `ViewportCommand`s upon `WM_PAINT`, and Win32 never synthesizes `WM_PAINT`
/// from `RedrawWindow(..., RDW_INTERNALPAINT)` while a window is hidden.
/// Delivering `WM_PAINT` via cross-thread `SendNotifyMessageW` wakes the Win32
/// message loop directly without blocking the caller and resets `eframe`'s
/// `ControlFlow::Poll` back to `ControlFlow::Wait` (0% idle CPU).
#[derive(Clone)]
pub struct WindowWake {
    ctx: eframe::egui::Context,
    #[cfg(windows)]
    inner: std::sync::Arc<WindowsWakeInner>,
}

#[cfg(windows)]
struct WindowsWakeInner {
    hwnd: isize,
    hidden_hint: std::sync::atomic::AtomicBool,
    stop: std::sync::atomic::AtomicBool,
    schedule: std::sync::Mutex<Option<std::time::Instant>>,
    cv: std::sync::Condvar,
}

#[cfg(windows)]
fn extract_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    cc.window_handle()
        .ok()
        .and_then(|wh| match wh.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        })
        .unwrap_or(0)
}

#[cfg(windows)]
fn win_needs_native_paint(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible};
    if hwnd == 0 {
        return false;
    }
    let h = hwnd as HWND;
    unsafe { IsWindow(h) != 0 && (IsWindowVisible(h) == 0 || IsIconic(h) != 0) }
}

/// Must only be called from a background thread (never synchronously from the UI thread).
#[cfg(windows)]
fn win_send_hidden_paint(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendNotifyMessageW, WM_PAINT};
    if !win_needs_native_paint(hwnd) {
        return false;
    }
    let h = hwnd as HWND;
    unsafe { SendNotifyMessageW(h, WM_PAINT, 0, 0) != 0 }
}

impl WindowWake {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        #[cfg(windows)]
        {
            use std::sync::atomic::AtomicBool;
            use std::sync::{Arc, Condvar, Mutex};

            let hwnd = extract_hwnd(cc);
            let inner = Arc::new(WindowsWakeInner {
                hwnd,
                hidden_hint: AtomicBool::new(false),
                stop: AtomicBool::new(false),
                schedule: Mutex::new(None),
                cv: Condvar::new(),
            });

            if hwnd != 0 {
                let worker_inner = Arc::clone(&inner);
                let _ = std::thread::Builder::new()
                    .name("clearwave-win-wake".to_string())
                    .spawn(move || {
                        let mut guard = worker_inner
                            .schedule
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        while !worker_inner.stop.load(std::sync::atomic::Ordering::Relaxed) {
                            match *guard {
                                None => {
                                    guard = worker_inner
                                        .cv
                                        .wait(guard)
                                        .unwrap_or_else(|e| e.into_inner());
                                }
                                Some(deadline) => {
                                    let now = std::time::Instant::now();
                                    if now >= deadline {
                                        *guard = None;
                                        drop(guard);
                                        win_send_hidden_paint(worker_inner.hwnd);
                                        guard = worker_inner
                                            .schedule
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                    } else {
                                        let wait_for = deadline.saturating_duration_since(now);
                                        let (next_guard, _) = worker_inner
                                            .cv
                                            .wait_timeout(guard, wait_for)
                                            .unwrap_or_else(|e| e.into_inner());
                                        guard = next_guard;
                                    }
                                }
                            }
                        }
                    });
            }

            Self {
                ctx: cc.egui_ctx.clone(),
                inner,
            }
        }
        #[cfg(not(windows))]
        {
            Self {
                ctx: cc.egui_ctx.clone(),
            }
        }
    }

    /// Updates whether the app considers itself hidden to tray (used to bridge
    /// the sub-millisecond window before `ShowWindow(SW_HIDE)` finishes).
    pub fn set_hidden(&self, hidden: bool) {
        #[cfg(windows)]
        {
            self.inner
                .hidden_hint
                .store(hidden, std::sync::atomic::Ordering::Release);
        }
        #[cfg(not(windows))]
        {
            let _ = hidden;
        }
    }

    /// Wakes `eframe::App::update()` from a background thread (tray, hotkeys, IPC, updater).
    pub fn wake_from_bg(&self) {
        #[cfg(windows)]
        {
            if win_send_hidden_paint(self.inner.hwnd) {
                return;
            }
            self.ctx.request_repaint();
            if self
                .inner
                .hidden_hint
                .load(std::sync::atomic::Ordering::Acquire)
            {
                // In case `ShowWindow(SW_HIDE)` is about to run right after this call,
                // schedule a fallback native paint so the event is never lost.
                self.schedule_hidden_poke(std::time::Duration::from_millis(35));
            }
        }
        #[cfg(not(windows))]
        {
            self.ctx.request_repaint();
        }
    }

    /// Applies Windows 11 DWM rounded corners and custom border color (no-op on Windows 10 and non-Windows).
    pub fn set_dwm_style(&self, rounded: bool, border_rgb: Option<[u8; 3]>) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

            if self.inner.hwnd == 0 {
                return;
            }
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWA_BORDER_COLOR: u32 = 34;
            const DWMWCP_DONOTROUND: u32 = 1;
            const DWMWCP_ROUND: u32 = 2;
            const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

            let hwnd = self.inner.hwnd as HWND;
            let corner_pref: u32 = if rounded {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            let border_color: u32 = match border_rgb {
                Some([r, g, b]) => (r as u32) | ((g as u32) << 8) | ((b as u32) << 16),
                None => DWMWA_COLOR_DEFAULT,
            };
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&corner_pref as *const u32).cast::<std::ffi::c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&border_color as *const u32).cast::<std::ffi::c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (rounded, border_rgb);
        }
    }

    /// Schedules a single wake of `App::update()` after `delay` (safe to call from UI thread).
    #[cfg(windows)]
    pub fn schedule_hidden_poke(&self, delay: std::time::Duration) {
        if self.inner.hwnd == 0 {
            return;
        }
        let target = std::time::Instant::now() + delay;
        if let Ok(mut guard) = self.inner.schedule.lock() {
            *guard = Some(match *guard {
                Some(existing) => existing.min(target),
                None => target,
            });
            self.inner.cv.notify_one();
        }
    }
}

// ── Running Process Detection (Auto-Profiles) & Audio Thread Priority ───────

/// Returns lowercase executable names (without `.exe` suffix) of currently running processes.
/// Uses native Win32 ToolHelp snapshot on Windows and `/proc/*/comm` on Linux (zero subprocesses).
pub fn list_running_process_names() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        let mut names = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return names;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let raw = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                    let stem = raw.strip_suffix(".exe").unwrap_or(&raw).to_string();
                    if !stem.is_empty() {
                        names.push(stem);
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        names
    }
    #[cfg(target_os = "linux")]
    {
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let fname = entry.file_name();
                if let Some(s) = fname.to_str() {
                    if s.bytes().all(|b| b.is_ascii_digit()) {
                        if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
                            let clean = comm.trim().to_lowercase();
                            if !clean.is_empty() {
                                names.push(clean);
                            }
                        }
                    }
                }
            }
        }
        names
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Gently raises the current real-time DSP worker thread priority to reduce audio XRuns.
pub fn boost_audio_thread_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }
}

/// Polls whether a Win32 virtual key (including Mouse4=0x05 / Mouse5=0x06) is currently held down.
#[cfg(windows)]
pub fn is_virtual_key_pressed(vk: i32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    if vk <= 0 {
        return false;
    }
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Verifies that cross-thread `SendNotifyMessageW(hwnd, WM_PAINT, 0, 0)` wakes
    /// a hidden Win32 window (`SW_HIDE`) waiting in `MsgWaitForMultipleObjectsEx`
    /// and delivers `WM_PAINT` directly to its `WndProc`.
    #[test]
    fn hidden_window_receives_cross_thread_wm_paint() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
            IsWindowVisible, MsgWaitForMultipleObjectsEx, PeekMessageW, RegisterClassW,
            SetWindowLongPtrW, TranslateMessage, GWLP_USERDATA, MSG, MWMO_INPUTAVAILABLE,
            PM_REMOVE, QS_ALLINPUT, WM_PAINT, WNDCLASSW, WS_OVERLAPPED,
        };

        unsafe extern "system" fn test_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_PAINT {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const AtomicBool;
                if !ptr.is_null() {
                    (*ptr).store(true, Ordering::SeqCst);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let got_paint = Arc::new(AtomicBool::new(false));
        let class_name = to_wide("ClearWaveHiddenPaintTestClass");
        let hwnd = unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wndproc),
                lpszClassName: class_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_OVERLAPPED, // Notably NO WS_VISIBLE -> hidden window
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!h.is_null(), "CreateWindowExW failed");
            assert_eq!(IsWindowVisible(h), 0, "Window must start hidden");
            SetWindowLongPtrW(h, GWLP_USERDATA, Arc::as_ptr(&got_paint) as isize);
            h
        };

        let hwnd_raw = hwnd as isize;
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            assert!(win_send_hidden_paint(hwnd_raw));
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while !got_paint.load(Ordering::SeqCst) && Instant::now() < deadline {
            unsafe {
                MsgWaitForMultipleObjectsEx(
                    0,
                    std::ptr::null(),
                    100,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        sender.join().unwrap();
        unsafe {
            DestroyWindow(hwnd);
        }
        assert!(
            got_paint.load(Ordering::SeqCst),
            "Hidden Win32 window did not receive cross-thread WM_PAINT"
        );
    }
}
