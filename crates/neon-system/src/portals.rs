//! XDG Desktop Portal discovery and NEON DE portal configuration support.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};
use zbus::blocking::Connection;

use crate::notifications::bus_name_has_owner;

pub const PORTAL_DESKTOP_BUS: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_DOCUMENTS_BUS: &str = "org.freedesktop.portal.Documents";

/// Runtime status of XDG Desktop Portals in the current Linux session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PortalStatus {
    pub desktop_portal_running: bool,
    pub documents_portal_running: bool,
    pub current_desktop: String,
    pub installed_backends: Vec<String>,
}

/// Queries live XDG Desktop Portal bus availability and installed `.portal` backends.
pub fn query_portal_status() -> PortalStatus {
    let (desktop_portal_running, documents_portal_running) = match Connection::session() {
        Ok(conn) => (
            bus_name_has_owner(&conn, PORTAL_DESKTOP_BUS),
            bus_name_has_owner(&conn, PORTAL_DOCUMENTS_BUS),
        ),
        Err(_) => (false, false),
    };

    let current_desktop =
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "NEON-DE".to_string());
    let mut installed_backends =
        discover_portal_backends(Path::new("/usr/share/xdg-desktop-portal/portals"));
    if let Some(user_dir) = user_portal_backends_dir() {
        for backend in discover_portal_backends(&user_dir) {
            if !installed_backends.contains(&backend) {
                installed_backends.push(backend);
            }
        }
        installed_backends.sort();
    }

    PortalStatus {
        desktop_portal_running,
        documents_portal_running,
        current_desktop,
        installed_backends,
    }
}

/// Returns the canonical `neon-de-portals.conf` contents for standalone NEON DE sessions.
pub fn neon_portal_config_template() -> &'static str {
    "[preferred]\n\
     default=gtk\n\
     org.freedesktop.impl.portal.ScreenCast=wlr\n\
     org.freedesktop.impl.portal.Screenshot=wlr\n\
     org.freedesktop.impl.portal.Secret=gnome-keyring\n\
     org.freedesktop.impl.portal.FileChooser=neon-files;gtk\n\
     org.freedesktop.impl.portal.Settings=gtk\n"
}

/// Returns the XDG Desktop Portal `.portal` descriptor exposing NEON Files
/// (`org.gnome.Nautilus`) as the native `org.freedesktop.impl.portal.FileChooser` backend.
pub fn neon_files_portal_descriptor() -> &'static str {
    "[portal]\n\
     DBusName=org.gnome.Nautilus\n\
     Interfaces=org.freedesktop.impl.portal.FileChooser;\n\
     UseIn=NEON-DE;GNOME;\n"
}

/// Resolves the preferred `org.freedesktop.impl.portal.FileChooser` backend list
/// for a chosen default file manager `.desktop` ID.
pub fn file_chooser_portal_for_desktop_id(desktop_id: &str) -> &'static str {
    let lower = desktop_id.trim().to_ascii_lowercase();
    if lower.contains("dolphin") {
        "kde;neon-files;gtk"
    } else {
        "neon-files;gtk"
    }
}

/// Builds a `neon-de-portals.conf` document using `file_chooser` as the preferred
/// `org.freedesktop.impl.portal.FileChooser` implementation list.
pub fn render_neon_portal_config(file_chooser: &str) -> String {
    let fc = if file_chooser.trim().is_empty() {
        "neon-files;gtk"
    } else {
        file_chooser.trim()
    };
    format!(
        "[preferred]\n\
         default=gtk\n\
         org.freedesktop.impl.portal.ScreenCast=wlr\n\
         org.freedesktop.impl.portal.Screenshot=wlr\n\
         org.freedesktop.impl.portal.Secret=gnome-keyring\n\
         org.freedesktop.impl.portal.FileChooser={fc}\n\
         org.freedesktop.impl.portal.Settings=gtk\n"
    )
}

