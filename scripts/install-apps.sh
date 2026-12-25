#!/usr/bin/env bash
set -euo pipefail

# NEON DE — Companion Apps Installer
#
# Clones (or updates), builds, and installs the NEON DE companion applications:
#   - NEON Files (Nautilus 50 fork with Finder theme & Quick Look)
#   - NEON Music (Rhythmbox fork with Apple Music-inspired Now Playing & Lyrics)
#   - NEON Video (Haruna fork with minimal macOS/NEON Video UI & VectorCraft icon)
#
# Works standalone and is invoked by default from ./scripts/auto-install.sh and
# ./scripts/install.sh (unless --no-apps is passed).

NEON_FILES_REPO="${NEON_FILES_REPO:-https://github.com/satyajitkalita875-rgb/neon-files.git}"
NEON_MUSIC_REPO="${NEON_MUSIC_REPO:-https://github.com/satyajitkalita875-rgb/rhythmbox.git}"
NEON_VIDEO_REPO="${NEON_VIDEO_REPO:-https://github.com/satyajitkalita875-rgb/haruna.git}"
APPS_BRANCH="${NEON_APPS_BRANCH:-neon-main}"

INSTALL_FILES=false
INSTALL_MUSIC=false
INSTALL_VIDEO=false
USER_ONLY=false
PREFIX="/usr/local"
SRC_DIR=""
SKIP_DEPS=false
NO_PULL=false
ASSUME_YES=false
DRY_RUN=false

log()  { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n' "$*" >&2; }
err()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; }

usage() {
    cat <<EOF
Usage: install-apps.sh [OPTIONS]

Install NEON DE companion applications (NEON Files, NEON Music, NEON Video).
If none of --files, --music, or --video are given, all three are installed.

App Selection:
  --files           Install NEON Files (Nautilus fork with Quick Look)
  --music           Install NEON Music (Rhythmbox fork)
  --video           Install NEON Video (Haruna fork)

Options:
  --user            Install strictly under ~/.local (no sudo for app files)
  --prefix <dir>    Installation prefix for system-wide install (default: /usr/local)
  --dir <path>      Parent directory for app source checkouts
                    (default: sibling dir if present, otherwise ~/.local/src)
  --skip-deps       Skip installing system build and runtime dependencies
  --no-pull         Skip git pull when updating existing clean checkouts
  -y, --yes         Pass non-interactive confirmation flags to package manager
  --dry-run         Print commands that would run without modifying the system
  -h, --help        Show this help message

Examples:
  ./scripts/install-apps.sh
  ./scripts/install-apps.sh --user --files --music
  ./scripts/install-apps.sh --dry-run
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

run_install_cmd() {
    if [[ "${USER_ONLY}" == true ]]; then
        run "$@"
    else
        run_sudo "$@"
    fi
}

parse_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --files)
                INSTALL_FILES=true
                shift
                ;;
            --music)
                INSTALL_MUSIC=true
                shift
                ;;
            --video)
                INSTALL_VIDEO=true
                shift
                ;;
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
                SRC_DIR="$2"
                shift 2
                ;;
            --skip-deps)
                SKIP_DEPS=true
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

    if [[ "${INSTALL_FILES}" == false && "${INSTALL_MUSIC}" == false && "${INSTALL_VIDEO}" == false ]]; then
        INSTALL_FILES=true
        INSTALL_MUSIC=true
        INSTALL_VIDEO=true
    fi
}

detect_default_src_dir() {
    local script_dir repo_root parent
    script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    repo_root="$(cd "${script_dir}/.." && pwd)"
    parent="$(dirname "${repo_root}")"
    if [[ -d "${parent}/neon-files" || -d "${parent}/rhythmbox" || -d "${parent}/haruna" ]]; then
        printf '%s\n' "${parent}"
        return 0
    fi
    printf '%s\n' "${HOME}/.local/src"
}

compute_rpath_dirs() {
    local dirs=("${PREFIX}/lib" "${PREFIX}/lib64")
    if command -v gcc >/dev/null 2>&1; then
        local multiarch
        multiarch="$(gcc -print-multiarch 2>/dev/null || true)"
        if [[ -n "${multiarch}" ]]; then
            dirs+=("${PREFIX}/lib/${multiarch}")
        fi
    fi
    local IFS=':'
    printf '%s' "${dirs[*]}"
}

