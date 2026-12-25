//! Linux Privacy & Security integration for **NEON DE**.
//!
//! Provides genuine, live-queried Linux security and privacy state (zero mock toggles):
//! - **XDG Portal PermissionStore** (`org.freedesktop.impl.portal.PermissionStore` D-Bus)
//!   for saved Screen Recording (`screencast`), Files & Folders (`documents`), Camera (`devices`),
//!   Notifications (`notifications`), and Location (`location`) grants.
//! - **Flatpak Sandbox Overrides** (`flatpak info --show-permissions` + `flatpak override --user`)
//!   for per-app Camera, Microphone, Home, and Host filesystem access.
//! - **Live Hardware Activity** for Webcams (`/dev/video*` + PipeWire video sources + `/proc` fd scan),
//!   Microphones (`wpctl` + `pactl` source-outputs), and Location (`geoclue`).
//! - **Host Security Subsystems**: UFW / Firewalld status & PolicyKit-authorized control,
//!   LUKS disk encryption inspection (`lsblk`), AppArmor/SELinux, UEFI Secure Boot,
//!   Secret Service Login Keyring, and SSH daemon status.
//! - **Desktop History & Password Management**: Clipboard history count/clear, XBEL recent-files
//!   count/clear + GTK recent-files sync, and PAM-verified local account password updates via PTY
//!   (never placing passwords in CLI arguments, environment variables, or disk files).

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tracing::info;
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedValue,
};

use crate::{audio, clipboard, users};

const PERM_STORE_DEST: &str = "org.freedesktop.impl.portal.PermissionStore";
const PERM_STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const PERM_STORE_IFACE: &str = "org.freedesktop.impl.portal.PermissionStore";

/// Per-app saved screen-recording restore tokens in XDG Portal PermissionStore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreencastAppGrant {
    pub app_id: String,
    pub display_name: String,
    pub token_ids: Vec<String>,
}

/// Per-app granted document portal files/folders in XDG Portal PermissionStore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentAppGrant {
    pub app_id: String,
    pub display_name: String,
    pub doc_ids: Vec<String>,
    pub sample_paths: Vec<String>,
}

/// Single app grant in a standard portal permission table (`devices`, `location`, `notifications`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalTableEntry {
    pub table: String,
    pub resource_id: String,
    pub app_id: String,
    pub display_name: String,
    pub allowed: bool,
    pub raw_permissions: Vec<String>,
}

/// Effective Flatpak sandbox permissions for one installed Flatpak application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlatpakAppPermissions {
    pub app_id: String,
    pub name: String,
    pub camera_allowed: bool,
    pub microphone_allowed: bool,
    pub home_files_allowed: bool,
    pub host_files_allowed: bool,
    pub network_allowed: bool,
}

/// Which Flatpak sandbox permission to toggle via `flatpak override --user`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatpakPermKind {
    Camera,
    Microphone,
    HomeFiles,
    HostFiles,
}

/// Active process using a webcam (`/dev/video*`) or recording audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDeviceClient {
    pub name: String,
    pub detail: String,
}

/// Snapshot of camera hardware and live usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraPrivacyStatus {
    pub device_nodes: Vec<String>,
    pub friendly_names: Vec<String>,
    pub active_clients: Vec<ActiveDeviceClient>,
}

/// Snapshot of microphone hardware, mute state, and active recording apps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrophonePrivacyStatus {
    pub available: bool,
    pub default_source_name: Option<String>,
    pub muted: bool,
    pub active_clients: Vec<ActiveDeviceClient>,
}

/// Snapshot of GeoClue2 location service status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationPrivacyStatus {
    pub service_installed: bool,
    pub service_active: bool,
    pub portal_entries: Vec<PortalTableEntry>,
}

/// Live host firewall status (UFW primary, firewalld fallback).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallStatus {
    pub backend: String,
    pub available: bool,
    pub enabled: bool,
    pub default_incoming: String,
    pub default_outgoing: String,
    pub rules: Vec<String>,
}

/// Live disk encryption inspection (Linux LUKS / dm-crypt equivalent of FileVault).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskEncryptionStatus {
    pub root_encrypted: bool,
    pub root_device: String,
    pub root_fstype: String,
    pub root_size: String,
    pub home_separate: bool,
    pub home_encrypted: bool,
    pub encrypted_volumes: Vec<String>,
}

/// Live host security subsystem status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSecurityStatus {
    pub firewall: FirewallStatus,
    pub disk_encryption: DiskEncryptionStatus,
    pub mac_name: String,
    pub mac_enabled: bool,
    pub mac_detail: String,
    pub secure_boot_supported: bool,
    pub secure_boot_enabled: bool,
    pub secure_boot_label: String,
    pub keyring_active: bool,
    pub keyring_provider: String,
    pub ssh_active: bool,
    pub current_username: String,
    pub current_user_is_admin: bool,
}

/// Combined Privacy & Security snapshot loaded asynchronously by `neon-settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacySecuritySnapshot {
    pub permission_store_available: bool,
    pub screencast_grants: Vec<ScreencastAppGrant>,
    pub document_grants: Vec<DocumentAppGrant>,
    pub camera_portal_entries: Vec<PortalTableEntry>,
    pub notification_portal_entries: Vec<PortalTableEntry>,
    pub flatpak_available: bool,
    pub flatpak_apps: Vec<FlatpakAppPermissions>,
    pub camera: CameraPrivacyStatus,
    pub microphone: MicrophonePrivacyStatus,
    pub location: LocationPrivacyStatus,
    pub clipboard_count: usize,
    pub recent_files_count: usize,
    pub security: SystemSecurityStatus,
}

/// Queries the complete Privacy & Security snapshot safely off the UI thread.
pub fn query_privacy_security_snapshot() -> PrivacySecuritySnapshot {
    let (
        permission_store_available,
        screencast_grants,
        document_grants,
        camera_portal_entries,
        notification_portal_entries,
        location_portal_entries,
    ) = query_portal_permissions();

    let (flatpak_available, flatpak_apps) = query_flatpak_app_permissions();
    let camera = query_camera_status();
    let microphone = query_microphone_status();
    let location = query_location_status(location_portal_entries);
    let clipboard_count = clipboard_history_count();
    let recent_files_count = recent_files_count();
    let security = query_system_security();

    PrivacySecuritySnapshot {
        permission_store_available,
        screencast_grants,
        document_grants,
        camera_portal_entries,
        notification_portal_entries,
        flatpak_available,
        flatpak_apps,
        camera,
        microphone,
        location,
        clipboard_count,
        recent_files_count,
        security,
    }
}

/// Queries host security subsystems only (Firewall, LUKS Disk Encryption, AppArmor, Secure Boot, Keyring).
pub fn query_system_security() -> SystemSecurityStatus {
    let firewall = query_firewall_status();
    let disk_encryption = query_disk_encryption_status();
    let (mac_name, mac_enabled, mac_detail) = query_mac_framework();
    let (secure_boot_supported, secure_boot_enabled, secure_boot_label) = query_secure_boot();
    let (keyring_active, keyring_provider) = query_keyring_status();
    let ssh_active = is_systemd_unit_active("ssh") || is_systemd_unit_active("sshd");
    let users_snap = users::query_users();
    let current_username = users_snap
        .current_user
        .as_ref()
        .map(|u| u.username.clone())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "user".into());
    let current_user_is_admin = users_snap
        .current_user
        .as_ref()
        .is_some_and(|u| u.is_admin);

    SystemSecurityStatus {
        firewall,
        disk_encryption,
        mac_name,
        mac_enabled,
        mac_detail,
        secure_boot_supported,
        secure_boot_enabled,
        secure_boot_label,
        keyring_active,
        keyring_provider,
        ssh_active,
        current_username,
        current_user_is_admin,
    }
}