/// Ensures NEON Files (`neon-files.portal`) is discoverable by `xdg-desktop-portal`
/// and that `~/.config/xdg-desktop-portal/neon-de-portals.conf` routes
/// `org.freedesktop.impl.portal.FileChooser` to NEON Files (falling back to `gtk`).
///
/// Safe to call on session startup or when updating the default File Manager in Settings.
/// Returns `true` if any portal config or systemd drop-in was updated.
pub fn sync_file_chooser_portal(desktop_id: Option<&str>, restart_portal: bool) -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return false;
    }
    let Some(config_home) = xdg_config_home() else {
        return false;
    };
    let Some(user_portals_dir) = user_portal_backends_dir() else {
        return false;
    };

    let mut changed = false;

    // 1. Ensure user-local portal backend registry contains `neon-files.portal` plus
    //    symlinks to all system `.portal` descriptors so `wlr`, `gtk`, `gnome-keyring`, etc.
    //    remain visible when `XDG_DESKTOP_PORTAL_DIR` points at the user directory.
    if fs::create_dir_all(&user_portals_dir).is_ok() {
        let neon_portal_path = user_portals_dir.join("neon-files.portal");
        let want_portal = neon_files_portal_descriptor();
        if fs::read_to_string(&neon_portal_path).ok().as_deref() != Some(want_portal)
            && write_file_atomic(&neon_portal_path, want_portal).is_ok()
        {
            changed = true;
        }

        let sys_portals = Path::new("/usr/share/xdg-desktop-portal/portals");
        if let Ok(entries) = fs::read_dir(sys_portals) {
            for entry in entries.flatten() {
                let src = entry.path();
                if src.extension().and_then(|s| s.to_str()) != Some("portal") {
                    continue;
                }
                let Some(name) = src.file_name() else {
                    continue;
                };
                if name == "neon-files.portal" {
                    continue;
                }
                let dst = user_portals_dir.join(name);
                if !dst.exists() && fs::symlink_metadata(&dst).is_err() {
                    #[cfg(unix)]
                    if std::os::unix::fs::symlink(&src, &dst).is_ok() {
                        changed = true;
                    }
                }
            }
        }
    }

    // 2. If `neon-files.portal` is not installed system-wide yet, install a systemd user
    //    drop-in for `xdg-desktop-portal.service` pointing `XDG_DESKTOP_PORTAL_DIR` at
    //    `~/.local/share/xdg-desktop-portal/portals` so it takes effect without sudo.
    let sys_neon_portal = Path::new("/usr/share/xdg-desktop-portal/portals/neon-files.portal");
    let dropin_dir = config_home.join("systemd/user/xdg-desktop-portal.service.d");
    let dropin_path = dropin_dir.join("10-neon-portals.conf");
    let mut daemon_reload_needed = false;
    if !sys_neon_portal.is_file() {
        let dropin_body = "[Service]\nEnvironment=XDG_DESKTOP_PORTAL_DIR=%h/.local/share/xdg-desktop-portal/portals\n";
        if fs::read_to_string(&dropin_path).ok().as_deref() != Some(dropin_body)
            && write_file_atomic(&dropin_path, dropin_body).is_ok()
        {
            changed = true;
            daemon_reload_needed = true;
        }
    } else if dropin_path.is_file() && fs::remove_file(&dropin_path).is_ok() {
        changed = true;
        daemon_reload_needed = true;
    }

    // 3. Write `~/.config/xdg-desktop-portal/neon-de-portals.conf` with the chosen backend,
    //    and mirror a symlink inside `~/.local/share/xdg-desktop-portal/portals/` so
    //    `xdg-desktop-portal` also finds it when `XDG_DESKTOP_PORTAL_DIR` is active.
    let fc_backend = desktop_id
        .map(file_chooser_portal_for_desktop_id)
        .unwrap_or("neon-files;gtk");
    let conf_path = config_home.join("xdg-desktop-portal/neon-de-portals.conf");
    let want_conf = render_neon_portal_config(fc_backend);
    if fs::read_to_string(&conf_path).ok().as_deref() != Some(want_conf.as_str())
        && write_file_atomic(&conf_path, &want_conf).is_ok()
    {
        changed = true;
    }
    #[cfg(unix)]
    {
        let portal_conf_link = user_portals_dir.join("neon-de-portals.conf");
        if fs::symlink_metadata(&portal_conf_link).is_err()
            && std::os::unix::fs::symlink(&conf_path, &portal_conf_link).is_ok()
        {
            changed = true;
        }
    }

    if daemon_reload_needed {
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
    }
    if restart_portal && changed {
        let _ = Command::new("systemctl")
            .args(["--user", "restart", "xdg-desktop-portal.service"])
            .status();
    }
    changed
}

fn user_portal_backends_dir() -> Option<PathBuf> {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        return Some(PathBuf::from(data_home).join("xdg-desktop-portal/portals"));
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/share/xdg-desktop-portal/portals"))
}

