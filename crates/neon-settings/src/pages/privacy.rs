//! macOS System Settings–style **Privacy & Security** page with clean inset grouped lists,
//! real installed app icons, accessible semantic status indicators, and drill-down subpages.
//!
//! Every control is backed by real Linux / NEON DE subsystems:
//! - XDG Portal PermissionStore (`org.freedesktop.impl.portal.PermissionStore`)
//! - Flatpak user sandbox overrides (`flatpak override --user`)
//! - Live PipeWire / V4L2 camera & microphone state + master mic mute
//! - NEON DE Auto-Lock, Lock-on-Sleep, Notification privacy, Clipboard & Recent Files
//! - UFW / firewalld PolicyKit-authenticated controls & rule inspection
//! - LUKS Disk Encryption, AppArmor/SELinux, UEFI Secure Boot, Login Keyring
//! - Native PAM account password change over an isolated POSIX PTY

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use gtk4::{
    Align, Box as GtkBox, Button, DropDown, Entry, EventControllerKey, IconTheme, Image, Label,
    Orientation, PasswordEntry, PolicyType, ProgressBar, ScrolledWindow, Spinner, Stack,
    StackTransitionType, StringList, Switch, Window, WindowHandle, accessible, gdk, glib, pango,
    prelude::*,
};
use neon_ipc::{IpcPayload, IpcRequest, IpcResult, ScreencastTarget};
use neon_system::{
    apps, audio,
    security::{self, FlatpakPermKind, PrivacySecuritySnapshot, evaluate_password_strength},
};

use crate::{
    pages::profile,
    state::{SettingsController, send_ipc_socket},
    ui::{
        append_rows, boxed_card, clamp_dropdown, confirm_action_dialog, row_separator, run_async,
        section_heading, setting_row, toggle_row,
    },
};

const AUTO_LOCK_PRESETS: &[(u32, &str)] = &[
    (0, "Never"),
    (60, "1 minute"),
    (120, "2 minutes"),
    (300, "5 minutes"),
    (600, "10 minutes"),
    (900, "15 minutes"),
    (1800, "30 minutes"),
    (3600, "1 hour"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrivacySubpage {
    Overview,
    Location,
    Camera,
    Microphone,
    ScreenRecording,
    FilesAndFolders,
    Notifications,
    Firewall,
    DiskEncryption,
    LockAndPassword,
    History,
    SystemProtection,
}

impl PrivacySubpage {
    const fn title(self) -> &'static str {
        match self {
            Self::Overview => "Privacy & Security",
            Self::Location => "Location Services",
            Self::Camera => "Camera",
            Self::Microphone => "Microphone",
            Self::ScreenRecording => "Screen Recording",
            Self::FilesAndFolders => "Files & Folders",
            Self::Notifications => "Notifications",
            Self::Firewall => "Firewall",
            Self::DiskEncryption => "Disk Encryption",
            Self::LockAndPassword => "Lock Screen & Password",
            Self::History => "Clipboard & Recent Files",
            Self::SystemProtection => "System Protection",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Overview => "security-high-symbolic",
            Self::Location => "mark-location-symbolic",
            Self::Camera => "camera-web-symbolic",
            Self::Microphone => "audio-input-microphone-symbolic",
            Self::ScreenRecording => "video-display-symbolic",
            Self::FilesAndFolders => "folder-symbolic",
            Self::Notifications => "preferences-system-notifications-symbolic",
            Self::Firewall => "security-high-symbolic",
            Self::DiskEncryption => "drive-harddisk-symbolic",
            Self::LockAndPassword => "system-lock-screen-symbolic",
            Self::History => "edit-paste-symbolic",
            Self::SystemProtection => "emblem-system-symbolic",
        }
    }
}

#[derive(Clone)]
struct PrivacyView {
    ctrl: Rc<SettingsController>,
    scroller: ScrolledWindow,
    stack: Stack,
    overview_box: GtkBox,
    detail_box: GtkBox,
    active_subpage: Rc<Cell<PrivacySubpage>>,
    snapshot: Rc<RefCell<Option<PrivacySecuritySnapshot>>>,
    screencast_target: Rc<RefCell<Option<ScreencastTarget>>>,
    icon_map: Rc<RefCell<Option<HashMap<String, String>>>>,
    firewall_rules: Rc<RefCell<Option<Vec<String>>>>,
    fw_busy: Rc<Cell<bool>>,
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::SlideLeftRight);
    stack.set_transition_duration(180);
    stack.set_hhomogeneous(true);
    stack.set_vhomogeneous(false);
    stack.set_hexpand(true);

    let overview_box = GtkBox::new(Orientation::Vertical, 2);
    overview_box.add_css_class("settings-content-clamp");
    overview_box.set_hexpand(true);

    let detail_box = GtkBox::new(Orientation::Vertical, 2);
    detail_box.add_css_class("settings-content-clamp");
    detail_box.set_hexpand(true);

    stack.add_named(&overview_box, Some("overview"));
    stack.add_named(&detail_box, Some("detail"));
    stack.set_visible_child_name("overview");

    let scroller = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::External)
        .vscrollbar_policy(PolicyType::Automatic)
        .propagate_natural_width(false)
        .hexpand(true)
        .vexpand(true)
        .child(&stack)
        .build();

    let view = PrivacyView {
        ctrl: Rc::clone(&ctrl),
        scroller: scroller.clone(),
        stack,
        overview_box,
        detail_box,
        active_subpage: Rc::new(Cell::new(PrivacySubpage::Overview)),
        snapshot: Rc::new(RefCell::new(None)),
        screencast_target: Rc::new(RefCell::new(None)),
        icon_map: Rc::new(RefCell::new(None)),
        firewall_rules: Rc::new(RefCell::new(None)),
        fw_busy: Rc::new(Cell::new(false)),
    };

    // Wire the main window's `<` Back button, `Alt+Left`, and `Escape` to pop active subpages.
    {
        let v = view.clone();
        ctrl.register_subpage_back(
            "privacy",
            Rc::new(move || {
                if v.active_subpage.get() != PrivacySubpage::Overview {
                    v.go_overview();
                    true
                } else {
                    false
                }
            }),
        );
    }

    view.render_loading();
    view.refresh_async();
    scroller
}

impl PrivacyView {
    fn refresh_async(&self) {
        let sock = self.ctrl.ipc_socket.clone();
        let load_icons = self.icon_map.borrow().is_none();
        let v = self.clone();
        run_async(
            move || {
                let snap = security::query_privacy_security_snapshot();
                let sc_target = match send_ipc_socket(&sock, IpcRequest::GetScreencastTarget) {
                    Ok(IpcResult::Ok {
                        payload: IpcPayload::ScreencastTarget { target },
                    }) => Some(target),
                    _ => None,
                };
                let icons = if load_icons {
                    Some(build_icon_lookup_map())
                } else {
                    None
                };
                (snap, sc_target, icons)
            },
            move |(snap, sc_target, icons)| {
                *v.snapshot.borrow_mut() = Some(snap);
                *v.screencast_target.borrow_mut() = sc_target;
                if let Some(map) = icons {
                    *v.icon_map.borrow_mut() = Some(map);
                }
                v.render_current();
            },
        );
    }

    fn open_subpage(&self, page: PrivacySubpage) {
        self.active_subpage.set(page);
        self.render_detail(page, false);
        self.stack.set_visible_child_name("detail");
        self.scroller.vadjustment().set_value(0.0);
        self.ctrl.notify_subpage_header(Some(page.title()));
        // Avoid landing initial focus directly on a destructive button such as Revoke…
        let win = self.ctrl.window.clone();
        glib::idle_add_local_once(move || {
            gtk4::prelude::GtkWindowExt::set_focus(&win, gtk4::Widget::NONE);
        });
    }

    fn go_overview(&self) {
        self.active_subpage.set(PrivacySubpage::Overview);
        self.render_overview();
        self.stack.set_visible_child_name("overview");
        self.scroller.vadjustment().set_value(0.0);
        self.ctrl.notify_subpage_header(None);
    }

    fn render_current(&self) {
        let cur = self.active_subpage.get();
        if cur == PrivacySubpage::Overview {
            self.render_overview();
        } else {
            self.render_detail(cur, true);
        }
    }

    fn render_loading(&self) {
        clear_children(&self.overview_box);
        let card = boxed_card();
        let spin = Spinner::new();
        spin.start();
        card.append(&setting_row("Loading Privacy & Security…", "", &spin));
        self.overview_box.append(&card);
    }

    fn app_icon(&self, app_id: &str, display_name: &str) -> Image {
        let map_ref = self.icon_map.borrow();
        match map_ref.as_ref() {
            Some(map) => build_app_icon(app_id, display_name, map),
            None => build_fallback_app_icon(),
        }
    }

    // =========================================================================
    // OVERVIEW PAGE (2 compact macOS inset grouped sections)
    // =========================================================================

