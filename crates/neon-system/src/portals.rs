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

    // 4. Prevent a 25-second D-Bus startup deadlock when `xdg-desktop-portal` activates
    //    `org.gnome.Nautilus --gapplication-service` as the `FileChooser` portal backend:
    //    without `GDK_DEBUG=no-portals` + `ADW_DISABLE_PORTAL=1`, GTK4/libadwaita inside the
    //    portal-activated Nautilus service synchronously calls back into `org.freedesktop.portal.Desktop`
    //    while `xdg-desktop-portal` is still waiting on Nautilus to initialize.
    if sync_nautilus_dbus_activation_services() {
        changed = true;
        let _ = Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "ReloadConfig",
            ])
            .status();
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

/// Renders a deadlock-free user D-Bus activation service for NEON Files / Nautilus (`--gapplication-service`).
pub fn render_nautilus_dbus_service(bus_name: &str, binary_path: &Path) -> String {
    format!(
        "[D-BUS Service]\n\
         Name={bus_name}\n\
         Exec=/usr/bin/env GDK_DEBUG=no-portals ADW_DISABLE_PORTAL=1 {} --gapplication-service\n",
        binary_path.display()
    )
}

fn sync_nautilus_dbus_activation_services() -> bool {
    let Some(data_home) = xdg_data_home() else {
        return false;
    };
    let home_nautilus = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/bin/nautilus"));
    let nautilus_bin = home_nautilus
        .filter(|p| p.is_file())
        .or_else(|| {
            let sys = PathBuf::from("/usr/bin/nautilus");
            sys.is_file().then_some(sys)
        });
    let Some(nautilus_bin) = nautilus_bin else {
        return false;
    };

    let services_dir = data_home.join("dbus-1/services");
    if fs::create_dir_all(&services_dir).is_err() {
        return false;
    }

    let mut updated = false;
    for bus_name in ["org.gnome.Nautilus", "org.freedesktop.FileManager1"] {
        let path = services_dir.join(format!("{bus_name}.service"));
        let want = render_nautilus_dbus_service(bus_name, &nautilus_bin);
        if fs::read_to_string(&path).ok().as_deref() != Some(want.as_str())
            && write_file_atomic(&path, &want).is_ok()
        {
            updated = true;
        }
    }
    updated
}

fn xdg_data_home() -> Option<PathBuf> {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        return Some(PathBuf::from(data_home));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
}

fn user_portal_backends_dir() -> Option<PathBuf> {
    xdg_data_home().map(|d| d.join("xdg-desktop-portal/portals"))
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

/// FreeType stem-darkening & v40 TrueType interpreter properties giving crisp, uniform
/// macOS/DirectWrite-grade glyph contrast across both `.otf` (CFF) and `.ttf` fonts.
pub const NEON_FREETYPE_PROPERTIES: &str = "cff:no-stem-darkening=0 \
cff:darkening-parameters=500,400,1000,275,1667,275,2333,0 \
autofitter:no-stem-darkening=0 \
autofitter:darkening-parameters=500,400,1000,275,1667,275,2333,0 \
truetype:interpreter-version=40";

/// Ensures crisp, zero-fringe macOS/GNOME-grade system-wide font rendering across GTK3, GTK4,
/// libadwaita, Electron/Chromium, Firefox, Qt, and XWayland applications by synchronizing:
/// 1. `gsettings org.gnome.desktop.interface` (`grayscale`, `slight`, `automatic`)
/// 2. `~/.config/gtk-{3,4}.0/settings.ini` (`gtk-xft-rgba=none`, `gtk-hint-font-metrics=0`, `automatic`)
/// 3. `~/.config/fontconfig/conf.d/10-neon-text-clarity.conf` (grayscale AA, slight hinting, no embedded bitmaps)
/// 4. `~/.config/environment.d/10-neon-fonts.conf` (`FREETYPE_PROPERTIES` stem darkening)
/// 5. XWayland `xrdb` `Xft.*` resources when an X11 display is active
pub fn sync_system_font_antialiasing() {
    sync_system_font_antialiasing_with_prefs(None, None);
}

fn sync_system_font_antialiasing_with_prefs(preferred_family: Option<&str>, text_scale: Option<f64>) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        for (key, val) in [
            ("font-antialiasing", "grayscale"),
            ("font-hinting", "slight"),
            ("font-rgba-order", "rgb"),
            ("font-rendering", "automatic"),
        ] {
            let _ = Command::new("gsettings")
                .args(["set", "org.gnome.desktop.interface", key, val])
                .status();
        }
    }
    if let Some(config_home) = xdg_config_home() {
        for (sub, is_gtk4) in [("gtk-3.0/settings.ini", false), ("gtk-4.0/settings.ini", true)] {
            let path = config_home.join(sub);
            let _ = update_gtk_font_aa_ini(&path, is_gtk4);
        }
        let fc_path = config_home.join("fontconfig/conf.d/10-neon-text-clarity.conf");
        let want_fc = render_neon_fontconfig_xml_for_family(preferred_family);
        if fs::read_to_string(&fc_path).ok().as_deref() != Some(want_fc.as_str()) {
            let _ = write_file_atomic(&fc_path, &want_fc);
        }
        let env_path = config_home.join("environment.d/10-neon-fonts.conf");
        let want_env = render_neon_fonts_environment_d();
        if fs::read_to_string(&env_path).ok().as_deref() != Some(want_env.as_str()) {
            let _ = write_file_atomic(&env_path, &want_env);
        }
    }
    sync_xwayland_xft_resources(text_scale.unwrap_or(1.0));
}

