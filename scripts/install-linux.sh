#!/usr/bin/env bash
set -euo pipefail

REPO="br3ldDEV/ClearWave"
APP_ID="io.github.clearwave.ClearWave"
BIN_DIR="${HOME}/.local/bin"
APPS_DIR="${HOME}/.local/share/applications"
ICON_DIR="${HOME}/.local/share/icons/hicolor/512x512/apps"

FROM_SOURCE=0
UNINSTALL=0
for arg in "$@"; do
    case "${arg}" in
        --uninstall)   UNINSTALL=1 ;;
        --from-source) FROM_SOURCE=1 ;;
        -h|--help)
            echo "ClearWave Linux Installer"
            echo "Usage: install-linux.sh [--from-source] [--uninstall]"
            exit 0
            ;;
    esac
done

info() { printf "\033[1;36m[ClearWave]\033[0m %s\n" "$*"; }
warn() { printf "\033[1;33m[ClearWave]\033[0m %s\n" "$*"; }
err()  { printf "\033[1;31m[ClearWave]\033[0m %s\n" "$*" >&2; }

if [[ "${UNINSTALL}" -eq 1 ]]; then
    info "Удаление ClearWave..."
    rm -f "${BIN_DIR}/clearwave"
    rm -f "${APPS_DIR}/${APP_ID}.desktop"
    rm -f "${ICON_DIR}/clearwave.png"
    rm -f "${XDG_CONFIG_HOME:-${HOME}/.config}/autostart/clearwave.desktop"
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${APPS_DIR}" || true
    info "ClearWave удалён."
    exit 0
fi

# Detect whether we are running inside a local git checkout
SCRIPT_PATH="${BASH_SOURCE[0]:-}"
ROOT_DIR=""
if [[ -n "${SCRIPT_PATH}" && -f "${SCRIPT_PATH}" ]]; then
    CANDIDATE="$(cd "$(dirname "${SCRIPT_PATH}")/.." && pwd)"
    if [[ -f "${CANDIDATE}/Cargo.toml" && -f "${CANDIDATE}/assets/icon512.png" ]]; then
        ROOT_DIR="${CANDIDATE}"
    fi
fi

TMP_DIR="$(mktemp -d)"
cleanup() { rm -rf "${TMP_DIR}"; }
trap cleanup EXIT

install_desktop_files() {
    local bin_src="$1"
    local icon_src="$2"
    local desktop_src="$3"

    mkdir -p "${BIN_DIR}" "${APPS_DIR}" "${ICON_DIR}"
    install -m 755 "${bin_src}" "${BIN_DIR}/clearwave.new"
    mv -f "${BIN_DIR}/clearwave.new" "${BIN_DIR}/clearwave"
    install -m 644 "${icon_src}" "${ICON_DIR}/clearwave.png"
    local escaped_bin="${BIN_DIR}/clearwave"
    escaped_bin="${escaped_bin//\\/\\\\}"
    escaped_bin="${escaped_bin//\"/\\\"}"
    escaped_bin="${escaped_bin//\$/\\\$}"
    escaped_bin="${escaped_bin//\`/\\\`}"
    {
        while IFS= read -r line || [[ -n "${line}" ]]; do
            if [[ "${line}" == "Exec=clearwave" ]]; then
                printf 'Exec="%s"\n' "${escaped_bin}"
            else
                printf '%s\n' "${line}"
            fi
        done < "${desktop_src}"
    } > "${APPS_DIR}/${APP_ID}.desktop"
    chmod 644 "${APPS_DIR}/${APP_ID}.desktop"

    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${APPS_DIR}" || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "${HOME}/.local/share/icons/hicolor" 2>/dev/null || true
}

try_install_prebuilt() {
    local arch
    arch="$(uname -m)"
    if [[ "${arch}" != "x86_64" ]]; then
        warn "Готовые сборки пока доступны только для x86_64 (обнаружено: ${arch}), переходим к сборке из исходников."
        return 1
    fi
    if ! command -v curl >/dev/null 2>&1; then
        return 1
    fi

    info "Поиск готового релиза ClearWave на GitHub..."
    local api_url="https://api.github.com/repos/${REPO}/releases/latest"
    local release_json
    release_json="$(curl -fsSL -H "Accept: application/vnd.github+json" "${api_url}" 2>/dev/null || true)"
    local asset_url
    asset_url="$(printf '%s\n' "${release_json}" | grep -oE 'https://[^"]+linux-x86_64\.tar\.gz' | head -n1 || true)"

    if [[ -z "${asset_url}" ]]; then
        return 1
    fi

    info "Загрузка ${asset_url}..."
    curl -fL --progress-bar "${asset_url}" -o "${TMP_DIR}/clearwave.tar.gz"
    tar -xzf "${TMP_DIR}/clearwave.tar.gz" -C "${TMP_DIR}"

    local pkg_dir="${TMP_DIR}/clearwave-linux-x86_64"
    if [[ ! -x "${pkg_dir}/clearwave" ]]; then
        return 1
    fi

    info "Проверка DSP-движков..."
    "${pkg_dir}/clearwave" --selftest
    install_desktop_files \
        "${pkg_dir}/clearwave" \
        "${pkg_dir}/icon512.png" \
        "${pkg_dir}/${APP_ID}.desktop"
    return 0
}

