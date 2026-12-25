# NEON DE — Installation Guide

This guide covers installing, verifying, updating, and uninstalling **NEON DE** on Linux without modifying existing desktop environments (GNOME, KDE, Hyprland, etc.) or display-manager defaults.

---

## Quick Start (Automated Installer)

Run the one-command automated installer on Debian/Ubuntu, Fedora, or Arch Linux. It installs build/runtime dependencies, ensures Rust 1.85+ via `rustup`, clones (or updates) this repository, builds and installs **NEON DE** along with **NEON Files**, **NEON Music**, and **NEON Video**, and runs diagnostics:

```bash
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash
```

Or preview every action first without making changes:

```bash
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash -s -- --dry-run
```

Run it as your regular user (not with `sudo`); it prompts for `sudo` only for package installation and system paths. Common flags: `--user`, `--prefix <dir>`, `--dir <path>`, `--debug`, `--no-apps`, `--with-sddm`, `--skip-deps`, `--no-optional`, `--no-pull`, `-y/--yes`, `--dry-run`.

Add the macOS-style SDDM login theme too (companion apps are already included by default), or pass `--no-apps` for the desktop shell/compositor only:

```bash
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash -s -- --with-sddm
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash -s -- --no-apps
```

If you prefer manual control step by step, follow the manual guide below.

---

## Requirements

