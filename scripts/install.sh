#!/usr/bin/env bash
set -euo pipefail

# NEON DE Installer (System or User Prefix)
# Installs compiled release binaries, Wayland session entries, XDG portal config,
# desktop launchers, and systemd user units WITHOUT modifying existing desktop
# sessions or display-manager default configurations.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="/usr/local"
BUILD_PROFILE="release"
USER_ONLY=false
INSTALL_SDDM=false
INSTALL_APPS=true

usage() {
    cat <<EOF
Usage: $0 [--prefix <dir>] [--user] [--debug] [--with-sddm] [--no-apps]

Options:
  --prefix <dir>   Binary installation prefix (default: /usr/local)
  --user           Install strictly under ~/.local (no root/sudo required)
  --debug          Install debug binaries instead of building --release
  --with-sddm      Also install and activate the NEON macOS SDDM login theme
  --no-apps        Skip building and installing NEON Files, NEON Music & NEON Video
  --with-apps      Install NEON Files, NEON Music & NEON Video (enabled by default)
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix)
            PREFIX="$2"
            shift 2
            ;;
        --user)
            USER_ONLY=true
            PREFIX="${HOME}/.local"
            shift
            ;;
        --debug)
            BUILD_PROFILE="debug"
            shift
            ;;
        --with-sddm)
            INSTALL_SDDM=true
            shift
            ;;
        --with-apps)
            INSTALL_APPS=true
            shift
            ;;
        --no-apps)
            INSTALL_APPS=false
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

cd "${REPO_ROOT}"

echo "==> Building NEON DE workspace (${BUILD_PROFILE})..."
if [[ "${BUILD_PROFILE}" == "release" ]]; then
    cargo build --workspace --release
    TARGET_DIR="${REPO_ROOT}/target/release"
else
    cargo build --workspace
    TARGET_DIR="${REPO_ROOT}/target/debug"
fi

BINARIES=(
    neon-compositor
    neon-shell
    neon-settings
    neon-lockscreen
    neon-session
    neon-mcp
    neon-screencast-picker
)

