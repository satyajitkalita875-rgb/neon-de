#!/usr/bin/env bash
set -euo pipefail

# NEON DE — Automated Installer
#
# Works both from a local checkout and standalone via:
#   curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash
#
# Installs build/runtime dependencies, ensures Rust 1.85+ (edition 2024), clones or
# updates the repository (when run outside a checkout), delegates core build & install to
# ./scripts/install.sh, installs NEON Files/Music/Video by default (unless --no-apps),
# and runs post-install diagnostics.

REPO_URL="${NEON_REPO_URL:-https://github.com/satyajitkalita875-rgb/neon-de.git}"
DEFAULT_REPO_DIR="${HOME}/.local/src/neon-de"
MIN_RUST_MAJOR=1
MIN_RUST_MINOR=85

REPO_DIR=""
PREFIX="/usr/local"
USER_ONLY=false
BUILD_PROFILE="release"
SKIP_DEPS=false
INSTALL_OPTIONAL=true
NO_PULL=false
DRY_RUN=false
ASSUME_YES=false
ALLOW_ROOT=false
INSTALL_SDDM=false
INSTALL_APPS=true

log()  { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n' "$*" >&2; }
err()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; }

usage() {
    cat <<EOF
Usage: auto-install.sh [OPTIONS]

Automated end-to-end installer for NEON DE.

Options:
  --user            Install NEON DE under ~/.local (no sudo for binaries/sessions)
  --prefix <dir>    Installation prefix for system-wide install (default: /usr/local)
  --dir <path>      Checkout directory when run standalone (default: ~/.local/src/neon-de)
  --debug           Build debug binaries instead of --release
  --with-sddm       Also install and activate the NEON macOS SDDM login theme
  --no-apps         Skip building and installing NEON Files, NEON Music & NEON Video
  --with-apps       Install NEON Files, NEON Music & NEON Video (enabled by default)
  --skip-deps       Skip installing system build and runtime packages
  --no-optional     Skip optional Quick Look / media / OCR / recording tools
  --no-pull         Skip git pull when updating an existing standalone checkout
  -y, --yes         Pass non-interactive confirmation flags to package manager
  --dry-run         Print commands that would run without modifying the system
  --allow-root      Allow running directly as root (not recommended; breaks per-user rustup)
  -h, --help        Show this help message

Examples:
  ./scripts/auto-install.sh
  ./scripts/auto-install.sh --user --no-optional
  ./scripts/auto-install.sh --dry-run
  curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash
EOF
}

run() {
    if [[ "${DRY_RUN}" == true ]]; then
        printf '[dry-run] %q' "$1"
        shift
        for arg in "$@"; do
            printf ' %q' "${arg}"
        done
        printf '\n'
        return 0
    fi
    "$@"
}

run_sudo() {
    if [[ "${EUID}" -eq 0 ]]; then
        run "$@"
    else
        run sudo "$@"
    fi
}

parse_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --user)
                USER_ONLY=true
                PREFIX="${HOME}/.local"
                shift
                ;;
            --prefix)
                [[ $# -ge 2 ]] || { err "--prefix requires a directory argument"; exit 1; }
                PREFIX="$2"
                shift 2
                ;;
            --dir)
                [[ $# -ge 2 ]] || { err "--dir requires a path argument"; exit 1; }
                REPO_DIR="$2"
                shift 2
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
            --skip-deps)
                SKIP_DEPS=true
                shift
                ;;
            --no-optional)
                INSTALL_OPTIONAL=false
                shift
                ;;
            --no-pull)
                NO_PULL=true
                shift
                ;;
            -y|--yes)
                ASSUME_YES=true
                shift
                ;;
            --dry-run)
                DRY_RUN=true
                shift
                ;;
            --allow-root)
                ALLOW_ROOT=true
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                err "Unknown option: $1"
                usage >&2
                exit 1
                ;;
        esac
    done
}

detect_local_repo() {
    local src="${BASH_SOURCE[0]:-}"
    [[ -n "${src}" && -f "${src}" ]] || return 1
    local candidate
    candidate="$(cd "$(dirname "${src}")/.." && pwd)"
    if [[ -f "${candidate}/Cargo.toml" && -f "${candidate}/scripts/install.sh" ]] \
        && grep -q 'neon-compositor' "${candidate}/Cargo.toml"; then
        printf '%s\n' "${candidate}"
        return 0
    fi
    return 1
}

