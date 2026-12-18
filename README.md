<div align="center">

<img src="assets/icon512.png" alt="ClearWave" width="128" />

# ClearWave

### Ultra-low-latency AI microphone noise suppression & Voice Changer in pure Rust

**DeepFilterNet3 (AI) + RNNoise (AI) + Spectral • ~20 ms latency • Windows 10/11 & Linux**

<p>
  <b>English</b> • <a href="README.ru.md">Русский</a>
</p>

| Language | Windows | Linux | Latency | Interface |
| :---: | :---: | :---: | :---: | :---: |
| <img src="https://img.shields.io/badge/Rust-2021-orange?style=for-the-badge&logo=rust&logoColor=white" alt="" /> | <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="" /> | <img src="https://img.shields.io/badge/Linux-PipeWire%20%2F%20PulseAudio-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="" /> | <img src="https://img.shields.io/badge/Latency-~20%20ms-23a559?style=for-the-badge" alt="" /> | <img src="https://img.shields.io/badge/UI-Discord--style%20egui-5865F2?style=for-the-badge" alt="" /> |

<p>
  <a href="#-features">Features</a> •
  <a href="#-noise-suppression-engines">Engines</a> •
  <a href="#-dsp-processing-pipeline">DSP Pipeline</a> •
  <a href="#-linux-installation">Linux</a> •
  <a href="#-windows-installation">Windows</a> •
  <a href="#-hotkeys-and-cli">Hotkeys & CLI</a> •
  <a href="#-architecture">Architecture</a>
</p>

</div>