/// Propagates NEON DE's Light/Dark theme live to all third-party Wayland & X11 apps
/// (Chrome, Electron/Antigravity, Firefox, GTK3/GTK4/libadwaita, and Qt6) by updating:
/// 1. `gsettings org.gnome.desktop.interface color-scheme` (`prefer-light` / `prefer-dark`),
///    which immediately causes `xdg-desktop-portal-gtk` to emit
///    `org.freedesktop.portal.Settings.SettingChanged("org.freedesktop.appearance", "color-scheme")`
/// 2. `gsettings org.gnome.desktop.interface gtk-theme` & `icon-theme`
/// 3. `~/.config/gtk-3.0/settings.ini` and `~/.config/gtk-4.0/settings.ini`
pub fn sync_system_color_scheme(is_light: bool) {
    sync_system_color_scheme_with_icon(is_light, None);
}

/// Propagates Light/Dark mode live while respecting the user's configured `icon_theme`.
pub fn sync_system_color_scheme_with_icon(is_light: bool, configured_icon_theme: Option<&str>) {
    // Avoid mutating the host session when running in isolated headless/nested tests without D-Bus.
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }

    let scheme = if is_light {
        "prefer-light"
    } else {
        "prefer-dark"
    };
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "color-scheme", scheme])
        .status();

    let gtk_theme = resolve_gtk_theme_for_mode(is_light);
    if let Some(ref theme) = gtk_theme {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "gtk-theme", theme])
            .status();
    }

    let icon_theme = Some(resolve_effective_icon_theme(configured_icon_theme, is_light));
    if let Some(ref icon) = icon_theme {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "icon-theme", icon])
            .status();
    }

    if let Some(config_home) = xdg_config_home() {
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            let path = config_home.join(sub);
            let _ = update_gtk_settings_ini(
                &path,
                is_light,
                gtk_theme.as_deref(),
                icon_theme.as_deref(),
            );
        }
    }
    sync_system_font_antialiasing();
}

/// Resolves the concrete XDG icon theme name from a user's configured `icon_theme` and theme mode.
///
/// Honors explicit user choices verbatim (e.g. `Papirus`, `Papirus-Dark`, `Adwaita`, `breeze`,
/// `WhiteSur-dark`, `WhiteSur-light`), only selecting the matching `-light`/`-dark` sibling when
/// the base `WhiteSur` family (or empty default) is configured.
pub fn resolve_effective_icon_theme(configured: Option<&str>, is_light: bool) -> String {
    let raw = configured.map(str::trim).unwrap_or("");
    if !raw.is_empty() && !raw.eq_ignore_ascii_case("WhiteSur") {
        return raw.to_string();
    }
    if let Some(auto_ws) = resolve_icon_theme_for_mode(is_light) {
        return auto_ws;
    }
    if !raw.is_empty() {
        raw.to_string()
    } else {
        "Adwaita".to_string()
    }
}

/// Propagates a user-selected icon theme live to `gsettings` and GTK 3 / GTK 4 `settings.ini`.
pub fn sync_system_icon_theme(icon_theme: &str) {
    let icon = icon_theme.trim();
    if icon.is_empty() || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "icon-theme", icon])
        .status();
    if let Some(config_home) = xdg_config_home() {
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            let path = config_home.join(sub);
            let _ = update_gtk_ini_pairs(&path, &[("gtk-icon-theme-name", icon)]);
        }
    }
}

/// Propagates a user-selected XCursor theme and pixel size live across `gsettings`, GTK 3 / GTK 4
/// `settings.ini`, and `~/.icons/default/index.theme` + `~/.local/share/icons/default/index.theme`
/// so GTK, Qt, Electron/Chromium, Firefox, and XWayland applications stay synchronized.
pub fn sync_system_cursor_theme(cursor_theme: &str, cursor_size: u32) {
    let theme = cursor_theme.trim();
    if theme.is_empty() || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let size = cursor_size.clamp(16, 48);
    let size_str = size.to_string();
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "cursor-theme", theme])
        .status();
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "cursor-size", &size_str])
        .status();

    if let Some(config_home) = xdg_config_home() {
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            let path = config_home.join(sub);
            let _ = update_gtk_ini_pairs(
                &path,
                &[
                    ("gtk-cursor-theme-name", theme),
                    ("gtk-cursor-theme-size", &size_str),
                ],
            );
        }
    }

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let index_body = format!(
            "[Icon Theme]\nName=Default\nComment=NEON DE Default Cursor Theme\nInherits={theme}\n"
        );
        for rel in [".icons/default/index.theme", ".local/share/icons/default/index.theme"] {
            let path = home.join(rel);
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&path, &index_body);
        }
    }

    // Keep D-Bus & systemd user activation environment updated so newly spawned Wayland/portal
    // applications inherit the active XCursor theme and size immediately without relogin.
    let _ = Command::new("dbus-update-activation-environment")
        .args([
            "--systemd",
            &format!("XCURSOR_THEME={theme}"),
            &format!("XCURSOR_SIZE={size_str}"),
        ])
        .status();

    // Update XWayland Xresources (`Xcursor.theme` / `Xcursor.size`) when an X11 display is active.
    if std::env::var_os("DISPLAY").is_some()
        && let Ok(mut child) = Command::new("xrdb")
            .arg("-merge")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = write!(stdin, "Xcursor.theme: {theme}\nXcursor.size: {size_str}\n");
        }
        let _ = child.wait();
    }
}