    fn render_overview(&self) {
        clear_children(&self.overview_box);
        let Some(snap) = self.snapshot.borrow().clone() else {
            self.render_loading();
            return;
        };
        let cfg = self.ctrl.config.borrow().clone();

        // ── Section 1: Privacy ───────────────────────────────────────────────
        self.overview_box.append(&section_heading("Privacy"));
        let priv_card = boxed_card();

        let loc_trailing = if snap.location.service_active {
            if snap.location.portal_entries.is_empty() {
                status_text_widget("On")
            } else {
                status_text_widget(&plural_apps(snap.location.portal_entries.len()))
            }
        } else {
            status_text_widget("Off")
        };

        let mut cam_ids = HashSet::new();
        for a in &snap.flatpak_apps {
            if a.camera_allowed {
                cam_ids.insert(a.app_id.to_ascii_lowercase());
            }
        }
        for e in &snap.camera_portal_entries {
            if e.allowed {
                cam_ids.insert(e.app_id.to_ascii_lowercase());
            }
        }
        let cam_allowed = cam_ids.len();
        let cam_trailing = if !snap.camera.active_clients.is_empty() {
            status_indicator(Some("ok"), "In Use")
        } else if snap.camera.device_nodes.is_empty() {
            status_indicator(None, "Unavailable")
        } else if cam_allowed > 0 {
            status_indicator(None, &plural_apps(cam_allowed))
        } else {
            status_indicator(None, "None")
        };

        let mic_allowed = snap
            .flatpak_apps
            .iter()
            .filter(|a| a.microphone_allowed)
            .count();
        let mic_trailing = if snap.microphone.muted {
            status_indicator(Some("warn"), "Muted")
        } else if !snap.microphone.active_clients.is_empty() {
            status_indicator(Some("ok"), "In Use")
        } else if mic_allowed > 0 {
            status_indicator(None, &plural_apps(mic_allowed))
        } else {
            status_indicator(None, "None")
        };

        let sc_count = snap.screencast_grants.len();
        let sc_trailing = status_text_widget(&if sc_count == 0 {
            "None".to_string()
        } else {
            plural_apps(sc_count)
        });

        let mut file_ids = HashSet::new();
        for g in &snap.document_grants {
            file_ids.insert(g.app_id.to_ascii_lowercase());
        }
        for a in &snap.flatpak_apps {
            if a.home_files_allowed || a.host_files_allowed {
                file_ids.insert(a.app_id.to_ascii_lowercase());
            }
        }
        let files_count = file_ids.len();
        let files_trailing = status_text_widget(&if files_count == 0 {
            "None".to_string()
        } else {
            plural_apps(files_count)
        });

        let notif_trailing = status_text_widget(&if !cfg.notifications.show_previews {
            "Previews Hidden".to_string()
        } else if !cfg.notifications.muted_apps.is_empty() {
            format!("{} muted", cfg.notifications.muted_apps.len())
        } else if cfg.notifications.lock_screen_notifications {
            "On Lock Screen".to_string()
        } else {
            "Hidden on Lock".to_string()
        });

        let priv_rows = vec![
            self.make_nav_row(PrivacySubpage::Location, &loc_trailing),
            self.make_nav_row(PrivacySubpage::Camera, &cam_trailing),
            self.make_nav_row(PrivacySubpage::Microphone, &mic_trailing),
            self.make_nav_row(PrivacySubpage::ScreenRecording, &sc_trailing),
            self.make_nav_row(PrivacySubpage::FilesAndFolders, &files_trailing),
            self.make_nav_row(PrivacySubpage::Notifications, &notif_trailing),
        ];
        append_widget_rows(&priv_card, priv_rows);
        self.overview_box.append(&priv_card);

        // ── Section 2: Security ──────────────────────────────────────────────
        self.overview_box.append(&section_heading("Security"));
        let sec_card = boxed_card();

        let fw_trailing = if !snap.security.firewall.available {
            status_indicator(None, "Unavailable")
        } else if snap.security.firewall.enabled {
            status_indicator(Some("ok"), "On")
        } else {
            status_indicator(Some("off"), "Off")
        };

        let enc_trailing = if snap.security.disk_encryption.root_encrypted {
            status_indicator(Some("ok"), "Encrypted")
        } else {
            status_indicator(Some("off"), "Off")
        };

        let lock_trailing = status_text_widget(&format_short_duration(
            cfg.privacy_accessibility.auto_lock_seconds,
        ));

        let hist_trailing = status_text_widget(&format!(
            "{} clips, {} recent",
            snap.clipboard_count, snap.recent_files_count
        ));

        let sys_trailing = if snap.security.mac_enabled {
            status_indicator(Some("ok"), &snap.security.mac_name)
        } else {
            status_indicator(Some("warn"), "Review")
        };

        append_widget_rows(
            &sec_card,
            vec![
                self.make_nav_row(PrivacySubpage::Firewall, &fw_trailing),
                self.make_nav_row(PrivacySubpage::DiskEncryption, &enc_trailing),
                self.make_nav_row(PrivacySubpage::LockAndPassword, &lock_trailing),
                self.make_nav_row(PrivacySubpage::History, &hist_trailing),
                self.make_nav_row(PrivacySubpage::SystemProtection, &sys_trailing),
            ],
        );
        self.overview_box.append(&sec_card);

        // Quiet overview footer + honest Reset Preferences button
        let footer = GtkBox::new(Orientation::Horizontal, 10);
        footer.add_css_class("privacy-overview-footer");
        footer.set_valign(Align::Center);

        let caption = Label::new(Some(
            "Reset Preferences only changes NEON DE privacy settings.",
        ));
        caption.add_css_class("privacy-overview-caption");
        caption.set_halign(Align::Start);
        caption.set_xalign(0.0);
        caption.set_hexpand(true);
        caption.set_wrap(true);
        footer.append(&caption);

        let reset_btn = Button::with_label("Reset Preferences…");
        reset_btn.add_css_class("settings-secondary-btn");
        reset_btn.set_valign(Align::Center);
        {
            let ctrl_c = Rc::clone(&self.ctrl);
            reset_btn.connect_clicked(move |_| {
                let ctrl_inner = Rc::clone(&ctrl_c);
                confirm_action_dialog(
                    &ctrl_c.window,
                    "Reset Privacy Preferences?",
                    "Resets NEON DE auto-lock, clipboard, recent files, and notification privacy preferences. Firewall, app permissions, and your login password are not changed.",
                    "Reset Preferences",
                    true,
                    move || {
                        ctrl_inner.reset_category("privacy");
                    },
                );
            });
        }
        footer.append(&reset_btn);
        self.overview_box.append(&footer);
    }

    fn make_nav_row(&self, target: PrivacySubpage, trailing: &impl IsA<gtk4::Widget>) -> Button {
        let btn = Button::new();
        btn.add_css_class("privacy-nav-row");
        btn.set_hexpand(true);

        let row = GtkBox::new(Orientation::Horizontal, 10);
        row.set_valign(Align::Center);
        row.set_hexpand(true);

        let icon = Image::from_icon_name(target.icon());
        icon.set_pixel_size(16);
        icon.add_css_class("privacy-nav-icon");
        icon.set_size_request(20, 20);
        icon.set_valign(Align::Center);
        row.append(&icon);

        let title = Label::new(Some(target.title()));
        title.add_css_class("settings-row-title");
        title.set_halign(Align::Start);
        title.set_hexpand(true);
        title.set_ellipsize(pango::EllipsizeMode::End);
        row.append(&title);

        trailing.set_valign(Align::Center);
        row.append(trailing);

        let chev = Image::from_icon_name("go-next-symbolic");
        chev.set_pixel_size(13);
        chev.add_css_class("privacy-chevron");
        row.append(&chev);

        btn.set_child(Some(&row));

        let v = self.clone();
        btn.connect_clicked(move |_| v.open_subpage(target));
        btn
    }

    // =========================================================================
    // DRILL-DOWN DETAIL PAGES (navigated solely by the top `< > Title` bar)
    // =========================================================================

    fn render_detail(&self, page: PrivacySubpage, preserve_scroll: bool) {
        let prev_scroll = if preserve_scroll {
            Some(self.scroller.vadjustment().value())
        } else {
            None
        };

        clear_children(&self.detail_box);

        let Some(snap) = self.snapshot.borrow().clone() else {
            let card = boxed_card();
            let spin = Spinner::new();
            spin.start();
            card.append(&setting_row("Loading…", "", &spin));
            self.detail_box.append(&card);
            return;
        };

        match page {
            PrivacySubpage::Overview => {}
            PrivacySubpage::Location => self.render_location_detail(&snap),
            PrivacySubpage::Camera => self.render_camera_detail(&snap),
            PrivacySubpage::Microphone => self.render_microphone_detail(&snap),
            PrivacySubpage::ScreenRecording => self.render_screen_recording_detail(&snap),
            PrivacySubpage::FilesAndFolders => self.render_files_detail(&snap),
            PrivacySubpage::Notifications => self.render_notifications_detail(&snap),
            PrivacySubpage::Firewall => self.render_firewall_detail(&snap),
            PrivacySubpage::DiskEncryption => self.render_disk_encryption_detail(&snap),
            PrivacySubpage::LockAndPassword => self.render_lock_password_detail(&snap),
            PrivacySubpage::History => self.render_history_detail(&snap),
            PrivacySubpage::SystemProtection => self.render_system_protection_detail(&snap),
        }

        if let Some(pos) = prev_scroll {
            let adj = self.scroller.vadjustment();
            glib::idle_add_local_once(move || {
                adj.set_value(pos);
            });
        }
    }

    // ── 1. Location Services ─────────────────────────────────────────────────
    fn render_location_detail(&self, snap: &PrivacySecuritySnapshot) {
        let svc_card = boxed_card();
        let (dot_kind, label) = if snap.location.service_active {
            (Some("ok"), "On")
        } else if snap.location.service_installed {
            (Some("off"), "Off")
        } else {
            (None, "Not Installed")
        };
        let row = setting_row("Location Services", "", &status_indicator(dot_kind, label));
        row.set_tooltip_text(Some("GeoClue2 system location service"));
        svc_card.append(&row);
        self.detail_box.append(&svc_card);

        self.detail_box.append(&section_heading("Apps"));
        let apps_card = boxed_card();
        if snap.location.portal_entries.is_empty() {
            apps_card.append(&empty_card_hint("No apps have requested location access."));
        } else {
            let mut rows = Vec::new();
            for entry in &snap.location.portal_entries {
                let sw = Switch::new();
                sw.set_active(entry.allowed);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let res_id = entry.resource_id.clone();
                let app_id = entry.app_id.clone();
                let disp = entry.display_name.clone();
                sw.connect_state_set(move |_, active| {
                    let v_done = v.clone();
                    let r = res_id.clone();
                    let a = app_id.clone();
                    let d = disp.clone();
                    run_async(
                        move || security::set_portal_app_permission("location", &r, &a, active),
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "{d}: location {}",
                                    if active { "allowed" } else { "blocked" }
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&e);
                                v_done.refresh_async();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });
                let icon = self.app_icon(&entry.app_id, &entry.display_name);
                rows.push(app_permission_row(
                    &icon,
                    &entry.display_name,
                    "",
                    Some(&entry.app_id),
                    &sw,
                ));
            }
            append_rows(&apps_card, rows);
        }
        self.detail_box.append(&apps_card);
        self.detail_box.append(&footer_caption(
            "Location access is managed when apps request your location.",
        ));
    }