/// Synchronizes the user's chosen UI font family, base size, and text scale live across
/// `gsettings`, GTK 3/4 `settings.ini` (`gtk-font-name`), Fontconfig `system-ui` preference,
/// and XWayland `Xft.dpi`.
pub fn sync_system_font(font_family: &str, font_size: u8, font_scale: f64) {
    let fam = sanitize_font_family_name(font_family);
    let sz = font_size.clamp(8, 24);
    let scale = if font_scale.is_finite() {
        font_scale.clamp(0.75, 2.0)
    } else {
        1.0
    };
    let spec = format!("{fam} {sz}");
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        let _ = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "font-name", &spec])
            .status();
    }
    sync_system_text_scale(scale);
    if let Some(config_home) = xdg_config_home() {
        for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            let path = config_home.join(sub);
            let _ = update_gtk_ini_pairs(&path, &[("gtk-font-name", &spec)]);
        }
    }
    sync_system_font_antialiasing_with_prefs(Some(&fam), Some(scale));
}

/// Computes a proportional CSS font-size multiplier from `(font_size_pt, font_scale)`,
/// returning `1.0` at the NEON DE default (`11 pt`, `1.0x`).
pub fn effective_font_multiplier(font_size: u8, font_scale: f64) -> f64 {
    let sz = f64::from(font_size.clamp(8, 24));
    let sc = if font_scale.is_finite() {
        font_scale.clamp(0.75, 2.0)
    } else {
        1.0
    };
    ((sz / 11.0) * sc).clamp(0.75, 1.85)
}

/// Scales every `font-size: <num>px` declaration in a GTK CSS stylesheet by `multiplier`.
/// Returns the input unchanged when `multiplier` is effectively `1.0`.
pub fn scale_css_font_sizes(css: &str, multiplier: f64) -> String {
    if !multiplier.is_finite() || (multiplier - 1.0).abs() < 0.005 {
        return css.to_string();
    }
    let mult = multiplier.clamp(0.75, 1.85);
    let bytes = css.as_bytes();
    let needle = b"font-size:";
    let mut out = String::with_capacity(css.len() + 64);
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len() && &bytes[i..i + needle.len()] == needle {
            out.push_str("font-size:");
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                out.push(bytes[j] as char);
                j += 1;
            }
            let num_start = j;
            let mut saw_dot = false;
            while j < bytes.len()
                && (bytes[j].is_ascii_digit() || (!saw_dot && bytes[j] == b'.'))
            {
                if bytes[j] == b'.' {
                    saw_dot = true;
                }
                j += 1;
            }
            if j > num_start
                && j + 2 <= bytes.len()
                && &bytes[j..j + 2] == b"px"
                && let Ok(val) = css[num_start..j].parse::<f64>()
            {
                let scaled = (val * mult).clamp(7.5, 64.0);
                let rounded = (scaled * 2.0).round() / 2.0;
                if (rounded - rounded.round()).abs() < 0.01 {
                    out.push_str(&format!("{}px", rounded.round() as i32));
                } else {
                    out.push_str(&format!("{rounded:.1}px"));
                }
                i = j + 2;
                continue;
            }
            out.push_str(&css[num_start..j]);
            i = j;
        } else {
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Sanitizes a font family name for safe inclusion in CSS, GTK ini, and Fontconfig XML.
pub fn sanitize_font_family_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Inter".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Synchronizes `org.gnome.desktop.interface text-scaling-factor` so stale fractional drift
/// (e.g. `1.09`) does not blur 1× desktop text when NEON DE's configured text scale is `1.0`.
pub fn sync_system_text_scale(scale: f64) {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() || !scale.is_finite() {
        return;
    }
    let clamped = scale.clamp(0.75, 2.0);
    let formatted = if (clamped - 1.0).abs() < 0.005 {
        "1.0".to_string()
    } else {
        format!("{clamped:.2}")
    };
    let _ = Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "text-scaling-factor",
            &formatted,
        ])
        .status();
}