install_deps_apt() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(-y)

    local pkgs=(git)
    local optional_pkgs=()

    if [[ "${INSTALL_FILES}" == true ]]; then
        pkgs+=(
            meson ninja-build gettext pkg-config
            libglib2.0-dev libgtk-4-dev libadwaita-1-dev
            libgnome-desktop-4-dev libgnome-autoar-0-dev
            libglycin-2-dev libglycin-gtk4-2-dev
            libportal-dev libportal-gtk4-dev
            libtinysparql-dev libicu-dev libgexiv2-dev
            libgstreamer-plugins-base1.0-dev libcloudproviders-dev
        )
    fi

    if [[ "${INSTALL_MUSIC}" == true ]]; then
        pkgs+=(
            meson ninja-build gettext pkg-config
            libgtk-3-dev libglib2.0-dev
            gobject-introspection libgirepository-2.0-dev
            libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
            libjson-glib-dev libpeas-dev libsoup-3.0-dev
            libxml2-dev libtdb-dev libtotem-plparser-dev
            libgudev-1.0-dev libsecret-1-dev libnotify-dev
            python-gi-dev
        )
        optional_pkgs+=(
            gstreamer1.0-plugins-good gstreamer1.0-plugins-bad
            gstreamer1.0-plugins-ugly gstreamer1.0-libav
        )
    fi

    if [[ "${INSTALL_VIDEO}" == true ]]; then
        pkgs+=(
            cmake ninja-build extra-cmake-modules
            qt6-base-dev qt6-declarative-dev qt6-5compat-dev qt6-shadertools-dev
            libmpv-dev libmpvqt-dev
            libkf6colorscheme-dev libkf6config-dev libkf6coreaddons-dev
            libkf6filemetadata-dev libkf6i18n-dev libkf6iconthemes-dev
            libkf6kio-dev libkirigami-dev libkf6windowsystem-dev libkf6crash-dev
            libkdsingleapplication-qt6-dev breeze-icon-theme
            libavcodec-dev libavformat-dev libavutil-dev libswscale-dev
            qml6-module-qtquick qml6-module-qtquick-controls
            qml6-module-qtquick-layouts qml6-module-org-kde-kirigami
        )
        optional_pkgs+=(yt-dlp)
    fi

    log "Installing companion app dependencies via apt-get..."
    run_sudo apt-get update
    run_sudo apt-get install "${yes_flag[@]}" "${pkgs[@]}"

    if [[ ${#optional_pkgs[@]} -gt 0 ]]; then
        log "Installing optional codecs and media helpers..."
        if ! run_sudo apt-get install "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional codec/media packages failed to install; continuing."
        fi
    fi
}

install_deps_dnf() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(-y)

    local pkgs=(git)
    local optional_pkgs=()

    if [[ "${INSTALL_FILES}" == true ]]; then
        pkgs+=(
            meson ninja-build gettext pkgconf-pkg-config
            glib2-devel gtk4-devel libadwaita-devel
            gnome-desktop4-devel gnome-autoar-devel
            glycin-devel glycin-gtk4-devel
            libportal-devel libportal-gtk4-devel
            tinysparql-devel libicu-devel gexiv2-devel
            gstreamer1-plugins-base-devel libcloudproviders-devel
        )
    fi

    if [[ "${INSTALL_MUSIC}" == true ]]; then
        pkgs+=(
            meson ninja-build gettext pkgconf-pkg-config
            gtk3-devel glib2-devel
            gobject-introspection-devel
            gstreamer1-devel gstreamer1-plugins-base-devel
            json-glib-devel libpeas-devel libsoup3-devel
            libxml2-devel libtdb-devel totem-pl-parser-devel
            libgudev-devel libsecret-devel libnotify-devel
            pygobject3-devel
        )
        optional_pkgs+=(
            gstreamer1-plugins-good gstreamer1-plugins-bad-free
            gstreamer1-plugins-ugly-free gstreamer1-plugin-libav
        )
    fi

    if [[ "${INSTALL_VIDEO}" == true ]]; then
        pkgs+=(
            cmake ninja-build extra-cmake-modules
            qt6-qtbase-devel qt6-qtdeclarative-devel qt6-qt5compat-devel qt6-qtshadertools-devel
            mpv-devel mpvqt-devel
            kf6-kcolorscheme-devel kf6-kconfig-devel kf6-kcoreaddons-devel
            kf6-kfilemetadata-devel kf6-ki18n-devel kf6-kiconthemes-devel
            kf6-kio-devel kf6-kirigami-devel kf6-kwindowsystem-devel kf6-kcrash-devel
            kdsingleapplication-qt6-devel breeze-icon-theme
            ffmpeg-free-devel
        )
        optional_pkgs+=(yt-dlp)
    fi

    log "Installing companion app dependencies via dnf..."
    run_sudo dnf install "${yes_flag[@]}" "${pkgs[@]}"

    if [[ ${#optional_pkgs[@]} -gt 0 ]]; then
        log "Installing optional codecs and media helpers..."
        if ! run_sudo dnf install "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional codec/media packages were unavailable; continuing."
        fi
    fi
}

install_deps_pacman() {
    local yes_flag=()
    [[ "${ASSUME_YES}" == true ]] && yes_flag=(--noconfirm)

    local pkgs=(git)
    local optional_pkgs=()

    if [[ "${INSTALL_FILES}" == true ]]; then
        pkgs+=(
            meson ninja gettext pkgconf
            glib2 gtk4 libadwaita
            gnome-desktop-4 gnome-autoar
            glycin glycin-gtk4
            libportal libportal-gtk4
            tinysparql icu libgexiv2
            gst-plugins-base-libs libcloudproviders
        )
    fi

    if [[ "${INSTALL_MUSIC}" == true ]]; then
        pkgs+=(
            meson ninja gettext pkgconf
            gtk3 glib2 gobject-introspection
            gstreamer gst-plugins-base-libs
            json-glib libpeas libsoup3
            libxml2 tdb totem-pl-parser
            libgudev libsecret libnotify
            python-gobject
        )
        optional_pkgs+=(
            gst-plugins-good gst-plugins-bad
            gst-plugins-ugly gst-libav
        )
    fi

    if [[ "${INSTALL_VIDEO}" == true ]]; then
        pkgs+=(
            cmake ninja extra-cmake-modules
            qt6-base qt6-declarative qt6-5compat qt6-shadertools
            mpv mpvqt
            kcolorscheme kconfig kcoreaddons
            kfilemetadata ki18n kiconthemes
            kio kirigami kwindowsystem kcrash
            kdsingleapplication breeze-icons
            ffmpeg
        )
        optional_pkgs+=(yt-dlp)
    fi

    log "Installing companion app dependencies via pacman (--needed)..."
    run_sudo pacman -S --needed "${yes_flag[@]}" "${pkgs[@]}"

    if [[ ${#optional_pkgs[@]} -gt 0 ]]; then
        log "Installing optional codecs and media helpers..."
        if ! run_sudo pacman -S --needed "${yes_flag[@]}" "${optional_pkgs[@]}"; then
            warn "Some optional codec/media packages failed to install; continuing."
        fi
    fi
}

install_system_deps() {
    if [[ "${SKIP_DEPS}" == true ]]; then
        log "Skipping companion app dependency installation (--skip-deps)."
        return 0
    fi

    if command -v apt-get >/dev/null 2>&1; then
        install_deps_apt
    elif command -v dnf >/dev/null 2>&1; then
        install_deps_dnf
    elif command -v pacman >/dev/null 2>&1; then
        install_deps_pacman
    else
        err "Unsupported package manager. Install dependencies manually, then re-run with --skip-deps."
        exit 1
    fi
}

sync_repo() {
    local url="$1"
    local dir="$2"
    local branch="$3"

    if [[ -d "${dir}/.git" ]]; then
        if [[ "${NO_PULL}" == true ]]; then
            log "Using existing checkout at ${dir} (--no-pull)"
        elif [[ -z "$(git -C "${dir}" status --porcelain 2>/dev/null || true)" ]]; then
            log "Updating existing checkout at ${dir} (${branch})..."
            run git -C "${dir}" pull --ff-only origin "${branch}"
        else
            warn "Existing checkout at ${dir} has local changes; skipping git pull."
        fi
    elif [[ -e "${dir}" ]]; then
        err "${dir} exists and is not a git repository. Pass --dir <other-path>."
        exit 1
    else
        log "Cloning ${url} (${branch}) into ${dir}..."
        run mkdir -p "$(dirname "${dir}")"
        run git clone --branch "${branch}" --depth 1 "${url}" "${dir}"
    fi
}

build_install_neon_files() {
    local src="${SRC_DIR}/neon-files"
    local build="${src}/_build"
    local rpath_dirs
    rpath_dirs="$(compute_rpath_dirs)"

    log "=== NEON Files ==="
    sync_repo "${NEON_FILES_REPO}" "${src}" "${APPS_BRANCH}"

    local setup_flags=()
    if [[ -f "${build}/build.ninja" ]]; then
        setup_flags+=(--reconfigure)
    fi

    run meson setup "${setup_flags[@]}" "${build}" "${src}" \
        -Dprefix="${PREFIX}" \
        -Dextensions=false \
        -Dtests=none \
        -Ddocs=false \
        -Dintrospection=false \
        -Dselinux=disabled \
        -Dc_link_args="-Wl,-rpath,${rpath_dirs}"
    run ninja -C "${build}"
    run_install_cmd ninja -C "${build}" install
}

build_install_neon_music() {
    local src="${SRC_DIR}/rhythmbox"
    local build="${src}/_build"
    local rpath_dirs
    rpath_dirs="$(compute_rpath_dirs)"

    log "=== NEON Music ==="
    sync_repo "${NEON_MUSIC_REPO}" "${src}" "${APPS_BRANCH}"

    local setup_flags=()
    if [[ -f "${build}/build.ninja" ]]; then
        setup_flags+=(--reconfigure)
    fi

    run meson setup "${setup_flags[@]}" "${build}" "${src}" \
        -Dprefix="${PREFIX}" \
        -Dhelp=false \
        -Dapidoc=false \
        -Ddaap=disabled \
        -Dc_link_args="-Wl,-rpath,${rpath_dirs}"
    run ninja -C "${build}"
    run_install_cmd ninja -C "${build}" install
}

build_install_neon_video() {
    local src="${SRC_DIR}/haruna"
    local build="${src}/_build"

    log "=== NEON Video ==="
    sync_repo "${NEON_VIDEO_REPO}" "${src}" "${APPS_BRANCH}"

    local cmake_gen=()
    if command -v ninja >/dev/null 2>&1; then
        cmake_gen=(-G Ninja)
    fi

    run cmake -S "${src}" -B "${build}" \
        "${cmake_gen[@]}" \
        -DCMAKE_BUILD_TYPE=RelWithDebInfo \
        -DCMAKE_INSTALL_PREFIX="${PREFIX}"
    run cmake --build "${build}" --parallel
    run_install_cmd cmake --install "${build}"
}

refresh_desktop_caches() {
    local schemas_dir="${PREFIX}/share/glib-2.0/schemas"
    local apps_dir="${PREFIX}/share/applications"
    local icons_dir="${PREFIX}/share/icons/hicolor"

    log "Refreshing desktop, icon, and GSettings caches under ${PREFIX}..."
    if [[ -d "${schemas_dir}" || "${DRY_RUN}" == true ]] && command -v glib-compile-schemas >/dev/null 2>&1; then
        run_install_cmd glib-compile-schemas "${schemas_dir}" || true
    fi
    if [[ -d "${apps_dir}" || "${DRY_RUN}" == true ]] && command -v update-desktop-database >/dev/null 2>&1; then
        run_install_cmd update-desktop-database "${apps_dir}" || true
    fi
    if [[ -d "${icons_dir}" || "${DRY_RUN}" == true ]]; then
        if command -v gtk-update-icon-cache >/dev/null 2>&1; then
            run_install_cmd gtk-update-icon-cache -f -t "${icons_dir}" || true
        elif command -v gtk4-update-icon-cache >/dev/null 2>&1; then
            run_install_cmd gtk4-update-icon-cache -f -t "${icons_dir}" || true
        fi
    fi
}

print_summary() {
    local bin_dir="${PREFIX}/bin"
    if [[ ":${PATH}:" != *":${bin_dir}:"* ]]; then
        warn "${bin_dir} is not currently on your PATH."
        warn "Add this line to your shell profile (~/.bashrc or ~/.zshrc):"
        warn "  export PATH=\"${bin_dir}:\$PATH\""
    fi

    printf '\n'
    log "NEON companion apps installation complete!"
    printf '  - Prefix:          %s\n' "${PREFIX}"
    printf '  - Source dir:      %s\n' "${SRC_DIR}"
    if [[ "${INSTALL_FILES}" == true ]]; then
        printf '  - NEON Files:      %s/nautilus (org.gnome.Nautilus.desktop)\n' "${bin_dir}"
    fi
    if [[ "${INSTALL_MUSIC}" == true ]]; then
        printf '  - NEON Music:      %s/rhythmbox (org.gnome.Rhythmbox3.desktop)\n' "${bin_dir}"
    fi
    if [[ "${INSTALL_VIDEO}" == true ]]; then
        printf '  - NEON Video:      %s/haruna (org.kde.haruna.desktop)\n' "${bin_dir}"
    fi
}

main() {
    parse_args "$@"

    if [[ "$(uname -s)" != "Linux" ]]; then
        err "NEON companion apps require Linux."
        exit 1
    fi

    if [[ -z "${SRC_DIR}" ]]; then
        SRC_DIR="$(detect_default_src_dir)"
    fi

    if [[ "${ASSUME_YES}" == false && ! -t 0 && "${SKIP_DEPS}" == false ]]; then
        warn "Non-interactive stdin detected; enabling --yes for package installation."
        ASSUME_YES=true
    fi

    log "Installing NEON companion apps into ${PREFIX} (sources: ${SRC_DIR})..."
    install_system_deps

    if [[ "${INSTALL_FILES}" == true ]]; then
        build_install_neon_files
    fi
    if [[ "${INSTALL_MUSIC}" == true ]]; then
        build_install_neon_music
    fi
    if [[ "${INSTALL_VIDEO}" == true ]]; then
        build_install_neon_video
    fi

    refresh_desktop_caches
    print_summary
}

main "$@"