> **Acknowledgements:** Special thanks to [**HelmiPuh/Bzz-bzz**](https://github.com/HelmiPuh/Bzz-bzz) (*Portable noise cancellation for a microphone*) for the inspiration and the great idea of simple, portable microphone noise suppression.

---

## ✨ Features

- **Single self-contained native Rust binary** — DeepFilterNet3, RNNoise, and the spectral engine are embedded directly into the executable, with no external DLLs or runtime dependencies.
- **Ultra-low latency (~20–30 ms) & zero echo** — lock-free ring buffers (`ringbuf`), 10 ms frames at 48 kHz, **Latency-Aligned Dry/Wet** (exact sample delay compensation per engine), WASAPI low-latency buffers, and **Ultra-Low Latency** mode.
- **Full studio Voice FX & real-time Voice Changer** — 3-band **Voice EQ** (*Flat / Podcast / Radio / Crisp / Warm*), split-band **De-esser**, **Room Dereverb**, speaker **AEC** (via WASAPI / PipeWire loopback), built-in pure-Rust **Voice Changer** (Pitch, Formant Shift, Dry/Wet + 6 presets: *Deep / High / Robot / Radio / Cave / Anonymous*), manual input channel selection (`Auto / Left / Right / Mono`), and 180° phase invert.
- **Reliability & protection** — **Feedback Loop Guard** (detects virtual cable loops & acoustic howling with auto-mute) and automatic **USB Hot-Plug** reconnection.
- **Smart controls & automation** — customizable global hotkeys, **Push-to-Talk (PTT)** / **Push-to-Mute** (including `Mouse4`/`Mouse5` on Windows), custom presets with **JSON export/import**, **Auto-Profiles by running application**, and an interactive 4-step **Setup Wizard** with 3-second room noise calibration.
- **Automatic virtual microphone on Linux** — ClearWave automatically creates a **`ClearWave Virtual Mic`** input device in PipeWire / PulseAudio on startup and cleanly removes it on exit. No third-party drivers required.
- **Customizable Discord-style UI & frameless titlebar** — unified custom titlebar with **Pin (Always on Top)**, clickable mascot mute, Win11 DWM rounded corners & status border glow, 6 color themes (including Midnight OLED, Nord, Catppuccin, Cyberpunk, and Light), custom RGB accent colors, 3 live visualizers (Bars / Waveform / VU Meter), **live NR / AGC / De-esser / AEC / VC / Limiter telemetry**, UI scaling (85–130%), corner styles, compact mode, and on-the-fly **RU / EN** language switching.
- **Instant sound check** — one-click headphone monitoring (**Mic Test**) + **8-second Before / After recording test** that saves WAV files to the Desktop with built-in playback.
- **Built-in auto-updater** — automatic GitHub Releases update notifications with release notes and safe one-click download, `--selftest` verification, and atomic self-update on Windows & Linux.
- **Background operation** — dynamic system tray icon (green — active, yellow — bypass, red — muted), optional minimize-to-tray on close (exits cleanly by default), single-instance window wakeup, subtle Mute / Unmute chime in headphones, and launch minimized to tray on startup.
- **Built-in logs & diagnostics** — live DSP load monitoring (ms / 10 ms), XRuns counter, sample rate display, log rotation, crash reports, and a **Copy Report** button with automatic username redaction.

---

## 🧠 Noise Suppression Engines

All 4 engines are available out of the box and can be switched **on the fly** without restarting audio streams:

| Engine | Type | Cleanup Quality | CPU Usage | VAD (Auto Gate) | Best For |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **DeepFilterNet3 (AI)** | Neural network (`tract`) | ⭐⭐⭐⭐⭐ | Medium (~2–4 ms/frame) | ✅ Local SNR-based | Keyboards, fans, room reverb, calls, and streaming |
| **RNNoise (AI)** | Lightweight RNN (`nnnoiseless`) | ⭐⭐⭐⭐ | Minimal (<1% CPU) | ✅ Built-in VAD | Online gaming, low-end CPUs, maximum FPS |
| **Spectral (Soft)** | FFT subtraction | ⭐⭐⭐ | Ultra-low | Noise-floor based | Background hum with minimal impact on voice timbre |
| **Spectral (Strong)** | Aggressive FFT | ⭐⭐⭐ | Ultra-low | Noise-floor based | Heavy constant noise (PC fans, air conditioner) |

### Built-in Presets

| Preset | Engine | Strength | HPF | Compressor (AGC) | Gate | Latency Mode |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| **Calls** | DeepFilterNet3 | 85% | 80 Hz | On | Auto (380 / 200 ms) | Balanced |
| **Gaming** | RNNoise | 100% | 100 Hz | Off | Auto (220 / 130 ms) | **Ultra-Low** |
| **Stream** | DeepFilterNet3 | 70% | 70 Hz | On | Manual −48 dB (450 / 240 ms) | Balanced |

---

## 🎛️ DSP Processing Pipeline

Audio is processed frame by frame (480 samples = 10 ms @ 48 kHz) in a dedicated lock-free real-time thread:

```mermaid
flowchart LR
    MIC["🎙️ Microphone<br/>Ch / Phase / Gain"] --> AEC["🔇 AEC<br/>Loopback"]
    AEC --> HPF["Butterworth HPF<br/>60–150 Hz"]
    HPF --> DN["AI / Spectral<br/>Aligned Dry/Wet"]
    DN --> DEREV["Dereverb"]
    DEREV --> VC["🎭 Voice Changer<br/>Pitch / Formant / FX"]
    VC --> EQ["3-Band EQ<br/>+ De-Esser"]
    EQ --> COMP["Compressor / AGC"]
    COMP --> GATE["Noise Gate / PTT<br/>+ Peak Limiter"]
    GATE --> VMIC["🔊 Virtual Mic<br/>Discord / OBS"]
    GATE --> MON["🎧 Monitoring<br/>+ Mute Chime"]
```

---

## 🖥️ Cross-Platform Support (Windows & Linux)

| Subsystem | Windows 10 / 11 | Linux (X11 / Wayland) |
| :--- | :--- | :--- |
| **Audio Engine** | `WASAPI` (`cpal`) | Native **PipeWire (`pipewire-pulse`) / PulseAudio** (`libpulse`) |
| **Virtual Microphone** | [VB-CABLE](https://vb-audio.com/Cable/) (auto-detected) | **Built-in `ClearWave Virtual Mic`** (auto-created & auto-cleaned) |
| **System Tray** | Native Win32 (`tray-icon`) | **D-Bus StatusNotifierItem** (`ksni`, no GTK dependency) |
| **Global Hotkeys** | Win32 (`global-hotkey`) | **X11** (`global-hotkey`) + **Wayland XDG GlobalShortcuts Portal** (`ashpd`) |
| **Autostart** | Registry `HKCU\...\Run` | XDG Autostart (`~/.config/autostart/clearwave.desktop`) |
| **Config & Logs** | `%APPDATA%\ClearWave` | `$XDG_CONFIG_HOME/clearwave` (`~/.config/clearwave`) |
| **Single Instance** | Named Mutex | `flock` in `$XDG_RUNTIME_DIR` |

---

## 🐧 Linux Installation

### ⚡ Quick Install (1 command)
The installer automatically downloads the latest prebuilt release (or installs dependencies and compiles from source if needed), creates an application menu entry and icon, and verifies the DSP engines:

```bash
curl -fsSL https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-linux.sh | bash
```

> **Ubuntu / Debian / Mint / Pop!_OS:** You can also download the prebuilt **`.deb`** package from [Releases](https://github.com/br3ldDEV/ClearWave/releases/latest) and install it with a double-click (or `sudo apt install ./clearwave_*_amd64.deb`).

Uninstall in 1 command:
```bash
curl -fsSL https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-linux.sh | bash -s -- --uninstall
```

### Connecting to Discord / OBS / Browser
1. Launch **ClearWave** — an input device named **`ClearWave Virtual Mic`** will automatically appear in your system.
2. In ClearWave, select your physical microphone and headphones (for monitoring). The `ClearWave Virtual Mic` output is selected automatically.
3. In **Discord / OBS / Zoom / Browser**, select **`ClearWave Virtual Mic`** as your input device.

<details>
<summary><b>🛠️ Build from Source & AppImage (for developers)</b></summary>

Install Rust via [rustup.rs](https://rustup.rs) and the required system libraries:

- **Ubuntu / Debian:**
  ```bash
  sudo apt install pkg-config libpulse-dev libxkbcommon-dev libwayland-dev libx11-dev libxi-dev libxcursor-dev libxrandr-dev libgl1-mesa-dev
  ```
- **Fedora:**
  ```bash
  sudo dnf install pkgconf-pkg-config pulseaudio-libs-devel libxkbcommon-devel wayland-devel libX11-devel libXi-devel libXcursor-devel libXrandr-devel mesa-libGL-devel
  ```
- **Arch Linux / Manjaro / CachyOS:**
  ```bash
  sudo pacman -S pkgconf libpulse libxkbcommon wayland libx11 libxi libxcursor libxrandr mesa
  ```

Build and install locally (or package an AppImage):
```bash
./scripts/install-linux.sh --from-source
# Portable AppImage:
./scripts/build-appimage.sh
```

</details>

---

## 🪟 Windows Installation

### ⚡ Quick Install (1 command in PowerShell)
The installer downloads `clearwave.exe`, creates Start Menu and Desktop shortcuts, registers an uninstaller in Windows Apps & Features, and checks for VB-CABLE:

```powershell
irm https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-windows.ps1 | iex
```

> You can also simply download the standalone **`clearwave.exe`** from [Releases](https://github.com/br3ldDEV/ClearWave/releases/latest) and run it without installation.

### Connecting to Discord / OBS
1. Install the free virtual audio cable **[VB-CABLE](https://vb-audio.com/Cable/)** (ClearWave detects it automatically).
2. In **Discord / OBS / Zoom**, select **`CABLE Output (VB-Audio Virtual Cable)`** as your microphone.

<details>
<summary><b>🛠️ Build from Source (for developers)</b></summary>

```powershell
cargo build --release
# or install locally from the repository:
.\scripts\install-windows.ps1
```
Output binary: `target\release\clearwave.exe`.

</details>

---

## ⌨️ Hotkeys and CLI

### Global Hotkeys
| Shortcut | Action |
| :--- | :--- |
| `Ctrl + Shift + M` | Toggle microphone Mute (with an audible chime in headphones) |
| `Ctrl + Shift + N` | Toggle noise suppression (Bypass) |
| `Ctrl + Shift + V` | Toggle real-time Voice Changer |
| `F9` / `Mouse4` / `Mouse5` | Push-to-Talk (PTT) / Push-to-Mute (customizable) |

### Command-Line Flags
| Flag | Description |
| :--- | :--- |
| `--tray` | Start minimized directly to the system tray |
| `--portable` | Portable mode: stores `config.json` and `logs/` next to the binary (also enabled via a `portable.flag` file) |
| `--selftest` | Headless self-test for DeepFilterNet3, RNNoise, Spectral, HPF, and Compressor without launching the GUI |

```bash
# Test all DSP engines without launching the GUI
./target/release/clearwave --selftest
```

---

## 🗂️ Architecture

```text
ClearWave/
├── src/
│   ├── main.rs          # Entry point, CLI flags, single-instance guard, window lifecycle
│   ├── app.rs           # Customizable GUI (egui), custom titlebar, visualizers, Voice Changer, presets, logs
│   ├── theme.rs         # Color themes, accent swatches/RGB, visualizer & corner styles, UI scale
│   ├── updater.rs       # GitHub Releases update checker, verifier (--selftest), atomic self-updater
│   ├── dsp.rs           # DeepFilterNet3, RNNoise, Spectral FFT, VoiceChanger, AEC, Dereverb, EQ, De-Esser, AGC
│   ├── audio.rs         # Lock-free DSP thread, Before/After recording, WASAPI/cpal backend
│   ├── audio_linux.rs   # Native PipeWire/PulseAudio backend and virtual microphone
│   ├── tray.rs          # System tray: ksni + D-Bus watcher detection (Linux) / tray-icon (Windows)
│   ├── hotkeys.rs       # Hotkeys: Wayland XDG GlobalShortcuts + X11 + Windows
│   ├── platform.rs      # XDG/Windows paths, autostart, single-instance IPC, fonts, signals
│   ├── config.rs        # Settings & UI customization serialization, built-in presets
│   ├── logger.rs        # Non-blocking file logger, flush, rotation, panic hook, privacy filter
│   ├── i18n.rs          # RU / EN localization with platform-specific strings
│   └── icon.rs          # Procedural pixel-art mascot and dynamic tray status icons
├── assets/linux/        # FreeDesktop .desktop entry for Linux
├── scripts/             # install-linux.sh, install-windows.ps1, and build-appimage.sh
└── .github/workflows/   # CI/CD build & --selftest for Windows and Linux (.tar.gz + .deb)
```

---

## ❓ FAQ (Linux)

<details>
<summary><b>Global hotkeys don't work on Wayland</b></summary>

Under Wayland, global keyboard shortcuts work through the standard `xdg-desktop-portal` (`GlobalShortcuts`) interface. Make sure that:
1. Your compositor supports this portal (**KDE Plasma 6**, **GNOME 48+**, **Hyprland**, etc.).
2. The app was installed via `./scripts/install-linux.sh` so the portal can match the `app_id` with `io.github.clearwave.ClearWave.desktop`.

</details>

<details>
<summary><b>No tray icon on GNOME</b></summary>

Stock GNOME does not include a StatusNotifierItem panel by default. Install the **AppIndicator and KStatusNotifierItem Support** extension — ClearWave's icon will then appear in the top bar. If no system tray is available, clicking the window's close button cleanly exits the application.

</details>

<details>
<summary><b>Virtual microphone is not created on Linux</b></summary>

ClearWave uses `pipewire-pulse` (standard on Ubuntu 22.10+, Fedora, Arch, SteamOS) or `pulseaudio`. Run `pactl info` to verify that the audio server is running, then click **Create Virtual Mic** in the ClearWave window.

</details>

<details>
<summary><b>Lightweight build without DeepFilterNet3</b></summary>

If you need an ultra-compact build (RNNoise + Spectral only, without `tract`), disable the default feature:
```bash
cargo build --release --no-default-features
```

</details>

---

<div align="center">

<sub><b>ClearWave</b> • Built with Rust — <a href="https://github.com/br3ldDEV">br3ldDEV</a></sub>

</div>