install_deps_apt() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(-y)

    local build_pkgs=(
        build-essential git curl pkg-config
        libwayland-dev libxkbcommon-dev libudev-dev libinput-dev
        libseat-dev libgbm-dev libdrm-dev libegl-dev libgles-dev
        libpixman-1-dev libgtk-4-dev libgtk4-layer-shell-dev libadwaita-1-dev
    )
    local runtime_pkgs=(
        xwayland dbus network-manager pipewire wireplumber bluez
        xdg-desktop-portal xdg-desktop-portal-gtk xdg-desktop-portal-wlr
        wl-clipboard brightnessctl
    )
    local optional_pkgs=(
        ffmpeg poppler-utils tesseract-ocr wf-recorder unzip p7zip-full
        cups-client ufw
    )
    if [[ "${INSTALL_APPS}" != true ]]; then
        optional_pkgs+=(nautilus)
    fi

    log "Installing build & runtime dependencies via apt-get..."
    run_sudo apt-get update
    run_sudo apt-get install "${yes_flag[@]}" "${build_pkgs[@]}" "${runtime_pkgs[@]}"

    if [[ "${INSTALL_OPTIONAL}" == true ]]; then
        log "Installing optional media, OCR, and Quick Look helper packages..."
        if ! run_sudo apt-get install "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional packages failed to install; continuing."
        fi
    fi
}

install_deps_dnf() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(-y)

    local build_pkgs=(
        gcc gcc-c++ make git curl pkgconf-pkg-config
        wayland-devel libxkbcommon-devel systemd-devel libinput-devel
        libseat-devel mesa-libgbm-devel libdrm-devel mesa-libEGL-devel mesa-libGLES-devel
        pixman-devel gtk4-devel gtk4-layer-shell-devel libadwaita-devel
    )
    local runtime_pkgs=(
        xorg-x11-server-Xwayland dbus-daemon NetworkManager pipewire wireplumber bluez
        xdg-desktop-portal xdg-desktop-portal-gtk xdg-desktop-portal-wlr
        wl-clipboard brightnessctl
    )
    local optional_pkgs=(
        ffmpeg-free poppler-utils tesseract wf-recorder unzip p7zip p7zip-plugins
        cups firewalld
    )
    if [[ "${INSTALL_APPS}" != true ]]; then
        optional_pkgs+=(nautilus)
    fi

    log "Installing build & runtime dependencies via dnf..."
    run_sudo dnf install "${yes_flag[@]}" "${build_pkgs[@]}" "${runtime_pkgs[@]}"

    if [[ "${INSTALL_OPTIONAL}" == true ]]; then
        log "Installing optional media, OCR, and Quick Look helper packages..."
        if ! run_sudo dnf install "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional packages (such as ffmpeg-free/wf-recorder) were unavailable; continuing."
        fi
    fi
}

install_deps_pacman() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(--noconfirm)

    local build_pkgs=(
        base-devel git curl pkgconf
        wayland libxkbcommon systemd-libs libinput
        seatd mesa libdrm pixman
        gtk4 gtk4-layer-shell libadwaita
    )
    local runtime_pkgs=(
        xorg-xwayland dbus networkmanager pipewire wireplumber bluez
        xdg-desktop-portal xdg-desktop-portal-gtk xdg-desktop-portal-wlr
        wl-clipboard brightnessctl
    )
    local optional_pkgs=(
        ffmpeg poppler tesseract wf-recorder unzip p7zip
        cups ufw
    )
    if [[ "${INSTALL_APPS}" != true ]]; then
        optional_pkgs+=(nautilus)
    fi

    log "Installing build & runtime dependencies via pacman (--needed)..."
    warn "If packages fail to download on Arch, run 'sudo pacman -Syu' first and re-run."
    run_sudo pacman -S --needed "${yes_flag[@]}" "${build_pkgs[@]}" "${runtime_pkgs[@]}"

    if [[ "${INSTALL_OPTIONAL}" == true ]]; then
        log "Installing optional media, OCR, and Quick Look helper packages..."
        if ! run_sudo pacman -S --needed "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional packages failed to install; continuing."
        fi
    fi
}