const NEON_GTK_MENU_MARKER_START: &str = "/* === NEON DE: Cohesive macOS Right-Click Context Menus";

/// Synchronizes cohesive macOS frosted right-click context menu CSS into GTK 3 & GTK 4 user
/// stylesheets (`~/.config/gtk-3.0/gtk.css` and `~/.config/gtk-4.0/gtk.css`) so third-party GTK
/// apps (Nautilus, Files, Text Editor, etc.) match NEON DE's light/dark accent menu aesthetic.
pub fn sync_gtk_context_menu_css(is_light: bool, accent_hex: &str) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let Some(config_home) = xdg_config_home() else {
        return;
    };
    for (sub, is_gtk4) in [("gtk-3.0/gtk.css", false), ("gtk-4.0/gtk.css", true)] {
        let path = config_home.join(sub);
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let updated = update_gtk_context_menu_css_text(&existing, is_light, accent_hex, is_gtk4);
        if updated != existing {
            let _ = write_file_atomic(&path, &updated);
        }
    }
}

/// Pure-string helper that updates the NEON DE macOS context menu CSS block inside `gtk.css`
/// while preserving any user rules (such as traffic-light window controls) above it.
pub fn update_gtk_context_menu_css_text(
    existing: &str,
    is_light: bool,
    accent_hex: &str,
    is_gtk4: bool,
) -> String {
    let accent = if accent_hex.starts_with('#') && accent_hex.len() == 7 {
        accent_hex
    } else {
        "#0A84FF"
    };

    // Strip any previously managed NEON DE context menu block at or after the marker.
    let mut prefix = if let Some(idx) = existing.find(NEON_GTK_MENU_MARKER_START) {
        existing[..idx].trim_end().to_string()
    } else {
        existing.trim_end().to_string()
    };

    // Remove legacy dark-only Quickshell popover color overrides that force dark popovers in Light mode.
    if prefix.contains("Auto-generated by matugen for Quickshell") {
        let kept: Vec<&str> = prefix
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("@define-color popover_bg_color")
                    && !t.starts_with("@define-color popover_fg_color")
            })
            .collect();
        prefix = kept.join("\n").trim_end().to_string();
    }

    let (menu_bg, menu_fg, menu_border, menu_sep, menu_shadow, inner_hl) = if is_light {
        (
            "rgba(246, 246, 248, 0.90)",
            "#14161B",
            "rgba(0, 0, 0, 0.12)",
            "rgba(0, 0, 0, 0.10)",
            "0 2px 6px rgba(0, 0, 0, 0.07), 0 1px 2px rgba(0, 0, 0, 0.04)",
            "rgba(255, 255, 255, 0.72)",
        )
    } else {
        (
            "rgba(38, 39, 44, 0.90)",
            "#F4F6FA",
            "rgba(255, 255, 255, 0.16)",
            "rgba(255, 255, 255, 0.12)",
            "0 2px 8px rgba(0, 0, 0, 0.16), 0 1px 2px rgba(0, 0, 0, 0.10)",
            "rgba(255, 255, 255, 0.09)",
        )
    };

    let win_rim = if is_light {
        "rgba(0, 0, 0, 0.07)"
    } else {
        "rgba(255, 255, 255, 0.08)"
    };

    let block = if is_gtk4 {
        format!(
            r#"/* === NEON DE: Cohesive macOS Right-Click Context Menus (GTK4 / Libadwaita) === */
window.csd,
window.csd:backdrop {{
    box-shadow: 0 0 0 1px {win_rim};
}}

popover.menu > contents {{
    background-color: {menu_bg};
    color: {menu_fg};
    border-radius: 10px;
    padding: 5px;
    border: 1px solid {menu_border};
    box-shadow: {menu_shadow}, inset 0 1px 0 {inner_hl};
}}

popover.menu modelbutton {{
    border-radius: 5px;
    min-height: 22px;
    padding: 2px 10px;
    font-size: 13px;
    font-weight: 450;
    color: {menu_fg};
    background-color: transparent;
}}

popover.menu modelbutton:hover,
popover.menu modelbutton:selected {{
    background-color: {accent};
    color: #FFFFFF;
}}

popover.menu separator {{
    min-height: 1px;
    margin: 4px 10px;
    background-color: {menu_sep};
}}"#
        )
    } else {
        format!(
            r#"/* === NEON DE: Cohesive macOS Right-Click Context Menus (GTK3) === */
window.csd > decoration,
window.csd > decoration:backdrop {{
    border: none;
    box-shadow: 0 0 0 1px {win_rim};
}}

window.csd.popup > decoration,
window.csd.popup > decoration:backdrop {{
    box-shadow: none;
}}

menu,
.context-menu {{
    background-color: {menu_bg};
    color: {menu_fg};
    border-radius: 10px;
    padding: 5px;
    border: 1px solid {menu_border};
    box-shadow: {menu_shadow}, inset 0 1px 0 {inner_hl};
}}

menu menuitem,
.context-menu menuitem {{
    border-radius: 5px;
    min-height: 22px;
    padding: 3px 10px;
    font-size: 13px;
    color: {menu_fg};
}}

menu menuitem:hover,
.context-menu menuitem:hover {{
    background-color: {accent};
    color: #FFFFFF;
}}

menu separator,
.context-menu separator {{
    min-height: 1px;
    margin: 4px 10px;
    background-color: {menu_sep};
}}"#
        )
    };

    if prefix.is_empty() {
        format!("{block}\n")
    } else {
        format!("{prefix}\n\n{block}\n")
    }
}

