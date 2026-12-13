#!/usr/bin/env bash
set -euo pipefail

APP_ID="io.github.clearwave.ClearWave"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
APPDIR="${ROOT_DIR}/target/AppDir"
OUT_IMG="${ROOT_DIR}/target/ClearWave-x86_64.AppImage"

BIN_SRC="${ROOT_DIR}/target/release/clearwave"
if [[ ! -x "${BIN_SRC}" ]]; then
    echo "Building ClearWave (release)..."
    (cd "${ROOT_DIR}" && cargo build --release)
fi

rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin"
mkdir -p "${APPDIR}/usr/share/applications"
mkdir -p "${APPDIR}/usr/share/icons/hicolor/512x512/apps"

install -m 755 "${BIN_SRC}" "${APPDIR}/usr/bin/clearwave"
install -m 644 "${ROOT_DIR}/assets/icon512.png" "${APPDIR}/usr/share/icons/hicolor/512x512/apps/clearwave.png"
install -m 644 "${ROOT_DIR}/assets/icon512.png" "${APPDIR}/clearwave.png"
install -m 644 "${ROOT_DIR}/assets/linux/${APP_ID}.desktop" "${APPDIR}/usr/share/applications/${APP_ID}.desktop"
install -m 644 "${ROOT_DIR}/assets/linux/${APP_ID}.desktop" "${APPDIR}/${APP_ID}.desktop"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "${0}")")"
exec "${HERE}/usr/bin/clearwave" "$@"
EOF
chmod 755 "${APPDIR}/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
    ARCH=x86_64 appimagetool "${APPDIR}" "${OUT_IMG}"
    echo "Built AppImage: ${OUT_IMG}"
else
    echo "Prepared AppDir at ${APPDIR}."
    echo "Install 'appimagetool' and run: ARCH=x86_64 appimagetool \"${APPDIR}\" \"${OUT_IMG}\""
fi