install_system_deps() {
    if [[ "${SKIP_DEPS}" == true ]]; then
        log "Skipping system dependency installation (--skip-deps)."
        return 0
    fi

    if command -v apt-get >/dev/null 2>&1; then
        install_deps_apt
    elif command -v dnf >/dev/null 2>&1; then
        install_deps_dnf
    elif command -v pacman >/dev/null 2>&1; then
        install_deps_pacman
    else
        err "Unsupported package manager. Install dependencies manually per docs/INSTALL.md, then re-run with --skip-deps."
        exit 1
    fi
}

rust_version_ok() {
    command -v rustc >/dev/null 2>&1 || return 1
    local ver major minor
    ver="$(rustc --version 2>/dev/null | awk '{print $2}')"
    [[ "${ver}" =~ ^([0-9]+)\.([0-9]+) ]] || return 1
    major="${BASH_REMATCH[1]}"
    minor="${BASH_REMATCH[2]}"
    if (( major > MIN_RUST_MAJOR )) || (( major == MIN_RUST_MAJOR && minor >= MIN_RUST_MINOR )); then
        return 0
    fi
    return 1
}

ensure_rust() {
    if [[ -f "${HOME}/.cargo/env" ]]; then
        # shellcheck source=/dev/null
        source "${HOME}/.cargo/env"
    fi

    if rust_version_ok; then
        log "Rust toolchain OK: $(rustc --version)"
        return 0
    fi

    if command -v rustc >/dev/null 2>&1; then
        warn "Found $(rustc --version), but NEON DE requires Rust ${MIN_RUST_MAJOR}.${MIN_RUST_MINOR}+ (edition 2024)."
    else
        log "Rust toolchain not found; installing stable toolchain via rustup..."
    fi

    if command -v rustup >/dev/null 2>&1; then
        run rustup toolchain install stable --component rustfmt clippy
        run rustup default stable
    else
        if [[ "${DRY_RUN}" == true ]]; then
            printf '[dry-run] curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable\n'
            printf '[dry-run] source %q\n' "${HOME}/.cargo/env"
        else
            curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
                | sh -s -- -y --default-toolchain stable
            # shellcheck source=/dev/null
            source "${HOME}/.cargo/env"
            rustup component add rustfmt clippy || true
        fi
    fi

    if [[ "${DRY_RUN}" != true ]] && ! rust_version_ok; then
        err "Rust ${MIN_RUST_MAJOR}.${MIN_RUST_MINOR}+ is still unavailable on PATH. Check \$HOME/.cargo/bin."
        exit 1
    fi
}

prepare_repo() {
    if [[ -z "${REPO_DIR}" ]]; then
        if local_repo="$(detect_local_repo)"; then
            REPO_DIR="${local_repo}"
            log "Using local checkout at ${REPO_DIR}"
            return 0
        fi
        REPO_DIR="${DEFAULT_REPO_DIR}"
    fi

    if [[ -d "${REPO_DIR}/.git" ]]; then
        if [[ "${NO_PULL}" == true ]]; then
            log "Using existing checkout at ${REPO_DIR} (--no-pull)"
        elif [[ -z "$(git -C "${REPO_DIR}" status --porcelain 2>/dev/null || true)" ]]; then
            log "Updating existing checkout at ${REPO_DIR}..."
            run git -C "${REPO_DIR}" pull --ff-only
        else
            warn "Existing checkout at ${REPO_DIR} has local changes; skipping git pull."
        fi
    elif [[ -e "${REPO_DIR}" ]]; then
        err "${REPO_DIR} exists and is not a git repository. Pass --dir <other-path>."
        exit 1
    else
        log "Cloning NEON DE into ${REPO_DIR}..."
        run mkdir -p "$(dirname "${REPO_DIR}")"
        run git clone "${REPO_URL}" "${REPO_DIR}"
    fi
}

run_installer() {
    local install_args=()
    if [[ "${USER_ONLY}" == true ]]; then
        install_args+=(--user)
    else
        install_args+=(--prefix "${PREFIX}")
    fi
    if [[ "${BUILD_PROFILE}" == "debug" ]]; then
        install_args+=(--debug)
    fi
    if [[ "${INSTALL_SDDM}" == true ]]; then
        install_args+=(--with-sddm)
    fi
    # auto-install.sh invokes install-apps.sh directly in run_apps_installer with full flag forwarding.
    install_args+=(--no-apps)

    log "Building and installing NEON DE (${BUILD_PROFILE}, prefix: ${PREFIX})..."
    run bash "${REPO_DIR}/scripts/install.sh" "${install_args[@]}"
}