/// Formats a reverse-DNS application ID (e.g. `com.obsproject.Studio`) into a clean display label.
pub fn friendly_app_label(app_id: &str) -> String {
    let raw = app_id.trim();
    if raw.is_empty() {
        return "System / Host".into();
    }
    let low = raw.to_ascii_lowercase();
    if low.contains("obsproject") {
        return "OBS Studio".into();
    }
    if low.contains("libreoffice.writer") {
        return "LibreOffice Writer".into();
    }
    if low.contains("libreoffice.calc") {
        return "LibreOffice Calc".into();
    }
    if low.contains("libreoffice.impress") {
        return "LibreOffice Impress".into();
    }
    if low.contains("libreoffice") {
        return "LibreOffice".into();
    }
    if low.contains("localsend") {
        return "LocalSend".into();
    }
    if low.contains("vectorcraft") {
        return "VectorCraft".into();
    }
    if low.contains("photocraft") {
        return "PhotoCraft".into();
    }
    if low.contains("pdfcraft") {
        return "PdfCraft".into();
    }
    if low.contains("artcraft") {
        return "ArtCraft".into();
    }
    if low.contains("stremio") {
        return "Stremio".into();
    }
    if low.contains("firefox") {
        return "Firefox".into();
    }
    if low.contains("chrome") {
        return "Google Chrome".into();
    }
    if low.contains("brave") {
        return "Brave Browser".into();
    }
    let tail = raw.rsplit('.').next().unwrap_or(raw);
    tail.split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut ch = word.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ============================================================================
// 1. XDG Portal PermissionStore (D-Bus)
// ============================================================================

type PortalQueryTuple = (
    bool,
    Vec<ScreencastAppGrant>,
    Vec<DocumentAppGrant>,
    Vec<PortalTableEntry>,
    Vec<PortalTableEntry>,
    Vec<PortalTableEntry>,
);

fn query_portal_permissions() -> PortalQueryTuple {
    let Ok(conn) = Connection::session() else {
        return (false, Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };
    let Ok(proxy) = Proxy::new(&conn, PERM_STORE_DEST, PERM_STORE_PATH, PERM_STORE_IFACE) else {
        return (false, Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };
    // Probe availability via List("screencast")
    let Ok(sc_ids) = proxy.call::<_, _, Vec<String>>("List", &("screencast",)) else {
        return (false, Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };

    // 1. Screencast restore tokens grouped by app_id
    let mut sc_by_app: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in sc_ids {
        if let Ok((perms, _data)) =
            proxy.call::<_, _, (HashMap<String, Vec<String>>, OwnedValue)>("Lookup", &("screencast", id.as_str()))
        {
            for (app_id, grants) in perms {
                if grants.iter().any(|g| g.eq_ignore_ascii_case("yes")) {
                    sc_by_app.entry(app_id).or_default().push(id.clone());
                }
            }
        }
    }
    let screencast_grants: Vec<ScreencastAppGrant> = sc_by_app
        .into_iter()
        .map(|(app_id, token_ids)| ScreencastAppGrant {
            display_name: friendly_app_label(&app_id),
            app_id,
            token_ids,
        })
        .collect();

    // 2. Document portal grants grouped by app_id (extracts file path bytes when present)
    let mut doc_by_app: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    if let Ok(doc_ids) = proxy.call::<_, _, Vec<String>>("List", &("documents",)) {
        for id in doc_ids {
            if let Ok((perms, data)) =
                proxy.call::<_, _, (HashMap<String, Vec<String>>, OwnedValue)>("Lookup", &("documents", id.as_str()))
            {
                let path_str = extract_document_path_from_value(&data);
                for app_id in perms.keys() {
                    let entry = doc_by_app.entry(app_id.clone()).or_default();
                    entry.0.push(id.clone());
                    if let Some(ref p) = path_str
                        && entry.1.len() < 4
                        && !entry.1.contains(p)
                    {
                        entry.1.push(p.clone());
                    }
                }
            }
        }
    }
    let document_grants: Vec<DocumentAppGrant> = doc_by_app
        .into_iter()
        .map(|(app_id, (doc_ids, sample_paths))| DocumentAppGrant {
            display_name: friendly_app_label(&app_id),
            app_id,
            doc_ids,
            sample_paths,
        })
        .collect();

    // 3. Camera (`devices`), Notifications (`notifications`), Location (`location`)
    let camera_entries = query_simple_portal_table(&proxy, "devices");
    let notif_entries = query_simple_portal_table(&proxy, "notifications");
    let location_entries = query_simple_portal_table(&proxy, "location");

    (
        true,
        screencast_grants,
        document_grants,
        camera_entries,
        notif_entries,
        location_entries,
    )
}

fn query_simple_portal_table(proxy: &Proxy<'_>, table: &str) -> Vec<PortalTableEntry> {
    let Ok(ids) = proxy.call::<_, _, Vec<String>>("List", &(table,)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for id in ids {
        if let Ok((perms, _)) =
            proxy.call::<_, _, (HashMap<String, Vec<String>>, OwnedValue)>("Lookup", &(table, id.as_str()))
        {
            for (app_id, grants) in perms {
                let allowed = grants.iter().any(|g| {
                    g.eq_ignore_ascii_case("yes")
                        || g.eq_ignore_ascii_case("exact")
                        || g.eq_ignore_ascii_case("allow")
                });
                out.push(PortalTableEntry {
                    table: table.to_string(),
                    resource_id: id.clone(),
                    display_name: friendly_app_label(&app_id),
                    app_id,
                    allowed,
                    raw_permissions: grants,
                });
            }
        }
    }
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    out
}

fn extract_document_path_from_value(val: &OwnedValue) -> Option<String> {
    // Document portal data variant has signature `(ay...)` where field 0 is NUL-terminated path bytes.
    let s = <&zbus::zvariant::Structure<'_>>::try_from(val).ok()?;
    let first = s.fields().first()?;
    let arr = <&zbus::zvariant::Array<'_>>::try_from(first).ok()?;
    let mut bytes = Vec::with_capacity(arr.len());
    for elem in arr.iter() {
        let b = u8::try_from(elem).ok()?;
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    let raw = String::from_utf8_lossy(&bytes).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned())
        && let Some(rest) = raw.strip_prefix(&home)
    {
        return Some(format!("~{rest}"));
    }
    Some(raw)
}

/// Revokes all saved screencast restore tokens for a specific app (or all apps if `app_id` is `None`).
pub fn revoke_screencast_permissions(app_id: Option<&str>) -> Result<usize, String> {
    let conn = Connection::session().map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let proxy = Proxy::new(&conn, PERM_STORE_DEST, PERM_STORE_PATH, PERM_STORE_IFACE)
        .map_err(|e| format!("PermissionStore proxy failed: {e}"))?;
    let ids = proxy
        .call::<_, _, Vec<String>>("List", &("screencast",))
        .map_err(|e| format!("Failed listing screencast permissions: {e}"))?;

    let mut removed = 0usize;
    for id in ids {
        if let Some(target_app) = app_id {
            if let Ok((perms, _)) = proxy
                .call::<_, _, (HashMap<String, Vec<String>>, OwnedValue)>(
                    "Lookup",
                    &("screencast", id.as_str()),
                )
                && perms.contains_key(target_app)
            {
                if perms.len() <= 1 {
                    let _ = proxy.call::<_, _, ()>("Delete", &("screencast", id.as_str()));
                } else {
                    let _ = proxy.call::<_, _, ()>(
                        "DeletePermission",
                        &("screencast", id.as_str(), target_app),
                    );
                }
                removed += 1;
            }
        } else {
            let _ = proxy.call::<_, _, ()>("Delete", &("screencast", id.as_str()));
            removed += 1;
        }
    }
    info!(?app_id, removed, "Revoked screencast portal permissions");
    Ok(removed)
}

/// Revokes all granted Document Portal file/folder entries for `app_id`.
pub fn revoke_document_permissions(app_id: &str) -> Result<usize, String> {
    let conn = Connection::session().map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let proxy = Proxy::new(&conn, PERM_STORE_DEST, PERM_STORE_PATH, PERM_STORE_IFACE)
        .map_err(|e| format!("PermissionStore proxy failed: {e}"))?;
    let ids = proxy
        .call::<_, _, Vec<String>>("List", &("documents",))
        .map_err(|e| format!("Failed listing document permissions: {e}"))?;

    let mut removed = 0usize;
    for id in ids {
        if let Ok((perms, _)) = proxy
            .call::<_, _, (HashMap<String, Vec<String>>, OwnedValue)>(
                "Lookup",
                &("documents", id.as_str()),
            )
            && perms.contains_key(app_id)
        {
            if perms.len() <= 1 {
                let _ = proxy.call::<_, _, ()>("Delete", &("documents", id.as_str()));
            } else {
                let _ = proxy.call::<_, _, ()>(
                    "DeletePermission",
                    &("documents", id.as_str(), app_id),
                );
            }
            removed += 1;
        }
    }
    info!(app_id, removed, "Revoked document portal permissions");
    Ok(removed)
}

/// Sets or removes a specific app permission inside XDG Portal PermissionStore.
pub fn set_portal_app_permission(
    table: &str,
    resource_id: &str,
    app_id: &str,
    allowed: bool,
) -> Result<(), String> {
    let conn = Connection::session().map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let proxy = Proxy::new(&conn, PERM_STORE_DEST, PERM_STORE_PATH, PERM_STORE_IFACE)
        .map_err(|e| format!("PermissionStore proxy failed: {e}"))?;
    let grants: Vec<&str> = if allowed { vec!["yes"] } else { vec!["no"] };
    proxy
        .call::<_, _, ()>("SetPermission", &(table, true, resource_id, app_id, grants))
        .map_err(|e| format!("PermissionStore SetPermission failed: {e}"))?;
    Ok(())
}

/// Deletes a single app entry from a portal permission table.
pub fn delete_portal_app_permission(
    table: &str,
    resource_id: &str,
    app_id: &str,
) -> Result<(), String> {
    let conn = Connection::session().map_err(|e| format!("Session D-Bus unavailable: {e}"))?;
    let proxy = Proxy::new(&conn, PERM_STORE_DEST, PERM_STORE_PATH, PERM_STORE_IFACE)
        .map_err(|e| format!("PermissionStore proxy failed: {e}"))?;
    proxy
        .call::<_, _, ()>("DeletePermission", &(table, resource_id, app_id))
        .map_err(|e| format!("PermissionStore DeletePermission failed: {e}"))?;
    Ok(())
}

// ============================================================================
// 2. Flatpak Sandbox Permissions
// ============================================================================

fn query_flatpak_app_permissions() -> (bool, Vec<FlatpakAppPermissions>) {
    let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application,name"])
        .output()
    else {
        return (false, Vec::new());
    };
    if !out.status.success() {
        return (false, Vec::new());
    }
    let mut apps = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split('\t');
        let Some(app_id) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| friendly_app_label(app_id));

        let base = Command::new("flatpak")
            .args(["info", "--show-permissions", app_id])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let ovr = Command::new("flatpak")
            .args(["override", "--user", "--show", app_id])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();

        apps.push(parse_flatpak_permissions(app_id, &name, &base, &ovr));
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    (true, apps)
}

/// Parses and merges `flatpak info --show-permissions` with `flatpak override --user --show`.
pub fn parse_flatpak_permissions(
    app_id: &str,
    name: &str,
    base_ini: &str,
    override_ini: &str,
) -> FlatpakAppPermissions {
    let mut devices = parse_context_list(base_ini, "devices");
    let mut sockets = parse_context_list(base_ini, "sockets");
    let mut filesystems = parse_context_list(base_ini, "filesystems");
    let mut shared = parse_context_list(base_ini, "shared");

    apply_override_list(&mut devices, &parse_context_list(override_ini, "devices"));
    apply_override_list(&mut sockets, &parse_context_list(override_ini, "sockets"));
    apply_override_list(
        &mut filesystems,
        &parse_context_list(override_ini, "filesystems"),
    );
    apply_override_list(&mut shared, &parse_context_list(override_ini, "shared"));

    let camera_allowed = devices.iter().any(|d| d == "all" || d == "camera");
    let microphone_allowed = sockets.iter().any(|s| s == "pulseaudio" || s == "pipewire");
    let host_files_allowed = filesystems
        .iter()
        .any(|f| f == "host" || f.starts_with("host:"));
    let home_files_allowed = host_files_allowed
        || filesystems
            .iter()
            .any(|f| f == "home" || f.starts_with("home:"));
    let network_allowed = shared.iter().any(|s| s == "network");

    FlatpakAppPermissions {
        app_id: app_id.to_string(),
        name: name.to_string(),
        camera_allowed,
        microphone_allowed,
        home_files_allowed,
        host_files_allowed,
        network_allowed,
    }
}

fn parse_context_list(ini: &str, key: &str) -> Vec<String> {
    let mut in_context = false;
    let prefix = format!("{key}=");
    for line in ini.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_context = trimmed == "[Context]";
            continue;
        }
        if in_context && let Some(rest) = trimmed.strip_prefix(&prefix) {
            return rest
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    Vec::new()
}

fn apply_override_list(base: &mut Vec<String>, overrides: &[String]) {
    for raw in overrides {
        if let Some(neg) = raw.strip_prefix('!') {
            let neg_base = neg.split(':').next().unwrap_or(neg);
            base.retain(|item| {
                let item_base = item.split(':').next().unwrap_or(item);
                item_base != neg_base
            });
        } else {
            let tok_base = raw.split(':').next().unwrap_or(raw);
            if !base
                .iter()
                .any(|item| item.split(':').next().unwrap_or(item) == tok_base)
            {
                base.push(raw.clone());
            }
        }
    }
}

/// Applies a live user-level Flatpak sandbox override for `app_id` (takes effect on next app launch).
pub fn set_flatpak_permission(
    app_id: &str,
    kind: FlatpakPermKind,
    allow: bool,
) -> Result<(), String> {
    if app_id.trim().is_empty() || app_id.starts_with('-') {
        return Err("Invalid Flatpak application ID".into());
    }
    let mut args = vec!["override", "--user"];
    match (kind, allow) {
        // Keep GPU acceleration (`dri`) enabled when revoking full device / webcam access.
        (FlatpakPermKind::Camera, false) => {
            args.push("--nodevice=all");
            args.push("--device=dri");
        }
        (FlatpakPermKind::Camera, true) => {
            args.push("--device=all");
        }
        (FlatpakPermKind::Microphone, false) => {
            args.push("--nosocket=pulseaudio");
        }
        (FlatpakPermKind::Microphone, true) => {
            args.push("--socket=pulseaudio");
        }
        (FlatpakPermKind::HomeFiles, false) => {
            args.push("--nofilesystem=home");
        }
        (FlatpakPermKind::HomeFiles, true) => {
            args.push("--filesystem=home");
        }
        (FlatpakPermKind::HostFiles, false) => {
            args.push("--nofilesystem=host");
        }
        (FlatpakPermKind::HostFiles, true) => {
            args.push("--filesystem=host");
        }
    }
    args.push(app_id);

    let out = Command::new("flatpak")
        .args(&args)
        .output()
        .map_err(|e| format!("Failed to invoke flatpak override: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "flatpak override returned non-zero status".into()
        } else {
            stderr
        });
    }
    info!(app_id, ?kind, allow, "Updated Flatpak sandbox override");
    Ok(())
}

// ============================================================================
// 3. Live Camera, Microphone, and Location Status
// ============================================================================

fn query_camera_status() -> CameraPrivacyStatus {
    let mut device_nodes = Vec::new();
    if let Ok(entries) = fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("video") && name[5..].chars().all(|c| c.is_ascii_digit()) {
                device_nodes.push(format!("/dev/{name}"));
            }
        }
    }
    device_nodes.sort();

    let friendly_names = Command::new("wpctl")
        .arg("status")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_wpctl_video_sources(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();

    let active_clients = detect_active_camera_clients();
    CameraPrivacyStatus {
        device_nodes,
        friendly_names,
        active_clients,
    }
}

/// Parses friendly webcam names under `Video -> Sources:` from `wpctl status`.
pub fn parse_wpctl_video_sources(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_video = false;
    let mut in_sources = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed == "Video" {
            in_video = true;
            in_sources = false;
            continue;
        }
        if in_video && trimmed == "Settings" {
            break;
        }
        if !in_video {
            continue;
        }
        if trimmed.contains("Sources:") {
            in_sources = true;
            continue;
        }
        if in_sources
            && (trimmed.contains("Sinks:")
                || trimmed.contains("Devices:")
                || trimmed.contains("Filters:")
                || trimmed.contains("Streams:"))
        {
            in_sources = false;
            continue;
        }
        if !in_sources {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches(['│', '├', '└', '─', ' ', '*'])
            .trim();
        if let Some((_, rest)) = cleaned.split_once('.') {
            let label = rest.trim();
            if !label.is_empty() && !names.iter().any(|n| n == label) {
                names.push(label.to_string());
            }
        }
    }
    names
}

fn detect_active_camera_clients() -> Vec<ActiveDeviceClient> {
    let mut clients = Vec::new();
    let my_pid = std::process::id();
    let Ok(proc_dir) = fs::read_dir("/proc") else {
        return clients;
    };
    for entry in proc_dir.flatten() {
        let pid_str = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid {
            continue;
        }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut matched_dev: Option<String> = None;
        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path()) {
                let t = target.to_string_lossy();
                if t.starts_with("/dev/video") {
                    matched_dev = Some(t.into_owned());
                    break;
                }
            }
        }
        if let Some(dev) = matched_dev {
            let comm = fs::read_to_string(entry.path().join("comm"))
                .unwrap_or_else(|_| format!("PID {pid}"))
                .trim()
                .to_string();
            // Skip wireplumber/pipewire daemon handles if probing metadata; show user apps clearly.
            if matches!(comm.as_str(), "pipewire" | "wireplumber") {
                continue;
            }
            clients.push(ActiveDeviceClient {
                name: comm,
                detail: format!("{dev} (PID {pid})"),
            });
        }
    }
    clients.sort_by(|a, b| a.name.cmp(&b.name));
    clients.dedup_by(|a, b| a.name == b.name && a.detail == b.detail);
    clients
}

