//! NEON DE Clickable Desktop Notification Toasts & Shared Activation Logic.
//!
//! Features:
//! - Standard Freedesktop Notifications v1.2 `ActionInvoked` + `NotificationClosed` D-Bus signaling.
//! - Intelligent window matching & focus (`FocusWindow`) when a notification or action is clicked.
//! - Shared relative timestamp, themed icon lookup, and toast overlay (`Layer::Overlay`)
//!   that adapts between Top-Right (Classic mode) and Bottom-Right (Combined fallback mode),
//!   and cleanly yields to the Dynamic Island when enabled.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DrawingArea,
    EventControllerMotion, Image, Label, Orientation, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{IpcRequest, WindowInfo};
use neon_system::notifications::{
    DesktopNotification, NotificationAction, NotificationStore, NotificationUrgency,
};

use crate::{
    ipc_bridge::IpcCommandSender,
    qs_icons::{QsIconKind, QsVectorIcon},
};

/// Invokes the appropriate D-Bus action (or dismisses if none) and focuses any matching
/// application window so clicking a notification brings the user straight to the app.
pub fn activate_notification(
    item: &DesktopNotification,
    explicit_action: Option<&str>,
    store: &Arc<NotificationStore>,
    windows: &[WindowInfo],
    ipc: &IpcCommandSender,
) {
    let key_to_invoke = explicit_action.or_else(|| {
        item.actions
            .iter()
            .find(|a| a.key == "default")
            .map(|a| a.key.as_str())
    });

    if let Some(key) = key_to_invoke {
        let _ = store.invoke_action(item.id, key);
    } else {
        let _ = store.dismiss(item.id, 2);
    }

    if let Some(win_id) = match_notification_window(item, windows) {
        ipc.send(IpcRequest::SetOverview { open: false });
        ipc.send(IpcRequest::FocusWindow { window_id: win_id });
    }
}

/// Filters non-`"default"` action buttons suitable for rendering as interactive pills.
pub fn visible_notification_actions(actions: &[NotificationAction]) -> Vec<&NotificationAction> {
    actions
        .iter()
        .filter(|a| a.key != "default" && !a.label.trim().is_empty())
        .take(3)
        .collect()
}

/// Matches a notification's `desktop_entry`, `app_name`, and `app_icon` against open windows
/// and returns the highest-scoring window ID if a confident match exists.
pub fn match_notification_window(item: &DesktopNotification, windows: &[WindowInfo]) -> Option<u64> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(ref de) = item.desktop_entry {
        let cleaned = de.trim().trim_end_matches(".desktop").to_ascii_lowercase();
        if cleaned.len() >= 2 {
            candidates.push(cleaned);
        }
    }
    let app_lower = item.app_name.trim().to_ascii_lowercase();
    if app_lower.len() >= 2 {
        candidates.push(app_lower.clone());
        let compact: String = app_lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if compact.len() >= 3 && compact != app_lower {
            candidates.push(compact);
        }
    }
    let icon_clean = item
        .app_icon
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_end_matches(".desktop")
        .trim_end_matches(".png")
        .trim_end_matches(".svg")
        .to_ascii_lowercase();
    if icon_clean.len() >= 3
        && !icon_clean.starts_with("dialog-")
        && !icon_clean.starts_with("preferences-")
        && !icon_clean.starts_with("notification")
    {
        candidates.push(icon_clean);
    }

    if candidates.is_empty() {
        return None;
    }

    let mut best: Option<(i32, u64)> = None;
    for win in windows {
        let aid = win
            .app_id
            .as_deref()
            .unwrap_or("")
            .trim_end_matches(".desktop")
            .to_ascii_lowercase();
        let aid_compact: String = aid.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let title = win.title.as_deref().unwrap_or("").to_ascii_lowercase();

        let mut score = 0;
        for cand in &candidates {
            if !aid.is_empty() {
                if aid == *cand || aid_compact == *cand || aid.ends_with(&format!(".{cand}")) {
                    score = score.max(100);
                } else if aid.contains(cand.as_str()) || (!aid_compact.is_empty() && cand.contains(&aid_compact)) {
                    score = score.max(65);
                }
            }
            if !title.is_empty() && cand.len() >= 4 && title.contains(cand.as_str()) {
                score = score.max(40);
            }
        }
        if score > 0 {
            if !win.minimized {
                score += 5;
            }
            if best.is_none_or(|(bscore, _)| score > bscore) {
                best = Some((score, win.id));
            }
        }
    }
    best.map(|(_, id)| id)
}

/// Formats a human-readable relative time label (`Just now`, `2m ago`, `3h ago`, etc.).
pub fn format_relative_time(received_unix_secs: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(received_unix_secs);
    format_relative_delta(now.saturating_sub(received_unix_secs))
}