run_apps_installer() {
    [[ "${INSTALL_APPS}" == true ]] || return 0

    local apps_args=()
    if [[ "${USER_ONLY}" == true ]]; then
        apps_args+=(--user)
    else
        apps_args+=(--prefix "${PREFIX}")
    fi
    if [[ "${SKIP_DEPS}" == true ]]; then
        apps_args+=(--skip-deps)
    fi
    if [[ "${NO_PULL}" == true ]]; then
        apps_args+=(--no-pull)
    fi
    if [[ "${ASSUME_YES}" == true ]]; then
        apps_args+=(--yes)
    fi
    if [[ "${DRY_RUN}" == true ]]; then
        apps_args+=(--dry-run)
    fi

    log "Building and installing NEON companion apps (Files, Music, Video)..."
    run bash "${REPO_DIR}/scripts/install-apps.sh" "${apps_args[@]}"
}

post_install_checks() {
    local bin_dir="${PREFIX}/bin"
    if [[ ":${PATH}:" != *":${bin_dir}:"* ]]; then
        warn "${bin_dir} is not currently on your PATH."
        warn "Add this line to your shell profile (~/.bashrc or ~/.zshrc):"
        warn "  export PATH=\"${bin_dir}:\$PATH\""
    fi

    log "Running post-install diagnostics..."
    if [[ "${DRY_RUN}" == true ]]; then
        run "${bin_dir}/neon-session" --diagnostics
    elif [[ -x "${bin_dir}/neon-session" ]]; then
        "${bin_dir}/neon-session" --diagnostics || warn "Diagnostics reported warnings (expected if run without an active display/D-Bus)."
    fi

    printf '\n'
    log "NEON DE installation complete!"
    if [[ "${USER_ONLY}" == true ]]; then
        printf '  - Installed under: %s\n' "${PREFIX}"
        printf '  - Try nested:      %s/neon-session --nested\n' "${bin_dir}"
        printf '  - Note: display managers (GDM/SDDM) only read /usr/share/wayland-sessions/;\n'
        printf '    re-run without --user to add the login screen entry.\n'
    else
        printf '  - Installed under: %s\n' "${PREFIX}"
        printf '  - Bare-metal:      Log out, select "NEON DE" (or "NEON DE (Safe Mode)") in GDM/SDDM, and log in.\n'
        printf '  - Try nested:      neon-session --nested\n'
    fi
    printf '  - Session log:     ~/.local/state/neon-de/session.log\n'
    printf '  - Keybindings:     %s/docs/KEYBINDINGS.md\n' "${REPO_DIR}"
    if [[ "${INSTALL_SDDM}" != true ]]; then
        printf '  - SDDM theme:      %s/scripts/install-sddm.sh (optional macOS-style login screen)\n' "${REPO_DIR}"
    fi
    if [[ "${INSTALL_APPS}" != true ]]; then
        printf '  - NEON Apps:       %s/scripts/install-apps.sh (optional NEON Files, NEON Music & NEON Video)\n' "${REPO_DIR}"
    fi
}

main() {
    parse_args "$@"

    if [[ "$(uname -s)" != "Linux" ]]; then
        err "NEON DE requires Linux."
        exit 1
    fi

    if [[ "${EUID}" -eq 0 && "${ALLOW_ROOT}" != true && "${DRY_RUN}" != true ]]; then
        err "Do not run auto-install.sh directly with sudo/as root."
        err "Run it as your regular user; it will invoke sudo only when needed."
        err "(Pass --allow-root only if you intentionally want a root-owned install.)"
        exit 1
    fi

    if [[ "${ASSUME_YES}" == false && ! -t 0 && "${SKIP_DEPS}" == false ]]; then
        warn "Non-interactive stdin detected (e.g. curl | bash); enabling --yes for package installation."
        ASSUME_YES=true
    fi

    log "Starting NEON DE automated install..."
    install_system_deps
    ensure_rust
    prepare_repo
    run_installer
    run_apps_installer
    post_install_checks
}

main "$@"