fn query_microphone_status() -> MicrophonePrivacyStatus {
    let audio_snap = audio::query_audio_status();
    let active_clients = query_active_mic_recording_clients();
    MicrophonePrivacyStatus {
        available: audio_snap.available,
        default_source_name: audio_snap.default_source_name,
        muted: audio_snap.mic_muted,
        active_clients,
    }
}

fn query_active_mic_recording_clients() -> Vec<ActiveDeviceClient> {
    let Ok(out) = Command::new("pactl").args(["list", "source-outputs"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_pactl_source_outputs(&String::from_utf8_lossy(&out.stdout))
}

/// Parses active microphone recording applications from `pactl list source-outputs`.
pub fn parse_pactl_source_outputs(stdout: &str) -> Vec<ActiveDeviceClient> {
    let mut clients = Vec::new();
    let mut cur_app: Option<String> = None;
    let mut cur_media: Option<String> = None;
    let mut cur_corked = false;

    let flush = |clients: &mut Vec<ActiveDeviceClient>,
                 app: &mut Option<String>,
                 media: &mut Option<String>,
                 corked: &mut bool| {
        if let Some(name) = app.take() {
            let is_monitor = media
                .as_deref()
                .is_some_and(|m| m.to_ascii_lowercase().contains("peak detect"));
            if !is_monitor {
                let detail = if *corked {
                    "Paused".to_string()
                } else {
                    media
                        .take()
                        .unwrap_or_else(|| "Recording microphone".to_string())
                };
                clients.push(ActiveDeviceClient { name, detail });
            }
        }
        *media = None;
        *corked = false;
    };

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Source Output #") {
            flush(&mut clients, &mut cur_app, &mut cur_media, &mut cur_corked);
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Corked:") {
            cur_corked = val.trim().eq_ignore_ascii_case("yes");
        } else if let Some(val) = trimmed.strip_prefix("application.name = ") {
            cur_app = Some(val.trim().trim_matches('"').to_string());
        } else if let Some(val) = trimmed.strip_prefix("media.name = ") {
            cur_media = Some(val.trim().trim_matches('"').to_string());
        }
    }
    flush(&mut clients, &mut cur_app, &mut cur_media, &mut cur_corked);
    clients
}