    // ── 2. Camera ────────────────────────────────────────────────────────────
    fn render_camera_detail(&self, snap: &PrivacySecuritySnapshot) {
        let hw_card = boxed_card();
        let mut hw_rows = Vec::new();

        let dev_summary = if !snap.camera.friendly_names.is_empty() {
            snap.camera
                .friendly_names
                .iter()
                .map(|n| clean_device_name(n))
                .collect::<Vec<_>>()
                .join(", ")
        } else if !snap.camera.device_nodes.is_empty() {
            snap.camera.device_nodes.join(", ")
        } else {
            "No camera detected".to_string()
        };
        hw_rows.push(value_row("Camera", "", &dev_summary));

        if snap.camera.active_clients.is_empty() {
            hw_rows.push(setting_row(
                "Status",
                "",
                &status_indicator(Some("off"), "Not in Use"),
            ));
        } else {
            for client in &snap.camera.active_clients {
                hw_rows.push(setting_row(
                    &client.name,
                    &client.detail,
                    &status_indicator(Some("ok"), "In Use"),
                ));
            }
        }
        append_rows(&hw_card, hw_rows);
        self.detail_box.append(&hw_card);

        if !snap.camera_portal_entries.is_empty() {
            self.detail_box.append(&section_heading("App Requests"));
            let p_card = boxed_card();
            let mut rows = Vec::new();
            for entry in &snap.camera_portal_entries {
                let sw = Switch::new();
                sw.set_active(entry.allowed);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let res_id = entry.resource_id.clone();
                let app_id = entry.app_id.clone();
                let disp = entry.display_name.clone();
                sw.connect_state_set(move |_, active| {
                    let v_done = v.clone();
                    let r = res_id.clone();
                    let a = app_id.clone();
                    let d = disp.clone();
                    run_async(
                        move || security::set_portal_app_permission("devices", &r, &a, active),
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "{d}: camera {}",
                                    if active { "allowed" } else { "denied" }
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&e);
                                v_done.refresh_async();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });
                let icon = self.app_icon(&entry.app_id, &entry.display_name);
                rows.push(app_permission_row(
                    &icon,
                    &entry.display_name,
                    "",
                    Some(&entry.app_id),
                    &sw,
                ));
            }
            append_rows(&p_card, rows);
            self.detail_box.append(&p_card);
        }

        self.detail_box.append(&section_heading("Allowed Apps"));
        let fp_card = boxed_card();
        if snap.flatpak_apps.is_empty() {
            fp_card.append(&empty_card_hint("No sandboxed apps installed."));
        } else {
            let mut rows = Vec::new();
            for app in &snap.flatpak_apps {
                let sw = Switch::new();
                sw.set_active(app.camera_allowed);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let app_id = app.app_id.clone();
                let app_name = app.name.clone();
                sw.connect_state_set(move |_, active| {
                    let v_done = v.clone();
                    let id = app_id.clone();
                    let nm = app_name.clone();
                    run_async(
                        move || security::set_flatpak_permission(&id, FlatpakPermKind::Camera, active),
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "{nm}: camera {} (applies on next launch)",
                                    if active { "allowed" } else { "blocked" }
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&e);
                                v_done.refresh_async();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });
                let icon = self.app_icon(&app.app_id, &app.name);
                rows.push(app_permission_row(
                    &icon,
                    &app.name,
                    "",
                    Some(&app.app_id),
                    &sw,
                ));
            }
            append_rows(&fp_card, rows);
        }
        self.detail_box.append(&fp_card);
        self.detail_box.append(&footer_caption(
            "Permission changes for sandboxed apps take effect the next time the app opens.",
        ));
    }

    // ── 3. Microphone ────────────────────────────────────────────────────────
    fn render_microphone_detail(&self, snap: &PrivacySecuritySnapshot) {
        let mic_card = boxed_card();
        let mut rows = Vec::new();

        let src_name = snap
            .microphone
            .default_source_name
            .as_deref()
            .unwrap_or("Default Microphone");
        let mute_sw = Switch::new();
        mute_sw.set_active(snap.microphone.muted);
        mute_sw.set_sensitive(snap.microphone.available);
        mute_sw.set_valign(Align::Center);
        {
            let v = self.clone();
            mute_sw.connect_state_set(move |_, muted| {
                let v_done = v.clone();
                run_async(
                    move || audio::set_source_mute(muted),
                    move |res| match res {
                        Ok(()) => {
                            v_done.ctrl.set_status_ok(if muted {
                                "Microphone muted"
                            } else {
                                "Microphone unmuted"
                            });
                            v_done.refresh_async();
                        }
                        Err(e) => {
                            v_done.ctrl.set_status_err(&e);
                            v_done.refresh_async();
                        }
                    },
                );
                glib::Propagation::Proceed
            });
        }
        rows.push(setting_row("Mute Microphone", src_name, &mute_sw));

        if snap.microphone.active_clients.is_empty() {
            rows.push(setting_row(
                "Status",
                "",
                &status_indicator(Some("off"), "Not in Use"),
            ));
        } else {
            for client in &snap.microphone.active_clients {
                rows.push(setting_row(
                    &client.name,
                    &client.detail,
                    &status_indicator(Some("ok"), "Recording"),
                ));
            }
        }
        append_rows(&mic_card, rows);
        self.detail_box.append(&mic_card);

        self.detail_box.append(&section_heading("Allowed Apps"));
        let fp_card = boxed_card();
        if snap.flatpak_apps.is_empty() {
            fp_card.append(&empty_card_hint("No sandboxed apps installed."));
        } else {
            let mut fp_rows = Vec::new();
            for app in &snap.flatpak_apps {
                let sw = Switch::new();
                sw.set_active(app.microphone_allowed);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let app_id = app.app_id.clone();
                let app_name = app.name.clone();
                sw.connect_state_set(move |_, active| {
                    let v_done = v.clone();
                    let id = app_id.clone();
                    let nm = app_name.clone();
                    run_async(
                        move || {
                            security::set_flatpak_permission(
                                &id,
                                FlatpakPermKind::Microphone,
                                active,
                            )
                        },
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "{nm}: microphone {} (applies on next launch)",
                                    if active { "allowed" } else { "blocked" }
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&e);
                                v_done.refresh_async();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });
                let icon = self.app_icon(&app.app_id, &app.name);
                fp_rows.push(app_permission_row(
                    &icon,
                    &app.name,
                    "",
                    Some(&app.app_id),
                    &sw,
                ));
            }
            append_rows(&fp_card, fp_rows);
        }
        self.detail_box.append(&fp_card);
        self.detail_box.append(&footer_caption(
            "Muting silences your microphone immediately. App permission changes take effect on next launch.",
        ));
    }

    // ── 4. Screen & System Audio Recording ───────────────────────────────────
    fn render_screen_recording_detail(&self, snap: &PrivacySecuritySnapshot) {
        let cap_card = boxed_card();
        let target_label = match self.screencast_target.borrow().as_ref() {
            Some(ScreencastTarget::Output { name: Some(n) }) => format!("Display ({n})"),
            Some(ScreencastTarget::Output { name: None }) => "Full Display".into(),
            Some(ScreencastTarget::Window { window_id }) => format!("Window #{window_id}"),
            Some(ScreencastTarget::Workspace { index }) => format!("Desktop {} Only", index + 1),
            Some(ScreencastTarget::ExceptWorkspace { index }) => {
                format!("All Except Desktop {}", index + 1)
            }
            None => "Full Display".into(),
        };
        let is_default = matches!(
            self.screencast_target.borrow().as_ref(),
            None | Some(ScreencastTarget::Output { .. })
        );
        if is_default {
            cap_card.append(&value_row("Capture Scope", &target_label, "Default"));
        } else {
            let reset_btn = Button::with_label("Reset");
            reset_btn.add_css_class("settings-secondary-btn");
            reset_btn.set_valign(Align::Center);
            let v = self.clone();
            reset_btn.connect_clicked(move |_| {
                let sock = v.ctrl.ipc_socket.clone();
                let v_done = v.clone();
                run_async(
                    move || {
                        send_ipc_socket(
                            &sock,
                            IpcRequest::SetScreencastTarget {
                                target: ScreencastTarget::Output { name: None },
                            },
                        )
                    },
                    move |res| match res {
                        Ok(_) => {
                            v_done
                                .ctrl
                                .set_status_ok("Capture scope reset to Full Display");
                            v_done.refresh_async();
                        }
                        Err(e) => v_done.ctrl.set_status_err(&e),
                    },
                );
            });
            cap_card.append(&setting_row("Capture Scope", &target_label, &reset_btn));
        }
        self.detail_box.append(&cap_card);

        self.detail_box.append(&section_heading("Saved Approvals"));
        let grants_card = boxed_card();
        if snap.screencast_grants.is_empty() {
            grants_card.append(&empty_card_hint("No apps have saved screen-sharing approvals."));
        } else {
            let mut rows = Vec::new();
            for grant in &snap.screencast_grants {
                let count = grant.token_ids.len();
                let sub = if count == 1 {
                    "1 saved approval".to_string()
                } else {
                    format!("{count} saved approvals")
                };
                let revoke_btn = Button::with_label("Revoke…");
                revoke_btn.add_css_class("settings-destructive-btn");
                revoke_btn.set_valign(Align::Center);
                let v = self.clone();
                let app_id = grant.app_id.clone();
                let disp = grant.display_name.clone();
                revoke_btn.connect_clicked(move |_| {
                    let v_c = v.clone();
                    let id = app_id.clone();
                    let nm = disp.clone();
                    confirm_action_dialog(
                        &v.ctrl.window,
                        &format!("Revoke {nm} Approval?"),
                        &format!("{nm} will show the Share Screen picker again next time it records your screen."),
                        "Revoke",
                        true,
                        move || {
                            let v_done = v_c.clone();
                            let id_run = id.clone();
                            let nm_done = nm.clone();
                            run_async(
                                move || security::revoke_screencast_permissions(Some(&id_run)),
                                move |res| match res {
                                    Ok(n) => {
                                        v_done.ctrl.set_status_ok(&format!(
                                            "Revoked {} for {nm_done}",
                                            plural_count(n, "saved approval", "saved approvals")
                                        ));
                                        v_done.refresh_async();
                                    }
                                    Err(e) => v_done.ctrl.set_status_err(&e),
                                },
                            );
                        },
                    );
                });
                let icon = self.app_icon(&grant.app_id, &grant.display_name);
                rows.push(app_permission_row(
                    &icon,
                    &grant.display_name,
                    &sub,
                    Some(&grant.app_id),
                    &revoke_btn,
                ));
            }
            append_rows(&grants_card, rows);
        }
        self.detail_box.append(&grants_card);

        if snap.screencast_grants.len() >= 2 {
            let foot = GtkBox::new(Orientation::Horizontal, 8);
            foot.set_halign(Align::End);
            foot.set_margin_top(2);
            let revoke_all = Button::with_label("Revoke All…");
            revoke_all.add_css_class("settings-destructive-btn");
            let v = self.clone();
            revoke_all.connect_clicked(move |_| {
                let v_c = v.clone();
                confirm_action_dialog(
                    &v.ctrl.window,
                    "Revoke All Approvals?",
                    "All apps will show the Share Screen picker again on next capture.",
                    "Revoke All",
                    true,
                    move || {
                        let v_done = v_c.clone();
                        run_async(
                            || security::revoke_screencast_permissions(None),
                            move |res| match res {
                                Ok(n) => {
                                    v_done.ctrl.set_status_ok(&format!(
                                        "Revoked {}",
                                        plural_count(
                                            n,
                                            "screen-recording approval",
                                            "screen-recording approvals"
                                        )
                                    ));
                                    v_done.refresh_async();
                                }
                                Err(e) => v_done.ctrl.set_status_err(&e),
                            },
                        );
                    },
                );
            });
            foot.append(&revoke_all);
            self.detail_box.append(&foot);
        }

        self.detail_box.append(&footer_caption(
            "Revoking an approval shows the Share Screen picker again the next time the app records your screen.",
        ));
    }