- **OS**: Linux with Wayland and DRM/KMS (`/dev/dri/card*`) support for bare-metal login, or an existing X11/Wayland desktop for nested mode.
- **Rust**: **1.85+** (workspace uses Rust `edition = "2024"`, see [Cargo.toml](../Cargo.toml) and [rust-toolchain.toml](../rust-toolchain.toml)). If your distro ships an older `rustc`, install via [rustup](https://rustup.rs/) instead of `apt`.
- **Disk & Memory**: Enough space for a full Rust workspace release build (16 crates, GTK4 + Smithay).

---

## 1. Install Dependencies (Debian / Ubuntu)

### Build Dependencies (Required)

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential \
  git \
  pkg-config \
  libwayland-dev \
  libxkbcommon-dev \
  libudev-dev \
  libinput-dev \
  libseat-dev \
  libgbm-dev \
  libdrm-dev \
  libegl-dev \
  libgles-dev \
  libpixman-1-dev \
  libgtk-4-dev \
  libgtk4-layer-shell-dev \
  libadwaita-1-dev
```

Install Rust (skip if you already have `rustc` 1.85+ via `rustup`):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

### Runtime Dependencies (Recommended)

NEON DE works with core Wayland/X11 and integrates with standard Linux services when installed:

```bash
sudo apt-get install -y \
  xwayland \
  dbus \
  network-manager \
  pipewire \
  wireplumber \
  bluez \
  xdg-desktop-portal \
  xdg-desktop-portal-gtk \
  xdg-desktop-portal-wlr \
  wl-clipboard \
  brightnessctl
```

Optional tools used by media preview, Quick Look, recording, OCR, printing preferences, firewall, and file/archive helpers:

```bash
sudo apt-get install -y \
  ffmpeg \
  poppler-utils \
  tesseract-ocr \
  wf-recorder \
  unzip \
  p7zip-full \
  nautilus \
  cups-client \
  ufw
```

> **Note**: Package names vary on Arch, Fedora, or other distributions; install the matching `-devel` / development headers for Wayland, `xkbcommon`, `udev`, `libinput`, `libseat`, `gbm`, `drm`, `egl`, `gles`, `pixman`, `gtk4`, `gtk4-layer-shell`, and `libadwaita`.

---

## 2. Clone the Repository

```bash
git clone https://github.com/satyajitkalita875-rgb/neon-de.git
cd neon-de
```

---

## 3. Install NEON DE

Choose **one** of the three options below.

### Option A: System-Wide Install (Recommended for Login Manager / Bare-Metal)

Adds **NEON DE** and **NEON DE (Safe Mode)** to GDM/SDDM alongside your existing desktops:

```bash
./scripts/install.sh
```

By default, this builds the workspace in `--release` mode and installs:

- **Binaries** (`/usr/local/bin/`): `neon-compositor`, `neon-shell`, `neon-settings`, `neon-lockscreen`, `neon-session`, `neon-mcp`, `neon-screencast-picker`
- **Wayland sessions** (`/usr/share/wayland-sessions/`): `neon-de.desktop`, `neon-de-safe.desktop`
- **App launchers** (`/usr/share/applications/`): `org.neonde.settings.desktop`, `neon-de-nested.desktop`
- **XDG portal config**: `/usr/share/xdg-desktop-portal/neon-de-portals.conf`, `/usr/share/xdg-desktop-portal/portals/neon-files.portal`, and `/etc/xdg/xdg-desktop-portal-wlr/config` (written only if absent or already referencing `neon-screencast-picker`)
- **systemd user units** (`/usr/lib/systemd/user/`): `neon-session.target`, `neon-shell.service`

Custom prefix or debug build flags:

```bash
./scripts/install.sh --prefix /opt/neon-de
./scripts/install.sh --debug
```

### Option B: User-Only Install (No `sudo` Required)

Installs strictly under `~/.local` (plus user systemd and portal configs under `~/.config` and `~/.local/share`):

```bash
./scripts/install.sh --user
```

Ensure `~/.local/bin` is on your `PATH`. Because display managers only read `/usr/share/wayland-sessions/`, use Option A if you want **NEON DE** to appear in GDM/SDDM.

### Option C: Try Nested Without Installing

Run NEON DE safely inside a window on your current X11 or Wayland desktop:

```bash
./scripts/run-nested.sh
```

`run-nested.sh` builds `neon-compositor`, `neon-shell`, `neon-lockscreen`, and `neon-settings` in debug mode and launches a nested session (auto-spawning `weston-terminal`, `alacritty`, `kitty`, or `foot` if installed; override with `NEON_TERMINAL=<cmd>`).

### Companion NEON Apps (Files, Music, Video)

NEON DE's three custom companion apps live in dedicated repositories on branch `neon-main` and are installed **by default** by `./scripts/auto-install.sh` and `./scripts/install.sh` (pass `--no-apps` to skip them; `--with-apps` is also accepted as an alias):

- **[NEON Files](https://github.com/satyajitkalita875-rgb/neon-files)** — macOS/Finder-styled fork of GNOME Files (Nautilus 50) with Quick Look
- **[NEON Music](https://github.com/satyajitkalita875-rgb/rhythmbox)** — Apple Music-inspired fork of Rhythmbox with synced lyrics and draggable Now Playing sheet
- **[NEON Video](https://github.com/satyajitkalita875-rgb/haruna)** — minimal macOS/NEON-styled fork of Haruna with VectorCraft NEON Video icon

You can also install or update them separately via `scripts/install-apps.sh`:

```bash
# Install all three apps (system-wide under /usr/local)
./scripts/install-apps.sh

# Install selected apps under ~/.local (no sudo for app files)
./scripts/install-apps.sh --user --files --music --video

# Preview every step without making changes
./scripts/install-apps.sh --dry-run
```

`install-apps.sh` installs distribution build/runtime dependencies (`apt-get`, `dnf`, or `pacman`), auto-detects sibling checkouts if present (otherwise clones into `~/.local/src`), builds with Meson/Ninja or CMake, and refreshes GSettings, desktop entry, and icon caches.

### Optional: macOS-Style SDDM Login Theme

Pass `--with-sddm` to `./scripts/auto-install.sh` or `./scripts/install.sh`, or install/preview the theme separately:

```bash
# Preview without root (requires sddm-greeter-qt6)
./scripts/install-sddm.sh --preview

# Install & activate (optional custom wallpaper / 24-hour clock)
./scripts/install-sddm.sh
./scripts/install-sddm.sh --wallpaper ~/Pictures/lock.jpg --clock-24h

# Revert to your previous SDDM configuration
./scripts/install-sddm.sh --uninstall
```

---

## 4. Verify & Launch

1. Check installation health and system service detection:

   ```bash
   neon-session --diagnostics
   ```

2. Test a nested session from your current desktop:

   ```bash
   neon-session --nested
   ```

3. For a full bare-metal session (Option A), **log out**, select **NEON DE** in your login manager (GDM/SDDM), and log in. If you need a minimal recovery session with blur, shadows, and animations disabled, pick **NEON DE (Safe Mode)**.

Session logs are written to `~/.local/state/neon-de/session.log`. See [Keybindings & Gestures](KEYBINDINGS.md) for shortcuts.

---

## 5. Updating an Existing Install

```bash
cd neon-de
git pull
./scripts/install.sh
```

Log out and log back in so the running `neon-compositor` and `neon-shell` reload the new binaries.

> **Tip**: Run `sudo install` commands in the foreground (do **not** append `&` to a `sudo ... && ...` chain), otherwise `sudo` gets suspended while waiting for your password.

---

## 6. Uninstalling

```bash
# System-wide install
./scripts/uninstall.sh

# Or user-only install
./scripts/uninstall.sh --user
```

`uninstall.sh` removes all installed binaries (including `neon-mcp` and `neon-screencast-picker`), session entries, launchers, portal configs (removing `xdg-desktop-portal-wlr/config` only if it references `neon-screencast-picker`), and systemd user units, while preserving other desktop environments and your configuration in `~/.config/neon-de/`.

---

## 7. Troubleshooting

- **`edition2024` / Rust version error**: Check `rustc --version` and update to **1.85+** via `rustup update stable`.
- **X11 apps (e.g. DaVinci Resolve, older Electron/Qt apps) won't launch**: Ensure `xwayland` is installed and available on `PATH`.
- **Black screen or GPU/driver issues**: Try **NEON DE (Safe Mode)** from the login manager, or test nested mode with software rendering:
  ```bash
  LIBGL_ALWAYS_SOFTWARE=1 cargo run -p neon-compositor -- --command weston-terminal
  ```
- **NEON DE doesn't appear in GDM/SDDM**: `--user` does not write to `/usr/share/wayland-sessions/`. Run `./scripts/install.sh` (system-wide) instead.
- **Need more detail?** Check `~/.local/state/neon-de/session.log` and run `neon-session --diagnostics`.

---

## Related Docs

- [Keybindings & Gestures](KEYBINDINGS.md)
- [Build Instructions](BUILD_INSTRUCTIONS.md)
- [Testing Guide](TESTING_GUIDE.md)
- [Production Readiness & Packaging](PRODUCTION_AND_PACKAGING.md)