fn query_location_status(portal_entries: Vec<PortalTableEntry>) -> LocationPrivacyStatus {
    let service_active = is_systemd_unit_active("geoclue");
    let service_installed = service_active
        || Path::new("/usr/libexec/geoclue").exists()
        || Path::new("/usr/lib/geoclue-2.0/geoclue").exists()
        || Command::new("systemctl")
            .args(["cat", "geoclue.service"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    LocationPrivacyStatus {
        service_installed,
        service_active,
        portal_entries,
    }
}

// ============================================================================
// 4. Host Security: Firewall (UFW / firewalld), LUKS, AppArmor, Secure Boot, Keyring
// ============================================================================

fn query_firewall_status() -> FirewallStatus {
    let ufw_bin = find_executable(&["/usr/sbin/ufw", "/sbin/ufw", "/usr/bin/ufw", "ufw"]);
    if ufw_bin.is_some() {
        let ufw_conf = fs::read_to_string("/etc/ufw/ufw.conf").unwrap_or_default();
        let default_ufw = fs::read_to_string("/etc/default/ufw").unwrap_or_default();
        return parse_ufw_config(&ufw_conf, &default_ufw);
    }

    let fw_cmd = find_executable(&["/usr/bin/firewall-cmd", "firewall-cmd"]);
    if fw_cmd.is_some() {
        let active = is_systemd_unit_active("firewalld");
        return FirewallStatus {
            backend: "firewalld".into(),
            available: true,
            enabled: active,
            default_incoming: if active { "Deny".into() } else { "Allow".into() },
            default_outgoing: "Allow".into(),
            rules: Vec::new(),
        };
    }

    FirewallStatus {
        backend: "none".into(),
        available: false,
        enabled: false,
        default_incoming: "Unavailable".into(),
        default_outgoing: "Unavailable".into(),
        rules: Vec::new(),
    }
}

/// Parses `/etc/ufw/ufw.conf` and `/etc/default/ufw` without requiring root privileges.
pub fn parse_ufw_config(ufw_conf: &str, default_ufw: &str) -> FirewallStatus {
    let mut enabled = false;
    for line in ufw_conf.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("ENABLED=") {
            let clean = v.trim().trim_matches('"').trim_matches('\'');
            enabled = clean.eq_ignore_ascii_case("yes") || clean == "1";
        }
    }
    let mut default_incoming = "Deny".to_string();
    let mut default_outgoing = "Allow".to_string();
    for line in default_ufw.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("DEFAULT_INPUT_POLICY=") {
            default_incoming = normalize_ufw_policy(v);
        } else if let Some(v) = t.strip_prefix("DEFAULT_OUTPUT_POLICY=") {
            default_outgoing = normalize_ufw_policy(v);
        }
    }
    FirewallStatus {
        backend: "ufw".into(),
        available: true,
        enabled,
        default_incoming,
        default_outgoing,
        rules: Vec::new(),
    }
}