BIN_DIR="${PREFIX}/bin"
if [[ "${USER_ONLY}" == true ]]; then
    APP_DIR="${HOME}/.local/share/applications"
    SYSTEMD_DIR="${HOME}/.config/systemd/user"
    PORTAL_DIR="${HOME}/.config/xdg-desktop-portal"
    WLR_PORTAL_DIR="${HOME}/.config/xdg-desktop-portal-wlr"
    USER_PORTAL_BACKENDS_DIR="${HOME}/.local/share/xdg-desktop-portal/portals"
    PORTAL_DROPIN_DIR="${SYSTEMD_DIR}/xdg-desktop-portal.service.d"

    install -d "${BIN_DIR}" "${APP_DIR}" "${SYSTEMD_DIR}" "${PORTAL_DIR}" "${WLR_PORTAL_DIR}" "${USER_PORTAL_BACKENDS_DIR}" "${PORTAL_DROPIN_DIR}"
    for bin in "${BINARIES[@]}"; do
        install -m 0755 "${TARGET_DIR}/${bin}" "${BIN_DIR}/${bin}"
    done

    sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/applications/org.neonde.settings.desktop" \
        > "${APP_DIR}/org.neonde.settings.desktop"
    sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/applications/neon-de-nested.desktop" \
        > "${APP_DIR}/neon-de-nested.desktop"
    install -m 0644 "${REPO_ROOT}/data/xdg-desktop-portal/neon-de-portals.conf" \
        "${PORTAL_DIR}/neon-de-portals.conf"
    if [[ ! -e "${WLR_PORTAL_DIR}/config" ]] || grep -q "neon-screencast-picker" "${WLR_PORTAL_DIR}/config" 2>/dev/null; then
        sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/xdg-desktop-portal/xdg-desktop-portal-wlr.conf" \
            > "${WLR_PORTAL_DIR}/config"
        chmod 0644 "${WLR_PORTAL_DIR}/config"
    else
        echo "    Keeping existing ${WLR_PORTAL_DIR}/config (does not reference neon-screencast-picker)."
    fi
    install -m 0644 "${REPO_ROOT}/data/xdg-desktop-portal/neon-files.portal" \
        "${USER_PORTAL_BACKENDS_DIR}/neon-files.portal"
    ln -sf "${PORTAL_DIR}/neon-de-portals.conf" "${USER_PORTAL_BACKENDS_DIR}/neon-de-portals.conf"
    for sys_portal in /usr/share/xdg-desktop-portal/portals/*.portal; do
        [[ -e "${sys_portal}" ]] || continue
        base="$(basename "${sys_portal}")"
        [[ "${base}" == "neon-files.portal" ]] && continue
        ln -sf "${sys_portal}" "${USER_PORTAL_BACKENDS_DIR}/${base}"
    done
    cat > "${PORTAL_DROPIN_DIR}/10-neon-portals.conf" <<'EOF'
[Service]
Environment=XDG_DESKTOP_PORTAL_DIR=%h/.local/share/xdg-desktop-portal/portals
EOF
    sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/systemd/neon-shell.service" \
        > "${SYSTEMD_DIR}/neon-shell.service"
    install -m 0644 "${REPO_ROOT}/data/systemd/neon-session.target" \
        "${SYSTEMD_DIR}/neon-session.target"

    echo "==> Installed NEON DE (user-only) to ${BIN_DIR}"
else
    SUDO=""
    if [[ "${EUID}" -ne 0 ]]; then
        SUDO="sudo"
    fi

    ${SUDO} install -d \
        "${BIN_DIR}" \
        "/usr/share/wayland-sessions" \
        "/usr/share/applications" \
        "/usr/share/xdg-desktop-portal" \
        "/usr/share/xdg-desktop-portal/portals" \
        "/etc/xdg/xdg-desktop-portal-wlr" \
        "/usr/lib/systemd/user"

    for bin in "${BINARIES[@]}"; do
        ${SUDO} install -m 0755 "${TARGET_DIR}/${bin}" "${BIN_DIR}/${bin}"
    done

    for file in neon-de.desktop neon-de-safe.desktop; do
        sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/wayland-sessions/${file}" \
            | ${SUDO} tee "/usr/share/wayland-sessions/${file}" >/dev/null
        ${SUDO} chmod 0644 "/usr/share/wayland-sessions/${file}"
    done

    for file in org.neonde.settings.desktop neon-de-nested.desktop; do
        sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/applications/${file}" \
            | ${SUDO} tee "/usr/share/applications/${file}" >/dev/null
        ${SUDO} chmod 0644 "/usr/share/applications/${file}"
    done

    ${SUDO} install -m 0644 "${REPO_ROOT}/data/xdg-desktop-portal/neon-de-portals.conf" \
        "/usr/share/xdg-desktop-portal/neon-de-portals.conf"
    ${SUDO} install -m 0644 "${REPO_ROOT}/data/xdg-desktop-portal/neon-files.portal" \
        "/usr/share/xdg-desktop-portal/portals/neon-files.portal"
    if [[ ! -e "/etc/xdg/xdg-desktop-portal-wlr/config" ]] || grep -q "neon-screencast-picker" "/etc/xdg/xdg-desktop-portal-wlr/config" 2>/dev/null; then
        sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/xdg-desktop-portal/xdg-desktop-portal-wlr.conf" \
            | ${SUDO} tee "/etc/xdg/xdg-desktop-portal-wlr/config" >/dev/null
        ${SUDO} chmod 0644 "/etc/xdg/xdg-desktop-portal-wlr/config"
    else
        echo "    Keeping existing /etc/xdg/xdg-desktop-portal-wlr/config (does not reference neon-screencast-picker)."
    fi
    ${SUDO} install -m 0644 "${REPO_ROOT}/data/systemd/neon-session.target" \
        "/usr/lib/systemd/user/neon-session.target"
    sed "s|/usr/local/bin|${BIN_DIR}|g" "${REPO_ROOT}/data/systemd/neon-shell.service" \
        | ${SUDO} tee "/usr/lib/systemd/user/neon-shell.service" >/dev/null
    ${SUDO} chmod 0644 "/usr/lib/systemd/user/neon-shell.service"

    echo "==> Installed NEON DE system-wide to ${BIN_DIR}"
    echo "    Wayland sessions added (existing sessions untouched):"
    echo "      - /usr/share/wayland-sessions/neon-de.desktop"
    echo "      - /usr/share/wayland-sessions/neon-de-safe.desktop"
fi

echo "==> Run 'neon-session --diagnostics' to verify installation health."
echo "==> Run 'neon-session --nested' to launch NEON DE safely inside your current desktop."

if [[ "${INSTALL_SDDM}" == true ]]; then
    if [[ "${USER_ONLY}" == true ]]; then
        echo "Note: --with-sddm requires system-wide installation; run ./scripts/install-sddm.sh separately." >&2
    else
        bash "${REPO_ROOT}/scripts/install-sddm.sh"
    fi
fi

if [[ "${INSTALL_APPS}" == true ]]; then
    apps_args=()
    if [[ "${USER_ONLY}" == true ]]; then
        apps_args+=(--user)
    else
        apps_args+=(--prefix "${PREFIX}")
    fi
    bash "${REPO_ROOT}/scripts/install-apps.sh" "${apps_args[@]}"
fi