    // ── 5. Files & Folders ───────────────────────────────────────────────────
    fn render_files_detail(&self, snap: &PrivacySecuritySnapshot) {
        self.detail_box
            .append(&section_heading("Shared Files & Folders"));
        let doc_card = boxed_card();
        if snap.document_grants.is_empty() {
            doc_card.append(&empty_card_hint("No shared file or folder grants stored."));
        } else {
            let labels = disambiguate_app_labels(&snap.document_grants);
            let mut rows = Vec::new();
            for (grant, disp_label) in snap.document_grants.iter().zip(labels.into_iter()) {
                let count = grant.doc_ids.len();
                let preview = if grant.sample_paths.is_empty() {
                    if count == 1 {
                        "1 item".to_string()
                    } else {
                        format!("{count} items")
                    }
                } else {
                    let first = &grant.sample_paths[0];
                    if count > 1 {
                        format!("{count} items, including {first}")
                    } else {
                        first.clone()
                    }
                };
                let revoke_btn = Button::with_label("Revoke…");
                revoke_btn.add_css_class("settings-destructive-btn");
                revoke_btn.set_valign(Align::Center);
                let v = self.clone();
                let app_id = grant.app_id.clone();
                let nm = disp_label.clone();
                revoke_btn.connect_clicked(move |_| {
                    let v_c = v.clone();
                    let id = app_id.clone();
                    let nm_c = nm.clone();
                    confirm_action_dialog(
                        &v.ctrl.window,
                        &format!("Revoke File Access for {nm_c}?"),
                        &format!(
                            "Removes {} for {nm_c}.",
                            plural_count(count, "shared file grant", "shared file grants")
                        ),
                        "Revoke",
                        true,
                        move || {
                            let v_done = v_c.clone();
                            let id_run = id.clone();
                            let nm_done = nm_c.clone();
                            run_async(
                                move || security::revoke_document_permissions(&id_run),
                                move |res| match res {
                                    Ok(n) => {
                                        v_done.ctrl.set_status_ok(&format!(
                                            "Revoked {} for {nm_done}",
                                            plural_count(n, "file grant", "file grants")
                                        ));
                                        v_done.refresh_async();
                                    }
                                    Err(e) => v_done.ctrl.set_status_err(&e),
                                },
                            );
                        },
                    );
                });
                let icon = self.app_icon(&grant.app_id, &grant.display_name);
                let tip = if grant.sample_paths.is_empty() {
                    grant.app_id.clone()
                } else {
                    let mut paths = grant.sample_paths.join("\n");
                    if count > grant.sample_paths.len() {
                        paths.push_str(&format!("\n…and {} more", count - grant.sample_paths.len()));
                    }
                    format!("{paths}\n({})", grant.app_id)
                };
                rows.push(app_permission_row(
                    &icon,
                    &disp_label,
                    &preview,
                    Some(&tip),
                    &revoke_btn,
                ));
            }
            append_rows(&doc_card, rows);
        }
        self.detail_box.append(&doc_card);

        self.detail_box
            .append(&section_heading("App Folder Access"));
        let fp_card = boxed_card();
        if snap.flatpak_apps.is_empty() {
            fp_card.append(&empty_card_hint("No sandboxed apps installed."));
        } else {
            let mut rows = Vec::new();
            for app in &snap.flatpak_apps {
                let initial_idx = if app.host_files_allowed {
                    2u32
                } else if app.home_files_allowed {
                    1u32
                } else {
                    0u32
                };
                let dd = DropDown::new(
                    Some(StringList::new(&["None", "Home Folder", "All Files"])),
                    gtk4::Expression::NONE,
                );
                dd.set_valign(Align::Center);
                clamp_dropdown(&dd, 14);
                dd.set_selected(initial_idx);

                let v = self.clone();
                let app_id = app.app_id.clone();
                let app_name = app.name.clone();
                let cur_home = app.home_files_allowed;
                let cur_host = app.host_files_allowed;
                dd.connect_selected_notify(move |combo| {
                    let target = combo.selected();
                    if target == initial_idx {
                        return;
                    }
                    combo.set_sensitive(false);
                    let id = app_id.clone();
                    let nm = app_name.clone();
                    let v_done = v.clone();
                    let combo_done = combo.clone();
                    run_async(
                        move || -> Result<(), String> {
                            match target {
                                0 => {
                                    if cur_host {
                                        security::set_flatpak_permission(
                                            &id,
                                            FlatpakPermKind::HostFiles,
                                            false,
                                        )?;
                                    }
                                    if cur_home {
                                        security::set_flatpak_permission(
                                            &id,
                                            FlatpakPermKind::HomeFiles,
                                            false,
                                        )?;
                                    }
                                }
                                1 => {
                                    if cur_host {
                                        security::set_flatpak_permission(
                                            &id,
                                            FlatpakPermKind::HostFiles,
                                            false,
                                        )?;
                                    }
                                    if !cur_home {
                                        security::set_flatpak_permission(
                                            &id,
                                            FlatpakPermKind::HomeFiles,
                                            true,
                                        )?;
                                    }
                                }
                                _ => {
                                    if !cur_host {
                                        security::set_flatpak_permission(
                                            &id,
                                            FlatpakPermKind::HostFiles,
                                            true,
                                        )?;
                                    }
                                }
                            }
                            Ok(())
                        },
                        move |res| {
                            combo_done.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    let lbl = match target {
                                        0 => "restricted",
                                        1 => "set to Home Folder",
                                        _ => "set to All Files",
                                    };
                                    v_done.ctrl.set_status_ok(&format!(
                                        "{nm}: folder access {lbl} (applies on next launch)"
                                    ));
                                    v_done.refresh_async();
                                }
                                Err(e) => {
                                    v_done.ctrl.set_status_err(&e);
                                    v_done.refresh_async();
                                }
                            }
                        },
                    );
                });

                let icon = self.app_icon(&app.app_id, &app.name);
                rows.push(app_permission_row(
                    &icon,
                    &app.name,
                    "",
                    Some(&app.app_id),
                    &dd,
                ));
            }
            append_rows(&fp_card, rows);
        }
        self.detail_box.append(&fp_card);
        self.detail_box.append(&footer_caption(
            "Folder access changes take effect the next time an app opens. Shared file grants revoke immediately.",
        ));
    }

    // ── 6. Notifications ─────────────────────────────────────────────────────
    fn render_notifications_detail(&self, snap: &PrivacySecuritySnapshot) {
        let cfg = self.ctrl.config.borrow().notifications.clone();
        let card = boxed_card();

        let ctrl_prev = Rc::clone(&self.ctrl);
        let row_previews = toggle_row(
            "Show Previews",
            "Include message text on banners and Dynamic Island alerts",
            cfg.show_previews,
            move |active| {
                ctrl_prev.config.borrow_mut().notifications.show_previews = active;
                ctrl_prev.persist_and_sync(
                    None,
                    if active {
                        "Notification previews enabled"
                    } else {
                        "Notification message details hidden"
                    },
                );
            },
        );

        let ctrl_lock = Rc::clone(&self.ctrl);
        let row_lock = toggle_row(
            "Show on Lock Screen",
            "Allow notification banners while locked",
            cfg.lock_screen_notifications,
            move |active| {
                ctrl_lock
                    .config
                    .borrow_mut()
                    .notifications
                    .lock_screen_notifications = active;
                ctrl_lock.persist_and_sync(
                    None,
                    if active {
                        "Lock screen notifications enabled"
                    } else {
                        "Notifications hidden on lock screen"
                    },
                );
            },
        );

        let ctrl_dnd = Rc::clone(&self.ctrl);
        let row_dnd = toggle_row(
            "Do Not Disturb",
            "Silence popup banners across the desktop",
            cfg.do_not_disturb,
            move |active| {
                ctrl_dnd.config.borrow_mut().notifications.do_not_disturb = active;
                ctrl_dnd.persist_and_sync(
                    None,
                    if active {
                        "Do Not Disturb enabled"
                    } else {
                        "Do Not Disturb disabled"
                    },
                );
            },
        );

        append_rows(&card, vec![row_previews, row_lock, row_dnd]);
        self.detail_box.append(&card);

        self.detail_box.append(&section_heading("Muted Apps"));
        let mute_card = boxed_card();
        let mut mute_rows = Vec::new();

        let add_box = GtkBox::new(Orientation::Horizontal, 6);
        add_box.set_valign(Align::Center);
        let entry = Entry::builder()
            .placeholder_text("App name (e.g. Discord)")
            .width_chars(20)
            .build();
        entry.add_css_class("settings-text-entry");
        let add_btn = Button::with_label("Mute");
        add_btn.add_css_class("settings-action-btn");
        add_btn.set_sensitive(false);

        {
            let btn_c = add_btn.clone();
            entry.connect_changed(move |e| {
                btn_c.set_sensitive(!e.text().trim().is_empty());
            });
        }

        let do_mute: Rc<dyn Fn()> = {
            let v = self.clone();
            let entry_c = entry.clone();
            Rc::new(move || {
                let app = entry_c.text().trim().to_string();
                if app.is_empty() {
                    return;
                }
                {
                    let mut c = v.ctrl.config.borrow_mut();
                    if !c
                        .notifications
                        .muted_apps
                        .iter()
                        .any(|m| m.eq_ignore_ascii_case(&app))
                    {
                        c.notifications.muted_apps.push(app.clone());
                    }
                }
                v.ctrl
                    .persist_and_sync(None, &format!("Muted notifications from {app}"));
                v.render_current();
            })
        };

        {
            let act = Rc::clone(&do_mute);
            add_btn.connect_clicked(move |_| act());
        }
        {
            let act = Rc::clone(&do_mute);
            entry.connect_activate(move |_| act());
        }

        add_box.append(&entry);
        add_box.append(&add_btn);
        mute_rows.push(setting_row("Add App", "", &add_box));

        for muted_app in &cfg.muted_apps {
            let unmute = Button::with_label("Unmute");
            unmute.add_css_class("settings-secondary-btn");
            unmute.set_valign(Align::Center);
            let v = self.clone();
            let target = muted_app.clone();
            unmute.connect_clicked(move |_| {
                v.ctrl
                    .config
                    .borrow_mut()
                    .notifications
                    .muted_apps
                    .retain(|m| !m.eq_ignore_ascii_case(&target));
                v.ctrl
                    .persist_and_sync(None, &format!("Unmuted {target}"));
                v.render_current();
            });
            let icon = self.app_icon(muted_app, muted_app);
            mute_rows.push(app_permission_row(&icon, muted_app, "Muted", None, &unmute));
        }

        append_rows(&mute_card, mute_rows);
        self.detail_box.append(&mute_card);

        if !snap.notification_portal_entries.is_empty() {
            self.detail_box.append(&section_heading("App Permissions"));
            let p_card = boxed_card();
            let mut rows = Vec::new();
            for entry in &snap.notification_portal_entries {
                let sw = Switch::new();
                sw.set_active(entry.allowed);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let res_id = entry.resource_id.clone();
                let app_id = entry.app_id.clone();
                let disp = entry.display_name.clone();
                sw.connect_state_set(move |_, active| {
                    let v_done = v.clone();
                    let r = res_id.clone();
                    let a = app_id.clone();
                    let d = disp.clone();
                    run_async(
                        move || {
                            security::set_portal_app_permission("notifications", &r, &a, active)
                        },
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "{d}: notifications {}",
                                    if active { "allowed" } else { "muted" }
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&e);
                                v_done.refresh_async();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });
                let icon = self.app_icon(&entry.app_id, &entry.display_name);
                rows.push(app_permission_row(
                    &icon,
                    &entry.display_name,
                    "",
                    Some(&entry.app_id),
                    &sw,
                ));
            }
            append_rows(&p_card, rows);
            self.detail_box.append(&p_card);
        }

        self.detail_box.append(&footer_caption(
            "Hidden previews replace message details on banners and Dynamic Island alerts.",
        ));
    }

    // ── 7. Firewall (UFW / firewalld) ────────────────────────────────────────
    fn render_firewall_detail(&self, snap: &PrivacySecuritySnapshot) {
        let fw = &snap.security.firewall;
        let card = boxed_card();

        if !fw.available {
            card.append(&empty_card_hint(
                "No supported firewall is installed on this system.",
            ));
            self.detail_box.append(&card);
            return;
        }

        let mut rows = Vec::new();
        let fw_ctrl_box = GtkBox::new(Orientation::Horizontal, 8);
        fw_ctrl_box.set_valign(Align::Center);
        if self.fw_busy.get() {
            let sp = Spinner::new();
            sp.start();
            fw_ctrl_box.append(&sp);
        }
        fw_ctrl_box.append(&status_indicator(
            Some(if fw.enabled { "ok" } else { "off" }),
            if fw.enabled { "On" } else { "Off" },
        ));
        let fw_sw = Switch::new();
        fw_sw.set_active(fw.enabled);
        fw_sw.set_sensitive(!self.fw_busy.get());
        fw_sw.set_valign(Align::Center);
        {
            let v = self.clone();
            fw_sw.connect_state_set(move |sw, active| {
                if v.fw_busy.replace(true) {
                    return glib::Propagation::Stop;
                }
                sw.set_sensitive(false);
                v.render_current();
                let v_done = v.clone();
                run_async(
                    move || security::set_firewall_enabled(active),
                    move |res| {
                        v_done.fw_busy.set(false);
                        match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(if active {
                                    "Firewall turned on"
                                } else {
                                    "Firewall turned off"
                                });
                                v_done.refresh_async();
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&format!("Firewall: {e}"));
                                v_done.refresh_async();
                            }
                        }
                    },
                );
                glib::Propagation::Stop
            });
        }
        fw_ctrl_box.append(&fw_sw);

        rows.push(setting_row("Firewall", "", &fw_ctrl_box));

        if fw.backend == "ufw" {
            let deny_incoming = fw.default_incoming.eq_ignore_ascii_case("deny")
                || fw.default_incoming.eq_ignore_ascii_case("reject");
            if fw.enabled {
                let inc_sw = Switch::new();
                inc_sw.set_active(deny_incoming);
                inc_sw.set_sensitive(!self.fw_busy.get());
                inc_sw.set_valign(Align::Center);
                {
                    let v = self.clone();
                    inc_sw.connect_state_set(move |_, deny| {
                        if v.fw_busy.replace(true) {
                            return glib::Propagation::Stop;
                        }
                        v.render_current();
                        let v_done = v.clone();
                        run_async(
                            move || security::set_firewall_incoming_policy(deny),
                            move |res| {
                                v_done.fw_busy.set(false);
                                match res {
                                    Ok(()) => {
                                        v_done.ctrl.set_status_ok(if deny {
                                            "Incoming connections blocked by default"
                                        } else {
                                            "Incoming connections allowed by default"
                                        });
                                        v_done.refresh_async();
                                    }
                                    Err(e) => {
                                        v_done
                                            .ctrl
                                            .set_status_err(&format!("Firewall policy: {e}"));
                                        v_done.refresh_async();
                                    }
                                }
                            },
                        );
                        glib::Propagation::Stop
                    });
                }
                rows.push(setting_row(
                    "Block Incoming Connections",
                    "Blocks unsolicited incoming connections.",
                    &inc_sw,
                ));
            } else {
                rows.push(value_row(
                    "Incoming Connections",
                    "Turn on Firewall to change this policy.",
                    if deny_incoming {
                        "Blocked when on"
                    } else {
                        "Allowed when on"
                    },
                ));
            }

            let out_lbl = if fw.default_outgoing.eq_ignore_ascii_case("allow") {
                "Allowed"
            } else if fw.default_outgoing.eq_ignore_ascii_case("deny")
                || fw.default_outgoing.eq_ignore_ascii_case("reject")
            {
                "Blocked"
            } else {
                fw.default_outgoing.as_str()
            };
            rows.push(value_row(
                "Outgoing Connections",
                "Connections started by apps on this computer",
                out_lbl,
            ));
        }
        append_rows(&card, rows);
        self.detail_box.append(&card);

        if fw.backend == "ufw" {
            self.detail_box.append(&section_heading("Rules"));
            let rules_card = boxed_card();
            let loaded_rules = self.firewall_rules.borrow().clone();
            match loaded_rules {
                None => {
                    let inspect_btn = Button::with_label("Inspect Rules…");
                    inspect_btn.add_css_class("settings-action-btn");
                    inspect_btn.set_valign(Align::Center);
                    inspect_btn.set_sensitive(!self.fw_busy.get());
                    let v = self.clone();
                    inspect_btn.connect_clicked(move |_| {
                        if v.fw_busy.replace(true) {
                            return;
                        }
                        v.render_current();
                        let v_done = v.clone();
                        run_async(security::query_firewall_rules_privileged, move |res| {
                            v_done.fw_busy.set(false);
                            match res {
                                Ok(rules) => {
                                    *v_done.firewall_rules.borrow_mut() = Some(rules);
                                    v_done.ctrl.set_status_ok("Loaded firewall rules");
                                    v_done.render_current();
                                }
                                Err(e) => {
                                    v_done.ctrl.set_status_err(&e);
                                    v_done.render_current();
                                }
                            }
                        });
                    });
                    rules_card.append(&setting_row(
                        "Active Rules",
                        "Requires your administrator password.",
                        &inspect_btn,
                    ));
                }
                Some(rules) if rules.is_empty() => {
                    rules_card.append(&empty_card_hint(
                        "No custom port or service rules configured.",
                    ));
                }
                Some(rules) => {
                    let mut r_rows = Vec::new();
                    for rule in rules {
                        let lbl = Label::new(Some(&rule));
                        lbl.add_css_class("privacy-rule-mono");
                        lbl.set_halign(Align::Start);
                        lbl.set_wrap(true);
                        lbl.set_wrap_mode(pango::WrapMode::WordChar);
                        lbl.set_selectable(true);
                        let row = GtkBox::new(Orientation::Horizontal, 8);
                        row.add_css_class("settings-row");
                        row.append(&lbl);
                        r_rows.push(row);
                    }
                    append_rows(&rules_card, r_rows);
                }
            }
            self.detail_box.append(&rules_card);
        }

        self.detail_box.append(&footer_caption(
            "Firewall blocks unwanted incoming network connections.",
        ));
    }

    // ── 8. Disk Encryption ───────────────────────────────────────────────────
    fn render_disk_encryption_detail(&self, snap: &PrivacySecuritySnapshot) {
        let enc = &snap.security.disk_encryption;
        let card = boxed_card();

        let root_desc = if enc.root_device.is_empty() {
            "Root volume".to_string()
        } else {
            format!(
                "{} ({}, {})",
                enc.root_device, enc.root_fstype, enc.root_size
            )
        };
        let mut rows = vec![
            setting_row(
                "System Volume",
                &root_desc,
                &status_indicator(
                    Some(if enc.root_encrypted { "ok" } else { "off" }),
                    if enc.root_encrypted { "Encrypted" } else { "Off" },
                ),
            ),
            setting_row(
                "Home Folder",
                if enc.home_separate {
                    "Separate volume"
                } else {
                    "Stored on the system volume"
                },
                &status_indicator(
                    Some(if enc.home_encrypted { "ok" } else { "off" }),
                    if enc.home_encrypted { "Encrypted" } else { "Off" },
                ),
            ),
        ];

        if !enc.encrypted_volumes.is_empty() {
            rows.push(value_row(
                "Encrypted Volumes",
                "",
                &enc.encrypted_volumes.join(", "),
            ));
        }

        append_rows(&card, rows);
        self.detail_box.append(&card);

        self.detail_box.append(&footer_caption(if enc.root_encrypted {
            "Your system volume is protected with full-disk encryption."
        } else {
            "Full-disk encryption cannot be turned on for an active system volume. It is configured when installing Linux or on secondary drives."
        }));
    }

    // ── 9. Lock Screen & Password ────────────────────────────────────────────
    fn render_lock_password_detail(&self, snap: &PrivacySecuritySnapshot) {
        let cfg = self.ctrl.config.borrow().privacy_accessibility.clone();
        let lock_card = boxed_card();

        let (opts, selected_idx) = build_auto_lock_options(cfg.auto_lock_seconds);
        let labels: Vec<&str> = opts.iter().map(|(_, l)| l.as_str()).collect();
        let dd = DropDown::new(Some(StringList::new(&labels)), gtk4::Expression::NONE);
        dd.set_valign(Align::Center);
        clamp_dropdown(&dd, 16);
        dd.set_selected(selected_idx);
        {
            let v = self.clone();
            let opts_c = opts.clone();
            dd.connect_selected_notify(move |combo| {
                let idx = combo.selected() as usize;
                if let Some((secs, lbl)) = opts_c.get(idx) {
                    if v.ctrl.config.borrow().privacy_accessibility.auto_lock_seconds == *secs {
                        return;
                    }
                    v.ctrl
                        .config
                        .borrow_mut()
                        .privacy_accessibility
                        .auto_lock_seconds = *secs;
                    v.ctrl
                        .persist_and_sync(None, &format!("Auto-lock timer: {lbl}"));
                }
            });
        }
        let row_timer = setting_row("Require Password After", "", &dd);

        let ctrl_sleep = Rc::clone(&self.ctrl);
        let row_sleep_lock = toggle_row(
            "Lock Before Sleep",
            "Require your password when waking from suspend",
            cfg.lock_on_sleep,
            move |active| {
                ctrl_sleep
                    .config
                    .borrow_mut()
                    .privacy_accessibility
                    .lock_on_sleep = active;
                ctrl_sleep.persist_and_sync(
                    None,
                    if active {
                        "Lock on sleep enabled"
                    } else {
                        "Lock on sleep disabled"
                    },
                );
            },
        );

        let lock_now_btn = Button::with_label("Lock Now");
        lock_now_btn.add_css_class("settings-secondary-btn");
        lock_now_btn.set_valign(Align::Center);
        {
            let sock = self.ctrl.ipc_socket.clone();
            let ctrl_c = Rc::clone(&self.ctrl);
            lock_now_btn.connect_clicked(move |_| {
                let s = sock.clone();
                let c = Rc::clone(&ctrl_c);
                run_async(
                    move || send_ipc_socket(&s, IpcRequest::LockSession),
                    move |res| {
                        if let Err(e) = res {
                            c.set_status_err(&format!("Lock failed: {e}"));
                        }
                    },
                );
            });
        }
        let row_lock_now = setting_row("Lock Screen", "Shortcut: Super+L", &lock_now_btn);

        append_rows(&lock_card, vec![row_timer, row_sleep_lock, row_lock_now]);
        self.detail_box.append(&lock_card);

        // ── Login Password Card with real user avatar ────────────────────────
        self.detail_box.append(&section_heading("Login Password"));
        let pw_card = boxed_card();
        let profile_cfg = self.ctrl.config.borrow().profile.clone();
        let display_name = profile::resolve_display_name(&profile_cfg);
        let avatar_path = profile::resolve_avatar_path(&profile_cfg);
        let username = &snap.security.current_username;
        let role_str = if snap.security.current_user_is_admin {
            "Administrator"
        } else {
            "Standard"
        };

        let (avatar, avatar_data) = profile::build_circular_avatar(34);
        *avatar_data.borrow_mut() = (avatar_path, display_name.clone());
        avatar.queue_draw();

        let change_pw_btn = Button::with_label("Change Password…");
        change_pw_btn.add_css_class("settings-primary-btn");
        change_pw_btn.set_valign(Align::Center);
        {
            let ctrl_c = Rc::clone(&self.ctrl);
            let uname = username.clone();
            let dname = display_name.clone();
            change_pw_btn.connect_clicked(move |_| {
                open_change_password_dialog(&ctrl_c, &dname, &uname);
            });
        }

        let pw_row = GtkBox::new(Orientation::Horizontal, 12);
        pw_row.add_css_class("settings-row");
        pw_row.set_valign(Align::Center);
        pw_row.append(&avatar);

        let pw_text = GtkBox::new(Orientation::Vertical, 1);
        pw_text.set_hexpand(true);
        pw_text.set_valign(Align::Center);
        let pw_title = Label::new(Some(&display_name));
        pw_title.add_css_class("settings-row-title");
        pw_title.set_halign(Align::Start);
        let pw_sub = Label::new(Some(role_str));
        pw_sub.add_css_class("settings-row-desc");
        pw_sub.set_halign(Align::Start);
        pw_text.append(&pw_title);
        pw_text.append(&pw_sub);

        pw_row.append(&pw_text);
        pw_row.append(&change_pw_btn);
        pw_card.append(&pw_row);
        self.detail_box.append(&pw_card);

        self.detail_box.append(&footer_caption(
            "Your password is verified directly by the system and is never stored by NEON Settings.",
        ));
    }

    // ── 10. Clipboard & Recent Files ─────────────────────────────────────────
    fn render_history_detail(&self, snap: &PrivacySecuritySnapshot) {
        let cfg = self.ctrl.config.borrow().privacy_accessibility.clone();
        self.detail_box.append(&section_heading("Clipboard"));
        let clip_card = boxed_card();

        let ctrl_rec = Rc::clone(&self.ctrl);
        let row_rec = toggle_row(
            "Save Clipboard History",
            "Keep recent text snippets in Spotlight (Super+V)",
            cfg.clipboard_history_enabled,
            move |active| {
                ctrl_rec
                    .config
                    .borrow_mut()
                    .privacy_accessibility
                    .clipboard_history_enabled = active;
                ctrl_rec.persist_and_sync(
                    None,
                    if active {
                        "Clipboard history resumed"
                    } else {
                        "Clipboard history paused"
                    },
                );
            },
        );

        let ctrl_clr_lock = Rc::clone(&self.ctrl);
        let row_clr_lock = toggle_row(
            "Clear on Lock",
            "Wipe saved items and the active clipboard when locking",
            cfg.clear_clipboard_on_lock,
            move |active| {
                ctrl_clr_lock
                    .config
                    .borrow_mut()
                    .privacy_accessibility
                    .clear_clipboard_on_lock = active;
                ctrl_clr_lock.persist_and_sync(
                    None,
                    if active {
                        "Clipboard will clear on lock"
                    } else {
                        "Clipboard kept across lock"
                    },
                );
            },
        );

        let clr_clip_btn = Button::with_label("Clear…");
        clr_clip_btn.add_css_class("settings-destructive-btn");
        clr_clip_btn.set_valign(Align::Center);
        clr_clip_btn.set_sensitive(snap.clipboard_count > 0);
        {
            let v = self.clone();
            let count = snap.clipboard_count;
            clr_clip_btn.connect_clicked(move |_| {
                let v_c = v.clone();
                confirm_action_dialog(
                    &v.ctrl.window,
                    "Clear Clipboard History?",
                    &format!(
                        "Removes {count} saved clipboard item{}, including pinned items, and clears your current clipboard.",
                        if count == 1 { "" } else { "s" }
                    ),
                    "Clear",
                    true,
                    move || {
                        let v_done = v_c.clone();
                        run_async(security::clear_clipboard_history_disk, move |res| match res {
                            Ok(n) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "Cleared {}",
                                    plural_count(n, "clipboard item", "clipboard items")
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => v_done.ctrl.set_status_err(&e),
                        });
                    },
                );
            });
        }
        let row_clr_clip = setting_row(
            "Saved Items",
            &format!(
                "{} saved item{}",
                snap.clipboard_count,
                if snap.clipboard_count == 1 { "" } else { "s" }
            ),
            &clr_clip_btn,
        );

        append_rows(&clip_card, vec![row_rec, row_clr_lock, row_clr_clip]);
        self.detail_box.append(&clip_card);

        self.detail_box.append(&section_heading("Recent Files"));
        let rec_card = boxed_card();

        let ctrl_rf = Rc::clone(&self.ctrl);
        let row_rf = toggle_row(
            "Remember Recent Files",
            "Track opened documents across Files and open dialogs",
            cfg.recent_files_enabled,
            move |active| {
                ctrl_rf
                    .config
                    .borrow_mut()
                    .privacy_accessibility
                    .recent_files_enabled = active;
                run_async(move || security::sync_gtk_recent_files_enabled(active), |_| {});
                ctrl_rf.persist_and_sync(
                    None,
                    if active {
                        "Recent files tracking enabled"
                    } else {
                        "Recent files tracking disabled"
                    },
                );
            },
        );

        let clr_rf_btn = Button::with_label("Clear…");
        clr_rf_btn.add_css_class("settings-destructive-btn");
        clr_rf_btn.set_valign(Align::Center);
        clr_rf_btn.set_sensitive(snap.recent_files_count > 0);
        {
            let v = self.clone();
            let count = snap.recent_files_count;
            clr_rf_btn.connect_clicked(move |_| {
                let v_c = v.clone();
                confirm_action_dialog(
                    &v.ctrl.window,
                    "Clear Recent Files?",
                    &format!(
                        "Removes {count} entr{} from your recent files list. Your files are not deleted.",
                        if count == 1 { "y" } else { "ies" }
                    ),
                    "Clear",
                    true,
                    move || {
                        let v_done = v_c.clone();
                        run_async(security::clear_recent_files, move |res| match res {
                            Ok(n) => {
                                v_done.ctrl.set_status_ok(&format!(
                                    "Cleared {}",
                                    plural_count(n, "recent file entry", "recent file entries")
                                ));
                                v_done.refresh_async();
                            }
                            Err(e) => v_done.ctrl.set_status_err(&e),
                        });
                    },
                );
            });
        }
        let row_clr_rf = setting_row(
            "Tracked Documents",
            &format!(
                "{} tracked document{}",
                snap.recent_files_count,
                if snap.recent_files_count == 1 { "" } else { "s" }
            ),
            &clr_rf_btn,
        );

        append_rows(&rec_card, vec![row_rf, row_clr_rf]);
        self.detail_box.append(&rec_card);
        self.detail_box.append(&footer_caption(
            "Clearing recent files removes only the history list. Your files are not deleted.",
        ));
    }

    // ── 11. System Protection ────────────────────────────────────────────────
    fn render_system_protection_detail(&self, snap: &PrivacySecuritySnapshot) {
        let sec = &snap.security;
        let card = boxed_card();

        let mac_sub = if sec.mac_enabled {
            "Confining supported system services and apps"
        } else {
            "Not enforcing"
        };
        let rows = vec![
            setting_row(
                &sec.mac_name,
                mac_sub,
                &status_indicator(
                    Some(if sec.mac_enabled { "ok" } else { "warn" }),
                    if sec.mac_enabled { "On" } else { "Off" },
                ),
            ),
            setting_row(
                "Secure Boot",
                "Verifies startup software signatures",
                &status_indicator(
                    if sec.secure_boot_enabled {
                        Some("ok")
                    } else if sec.secure_boot_supported {
                        Some("warn")
                    } else {
                        None
                    },
                    &sec.secure_boot_label,
                ),
            ),
            setting_row(
                "Keyring",
                &sec.keyring_provider,
                &status_indicator(
                    Some(if sec.keyring_active { "ok" } else { "off" }),
                    if sec.keyring_active { "Active" } else { "Inactive" },
                ),
            ),
            setting_row(
                "Remote Login (SSH)",
                "Allows remote terminal sign-in over the network",
                &status_indicator(
                    Some(if sec.ssh_active { "warn" } else { "off" }),
                    if sec.ssh_active { "On" } else { "Off" },
                ),
            ),
        ];
        append_rows(&card, rows);
        self.detail_box.append(&card);

        self.detail_box.append(&section_heading("Account"));
        let acct_card = boxed_card();
        let display_name = profile::resolve_display_name(&self.ctrl.config.borrow().profile);
        let role = if sec.current_user_is_admin {
            "Administrator"
        } else {
            "Standard"
        };
        let acct_sub = if display_name.eq_ignore_ascii_case(&sec.current_username) {
            ""
        } else {
            sec.current_username.as_str()
        };
        acct_card.append(&value_row(&display_name, acct_sub, role));
        self.detail_box.append(&acct_card);
        self.detail_box.append(&footer_caption(
            "Secure Boot is configured in your computer firmware. Change your login password in Lock Screen & Password.",
        ));
    }
}

