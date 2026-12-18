<div align="center">

<img src="assets/icon512.png" alt="ClearWave" width="128" />

# ClearWave

### Ультранизкозадержечное AI-шумоподавление микрофона и Voice Changer на чистом Rust

**DeepFilterNet3 (AI) + RNNoise (AI) + Spectral • Задержка ~20 мс • Windows 10/11 и Linux**

<p>
  <a href="README.md">English</a> • <b>Русский</b>
</p>

| Язык | Windows | Linux | Задержка | Интерфейс |
| :---: | :---: | :---: | :---: | :---: |
| <img src="https://img.shields.io/badge/Rust-2021-orange?style=for-the-badge&logo=rust&logoColor=white" alt="" /> | <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="" /> | <img src="https://img.shields.io/badge/Linux-PipeWire%20%2F%20PulseAudio-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="" /> | <img src="https://img.shields.io/badge/Latency-~20%20ms-23a559?style=for-the-badge" alt="" /> | <img src="https://img.shields.io/badge/UI-Discord--style%20egui-5865F2?style=for-the-badge" alt="" /> |

<p>
  <a href="#-возможности">Возможности</a> •
  <a href="#-движки-шумоподавления">Движки</a> •
  <a href="#-цепочка-обработки-dsp">DSP-цепочка</a> •
  <a href="#-установка-на-linux">Linux</a> •
  <a href="#-установка-на-windows">Windows</a> •
  <a href="#-горячие-клавиши-и-cli">Хоткеи и CLI</a> •
  <a href="#-архитектура">Архитектура</a>
</p>

</div>