/// Returns the user Fontconfig XML (`~/.config/fontconfig/conf.d/10-neon-text-clarity.conf`)
/// enforcing clean grayscale AA (no orange/cyan sRGB subpixel fringing), slight Y-only hinting,
/// disabled embedded bitmap strikes, and crisp UI `system-ui` fallbacks.
pub fn render_neon_fontconfig_xml() -> &'static str {
    r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <!-- Managed by NEON DE for crisp, zero-fringe macOS/GNOME-grade text clarity -->
  <match target="font">
    <edit name="antialias" mode="assign"><bool>true</bool></edit>
    <edit name="hinting" mode="assign"><bool>true</bool></edit>
    <edit name="hintstyle" mode="assign"><const>hintslight</const></edit>
    <edit name="autohint" mode="assign"><bool>false</bool></edit>
    <edit name="rgba" mode="assign"><const>none</const></edit>
    <edit name="lcdfilter" mode="assign"><const>lcddefault</const></edit>
    <edit name="embeddedbitmap" mode="assign"><bool>false</bool></edit>
  </match>
  <alias>
    <family>system-ui</family>
    <prefer>
      <family>Inter</family>
      <family>Ubuntu Sans</family>
      <family>Noto Sans</family>
    </prefer>
  </alias>
</fontconfig>
"#
}

/// Renders the user Fontconfig XML with an optional preferred UI font family placed first
/// for `system-ui`.
pub fn render_neon_fontconfig_xml_for_family(preferred_family: Option<&str>) -> String {
    let Some(raw) = preferred_family else {
        return render_neon_fontconfig_xml().to_string();
    };
    let primary = sanitize_font_family_name(raw);
    let mut fallbacks = vec![primary.clone()];
    for fb in ["Inter", "Ubuntu Sans", "Noto Sans"] {
        if !fallbacks.iter().any(|f| f.eq_ignore_ascii_case(fb)) {
            fallbacks.push(fb.to_string());
        }
    }
    let prefer_lines: String = fallbacks
        .iter()
        .map(|f| format!("      <family>{f}</family>\n"))
        .collect();
    format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <!-- Managed by NEON DE for crisp, zero-fringe macOS/GNOME-grade text clarity -->
  <match target="font">
    <edit name="antialias" mode="assign"><bool>true</bool></edit>
    <edit name="hinting" mode="assign"><bool>true</bool></edit>
    <edit name="hintstyle" mode="assign"><const>hintslight</const></edit>
    <edit name="autohint" mode="assign"><bool>false</bool></edit>
    <edit name="rgba" mode="assign"><const>none</const></edit>
    <edit name="lcdfilter" mode="assign"><const>lcddefault</const></edit>
    <edit name="embeddedbitmap" mode="assign"><bool>false</bool></edit>
  </match>
  <alias>
    <family>system-ui</family>
    <prefer>
{prefer_lines}    </prefer>
  </alias>
</fontconfig>
"#
    )
}

/// Returns the systemd user `environment.d` drop-in enabling FreeType stem darkening across
/// session- and D-Bus-launched applications.
pub fn render_neon_fonts_environment_d() -> String {
    format!("FREETYPE_PROPERTIES=\"{NEON_FREETYPE_PROPERTIES}\"\n")
}

/// Returns X11/XWayland `xrdb` `Xft.*` resource lines matching NEON DE's grayscale + slight-hint
/// typography profile at 1× (`96 DPI`).
pub fn render_xft_xrdb_resources() -> &'static str {
    "Xft.dpi: 96\n\
Xft.antialias: 1\n\
Xft.hinting: 1\n\
Xft.hintstyle: hintslight\n\
Xft.rgba: none\n\
Xft.lcdfilter: lcddefault\n\
Xft.autohint: 0\n"
}

/// Returns X11/XWayland `xrdb` `Xft.*` resource lines scaled by `text_scale`.
pub fn render_xft_xrdb_resources_for_scale(text_scale: f64) -> String {
    let clamped = if text_scale.is_finite() {
        text_scale.clamp(0.75, 2.0)
    } else {
        1.0
    };
    let dpi = (96.0 * clamped).round().clamp(72.0, 192.0) as u32;
    format!(
        "Xft.dpi: {dpi}\n\
Xft.antialias: 1\n\
Xft.hinting: 1\n\
Xft.hintstyle: hintslight\n\
Xft.rgba: none\n\
Xft.lcdfilter: lcddefault\n\
Xft.autohint: 0\n"
    )
}