fn normalize_ufw_policy(raw: &str) -> String {
    match raw
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_ascii_uppercase()
        .as_str()
    {
        "DROP" | "DENY" => "Deny".into(),
        "REJECT" => "Reject".into(),
        "ACCEPT" | "ALLOW" => "Allow".into(),
        other if !other.is_empty() => other.to_string(),
        _ => "Unknown".into(),
    }
}

/// Enables or disables the system firewall using PolicyKit (`pkexec`).
pub fn set_firewall_enabled(enabled: bool) -> Result<(), String> {
    if let Some(ufw) = find_executable(&["/usr/sbin/ufw", "/sbin/ufw", "/usr/bin/ufw", "ufw"]) {
        let mut args = vec![ufw.as_str()];
        if enabled {
            args.extend(["--force", "enable"]);
        } else {
            args.push("disable");
        }
        return run_pkexec(&args).map(|_| ());
    }
    if find_executable(&["/usr/bin/firewall-cmd", "firewall-cmd"]).is_some() {
        let args = if enabled {
            vec!["systemctl", "enable", "--now", "firewalld"]
        } else {
            vec!["systemctl", "disable", "--now", "firewalld"]
        };
        return run_pkexec(&args).map(|_| ());
    }
    Err("No supported firewall (UFW or firewalld) is installed on this system.".into())
}

/// Updates UFW's default incoming policy (`deny` vs `allow`) via PolicyKit (`pkexec`).
pub fn set_firewall_incoming_policy(deny: bool) -> Result<(), String> {
    let Some(ufw) = find_executable(&["/usr/sbin/ufw", "/sbin/ufw", "/usr/bin/ufw", "ufw"]) else {
        return Err("UFW is not installed on this system.".into());
    };
    let policy = if deny { "deny" } else { "allow" };
    run_pkexec(&[ufw.as_str(), "default", policy, "incoming"]).map(|_| ())
}

/// Reads active UFW rules via PolicyKit (`pkexec ufw status numbered`).
pub fn query_firewall_rules_privileged() -> Result<Vec<String>, String> {
    let Some(ufw) = find_executable(&["/usr/sbin/ufw", "/sbin/ufw", "/usr/bin/ufw", "ufw"]) else {
        return Err("UFW is not installed on this system.".into());
    };
    let stdout = run_pkexec(&[ufw.as_str(), "status", "numbered"])?;
    let mut rules = Vec::new();
    let mut past_header = false;
    for line in stdout.lines() {
        let t = line.trim();
        if t.starts_with("--") {
            past_header = true;
            continue;
        }
        if past_header && !t.is_empty() {
            rules.push(t.to_string());
        }
    }
    Ok(rules)
}

fn run_pkexec(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pkexec")
        .args(args)
        .output()
        .map_err(|e| format!("PolicyKit authorization failed to launch: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let code = out.status.code().unwrap_or(1);
    if code == 126 || code == 127 {
        return Err("Authentication cancelled".into());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Err(if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("Privileged command exited with code {code}")
    })
}

#[derive(Debug, Deserialize)]
struct LsblkRoot {
    #[serde(default)]
    blockdevices: Vec<LsblkDev>,
}

#[derive(Debug, Deserialize)]
struct LsblkDev {
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    dev_type: String,
    #[serde(default)]
    fstype: Option<String>,
    #[serde(default)]
    mountpoint: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    children: Vec<LsblkDev>,
}

fn query_disk_encryption_status() -> DiskEncryptionStatus {
    let Ok(out) = Command::new("lsblk")
        .args(["-J", "-o", "NAME,TYPE,FSTYPE,MOUNTPOINT,SIZE"])
        .output()
    else {
        return DiskEncryptionStatus::default();
    };
    if !out.status.success() {
        return DiskEncryptionStatus::default();
    }
    parse_lsblk_encryption_json(&String::from_utf8_lossy(&out.stdout))
}

/// Parses `lsblk -J -o NAME,TYPE,FSTYPE,MOUNTPOINT,SIZE` to detect LUKS / dm-crypt encryption.
pub fn parse_lsblk_encryption_json(raw_json: &str) -> DiskEncryptionStatus {
    let Ok(parsed) = serde_json::from_str::<LsblkRoot>(raw_json) else {
        return DiskEncryptionStatus::default();
    };
    let mut status = DiskEncryptionStatus::default();

    fn walk(dev: &LsblkDev, ancestor_encrypted: bool, out: &mut DiskEncryptionStatus) {
        let is_crypt = dev.dev_type.eq_ignore_ascii_case("crypt")
            || dev
                .fstype
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case("crypto_luks"));
        let encrypted_here = ancestor_encrypted || is_crypt;

        if is_crypt && !dev.name.is_empty() {
            let label = match &dev.size {
                Some(sz) if !sz.is_empty() => format!("/dev/mapper/{} ({sz})", dev.name),
                _ => dev.name.clone(),
            };
            if !out.encrypted_volumes.contains(&label) {
                out.encrypted_volumes.push(label);
            }
        }

        if let Some(mp) = dev.mountpoint.as_deref() {
            if mp == "/" {
                out.root_encrypted = encrypted_here;
                out.root_device = dev.name.clone();
                out.root_fstype = dev.fstype.clone().unwrap_or_else(|| "unknown".into());
                out.root_size = dev.size.clone().unwrap_or_default();
            } else if mp == "/home" {
                out.home_separate = true;
                out.home_encrypted = encrypted_here;
            }
        }

        for child in &dev.children {
            walk(child, encrypted_here, out);
        }
    }

    for dev in &parsed.blockdevices {
        walk(dev, false, &mut status);
    }
    if !status.home_separate {
        status.home_encrypted = status.root_encrypted;
    }
    status
}

fn query_mac_framework() -> (String, bool, String) {
    if let Ok(raw) = fs::read_to_string("/sys/module/apparmor/parameters/enabled") {
        let on = raw.trim().eq_ignore_ascii_case("Y");
        return (
            "AppArmor".into(),
            on,
            if on {
                "Kernel Mandatory Access Control active".into()
            } else {
                "AppArmor module loaded but disabled".into()
            },
        );
    }
    if let Ok(out) = Command::new("aa-enabled").output() {
        let on = out.status.success();
        return (
            "AppArmor".into(),
            on,
            if on {
                "Kernel Mandatory Access Control active".into()
            } else {
                "Disabled".into()
            },
        );
    }
    if let Ok(raw) = fs::read_to_string("/sys/fs/selinux/enforce") {
        let enforcing = raw.trim() == "1";
        return (
            "SELinux".into(),
            enforcing,
            if enforcing {
                "Enforcing mode active".into()
            } else {
                "Permissive mode".into()
            },
        );
    }
    ("Mandatory Access Control".into(), false, "Not detected".into())
}

fn query_secure_boot() -> (bool, bool, String) {
    if let Ok(entries) = fs::read_dir("/sys/firmware/efi/efivars") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("SecureBoot-")
                && let Ok(bytes) = fs::read(entry.path())
                && let Some(&flag) = bytes.last()
            {
                let enabled = flag == 1;
                return (
                    true,
                    enabled,
                    if enabled { "Enabled".into() } else { "Disabled".into() },
                );
            }
        }
    }
    if let Ok(out) = Command::new("mokutil").arg("--sb-state").output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        let enabled = txt.contains("secureboot enabled");
        return (
            true,
            enabled,
            if enabled { "Enabled".into() } else { "Disabled".into() },
        );
    }
    (false, false, "Unavailable (Legacy BIOS)".into())
}