/// Updates arbitrary `key=value` pairs inside `[Settings]` of a GTK `settings.ini` file cleanly,
/// deduplicating repeated keys and discarding malformed non-`key=value` lines left by partial writes.
pub fn update_gtk_ini_pairs_text(existing: &str, pairs: &[(&str, &str)]) -> String {
    let mut written = vec![false; pairs.len()];
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut saw_settings_header = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_settings {
                for (idx, (k, v)) in pairs.iter().enumerate() {
                    if !written[idx] {
                        out.push(format!("{k}={v}"));
                        written[idx] = true;
                        seen_keys.insert((*k).to_string());
                    }
                }
            }
            in_settings = trimmed == "[Settings]";
            if in_settings {
                saw_settings_header = true;
            }
            out.push(raw_line.to_string());
            continue;
        }
        if in_settings {
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                out.push(raw_line.to_string());
                continue;
            }
            let Some((k, _)) = trimmed.split_once('=') else {
                // Drop corrupted orphan lines (e.g. truncated "waita-dark") so GLib GKeyFile parses cleanly.
                continue;
            };
            let key = k.trim();
            if key.is_empty() || !seen_keys.insert(key.to_string()) {
                continue;
            }
            if let Some(idx) = pairs.iter().position(|(pk, _)| *pk == key) {
                out.push(format!("{}={}", pairs[idx].0, pairs[idx].1));
                written[idx] = true;
                continue;
            }
        }
        out.push(raw_line.to_string());
    }

    if !saw_settings_header {
        out.push("[Settings]".to_string());
    }
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if !written[idx] {
            out.push(format!("{k}={v}"));
        }
    }

    let mut result = out.join("\n");
    result.push('\n');
    result
}

fn update_gtk_ini_pairs(path: &Path, pairs: &[(&str, &str)]) -> std::io::Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = update_gtk_ini_pairs_text(&existing, pairs);
    write_file_atomic(path, &updated)
}

fn write_file_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("neon-tmp");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.tmp.{}.{seq}", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, contents)?;
    fs::rename(&tmp_path, path)
}

/// Ensures crisp system-wide font anti-aliasing across GTK3, GTK4, libadwaita, and portal-aware apps
/// via `gsettings org.gnome.desktop.interface` and `~/.config/gtk-{3,4}.0/settings.ini`.
pub fn sync_system_font_antialiasing() {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    for (key, val) in [
        ("font-antialiasing", "rgba"),
        ("font-hinting", "slight"),
        ("font-rgba-order", "rgb"),
        ("font-rendering", "manual"),
    ] {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", key, val])
            .status();
    }
    if let Some(config_home) = xdg_config_home() {
        for (sub, is_gtk4) in [("gtk-3.0/settings.ini", false), ("gtk-4.0/settings.ini", true)] {
            let path = config_home.join(sub);
            let _ = update_gtk_font_aa_ini(&path, is_gtk4);
        }
    }
}