fn format_relative_delta(delta_secs: u64) -> String {
    if delta_secs < 45 {
        "Just now".into()
    } else if delta_secs < 3600 {
        format!("{}m ago", (delta_secs / 60).max(1))
    } else if delta_secs < 86400 {
        format!("{}h ago", delta_secs / 3600)
    } else {
        format!("{}d ago", delta_secs / 86400)
    }
}

/// Visual layout variant for [`build_notification_card`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationCardVariant {
    /// Floating popup banner toast in the screen corner.
    Toast,
    /// Notification entry inside the scrollable Notification Center panel.
    Panel,
}

/// Maps symbolic/system notification icon names to crisp 4× supersampled Cairo vector glyphs
/// so 16px symbolic bitmaps (such as `camera-photo-symbolic`) are never upscaled pixelately.
fn resolve_vector_notification_icon(item: &DesktopNotification) -> Option<QsIconKind> {
    let raw = item.app_icon.trim();
    let lower = raw.to_ascii_lowercase();
    let base = lower.strip_suffix("-symbolic").unwrap_or(&lower);

    if base.is_empty() {
        return if item
            .desktop_entry
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            None
        } else {
            Some(match item.urgency {
                NotificationUrgency::Critical => QsIconKind::AlertTriangle,
                _ => QsIconKind::Bell,
            })
        };
    }

    if base.starts_with("camera-photo")
        || base.starts_with("applets-screenshooter")
        || base.starts_with("screenshot")
        || base.contains("screenshot")
        || base.starts_with("media-record")
    {
        return Some(QsIconKind::Screenshot);
    }
    if base.starts_with("network-wireless") || base.starts_with("nm-signal") || base == "wifi" {
        return Some(QsIconKind::Wifi { strength: 100 });
    }
    if base.starts_with("bluetooth") || base.starts_with("blueman") {
        return Some(QsIconKind::Bluetooth);
    }
    if base.starts_with("audio-volume-muted") {
        return Some(QsIconKind::SpeakerMuted);
    }
    if base.starts_with("audio-volume") || base.starts_with("audio-speakers") {
        return Some(QsIconKind::SpeakerHigh);
    }
    if base.starts_with("audio-input-microphone-muted")
        || base.starts_with("microphone-sensitivity-muted")
    {
        return Some(QsIconKind::MicMuted);
    }
    if base.starts_with("audio-input-microphone") || base.starts_with("microphone-sensitivity") {
        return Some(QsIconKind::Mic);
    }
    if base.starts_with("battery") || base.starts_with("ac-adapter") {
        let charging = base.contains("charging") || base.starts_with("ac-adapter");
        let pct = if base.contains("empty") || base.contains("caution") || base.contains("low") {
            18
        } else {
            82
        };
        return Some(QsIconKind::Battery { pct, charging });
    }
    if base.starts_with("system-shutdown") {
        return Some(QsIconKind::Power);
    }
    if base.starts_with("system-lock") || base.starts_with("changes-prevent") {
        return Some(QsIconKind::Lock);
    }
    if base.starts_with("display-brightness") {
        return Some(QsIconKind::SunHigh);
    }
    if base.starts_with("night-light") || base.starts_with("weather-clear-night") {
        return Some(QsIconKind::Moon);
    }
    if base.starts_with("user-trash") {
        return Some(QsIconKind::Trash);
    }
    if matches!(
        base,
        "dialog-warning" | "dialog-error" | "software-update-urgent"
    ) {
        return Some(QsIconKind::AlertTriangle);
    }
    if matches!(
        base,
        "dialog-information"
            | "preferences-system-notifications"
            | "notifications"
            | "notification"
    ) {
        return Some(match item.urgency {
            NotificationUrgency::Critical => QsIconKind::AlertTriangle,
            _ => QsIconKind::Bell,
        });
    }

    None
}

/// Resolves an explicit non-symbolic full-color application icon into a high-resolution
/// downsampled [`Image`]; returns `None` so callers fall back to a 4× supersampled Cairo glyph
/// rather than upscaling 16px symbolic bitmaps.
fn resolve_custom_app_icon(item: &DesktopNotification, pixel_size: i32) -> Option<Image> {
    let raw_icon = item.app_icon.trim();
    if !raw_icon.is_empty() {
        let local_path = raw_icon.strip_prefix("file://").unwrap_or(raw_icon);
        if local_path.starts_with('/') && Path::new(local_path).is_file() {
            let img = crate::desktop_apps::load_app_icon(Some(local_path), &item.app_name, pixel_size);
            img.set_halign(Align::Center);
            img.set_valign(Align::Center);
            return Some(img);
        }
    }

    let is_symbolic_or_generic = |name: &str| {
        let lower = name.to_ascii_lowercase();
        lower.is_empty()
            || lower.ends_with("-symbolic")
            || matches!(
                lower.as_str(),
                "dialog-warning"
                    | "dialog-information"
                    | "dialog-error"
                    | "preferences-system-notifications"
                    | "notifications"
            )
    };

    let theme = gdk::Display::default().map(|d| gtk4::IconTheme::for_display(&d));
    let mut candidates: Vec<&str> = Vec::new();
    if !raw_icon.is_empty() && !is_symbolic_or_generic(raw_icon) {
        candidates.push(raw_icon);
    }
    if let Some(ref de) = item.desktop_entry {
        let trimmed = de.trim().trim_end_matches(".desktop");
        if !trimmed.is_empty() && !is_symbolic_or_generic(trimmed) {
            candidates.push(trimmed);
        }
    }
    if let Some(ref th) = theme {
        for cand in candidates {
            if th.has_icon(cand) {
                let img = crate::desktop_apps::load_app_icon(Some(cand), &item.app_name, pixel_size);
                img.set_halign(Align::Center);
                img.set_valign(Align::Center);
                return Some(img);
            }
        }
    }
    None
}