fn query_keyring_status() -> (bool, String) {
    let Ok(conn) = Connection::session() else {
        return (false, "Session D-Bus unavailable".into());
    };
    let Ok(dbus) = Proxy::new(
        &conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    ) else {
        return (false, "Unavailable".into());
    };
    let has_owner = dbus
        .call::<_, _, bool>("NameHasOwner", &("org.freedesktop.secrets",))
        .unwrap_or(false);
    if !has_owner {
        return (false, "No Secret Service active".into());
    }
    let provider = dbus
        .call::<_, _, u32>("GetConnectionUnixProcessID", &("org.freedesktop.secrets",))
        .ok()
        .and_then(|pid| fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|comm| {
            if comm.contains("gnome-keyring") {
                "GNOME Keyring".to_string()
            } else if comm.contains("kwallet") {
                "KWallet".to_string()
            } else if comm.contains("keepassxc") {
                "KeePassXC".to_string()
            } else {
                comm
            }
        })
        .unwrap_or_else(|| "Secret Service".into());
    (true, provider)
}

fn is_systemd_unit_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .is_ok_and(|s| s.success())
}

fn find_executable(candidates: &[&str]) -> Option<String> {
    for &c in candidates {
        if c.contains('/') {
            if Path::new(c).is_file() {
                return Some(c.to_string());
            }
        } else if Command::new("which")
            .arg(c)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return Some(c.to_string());
        }
    }
    None
}

// ============================================================================
// 5. Desktop History: Clipboard & Recent Files
// ============================================================================

/// Returns the number of entries persisted in NEON DE's clipboard history file.
pub fn clipboard_history_count() -> usize {
    let store = clipboard::ClipboardStore::new();
    store.len()
}

/// Clears all persisted NEON DE clipboard history entries AND the active Wayland clipboard.
pub fn clear_clipboard_history_disk() -> Result<usize, String> {
    let store = clipboard::ClipboardStore::new();
    let count = store.len();
    let _ = store.clear_all();
    clipboard::clear_wayland_clipboard();
    info!(count, "Cleared NEON DE clipboard history");
    Ok(count)
}

/// Resolves the standard Freedesktop recent-files XBEL path (`~/.local/share/recently-used.xbel`).
pub fn default_recent_files_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("recently-used.xbel")
}

/// Counts `<bookmark` entries in `~/.local/share/recently-used.xbel`.
pub fn recent_files_count() -> usize {
    let path = default_recent_files_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return 0;
    };
    count_xbel_bookmarks(&raw)
}

/// Counts Freedesktop XBEL `<bookmark ...>` entries in an XML document.
pub fn count_xbel_bookmarks(xml: &str) -> usize {
    xml.matches("<bookmark ").count() + xml.matches("<bookmark>").count()
}

/// Clears `~/.local/share/recently-used.xbel` atomically with a clean empty XBEL document.
pub fn clear_recent_files() -> Result<usize, String> {
    let path = default_recent_files_path();
    let prev_count = fs::read_to_string(&path)
        .map(|s| count_xbel_bookmarks(&s))
        .unwrap_or(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating XDG data dir: {e}"))?;
    }
    const EMPTY_XBEL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n      xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"\n      xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"\n></xbel>\n";
    let tmp = path.with_extension("xbel.tmp");
    {
        let mut f = File::create(&tmp).map_err(|e| format!("Failed writing recent files: {e}"))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        f.write_all(EMPTY_XBEL.as_bytes())
            .map_err(|e| format!("Failed writing recent files: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Failed syncing recent files: {e}"))?;
    }
    fs::rename(&tmp, &path).map_err(|e| format!("Failed replacing recent files: {e}"))?;
    info!(prev_count, "Cleared Freedesktop recent files list");
    Ok(prev_count)
}

/// Updates `gtk-recent-files-enabled` across GTK 3/4 `settings.ini` files safely.
pub fn sync_gtk_recent_files_enabled(enabled: bool) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let val = if enabled { "1" } else { "0" };
    let max_age = if enabled { "30" } else { "0" };
    for dir in ["gtk-3.0", "gtk-4.0"] {
        let ini_path = home.join(".config").join(dir).join("settings.ini");
        let existing = fs::read_to_string(&ini_path).unwrap_or_else(|_| "[Settings]\n".into());
        let updated = upsert_ini_keys(
            &existing,
            &[
                ("gtk-recent-files-enabled", val),
                ("gtk-recent-files-max-age", max_age),
            ],
        );
        if let Some(parent) = ini_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&ini_path, updated);
    }
}

