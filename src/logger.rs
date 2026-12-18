use crate::config::AppConfig;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_MEM_ENTRIES: usize = 400;
const MAX_LOG_BYTES: u64 = 1_500_000; // ~1.5 MB per file
const MAX_ROTATED_FILES: usize = 4; // clearwave.log + clearwave.1..4.log

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub tag: &'static str,
    pub message: String,
}

impl LogEntry {
    pub fn format_line(&self) -> String {
        format!(
            "{} {:5} [{}] {}",
            self.timestamp,
            self.level.as_str(),
            self.tag,
            self.message
        )
    }
}

enum LogMsg {
    Entry(LogEntry),
    Flush(mpsc::SyncSender<()>),
}

struct Logger {
    tx: Sender<LogMsg>,
    entries: Arc<Mutex<VecDeque<LogEntry>>>,
    debug_enabled: Arc<AtomicBool>,
    logs_dir: PathBuf,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub fn logs_dir() -> PathBuf {
    if let Some(l) = LOGGER.get() {
        return l.logs_dir.clone();
    }
    compute_logs_dir()
}

fn compute_logs_dir() -> PathBuf {
    let cfg_path = AppConfig::config_path();
    if let Some(parent) = cfg_path.parent() {
        parent.join("logs")
    } else {
        PathBuf::from("logs")
    }
}

/// Initializes the asynchronous, non-blocking file + ring-buffer logger and crash hook.
pub fn init() {
    let dir = compute_logs_dir();
    let _ = fs::create_dir_all(&dir);

    let (tx, rx) = mpsc::channel::<LogMsg>();
    let entries = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_MEM_ENTRIES)));
    let debug_enabled = Arc::new(AtomicBool::new(false));

    let entries_bg = Arc::clone(&entries);
    let dir_bg = dir.clone();

    std::thread::spawn(move || {
        let log_file = dir_bg.join("clearwave.log");
        let mut pending = Vec::<LogEntry>::with_capacity(64);
        let mut flush_waiters = Vec::<mpsc::SyncSender<()>>::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(180)) {
                Ok(first) => {
                    match first {
                        LogMsg::Entry(e) => pending.push(e),
                        LogMsg::Flush(ack) => flush_waiters.push(ack),
                    }
                    while let Ok(more) = rx.try_recv() {
                        match more {
                            LogMsg::Entry(e) => pending.push(e),
                            LogMsg::Flush(ack) => flush_waiters.push(ack),
                        }
                        if pending.len() >= 128 {
                            break;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            if !pending.is_empty() {
                // Append to in-memory ring buffer for UI viewer
                if let Ok(mut mem) = entries_bg.lock() {
                    for e in &pending {
                        if mem.len() >= MAX_MEM_ENTRIES {
                            mem.pop_front();
                        }
                        mem.push_back(e.clone());
                    }
                }

                // Rotate log file if it exceeds size threshold
                rotate_if_needed(&log_file);

                // Batch write to disk
                if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_file) {
                    for e in &pending {
                        let _ = writeln!(f, "{}", e.format_line());
                    }
                    let _ = f.flush();
                }

                pending.clear();
            }

            for ack in flush_waiters.drain(..) {
                let _ = ack.send(());
            }
        }
    });

    let _ = LOGGER.set(Logger {
        tx,
        entries,
        debug_enabled,
        logs_dir: dir,
    });

    install_panic_hook();
}

fn rotate_if_needed(path: &PathBuf) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    let Some(parent) = path.parent() else {
        return;
    };
    for idx in (1..=MAX_ROTATED_FILES).rev() {
        let src = if idx == 1 {
            path.clone()
        } else {
            parent.join(format!("clearwave.{}.log", idx - 1))
        };
        let dst = parent.join(format!("clearwave.{idx}.log"));
        if src.exists() {
            let _ = fs::remove_file(&dst);
            let _ = fs::rename(&src, &dst);
        }
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = logs_dir();
        let _ = fs::create_dir_all(&dir);
        let stamp = format_utc_filename_stamp();
        let crash_path = dir.join(format!("crash_{stamp}.log"));

        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "ClearWave Crash Report\nTime (UTC): {stamp}\nVersion: {}\nLocation: {loc}\nReason: {payload}\n\nBacktrace:\n{bt}\n",
            env!("CARGO_PKG_VERSION")
        );
        let _ = fs::write(&crash_path, &report);
        log(
            LogLevel::Error,
            "CRASH",
            format!("Panic at {loc}: {payload} (saved to {})", crash_path.display()),
        );
        flush();
        prev(info);
    }));
}

pub fn set_debug_enabled(on: bool) {
    if let Some(l) = LOGGER.get() {
        l.debug_enabled.store(on, Ordering::Relaxed);
    }
}

pub fn is_debug_enabled() -> bool {
    LOGGER
        .get()
        .map(|l| l.debug_enabled.load(Ordering::Relaxed))
        .unwrap_or(false)
}