/// Builds a crisp icon for a notification from `app_icon` path, icon theme, or `desktop_entry`.
pub fn build_notification_icon(item: &DesktopNotification, pixel_size: i32) -> Image {
    if let Some(img) = resolve_custom_app_icon(item, pixel_size) {
        return img;
    }
    let fallback = match item.urgency {
        NotificationUrgency::Critical => "dialog-warning-symbolic",
        _ => "preferences-system-notifications-symbolic",
    };
    let img = Image::from_icon_name(fallback);
    img.set_pixel_size(pixel_size);
    img
}

/// Builds a rounded Liquid Glass squircle icon badge (`36×36` or `38×38`) containing either a
/// 4× supersampled Cairo vector glyph or a high-res downsampled full-color app icon.
pub fn build_notification_icon_badge(
    item: &DesktopNotification,
    badge_size: i32,
    icon_size: i32,
) -> GtkBox {
    let badge = GtkBox::new(Orientation::Horizontal, 0);
    badge.add_css_class("neon-notif-icon-badge");
    if item.urgency == NotificationUrgency::Critical {
        badge.add_css_class("critical");
    }
    badge.set_size_request(badge_size, badge_size);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(Align::Center);
    badge.set_valign(Align::Start);

    if let Some(kind) = resolve_vector_notification_icon(item) {
        let glyph = match kind {
            QsIconKind::Battery { .. } => QsVectorIcon::new_sized(kind, 22, 13),
            _ => QsVectorIcon::new(kind, (icon_size - 4).clamp(16, 22)),
        };
        glyph.widget().set_hexpand(true);
        glyph.widget().set_vexpand(true);
        badge.append(glyph.widget());
    } else if let Some(img) = resolve_custom_app_icon(item, icon_size) {
        badge.add_css_class("custom-app-icon");
        img.set_hexpand(true);
        img.set_vexpand(true);
        badge.append(&img);
    } else {
        let kind = match item.urgency {
            NotificationUrgency::Critical => QsIconKind::AlertTriangle,
            _ => QsIconKind::Bell,
        };
        let glyph = QsVectorIcon::new(kind, (icon_size - 4).clamp(16, 22));
        glyph.widget().set_hexpand(true);
        glyph.widget().set_vexpand(true);
        badge.append(glyph.widget());
    }
    badge
}

/// Builds a clean, focus-ring-free dismiss button with a 4× supersampled Lucide `Close` glyph.
pub fn build_dismiss_button(tooltip: &str) -> Button {
    let btn = Button::new();
    btn.set_focus_on_click(false);
    btn.add_css_class("neon-notif-dismiss-btn");
    btn.set_size_request(22, 22);
    btn.set_hexpand(false);
    btn.set_vexpand(false);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    let ic = QsVectorIcon::new(QsIconKind::Close, 11);
    ic.widget().set_hexpand(true);
    ic.widget().set_vexpand(true);
    btn.set_child(Some(ic.widget()));
    btn
}