// ============================================================================
// Frameless macOS Sheet-Style Change Password Modal
// ============================================================================

fn open_change_password_dialog(ctrl: &Rc<SettingsController>, display_name: &str, username: &str) {
    let dialog = Window::builder()
        .transient_for(&ctrl.window)
        .modal(true)
        .resizable(false)
        .decorated(false)
        .title("Change Password")
        .default_width(396)
        .build();
    dialog.add_css_class("neon-settings-window");
    if ctrl.window.has_css_class("ui-android") {
        dialog.add_css_class("ui-android");
    }

    // Escape closes the dialog cleanly.
    {
        let dlg = dialog.clone();
        let key = EventControllerKey::new();
        key.connect_key_pressed(move |_, k, _, _| {
            if k == gdk::Key::Escape {
                dlg.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        dialog.add_controller(key);
    }

    let vbox = GtkBox::new(Orientation::Vertical, 12);
    vbox.set_margin_top(16);
    vbox.set_margin_bottom(18);
    vbox.set_margin_start(20);
    vbox.set_margin_end(20);

    // Clean draggable header with circular Close button (no repeated title/badge!)
    let handle = WindowHandle::new();
    let hdr = GtkBox::new(Orientation::Horizontal, 8);
    hdr.add_css_class("privacy-dialog-header");
    hdr.set_valign(Align::Center);

    let hdr_text = GtkBox::new(Orientation::Vertical, 1);
    hdr_text.set_hexpand(true);
    let title = Label::new(Some("Change Password"));
    title.add_css_class("privacy-dialog-title");
    title.set_halign(Align::Start);
    let sub_text = if display_name.eq_ignore_ascii_case(username) {
        username.to_string()
    } else {
        format!("{display_name} ({username})")
    };
    let sub = Label::new(Some(&sub_text));
    sub.add_css_class("privacy-dialog-sub");
    sub.set_halign(Align::Start);
    hdr_text.append(&title);
    hdr_text.append(&sub);

    let close_btn = Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("privacy-dialog-close");
    close_btn.set_valign(Align::Start);
    close_btn.set_tooltip_text(Some("Close"));
    close_btn.update_property(&[accessible::Property::Label("Close")]);
    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| dlg.close());
    }

    hdr.append(&hdr_text);
    hdr.append(&close_btn);
    handle.set_child(Some(&hdr));
    vbox.append(&handle);

    // Flat unboxed form (no card-in-dialog!)
    let form = GtkBox::new(Orientation::Vertical, 9);

    let current_entry = PasswordEntry::new();
    current_entry.set_show_peek_icon(true);
    current_entry.set_placeholder_text(Some("Current password"));
    current_entry.set_hexpand(true);
    current_entry.update_property(&[accessible::Property::Label("Current password")]);

    let new_entry = PasswordEntry::new();
    new_entry.set_show_peek_icon(true);
    new_entry.set_placeholder_text(Some("New password"));
    new_entry.set_hexpand(true);
    new_entry.update_property(&[accessible::Property::Label("New password")]);

    let verify_entry = PasswordEntry::new();
    verify_entry.set_show_peek_icon(true);
    verify_entry.set_placeholder_text(Some("Verify new password"));
    verify_entry.set_hexpand(true);
    verify_entry.update_property(&[accessible::Property::Label("Verify new password")]);

    form.append(&form_row("Current Password", &current_entry));
    form.append(&form_row("New Password", &new_entry));
    form.append(&form_row("Verify", &verify_entry));
    vbox.append(&form);

    // Strength meter stays hidden until the user types a new password.
    let strength_row = GtkBox::new(Orientation::Horizontal, 8);
    strength_row.set_valign(Align::Center);
    strength_row.set_visible(false);
    let strength_bar = ProgressBar::new();
    strength_bar.add_css_class("privacy-pw-bar");
    strength_bar.set_hexpand(true);
    strength_bar.set_valign(Align::Center);
    strength_bar.set_fraction(0.0);
    let strength_lbl = Label::new(None);
    strength_lbl.add_css_class("settings-row-desc");
    strength_lbl.set_halign(Align::End);
    strength_row.append(&strength_bar);
    strength_row.append(&strength_lbl);
    vbox.append(&strength_row);

    let err_lbl = Label::new(None);
    err_lbl.add_css_class("privacy-error-box");
    err_lbl.set_halign(Align::Fill);
    err_lbl.set_xalign(0.0);
    err_lbl.set_wrap(true);
    err_lbl.set_visible(false);
    vbox.append(&err_lbl);

    let actions = GtkBox::new(Orientation::Horizontal, 8);
    actions.set_halign(Align::End);
    actions.set_margin_top(4);

    let busy_spin = Spinner::new();
    busy_spin.set_visible(false);
    actions.append(&busy_spin);

    let cancel_btn = Button::with_label("Cancel");
    cancel_btn.add_css_class("settings-secondary-btn");
    {
        let dlg = dialog.clone();
        cancel_btn.connect_clicked(move |_| dlg.close());
    }

    let submit_btn = Button::with_label("Change Password");
    submit_btn.add_css_class("settings-primary-btn");
    submit_btn.set_sensitive(false);

    actions.append(&cancel_btn);
    actions.append(&submit_btn);
    vbox.append(&actions);

    let update_validation: Rc<dyn Fn()> = {
        let cur = current_entry.clone();
        let nw = new_entry.clone();
        let ver = verify_entry.clone();
        let s_row = strength_row.clone();
        let bar = strength_bar.clone();
        let lbl = strength_lbl.clone();
        let err = err_lbl.clone();
        let sub_b = submit_btn.clone();
        Rc::new(move || {
            let c_txt = cur.text();
            let n_txt = nw.text();
            let v_txt = ver.text();

            if n_txt.is_empty() {
                s_row.set_visible(false);
            } else {
                let (score, s_lbl) = evaluate_password_strength(&n_txt);
                for cls in ["weak", "fair", "good", "strong"] {
                    bar.remove_css_class(cls);
                }
                bar.set_fraction(f64::from(score) / 4.0);
                match score {
                    1 => bar.add_css_class("weak"),
                    2 => bar.add_css_class("fair"),
                    3 => bar.add_css_class("good"),
                    _ => bar.add_css_class("strong"),
                }
                lbl.set_text(s_lbl);
                s_row.set_visible(true);
            }

            let mismatch = !v_txt.is_empty() && n_txt != v_txt;
            let same_as_old = !c_txt.is_empty() && !n_txt.is_empty() && c_txt == n_txt;
            if mismatch {
                err.set_text("New password and verification do not match.");
                err.set_visible(true);
            } else if same_as_old {
                err.set_text("New password must be different from your current password.");
                err.set_visible(true);
            } else {
                err.set_visible(false);
            }

            let ready = !c_txt.is_empty() && !n_txt.is_empty() && n_txt == v_txt && c_txt != n_txt;
            sub_b.set_sensitive(ready);
        })
    };

    for field in [&current_entry, &new_entry, &verify_entry] {
        let val = Rc::clone(&update_validation);
        field.connect_changed(move |_| val());
    }

    let do_submit: Rc<dyn Fn()> = {
        let cur = current_entry.clone();
        let nw = new_entry.clone();
        let ver = verify_entry.clone();
        let err = err_lbl.clone();
        let spin = busy_spin.clone();
        let sub_b = submit_btn.clone();
        let cancel_b = cancel_btn.clone();
        let dlg = dialog.clone();
        let ctrl_c = Rc::clone(ctrl);
        Rc::new(move || {
            let c_pw = cur.text().to_string();
            let n_pw = nw.text().to_string();
            let v_pw = ver.text().to_string();
            if c_pw.is_empty() || n_pw.is_empty() || n_pw != v_pw || c_pw == n_pw {
                return;
            }
            err.set_visible(false);
            spin.set_visible(true);
            spin.start();
            sub_b.set_sensitive(false);
            cancel_b.set_sensitive(false);
            cur.set_sensitive(false);
            nw.set_sensitive(false);
            ver.set_sensitive(false);

            let err_d = err.clone();
            let spin_d = spin.clone();
            let sub_d = sub_b.clone();
            let cancel_d = cancel_b.clone();
            let cur_d = cur.clone();
            let nw_d = nw.clone();
            let ver_d = ver.clone();
            let dlg_d = dlg.clone();
            let ctrl_d = Rc::clone(&ctrl_c);

            run_async(
                move || security::change_current_user_password(&c_pw, &n_pw),
                move |res| {
                    spin_d.stop();
                    spin_d.set_visible(false);
                    match res {
                        Ok(()) => {
                            cur_d.set_text("");
                            nw_d.set_text("");
                            ver_d.set_text("");
                            dlg_d.close();
                            ctrl_d.set_status_ok("Login password updated");
                        }
                        Err(msg) => {
                            cancel_d.set_sensitive(true);
                            cur_d.set_sensitive(true);
                            nw_d.set_sensitive(true);
                            ver_d.set_sensitive(true);
                            sub_d.set_sensitive(true);
                            err_d.set_text(&msg);
                            err_d.set_visible(true);
                            cur_d.grab_focus();
                        }
                    }
                },
            );
        })
    };

    {
        let act = Rc::clone(&do_submit);
        submit_btn.connect_clicked(move |_| act());
    }
    {
        let act = Rc::clone(&do_submit);
        verify_entry.connect_activate(move |_| act());
    }

    dialog.set_child(Some(&vbox));
    dialog.present();
    current_entry.grab_focus();
}

// ============================================================================
// UI & Icon Helpers
// ============================================================================

fn form_row(label: &str, field: &impl IsA<gtk4::Widget>) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 10);
    row.set_valign(Align::Center);
    let lbl = Label::new(Some(label));
    lbl.add_css_class("privacy-form-label");
    lbl.set_halign(Align::Start);
    lbl.set_xalign(0.0);
    row.append(&lbl);
    row.append(field);
    row
}

