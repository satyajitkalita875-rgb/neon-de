# NEON DE — Installation Guide

This guide covers installing, verifying, updating, and uninstalling **NEON DE** on Linux without modifying existing desktop environments (GNOME, KDE, Hyprland, etc.) or display-manager defaults.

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

Optional tools used by media preview, Quick Look, recording, OCR, and file/archive helpers:

```bash
sudo apt-get install -y \
  ffmpeg \
  poppler-utils \
  tesseract-ocr \
  wf-recorder \
  unzip \
  p7zip-full \
  nautilus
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

- **Binaries** (`/usr/local/bin/`): `neon-compositor`, `neon-shell`, `neon-settings`, `neon-lockscreen`, `neon-session`, `neon-mcp`
- **Wayland sessions** (`/usr/share/wayland-sessions/`): `neon-de.desktop`, `neon-de-safe.desktop`
- **App launchers** (`/usr/share/applications/`): `org.neonde.settings.desktop`, `neon-de-nested.desktop`
- **XDG portal config**: `/usr/share/xdg-desktop-portal/neon-de-portals.conf` and `/usr/share/xdg-desktop-portal/portals/neon-files.portal`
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

---

## 4. Optional: Install the Screencast Picker

`scripts/install.sh` does not currently install `neon-screencast-picker` or `xdg-desktop-portal-wlr.conf`. If you want NEON DE's custom screen-sharing chooser with `xdg-desktop-portal-wlr`, install it after building:

```bash
sudo install -m 0755 target/release/neon-screencast-picker /usr/local/bin/neon-screencast-picker
sudo install -d /etc/xdg/xdg-desktop-portal-wlr
sudo install -m 0644 data/xdg-desktop-portal/xdg-desktop-portal-wlr.conf /etc/xdg/xdg-desktop-portal-wlr/config
```

*(Adjust the path in `data/xdg-desktop-portal/xdg-desktop-portal-wlr.conf` if you installed to a custom `--prefix`.)*

---

## 5. Verify & Launch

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

## 6. Updating an Existing Install

```bash
cd neon-de
git pull
./scripts/install.sh
```

Log out and log back in so the running `neon-compositor` and `neon-shell` reload the new binaries.

> **Tip**: Run `sudo install` commands in the foreground (do **not** append `&` to a `sudo ... && ...` chain), otherwise `sudo` gets suspended while waiting for your password.

---

## 7. Uninstalling

```bash
# System-wide install
./scripts/uninstall.sh

# Or user-only install
./scripts/uninstall.sh --user
```

`uninstall.sh` preserves other desktop environments and your configuration in `~/.config/neon-de/`. It currently does not remove `neon-mcp`, `neon-screencast-picker`, `neon-files.portal`, or user portal symlinks under `~/.local/share/xdg-desktop-portal/portals/`—delete those manually if desired:

```bash
sudo rm -f /usr/local/bin/neon-mcp /usr/local/bin/neon-screencast-picker \
  /usr/share/xdg-desktop-portal/portals/neon-files.portal
```

---

## 8. Troubleshooting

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