/// Builds a unified, Liquid Glass notification card shared between Notification Popups (Toasts)
/// and Notification Center items.
pub fn build_notification_card<FAct, FDis>(
    item: &DesktopNotification,
    variant: NotificationCardVariant,
    on_activate: FAct,
    on_dismiss: FDis,
) -> GtkBox
where
    FAct: Fn(Option<String>) + Clone + 'static,
    FDis: Fn() + 'static,
{
    let is_critical = item.urgency == NotificationUrgency::Critical;
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class(match variant {
        NotificationCardVariant::Toast => "neon-toast-card",
        NotificationCardVariant::Panel => "neon-nc-item",
    });
    if is_critical {
        card.add_css_class("critical");
    }

    let main_row = GtkBox::new(Orientation::Horizontal, 11);
    main_row.set_valign(Align::Start);

    let (badge_sz, icon_sz) = match variant {
        NotificationCardVariant::Toast => (38, 24),
        NotificationCardVariant::Panel => (36, 24),
    };
    let badge = build_notification_icon_badge(item, badge_sz, icon_sz);
    badge.set_margin_top(1);
    main_row.append(&badge);

    let right_col = GtkBox::new(Orientation::Vertical, 3);
    right_col.set_hexpand(true);
    right_col.set_valign(Align::Center);

    // Top metadata line: App name · relative timestamp (or Urgent badge) + 22×22 round dismiss
    let meta = GtkBox::new(Orientation::Horizontal, 6);
    meta.set_valign(Align::Center);

    let app_name = if item.app_name.trim().is_empty() {
        "System"
    } else {
        item.app_name.trim()
    };
    let app_lbl = Label::new(Some(app_name));
    app_lbl.add_css_class("neon-notif-app");
    app_lbl.set_halign(Align::Start);
    app_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    app_lbl.set_max_width_chars(20);
    meta.append(&app_lbl);

    if is_critical {
        let urg_tag = Label::new(Some("Urgent"));
        urg_tag.add_css_class("neon-notif-urgent-tag");
        meta.append(&urg_tag);
    }

    let time_text = match variant {
        NotificationCardVariant::Toast => "· now".to_string(),
        NotificationCardVariant::Panel => {
            format!("· {}", format_relative_time(item.received_unix_secs))
        }
    };
    let time_lbl = Label::new(Some(&time_text));
    time_lbl.add_css_class("neon-notif-time");
    time_lbl.set_hexpand(true);
    time_lbl.set_halign(Align::Start);
    meta.append(&time_lbl);

    let dismiss_btn = build_dismiss_button("Dismiss");
    dismiss_btn.connect_clicked(move |_| on_dismiss());
    meta.append(&dismiss_btn);
    right_col.append(&meta);

    // Clickable summary + body -> triggers D-Bus ActionInvoked + FocusWindow
    let body_btn = Button::new();
    body_btn.set_focus_on_click(false);
    body_btn.add_css_class("neon-notif-body-btn");
    let body_col = GtkBox::new(Orientation::Vertical, 2);
    let summary = Label::new(Some(&item.summary));
    summary.add_css_class("neon-notif-title");
    summary.set_halign(Align::Start);
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    summary.set_lines(2);
    summary.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    summary.set_max_width_chars(30);
    body_col.append(&summary);

    if !item.body.trim().is_empty() {
        let body = Label::new(Some(item.body.trim()));
        body.add_css_class("neon-notif-body");
        body.set_halign(Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        body.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        body.set_lines(3);
        body.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        body.set_max_width_chars(34);
        body_col.append(&body);
    }
    body_btn.set_child(Some(&body_col));
    {
        let act_cb = on_activate.clone();
        body_btn.connect_clicked(move |_| act_cb(None));
    }
    right_col.append(&body_btn);

    let actions = visible_notification_actions(&item.actions);
    if !actions.is_empty() {
        let act_row = GtkBox::new(Orientation::Horizontal, 6);
        act_row.add_css_class("neon-notif-actions-row");
        for (idx, act) in actions.into_iter().enumerate() {
            let abtn = Button::new();
            abtn.set_focus_on_click(false);
            abtn.add_css_class("neon-notif-action-btn");
            if idx == 0 {
                abtn.add_css_class("primary");
            }
            let albl = Label::new(Some(&act.label));
            albl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            albl.set_max_width_chars(16);
            abtn.set_child(Some(&albl));
            let key_c = act.key.clone();
            let act_cb = on_activate.clone();
            abtn.connect_clicked(move |_| act_cb(Some(key_c.clone())));
            act_row.append(&abtn);
        }
        right_col.append(&act_row);
    }

    main_row.append(&right_col);
    card.append(&main_row);
    card
}

#[derive(Clone)]
struct ToastEntry {
    item: DesktopNotification,
    total_ms: f64,
    remaining_ms: Rc<Cell<f64>>,
}

/// Draws a sleek 3px pill-rounded auto-dismiss countdown hairline at the bottom of a toast card.
fn build_toast_progress_bar(
    total_ms: f64,
    remaining_ms: Rc<Cell<f64>>,
    hovered: Rc<Cell<bool>>,
    is_critical: bool,
    on_expire: impl Fn() + 'static,
) -> DrawingArea {
    let bar = DrawingArea::new();
    bar.add_css_class("neon-toast-progress");
    if is_critical {
        bar.add_css_class("critical");
    }
    bar.set_content_height(3);
    bar.set_size_request(-1, 3);
    bar.set_hexpand(true);
    bar.set_vexpand(false);
    bar.set_can_target(false);

    let rem_draw = Rc::clone(&remaining_ms);
    bar.set_draw_func(move |area, cr, w, h| {
        if w <= 2 || h <= 0 || total_ms <= 0.0 {
            return;
        }
        let wf = f64::from(w);
        let hf = f64::from(h);
        let r = hf * 0.5;
        let col = area.color();
        let frac = (rem_draw.get() / total_ms).clamp(0.0, 1.0);

        cr.set_antialias(gtk4::cairo::Antialias::Best);
        // Subtle translucent track
        draw_capsule_bar(cr, 0.0, 0.0, wf, hf, r);
        cr.set_source_rgba(
            f64::from(col.red()),
            f64::from(col.green()),
            f64::from(col.blue()),
            0.16,
        );
        let _ = cr.fill();

        // Smooth remaining progress bar
        let fw = (wf * frac).max(0.0);
        if fw >= 1.5 {
            draw_capsule_bar(cr, 0.0, 0.0, fw, hf, r);
            cr.set_source_rgba(
                f64::from(col.red()),
                f64::from(col.green()),
                f64::from(col.blue()),
                0.86,
            );
            let _ = cr.fill();
        }
    });

    let last_us: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));
    let expired = Rc::new(Cell::new(false));
    bar.add_tick_callback(move |area, clock| {
        let now = clock.frame_time();
        let dt_ms = match last_us.get() {
            Some(prev) if now > prev => ((now - prev) as f64 / 1000.0).min(100.0),
            _ => 0.0,
        };
        last_us.set(Some(now));
        if !hovered.get() && dt_ms > 0.0 {
            let next = (remaining_ms.get() - dt_ms).max(0.0);
            remaining_ms.set(next);
            area.queue_draw();
            if next <= 0.0 && !expired.replace(true) {
                on_expire();
                return glib::ControlFlow::Break;
            }
        }
        glib::ControlFlow::Continue
    });

    bar
}