fn value_row(title: &str, subtitle: &str, value: &str) -> GtkBox {
    let val = Label::new(Some(value));
    val.add_css_class("privacy-row-meta");
    val.set_valign(Align::Center);
    val.set_halign(Align::End);
    val.set_hexpand(false);
    val.set_wrap(false);
    val.set_ellipsize(pango::EllipsizeMode::End);
    val.set_max_width_chars(32);
    val.set_selectable(false);
    if !value.is_empty() {
        val.set_tooltip_text(Some(value));
    }
    setting_row(title, subtitle, &val)
}

fn app_permission_row(
    icon: &Image,
    title: &str,
    subtitle: &str,
    tooltip: Option<&str>,
    control: &impl IsA<gtk4::Widget>,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 10);
    row.add_css_class("settings-row");
    row.set_valign(Align::Center);
    if let Some(tip) = tooltip {
        row.set_tooltip_text(Some(tip));
    }

    icon.set_valign(Align::Center);
    row.append(icon);

    let text = GtkBox::new(Orientation::Vertical, 1);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let t = Label::new(Some(title));
    t.add_css_class("settings-row-title");
    t.set_halign(Align::Start);
    t.set_ellipsize(pango::EllipsizeMode::End);
    text.append(&t);

    if !subtitle.is_empty() {
        let s = Label::new(Some(subtitle));
        s.add_css_class("settings-row-desc");
        s.set_halign(Align::Start);
        s.set_ellipsize(pango::EllipsizeMode::End);
        text.append(&s);
    }

    row.append(&text);
    control.set_valign(Align::Center);
    row.append(control);
    row
}

