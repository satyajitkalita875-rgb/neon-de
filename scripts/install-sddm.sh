#!/usr/bin/env bash
set -euo pipefail

# NEON DE — macOS-style SDDM Theme Installer
# Installs data/sddm/neon-macos to /usr/share/sddm/themes/neon-macos/ and activates
# it via /etc/sddm.conf.d/30-neon-macos.conf without deleting existing SDDM configs.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
THEME_SRC="${REPO_ROOT}/data/sddm/neon-macos"
THEME_DST="/usr/share/sddm/themes/neon-macos"
CONF_DST="/etc/sddm.conf.d/30-neon-macos.conf"

WALLPAPER=""
CLOCK_24H=false
ENABLE=true
PREVIEW=false
UNINSTALL=false

usage() {
    cat <<EOF
Usage: $0 [OPTIONS]

Install, preview, or uninstall the NEON macOS SDDM login theme.

Options:
  --wallpaper <path>   Use a custom wallpaper image (auto-optimized to 2560px JPEG)
  --clock-24h          Use 24-hour clock format (HH:mm) instead of macOS 12-hour (h:mm)
  --no-enable          Copy theme files without writing ${CONF_DST}
  --preview            Preview the theme with sddm-greeter-qt6 --test-mode (no sudo)
  --uninstall          Remove ${THEME_DST} and ${CONF_DST}
  -h, --help           Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --wallpaper)
            [[ $# -ge 2 ]] || { echo "Error: --wallpaper requires a path" >&2; exit 1; }
            WALLPAPER="$2"
            shift 2
            ;;
        --clock-24h)
            CLOCK_24H=true
            shift
            ;;
        --no-enable)
            ENABLE=false
            shift
            ;;
        --preview)
            PREVIEW=true
            shift
            ;;
        --uninstall)
            UNINSTALL=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

SUDO=""
if [[ "${EUID}" -ne 0 ]]; then
    SUDO="sudo"
fi

if [[ "${PREVIEW}" == true ]]; then
    if ! command -v sddm-greeter-qt6 >/dev/null 2>&1; then
        echo "Error: sddm-greeter-qt6 is not installed." >&2
        exit 1
    fi
    exec sddm-greeter-qt6 --test-mode --theme "${THEME_SRC}"
fi

if [[ "${UNINSTALL}" == true ]]; then
    echo "==> Removing NEON macOS SDDM theme..."
    ${SUDO} rm -rf "${THEME_DST}" "${CONF_DST}"
    echo "==> Done. Previous SDDM configuration (if any in /etc/sddm.conf.d/) is now active."
    exit 0
fi

if ! command -v sddm-greeter-qt6 >/dev/null 2>&1; then
    echo "Warning: sddm-greeter-qt6 was not found on PATH. Install SDDM Qt6 before using this theme." >&2
fi

if [[ ! -d "${THEME_SRC}" ]]; then
    echo "Error: theme source not found at ${THEME_SRC}" >&2
    exit 1
fi

TMP_STAGE="$(mktemp -d)"
trap 'rm -rf "${TMP_STAGE}"' EXIT
cp -a "${THEME_SRC}/." "${TMP_STAGE}/"

if [[ -n "${WALLPAPER}" ]]; then
    if [[ ! -f "${WALLPAPER}" ]]; then
        echo "Error: wallpaper file not found: ${WALLPAPER}" >&2
        exit 1
    fi
    echo "==> Optimizing custom wallpaper ${WALLPAPER}..."
    if command -v python3 >/dev/null 2>&1 && python3 -c "import PIL" >/dev/null 2>&1; then
        python3 - "${WALLPAPER}" "${TMP_STAGE}/background.jpg" <<'PYEOF'
import sys
from PIL import Image
src, dst = sys.argv[1], sys.argv[2]
im = Image.open(src).convert("RGB")
if im.width > 2560:
    im = im.resize((2560, round(im.height * 2560 / im.width)), Image.Resampling.LANCZOS)
im.save(dst, "JPEG", quality=88, optimize=True, progressive=True)
PYEOF
    elif command -v magick >/dev/null 2>&1; then
        magick "${WALLPAPER}" -resize '2560x>' -strip -interlace Plane -quality 88 "${TMP_STAGE}/background.jpg"
    else
        cp "${WALLPAPER}" "${TMP_STAGE}/background.jpg"
    fi
fi

if [[ "${CLOCK_24H}" == true ]]; then
    sed -i 's|^clockFormat=.*|clockFormat=HH:mm|' "${TMP_STAGE}/theme.conf"
fi

echo "==> Installing NEON macOS SDDM theme to ${THEME_DST}..."
${SUDO} install -d -m 0755 "${THEME_DST}" "${THEME_DST}/icons"
${SUDO} rm -rf "${THEME_DST}/icons"
${SUDO} install -d -m 0755 "${THEME_DST}/icons"
${SUDO} install -m 0644 "${TMP_STAGE}/metadata.desktop" "${TMP_STAGE}/theme.conf" "${TMP_STAGE}/Main.qml" "${TMP_STAGE}/background.jpg" "${THEME_DST}/"
${SUDO} install -m 0644 "${TMP_STAGE}/icons/"*.svg "${THEME_DST}/icons/"

if [[ "${ENABLE}" == true ]]; then
    CURSOR_THEME="macOS"
    if [[ ! -d "/usr/share/icons/macOS" ]]; then
        if [[ -d "/usr/share/icons/Bibata-Modern-Ice" ]]; then
            CURSOR_THEME="Bibata-Modern-Ice"
        else
            CURSOR_THEME=""
        fi
    fi

    echo "==> Activating theme via ${CONF_DST} (cursor: ${CURSOR_THEME:-default})..."
    ${SUDO} install -d -m 0755 "/etc/sddm.conf.d"
    {
        echo "[Theme]"
        echo "Current=neon-macos"
        if [[ -n "${CURSOR_THEME}" ]]; then
            echo "CursorTheme=${CURSOR_THEME}"
            echo "CursorSize=24"
        fi
        echo ""
        echo "[General]"
        echo "InputMethod="
    } | ${SUDO} tee "${CONF_DST}" >/dev/null
    ${SUDO} chmod 0644 "${CONF_DST}"
fi

echo "==> Installed NEON macOS SDDM theme!"
echo "    Preview anytime: ./scripts/install-sddm.sh --preview"
echo "    Log out (or reboot) to see the new lock/login screen."
echo "    To revert:       ./scripts/install-sddm.sh --uninstall"