/// Writes smooth font anti-aliasing keys into a GTK 3 / GTK 4 `settings.ini` file cleanly.
pub fn update_gtk_font_aa_ini_text(existing: &str, is_gtk4: bool) -> String {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("gtk-xft-antialias", "1"),
        ("gtk-xft-hinting", "1"),
        ("gtk-xft-hintstyle", "hintslight"),
        ("gtk-xft-rgba", "rgb"),
    ];
    if is_gtk4 {
        pairs.push(("gtk-hint-font-metrics", "1"));
        pairs.push(("gtk-font-rendering", "manual"));
    }
    update_gtk_ini_pairs_text(existing, &pairs)
}

fn update_gtk_font_aa_ini(path: &Path, is_gtk4: bool) -> std::io::Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = update_gtk_font_aa_ini_text(&existing, is_gtk4);
    write_file_atomic(path, &updated)
}

/// Synchronizes window titlebar button placement (`Left` macOS vs `Right` Standard) across
/// `gsettings org.gnome.desktop.wm.preferences button-layout` (which `xdg-desktop-portal-gtk`
/// broadcasts to Electron/Chrome/GTK/Firefox apps) and GTK3/GTK4 `settings.ini`.
pub fn sync_window_button_layout(buttons_right: bool) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return;
    }
    let val = if buttons_right {
        ":minimize,maximize,close"
    } else {
        "close,minimize,maximize:"
    };
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.wm.preferences", "button-layout", val])
        .status();

    if let Some(config_home) = xdg_config_home() {
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            let path = config_home.join(sub);
            let _ = update_gtk_decoration_layout_ini(&path, val);
        }
    }
}

/// Updates `gtk-decoration-layout` inside a GTK 3 / GTK 4 `settings.ini` file cleanly.
pub fn update_gtk_decoration_layout_ini_text(existing: &str, layout: &str) -> String {
    update_gtk_ini_pairs_text(existing, &[("gtk-decoration-layout", layout)])
}

fn update_gtk_decoration_layout_ini(path: &Path, layout: &str) -> std::io::Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = update_gtk_decoration_layout_ini_text(&existing, layout);
    write_file_atomic(path, &updated)
}

fn xdg_config_home() -> Option<PathBuf> {
    if let Some(cfg) = std::env::var_os("XDG_CONFIG_HOME")
        && !cfg.is_empty()
    {
        return Some(PathBuf::from(cfg));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
}

fn theme_dir_exists(name: &str) -> bool {
    let mut roots = vec![
        PathBuf::from("/usr/share/themes"),
        PathBuf::from("/usr/local/share/themes"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        roots.push(h.join(".themes"));
        roots.push(h.join(".local/share/themes"));
    }
    roots.iter().any(|r| r.join(name).is_dir())
}

fn icon_theme_dir_exists(name: &str) -> bool {
    let mut roots = vec![
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        roots.push(h.join(".icons"));
        roots.push(h.join(".local/share/icons"));
    }
    roots.iter().any(|r| r.join(name).is_dir())
}

fn resolve_gtk_theme_for_mode(is_light: bool) -> Option<String> {
    let current = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "gtk-theme"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .trim_matches('\'')
                .to_string()
        })
        .unwrap_or_default();

    let mut candidates: Vec<String> = Vec::new();
    if !current.is_empty() {
        let base = current
            .strip_suffix("-dark")
            .or_else(|| current.strip_suffix("-Dark"))
            .or_else(|| current.strip_suffix("-light"))
            .or_else(|| current.strip_suffix("-Light"))
            .unwrap_or(&current);
        if is_light {
            candidates.push(base.to_string());
            candidates.push(format!("{base}-light"));
            candidates.push(format!("{base}-Light"));
        } else {
            candidates.push(format!("{base}-dark"));
            candidates.push(format!("{base}-Dark"));
        }
    }
    if is_light {
        candidates.extend(["adw-gtk3".into(), "Adwaita".into(), "Yaru".into()]);
    } else {
        candidates.extend([
            "adw-gtk3-dark".into(),
            "Adwaita-dark".into(),
            "Yaru-dark".into(),
        ]);
    }
    candidates.into_iter().find(|c| theme_dir_exists(c))
}

fn resolve_icon_theme_for_mode(is_light: bool) -> Option<String> {
    let target = if is_light {
        "WhiteSur-light"
    } else {
        "WhiteSur-dark"
    };
    if icon_theme_dir_exists(target) {
        Some(target.to_string())
    } else {
        None
    }
}