fn status_text_widget(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("privacy-row-meta");
    lbl.set_valign(Align::Center);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_max_width_chars(22);
    lbl
}

fn status_indicator(dot_variant: Option<&str>, text: &str) -> GtkBox {
    let wrap = GtkBox::new(Orientation::Horizontal, 6);
    wrap.set_valign(Align::Center);

    if let Some(variant) = dot_variant {
        let dot = GtkBox::new(Orientation::Horizontal, 0);
        dot.add_css_class("privacy-status-dot");
        dot.add_css_class(variant);
        dot.set_valign(Align::Center);
        wrap.append(&dot);
    }

    let lbl = Label::new(Some(text));
    lbl.add_css_class("privacy-status-text");
    if let Some(variant) = dot_variant {
        if variant == "ok" || variant == "warn" {
            lbl.add_css_class(variant);
        }
    }
    lbl.set_valign(Align::Center);
    wrap.append(&lbl);
    wrap
}

fn footer_caption(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("privacy-footer-caption");
    lbl.set_halign(Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl
}

fn empty_card_hint(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("cc-empty-hint");
    lbl.set_halign(Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl
}

fn append_widget_rows<W: IsA<gtk4::Widget>>(card: &GtkBox, rows: Vec<W>) {
    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            card.append(&row_separator());
        }
        card.append(&row);
    }
}