fn sync_xwayland_xft_resources(text_scale: f64) {
    let display = std::env::var("DISPLAY")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .or_else(|| {
            std::path::Path::new("/tmp/.X11-unix/X0")
                .exists()
                .then(|| ":0".to_string())
        });
    let Some(display) = display else {
        return;
    };
    let payload = render_xft_xrdb_resources_for_scale(text_scale);
    if let Ok(mut child) = Command::new("xrdb")
        .arg("-merge")
        .env("DISPLAY", &display)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(payload.as_bytes());
        }
        let _ = child.wait();
    }
}

/// Writes smooth grayscale font anti-aliasing keys into a GTK 3 / GTK 4 `settings.ini` file cleanly.
pub fn update_gtk_font_aa_ini_text(existing: &str, is_gtk4: bool) -> String {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("gtk-xft-antialias", "1"),
        ("gtk-xft-hinting", "1"),
        ("gtk-xft-hintstyle", "hintslight"),
        ("gtk-xft-rgba", "none"),
    ];
    if is_gtk4 {
        pairs.push(("gtk-hint-font-metrics", "0"));
        pairs.push(("gtk-font-rendering", "automatic"));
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
        let input = "[Settings]\ngtk-theme-name=Adwaita-dark\ngtk-xft-rgba=rgb\n";
        let gtk4 = update_gtk_font_aa_ini_text(input, true);
        assert!(gtk4.contains("gtk-theme-name=Adwaita-dark\n"));
        assert!(gtk4.contains("gtk-xft-antialias=1\n"));
        assert!(gtk4.contains("gtk-xft-hinting=1\n"));
        assert!(gtk4.contains("gtk-xft-hintstyle=hintslight\n"));
        assert!(gtk4.contains("gtk-xft-rgba=none\n"));
        assert!(gtk4.contains("gtk-hint-font-metrics=0\n"));
        assert!(gtk4.contains("gtk-font-rendering=automatic\n"));

        let gtk3 = update_gtk_font_aa_ini_text(input, false);
        assert!(gtk3.contains("gtk-xft-rgba=none\n"));
        assert!(!gtk3.contains("gtk-font-rendering="));

        let fc = render_neon_fontconfig_xml();
        assert!(fc.contains("<const>none</const>"));
        assert!(fc.contains("<const>hintslight</const>"));
        assert!(fc.contains("embeddedbitmap"));
        let env_d = render_neon_fonts_environment_d();
        assert!(env_d.contains("cff:no-stem-darkening=0"));
        assert!(env_d.contains("autofitter:no-stem-darkening=0"));
        let xrdb = render_xft_xrdb_resources();
        assert!(xrdb.contains("Xft.rgba: none\n"));
        assert!(xrdb.contains("Xft.dpi: 96\n"));

        let fc_ub = render_neon_fontconfig_xml_for_family(Some("Ubuntu Sans"));
        assert!(fc_ub.contains("<family>Ubuntu Sans</family>"));
        assert!(render_xft_xrdb_resources_for_scale(1.25).contains("Xft.dpi: 120\n"));

        assert!((effective_font_multiplier(11, 1.0) - 1.0).abs() < 1e-6);
        assert!(effective_font_multiplier(14, 1.0) > 1.25);
        let sample_css = "label { font-size: 12px; padding: 4px; } .sub { font-size: 10.5px; }";
        assert_eq!(scale_css_font_sizes(sample_css, 1.0), sample_css);
        let bigger = scale_css_font_sizes(sample_css, 1.25);
        assert!(bigger.contains("font-size: 15px;"));
        assert!(bigger.contains("padding: 4px;"));
        assert!(bigger.contains("font-size: 13px;"));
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

    #[test]
    fn nautilus_dbus_service_disables_portal_reentry_deadlock() {
        let svc = render_nautilus_dbus_service(
            "org.gnome.Nautilus",
            Path::new("/home/test/.local/bin/nautilus"),
        );
        assert!(svc.contains("Name=org.gnome.Nautilus\n"));
        assert!(svc.contains("GDK_DEBUG=no-portals"));
        assert!(svc.contains("ADW_DISABLE_PORTAL=1"));
        assert!(svc.contains("/home/test/.local/bin/nautilus --gapplication-service\n"));
    }
}