fn upsert_ini_keys(content: &str, pairs: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    if !lines.iter().any(|l| l.trim() == "[Settings]") {
        lines.insert(0, "[Settings]".to_string());
    }
    for &(key, value) in pairs {
        let prefix = format!("{key}=");
        if let Some(slot) = lines.iter_mut().find(|l| {
            let t = l.trim();
            t.starts_with(&prefix)
                || t.split_once('=')
                    .is_some_and(|(k, _)| k.trim() == key)
        }) {
            *slot = format!("{key}={value}");
        } else {
            lines.push(format!("{key}={value}"));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

// ============================================================================
// 6. Local Account Password Change (PAM /usr/bin/passwd over POSIX PTY)
// ============================================================================

/// Evaluates local password strength `(score 0..=4, label)` purely for UI guidance.
pub fn evaluate_password_strength(pw: &str) -> (u8, &'static str) {
    let len = pw.chars().count();
    if len == 0 {
        return (0, "");
    }
    if len < 6 {
        return (1, "Too short");
    }
    let has_lower = pw.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = pw.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = pw.chars().any(|c| c.is_ascii_digit());
    let has_symbol = pw.chars().any(|c| !c.is_alphanumeric());
    let classes = [has_lower, has_upper, has_digit, has_symbol]
        .into_iter()
        .filter(|&b| b)
        .count();

    if len >= 12 && classes >= 3 {
        (4, "Strong")
    } else if len >= 8 && classes >= 2 {
        (3, "Good")
    } else if len >= 8 || classes >= 2 {
        (2, "Fair")
    } else {
        (1, "Weak")
    }
}

/// Changes the current Linux user's login password natively via `/usr/bin/passwd` (PAM) over
/// an isolated POSIX pseudo-terminal. Never exposes passwords in command arguments, environment
/// variables, or temporary files.
pub fn change_current_user_password(current_pw: &str, new_pw: &str) -> Result<(), String> {
    if current_pw.is_empty() {
        return Err("Enter your current password.".into());
    }
    if new_pw.is_empty() {
        return Err("Enter a new password.".into());
    }
    if current_pw == new_pw {
        return Err("New password must be different from your current password.".into());
    }
    if current_pw.contains(['\n', '\r', '\0']) || new_pw.contains(['\n', '\r', '\0']) {
        return Err("Password cannot contain line breaks.".into());
    }

    let passwd_bin =
        find_executable(&["/usr/bin/passwd", "/bin/passwd", "passwd"]).ok_or_else(|| {
            "System `passwd` utility was not found.".to_string()
        })?;

    // Open POSIX PTY master cleanly without needing `-lutil`.
    let master_raw = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if master_raw < 0 {
        return Err(format!(
            "Failed to allocate terminal for PAM authentication: {}",
            std::io::Error::last_os_error()
        ));
    }
    let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };

    if unsafe { libc::grantpt(master_fd.as_raw_fd()) } != 0
        || unsafe { libc::unlockpt(master_fd.as_raw_fd()) } != 0
    {
        return Err("Failed to initialize pseudo-terminal for PAM.".into());
    }

    let mut ptn: libc::c_int = 0;
    if unsafe { libc::ioctl(master_fd.as_raw_fd(), libc::TIOCGPTN, &mut ptn) } != 0 {
        return Err("Failed to resolve PTY slave device.".into());
    }
    let slave_path = format!("/dev/pts/{ptn}");
    let slave_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&slave_path)
        .map_err(|e| format!("Failed to open PTY slave {slave_path}: {e}"))?;

    // Disable local echo on the PTY slave so secrets never echo back into our transcript buffer.
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(slave_file.as_raw_fd(), &mut tio) == 0 {
            tio.c_lflag &= !(libc::ECHO | libc::ECHONL);
            let _ = libc::tcsetattr(slave_file.as_raw_fd(), libc::TCSANOW, &tio);
        }
    }

    let slave_out = slave_file
        .try_clone()
        .map_err(|e| format!("PTY stdout clone failed: {e}"))?;
    let slave_err = slave_file
        .try_clone()
        .map_err(|e| format!("PTY stderr clone failed: {e}"))?;

    let mut cmd = Command::new(&passwd_bin);
    cmd.env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::from(slave_file))
        .stdout(Stdio::from(slave_out))
        .stderr(Stdio::from(slave_err));

    // Safety: setsid + TIOCSCTTY are async-signal-safe and attach the PTY as controlling tty for PAM.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let _ = libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to launch passwd: {e}"))?;

    // Set master non-blocking for safe poll-driven I/O.
    unsafe {
        let flags = libc::fcntl(master_fd.as_raw_fd(), libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(master_fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }

    let mut master_file = File::from(master_fd);
    let mut transcript = String::new();
    let mut prompt_buf = String::new();
    let mut stage: u8 = 0; // 0 = waiting current, 1 = waiting new, 2 = waiting retype, 3 = done
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut read_buf = [0u8; 512];

    let mut early_error: Option<String> = None;

    loop {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Timed out waiting for PAM password confirmation.".into());
        }

        let mut pfd = libc::pollfd {
            fd: master_file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let poll_rc = unsafe { libc::poll(&mut pfd, 1, 80) };
        if poll_rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
            match master_file.read(&mut read_buf) {
                Ok(n) if n > 0 => {
                    let chunk = String::from_utf8_lossy(&read_buf[..n]);
                    transcript.push_str(&chunk);
                    prompt_buf.push_str(&chunk);

                    if let Some(action) = classify_passwd_prompt(&prompt_buf, stage) {
                        match action {
                            PasswdAction::SendCurrent => {
                                let _ = write_secret_line(&mut master_file, current_pw);
                                stage = 1;
                                prompt_buf.clear();
                            }
                            PasswdAction::SendNew => {
                                let _ = write_secret_line(&mut master_file, new_pw);
                                stage = 2;
                                prompt_buf.clear();
                            }
                            PasswdAction::SendRetype => {
                                let _ = write_secret_line(&mut master_file, new_pw);
                                stage = 3;
                                prompt_buf.clear();
                            }
                            PasswdAction::AbortWithError(msg) => {
                                early_error = Some(msg);
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }

        if let Ok(Some(status)) = child.try_wait() {
            // Drain any final PAM message written just before exit.
            loop {
                match master_file.read(&mut read_buf) {
                    Ok(n) if n > 0 => transcript.push_str(&String::from_utf8_lossy(&read_buf[..n])),
                    _ => break,
                }
            }
            if status.success() {
                info!("User account password updated successfully via PAM");
                return Ok(());
            }
            return Err(extract_passwd_error(&transcript));
        }
    }

    if let Some(err) = early_error {
        return Err(err);
    }
    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        _ => Err(extract_passwd_error(&transcript)),
    }
}

fn write_secret_line(file: &mut File, secret: &str) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(secret.len() + 1);
    bytes.extend_from_slice(secret.as_bytes());
    bytes.push(b'\n');
    let res = file.write_all(&bytes).and_then(|_| file.flush());
    // Scrub temporary buffer before deallocation.
    for b in &mut bytes {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    res
}

#[derive(Debug, PartialEq, Eq)]
enum PasswdAction {
    SendCurrent,
    SendNew,
    SendRetype,
    AbortWithError(String),
}

fn classify_passwd_prompt(prompt: &str, stage: u8) -> Option<PasswdAction> {
    let low = prompt.to_ascii_lowercase();
    if low.contains("bad password") {
        // Extract the exact PAM rejection reason (e.g. "BAD PASSWORD: The password is shorter than 8 characters").
        let reason = prompt
            .lines()
            .find(|l| l.to_ascii_lowercase().contains("bad password"))
            .map(|l| l.trim().trim_start_matches("BAD PASSWORD:").trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Password rejected by system password policy.".into());
        return Some(PasswdAction::AbortWithError(reason));
    }
    if stage == 0 && low.contains("current") && low.contains("password:") {
        return Some(PasswdAction::SendCurrent);
    }
    if stage == 1
        && low.contains("new password:")
        && !low.contains("retype")
        && !low.contains("confirm")
    {
        return Some(PasswdAction::SendNew);
    }
    if stage == 2
        && (low.contains("retype") || low.contains("confirm") || low.contains("again"))
        && low.contains("password:")
    {
        return Some(PasswdAction::SendRetype);
    }
    // If PAM loops back to asking for Current or New password after we already answered it, abort cleanly.
    if stage >= 2 && low.contains("new password:") && !low.contains("retype") {
        return Some(PasswdAction::AbortWithError(extract_passwd_error(prompt)));
    }
    None
}

fn extract_passwd_error(transcript: &str) -> String {
    for line in transcript.lines().rev() {
        let t = line.trim();
        let low = t.to_ascii_lowercase();
        if t.is_empty()
            || low.starts_with("changing password for")
            || low == "current password:"
            || low == "new password:"
            || low == "retype new password:"
        {
            continue;
        }
        if low.contains("authentication token manipulation")
            || low.contains("authentication failure")
            || low.contains("incorrect")
        {
            return "Current password is incorrect or PAM authentication failed.".into();
        }
        if low.contains("bad password") {
            let clean = t
                .split_once(':')
                .map(|(_, r)| r.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(t);
            return format!("Password rejected: {clean}");
        }
        return t.to_string();
    }
    "Could not update password. Verify your current password and system password policy.".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ufw_config_and_policies() {
        let conf = "# comment\nENABLED=yes\nLOGLEVEL=low\n";
        let def = "DEFAULT_INPUT_POLICY=\"DROP\"\nDEFAULT_OUTPUT_POLICY=\"ACCEPT\"\n";
        let st = parse_ufw_config(conf, def);
        assert!(st.available);
        assert!(st.enabled);
        assert_eq!(st.backend, "ufw");
        assert_eq!(st.default_incoming, "Deny");
        assert_eq!(st.default_outgoing, "Allow");

        let off = parse_ufw_config("ENABLED=no\n", "DEFAULT_INPUT_POLICY=\"ACCEPT\"\n");
        assert!(!off.enabled);
        assert_eq!(off.default_incoming, "Allow");
    }

    #[test]
    fn parses_lsblk_luks_and_unencrypted_layouts() {
        let unencrypted = r#"{
            "blockdevices": [{
                "name": "nvme0n1", "type": "disk", "fstype": null, "mountpoint": null, "size": "512G",
                "children": [
                    {"name": "nvme0n1p5", "type": "part", "fstype": "ext4", "mountpoint": "/", "size": "200G"}
                ]
            }]
        }"#;
        let st = parse_lsblk_encryption_json(unencrypted);
        assert!(!st.root_encrypted);
        assert_eq!(st.root_device, "nvme0n1p5");
        assert_eq!(st.root_fstype, "ext4");
        assert!(st.encrypted_volumes.is_empty());

        let encrypted = r#"{
            "blockdevices": [{
                "name": "nvme0n1", "type": "disk", "size": "512G",
                "children": [{
                    "name": "nvme0n1p2", "type": "part", "fstype": "crypto_LUKS", "size": "500G",
                    "children": [{
                        "name": "cryptroot", "type": "crypt", "fstype": "btrfs", "mountpoint": "/", "size": "500G"
                    }]
                }]
            }]
        }"#;
        let st_enc = parse_lsblk_encryption_json(encrypted);
        assert!(st_enc.root_encrypted);
        assert!(st_enc.home_encrypted);
        assert_eq!(st_enc.root_device, "cryptroot");
        assert!(!st_enc.encrypted_volumes.is_empty());
    }

    #[test]
    fn merges_flatpak_base_permissions_and_user_overrides() {
        let base = "\
[Context]
shared=network;ipc;
sockets=wayland;pulseaudio;fallback-x11;
devices=all;
filesystems=host;xdg-run/pipewire-0;
";
        let ovr = "\
[Context]
sockets=!pulseaudio;
devices=!all;dri;
filesystems=!host;home;
";
        let p = parse_flatpak_permissions("com.obsproject.Studio", "OBS Studio", base, ovr);
        assert!(!p.camera_allowed);
        assert!(!p.microphone_allowed);
        assert!(!p.host_files_allowed);
        assert!(p.home_files_allowed);
        assert!(p.network_allowed);
    }

    #[test]
    fn parses_wpctl_video_sources_and_pactl_source_outputs() {
        let wpctl = "\
Audio
 └─ Sources:
    * 57. Internal Microphone [vol: 1.00]
Video
 ├─ Devices:
 │      34. HD User Facing [v4l2]
 ├─ Sources:
 │  *   61. HD User Facing (V4L2)
Settings
";
        assert_eq!(
            parse_wpctl_video_sources(wpctl),
            vec!["HD User Facing (V4L2)".to_string()]
        );

        let pactl = "\
Source Output #42
\tCorked: no
\tProperties:
\t\tapplication.name = \"OBS Studio\"
\t\tmedia.name = \"Mic/Aux\"
Source Output #43
\tCorked: no
\tProperties:
\t\tapplication.name = \"PulseAudio Volume Control\"
\t\tmedia.name = \"Peak detect\"
";
        let clients = parse_pactl_source_outputs(pactl);
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].name, "OBS Studio");
        assert_eq!(clients[0].detail, "Mic/Aux");
    }

    #[test]
    fn counts_xbel_bookmarks_and_classifies_passwd_prompts() {
        let xml = "<xbel><bookmark href=\"file:///a\"/><bookmark href=\"file:///b\"/></xbel>";
        assert_eq!(count_xbel_bookmarks(xml), 2);

        assert_eq!(
            classify_passwd_prompt("Changing password for satyajit.\nCurrent password: ", 0),
            Some(PasswdAction::SendCurrent)
        );
        assert_eq!(
            classify_passwd_prompt("New password: ", 1),
            Some(PasswdAction::SendNew)
        );
        assert_eq!(
            classify_passwd_prompt("Retype new password: ", 2),
            Some(PasswdAction::SendRetype)
        );
        assert!(matches!(
            classify_passwd_prompt("BAD PASSWORD: The password is shorter than 8 characters\nNew password:", 2),
            Some(PasswdAction::AbortWithError(msg)) if msg.contains("shorter than 8")
        ));
    }

    #[test]
    fn password_strength_and_ini_upsert_work_cleanly() {
        assert_eq!(evaluate_password_strength("").0, 0);
        assert_eq!(evaluate_password_strength("abc").0, 1);
        assert_eq!(evaluate_password_strength("NeonDesktop1!").0, 4);

        let updated = upsert_ini_keys(
            "[Settings]\ngtk-theme-name=adw-gtk3\ngtk-recent-files-enabled=1\n",
            &[("gtk-recent-files-enabled", "0"), ("gtk-recent-files-max-age", "0")],
        );
        assert!(updated.contains("gtk-theme-name=adw-gtk3"));
        assert!(updated.contains("gtk-recent-files-enabled=0"));
        assert!(updated.contains("gtk-recent-files-max-age=0"));
    }
}