fn clear_children(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn build_icon_lookup_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for app in apps::discover_installed_apps() {
        let Some(icon) = app.icon.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let desktop_low = app.desktop_id.to_ascii_lowercase();
        let stem = desktop_low
            .strip_suffix(".desktop")
            .unwrap_or(&desktop_low)
            .to_string();
        map.entry(desktop_low).or_insert_with(|| icon.clone());
        map.entry(stem).or_insert_with(|| icon.clone());
        map.entry(app.name.trim().to_ascii_lowercase())
            .or_insert(icon);
    }
    map
}

fn build_fallback_app_icon() -> Image {
    let img = Image::from_icon_name("application-x-executable-symbolic");
    img.set_pixel_size(18);
    img.set_size_request(24, 24);
    img.set_halign(Align::Center);
    img.set_valign(Align::Center);
    img.add_css_class("privacy-app-fallback");
    img
}

fn find_flatpak_icon_file(name: &str) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/flatpak/exports/share/icons/hicolor"));
    }
    roots.push(PathBuf::from(
        "/var/lib/flatpak/exports/share/icons/hicolor",
    ));
    let subpaths = [
        ("scalable/apps", "svg"),
        ("128x128/apps", "png"),
        ("64x64/apps", "png"),
        ("48x48/apps", "png"),
        ("256x256/apps", "png"),
        ("512x512/apps", "png"),
        ("32x32/apps", "png"),
    ];
    for root in roots {
        for (dir, ext) in subpaths {
            let p = root.join(dir).join(format!("{name}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn build_app_icon(app_id: &str, display_name: &str, icon_map: &HashMap<String, String>) -> Image {
    let mut candidates = Vec::new();
    let id_low = app_id.trim().to_ascii_lowercase();
    let name_low = display_name.trim().to_ascii_lowercase();

    if let Some(icon) = icon_map.get(&id_low) {
        candidates.push(icon.as_str());
    }
    let with_desktop = format!("{id_low}.desktop");
    if let Some(icon) = icon_map.get(&with_desktop) {
        candidates.push(icon.as_str());
    }
    if let Some(icon) = icon_map.get(&name_low) {
        candidates.push(icon.as_str());
    }
    if !app_id.trim().is_empty() {
        candidates.push(app_id.trim());
    }

    let theme = gdk::Display::default().map(|d| IconTheme::for_display(&d));
    for cand in candidates {
        if Path::new(cand).is_file() {
            let img = Image::from_file(cand);
            img.set_pixel_size(24);
            img.set_size_request(24, 24);
            img.add_css_class("privacy-app-icon");
            return img;
        }
        if let Some(ref th) = theme
            && th.has_icon(cand)
        {
            let img = Image::from_icon_name(cand);
            img.set_pixel_size(24);
            img.set_size_request(24, 24);
            img.add_css_class("privacy-app-icon");
            return img;
        }
        if let Some(path) = find_flatpak_icon_file(cand) {
            let img = Image::from_file(&path);
            img.set_pixel_size(24);
            img.set_size_request(24, 24);
            img.add_css_class("privacy-app-icon");
            return img;
        }
    }

    build_fallback_app_icon()
}

fn disambiguate_app_labels(grants: &[security::DocumentAppGrant]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for g in grants {
        *counts.entry(g.display_name.clone()).or_insert(0) += 1;
    }
    grants
        .iter()
        .map(|g| {
            if counts.get(&g.display_name).copied().unwrap_or(0) > 1 {
                let tail = g
                    .app_id
                    .rsplit('.')
                    .next()
                    .unwrap_or(g.app_id.as_str())
                    .trim();
                if tail.is_empty() {
                    g.display_name.clone()
                } else {
                    format!("{} ({tail})", g.display_name)
                }
            } else {
                g.display_name.clone()
            }
        })
        .collect()
}

fn clean_device_name(raw: &str) -> String {
    raw.trim()
        .strip_suffix(" (V4L2)")
        .or_else(|| raw.trim().strip_suffix("(V4L2)"))
        .unwrap_or(raw.trim())
        .trim()
        .to_string()
}

fn plural_count(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural}")
    }
}

fn plural_apps(n: usize) -> String {
    plural_count(n, "app", "apps")
}

fn format_short_duration(secs: u32) -> String {
    if secs == 0 {
        return "Never".into();
    }
    if secs >= 3600 && secs.is_multiple_of(3600) {
        let h = secs / 3600;
        return if h == 1 {
            "1 hr".into()
        } else {
            format!("{h} hr")
        };
    }
    if secs >= 60 && secs.is_multiple_of(60) {
        return format!("{} min", secs / 60);
    }
    format!("{secs}s")
}

fn format_long_duration(secs: u32) -> String {
    if secs == 0 {
        return "Never".into();
    }
    if secs >= 3600 && secs.is_multiple_of(3600) {
        let h = secs / 3600;
        return if h == 1 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        };
    }
    if secs >= 60 && secs.is_multiple_of(60) {
        let m = secs / 60;
        return if m == 1 {
            "1 minute".into()
        } else {
            format!("{m} minutes")
        };
    }
    format!("{secs} seconds")
}

fn build_auto_lock_options(current_secs: u32) -> (Vec<(u32, String)>, u32) {
    let mut opts: Vec<(u32, String)> = AUTO_LOCK_PRESETS
        .iter()
        .map(|&(secs, lbl)| (secs, lbl.to_string()))
        .collect();
    if let Some(pos) = opts.iter().position(|(secs, _)| *secs == current_secs) {
        return (opts, pos as u32);
    }
    let idx = opts.partition_point(|(secs, _)| *secs < current_secs);
    opts.insert(idx, (current_secs, format_long_duration(current_secs)));
    (opts, idx as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_lock_options_include_never_and_preserve_custom_values() {
        let (opts, idx) = build_auto_lock_options(300);
        assert_eq!(opts.first(), Some(&(0, "Never".to_string())));
        assert_eq!(opts.get(idx as usize), Some(&(300, "5 minutes".to_string())));

        let (custom, c_idx) = build_auto_lock_options(420);
        assert_eq!(
            custom.get(c_idx as usize),
            Some(&(420, "7 minutes".to_string()))
        );
        assert!(custom.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(format_short_duration(0), "Never");
        assert_eq!(format_short_duration(300), "5 min");
        assert_eq!(format_short_duration(3600), "1 hr");
    }

    #[test]
    fn clean_device_name_strips_v4l2_suffix() {
        assert_eq!(clean_device_name("HD User Facing (V4L2)"), "HD User Facing");
        assert_eq!(clean_device_name("Logitech C920"), "Logitech C920");
    }

    #[test]
    fn disambiguate_app_labels_only_suffixes_collisions() {
        let grants = vec![
            security::DocumentAppGrant {
                app_id: "org.libreoffice.LibreOffice".into(),
                display_name: "LibreOffice".into(),
                doc_ids: vec![],
                sample_paths: vec![],
            },
            security::DocumentAppGrant {
                app_id: "org.libreoffice.Writer".into(),
                display_name: "LibreOffice".into(),
                doc_ids: vec![],
                sample_paths: vec![],
            },
            security::DocumentAppGrant {
                app_id: "org.localsend.localsend_app".into(),
                display_name: "LocalSend".into(),
                doc_ids: vec![],
                sample_paths: vec![],
            },
        ];
        let labels = disambiguate_app_labels(&grants);
        assert_eq!(
            labels,
            vec![
                "LibreOffice (LibreOffice)",
                "LibreOffice (Writer)",
                "LocalSend"
            ]
        );
    }
}