/// Updates `gtk-application-prefer-dark-theme`, `gtk-theme-name`, and `gtk-icon-theme-name`
/// inside a GTK 3 / GTK 4 `settings.ini` file while preserving all other keys untouched.
pub fn update_gtk_settings_ini_text(
    existing: &str,
    is_light: bool,
    gtk_theme: Option<&str>,
    icon_theme: Option<&str>,
) -> String {
    let dark_val = if is_light { "0" } else { "1" };
    let mut pairs: Vec<(&str, &str)> = vec![("gtk-application-prefer-dark-theme", dark_val)];
    if let Some(t) = gtk_theme {
        pairs.push(("gtk-theme-name", t));
    }
    if let Some(ic) = icon_theme {
        pairs.push(("gtk-icon-theme-name", ic));
    }
    update_gtk_ini_pairs_text(existing, &pairs)
}

fn update_gtk_settings_ini(
    path: &Path,
    is_light: bool,
    gtk_theme: Option<&str>,
    icon_theme: Option<&str>,
) -> std::io::Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = update_gtk_settings_ini_text(&existing, is_light, gtk_theme, icon_theme);
    write_file_atomic(path, &updated)
}

fn discover_portal_backends(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) == Some("portal") {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_config_template_declares_preferred_gtk_and_secret_backends() {
        let cfg = neon_portal_config_template();
        assert!(cfg.contains("[preferred]"));
        assert!(cfg.contains("default=gtk"));
        assert!(cfg.contains("org.freedesktop.impl.portal.Secret=gnome-keyring"));
        assert!(cfg.contains("org.freedesktop.impl.portal.FileChooser=neon-files;gtk"));
    }

    #[test]
    fn neon_files_portal_descriptor_exposes_nautilus_file_chooser() {
        let desc = neon_files_portal_descriptor();
        assert!(desc.contains("[portal]"));
        assert!(desc.contains("DBusName=org.gnome.Nautilus"));
        assert!(desc.contains("Interfaces=org.freedesktop.impl.portal.FileChooser;"));
        assert!(desc.contains("UseIn=NEON-DE;GNOME;"));
        assert_eq!(
            file_chooser_portal_for_desktop_id("org.gnome.Nautilus.desktop"),
            "neon-files;gtk"
        );
        assert_eq!(
            file_chooser_portal_for_desktop_id("org.kde.dolphin.desktop"),
            "kde;neon-files;gtk"
        );
    }

    #[test]
    fn gtk_ini_pairs_strips_corrupted_orphan_lines_and_deduplicates_keys() {
        let corrupted = "[Settings]\ngtk-cursor-theme-name=macOS\nwaita-dark\ngtk-cursor-theme-name=Old\ngtk-theme-name=Adwaita-dark\n";
        let repaired = update_gtk_ini_pairs_text(
            corrupted,
            &[("gtk-cursor-theme-name", "macOS"), ("gtk-cursor-theme-size", "24")],
        );
        assert!(!repaired.lines().any(|l| l == "waita-dark"));
        assert_eq!(repaired.matches("gtk-cursor-theme-name=").count(), 1);
        assert!(repaired.contains("gtk-cursor-theme-name=macOS\n"));
        assert!(repaired.contains("gtk-cursor-theme-size=24\n"));
        assert!(repaired.contains("gtk-theme-name=Adwaita-dark\n"));
    }

    #[test]
    fn gtk_settings_ini_updates_dark_mode_and_preserves_other_keys() {
        let input = "[Settings]\ngtk-font-name=Inter 11\ngtk-theme-name=adw-gtk3-dark\ngtk-application-prefer-dark-theme=1\n";
        let light = update_gtk_settings_ini_text(
            input,
            true,
            Some("adw-gtk3"),
            Some("WhiteSur-light"),
        );
        assert!(light.contains("gtk-font-name=Inter 11"));
        assert!(light.contains("gtk-theme-name=adw-gtk3\n"));
        assert!(light.contains("gtk-application-prefer-dark-theme=0\n"));
        assert!(light.contains("gtk-icon-theme-name=WhiteSur-light\n"));

        let dark = update_gtk_settings_ini_text(&light, false, Some("adw-gtk3-dark"), Some("WhiteSur-dark"));
        assert!(dark.contains("gtk-theme-name=adw-gtk3-dark\n"));
        assert!(dark.contains("gtk-application-prefer-dark-theme=1\n"));
        assert!(dark.contains("gtk-icon-theme-name=WhiteSur-dark\n"));
    }

    #[test]
    fn gtk_decoration_layout_ini_updates_cleanly_and_preserves_other_keys() {
        let input = "[Settings]\ngtk-font-name=Inter 11\ngtk-decoration-layout=close,minimize,maximize:\n";
        let right = update_gtk_decoration_layout_ini_text(input, ":minimize,maximize,close");
        assert!(right.contains("gtk-font-name=Inter 11\n"));
        assert!(right.contains("gtk-decoration-layout=:minimize,maximize,close\n"));

        let fresh = update_gtk_decoration_layout_ini_text("", "close,minimize,maximize:");
        assert_eq!(fresh, "[Settings]\ngtk-decoration-layout=close,minimize,maximize:\n");
    }

    #[test]
    fn gtk_font_aa_ini_enables_smooth_subpixel_rendering_for_gtk3_and_gtk4() {
        let input = "[Settings]\ngtk-theme-name=Adwaita-dark\ngtk-xft-rgba=none\n";
        let gtk4 = update_gtk_font_aa_ini_text(input, true);
        assert!(gtk4.contains("gtk-theme-name=Adwaita-dark\n"));
        assert!(gtk4.contains("gtk-xft-antialias=1\n"));
        assert!(gtk4.contains("gtk-xft-hinting=1\n"));
        assert!(gtk4.contains("gtk-xft-hintstyle=hintslight\n"));
        assert!(gtk4.contains("gtk-xft-rgba=rgb\n"));
        assert!(gtk4.contains("gtk-hint-font-metrics=1\n"));
        assert!(gtk4.contains("gtk-font-rendering=manual\n"));

        let gtk3 = update_gtk_font_aa_ini_text(input, false);
        assert!(gtk3.contains("gtk-xft-rgba=rgb\n"));
        assert!(!gtk3.contains("gtk-font-rendering="));
    }

    #[test]
    fn effective_icon_theme_preserves_explicit_choices_and_adapts_whitesur_family() {
        assert_eq!(resolve_effective_icon_theme(Some("Papirus"), true), "Papirus");
        assert_eq!(resolve_effective_icon_theme(Some("Papirus-Dark"), true), "Papirus-Dark");
        assert_eq!(resolve_effective_icon_theme(Some("Adwaita"), false), "Adwaita");
        assert_eq!(resolve_effective_icon_theme(Some("WhiteSur-dark"), true), "WhiteSur-dark");
        let auto_light = resolve_effective_icon_theme(Some("WhiteSur"), true);
        let auto_dark = resolve_effective_icon_theme(Some("WhiteSur"), false);
        assert!(!auto_light.is_empty());
        assert!(!auto_dark.is_empty());
    }

    #[test]
    fn gtk_ini_pairs_updates_cursor_and_icon_keys_without_dropping_existing_settings() {
        let input = "[Settings]\ngtk-theme-name=Adwaita\ngtk-cursor-theme-name=macOS\ngtk-cursor-theme-size=20\n";
        let updated = update_gtk_ini_pairs_text(
            input,
            &[
                ("gtk-cursor-theme-name", "Bibata-Modern-Ice"),
                ("gtk-cursor-theme-size", "24"),
                ("gtk-icon-theme-name", "Papirus"),
            ],
        );
        assert!(updated.contains("gtk-theme-name=Adwaita\n"));
        assert!(updated.contains("gtk-cursor-theme-name=Bibata-Modern-Ice\n"));
        assert!(updated.contains("gtk-cursor-theme-size=24\n"));
        assert!(updated.contains("gtk-icon-theme-name=Papirus\n"));
        assert!(!updated.contains("gtk-cursor-theme-name=macOS"));
    }

    #[test]
    fn gtk_context_menu_css_updates_light_dark_and_preserves_traffic_lights() {
        let existing = "/* Auto-generated by matugen for Quickshell */\n\
                        @define-color popover_bg_color #272a2e;\n\
                        @define-color popover_fg_color #e0e2e8;\n\
                        windowcontrols > button.close { background-color: #FF5F57; }\n\n\
                        /* === NEON DE: Cohesive macOS Right-Click Context Menus (GTK4 / Libadwaita) === */\n\
                        popover.menu > contents { border-radius: 12px; }\n";
        let light = update_gtk_context_menu_css_text(existing, true, "#0A84FF", true);
        assert!(light.contains("windowcontrols > button.close"));
        assert!(!light.contains("@define-color popover_bg_color"));
        assert!(light.contains("border-radius: 10px;"));
        assert!(light.contains("min-height: 22px;"));
        assert!(light.contains("background-color: rgba(246, 246, 248, 0.90);"));
        assert!(light.contains("0 2px 6px rgba(0, 0, 0, 0.07)"));
        assert!(light.contains("background-color: #0A84FF;"));

        let dark = update_gtk_context_menu_css_text(&light, false, "#AF52DE", false);
        assert!(dark.contains("background-color: rgba(38, 39, 44, 0.90);"));
        assert!(dark.contains("0 2px 8px rgba(0, 0, 0, 0.16)"));
        assert!(dark.contains("background-color: #AF52DE;"));
        assert!(dark.contains("menu menuitem:hover"));
    }
}