fn draw_capsule_bar(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        std::f64::consts::PI * 1.5,
    );
    cr.close_path();
}

/// Live notification toast stack rendered cleanly with Liquid Glass & Material 3 Expressive motion.
#[derive(Clone)]
pub struct NotificationOverlay {
    window: ApplicationWindow,
    container: GtkBox,
    store: Arc<NotificationStore>,
    ipc: IpcCommandSender,
    windows: Rc<RefCell<Vec<WindowInfo>>>,
    visible_toasts: Rc<RefCell<Vec<ToastEntry>>>,
    seen_ids: Rc<RefCell<HashSet<u32>>>,
    cards_by_id: Rc<RefCell<HashMap<u32, GtkBox>>>,
    suppressed: Rc<Cell<bool>>,
    island_routed: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    hovered: Rc<Cell<bool>>,
    anchor_bottom: Rc<Cell<bool>>,
    bottom_margin: Rc<Cell<i32>>,
}

impl NotificationOverlay {
    pub fn build(
        app: &Application,
        store: Arc<NotificationStore>,
        ipc: IpcCommandSender,
        windows: Rc<RefCell<Vec<WindowInfo>>>,
    ) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Notifications")
            .decorated(false)
            .resizable(false)
            .default_width(364)
            .build();
        window.add_css_class("neon-toast-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-notifications"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, false);
            window.set_anchor(Edge::Right, true);
            // Offset accounts for `.neon-toast-stack` shadow padding so visual anchor stays exact
            window.set_margin(Edge::Top, 36);
            window.set_margin(Edge::Right, 0);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let container = GtkBox::new(Orientation::Vertical, 10);
        container.add_css_class("neon-toast-stack");
        window.set_child(Some(&container));
        window.set_visible(false);

        let hovered = Rc::new(Cell::new(false));
        let overlay = Self {
            window,
            container,
            store,
            ipc,
            windows,
            visible_toasts: Rc::new(RefCell::new(Vec::new())),
            seen_ids: Rc::new(RefCell::new(HashSet::new())),
            cards_by_id: Rc::new(RefCell::new(HashMap::new())),
            suppressed: Rc::new(Cell::new(false)),
            island_routed: Rc::new(Cell::new(false)),
            is_android: Rc::new(Cell::new(false)),
            hovered: Rc::clone(&hovered),
            anchor_bottom: Rc::new(Cell::new(false)),
            bottom_margin: Rc::new(Cell::new(82)),
        };