pub fn log(level: LogLevel, tag: &'static str, message: impl Into<String>) {
    let Some(l) = LOGGER.get() else {
        return;
    };
    if level == LogLevel::Debug && !l.debug_enabled.load(Ordering::Relaxed) {
        return;
    }
    let entry = LogEntry {
        timestamp: format_time_hms_ms(),
        level,
        tag,
        message: message.into(),
    };
    let _ = l.tx.send(LogMsg::Entry(entry));
}

/// Blocks briefly until all queued log entries have been flushed to disk.
pub fn flush() {
    let Some(l) = LOGGER.get() else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if l.tx.send(LogMsg::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(Duration::from_millis(300));
    }
}

pub fn debug(tag: &'static str, msg: impl Into<String>) {
    log(LogLevel::Debug, tag, msg);
}

pub fn info(tag: &'static str, msg: impl Into<String>) {
    log(LogLevel::Info, tag, msg);
}

pub fn warn(tag: &'static str, msg: impl Into<String>) {
    log(LogLevel::Warn, tag, msg);
}

pub fn error(tag: &'static str, msg: impl Into<String>) {
    log(LogLevel::Error, tag, msg);
}

pub fn snapshot_entries() -> Vec<LogEntry> {
    LOGGER
        .get()
        .and_then(|l| l.entries.lock().ok().map(|q| q.iter().cloned().collect()))
        .unwrap_or_default()
}

pub fn clear_memory() {
    if let Some(l) = LOGGER.get() {
        if let Ok(mut q) = l.entries.lock() {
            q.clear();
        }
    }
}

fn replace_case_insensitive_ascii(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let needle_lower = needle.to_ascii_lowercase();
    let haystack_lower = input.to_ascii_lowercase();
    if haystack_lower.len() != input.len() {
        return input.replace(needle, replacement);
    }
    let mut out = String::with_capacity(input.len());
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(&needle_lower) {
        let idx = start + rel;
        out.push_str(&input[start..idx]);
        out.push_str(replacement);
        start = idx + needle_lower.len();
    }
    out.push_str(&input[start..]);
    out
}

/// Replaces the OS username and home/profile path so users can safely share reports on GitHub.
pub fn sanitize_privacy(input: &str) -> String {
    let mut out = input.to_string();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            out = replace_case_insensitive_ascii(&out, &profile, r"C:\Users\<USER>");
            let fwd = profile.replace('\\', "/");
            out = replace_case_insensitive_ascii(&out, &fwd, "C:/Users/<USER>");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            out = out.replace(&home, "/home/<USER>");
        }
    }
    for env_key in ["USERNAME", "USER"] {
        if let Ok(user) = std::env::var(env_key) {
            if user.len() >= 2 {
                #[cfg(windows)]
                {
                    out = replace_case_insensitive_ascii(&out, &format!("\\{user}\\"), r"\<USER>\");
                    out = replace_case_insensitive_ascii(&out, &format!("/{user}/"), "/<USER>/");
                }
                #[cfg(not(windows))]
                {
                    out = out.replace(&format!("\\{user}\\"), r"\<USER>\");
                    out = out.replace(&format!("/{user}/"), "/<USER>/");
                }
            }
        }
    }
    out
}

pub struct DiagnosticHeader<'a> {
    pub engine: &'a str,
    pub mic: &'a str,
    pub output: &'a str,
    pub monitor: &'a str,
    pub in_sr: u32,
    pub out_sr: u32,
    pub dsp_ms: f32,
    pub latency_ms: f32,
    pub xruns: u32,
    pub ultra_low: bool,
}

pub fn build_github_report(hdr: &DiagnosticHeader<'_>) -> String {
    let entries = snapshot_entries();
    let tail_start = entries.len().saturating_sub(100);
    let mut out = String::new();
    out.push_str("### ClearWave Diagnostic Report\n");
    out.push_str(&format!(
        "- **Version**: {} ({} / {} / {})\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        crate::platform::session_label()
    ));
    out.push_str(&format!("- **Denoiser**: {}\n", hdr.engine));
    out.push_str(&format!(
        "- **Audio**: {} Hz -> {} Hz | Latency: ~{:.0} ms ({})\n",
        hdr.in_sr,
        hdr.out_sr,
        hdr.latency_ms,
        if hdr.ultra_low { "Ultra-Low" } else { "Balanced" }
    ));
    out.push_str(&format!(
        "- **Health**: DSP {:.2} ms / 10 ms | XRuns: {}\n",
        hdr.dsp_ms, hdr.xruns
    ));
    out.push_str(&format!("- **Mic**: {}\n", hdr.mic));
    out.push_str(&format!("- **Output**: {}\n", hdr.output));
    out.push_str(&format!("- **Monitor**: {}\n\n", hdr.monitor));
    out.push_str("```text\n");
    for e in &entries[tail_start..] {
        out.push_str(&e.format_line());
        out.push('\n');
    }
    out.push_str("```\n");
    sanitize_privacy(&out)
}

fn format_time_hms_ms() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs();
    let ms = dur.subsec_millis();
    let h = (total_secs / 3600) % 24;
    let m = (total_secs / 60) % 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

fn format_utc_filename_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mo:02}-{d:02}_{h:02}-{m:02}-{s:02}")
}
