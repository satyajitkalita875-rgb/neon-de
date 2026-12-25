# NEON DE

**NEON DE** is an independent, next-generation Linux desktop environment built in **Rust** with **Smithay** and **Wayland**.

> **Project Status**: **Milestone 8 (Production Readiness — All 8 Milestones Complete)** — Full independent Wayland Desktop Environment across 16 modular Rust crates (`neon-compositor` with both nested `winit` and bare-metal `DRM/KMS + libseat + libinput` backends, `neon-session` crash-recovery supervisor, `neon-shell` GTK4 Top Panel/System Tray/Control Center/Toasts/Dock/Overview, `neon-settings` macOS-inspired GTK4 Settings App, `neon-lockscreen`, `neon-screencast-picker`, `neon-mcp`, `neon-system`, `neon-config`, `neon-output`, `neon-ipc`, `neon-renderer`, `neon-scene`, `neon-effects`, `neon-window-manager`, `neon-workspaces`). Ready for nested testing or system installation via `./scripts/install.sh`.

## Vision

NEON DE combines:

- GNOME-inspired spatial workflow and clean visual aesthetics
- macOS-inspired settings clarity and polish
- KDE-grade configurability without visual clutter
- GPU-accelerated Wayland compositing written in Rust on top of Smithay

NEON DE is **not** a desktop theme, GNOME extension, KDE customization, or wrapper around another compositor.

## Architecture Overview

NEON DE separates responsibilities cleanly across processes and modules:

- **`neon-compositor`**: Custom Wayland display server (`winit` nested + bare-metal `DRM/KMS`), window lifecycle, XWayland, input routing, focus management, output handling, and GPU rendering via Smithay.
- **`neon-shell`**: GTK4 desktop shell (top panel, Dynamic Island, dock, overview, Spotlight, Quick Settings, Notification Center, Quick Look).
- **`neon-settings`**: GTK4 macOS-inspired settings application communicating over typed IPC.
- **`neon-session`**: Session supervisor with automatic `neon-shell` crash recovery, `--safe-mode`, and `--diagnostics`.
- **`neon-ipc` / `neon-config`**: Versioned Unix socket IPC and centralized XDG configuration.

See [docs/SYSTEM_ARCHITECTURE.md](docs/SYSTEM_ARCHITECTURE.md) for the complete architecture.

## Installation

Run the automated installer (installs dependencies, ensures Rust 1.85+, clones/updates, builds and installs NEON DE **plus NEON Files, NEON Music, and NEON Video**, and runs diagnostics):

```bash
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash
```

Or from a local checkout:

```bash
git clone https://github.com/satyajitkalita875-rgb/neon-de.git
cd neon-de
./scripts/auto-install.sh
```

See the full **[Installation Guide](docs/INSTALL.md)** for flags (`--user`, `--no-apps`, `--with-sddm`, `--dry-run`, `--skip-deps`, `--no-optional`, `--debug`), manual setup, updating, uninstalling, and troubleshooting.

## Companion NEON Apps

NEON DE includes three custom-styled companion apps installed by default by both `./scripts/auto-install.sh` and `./scripts/install.sh` (pass `--no-apps` to skip them, or manage them individually with `./scripts/install-apps.sh`):

- **[NEON Files](https://github.com/satyajitkalita875-rgb/neon-files)** (`neon-main`) — Finder-inspired fork of GNOME Files (Nautilus 50) with integrated Quick Look.
- **[NEON Music](https://github.com/satyajitkalita875-rgb/rhythmbox)** (`neon-main`) — Apple Music-inspired fork of Rhythmbox with draggable Now Playing sheet and synced lyrics.
- **[NEON Video](https://github.com/satyajitkalita875-rgb/haruna)** (`neon-main`) — Minimal macOS/NEON-styled fork of Haruna with custom VectorCraft branding.

```bash
# Install NEON DE without the companion apps
curl -fsSL https://raw.githubusercontent.com/satyajitkalita875-rgb/neon-de/main/scripts/auto-install.sh | bash -s -- --no-apps

# Or install/update all (or individual) apps from a local checkout
./scripts/install-apps.sh
./scripts/install-apps.sh --files --music --user
```

## Quick Start (Nested Development Session)

Try NEON DE safely inside a nested window on your existing X11 or Wayland session — it never modifies your host session or login manager.

```bash
# Build and launch nested compositor + GTK4 shell (+ terminal if available)
./scripts/run-nested.sh

# Or run compositor-only with a custom client command
cargo run -p neon-compositor -- --command weston-terminal
```

## Documentation

- [Installation Guide](docs/INSTALL.md)
- [Keybindings & Gestures](docs/KEYBINDINGS.md)
- [System Architecture](docs/SYSTEM_ARCHITECTURE.md)
- [Development Roadmap](docs/DEVELOPMENT_ROADMAP.md)
- [Wayland Protocols](docs/WAYLAND_PROTOCOLS.md)
- [Rendering Design](docs/RENDERING_DESIGN.md)
- [Window Manager Design](docs/WINDOW_MANAGER_DESIGN.md)
- [IPC Specification](docs/IPC_SPECIFICATION.md)
- [Configuration Specification](docs/CONFIGURATION_SPECIFICATION.md)
- [Linux System Integration](docs/SYSTEM_INTEGRATION.md)
- [Production Readiness & Packaging](docs/PRODUCTION_AND_PACKAGING.md)
- [Security Model](docs/SECURITY_MODEL.md)
- [Build Instructions](docs/BUILD_INSTRUCTIONS.md)
- [Testing Guide](docs/TESTING_GUIDE.md)
- [Contributing](docs/CONTRIBUTING.md)