        let motion = EventControllerMotion::new();
        {
            let hov_in = Rc::clone(&hovered);
            motion.connect_enter(move |_, _, _| {
                hov_in.set(true);
            });
            let hov_out = hovered;
            motion.connect_leave(move |_| {
                hov_out.set(false);
            });
        }
        overlay.container.add_controller(motion);
        overlay
    }

    /// Switches live between macOS Liquid Glass toast banners (`is_android == false`)
    /// and Android Material 3 Expressive heads-up toast pills (`is_android == true`).
    pub fn set_ui_style(&self, is_android: bool) {
        if self.is_android.get() == is_android {
            return;
        }
        self.is_android.set(is_android);
        if is_android {
            self.window.add_css_class("ui-android");
            self.container.add_css_class("ui-android");
        } else {
            self.window.remove_css_class("ui-android");
            self.container.remove_css_class("ui-android");
        }
        for card in self.cards_by_id.borrow().values() {
            if is_android {
                card.add_css_class("ui-android");
            } else {
                card.remove_css_class("ui-android");
            }
        }
        self.window.queue_draw();
    }

    /// Suppresses floating toasts while Quick Settings / Notification Center is open.
    pub fn set_suppressed(&self, suppressed: bool) {
        if self.suppressed.get() == suppressed {
            return;
        }
        self.suppressed.set(suppressed);
        self.rebuild();
    }

    /// Hides floating corner toasts when notifications are routed into the Dynamic Island.
    pub fn set_island_routed(&self, routed: bool) {
        if self.island_routed.get() == routed {
            return;
        }
        self.island_routed.set(routed);
        self.rebuild();
    }

    /// Switches anchor edge between Top-Right (Classic mode) and Bottom-Right (Combined fallback).
    pub fn set_anchor_bottom(&self, bottom: bool, bottom_margin: i32) {
        let m = bottom_margin.clamp(48, 160);
        if self.anchor_bottom.get() == bottom && (!bottom || self.bottom_margin.get() == m) {
            return;
        }
        self.anchor_bottom.set(bottom);
        self.bottom_margin.set(m);
        if gtk4_layer_shell::is_supported() {
            if bottom {
                self.window.set_anchor(Edge::Top, false);
                self.window.set_anchor(Edge::Bottom, true);
                self.window.set_margin(Edge::Bottom, (m - 20).max(16));
            } else {
                self.window.set_anchor(Edge::Bottom, false);
                self.window.set_anchor(Edge::Top, true);
                self.window.set_margin(Edge::Top, 36);
            }
            self.window.set_anchor(Edge::Right, true);
            self.window.set_margin(Edge::Right, 0);
        }
    }

    pub fn push_toast(&self, item: DesktopNotification) {
        if self.store.is_do_not_disturb() && item.urgency != NotificationUrgency::Critical {
            return;
        }
        let id = item.id;
        let timeout_ms = item.expire_timeout_ms;
        let total_ms = if timeout_ms > 0 {
            f64::from(timeout_ms)
        } else {
            0.0
        };
        let remaining_ms = Rc::new(Cell::new(total_ms));

        {
            let mut list = self.visible_toasts.borrow_mut();
            list.retain(|n| n.item.id != id);
            list.insert(
                0,
                ToastEntry {
                    item,
                    total_ms,
                    remaining_ms: Rc::clone(&remaining_ms),
                },
            );
            if list.len() > 4 {
                list.truncate(4);
            }
        }
        self.rebuild();

        // Fallback expiration timer for suppressed/hidden toasts (visible toasts expire cleanly
        // via their hover-pausing VSync progress bar tick callback).
        if timeout_ms > 0 {
            let this = self.clone();
            glib::timeout_add_local_once(
                Duration::from_millis((timeout_ms as u64).saturating_add(300)),
                move || {
                    this.expire_or_defer_toast(id);
                },
            );
        }
    }

    fn expire_or_defer_toast(&self, id: u32) {
        let rem = self
            .visible_toasts
            .borrow()
            .iter()
            .find(|e| e.item.id == id)
            .map(|e| e.remaining_ms.get());
        let Some(rem_ms) = rem else {
            return;
        };
        if self.hovered.get() || (self.window.is_visible() && rem_ms > 120.0) {
            let wait_ms = if self.hovered.get() {
                750
            } else {
                (rem_ms.ceil() as u64).clamp(250, 5000)
            };
            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(wait_ms), move || {
                this.expire_or_defer_toast(id);
            });
            return;
        }
        self.remove_toast(id);
    }

    pub fn remove_toast(&self, id: u32) {
        if let Some(card) = self.cards_by_id.borrow().get(&id).cloned()
            && !card.has_css_class("toast-exit")
        {
            card.add_css_class("toast-exit");
            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                this.remove_toast_immediate(id);
            });
            return;
        }
        self.remove_toast_immediate(id);
    }

    fn remove_toast_immediate(&self, id: u32) {
        self.seen_ids.borrow_mut().remove(&id);
        let changed = {
            let mut list = self.visible_toasts.borrow_mut();
            let before = list.len();
            list.retain(|n| n.item.id != id);
            list.len() != before
        };
        if changed {
            self.rebuild();
        }
    }

    pub fn clear_toasts(&self) {
        self.visible_toasts.borrow_mut().clear();
        self.seen_ids.borrow_mut().clear();
        self.rebuild();
    }

    fn rebuild(&self) {
        while let Some(child) = self.container.first_child() {
            self.container.remove(&child);
        }
        self.cards_by_id.borrow_mut().clear();

        let suppressed = self.suppressed.get() || self.island_routed.get();
        let toasts = self.visible_toasts.borrow();
        if suppressed || toasts.is_empty() {
            self.window.set_visible(false);
            return;
        }

        let mut seen = self.seen_ids.borrow_mut();
        for entry in toasts.iter() {
            let item = &entry.item;
            let is_new = seen.insert(item.id);
            let id = item.id;

            let item_act = item.clone();
            let store_act = Arc::clone(&self.store);
            let wins_act = Rc::clone(&self.windows);
            let ipc_act = self.ipc.clone();
            let ov_act = self.clone();

            let store_dis = Arc::clone(&self.store);
            let ov_dis = self.clone();

            let card = build_notification_card(
                item,
                NotificationCardVariant::Toast,
                move |action_key| {
                    activate_notification(
                        &item_act,
                        action_key.as_deref(),
                        &store_act,
                        &wins_act.borrow(),
                        &ipc_act,
                    );
                    ov_act.remove_toast(item_act.id);
                },
                move || {
                    store_dis.dismiss(id, 2);
                    ov_dis.remove_toast(id);
                },
            );

            if entry.total_ms > 0.0 {
                let ov_exp = self.clone();
                let bar = build_toast_progress_bar(
                    entry.total_ms,
                    Rc::clone(&entry.remaining_ms),
                    Rc::clone(&self.hovered),
                    item.urgency == NotificationUrgency::Critical,
                    move || ov_exp.remove_toast(id),
                );
                card.append(&bar);
            }

            if self.is_android.get() {
                card.add_css_class("ui-android");
            }
            if is_new {
                card.add_css_class("toast-enter");
            }

            self.cards_by_id.borrow_mut().insert(id, card.clone());
            self.container.append(&card);
            if is_new {
                card.add_tick_callback(|w, _| {
                    w.remove_css_class("toast-enter");
                    glib::ControlFlow::Break
                });
            }
        }
        drop(seen);

        self.window.set_visible(true);
        self.window.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_win(id: u64, app_id: &str, title: &str) -> WindowInfo {
        WindowInfo {
            id,
            workspace_id: 1,
            app_id: Some(app_id.into()),
            title: Some(title.into()),
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            focused: false,
            minimized: false,
            maximized: false,
            fullscreen: false,
            tiled: false,
            always_on_top: false,
        }
    }

    #[test]
    fn notification_window_matching_prefers_exact_app_or_title() {
        let windows = vec![
            mk_win(10, "kitty", "bash"),
            mk_win(20, "google-chrome", "ChatGPT - Google Chrome"),
            mk_win(30, "org.gnome.Nautilus", "Files"),
        ];

        let chrome_notif = DesktopNotification {
            id: 1,
            app_name: "Google Chrome".into(),
            app_icon: "google-chrome".into(),
            summary: "Reply from ChatGPT".into(),
            body: "".into(),
            urgency: NotificationUrgency::Normal,
            expire_timeout_ms: 5000,
            received_unix_secs: 0,
            dismissed: false,
            actions: Vec::new(),
            desktop_entry: Some("google-chrome".into()),
            resident: false,
        };
        assert_eq!(match_notification_window(&chrome_notif, &windows), Some(20));

        let files_notif = DesktopNotification {
            id: 2,
            app_name: "Nautilus".into(),
            app_icon: "".into(),
            summary: "Copy Complete".into(),
            body: "".into(),
            urgency: NotificationUrgency::Normal,
            expire_timeout_ms: 5000,
            received_unix_secs: 0,
            dismissed: false,
            actions: Vec::new(),
            desktop_entry: None,
            resident: false,
        };
        assert_eq!(match_notification_window(&files_notif, &windows), Some(30));
    }

    #[test]
    fn relative_time_formats_cleanly() {
        assert_eq!(format_relative_delta(5), "Just now");
        assert_eq!(format_relative_delta(125), "2m ago");
        assert_eq!(format_relative_delta(7200), "2h ago");
        assert_eq!(format_relative_delta(172_800), "2d ago");
    }

    #[test]
    fn notification_styles_enforce_circular_dismiss_and_blur_alignment() {
        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        // Notification Center outer card must stay 24px radius to match neon-renderer blur
        assert!(css.contains(".neon-nc-panel-card {\n"));
        assert!(css.contains("border-radius: 24px;"));
        // Dismiss button must be true 1:1 22x22 circle with zero horizontal padding and zero red hover
        let dismiss_pos = css
            .find("button.neon-notif-dismiss-btn {")
            .expect("dismiss button rule present");
        let dismiss_block = &css[dismiss_pos..dismiss_pos + 360];
        assert!(dismiss_block.contains("min-width: 22px;"));
        assert!(dismiss_block.contains("min-height: 22px;"));
        assert!(dismiss_block.contains("padding: 0;"));
        assert!(dismiss_block.contains("border-radius: 999px;"));
        let dismiss_hover_pos = css
            .find("button.neon-notif-dismiss-btn:hover {")
            .expect("dismiss button hover rule present");
        let dismiss_hover_block = &css[dismiss_hover_pos..dismiss_hover_pos + 180];
        assert!(
            !dismiss_hover_block.contains("239, 68, 68"),
            "dismiss button hover must not use harsh red fill"
        );

        let android_css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo {
                ui_style: "android".into(),
                ..Default::default()
            },
            &neon_ipc::EffectsInfo::default(),
        );
        let android_dis_pos = android_css
            .find(".ui-android button.neon-notif-dismiss-btn:hover {")
            .expect("android dismiss hover rule present");
        let android_dis_block = &android_css[android_dis_pos..android_dis_pos + 220];
        assert!(
            !android_dis_block.contains("239, 68, 68")
                && !android_dis_block.contains("#93000a")
                && !android_dis_block.contains("error"),
            "Android dismiss button hover must use calm tonal surface, not red"
        );
        // Toast stack provides shadow breathing room so floating shadow never clips
        assert!(css.contains(".neon-toast-stack {"));
        assert!(css.contains(".neon-toast-progress {"));
        // Custom calendar day cells stay true 1:1 30×30 circles with constant 1px border (no click resize)
        let cal_day_pos = css
            .find("button.neon-nc-cal-day {")
            .expect("custom calendar day rule present");
        let cal_day_block = &css[cal_day_pos..cal_day_pos + 360];
        assert!(cal_day_block.contains("min-width: 30px;"));
        assert!(cal_day_block.contains("min-height: 30px;"));
        assert!(cal_day_block.contains("border: 1px solid transparent;"));
        assert!(cal_day_block.contains("border-radius: 999px;"));
        // Action buttons never upscale on hover (prevents 1x fractional font blur)
        let act_hover_pos = css
            .find("button.neon-notif-action-btn:hover {")
            .expect("action hover rule present");
        let act_hover_block = &css[act_hover_pos..act_hover_pos + 220];
        assert!(!act_hover_block.contains("scale(1.02)"));
        // Active tiles & Notification Center panel have no aliased gradients or inset top stripes
        let nc_pos = css.find(".neon-nc-panel-card {").expect("nc card present");
        let nc_block = &css[nc_pos..nc_pos + 220];
        assert!(nc_block.contains("background-image: none;"));
        let cal_sel_pos = css
            .find("button.neon-nc-cal-day.selected,")
            .expect("selected day rule present");
        let cal_sel_block = &css[cal_sel_pos..cal_sel_pos + 260];
        assert!(cal_sel_block.contains("background-image: none;"));
        assert!(cal_sel_block.contains("border-color: transparent;"));
        assert!(!cal_sel_block.contains("inset 0 1px 0"));
        let qs_act_pos = css
            .find(".neon-qs-split-pill.active {")
            .expect("active qs split pill rule present");
        let qs_act_block = &css[qs_act_pos..qs_act_pos + 240];
        assert!(qs_act_block.contains("background-image: none;"));
        assert!(qs_act_block.contains("border: 1px solid transparent;"));
        assert!(!qs_act_block.contains("inset 0 1px 0"));
    }

    #[test]
    fn symbolic_notification_icons_map_to_supersampled_vectors() {
        let make = |icon: &str, urgency: NotificationUrgency| DesktopNotification {
            id: 1,
            app_name: "NEON DE".into(),
            app_icon: icon.into(),
            summary: "Test".into(),
            body: String::new(),
            urgency,
            expire_timeout_ms: -1,
            received_unix_secs: 0,
            dismissed: false,
            actions: vec![],
            desktop_entry: None,
            resident: false,
        };
        assert_eq!(
            resolve_vector_notification_icon(&make("camera-photo-symbolic", NotificationUrgency::Normal)),
            Some(QsIconKind::Screenshot)
        );
        assert_eq!(
            resolve_vector_notification_icon(&make("bluetooth-active-symbolic", NotificationUrgency::Normal)),
            Some(QsIconKind::Bluetooth)
        );
        assert_eq!(
            resolve_vector_notification_icon(&make(
                "network-wireless-signal-excellent-symbolic",
                NotificationUrgency::Normal
            )),
            Some(QsIconKind::Wifi { strength: 100 })
        );
        assert_eq!(
            resolve_vector_notification_icon(&make("dialog-warning-symbolic", NotificationUrgency::Critical)),
            Some(QsIconKind::AlertTriangle)
        );
        assert_eq!(
            resolve_vector_notification_icon(&make("firefox", NotificationUrgency::Normal)),
            None
        );
    }
}