install_build_deps() {
    info "Проверка системных зависимостей для сборки..."
    if command -v apt-get >/dev/null 2>&1; then
        sudo apt-get update
        sudo apt-get install -y --no-install-recommends \
            build-essential pkg-config git curl libpulse-dev libxkbcommon-dev \
            libwayland-dev libx11-dev libxi-dev libxcursor-dev libxrandr-dev libgl1-mesa-dev
    elif command -v dnf >/dev/null 2>&1; then
        sudo dnf install -y \
            gcc pkgconf-pkg-config git curl pulseaudio-libs-devel libxkbcommon-devel \
            wayland-devel libX11-devel libXi-devel libXcursor-devel libXrandr-devel mesa-libGL-devel
    elif command -v pacman >/dev/null 2>&1; then
        sudo pacman -Sy --needed --noconfirm \
            base-devel pkgconf git curl libpulse libxkbcommon wayland \
            libx11 libxi libxcursor libxrandr mesa
    elif command -v zypper >/dev/null 2>&1; then
        sudo zypper install -y \
            gcc pkg-config git curl libpulse-devel libxkbcommon-devel \
            wayland-devel libX11-devel libXi-devel libXcursor-devel libXrandr-devel Mesa-libGL-devel
    else
        warn "Не удалось определить пакетный менеджер — убедитесь, что установлены libpulse-dev, libxkbcommon, X11/Wayland и OpenGL."
    fi
}

install_from_source() {
    local src_dir="${ROOT_DIR}"

    # Fast path: local pre-built binary already exists
    if [[ -n "${src_dir}" && -x "${src_dir}/target/release/clearwave" && "${FROM_SOURCE}" -eq 0 ]]; then
        info "Найден локальный бинарник ${src_dir}/target/release/clearwave"
        "${src_dir}/target/release/clearwave" --selftest
        install_desktop_files \
            "${src_dir}/target/release/clearwave" \
            "${src_dir}/assets/icon512.png" \
            "${src_dir}/assets/linux/${APP_ID}.desktop"
        return 0
    fi

    install_build_deps

    if ! command -v cargo >/dev/null 2>&1; then
        if [[ -f "${HOME}/.cargo/env" ]]; then
            # shellcheck disable=SC1091
            source "${HOME}/.cargo/env"
        fi
    fi
    if ! command -v cargo >/dev/null 2>&1; then
        info "Установка Rust (rustup)..."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
        # shellcheck disable=SC1091
        source "${HOME}/.cargo/env"
    fi

    if [[ -z "${src_dir}" ]]; then
        info "Клонирование ${REPO}..."
        git clone --depth 1 "https://github.com/${REPO}.git" "${TMP_DIR}/ClearWave"
        src_dir="${TMP_DIR}/ClearWave"
    fi

    info "Сборка ClearWave (release)..."
    (cd "${src_dir}" && cargo build --release)

    info "Проверка DSP-движков..."
    "${src_dir}/target/release/clearwave" --selftest

    install_desktop_files \
        "${src_dir}/target/release/clearwave" \
        "${src_dir}/assets/icon512.png" \
        "${src_dir}/assets/linux/${APP_ID}.desktop"
}

# Prefer local binary if running from repo, otherwise try GitHub Release first, then build from source
if [[ -n "${ROOT_DIR}" && -x "${ROOT_DIR}/target/release/clearwave" && "${FROM_SOURCE}" -eq 0 ]]; then
    install_from_source
elif [[ "${FROM_SOURCE}" -eq 0 ]] && try_install_prebuilt; then
    :
else
    warn "Готовый релиз не найден (или выбрана сборка из исходников) — собираем локально..."
    install_from_source
fi

echo ""
info "ClearWave успешно установлен!"
echo "  Бинарник: ${BIN_DIR}/clearwave"
echo "  Ярлык:    ${APPS_DIR}/${APP_ID}.desktop"
echo "  Иконка:   ${ICON_DIR}/clearwave.png"
echo ""
echo "Запустите ClearWave из меню приложений или командой: clearwave"
if [[ ":${PATH}:" != *":${BIN_DIR}:"* ]]; then
    warn "Добавьте ${BIN_DIR} в PATH, чтобы запускать 'clearwave' из терминала:"
    echo "  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.bashrc"
fi