> **Благодарности:** Особая благодарность проекту [**HelmiPuh/Bzz-bzz**](https://github.com/HelmiPuh/Bzz-bzz) (*Portable noise cancellation for a microphone*) за вдохновение и отличную идею простого портативного шумоподавления микрофона.

---

## ✨ Возможности

- **Один самодостаточный нативный бинарник на Rust** — модели DeepFilterNet3, RNNoise и спектральный движок вшиты прямо внутрь исполняемого файла, без внешних DLL и лишних зависимостей.
- **Ультранизкая задержка (~20–30 мс) без эха** — lock-free кольцевые буферы (`ringbuf`), фрейм 10 мс при 48 кГц, **Latency-Aligned Dry/Wet** (компенсация задержки нейросетей без двоения голоса), низколатентный буфер WASAPI и режим **Ultra-Low Latency**.
- **Студийная обработка голоса (Voice FX) и встроенный Voice Changer** — 3-полосный эквалайзер (**Voice EQ** с пресетами *Подкаст / Радио / Чёткий / Тёплый*), **De-esser**, **Dereverb**, **AEC** (эхоподавление колонок через системный loopback), встроенный **Voice Changer** на чистом Rust (Pitch, Formant Shift, Dry/Wet + 6 пресетов: *Бас / Высокий / Робот / Рация / Пещера / Аноним*), выбор канала (`Auto / Left / Right / Mono`) и инверсия фазы 180°.
- **Защита и стабильность** — **Feedback Loop Guard** (обнаружение петли виртуального кабеля и акустической завязки с авто-мьютом) и **USB Hot-Plug** (автоматическое переподключение микрофона/наушников).
- **Умное управление и профили** — переназначаемые глобальные хоткеи, **Push-to-Talk (PTT)** / **Push-to-Mute** (включая `Mouse4`/`Mouse5` на Windows), пользовательские пресеты с **экспортом/импортом JSON**, **авто-профили по запущенному приложению** (Discord / OBS / игры) и интерактивный **Мастер первого запуска** с 3-секундной калибровкой шума.
- **Автоматический виртуальный микрофон на Linux** — ClearWave сам создаёт устройство **`ClearWave Virtual Mic`** в PipeWire / PulseAudio при запуске и аккуратно удаляет его при закрытии. Никаких сторонних драйверов.
- **Кастомизируемый интерфейс в стиле Discord и кастомная шапка** — единый безрамочный titlebar с кнопкой **Pin (поверх всех окон)**, кликабельным маскотом для быстрого Mute и DWM-скруглением/подсветкой рамки на Windows 11, 6 цветовых тем (Midnight OLED, Nord, Catppuccin, Cyberpunk, светлая), выбор акцента и RGB, 3 стиля визуализатора (Полосы / Волна / Шкала VU), **живые индикаторы NR / AGC / De-esser / AEC / VC / Limiter**, масштаб UI (85–130%), скругление, компактный режим и переключение **RU / EN** на лету.
- **Мгновенная проверка звука** — мониторинг в наушники одной кнопкой + **тест записи 8 секунд («До» и «После»)** с сохранением WAV на рабочий стол и встроенным прослушиванием.
- **Встроенное авто-обновление** — автоматические уведомления о новых релизах на GitHub с описанием изменений и безопасное обновление в один клик с проверкой `--selftest` и атомарной заменой на Windows и Linux.
- **Работа в фоне** — динамическая иконка в трее (зелёная — активна, жёлтая — bypass, красная — mute), опциональное сворачивание в трей по крестику (по умолчанию закрывает программу), пробуждение уже запущенного окна, приятный звук Mute/Unmute в наушники и автозапуск в трее.
- **Встроенные логи и диагностика** — мониторинг нагрузки DSP (мс / 10 мс), счётчик XRuns, частота дискретизации, ротация логов, крэш-репорты и кнопка **«Копировать отчёт»** с автоматическим скрытием имени пользователя.

---

## 🧠 Движки шумоподавления

Все 4 движка доступны сразу и переключаются **на лету** без перезапуска аудиопотоков:

| Движок | Тип | Качество очистки | Нагрузка CPU | VAD (авто-гейт) | Лучше всего для |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **DeepFilterNet3 (AI)** | Нейросеть (`tract`) | ⭐⭐⭐⭐⭐ | Средняя (~2–4 мс/фрейм) | ✅ по локальному SNR | Клавиатура, вентиляторы, эхо комнаты, созвоны и стримы |
| **RNNoise (AI)** | Лёгкая RNN (`nnnoiseless`) | ⭐⭐⭐⭐ | Минимальная (<1% CPU) | ✅ встроенный VAD | Онлайн-игры, слабые CPU, максимальный FPS |
| **Spectral (Soft)** | FFT-вычитание | ⭐⭐⭐ | Сверхнизкая | По уровню шума | Фоновый гул с минимальным вмешательством в голос |
| **Spectral (Strong)** | Агрессивный FFT | ⭐⭐⭐ | Сверхнизкая | По уровню шума | Сильный постоянный шум (кулер, кондиционер) |

### Встроенные пресеты

| Пресет | Движок | Сила | HPF | Компрессор (AGC) | Гейт | Режим задержки |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| **Созвоны** | DeepFilterNet3 | 85% | 80 Гц | Вкл | Авто (380 / 200 мс) | Balanced |
| **Игры** | RNNoise | 100% | 100 Гц | Выкл | Авто (220 / 130 мс) | **Ultra-Low** |
| **Стрим** | DeepFilterNet3 | 70% | 70 Гц | Вкл | Ручной −48 дБ (450 / 240 мс) | Balanced |

---

## 🎛️ Цепочка обработки DSP

Обработка ведётся покадрово (480 сэмплов = 10 мс @ 48 кГц) в выделенном реальном потоке без блокировок:

```mermaid
flowchart LR
    MIC["🎙️ Микрофон<br/>Ch / Phase / Gain"] --> AEC["🔇 AEC<br/>Loopback"]
    AEC --> HPF["Butterworth HPF<br/>60–150 Гц"]
    HPF --> DN["AI / Spectral<br/>Aligned Dry/Wet"]
    DN --> DEREV["Dereverb"]
    DEREV --> VC["🎭 Voice Changer<br/>Pitch / Formant / FX"]
    VC --> EQ["3-Band EQ<br/>+ De-Esser"]
    EQ --> COMP["Компрессор / AGC"]
    COMP --> GATE["Noise Gate / PTT<br/>+ Peak Limiter"]
    GATE --> VMIC["🔊 Virtual Mic<br/>Discord / OBS"]
    GATE --> MON["🎧 Мониторинг<br/>+ Mute Chime"]
```

---

## 🖥️ Кроссплатформенность (Windows и Linux)

| Подсистема | Windows 10 / 11 | Linux (X11 / Wayland) |
| :--- | :--- | :--- |
| **Аудио-движок** | `WASAPI` (`cpal`) | Нативный **PipeWire (`pipewire-pulse`) / PulseAudio** (`libpulse`) |
| **Виртуальный микрофон** | [VB-CABLE](https://vb-audio.com/Cable/) (автоопределение) | **Встроенный `ClearWave Virtual Mic`** (автосоздание и автоочистка) |
| **Системный трей** | Нативный Win32 (`tray-icon`) | **D-Bus StatusNotifierItem** (`ksni`, без зависимости от GTK) |
| **Глобальные хоткеи** | Win32 (`global-hotkey`) | **X11** (`global-hotkey`) + **Wayland XDG GlobalShortcuts Portal** (`ashpd`) |
| **Автозапуск** | Реестр `HKCU\...\Run` | XDG Autostart (`~/.config/autostart/clearwave.desktop`) |
| **Конфиг и логи** | `%APPDATA%\ClearWave` | `$XDG_CONFIG_HOME/clearwave` (`~/.config/clearwave`) |
| **Защита от дублей** | Named Mutex | `flock` в `$XDG_RUNTIME_DIR` |

---

## 🐧 Установка на Linux

### ⚡ Быстрая установка (1 команда)
Установщик сам скачает готовый релиз (а если нужно — установит зависимости и соберёт из исходников), создаст ярлык в меню приложений, иконку и проверит DSP:

```bash
curl -fsSL https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-linux.sh | bash
```

> **Ubuntu / Debian / Mint / Pop!_OS:** также можно просто скачать готовый пакет **`.deb`** со страницы [Releases](https://github.com/br3ldDEV/ClearWave/releases/latest) и установить его двойным кликом (или `sudo apt install ./clearwave_*_amd64.deb`).

Удаление в 1 команду:
```bash
curl -fsSL https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-linux.sh | bash -s -- --uninstall
```

### Подключение в Discord / OBS / браузере
1. Запустите **ClearWave** — в системе автоматически появится входное устройство **`ClearWave Virtual Mic`**.
2. В ClearWave выберите свой физический микрофон и наушники (для прослушивания). Выход `ClearWave Virtual Mic` подставится сам.
3. В **Discord / OBS / Zoom / браузере** выберите устройство ввода **`ClearWave Virtual Mic`**.

<details>
<summary><b>🛠️ Ручная сборка из исходников и AppImage (для разработчиков)</b></summary>

Установите Rust через [rustup.rs](https://rustup.rs) и системные заголовки:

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

Сборка и установка локально (или упаковка AppImage):
```bash
./scripts/install-linux.sh --from-source
# Портативный AppImage:
./scripts/build-appimage.sh
```

</details>

---

## 🪟 Установка на Windows

### ⚡ Быстрая установка (1 команда в PowerShell)
Установщик скачает `clearwave.exe`, создаст ярлыки в меню «Пуск» и на рабочем столе, зарегистрирует удаление в «Приложения и возможности» Windows и проверит наличие VB-CABLE:

```powershell
irm https://raw.githubusercontent.com/br3ldDEV/ClearWave/main/scripts/install-windows.ps1 | iex
```

> Также можно просто скачать готовый **`clearwave.exe`** со страницы [Releases](https://github.com/br3ldDEV/ClearWave/releases/latest) и запустить без установки.

### Подключение в Discord / OBS
1. Установите бесплатный виртуальный аудиокабель **[VB-CABLE](https://vb-audio.com/Cable/)** (ClearWave определит его автоматически).
2. В **Discord / OBS / Zoom** выберите микрофон **`CABLE Output (VB-Audio Virtual Cable)`**.

<details>
<summary><b>🛠️ Ручная сборка из исходников (для разработчиков)</b></summary>

```powershell
cargo build --release
# или локальная установка из репозитория:
.\scripts\install-windows.ps1
```
Готовый файл: `target\release\clearwave.exe`.

</details>

---

## ⌨️ Горячие клавиши и CLI

### Глобальные горячие клавиши
| Комбинация | Действие |
| :--- | :--- |
| `Ctrl + Shift + M` | Включить / выключить Mute микрофона (со звуковым сигналом в наушники) |
| `Ctrl + Shift + N` | Включить / выключить шумоподавление (Bypass) |
| `Ctrl + Shift + V` | Включить / выключить Voice Changer |
| `F9` / `Mouse4` / `Mouse5` | Push-to-Talk (PTT) / Push-to-Mute (настраивается) |

### Флаги командной строки
| Флаг | Описание |
| :--- | :--- |
| `--tray` | Запуск сразу свёрнутым в системный трей |
| `--portable` | Портативный режим: `config.json` и папка `logs/` хранятся рядом с бинарником (также включается файлом `portable.flag`) |
| `--selftest` | Автономная проверка DeepFilterNet3, RNNoise, Spectral, HPF и Compressor без запуска GUI |

```bash
# Проверка всех DSP-движков без GUI
./target/release/clearwave --selftest
```

---

## 🗂️ Архитектура

```text
ClearWave/
├── src/
│   ├── main.rs          # Точка входа, CLI-флаги, защита от дублей, жизненный цикл окна
│   ├── app.rs           # Кастомизируемый GUI (egui), кастомный titlebar, визуализаторы, Voice Changer, пресеты, логи
│   ├── theme.rs         # Цветовые темы, акценты/RGB, стили визуализатора и скругления, масштаб UI
│   ├── updater.rs       # Проверка релизов GitHub, верификация (--selftest), атомарное авто-обновление
│   ├── dsp.rs           # DeepFilterNet3, RNNoise, Spectral FFT, VoiceChanger, AEC, Dereverb, EQ, De-Esser, AGC
│   ├── audio.rs         # Lock-free DSP-поток, запись До/После, WASAPI/cpal бэкенд
│   ├── audio_linux.rs   # Нативный PipeWire/PulseAudio бэкенд и виртуальный микрофон
│   ├── tray.rs          # Системный трей: ksni + проверка D-Bus watcher (Linux) / tray-icon (Windows)
│   ├── hotkeys.rs       # Хоткеи: Wayland XDG GlobalShortcuts + X11 + Windows
│   ├── platform.rs      # XDG/Windows пути, автозапуск, single-instance IPC, шрифты, сигналы
│   ├── config.rs        # Сериализация настроек и кастомизации UI, встроенные пресеты
│   ├── logger.rs        # Неблокирующий файловый логгер, flush, ротация, крэш-хук, privacy-фильтр
│   ├── i18n.rs          # RU / EN локализация с платформенными строками
│   └── icon.rs          # Процедурная генерация пиксель-арт маскота и статусных иконок трея
├── assets/linux/        # FreeDesktop .desktop файл для Linux
├── scripts/             # install-linux.sh, install-windows.ps1 и build-appimage.sh
└── .github/workflows/   # CI/CD сборка и --selftest для Windows и Linux (.tar.gz + .deb)
```

---

## ❓ Частые вопросы (Linux)

<details>
<summary><b>Не работают глобальные хоткеи на Wayland</b></summary>

Под Wayland глобальные сочетания клавиш работают через стандартный `xdg-desktop-portal` (`GlobalShortcuts`). Убедитесь, что:
1. Ваш композитор поддерживает этот портал (**KDE Plasma 6**, **GNOME 48+**, **Hyprland** и др.).
2. Приложение установлено через `./scripts/install-linux.sh`, чтобы портал мог сопоставить `app_id` с файлом `io.github.clearwave.ClearWave.desktop`.

</details>

<details>
<summary><b>Нет иконки в трее на GNOME</b></summary>

По умолчанию в чистом GNOME отсутствует панель StatusNotifierItem. Установите расширение **AppIndicator and KStatusNotifierItem Support** — после этого иконка ClearWave появится в верхней панели. Если трей недоступен, нажатие на крестик окна корректно завершает программу.

</details>

<details>
<summary><b>Не создаётся виртуальный микрофон на Linux</b></summary>

ClearWave использует `pipewire-pulse` (стандарт в Ubuntu 22.10+, Fedora, Arch, SteamOS) или `pulseaudio`. Проверьте командой `pactl info`, что звуковой сервер запущен, и нажмите кнопку **«Создать микрофон»** в окне ClearWave.

</details>

<details>
<summary><b>Облегчённая сборка без DeepFilterNet3</b></summary>

Если нужна сверхкомпактная сборка (только RNNoise + Spectral, без `tract`), отключите фичу по умолчанию:
```bash
cargo build --release --no-default-features
```

</details>

---

<div align="center">

<sub><b>ClearWave</b> • Сделано на Rust — <a href="https://github.com/br3ldDEV">br3ldDEV</a></sub>

</div>
