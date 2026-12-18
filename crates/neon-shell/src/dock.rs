//! NEON DE macOS-Inspired Glass Floating Dock (`zwlr_layer_shell_v1` `Layer::Top`).
//!
//! Supports live-configurable:
//! - **Position**: Bottom (default), Left, or Right edge — adapts layer anchor, orientation,
//!   edge sensor, and exclusive zone live without restart.
//! - **Icon Size**: Tiny (24px), Compact (30px), Small (36px), Medium (42px), Large (52px) (22–64px).
//! - **Magnification**: Toggleable smooth hover magnification (`dock-magnify`).
//! - **Live Pin / Unpin**: Dynamically syncs pinned favorites from `dock_pinned_apps`.
//! - **Visibility Modes**: Always Visible, Auto-Hide, Smart Hide (Intelligent), and Fullscreen Removal.
//! - **Unified macOS Context Menus**: Rich per-app right-click menu (Open, New Window, XDG App
//!   Actions, Pin/Unpin, Launch at Login, Show All Windows, Move to Workspace, Hide, Quit) and
//!   empty dock menu (Position, Size, Magnification, Auto Hide, Dock Settings).

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CenterBox, DrawingArea,
    EventControllerMotion, GestureClick, Image, Label, Orientation, Separator, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{DesktopSnapshot, IpcRequest};
use neon_system::{
    SystemSnapshot,
    power::BatteryState,
    tray::{TrayAction, TrayActionSender, TrayItem, TrayMenuItem},
};

use crate::{
    context_menu::{ContextMenuOverlay, PanelMenuZone},
    desktop_apps::{
        DesktopApp, clear_icon_cache, load_app_icon, resolve_window_desktop_app,
        select_favorites_with_pins,
    },
    dock_preview::{DockPreviewAnchor, DockPreviewPopup, DockPreviewTarget},
    dock_wave_slot::DockWaveSlot,
    ipc_bridge::IpcCommandSender,
    notification_center::NotificationCenterPanel,
    panel::{
        NetworkIconVisual, PendingTrayMenu, battery_icon_name, bluetooth_status_icon_info,
        build_tray_icon, draw_bluetooth_status_icon, draw_control_center_icon,
        draw_network_status_icon, draw_workspaces_taskview_icon, format_date_short,
        format_time_only, launch_sibling_binary, network_status_visual,
    },
    qs_icons::{QsIconKind, QsVectorIcon},
    quick_settings::QuickSettingsPanel,
    spotlight::{SpotlightOverlay, draw_spotlight_menubar_icon},
    workspaces_panel::WorkspacesPanel,
};

type DockWindowSig = (u64, Option<String>, Option<String>, bool, bool);

struct DockWaveItemState {
    btn: Button,
    slot: DockWaveSlot,
    rel_center: f64,
    cur_weight: f64,
    cur_parting: f64,
}

#[derive(Default)]
struct DockWaveState {
    items: Vec<DockWaveItemState>,
    pitch: f64,
    vertical: bool,
    dirty: bool,
    last_window_pos: Option<(f64, f64)>,
    target_cursor_rel: Option<f64>,
    tick_active: bool,
    last_frame_us: Option<i64>,
    pending_replay: bool,
    pending_settle: bool,
    settled_anim_gen: u64,
}

fn truncate_dock_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        while s.ends_with(' ') {
            s.pop();
        }
        s.push('…');
        s
    }
}

/// Dwell duration before showing an icon's plain text name when the cursor rests on a dock icon.
const DOCK_LABEL_DWELL_MS: u64 = 950;

/// Minimal floating normal-text app name rendered cleanly above bottom dock/panel icons
/// (or beside vertical left/right dock icons) only after a long cursor dwell.
#[derive(Clone)]
struct DockLabelPopup {
    window: ApplicationWindow,
    label: Label,
    token: Rc<Cell<u64>>,
}

impl DockLabelPopup {
    fn new(app: &Application) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Dock Label")
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class("neon-dock-tooltip-window");
        window.set_can_target(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-dock-tooltip"));
            window.set_layer(Layer::Overlay);
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(-1);
        }

        // Transparent outer margin ensures text shadow renders smoothly without edge clipping.
        let wrap = GtkBox::new(Orientation::Horizontal, 0);
        wrap.add_css_class("neon-dock-tooltip-wrap");
        wrap.set_halign(Align::Center);
        wrap.set_valign(Align::Center);
        wrap.set_can_target(false);

        let pill = GtkBox::new(Orientation::Horizontal, 0);
        pill.add_css_class("neon-dock-tooltip-pill");
        pill.set_halign(Align::Center);
        pill.set_valign(Align::Center);
        pill.set_can_target(false);

        let label = Label::new(None);
        label.add_css_class("neon-dock-tooltip-label");
        label.set_single_line_mode(true);
        label.set_ellipsize(gtk4::pango::EllipsizeMode::None);
        label.set_can_target(false);

        pill.append(&label);
        wrap.append(&pill);
        window.set_child(Some(&wrap));
        window.set_visible(false);

        Self {
            window,
            label,
            token: Rc::new(Cell::new(0)),
        }
    }

    /// Hides any active label immediately and schedules showing plain normal text only if the
    /// cursor stays resting on `button` for `DOCK_LABEL_DWELL_MS`.
    fn schedule_show(
        &self,
        title: String,
        hide_state: Rc<RefCell<DockHideState>>,
        context_menu: ContextMenuOverlay,
        container: GtkBox,
        taskbar_box: CenterBox,
        button: Button,
    ) {
        self.hide_immediate();
        if title.trim().is_empty() {
            return;
        }
        let expected = self.token.get();
        let popup = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(DOCK_LABEL_DWELL_MS), move || {
            if popup.token.get() != expected {
                return;
            }
            let (pos, combined, band) = {
                let st = hide_state.borrow();
                if !st.currently_shown
                    || st.preview_open
                    || st.overview_open
                    || st.workspaces_open
                    || st.qs_open
                    || st.nc_open
                {
                    return;
                }
                (
                    st.position.clone(),
                    st.combined_mode,
                    dock_band_px_for_preview(&st, &container, &taskbar_box),
                )
            };
            let (out_w, out_h) = context_menu.output_size();
            let (sx, sy) = dock_button_center_screen_coords(&context_menu, &container, &button, &pos);
            popup.show_now(&title, sx, sy, &pos, band, combined, out_w, out_h);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_now(
        &self,
        title: &str,
        screen_x: i32,
        screen_y: i32,
        pos: &str,
        band_px: i32,
        combined: bool,
        out_w: i32,
        out_h: i32,
    ) {
        let display = truncate_dock_label(title, 28);
        if display.is_empty() {
            self.hide_immediate();
            return;
        }
        self.label.set_text(&display);

        let (text_w, text_h) = self.label.create_pango_layout(Some(&display)).pixel_size();
        // Compact transparent wrap padding for plain floating text + subtle text-shadow halo.
        let total_w = (text_w + 22).clamp(36, 300);
        let total_h = (text_h + 12).clamp(24, 42);

        if gtk4_layer_shell::is_supported() {
            match pos {
                "left" => {
                    self.window.set_anchor(Edge::Left, true);
                    self.window.set_anchor(Edge::Top, true);
                    self.window.set_anchor(Edge::Right, false);
                    self.window.set_anchor(Edge::Bottom, false);
                    self.window.set_margin(Edge::Left, (band_px + 6).max(0));
                    self.window.set_margin(
                        Edge::Top,
                        (screen_y - total_h / 2).clamp(4, (out_h - total_h - 4).max(4)),
                    );
                    self.window.set_margin(Edge::Right, 0);
                    self.window.set_margin(Edge::Bottom, 0);
                }
                "right" => {
                    self.window.set_anchor(Edge::Right, true);
                    self.window.set_anchor(Edge::Top, true);
                    self.window.set_anchor(Edge::Left, false);
                    self.window.set_anchor(Edge::Bottom, false);
                    self.window.set_margin(Edge::Right, (band_px + 6).max(0));
                    self.window.set_margin(
                        Edge::Top,
                        (screen_y - total_h / 2).clamp(4, (out_h - total_h - 4).max(4)),
                    );
                    self.window.set_margin(Edge::Left, 0);
                    self.window.set_margin(Edge::Bottom, 0);
                }
                _ => {
                    // Float plain text cleanly above magnified icons with zero pill box overlap.
                    let lift = if combined { 6 } else { 14 };
                    self.window.set_anchor(Edge::Bottom, true);
                    self.window.set_anchor(Edge::Left, true);
                    self.window.set_anchor(Edge::Top, false);
                    self.window.set_anchor(Edge::Right, false);
                    self.window.set_margin(Edge::Bottom, (band_px + lift).max(0));
                    self.window.set_margin(
                        Edge::Left,
                        (screen_x - total_w / 2).clamp(4, (out_w - total_w - 4).max(4)),
                    );
                    self.window.set_margin(Edge::Top, 0);
                    self.window.set_margin(Edge::Right, 0);
                }
            }
        }
        self.window.set_default_size(-1, -1);
        self.window.queue_resize();
        self.window.set_visible(true);
        self.window.present();
    }

    fn hide_immediate(&self) {
        self.token.set(self.token.get().wrapping_add(1));
        if self.window.is_visible() {
            self.window.set_visible(false);
        }
    }

    fn set_ui_style(&self, is_android: bool) {
        if is_android {
            self.window.add_css_class("ui-android");
        } else {
            self.window.remove_css_class("ui-android");
        }
    }
}

/// Transparent top headroom (in logical px) above the Combined Bottom Taskbar so clicked
/// launch-hop icons and magnified hover icons pop cleanly ABOVE the panel border without clipping,
/// while `set_input_region` keeps that top strip 100% click-through to windows above the bar.
const COMBINED_TOP_HEADROOM_PX: i32 = 24;

#[derive(Default)]
struct DockHideState {
    is_android: bool,
    combined_mode: bool,
    combined_headroom: i32,
    combined_out_w: i32,
    auto_hide: bool,
    smart_hide: bool,
    magnification: bool,
    magnification_scale: f64,
    wave_animations_enabled: bool,
    speed_scale: f64,
    has_fullscreen: bool,
    overview_open: bool,
    workspaces_open: bool,
    qs_open: bool,
    nc_open: bool,
    preview_open: bool,
    window_overlaps_dock: bool,
    hovered_dock: bool,
    hovered_sensor: bool,
    reveal_hold_active: bool,
    reveal_hold_gen: u64,
    currently_shown: bool,
    last_exclusive: i32,
    position: String,
    icon_size: u32,
    dock_height: u32,
    anim_gen: u64,
}

type StopRecordingCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

struct RunningDockEntry {
    window_id: u64,
    icon_spec: Option<String>,
    icon_hint: String,
    btn: Button,
    title: Rc<RefCell<String>>,
    focused: Rc<Cell<bool>>,
    minimized: Rc<Cell<bool>>,
}

/// Floating glass dock (and full-width Combined Bottom Taskbar when enabled).
pub struct Dock {
    window: ApplicationWindow,
    sensor_window: ApplicationWindow,
    sensor_strip: GtkBox,
    wrapper: GtkBox,
    taskbar_box: CenterBox,
    left_zone: GtkBox,
    activities_btn: Button,
    ws_icon_area: DrawingArea,
    workspaces_box: GtkBox,
    right_zone: GtkBox,
    rec_btn: Button,
    rec_label: Label,
    on_stop_recording: StopRecordingCallback,
    tray_box: GtkBox,
    tray_sep: Separator,
    bt_btn: Button,
    bt_icon_area: DrawingArea,
    wifi_btn: Button,
    wifi_icon_area: DrawingArea,
    wifi_visual: Rc<Cell<NetworkIconVisual>>,
    power_btn: Button,
    power_icon: Image,
    power_pct_label: Label,
    spotlight_icon_area: DrawingArea,
    cc_btn: Button,
    cc_icon_area: DrawingArea,
    clock_btn: Button,
    clock_time_label: Label,
    clock_date_label: Label,
    clock_24h: Rc<Cell<bool>>,
    last_clock_text: Rc<RefCell<(String, String)>>,
    notif_dot: GtkBox,
    last_bt_tooltip: RefCell<Option<String>>,
    last_wifi_sig: RefCell<Option<(NetworkIconVisual, String)>>,
    last_power_sig: RefCell<Option<(bool, &'static str, String, String)>>,
    last_notif_dot: Cell<bool>,
    show_system_tray: Cell<bool>,
    is_light_theme: Rc<Cell<bool>>,
    last_ws_sig: RefCell<Vec<(usize, bool, usize)>>,
    tray_items: RefCell<Vec<TrayItem>>,
    pending_tray_menu: Rc<RefCell<Option<PendingTrayMenu>>>,
    tray_tx: TrayActionSender,
    container: GtkBox,
    android_drawer_btn: Button,
    android_drawer_icon: QsVectorIcon,
    android_drawer_sep: Separator,
    pinned_box: GtkBox,
    running_box: GtkBox,
    separator: Separator,
    sep2: Separator,
    settings_btn: Button,
    grid_btn: Button,
    grid_icon_area: DrawingArea,
    is_android: Cell<bool>,
    all_apps: Rc<RefCell<Vec<DesktopApp>>>,
    last_windows: RefCell<Vec<DockWindowSig>>,
    running_entries: RefCell<Vec<RunningDockEntry>>,
    known_window_ids: RefCell<HashSet<u64>>,
    seeded_windows: Cell<bool>,
    last_position: RefCell<String>,
    last_combined_mode: Cell<bool>,
    last_combined_width: Cell<i32>,
    last_combined_headroom: Cell<i32>,
    last_icon_size: Cell<u32>,
    last_dock_height: Cell<u32>,
    last_magnification: Cell<bool>,
    last_icon_theme: RefCell<String>,
    last_sensor_out: Cell<(i32, i32)>,
    last_pinned_ids: RefCell<Vec<String>>,
    overview_elevated: Cell<bool>,
    workspaces_elevated: Cell<bool>,
    last_layer_elevated: Cell<bool>,
    drawer_bg_hidden: Rc<Cell<bool>>,
    hide_state: Rc<RefCell<DockHideState>>,
    wave_state: Rc<RefCell<DockWaveState>>,
    dock_label: DockLabelPopup,
    context_menu: ContextMenuOverlay,
    dock_preview: DockPreviewPopup,
    ipc: IpcCommandSender,
}

impl Dock {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        app: &Application,
        favorites: &[DesktopApp],
        all_apps: Rc<RefCell<Vec<DesktopApp>>>,
        ipc: IpcCommandSender,
        tray_tx: TrayActionSender,
        quick_settings: QuickSettingsPanel,
        notification_center: NotificationCenterPanel,
        workspaces_panel: WorkspacesPanel,
        spotlight: SpotlightOverlay,
        context_menu: ContextMenuOverlay,
        dock_preview: DockPreviewPopup,
    ) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Dock")
            .decorated(false)
            .build();
        window.add_css_class("neon-dock-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-dock"));
            window.set_layer(Layer::Top);
            window.set_anchor(Edge::Bottom, true);
            window.set_margin(Edge::Bottom, 0);
            window.set_keyboard_mode(KeyboardMode::None);
            window.set_exclusive_zone(68);
        }

        // Invisible 6px full-edge Overlay pointer sensor for reliable Auto-Hide & Smart-Hide reveal.
        // Must stay resizable + explicitly sized to the active output edge so GTK4 always commits
        // a full-width (or full-height) Wayland input surface above maximized/overlapping windows.
        let sensor_window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Dock Sensor")
            .decorated(false)
            .resizable(true)
            .default_width(1920)
            .default_height(6)
            .build();
        sensor_window.add_css_class("neon-edge-sensor-window");
        if gtk4_layer_shell::is_supported() {
            sensor_window.init_layer_shell();
            sensor_window.set_namespace(Some("neon-dock-sensor"));
            sensor_window.set_layer(Layer::Overlay);
            sensor_window.set_anchor(Edge::Bottom, true);
            sensor_window.set_anchor(Edge::Left, true);
            sensor_window.set_anchor(Edge::Right, true);
            sensor_window.set_keyboard_mode(KeyboardMode::None);
            sensor_window.set_exclusive_zone(0);
        }
        let sensor_strip = GtkBox::new(Orientation::Horizontal, 0);
        sensor_strip.add_css_class("neon-edge-sensor-strip");
        sensor_strip.set_size_request(1920, 6);
        sensor_strip.set_hexpand(true);
        sensor_strip.set_vexpand(true);
        sensor_window.set_child(Some(&sensor_strip));
        sensor_window.set_visible(false);

        let wrapper = GtkBox::new(Orientation::Horizontal, 0);
        wrapper.add_css_class("neon-dock-wrapper");
        wrapper.set_overflow(gtk4::Overflow::Visible);
        wrapper.set_hexpand(true);
        wrapper.set_vexpand(true);

        let taskbar_box = CenterBox::new();
        taskbar_box.set_overflow(gtk4::Overflow::Visible);
        taskbar_box.set_hexpand(true);
        taskbar_box.set_vexpand(true);
        taskbar_box.set_halign(Align::Fill);
        taskbar_box.set_valign(Align::Fill);

        let container = GtkBox::new(Orientation::Horizontal, 4);
        container.add_css_class("neon-dock-container");
        container.add_css_class("dock-magnify");
        container.set_overflow(gtk4::Overflow::Visible);
        container.set_halign(Align::Center);
        container.set_valign(Align::Center);

        // Android Pixel Tablet-style App Drawer squircle button (left side of taskbar capsule,
        // visible strictly in Android Material 3 Expressive mode).
        let android_drawer_icon = QsVectorIcon::new(QsIconKind::AppDrawer, 20);
        let android_drawer_btn = Button::new();
        android_drawer_btn.add_css_class("neon-android-dock-drawer-btn");
        android_drawer_btn.set_focus_on_click(false);
        android_drawer_btn.set_halign(Align::Center);
        android_drawer_btn.set_valign(Align::Center);
        android_drawer_btn.set_overflow(gtk4::Overflow::Visible);
        android_drawer_btn.set_has_tooltip(false);
        android_drawer_btn.set_child(Some(android_drawer_icon.widget()));
        android_drawer_btn.set_visible(false);
        container.append(&android_drawer_btn);

        let android_drawer_sep = Separator::new(Orientation::Vertical);
        android_drawer_sep.add_css_class("neon-dock-separator");
        android_drawer_sep.add_css_class("neon-android-dock-sep");
        android_drawer_sep.set_halign(Align::Center);
        android_drawer_sep.set_valign(Align::Center);
        android_drawer_sep.set_visible(false);
        container.append(&android_drawer_sep);

        let pinned_box = GtkBox::new(Orientation::Horizontal, 4);
        pinned_box.set_overflow(gtk4::Overflow::Visible);
        pinned_box.set_halign(Align::Center);
        pinned_box.set_valign(Align::Center);
        container.append(&pinned_box);

        let separator = Separator::new(Orientation::Vertical);
        separator.add_css_class("neon-dock-separator");
        separator.set_halign(Align::Center);
        separator.set_valign(Align::Center);
        separator.set_visible(false);
        container.append(&separator);

        let running_box = GtkBox::new(Orientation::Horizontal, 4);
        running_box.set_overflow(gtk4::Overflow::Visible);
        running_box.set_halign(Align::Center);
        running_box.set_valign(Align::Center);
        running_box.set_visible(false);
        container.append(&running_box);

        let sep2 = Separator::new(Orientation::Vertical);
        sep2.add_css_class("neon-dock-separator");
        sep2.set_halign(Align::Center);
        sep2.set_valign(Align::Center);
        container.append(&sep2);

        let hide_state = Rc::new(RefCell::new(DockHideState {
            currently_shown: true,
            magnification: true,
            magnification_scale: 1.35,
            wave_animations_enabled: true,
            speed_scale: 1.0,
            last_exclusive: 68,
            position: "bottom".into(),
            icon_size: 36,
            dock_height: 52,
            ..Default::default()
        }));
        let wave_state = Rc::new(RefCell::new(DockWaveState {
            dirty: true,
            ..Default::default()
        }));
        let dock_label = DockLabelPopup::new(app);

        let is_light_theme = Rc::new(Cell::new(false));
        let drawer_bg_hidden_flag = Rc::new(Cell::new(false));

        // Combined Bottom Taskbar Left Zone (Windows-style Workspaces / Task View button + workspace dots)
        let left_zone = GtkBox::new(Orientation::Horizontal, 8);
        left_zone.add_css_class("neon-taskbar-left");
        left_zone.set_valign(Align::Center);
        left_zone.set_visible(false);

        let ws_icon_area = DrawingArea::new();
        ws_icon_area.set_content_width(20);
        ws_icon_area.set_content_height(16);
        ws_icon_area.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            ws_icon_area.set_draw_func(move |_, cr, w, h| {
                draw_workspaces_taskview_icon(cr, w, h, light_flag.get(), drawer_flag.get());
            });
        }
        let activities_btn = Button::new();
        activities_btn.add_css_class("neon-ws-taskview-btn");
        activities_btn.set_focus_on_click(false);
        activities_btn.set_child(Some(&ws_icon_area));
        activities_btn.set_tooltip_text(Some("Task View & Workspaces (Super+1–0)"));
        {
            let btn_c = activities_btn.clone();
            let st_c = Rc::clone(&hide_state);
            let win_c = window.clone();
            let sen_c = sensor_window.clone();
            let wrap_c = wrapper.clone();
            workspaces_panel.add_on_state_change(move |open| {
                if open {
                    btn_c.add_css_class("active");
                } else {
                    btn_c.remove_css_class("active");
                }
                st_c.borrow_mut().workspaces_open = open;
                sync_dock_visibility(&st_c, &win_c, &sen_c, &wrap_c, false);
            });
        }
        {
            let ws_panel = workspaces_panel.clone();
            let qs_close = quick_settings.clone();
            let nc_close = notification_center.clone();
            activities_btn.connect_clicked(move |_| {
                qs_close.close_immediate();
                nc_close.close_immediate();
                ws_panel.toggle();
            });
        }

        let workspaces_box = GtkBox::new(Orientation::Horizontal, 4);
        workspaces_box.set_valign(Align::Center);

        left_zone.append(&activities_btn);
        left_zone.append(&workspaces_box);

        // Combined Bottom Taskbar Right Zone (Tray + Battery + Control Center + Clock/Notifications)
        let right_zone = GtkBox::new(Orientation::Horizontal, 3);
        right_zone.add_css_class("neon-taskbar-right");
        right_zone.set_valign(Align::Center);
        right_zone.set_visible(false);

        // Live Screen Recording stop pill for Combined Bottom Taskbar mode
        let rec_inner = GtkBox::new(Orientation::Horizontal, 6);
        rec_inner.set_valign(Align::Center);
        let rec_dot = GtkBox::new(Orientation::Horizontal, 0);
        rec_dot.add_css_class("neon-rec-dot");
        rec_dot.set_valign(Align::Center);
        let rec_label = Label::new(Some("00:00  Stop"));
        rec_inner.append(&rec_dot);
        rec_inner.append(&rec_label);
        let rec_btn = Button::new();
        rec_btn.add_css_class("neon-rec-pill");
        rec_btn.set_child(Some(&rec_inner));
        rec_btn.set_tooltip_text(Some("Stop Screen Recording"));
        rec_btn.set_visible(false);
        let on_stop_recording: StopRecordingCallback = Rc::new(RefCell::new(None));
        {
            let cb_ref = Rc::clone(&on_stop_recording);
            rec_btn.connect_clicked(move |_| {
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb();
                }
            });
        }

        let tray_box = GtkBox::new(Orientation::Horizontal, 2);
        tray_box.add_css_class("neon-tray-apps");
        tray_box.set_valign(Align::Center);
        tray_box.set_visible(false);

        let tray_sep = Separator::new(Orientation::Vertical);
        tray_sep.add_css_class("neon-tray-sep");
        tray_sep.set_valign(Align::Center);
        tray_sep.set_visible(false);

        let bt_icon_area = DrawingArea::new();
        bt_icon_area.set_content_width(15);
        bt_icon_area.set_content_height(15);
        bt_icon_area.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            bt_icon_area.set_draw_func(move |_, cr, w, h| {
                draw_bluetooth_status_icon(cr, w, h, light_flag.get(), drawer_flag.get());
            });
        }
        let bt_btn = Button::new();
        bt_btn.add_css_class("neon-tray-btn");
        bt_btn.add_css_class("neon-status-icon-btn");
        bt_btn.set_child(Some(&bt_icon_area));
        bt_btn.set_tooltip_text(Some("Bluetooth Connected"));
        bt_btn.set_visible(false);
        {
            let qs = quick_settings.clone();
            bt_btn.connect_clicked(move |_| qs.toggle());
        }

        let wifi_visual = Rc::new(Cell::new(NetworkIconVisual::default()));
        let wifi_icon_area = DrawingArea::new();
        wifi_icon_area.set_content_width(18);
        wifi_icon_area.set_content_height(15);
        wifi_icon_area.set_valign(Align::Center);
        {
            let vis_flag = Rc::clone(&wifi_visual);
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            wifi_icon_area.set_draw_func(move |_, cr, w, h| {
                let v = vis_flag.get();
                draw_network_status_icon(
                    cr,
                    w,
                    h,
                    v.kind,
                    v.strength,
                    light_flag.get(),
                    drawer_flag.get(),
                );
            });
        }
        let wifi_btn = Button::new();
        wifi_btn.add_css_class("neon-tray-btn");
        wifi_btn.add_css_class("neon-status-icon-btn");
        wifi_btn.set_child(Some(&wifi_icon_area));
        wifi_btn.set_tooltip_text(Some("Wi-Fi Connected"));
        wifi_btn.set_visible(false);
        {
            let qs = quick_settings.clone();
            wifi_btn.connect_clicked(move |_| qs.toggle());
        }

        let power_inner = GtkBox::new(Orientation::Horizontal, 4);
        let power_icon = Image::from_icon_name("battery-full-symbolic");
        power_icon.set_pixel_size(15);
        let power_pct_label = Label::new(Some("100%"));
        power_inner.append(&power_icon);
        power_inner.append(&power_pct_label);
        let power_btn = Button::new();
        power_btn.add_css_class("neon-tray-btn");
        power_btn.set_child(Some(&power_inner));
        power_btn.set_tooltip_text(Some("Battery & Power"));
        {
            let qs = quick_settings.clone();
            power_btn.connect_clicked(move |_| qs.toggle());
        }

        let spotlight_icon_area = DrawingArea::new();
        spotlight_icon_area.set_content_width(16);
        spotlight_icon_area.set_content_height(15);
        spotlight_icon_area.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            spotlight_icon_area.set_draw_func(move |_, cr, w, h| {
                draw_spotlight_menubar_icon(cr, w, h, light_flag.get(), drawer_flag.get());
            });
        }
        let spotlight_btn = Button::new();
        spotlight_btn.add_css_class("neon-tray-btn");
        spotlight_btn.add_css_class("neon-status-icon-btn");
        spotlight_btn.set_child(Some(&spotlight_icon_area));
        spotlight_btn.set_tooltip_text(Some("Spotlight Search (Alt+Space)"));
        {
            let sl_btn_c = spotlight_btn.clone();
            spotlight.add_on_state_change(move |open| {
                if open {
                    sl_btn_c.add_css_class("active");
                } else {
                    sl_btn_c.remove_css_class("active");
                }
            });
        }
        {
            let sl = spotlight;
            spotlight_btn.connect_clicked(move |_| sl.toggle());
        }

        let cc_icon_area = DrawingArea::new();
        cc_icon_area.set_content_width(18);
        cc_icon_area.set_content_height(15);
        cc_icon_area.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            cc_icon_area.set_draw_func(move |_, cr, w, h| {
                draw_control_center_icon(cr, w, h, light_flag.get(), drawer_flag.get());
            });
        }
        let cc_btn = Button::new();
        cc_btn.add_css_class("neon-tray-btn");
        cc_btn.add_css_class("neon-cc-toggle-btn");
        cc_btn.set_child(Some(&cc_icon_area));
        cc_btn.set_tooltip_text(Some("Quick Settings"));
        {
            let cc_btn_c = cc_btn.clone();
            let ws_close = workspaces_panel.clone();
            let st_c = Rc::clone(&hide_state);
            let win_c = window.clone();
            let sen_c = sensor_window.clone();
            let wrap_c = wrapper.clone();
            quick_settings.add_on_state_change(move |open| {
                if open {
                    ws_close.close_immediate();
                    cc_btn_c.add_css_class("active");
                } else {
                    cc_btn_c.remove_css_class("active");
                }
                st_c.borrow_mut().qs_open = open;
                sync_dock_visibility(&st_c, &win_c, &sen_c, &wrap_c, !open);
            });
        }
        {
            let qs = quick_settings;
            cc_btn.connect_clicked(move |_| qs.toggle());
        }

        let clock_24h = Rc::new(Cell::new(true));
        let clock_inner = GtkBox::new(Orientation::Horizontal, 7);
        clock_inner.set_valign(Align::Center);

        let clock_stack = GtkBox::new(Orientation::Vertical, 0);
        clock_stack.add_css_class("neon-taskbar-clock-stack");
        clock_stack.set_valign(Align::Center);
        clock_stack.set_halign(Align::End);

        let init_time_str = format_time_only(clock_24h.get());
        let init_date_str = format_date_short();
        let last_clock_text = Rc::new(RefCell::new((
            init_time_str.clone(),
            init_date_str.clone(),
        )));

        let clock_time_label = Label::new(Some(&init_time_str));
        clock_time_label.add_css_class("neon-taskbar-clock-time");
        clock_time_label.set_halign(Align::End);
        clock_time_label.set_xalign(1.0);

        let clock_date_label = Label::new(Some(&init_date_str));
        clock_date_label.add_css_class("neon-taskbar-clock-date");
        clock_date_label.set_halign(Align::End);
        clock_date_label.set_xalign(1.0);

        clock_stack.append(&clock_time_label);
        clock_stack.append(&clock_date_label);

        let notif_dot = GtkBox::new(Orientation::Horizontal, 0);
        notif_dot.add_css_class("neon-notif-dot");
        notif_dot.set_valign(Align::Center);
        notif_dot.set_visible(false);
        clock_inner.append(&clock_stack);
        clock_inner.append(&notif_dot);

        let clock_btn = Button::new();
        clock_btn.add_css_class("neon-clock-btn");
        clock_btn.set_child(Some(&clock_inner));
        clock_btn.set_tooltip_text(Some("Notifications & Calendar"));
        {
            let clk_btn_c = clock_btn.clone();
            let ws_close = workspaces_panel;
            let st_c = Rc::clone(&hide_state);
            let win_c = window.clone();
            let sen_c = sensor_window.clone();
            let wrap_c = wrapper.clone();
            notification_center.add_on_state_change(move |open| {
                if open {
                    ws_close.close_immediate();
                    clk_btn_c.add_css_class("active");
                } else {
                    clk_btn_c.remove_css_class("active");
                }
                st_c.borrow_mut().nc_open = open;
                sync_dock_visibility(&st_c, &win_c, &sen_c, &wrap_c, !open);
            });
        }
        {
            let nc = notification_center;
            clock_btn.connect_clicked(move |_| nc.toggle());
        }
        {
            let time_clone = clock_time_label.clone();
            let date_clone = clock_date_label.clone();
            let clock_24h_c = Rc::clone(&clock_24h);
            let last_clk_c = Rc::clone(&last_clock_text);
            let st_clk = Rc::clone(&hide_state);
            glib::timeout_add_local(Duration::from_secs(1), move || {
                if st_clk.borrow().combined_mode {
                    let next_time = format_time_only(clock_24h_c.get());
                    let next_date = format_date_short();
                    let mut prev = last_clk_c.borrow_mut();
                    if prev.0 != next_time {
                        time_clone.set_text(&next_time);
                        prev.0 = next_time;
                    }
                    if prev.1 != next_date {
                        date_clone.set_text(&next_date);
                        prev.1 = next_date;
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        right_zone.append(&rec_btn);
        right_zone.append(&tray_box);
        right_zone.append(&tray_sep);
        right_zone.append(&bt_btn);
        right_zone.append(&wifi_btn);
        right_zone.append(&power_btn);
        right_zone.append(&spotlight_btn);
        right_zone.append(&cc_btn);
        right_zone.append(&clock_btn);

        let settings_btn = make_icon_dock_button(
            Some("preferences-system"),
            "settings",
            "NEON DE Settings",
            false,
            false,
            36,
        );
        {
            let ipc_set = ipc.clone();
            let cm_set = context_menu.clone();
            let cont_set = container.clone();
            let btn_set = settings_btn.clone();
            let st_set = Rc::clone(&hide_state);
            let lbl_set = dock_label.clone();
            let hop_gen_set = Rc::new(Cell::new(0u64));
            settings_btn.connect_clicked(move |_| {
                lbl_set.hide_immediate();
                let pos = st_set.borrow().position.clone();
                let (ox, oy) = dock_button_center_screen_coords(&cm_set, &cont_set, &btn_set, &pos);
                ipc_set.send(IpcRequest::SetLaunchOrigin { x: ox, y: oy });
                trigger_dock_launch_hop(&btn_set, &hop_gen_set);
                launch_sibling_binary("neon-settings");
                ipc_set.send(IpcRequest::SetOverview { open: false });
            });
        }
        {
            let hover_ctrl = EventControllerMotion::new();
            let lbl_in = dock_label.clone();
            let cm_h = context_menu.clone();
            let cont_h = container.clone();
            let tb_h = taskbar_box.clone();
            let btn_h = settings_btn.clone();
            let st_h = Rc::clone(&hide_state);
            hover_ctrl.connect_enter(move |_, _, _| {
                lbl_in.schedule_show(
                    "Settings".into(),
                    Rc::clone(&st_h),
                    cm_h.clone(),
                    cont_h.clone(),
                    tb_h.clone(),
                    btn_h.clone(),
                );
            });
            let lbl_out = dock_label.clone();
            hover_ctrl.connect_leave(move |_| {
                lbl_out.hide_immediate();
            });
            settings_btn.add_controller(hover_ctrl);
        }
        container.append(&settings_btn);

        let grid_icon_area = DrawingArea::new();
        grid_icon_area.set_content_width(36);
        grid_icon_area.set_content_height(36);
        grid_icon_area.set_halign(Align::Center);
        grid_icon_area.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            let drawer_flag = Rc::clone(&drawer_bg_hidden_flag);
            grid_icon_area.set_draw_func(move |_, cr, w, h| {
                draw_app_grid_icon(cr, w, h, light_flag.get(), drawer_flag.get());
            });
        }
        let grid_btn = make_widget_dock_button(
            &grid_icon_area,
            "Applications & Overview (Super+Space)",
            false,
            false,
        );
        {
            let ipc_g = ipc.clone();
            let btn_g = grid_btn.clone();
            let lbl_g = dock_label.clone();
            let hop_gen_g = Rc::new(Cell::new(0u64));
            grid_btn.connect_clicked(move |_| {
                lbl_g.hide_immediate();
                trigger_dock_launch_hop(&btn_g, &hop_gen_g);
                ipc_g.send(IpcRequest::ToggleOverview);
            });
        }
        {
            let hover_ctrl = EventControllerMotion::new();
            let lbl_in = dock_label.clone();
            let cm_h = context_menu.clone();
            let cont_h = container.clone();
            let tb_h = taskbar_box.clone();
            let btn_h = grid_btn.clone();
            let st_h = Rc::clone(&hide_state);
            hover_ctrl.connect_enter(move |_, _, _| {
                lbl_in.schedule_show(
                    "Applications".into(),
                    Rc::clone(&st_h),
                    cm_h.clone(),
                    cont_h.clone(),
                    tb_h.clone(),
                    btn_h.clone(),
                );
            });
            let lbl_out = dock_label.clone();
            hover_ctrl.connect_leave(move |_| {
                lbl_out.hide_immediate();
            });
            grid_btn.add_controller(hover_ctrl);
        }
        container.append(&grid_btn);

        // Wire Android App Drawer button click + hover label (same Overview/App Drawer action).
        {
            let ipc_ad = ipc.clone();
            let lbl_ad = dock_label.clone();
            android_drawer_btn.connect_clicked(move |_| {
                lbl_ad.hide_immediate();
                ipc_ad.send(IpcRequest::ToggleOverview);
            });
        }
        {
            let hover_ctrl = EventControllerMotion::new();
            let lbl_in = dock_label.clone();
            let cm_h = context_menu.clone();
            let cont_h = container.clone();
            let tb_h = taskbar_box.clone();
            let btn_h = android_drawer_btn.clone();
            let st_h = Rc::clone(&hide_state);
            hover_ctrl.connect_enter(move |_, _, _| {
                lbl_in.schedule_show(
                    "All Apps".into(),
                    Rc::clone(&st_h),
                    cm_h.clone(),
                    cont_h.clone(),
                    tb_h.clone(),
                    btn_h.clone(),
                );
            });
            let lbl_out = dock_label.clone();
            hover_ctrl.connect_leave(move |_| {
                lbl_out.hide_immediate();
            });
            android_drawer_btn.add_controller(hover_ctrl);
        }

        // macOS Gaussian parabolic wave magnification attached directly to `window` in Capture
        // phase (unaffected by `wrapper`'s `.dock-hidden` slide-in transform and spanning right
        // to the very bottom/side screen edge) so hovering under the floating dock pill or along
        // the bottom edge of the Combined Bottom Taskbar reliably animates the icon above it.
        {
            let wave_motion = EventControllerMotion::new();
            wave_motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
            {
                let wave_c = Rc::clone(&wave_state);
                let win_c = window.clone();
                let wrap_c = wrapper.clone();
                let cont_c = container.clone();
                let st_c = Rc::clone(&hide_state);
                wave_motion.connect_enter(move |_, mx, my| {
                    update_dock_wave_from_window(&wave_c, &win_c, &wrap_c, &cont_c, &st_c, mx, my);
                });
            }
            {
                let wave_c = Rc::clone(&wave_state);
                let win_c = window.clone();
                let wrap_c = wrapper.clone();
                let cont_c = container.clone();
                let st_c = Rc::clone(&hide_state);
                wave_motion.connect_motion(move |_, mx, my| {
                    update_dock_wave_from_window(&wave_c, &win_c, &wrap_c, &cont_c, &st_c, mx, my);
                });
            }
            {
                let wave_c = Rc::clone(&wave_state);
                let cont_c = container.clone();
                let st_c = Rc::clone(&hide_state);
                let lbl_c = dock_label.clone();
                let prev_c = dock_preview.clone();
                wave_motion.connect_leave(move |_| {
                    wave_c.borrow_mut().last_window_pos = None;
                    clear_dock_wave(&wave_c, &cont_c, &st_c);
                    lbl_c.hide_immediate();
                    prev_c.on_dock_item_leave();
                });
            }
            window.add_controller(wave_motion);
        }

        // Right-clicking empty dock / taskbar area opens context-appropriate settings & toggles.
        let dock_rc = GestureClick::new();
        dock_rc.set_button(3);
        {
            let cm = context_menu.clone();
            let cont = container.clone();
            let tb = taskbar_box.clone();
            let st_rc = Rc::clone(&hide_state);
            let lz_c = left_zone.clone();
            let bt_c = bt_btn.clone();
            let wifi_c = wifi_btn.clone();
            let pwr_c = power_btn.clone();
            let cc_c = cc_btn.clone();
            let clk_c = clock_btn.clone();
            let try_c = tray_box.clone();
            dock_rc.connect_pressed(move |gesture, _, x, y| {
                let (pos, combined) = {
                    let st = st_rc.borrow();
                    (st.position.clone(), st.combined_mode)
                };
                if combined {
                    let (out_w, out_h) = cm.output_size();
                    let bar_h = tb.height().max(52);
                    let menu_y = out_h - bar_h - 8;
                    if let Some(w) = gesture.widget()
                        && let Some(picked) = w.pick(x, y, gtk4::PickFlags::DEFAULT)
                    {
                        let is_in =
                            |target: &gtk4::Widget| picked == *target || picked.is_ancestor(target);
                        if is_in(try_c.upcast_ref()) {
                            return;
                        }
                        let sx = x.round().clamp(16.0, f64::from(out_w - 16)) as i32;
                        if is_in(pwr_c.upcast_ref()) {
                            cm.open_panel_menu(sx, menu_y, PanelMenuZone::Battery);
                            return;
                        } else if is_in(cc_c.upcast_ref())
                            || is_in(bt_c.upcast_ref())
                            || is_in(wifi_c.upcast_ref())
                        {
                            cm.open_panel_menu(sx, menu_y, PanelMenuZone::QuickSettings);
                            return;
                        } else if is_in(clk_c.upcast_ref()) {
                            cm.open_panel_menu(sx, menu_y, PanelMenuZone::Clock);
                            return;
                        } else if is_in(lz_c.upcast_ref()) {
                            cm.open_panel_menu(sx, menu_y, PanelMenuZone::Workspaces);
                            return;
                        }
                    }
                    cm.open_dock_menu(x.round() as i32, menu_y);
                } else {
                    let (sx, sy) = dock_point_screen_coords(&cm, &cont, &pos, x, y);
                    cm.open_dock_menu(sx, sy);
                }
            });
        }
        taskbar_box.add_controller(dock_rc);

        taskbar_box.set_start_widget(Some(&left_zone));
        taskbar_box.set_center_widget(Some(&container));
        taskbar_box.set_end_widget(Some(&right_zone));
        wrapper.append(&taskbar_box);
        window.set_child(Some(&wrapper));
        window.present();

        // Pointer hover tracking on Dock window (Capture phase so `.dock-hidden` transform never
        // drops bottom-edge enter events) & edge sensor.
        {
            let motion = EventControllerMotion::new();
            motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let st_in = Rc::clone(&hide_state);
            let win_in = window.clone();
            let sen_in = sensor_window.clone();
            let wrap_in = wrapper.clone();
            motion.connect_enter(move |_, _, _| {
                {
                    let mut st = st_in.borrow_mut();
                    st.hovered_dock = true;
                    st.reveal_hold_active = false;
                }
                sync_dock_visibility(&st_in, &win_in, &sen_in, &wrap_in, false);
            });

            let st_mv = Rc::clone(&hide_state);
            let win_mv = window.clone();
            let sen_mv = sensor_window.clone();
            let wrap_mv = wrapper.clone();
            motion.connect_motion(move |_, _, _| {
                let needs_sync = {
                    let mut st = st_mv.borrow_mut();
                    if !st.hovered_dock || st.reveal_hold_active {
                        st.hovered_dock = true;
                        st.reveal_hold_active = false;
                        true
                    } else {
                        false
                    }
                };
                if needs_sync {
                    sync_dock_visibility(&st_mv, &win_mv, &sen_mv, &wrap_mv, false);
                }
            });

            let st_out = Rc::clone(&hide_state);
            let win_out = window.clone();
            let sen_out = sensor_window.clone();
            let wrap_out = wrapper.clone();
            motion.connect_leave(move |_| {
                st_out.borrow_mut().hovered_dock = false;
                sync_dock_visibility(&st_out, &win_out, &sen_out, &wrap_out, true);
            });
            window.add_controller(motion);
        }
        {
            let motion = EventControllerMotion::new();
            motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let st_enter = Rc::clone(&hide_state);
            let win_enter = window.clone();
            let sen_enter = sensor_window.clone();
            let wrap_enter = wrapper.clone();
            motion.connect_enter(move |_, _, _| {
                trigger_dock_sensor_reveal(&st_enter, &win_enter, &sen_enter, &wrap_enter);
            });

            let st_move = Rc::clone(&hide_state);
            let win_move = window.clone();
            let sen_move = sensor_window.clone();
            let wrap_move = wrapper.clone();
            motion.connect_motion(move |_, _, _| {
                trigger_dock_sensor_reveal(&st_move, &win_move, &sen_move, &wrap_move);
            });

            let st_out = Rc::clone(&hide_state);
            let win_out = window.clone();
            let sen_out = sensor_window.clone();
            let wrap_out = wrapper.clone();
            motion.connect_leave(move |_| {
                st_out.borrow_mut().hovered_sensor = false;
                sync_dock_visibility(&st_out, &win_out, &sen_out, &wrap_out, true);
            });
            sensor_window.add_controller(motion);
        }

        // Keep an auto-hiding Dock open while the user hovers into a Dock preview popup,
        // and immediately dismiss the compact label pill whenever the full preview card opens.
        {
            let st_c = Rc::clone(&hide_state);
            let win_c = window.clone();
            let sen_c = sensor_window.clone();
            let wrap_c = wrapper.clone();
            let lbl_c = dock_label.clone();
            dock_preview.add_on_state_change(move |open| {
                if open {
                    lbl_c.hide_immediate();
                }
                st_c.borrow_mut().preview_open = open;
                sync_dock_visibility(&st_c, &win_c, &sen_c, &wrap_c, !open);
            });
        }

        // Re-apply the Combined Bottom Taskbar's click-through top headroom input region whenever
        // the layer-shell window maps (e.g. after Auto-Hide reveal or panel mode switch).
        {
            let st_map = Rc::clone(&hide_state);
            let win_map = window.clone();
            window.connect_map(move |_| {
                sync_dock_input_region(&win_map, &st_map);
                let win_idle = win_map.clone();
                let st_idle = Rc::clone(&st_map);
                glib::idle_add_local_once(move || {
                    sync_dock_input_region(&win_idle, &st_idle);
                });
            });
        }

        let dock = Self {
            window,
            sensor_window,
            sensor_strip,
            wrapper,
            taskbar_box,
            left_zone,
            activities_btn,
            ws_icon_area,
            workspaces_box,
            right_zone,
            rec_btn,
            rec_label,
            on_stop_recording,
            tray_box,
            tray_sep,
            bt_btn,
            bt_icon_area,
            wifi_btn,
            wifi_icon_area,
            wifi_visual,
            power_btn,
            power_icon,
            power_pct_label,
            spotlight_icon_area,
            cc_btn,
            cc_icon_area,
            clock_btn,
            clock_time_label,
            clock_date_label,
            clock_24h,
            last_clock_text,
            notif_dot,
            last_bt_tooltip: RefCell::new(None),
            last_wifi_sig: RefCell::new(None),
            last_power_sig: RefCell::new(None),
            last_notif_dot: Cell::new(false),
            show_system_tray: Cell::new(true),
            is_light_theme,
            last_ws_sig: RefCell::new(Vec::new()),
            tray_items: RefCell::new(Vec::new()),
            pending_tray_menu: Rc::new(RefCell::new(None)),
            tray_tx,
            container,
            android_drawer_btn,
            android_drawer_icon,
            android_drawer_sep,
            pinned_box,
            running_box,
            separator,
            sep2,
            settings_btn,
            grid_btn,
            grid_icon_area,
            is_android: Cell::new(false),
            all_apps,
            last_windows: RefCell::new(Vec::new()),
            running_entries: RefCell::new(Vec::new()),
            known_window_ids: RefCell::new(HashSet::new()),
            seeded_windows: Cell::new(false),
            last_position: RefCell::new("bottom".into()),
            last_combined_mode: Cell::new(false),
            last_combined_width: Cell::new(0),
            last_combined_headroom: Cell::new(0),
            last_icon_size: Cell::new(36),
            last_dock_height: Cell::new(52),
            last_magnification: Cell::new(true),
            last_icon_theme: RefCell::new(String::new()),
            last_sensor_out: Cell::new((1920, 1080)),
            last_pinned_ids: RefCell::new(Vec::new()),
            overview_elevated: Cell::new(false),
            workspaces_elevated: Cell::new(false),
            last_layer_elevated: Cell::new(false),
            drawer_bg_hidden: drawer_bg_hidden_flag,
            hide_state,
            wave_state,
            dock_label,
            context_menu,
            dock_preview,
            ipc,
        };
        dock.rebuild_pinned_buttons(favorites, 36);
        dock
    }

    /// Switches Dock & Combined Bottom Taskbar live between macOS Liquid Glass and
    /// Android 16 / Material 3 Expressive Pixel-style taskbar with zero restart.
    pub fn set_ui_style(&self, is_android: bool) {
        let changed = self.is_android.replace(is_android) != is_android;
        self.hide_state.borrow_mut().is_android = is_android;

        if is_android {
            self.window.add_css_class("ui-android");
            self.wrapper.add_css_class("ui-android");
            self.taskbar_box.add_css_class("ui-android");
            self.container.add_css_class("ui-android");
            self.container.remove_css_class("dock-magnify");
        } else {
            self.window.remove_css_class("ui-android");
            self.wrapper.remove_css_class("ui-android");
            self.taskbar_box.remove_css_class("ui-android");
            self.container.remove_css_class("ui-android");
            if self.last_magnification.get() {
                self.container.add_css_class("dock-magnify");
            }
        }
        self.dock_label.set_ui_style(is_android);
        self.dock_preview.set_ui_style(is_android);

        // Android Pixel taskbar places an App Drawer squircle button on the left of the capsule
        // and hides the macOS right-side grid icon so there is never a duplicate drawer button.
        self.android_drawer_btn.set_visible(is_android);
        self.android_drawer_sep.set_visible(is_android);
        self.grid_btn.set_visible(!is_android);
        self.android_drawer_icon.widget().queue_draw();

        // Disable macOS wave magnification slots cleanly in Android mode, restore in macOS mode.
        sync_dock_wave_slots_disabled(&self.container, is_android);
        if is_android {
            invalidate_dock_wave(&self.wave_state, &self.container);
        } else if changed {
            self.wave_state.borrow_mut().dirty = true;
        }

        if changed {
            if !self.hide_state.borrow().combined_mode {
                self.window.set_default_size(1, 1);
            }
            self.window.queue_resize();
            self.window.queue_draw();
        }
    }

    fn rebuild_pinned_buttons(&self, favorites: &[DesktopApp], icon_size: i32) {
        invalidate_dock_wave(&self.wave_state, &self.container);
        self.dock_label.hide_immediate();
        self.dock_preview.on_dock_item_leave();
        while let Some(child) = self.pinned_box.first_child() {
            self.pinned_box.remove(&child);
        }
        for fav in favorites {
            let btn = make_icon_dock_button(
                fav.icon.as_deref(),
                &fav.name,
                &fav.name,
                false,
                false,
                icon_size,
            );
            set_dock_button_wave_disabled(&btn, self.is_android.get());
            let app_clone = fav.clone();
            let ipc_fav = self.ipc.clone();
            let cm_fav = self.context_menu.clone();
            let prev_fav_click = self.dock_preview.clone();
            let lbl_fav_click = self.dock_label.clone();
            let cont_fav = self.container.clone();
            let btn_fav = btn.clone();
            let st_fav = Rc::clone(&self.hide_state);
            let hop_gen_fav = Rc::new(Cell::new(0u64));
            btn.connect_clicked(move |_| {
                prev_fav_click.hide_immediate();
                lbl_fav_click.hide_immediate();
                let pos = st_fav.borrow().position.clone();
                let (ox, oy) = dock_button_center_screen_coords(&cm_fav, &cont_fav, &btn_fav, &pos);
                ipc_fav.send(IpcRequest::SetLaunchOrigin { x: ox, y: oy });
                trigger_dock_launch_hop(&btn_fav, &hop_gen_fav);
                app_clone.launch();
                ipc_fav.send(IpcRequest::SetOverview { open: false });
            });
            // Hover preview + above-icon title pill for pinned apps.
            {
                let hover_ctrl = EventControllerMotion::new();
                let prev_in = self.dock_preview.clone();
                let lbl_in = self.dock_label.clone();
                let cm_h = self.context_menu.clone();
                let cont_h = self.container.clone();
                let tb_h = self.taskbar_box.clone();
                let btn_h = btn.clone();
                let st_h = Rc::clone(&self.hide_state);
                let pin_id = fav.id.clone();
                let pin_name = fav.name.clone();
                hover_ctrl.connect_enter(move |_, _, _| {
                    let st = st_h.borrow();
                    if st.overview_open || st.workspaces_open || st.qs_open || st.nc_open {
                        return;
                    }
                    let pos = st.position.clone();
                    let band = dock_band_px_for_preview(&st, &cont_h, &tb_h);
                    drop(st);
                    let (out_w, out_h) = cm_h.output_size();
                    let (sx, sy) = dock_button_center_screen_coords(&cm_h, &cont_h, &btn_h, &pos);
                    lbl_in.schedule_show(
                        pin_name.clone(),
                        Rc::clone(&st_h),
                        cm_h.clone(),
                        cont_h.clone(),
                        tb_h.clone(),
                        btn_h.clone(),
                    );
                    prev_in.schedule_hover(DockPreviewAnchor {
                        target: DockPreviewTarget::PinnedApp {
                            app_id: pin_id.clone(),
                            app_name: pin_name.clone(),
                        },
                        screen_x: sx,
                        screen_y: sy,
                        dock_position: pos,
                        dock_band_px: band,
                        output_w: out_w,
                        output_h: out_h,
                    });
                });
                let prev_out = self.dock_preview.clone();
                let lbl_out = self.dock_label.clone();
                hover_ctrl.connect_leave(move |_| {
                    prev_out.on_dock_item_leave();
                    lbl_out.hide_immediate();
                });
                btn.add_controller(hover_ctrl);
            }
            let rc_gesture = GestureClick::new();
            rc_gesture.set_button(3);
            {
                let cm = self.context_menu.clone();
                let prev_rc = self.dock_preview.clone();
                let lbl_rc = self.dock_label.clone();
                let app_rc = fav.clone();
                let cont = self.container.clone();
                let btn_c = btn.clone();
                let st_rc = Rc::clone(&self.hide_state);
                rc_gesture.connect_pressed(move |gesture, _, x, y| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    prev_rc.hide_immediate();
                    lbl_rc.hide_immediate();
                    let pos = st_rc.borrow().position.clone();
                    let (sx, sy) = dock_widget_screen_coords(&cm, &cont, &btn_c, &pos, x, y);
                    cm.open_dock_app_menu(sx, sy, Some(app_rc.clone()), None);
                });
            }
            btn.add_controller(rc_gesture);
            self.pinned_box.append(&btn);
        }
    }

    fn apply_position(
        &self,
        pos: &str,
        combined: bool,
        out_w: i32,
        out_h: i32,
        dock_height: u32,
        headroom: i32,
    ) {
        invalidate_dock_wave(&self.wave_state, &self.container);
        self.dock_label.hide_immediate();
        let was_visible = self.window.is_visible();
        if was_visible {
            self.window.set_visible(false);
        }

        let vertical = !combined && (pos == "left" || pos == "right");
        let orient = if vertical {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        };
        let sep_orient = if vertical {
            Orientation::Horizontal
        } else {
            Orientation::Vertical
        };

        self.wrapper.set_orientation(orient);
        self.taskbar_box.set_orientation(orient);
        self.container.set_orientation(orient);
        self.pinned_box.set_orientation(orient);
        self.running_box.set_orientation(orient);
        self.android_drawer_sep.set_orientation(sep_orient);
        self.separator.set_orientation(sep_orient);
        self.sep2.set_orientation(sep_orient);

        if combined {
            self.wrapper.add_css_class("combined-taskbar");
            if headroom > 0 {
                self.wrapper.add_css_class("combined-headroom");
            } else {
                self.wrapper.remove_css_class("combined-headroom");
            }
            self.taskbar_box.add_css_class("neon-taskbar-combined");
            self.container.add_css_class("in-taskbar");
            self.container.remove_css_class("drawer-open");
            // Stretch icon containers full-height so bottom-edge (Fitts's Law) pointer hits
            // directly hover, animate, and click icons without dead space below them.
            self.container.set_valign(Align::Fill);
            self.pinned_box.set_valign(Align::Fill);
            self.running_box.set_valign(Align::Fill);
            self.left_zone.set_visible(true);
            self.right_zone.set_visible(true);
            self.window.set_resizable(true);
        } else {
            self.wrapper.remove_css_class("combined-taskbar");
            self.wrapper.remove_css_class("combined-headroom");
            self.taskbar_box.remove_css_class("neon-taskbar-combined");
            self.taskbar_box.remove_css_class("drawer-open");
            self.container.remove_css_class("in-taskbar");
            self.container.set_valign(Align::Center);
            self.pinned_box.set_valign(Align::Center);
            self.running_box.set_valign(Align::Center);
            self.left_zone.set_visible(false);
            self.right_zone.set_visible(false);
            self.window.set_resizable(false);
        }

        if vertical {
            self.wrapper.add_css_class("dock-vertical");
            self.container.add_css_class("dock-vertical");
        } else {
            self.wrapper.remove_css_class("dock-vertical");
            self.container.remove_css_class("dock-vertical");
        }

        if gtk4_layer_shell::is_supported() {
            if combined {
                self.window.set_anchor(Edge::Bottom, true);
                self.window.set_anchor(Edge::Left, true);
                self.window.set_anchor(Edge::Right, true);
                self.window.set_anchor(Edge::Top, false);

                self.sensor_window.set_anchor(Edge::Bottom, true);
                self.sensor_window.set_anchor(Edge::Top, false);
                self.sensor_window.set_anchor(Edge::Left, true);
                self.sensor_window.set_anchor(Edge::Right, true);
                self.sensor_strip.set_size_request(out_w, 6);
                self.sensor_strip.set_hexpand(true);
                self.sensor_strip.set_vexpand(true);
                self.sensor_window.set_default_size(out_w, 6);
                self.sensor_window.queue_resize();
            } else {
                self.window.set_anchor(Edge::Bottom, pos == "bottom");
                self.window.set_anchor(Edge::Left, pos == "left");
                self.window.set_anchor(Edge::Right, pos == "right");
                self.window.set_anchor(Edge::Top, false);

                self.sensor_window
                    .set_anchor(Edge::Bottom, pos == "bottom" || vertical);
                self.sensor_window.set_anchor(Edge::Top, vertical);
                self.sensor_window
                    .set_anchor(Edge::Left, pos == "left" || !vertical);
                self.sensor_window
                    .set_anchor(Edge::Right, pos == "right" || !vertical);
                if vertical {
                    self.sensor_strip.set_size_request(6, out_h);
                    self.sensor_strip.set_hexpand(true);
                    self.sensor_strip.set_vexpand(true);
                    self.sensor_window.set_default_size(6, out_h);
                } else {
                    self.sensor_strip.set_size_request(out_w, 6);
                    self.sensor_strip.set_hexpand(true);
                    self.sensor_strip.set_vexpand(true);
                    self.sensor_window.set_default_size(out_w, 6);
                }
                self.sensor_window.queue_resize();
            }
        }
        let target_h = dock_height.clamp(36, 88) as i32;
        if combined {
            self.last_combined_width.set(out_w);
            self.last_combined_headroom.set(headroom);
            self.taskbar_box.set_size_request(out_w, target_h);
            self.window.set_default_size(out_w, target_h + headroom);
        } else {
            self.last_combined_width.set(0);
            self.last_combined_headroom.set(0);
            self.taskbar_box.set_size_request(-1, -1);
            self.window.set_default_size(1, 1);
        }
        self.sync_drawer_bg_class();
        self.window.queue_resize();
        if was_visible {
            self.window.set_visible(true);
            self.window.present();
        }
        sync_dock_input_region(&self.window, &self.hide_state);
        let win_idle = self.window.clone();
        let st_idle = Rc::clone(&self.hide_state);
        glib::idle_add_local_once(move || {
            sync_dock_input_region(&win_idle, &st_idle);
        });
    }

    /// Returns the visual height of the Combined Bottom Taskbar for positioning popups cleanly above it.
    pub fn combined_bar_height(&self) -> i32 {
        let h = self.last_dock_height.get().clamp(36, 88) as i32;
        self.taskbar_box.height().max(h)
    }

    /// Forces running window icons on the Dock to be re-resolved on the next IPC snapshot
    /// (called after `.desktop` entries or icon themes refresh dynamically).
    pub fn invalidate_window_icons(&self) {
        clear_icon_cache();
        self.last_windows.borrow_mut().clear();
        self.running_entries.borrow_mut().clear();
    }

    fn sync_layer_elevation(&self) {
        let elevated = self.overview_elevated.get() || self.workspaces_elevated.get();
        if self.last_layer_elevated.get() != elevated {
            self.last_layer_elevated.set(elevated);
            if gtk4_layer_shell::is_supported() {
                self.window.set_layer(if elevated {
                    Layer::Overlay
                } else {
                    Layer::Top
                });
            }
            self.window.queue_draw();
            self.container.queue_draw();
        }
    }

    fn sync_drawer_bg_class(&self) {
        let combined = self.hide_state.borrow().combined_mode;
        if self.drawer_bg_hidden.get() && !self.workspaces_elevated.get() {
            if combined {
                self.container.remove_css_class("drawer-open");
                self.taskbar_box.add_css_class("drawer-open");
            } else {
                self.container.add_css_class("drawer-open");
                self.taskbar_box.remove_css_class("drawer-open");
            }
        } else {
            self.container.remove_css_class("drawer-open");
            self.taskbar_box.remove_css_class("drawer-open");
        }
        self.cc_icon_area.queue_draw();
        self.spotlight_icon_area.queue_draw();
        self.ws_icon_area.queue_draw();
        self.grid_icon_area.queue_draw();
        self.android_drawer_icon.widget().queue_draw();
        self.wifi_icon_area.queue_draw();
        self.bt_icon_area.queue_draw();
    }

    /// Binds the callback invoked when the user clicks the recording stop pill in Combined Bottom mode.
    pub fn set_on_stop_recording<F: Fn() + 'static>(&self, cb: F) {
        *self.on_stop_recording.borrow_mut() = Some(Box::new(cb));
    }

    /// Shows or updates the live Screen Recording indicator pill inside Combined Bottom Taskbar mode.
    pub fn set_recording_status(&self, active: bool, elapsed_secs: u64) {
        if active {
            let mins = elapsed_secs / 60;
            let secs = elapsed_secs % 60;
            self.rec_label.set_text(&format!("{mins:02}:{secs:02}  Stop"));
            self.rec_btn.set_visible(true);
        } else {
            self.rec_btn.set_visible(false);
        }
    }

    /// Elevates the Dock above the fullscreen App Drawer (`Layer::Overlay`) independently of
    /// Mission Control so switching directly between them never drops the Dock behind either backdrop.
    pub fn set_overview_elevated(&self, elevated: bool) {
        self.overview_elevated.set(elevated);
        self.sync_layer_elevation();
    }

    /// Keeps the floating Dock visible and elevated above the fullscreen Mission Control backdrop.
    pub fn set_workspaces_open(&self, open: bool) {
        self.hide_state.borrow_mut().workspaces_open = open;
        self.workspaces_elevated.set(open);
        self.sync_layer_elevation();
        self.sync_drawer_bg_class();
        sync_dock_visibility(
            &self.hide_state,
            &self.window,
            &self.sensor_window,
            &self.wrapper,
            false,
        );
    }

    pub fn set_drawer_bg_hidden(&self, hidden: bool) {
        self.drawer_bg_hidden.set(hidden);
        self.sync_drawer_bg_class();
    }

    pub fn update(&self, snapshot: &DesktopSnapshot) {
        self.dock_preview.update_snapshot(snapshot);

        let combined = snapshot
            .appearance
            .panel_mode
            .eq_ignore_ascii_case("combined_bottom");

        let (out_w, out_h) = snapshot
            .outputs
            .iter()
            .find(|o| o.primary)
            .or_else(|| snapshot.outputs.first())
            .map(|o| (o.width.max(800), o.height.max(600)))
            .unwrap_or((1920, 1080));

        // 1. Live Dock Position, Panel Mode, Height, Icon Size, Magnification, and Pinned Apps sync
        let desired_pos = snapshot.appearance.dock_position.to_lowercase();
        let norm_pos = match desired_pos.as_str() {
            "left" => "left",
            "right" => "right",
            _ => "bottom",
        };
        let eff_pos = if combined { "bottom" } else { norm_pos };

        let bar_edge = match eff_pos {
            "left" => crate::wallpaper::WallpaperBarEdge::Left,
            "right" => crate::wallpaper::WallpaperBarEdge::Right,
            _ => crate::wallpaper::WallpaperBarEdge::Bottom,
        };
        let light_fg = crate::wallpaper::appearance_bar_uses_light_fg(
            &snapshot.appearance,
            !combined,
            bar_edge,
            out_w,
            out_h,
        );
        let contrast_class_changed = if combined {
            crate::wallpaper::clear_bar_contrast_classes(&self.container);
            crate::wallpaper::sync_bar_contrast_classes(&self.taskbar_box, light_fg)
        } else {
            crate::wallpaper::clear_bar_contrast_classes(&self.taskbar_box);
            crate::wallpaper::sync_bar_contrast_classes(&self.container, light_fg)
        };
        let light = !light_fg;
        if self.is_light_theme.get() != light || contrast_class_changed {
            if self.is_light_theme.get() != light {
                self.is_light_theme.set(light);
                clear_icon_cache();
            }
            self.cc_icon_area.queue_draw();
            self.spotlight_icon_area.queue_draw();
            self.ws_icon_area.queue_draw();
            self.grid_icon_area.queue_draw();
            self.android_drawer_icon.widget().queue_draw();
            self.wifi_icon_area.queue_draw();
            self.bt_icon_area.queue_draw();
            self.taskbar_box.queue_draw();
            self.container.queue_draw();
        }
        let vertical_now = !combined && (eff_pos == "left" || eff_pos == "right");
        if self.last_sensor_out.get() != (out_w, out_h) {
            self.last_sensor_out.set((out_w, out_h));
            if vertical_now {
                self.sensor_strip.set_size_request(6, out_h);
                self.sensor_window.set_default_size(6, out_h);
            } else {
                self.sensor_strip.set_size_request(out_w, 6);
                self.sensor_window.set_default_size(out_w, 6);
            }
            self.sensor_window.queue_resize();
        }
        let desired_height = snapshot.appearance.dock_height.clamp(36, 88);
        let desired_headroom = if combined
            && (snapshot.appearance.protocol_rev >= 9 || !snapshot.effects.blur_enabled)
        {
            COMBINED_TOP_HEADROOM_PX
        } else {
            0
        };
        let height_changed = self.last_dock_height.get() != desired_height;
        let headroom_changed = self.last_combined_headroom.get() != desired_headroom;
        let combined_width_changed = combined && self.last_combined_width.get() != out_w;
        if self.last_position.borrow().as_str() != norm_pos
            || self.last_combined_mode.get() != combined
            || combined_width_changed
        {
            *self.last_position.borrow_mut() = norm_pos.to_string();
            self.last_combined_mode.set(combined);
            self.last_dock_height.set(desired_height);
            self.last_combined_headroom.set(desired_headroom);
            {
                let mut st = self.hide_state.borrow_mut();
                st.position = eff_pos.to_string();
                st.combined_mode = combined;
                st.combined_headroom = desired_headroom;
                st.combined_out_w = out_w;
                st.dock_height = desired_height;
            }
            self.apply_position(
                norm_pos,
                combined,
                out_w,
                out_h,
                desired_height,
                desired_headroom,
            );
        } else if height_changed || headroom_changed {
            self.last_dock_height.set(desired_height);
            self.last_combined_headroom.set(desired_headroom);
            {
                let mut st = self.hide_state.borrow_mut();
                st.dock_height = desired_height;
                st.combined_headroom = desired_headroom;
                st.combined_out_w = out_w;
            }
            if combined {
                if desired_headroom > 0 {
                    self.wrapper.add_css_class("combined-headroom");
                } else {
                    self.wrapper.remove_css_class("combined-headroom");
                }
                self.taskbar_box
                    .set_size_request(out_w, desired_height as i32);
                self.window
                    .set_default_size(out_w, desired_height as i32 + desired_headroom);
            } else {
                self.wrapper.remove_css_class("combined-headroom");
                self.window.set_default_size(1, 1);
            }
            self.window.queue_resize();
            sync_dock_input_region(&self.window, &self.hide_state);
            let win_idle = self.window.clone();
            let st_idle = Rc::clone(&self.hide_state);
            glib::idle_add_local_once(move || {
                sync_dock_input_region(&win_idle, &st_idle);
            });
        }

        if combined {
            self.clock_btn.set_visible(snapshot.appearance.show_clock);
            if self.clock_24h.get() != snapshot.appearance.clock_24h {
                self.clock_24h.set(snapshot.appearance.clock_24h);
                let next_time = format_time_only(snapshot.appearance.clock_24h);
                let next_date = format_date_short();
                self.clock_time_label.set_text(&next_time);
                self.clock_date_label.set_text(&next_date);
                *self.last_clock_text.borrow_mut() = (next_time, next_date);
            }
            self.workspaces_box
                .set_visible(snapshot.appearance.show_workspaces);
            self.activities_btn
                .set_visible(snapshot.appearance.show_workspaces);
            self.power_btn.set_visible(snapshot.appearance.show_battery);
            self.cc_btn
                .set_visible(snapshot.appearance.show_quick_settings);
            self.show_system_tray
                .set(snapshot.appearance.show_system_tray);
            let show_tray_now =
                snapshot.appearance.show_system_tray && !self.tray_items.borrow().is_empty();
            self.tray_box.set_visible(show_tray_now);
            self.tray_sep.set_visible(show_tray_now);

            if snapshot.overview_open || self.hide_state.borrow().workspaces_open {
                self.activities_btn.add_css_class("active");
            } else {
                self.activities_btn.remove_css_class("active");
            }

            let ws_sig: Vec<(usize, bool, usize)> = snapshot
                .workspaces
                .iter()
                .map(|ws| (ws.index, ws.active, ws.window_ids.len()))
                .collect();
            if *self.last_ws_sig.borrow() != ws_sig {
                *self.last_ws_sig.borrow_mut() = ws_sig;
                while let Some(child) = self.workspaces_box.first_child() {
                    self.workspaces_box.remove(&child);
                }
                for ws in &snapshot.workspaces {
                    let dot = Button::new();
                    dot.add_css_class("neon-ws-dot");
                    if !ws.window_ids.is_empty() {
                        dot.add_css_class("occupied");
                    }
                    if ws.active {
                        dot.add_css_class("active");
                    }
                    dot.set_tooltip_text(Some(&format!(
                        "Workspace {} ({} windows)",
                        ws.index + 1,
                        ws.window_ids.len()
                    )));
                    let idx = ws.index;
                    let ipc = self.ipc.clone();
                    dot.connect_clicked(move |_| {
                        ipc.send(IpcRequest::SwitchWorkspace { index: idx });
                    });
                    self.workspaces_box.append(&dot);
                }
            }
        }

        let desired_mag = snapshot.appearance.dock_magnification;
        if self.last_magnification.get() != desired_mag {
            self.last_magnification.set(desired_mag);
            self.hide_state.borrow_mut().magnification = desired_mag;
            if is_wave_magnification_active(desired_mag, self.is_android.get()) {
                self.container.add_css_class("dock-magnify");
            } else {
                self.container.remove_css_class("dock-magnify");
                clear_dock_wave(&self.wave_state, &self.container, &self.hide_state);
            }
        }

        let requested_icon = snapshot.appearance.dock_icon_size.clamp(22, 64);
        let max_icon_for_height = desired_height.saturating_sub(10).clamp(20, 64);
        let desired_size = requested_icon.min(max_icon_for_height);
        let eff_icon_theme = neon_system::portals::resolve_effective_icon_theme(
            snapshot.appearance.icon_theme.as_deref(),
            light,
        );
        let icon_theme_changed = *self.last_icon_theme.borrow() != eff_icon_theme;
        if icon_theme_changed {
            *self.last_icon_theme.borrow_mut() = eff_icon_theme;
            clear_icon_cache();
        }
        let size_changed = self.last_icon_size.get() != desired_size;
        let pins_changed = *self.last_pinned_ids.borrow() != snapshot.appearance.dock_pinned_apps;
        if size_changed || pins_changed || icon_theme_changed {
            self.last_icon_size.set(desired_size);
            self.hide_state.borrow_mut().icon_size = desired_size;
            *self.last_pinned_ids.borrow_mut() = snapshot.appearance.dock_pinned_apps.clone();
            if desired_size <= 32 {
                self.container.add_css_class("dock-compact");
                self.container.set_spacing(2);
                self.pinned_box.set_spacing(2);
                self.running_box.set_spacing(2);
            } else {
                self.container.remove_css_class("dock-compact");
                self.container.set_spacing(4);
                self.pinned_box.set_spacing(4);
                self.running_box.set_spacing(4);
            }
            let favs = {
                let guard = self.all_apps.borrow();
                select_favorites_with_pins(&guard, &snapshot.appearance.dock_pinned_apps)
            };
            self.rebuild_pinned_buttons(&favs, desired_size as i32);
            if size_changed || icon_theme_changed {
                update_dock_button_icon(
                    &self.settings_btn,
                    Some("preferences-system"),
                    "settings",
                    desired_size as i32,
                );
                self.grid_icon_area.set_content_width(desired_size as i32);
                self.grid_icon_area.set_content_height(desired_size as i32);
                self.grid_icon_area.queue_draw();
                self.last_windows.borrow_mut().clear();
                self.running_entries.borrow_mut().clear();
            }
            if combined {
                self.taskbar_box
                    .set_size_request(out_w, desired_height as i32);
                self.window
                    .set_default_size(out_w, desired_height as i32 + desired_headroom);
            } else {
                self.window.set_default_size(1, 1);
            }
            self.window.queue_resize();
            sync_dock_input_region(&self.window, &self.hide_state);
        }

        // 2. Fullscreen, Auto-Hide, and Smart-Hide overlap state (strictly scoped to the active
        //    workspace so an empty workspace never inherits fullscreen state from another desk).
        let dock_w = if combined {
            out_w
        } else {
            self.container.width().max(320)
        };
        let dock_left = if combined { 0 } else { (out_w - dock_w) / 2 };
        let dock_right = if combined { out_w } else { dock_left + dock_w };
        let dock_band = if combined {
            desired_height as i32
        } else {
            (desired_height as i32).max((desired_size as i32) + 20) + 12
        };
        let dock_top_zone = out_h - dock_band;

        let (has_fullscreen, window_overlaps_dock) = compute_dock_workspace_overlap(
            snapshot,
            eff_pos,
            dock_band,
            dock_left,
            dock_right,
            out_w,
            dock_top_zone,
        );

        {
            let mut st = self.hide_state.borrow_mut();
            st.combined_mode = combined;
            st.auto_hide = snapshot.appearance.dock_auto_hide;
            st.smart_hide = snapshot.appearance.dock_smart_hide;
            st.magnification = desired_mag;
            st.magnification_scale = f64::from(snapshot.appearance.dock_magnification_scale)
                .clamp(1.10, 1.80);
            st.wave_animations_enabled = snapshot.effects.enabled
                && !snapshot.effects.reduced_motion
                && snapshot.effects.dock_animation;
            st.speed_scale = snapshot.effects.speed_scale.clamp(0.4, 3.0);
            st.has_fullscreen = has_fullscreen;
            st.overview_open = snapshot.overview_open;
            st.window_overlaps_dock = window_overlaps_dock;
            st.icon_size = desired_size;
            st.dock_height = desired_height;
        }
        sync_dock_visibility(
            &self.hide_state,
            &self.window,
            &self.sensor_window,
            &self.wrapper,
            false,
        );

        let sig: Vec<DockWindowSig> = snapshot
            .windows
            .iter()
            .map(|w| {
                (
                    w.id,
                    w.app_id.clone(),
                    w.title.clone(),
                    w.focused,
                    w.minimized,
                )
            })
            .collect();
        if *self.last_windows.borrow() == sig {
            return;
        }
        *self.last_windows.borrow_mut() = sig;

        let apps_guard = self.all_apps.borrow();
        let resolved: Vec<(Option<String>, String, String)> = snapshot
            .windows
            .iter()
            .map(|win| {
                let display_name = win
                    .title
                    .as_deref()
                    .or(win.app_id.as_deref())
                    .unwrap_or("Window")
                    .to_string();
                let icon_spec =
                    resolve_window_icon(win.app_id.as_deref(), win.title.as_deref(), &apps_guard);
                let icon_hint = win.app_id.as_deref().unwrap_or("").to_string();
                (icon_spec, icon_hint, display_name)
            })
            .collect();
        drop(apps_guard);

        // Fast in-place path: when only focus, minimized state, or window title changed (same
        // running windows and resolved icons), update button states directly without rebuilding
        // `running_box` or collapsing the active Dock magnification wave.
        {
            let entries = self.running_entries.borrow();
            let same_structure = entries.len() == snapshot.windows.len()
                && entries
                    .iter()
                    .zip(snapshot.windows.iter().zip(resolved.iter()))
                    .all(|(entry, (win, (icon_spec, icon_hint, _)))| {
                        entry.window_id == win.id
                            && entry.icon_spec == *icon_spec
                            && entry.icon_hint == *icon_hint
                    });
            if same_structure {
                for (entry, (win, (_, _, display_name))) in
                    entries.iter().zip(snapshot.windows.iter().zip(resolved.iter()))
                {
                    entry.focused.set(win.focused);
                    entry.minimized.set(win.minimized);
                    *entry.title.borrow_mut() = display_name.clone();
                    if win.focused {
                        entry.btn.add_css_class("focused");
                    } else {
                        entry.btn.remove_css_class("focused");
                    }
                    sync_dock_button_dot_focused(&entry.btn, win.focused);
                    entry.btn.set_opacity(if win.minimized { 0.55 } else { 1.0 });
                }
                return;
            }
        }

        // Structure changed (window opened, closed, or icon changed): rebuild `running_box`
        // WITHOUT collapsing the active hover magnification wave on `pinned_box`.
        self.dock_label.hide_immediate();
        self.dock_preview.on_dock_item_leave();
        while let Some(child) = self.running_box.first_child() {
            self.running_box.remove(&child);
        }
        self.running_entries.borrow_mut().clear();

        let has_running = !snapshot.windows.is_empty();
        self.separator.set_visible(has_running);
        self.running_box.set_visible(has_running);

        let icon_px = self.last_icon_size.get() as i32;
        let prev_known = self.known_window_ids.borrow().clone();
        let allow_pop_in = self.seeded_windows.get();
        let mut next_known: HashSet<u64> = HashSet::with_capacity(snapshot.windows.len());
        let mut anchor_buttons: Vec<(u64, Button)> = Vec::with_capacity(snapshot.windows.len());
        let mut next_entries: Vec<RunningDockEntry> = Vec::with_capacity(snapshot.windows.len());
        for (win, (icon_spec, icon_hint, display_name)) in
            snapshot.windows.iter().zip(resolved.into_iter())
        {
            next_known.insert(win.id);
            let is_new_window = allow_pop_in && !prev_known.contains(&win.id);

            let btn = make_icon_dock_button(
                icon_spec.as_deref(),
                &icon_hint,
                &display_name,
                true,
                win.focused,
                icon_px,
            );
            set_dock_button_wave_disabled(&btn, self.is_android.get());
            // Rich live window preview card replaces plain text tooltip on running icons.
            btn.set_has_tooltip(false);
            if win.minimized {
                btn.set_opacity(0.55);
            }
            if is_new_window {
                btn.add_css_class("dock-icon-enter");
                btn.add_tick_callback(|w, _| {
                    w.remove_css_class("dock-icon-enter");
                    glib::ControlFlow::Break
                });
            }

            let win_id = win.id;
            let focused_cell = Rc::new(Cell::new(win.focused));
            let minimized_cell = Rc::new(Cell::new(win.minimized));
            let title_cell = Rc::new(RefCell::new(display_name));
            {
                let ipc = self.ipc.clone();
                let cm = self.context_menu.clone();
                let prev_click = self.dock_preview.clone();
                let lbl_click = self.dock_label.clone();
                let cont = self.container.clone();
                let btn_c = btn.clone();
                let st_rc = Rc::clone(&self.hide_state);
                let focused_c = Rc::clone(&focused_cell);
                let minimized_c = Rc::clone(&minimized_cell);
                let hop_gen_run = Rc::new(Cell::new(0u64));
                btn.connect_clicked(move |_| {
                    prev_click.hide_immediate();
                    lbl_click.hide_immediate();
                    let pos = st_rc.borrow().position.clone();
                    let (ax, ay) = dock_button_center_screen_coords(&cm, &cont, &btn_c, &pos);
                    ipc.send(IpcRequest::SetWindowDockAnchor {
                        window_id: win_id,
                        x: ax,
                        y: ay,
                    });
                    if focused_c.get() && !minimized_c.get() {
                        ipc.send(IpcRequest::MinimizeWindow { window_id: win_id });
                    } else {
                        if minimized_c.get() {
                            trigger_dock_launch_hop(&btn_c, &hop_gen_run);
                        }
                        ipc.send(IpcRequest::SetOverview { open: false });
                        ipc.send(IpcRequest::FocusWindow { window_id: win_id });
                    }
                });
            }
            // Hover shows an immediate above-icon title pill, then transitions to the live preview card.
            {
                let hover_ctrl = EventControllerMotion::new();
                let prev_in = self.dock_preview.clone();
                let lbl_in = self.dock_label.clone();
                let cm_h = self.context_menu.clone();
                let cont_h = self.container.clone();
                let tb_h = self.taskbar_box.clone();
                let btn_h = btn.clone();
                let st_h = Rc::clone(&self.hide_state);
                let title_h = Rc::clone(&title_cell);
                hover_ctrl.connect_enter(move |_, _, _| {
                    let st = st_h.borrow();
                    if st.overview_open || st.workspaces_open || st.qs_open || st.nc_open {
                        return;
                    }
                    let pos = st.position.clone();
                    let band = dock_band_px_for_preview(&st, &cont_h, &tb_h);
                    drop(st);
                    let (out_w, out_h) = cm_h.output_size();
                    let (sx, sy) = dock_button_center_screen_coords(&cm_h, &cont_h, &btn_h, &pos);
                    lbl_in.schedule_show(
                        title_h.borrow().clone(),
                        Rc::clone(&st_h),
                        cm_h.clone(),
                        cont_h.clone(),
                        tb_h.clone(),
                        btn_h.clone(),
                    );
                    prev_in.schedule_hover(DockPreviewAnchor {
                        target: DockPreviewTarget::Window(win_id),
                        screen_x: sx,
                        screen_y: sy,
                        dock_position: pos,
                        dock_band_px: band,
                        output_w: out_w,
                        output_h: out_h,
                    });
                });
                let prev_out = self.dock_preview.clone();
                let lbl_out = self.dock_label.clone();
                hover_ctrl.connect_leave(move |_| {
                    prev_out.on_dock_item_leave();
                    lbl_out.hide_immediate();
                });
                btn.add_controller(hover_ctrl);
            }
            let rc_gesture = GestureClick::new();
            rc_gesture.set_button(3);
            {
                let cm = self.context_menu.clone();
                let prev_rc = self.dock_preview.clone();
                let lbl_rc = self.dock_label.clone();
                let ipc = self.ipc.clone();
                let cont = self.container.clone();
                let btn_c = btn.clone();
                let st_rc = Rc::clone(&self.hide_state);
                rc_gesture.connect_pressed(move |gesture, _, x, y| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    prev_rc.hide_immediate();
                    lbl_rc.hide_immediate();
                    let pos = st_rc.borrow().position.clone();
                    let (ax, ay) = dock_button_center_screen_coords(&cm, &cont, &btn_c, &pos);
                    ipc.send(IpcRequest::SetWindowDockAnchor {
                        window_id: win_id,
                        x: ax,
                        y: ay,
                    });
                    let (sx, sy) = dock_widget_screen_coords(&cm, &cont, &btn_c, &pos, x, y);
                    cm.open_dock_app_menu(sx, sy, None, Some(win_id));
                });
            }
            btn.add_controller(rc_gesture);
            self.running_box.append(&btn);
            anchor_buttons.push((win_id, btn.clone()));
            next_entries.push(RunningDockEntry {
                window_id: win_id,
                icon_spec,
                icon_hint,
                btn,
                title: title_cell,
                focused: focused_cell,
                minimized: minimized_cell,
            });
        }
        *self.running_entries.borrow_mut() = next_entries;
        *self.known_window_ids.borrow_mut() = next_known;
        self.seeded_windows.set(true);

        // Smoothly re-sync hover wave centers after GTK lays out the added/removed running icon
        // without ever snapping existing magnified icons flat first.
        {
            self.wave_state.borrow_mut().dirty = true;
            let wave_c = Rc::clone(&self.wave_state);
            let win_c = self.window.clone();
            let wrap_c = self.wrapper.clone();
            let cont_c = self.container.clone();
            let st_c = Rc::clone(&self.hide_state);
            glib::idle_add_local_once(move || {
                let hovered_pos = {
                    let st = st_c.borrow();
                    if st.hovered_dock {
                        wave_c.borrow().last_window_pos
                    } else {
                        None
                    }
                };
                if let Some((rx, ry)) = hovered_pos {
                    update_dock_wave_from_window(&wave_c, &win_c, &wrap_c, &cont_c, &st_c, rx, ry);
                } else {
                    clear_dock_wave(&wave_c, &cont_c, &st_c);
                }
            });
        }

        // Report each running window's exact Dock icon screen center once GTK finishes layout
        // so titlebar Minimize/Close and Super+H/Super+Q swoop accurately to/from that icon.
        if !anchor_buttons.is_empty() {
            let cm = self.context_menu.clone();
            let cont = self.container.clone();
            let st_rc = Rc::clone(&self.hide_state);
            let ipc = self.ipc.clone();
            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                let pos = st_rc.borrow().position.clone();
                for (wid, btn) in anchor_buttons {
                    if btn.parent().is_some() {
                        let (ax, ay) = dock_button_center_screen_coords(&cm, &cont, &btn, &pos);
                        ipc.send(IpcRequest::SetWindowDockAnchor {
                            window_id: wid,
                            x: ax,
                            y: ay,
                        });
                    }
                }
            });
        }
    }

    /// Updates active Wi-Fi/Bluetooth icons, battery status, and unread notification dot inside Combined Bottom Taskbar mode.
    pub fn update_system(&self, sys: &SystemSnapshot, unread_notifications: usize) {
        let next_bt = bluetooth_status_icon_info(&sys.bluetooth).map(|(_, tip)| tip);
        if *self.last_bt_tooltip.borrow() != next_bt {
            match &next_bt {
                Some(tooltip) => {
                    self.bt_btn.set_tooltip_text(Some(tooltip));
                    self.bt_btn.set_visible(true);
                    self.bt_icon_area.queue_draw();
                }
                None => {
                    self.bt_btn.set_visible(false);
                }
            }
            *self.last_bt_tooltip.borrow_mut() = next_bt;
        }

        let next_wifi = network_status_visual(&sys.network);
        if *self.last_wifi_sig.borrow() != next_wifi {
            match &next_wifi {
                Some((vis, tooltip)) => {
                    let vis_changed = self.wifi_visual.get() != *vis;
                    self.wifi_visual.set(*vis);
                    self.wifi_btn.set_tooltip_text(Some(tooltip));
                    self.wifi_btn.set_visible(true);
                    if vis_changed {
                        self.wifi_icon_area.queue_draw();
                    }
                }
                None => {
                    self.wifi_btn.set_visible(false);
                }
            }
            *self.last_wifi_sig.borrow_mut() = next_wifi;
        }

        let next_power = if sys.power.has_battery {
            let pct = sys.power.battery_percentage.round() as u32;
            let charging = matches!(
                sys.power.battery_state,
                BatteryState::Charging | BatteryState::PendingCharge
            );
            let bat_icon = battery_icon_name(pct, charging);
            let pct_text = format!("{pct}%");
            let tooltip = format!(
                "Battery: {pct}% ({}) · Profile: {}",
                sys.power.battery_state.label(),
                sys.power.active_profile.as_deref().unwrap_or("default")
            );
            (true, bat_icon, pct_text, tooltip)
        } else {
            (
                false,
                "ac-adapter-symbolic",
                String::new(),
                "AC Power".to_string(),
            )
        };
        if self.last_power_sig.borrow().as_ref() != Some(&next_power) {
            self.power_icon.set_icon_name(Some(next_power.1));
            if next_power.0 {
                self.power_pct_label.set_text(&next_power.2);
                self.power_pct_label.set_visible(true);
            } else {
                self.power_pct_label.set_visible(false);
            }
            self.power_btn.set_tooltip_text(Some(&next_power.3));
            *self.last_power_sig.borrow_mut() = Some(next_power);
        }

        let has_unread = unread_notifications > 0;
        if self.last_notif_dot.replace(has_unread) != has_unread {
            self.notif_dot.set_visible(has_unread);
        }
    }

    /// Updates the live System Tray (`StatusNotifierItem`) icons inside Combined Bottom Taskbar mode.
    pub fn update_tray_items(&self, items: Vec<TrayItem>) {
        if *self.tray_items.borrow() == items {
            return;
        }
        *self.tray_items.borrow_mut() = items.clone();

        while let Some(child) = self.tray_box.first_child() {
            self.tray_box.remove(&child);
        }

        let has_items = !items.is_empty() && self.show_system_tray.get();
        self.tray_box.set_visible(has_items);
        self.tray_sep.set_visible(has_items);

        for item in items {
            let icon = build_tray_icon(&item);
            let btn = Button::new();
            btn.add_css_class("neon-tray-btn");
            btn.add_css_class("neon-tray-app-btn");
            btn.set_child(Some(&icon));
            btn.set_tooltip_text(Some(item.display_title()));

            let compute_screen_xy = {
                let cm = self.context_menu.clone();
                let tb = self.taskbar_box.clone();
                let btn_c = btn.clone();
                move || {
                    let (out_w, out_h) = cm.output_size();
                    let bar_h = tb.height().max(52);
                    let x = btn_c
                        .compute_bounds(&tb)
                        .map(|r| r.x().round() as i32)
                        .unwrap_or(out_w - 200);
                    (x.clamp(16, out_w - 16), out_h - bar_h - 6)
                }
            };

            {
                let item_c = item.clone();
                let tx = self.tray_tx.clone();
                let pending = Rc::clone(&self.pending_tray_menu);
                let ctx = self.context_menu.clone();
                let xy_fn = compute_screen_xy.clone();
                btn.connect_clicked(move |_| {
                    let (x, y) = xy_fn();
                    if let Some(ref mpath) = item_c.menu_path {
                        *pending.borrow_mut() = Some(PendingTrayMenu {
                            key: item_c.key.clone(),
                            app_title: item_c.menu_title().to_string(),
                            object_path: item_c.object_path.clone(),
                            anchor_x: x,
                        });
                        tx.send(TrayAction::FetchMenu {
                            key: item_c.key.clone(),
                            bus_name: item_c.bus_name.clone(),
                            menu_path: mpath.clone(),
                        });
                    } else {
                        ctx.close();
                        tx.send(TrayAction::Activate {
                            bus_name: item_c.bus_name.clone(),
                            object_path: item_c.object_path.clone(),
                            x,
                            y,
                        });
                    }
                });
            }

            let rc = GestureClick::new();
            rc.set_button(3);
            {
                let item_c = item.clone();
                let tx = self.tray_tx.clone();
                let pending = Rc::clone(&self.pending_tray_menu);
                let ctx = self.context_menu.clone();
                let xy_fn = compute_screen_xy.clone();
                rc.connect_pressed(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    let (x, y) = xy_fn();
                    if let Some(ref mpath) = item_c.menu_path {
                        *pending.borrow_mut() = Some(PendingTrayMenu {
                            key: item_c.key.clone(),
                            app_title: item_c.menu_title().to_string(),
                            object_path: item_c.object_path.clone(),
                            anchor_x: x,
                        });
                        tx.send(TrayAction::FetchMenu {
                            key: item_c.key.clone(),
                            bus_name: item_c.bus_name.clone(),
                            menu_path: mpath.clone(),
                        });
                    } else {
                        ctx.open_tray_menu(
                            x,
                            y,
                            item_c.display_title(),
                            &item_c.bus_name,
                            &item_c.object_path,
                            None,
                            &[],
                            tx.clone(),
                        );
                    }
                });
            }
            btn.add_controller(rc);

            let mc = GestureClick::new();
            mc.set_button(2);
            {
                let item_c = item.clone();
                let tx = self.tray_tx.clone();
                mc.connect_pressed(move |gesture, _, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    let (x, y) = compute_screen_xy();
                    tx.send(TrayAction::SecondaryActivate {
                        bus_name: item_c.bus_name.clone(),
                        object_path: item_c.object_path.clone(),
                        x,
                        y,
                    });
                });
            }
            btn.add_controller(mc);

            self.tray_box.append(&btn);
        }
    }

    pub fn handle_tray_menu_loaded(
        &self,
        key: String,
        bus_name: String,
        menu_path: String,
        items: Vec<TrayMenuItem>,
    ) {
        if !self.hide_state.borrow().combined_mode {
            return;
        }
        let pending = self.pending_tray_menu.borrow_mut().take();
        let Some(req) = pending.filter(|p| p.key == key) else {
            return;
        };
        let (_, out_h) = self.context_menu.output_size();
        let menu_y = out_h - self.combined_bar_height() - 6;
        self.context_menu.open_tray_menu(
            req.anchor_x,
            menu_y,
            &req.app_title,
            &bus_name,
            &req.object_path,
            Some(&menu_path),
            &items,
            self.tray_tx.clone(),
        );
    }
}

/// Reveals an auto-hidden / smart-hidden Dock immediately when the pointer hits the edge sensor,
/// holding it open across a brief grace window so hiding the sensor strip never triggers a
/// premature re-hide before the Dock surface maps and receives pointer focus.
fn trigger_dock_sensor_reveal(
    state_rc: &Rc<RefCell<DockHideState>>,
    window: &ApplicationWindow,
    sensor_window: &ApplicationWindow,
    wrapper: &GtkBox,
) {
    let hold_gen = {
        let mut st = state_rc.borrow_mut();
        st.hovered_sensor = true;
        st.reveal_hold_active = true;
        st.reveal_hold_gen = st.reveal_hold_gen.wrapping_add(1);
        st.reveal_hold_gen
    };
    sync_dock_visibility(state_rc, window, sensor_window, wrapper, false);

    let st_c = Rc::clone(state_rc);
    let win_c = window.clone();
    let sen_c = sensor_window.clone();
    let wrap_c = wrapper.clone();
    glib::timeout_add_local_once(Duration::from_millis(1100), move || {
        let should_sync = {
            let mut st = st_c.borrow_mut();
            if st.reveal_hold_gen == hold_gen && st.reveal_hold_active {
                st.reveal_hold_active = false;
                true
            } else {
                false
            }
        };
        if should_sync {
            sync_dock_visibility(&st_c, &win_c, &sen_c, &wrap_c, true);
        }
    });
}

fn sync_dock_visibility(
    state_rc: &Rc<RefCell<DockHideState>>,
    window: &ApplicationWindow,
    sensor_window: &ApplicationWindow,
    container: &GtkBox,
    delay_hide: bool,
) {
    let (desired_exclusive, should_show, enable_sensor, immediate_fullscreen) = {
        let st = state_rc.borrow();
        let dock_h = st.dock_height.clamp(36, 88) as i32;
        let eff_icon = (st.icon_size as i32).min((dock_h - 10).clamp(20, 64));
        let ex_sz = if st.combined_mode {
            dock_h.max(eff_icon + 12)
        } else {
            dock_h.max(eff_icon + if eff_icon <= 32 { 16 } else { 20 }) + 12
        };
        let popup_open = st.qs_open || st.nc_open || st.preview_open;
        if st.has_fullscreen && !st.overview_open && !st.workspaces_open {
            (0, false, false, true)
        } else if !st.auto_hide && !st.smart_hide {
            (ex_sz, true, false, false)
        } else {
            let show = st.overview_open
                || st.workspaces_open
                || popup_open
                || st.hovered_dock
                || st.hovered_sensor
                || st.reveal_hold_active
                || (st.smart_hide && !st.auto_hide && !st.window_overlaps_dock);
            (0, show, !show, false)
        }
    };

    if gtk4_layer_shell::is_supported() {
        let prev_ex = state_rc.borrow().last_exclusive;
        if prev_ex != desired_exclusive {
            state_rc.borrow_mut().last_exclusive = desired_exclusive;
            window.set_exclusive_zone(desired_exclusive);
        }
    }

    if immediate_fullscreen {
        let mut st = state_rc.borrow_mut();
        st.anim_gen = st.anim_gen.wrapping_add(1);
        st.currently_shown = false;
        drop(st);
        sensor_window.set_visible(false);
        container.add_css_class("dock-hidden");
        window.set_visible(false);
        return;
    }

    if should_show {
        let was_shown = {
            let mut st = state_rc.borrow_mut();
            st.anim_gen = st.anim_gen.wrapping_add(1);
            let prev = st.currently_shown;
            st.currently_shown = true;
            prev
        };
        sensor_window.set_visible(false);
        if !was_shown || !window.is_visible() {
            container.add_css_class("dock-hidden");
            window.set_visible(true);
            window.present();
            let cont_c = container.clone();
            let st_c = Rc::clone(state_rc);
            let epoch = state_rc.borrow().anim_gen;
            glib::timeout_add_local_once(Duration::from_millis(16), move || {
                if st_c.borrow().anim_gen == epoch {
                    cont_c.remove_css_class("dock-hidden");
                }
            });
        } else {
            container.remove_css_class("dock-hidden");
        }
        return;
    }

    let epoch = {
        let mut st = state_rc.borrow_mut();
        if !st.currently_shown && !window.is_visible() {
            if sensor_window.is_visible() != enable_sensor {
                sensor_window.set_visible(enable_sensor);
                if enable_sensor {
                    sensor_window.present();
                }
            }
            return;
        }
        st.anim_gen = st.anim_gen.wrapping_add(1);
        st.anim_gen
    };

    let leave_wait = if delay_hide { 380 } else { 0 };
    let st_c = Rc::clone(state_rc);
    let win_c = window.clone();
    let sen_c = sensor_window.clone();
    let cont_c = container.clone();

    glib::timeout_add_local_once(Duration::from_millis(leave_wait), move || {
        if st_c.borrow().anim_gen != epoch {
            return;
        }
        cont_c.add_css_class("dock-hidden");
        if enable_sensor {
            sen_c.set_visible(true);
            sen_c.present();
        }
        let st_done = Rc::clone(&st_c);
        let win_done = win_c.clone();
        glib::timeout_add_local_once(Duration::from_millis(235), move || {
            if st_done.borrow().anim_gen == epoch {
                st_done.borrow_mut().currently_shown = false;
                win_done.set_visible(false);
            }
        });
    });
}

/// Restricts Wayland pointer input strictly to the visible Combined Bottom Taskbar bar when
/// transparent top pop-out headroom is active so windows right above the panel remain clickable.
fn sync_dock_input_region(window: &ApplicationWindow, hide_state: &Rc<RefCell<DockHideState>>) {
    let Some(surf) = window.surface() else {
        return;
    };
    let (combined, out_w, bar_h, headroom) = {
        let st = hide_state.borrow();
        (
            st.combined_mode,
            st.combined_out_w.max(window.width()),
            st.dock_height.clamp(36, 88) as i32,
            st.combined_headroom,
        )
    };
    if combined && headroom > 0 && out_w > 0 && bar_h > 0 {
        let rect = gtk4::cairo::RectangleInt::new(0, headroom, out_w, bar_h);
        let region = gtk4::cairo::Region::create_rectangle(&rect);
        surf.set_input_region(Some(&region));
    } else {
        surf.set_input_region(None);
    }
}

/// Triggers a single-node critically-damped launch lift on a clicked Dock icon with a
/// generation guard so rapid double-clicks extend cleanly instead of cutting off early.
fn trigger_dock_launch_hop(btn: &Button, hop_gen: &Rc<Cell<u64>>) {
    let next = hop_gen.get().wrapping_add(1);
    hop_gen.set(next);
    btn.add_css_class("dock-launch-hop");
    let btn_c = btn.clone();
    let gen_c = Rc::clone(hop_gen);
    glib::timeout_add_local_once(Duration::from_millis(180), move || {
        if gen_c.get() == next {
            btn_c.remove_css_class("dock-launch-hop");
        }
    });
}

fn sync_dock_button_dot_focused(btn: &Button, focused: bool) {
    if let Some(wave_slot) = btn.child().and_then(|w| w.downcast::<DockWaveSlot>().ok())
        && let Some(dot) = wave_slot.dot()
    {
        if focused {
            dot.add_css_class("focused");
        } else {
            dot.remove_css_class("focused");
        }
    }
}

fn dock_point_screen_coords(
    cm: &ContextMenuOverlay,
    dock_container: &GtkBox,
    pos: &str,
    local_x: f64,
    local_y: f64,
) -> (i32, i32) {
    let (out_w, out_h) = cm.output_size();
    let dock_w = dock_container.width().max(80);
    let dock_h = dock_container.height().max(64);
    match pos {
        "left" => {
            let dock_top = (out_h - dock_h) / 2;
            (dock_w + 18, dock_top + local_y.round() as i32)
        }
        "right" => {
            let dock_top = (out_h - dock_h) / 2;
            (out_w - dock_w - 18, dock_top + local_y.round() as i32)
        }
        _ => {
            let dock_left = (out_w - dock_w) / 2;
            (dock_left + local_x.round() as i32, out_h - dock_h - 14)
        }
    }
}

fn dock_widget_screen_coords(
    cm: &ContextMenuOverlay,
    dock_container: &GtkBox,
    widget: &impl IsA<gtk4::Widget>,
    pos: &str,
    local_x: f64,
    local_y: f64,
) -> (i32, i32) {
    let (rel_x, rel_y) = widget
        .compute_bounds(dock_container)
        .map(|b| (b.x() as f64, b.y() as f64))
        .unwrap_or((0.0, 0.0));
    dock_point_screen_coords(cm, dock_container, pos, rel_x + local_x, rel_y + local_y)
}

fn dock_band_px_for_preview(
    st: &DockHideState,
    dock_container: &GtkBox,
    taskbar_box: &CenterBox,
) -> i32 {
    let h = st.dock_height.clamp(36, 88) as i32;
    if st.combined_mode {
        taskbar_box.height().max(h)
    } else if st.position == "left" || st.position == "right" {
        dock_container.width().max(h) + 12
    } else {
        dock_container.height().max(h) + 12
    }
}

fn dock_button_center_screen_coords(
    cm: &ContextMenuOverlay,
    dock_container: &GtkBox,
    widget: &impl IsA<gtk4::Widget>,
    pos: &str,
) -> (i32, i32) {
    let (out_w, out_h) = cm.output_size();
    let dock_w = dock_container.width().max(80);
    let dock_h = dock_container.height().max(48);
    let (cx, cy) = widget
        .compute_bounds(dock_container)
        .map(|b| {
            (
                b.x() as f64 + b.width() as f64 * 0.5,
                b.y() as f64 + b.height() as f64 * 0.5,
            )
        })
        .unwrap_or((dock_w as f64 * 0.5, dock_h as f64 * 0.5));
    match pos {
        "left" => {
            let dock_top = (out_h - dock_h) / 2;
            ((dock_w / 2).max(20), dock_top + cy.round() as i32)
        }
        "right" => {
            let dock_top = (out_h - dock_h) / 2;
            (out_w - (dock_w / 2).max(20), dock_top + cy.round() as i32)
        }
        _ => {
            let dock_left = (out_w - dock_w) / 2;
            (dock_left + cx.round() as i32, out_h - (dock_h / 2).max(20))
        }
    }
}

fn make_widget_dock_button(
    child_widget: &impl IsA<gtk4::Widget>,
    tooltip: &str,
    running: bool,
    focused: bool,
) -> Button {
    let btn = Button::new();
    btn.add_css_class("neon-dock-item");
    btn.set_focus_on_click(false);
    btn.set_overflow(gtk4::Overflow::Visible);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Fill);
    if focused {
        btn.add_css_class("focused");
    }
    let _ = tooltip;
    // Custom DockLabelPopup renders above bottom dock/panel icons so titles never clip off-screen.
    btn.set_has_tooltip(false);

    // DockWaveSlot keeps the app icon dead-center inside symmetric slot padding while applying
    // continuous GPU-accelerated hover magnification (`gsk::Transform` inside `snapshot()`),
    // with the running/focused indicator dot grounded cleanly at the bottom edge.
    let icon_slot = GtkBox::new(Orientation::Vertical, 0);
    icon_slot.add_css_class("neon-dock-icon-slot");
    icon_slot.set_halign(Align::Center);
    icon_slot.set_valign(Align::Center);
    icon_slot.append(child_widget);

    let dot = GtkBox::new(Orientation::Horizontal, 0);
    dot.add_css_class("neon-dock-dot");
    dot.set_halign(Align::Center);
    dot.set_valign(Align::End);
    dot.set_can_target(false);
    if running {
        dot.add_css_class("running");
    }
    if focused {
        dot.add_css_class("focused");
    }

    let wave_slot = DockWaveSlot::new(&icon_slot, &dot);
    btn.set_child(Some(&wave_slot));
    btn
}

fn make_icon_dock_button(
    icon_spec: Option<&str>,
    icon_hint: &str,
    tooltip: &str,
    running: bool,
    focused: bool,
    pixel_size: i32,
) -> Button {
    let icon = load_app_icon(icon_spec, icon_hint, pixel_size);
    icon.set_size_request(pixel_size, pixel_size);
    icon.set_halign(Align::Center);
    icon.set_valign(Align::Center);
    make_widget_dock_button(&icon, tooltip, running, focused)
}

fn update_dock_button_icon(btn: &Button, icon_spec: Option<&str>, icon_hint: &str, pixel_size: i32) {
    if let Some(wave_slot) = btn.child().and_then(|w| w.downcast::<DockWaveSlot>().ok())
        && let Some(icon_slot) = wave_slot.icon_slot()
        && let Some(first) = icon_slot.first_child()
    {
        let next_icon = load_app_icon(icon_spec, icon_hint, pixel_size);
        next_icon.set_size_request(pixel_size, pixel_size);
        next_icon.set_halign(Align::Center);
        next_icon.set_valign(Align::Center);
        icon_slot.insert_child_after(&next_icon, Some(&first));
        icon_slot.remove(&first);
    }
}

/// Crisp optical-matched 3×3 App Drawer grid vector icon (occupies 76% of the icon slot so it
/// aligns cleanly in visual weight alongside normalized app icons at every Dock size).
fn draw_app_grid_icon(
    cr: &gtk4::cairo::Context,
    w: i32,
    h: i32,
    light: bool,
    drawer_hidden: bool,
) {
    let (r, g, b) = if light && !drawer_hidden {
        (0.08, 0.11, 0.18)
    } else {
        (0.95, 0.97, 1.0)
    };
    cr.set_antialias(gtk4::cairo::Antialias::Best);
    let dim = f64::from(w.min(h)).max(16.0);
    let ox = (f64::from(w) - dim) * 0.5;
    let oy = (f64::from(h) - dim) * 0.5;
    let grid_span = dim * 0.74;
    let cell = grid_span / 3.0;
    let dot_r = (cell * 0.30).max(1.5);
    let start_x = ox + (dim - grid_span) * 0.5 + cell * 0.5;
    let start_y = oy + (dim - grid_span) * 0.5 + cell * 0.5;

    cr.set_source_rgba(r, g, b, 0.94);
    for row in 0..3 {
        for col in 0..3 {
            let cx = start_x + f64::from(col) * cell;
            let cy = start_y + f64::from(row) * cell;
            cr.new_sub_path();
            cr.arc(cx, cy, dot_r, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    }
}

fn resolve_window_icon(
    app_id: Option<&str>,
    title: Option<&str>,
    all_apps: &[DesktopApp],
) -> Option<String> {
    let needle_id = app_id.unwrap_or("").trim().to_lowercase();
    let needle_title = title.unwrap_or("").trim().to_lowercase();

    if needle_id == "org.neonde.settings"
        || needle_id.contains("neonde.settings")
        || (needle_id.is_empty() && needle_title == "neon de settings")
    {
        return Some("preferences-system".to_string());
    }

    if let Some(app) = resolve_window_desktop_app(app_id, title, all_apps)
        && let Some(ref icon) = app.icon
        && !icon.trim().is_empty()
    {
        return Some(icon.clone());
    }

    if matches!(
        needle_id.as_str(),
        "alacritty"
            | "kitty"
            | "foot"
            | "footclient"
            | "wezterm"
            | "org.wezfurlong.wezterm"
            | "com.mitchellh.ghostty"
            | "ghostty"
            | "weston-terminal"
            | "org.gnome.terminal"
            | "org.gnome.console"
            | "kgx"
            | "konsole"
            | "xterm"
    ) {
        return Some("utilities-terminal".to_string());
    }

    None
}

fn compute_dock_workspace_overlap(
    snapshot: &DesktopSnapshot,
    norm_pos: &str,
    dock_band: i32,
    dock_left: i32,
    dock_right: i32,
    out_w: i32,
    dock_top_zone: i32,
) -> (bool, bool) {
    let active_ws = snapshot
        .workspaces
        .iter()
        .find(|ws| ws.active)
        .or_else(|| snapshot.workspaces.get(snapshot.active_workspace_index));
    let active_ws_info: Option<(u64, HashSet<u64>)> =
        active_ws.map(|ws| (ws.id, ws.window_ids.iter().copied().collect()));

    let mut has_fullscreen = false;
    let mut window_overlaps_dock = false;

    let any_non_fullscreen_focused = snapshot.windows.iter().any(|w| {
        if w.minimized || w.fullscreen || !w.focused {
            return false;
        }
        if let Some((ws_id, ref ws_win_ids)) = active_ws_info
            && w.workspace_id != ws_id
            && !ws_win_ids.contains(&w.id)
        {
            return false;
        }
        true
    });

    for w in &snapshot.windows {
        if w.minimized {
            continue;
        }
        if let Some((ws_id, ref ws_win_ids)) = active_ws_info
            && w.workspace_id != ws_id
            && !ws_win_ids.contains(&w.id)
        {
            continue;
        }
        if w.fullscreen {
            if !any_non_fullscreen_focused {
                has_fullscreen = true;
            }
            window_overlaps_dock = true;
        } else if w.maximized {
            window_overlaps_dock = true;
        } else {
            let overlaps = match norm_pos {
                "left" => w.x < dock_band,
                "right" => (w.x + w.width) > (out_w - dock_band),
                _ => {
                    w.x < dock_right
                        && (w.x + w.width) > dock_left
                        && (w.y + w.height) > dock_top_zone
                }
            };
            if overlaps {
                window_overlaps_dock = true;
            }
        }
    }
    (has_fullscreen, window_overlaps_dock)
}

/// Continuous Gaussian macOS-style dock wave weight (`0.0..=1.0`).
///
/// The hovered icon reaches `1.0`, immediate left/right neighbors reach `~0.72`,
/// second neighbors swell gently (`~0.27`), and distant icons rest cleanly at `0.0`.
pub(crate) fn compute_wave_weight(cursor_axis: f64, btn_center: f64, pitch: f64) -> f64 {
    let pitch = pitch.max(24.0);
    let dist = (cursor_axis - btn_center).abs() / pitch;
    if dist >= 3.2 {
        return 0.0;
    }
    let sigma = 1.24;
    (-0.5 * (dist / sigma).powi(2)).exp()
}

/// Smooth zero-net-expansion Gaussian dipole lateral parting offset (in logical px).
///
/// Keeps the hovered icon dead-center (`0.0px` horizontal drift for Fitts's Law) while
/// smoothly parting immediate neighbors outward so magnified icons never crowd each other
/// and the outer Dock pill / Wayland surface NEVER resizes mid-animation.
pub(crate) fn compute_wave_parting(
    cursor_axis: f64,
    btn_center: f64,
    pitch: f64,
    max_parting_px: f64,
) -> f64 {
    let pitch = pitch.max(24.0);
    let signed_dist = (btn_center - cursor_axis) / pitch;
    if signed_dist.abs() >= 3.2 || max_parting_px <= 0.01 {
        return 0.0;
    }
    let sigma = 1.24;
    let u = signed_dist / sigma;
    // Normalized derivative of Gaussian: peaks at exactly ±1.0 when |u| == 1.0 (|dist| == sigma).
    let dipole = u * (0.5 - 0.5 * u * u).exp();
    dipole * max_parting_px
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DockWaveProfile {
    pub(crate) delta: f64,
    pub(crate) max_lift: f64,
    pub(crate) max_parting: f64,
}

/// Computes continuous peak scale delta, lift, and lateral parting for the active Dock geometry.
pub(crate) fn compute_wave_profile(
    raw_scale: f64,
    icon_size: u32,
    combined: bool,
    headroom: i32,
    vertical: bool,
) -> DockWaveProfile {
    let peak = raw_scale.clamp(1.10, 1.80);
    let raw_delta = peak - 1.0;
    let icon_f = f64::from(icon_size.clamp(22, 64));

    if combined {
        if headroom > 0 {
            let delta = raw_delta * 0.72;
            DockWaveProfile {
                delta,
                max_lift: (delta * 12.0).min(9.0),
                max_parting: (delta * icon_f * 0.42).clamp(1.5, 11.0),
            }
        } else {
            let delta = raw_delta * 0.55;
            DockWaveProfile {
                delta,
                max_lift: (delta * 3.5).min(1.5),
                max_parting: (delta * icon_f * 0.34).clamp(1.0, 8.5),
            }
        }
    } else if vertical {
        let delta = raw_delta * 0.90;
        DockWaveProfile {
            delta,
            max_lift: (delta * 11.0).min(7.5),
            max_parting: (delta * icon_f * 0.46).clamp(2.0, 12.5),
        }
    } else {
        DockWaveProfile {
            delta: raw_delta,
            max_lift: (raw_delta * 17.5).min(10.5),
            max_parting: (raw_delta * icon_f * 0.50).clamp(2.0, 13.0),
        }
    }
}

/// Frame-rate-independent exact exponential smoothing step (identical visual motion at 60/120/144/240Hz).
pub(crate) fn step_wave_exponential(cur: f64, target: f64, dt_secs: f64, rate_per_sec: f64) -> f64 {
    if dt_secs <= 0.0 || rate_per_sec <= 0.0 {
        return cur;
    }
    let alpha = 1.0 - (-dt_secs * rate_per_sec).exp();
    cur + (target - cur) * alpha
}

fn collect_dock_item_buttons(container: &GtkBox) -> Vec<Button> {
    let mut out = Vec::new();
    let mut child = container.first_child();
    while let Some(w) = child {
        if w.is_visible() {
            if let Ok(btn) = w.clone().downcast::<Button>() {
                if btn.has_css_class("neon-dock-item") {
                    out.push(btn);
                }
            } else if let Ok(inner_box) = w.clone().downcast::<GtkBox>() {
                let mut sub = inner_box.first_child();
                while let Some(sw) = sub {
                    if sw.is_visible()
                        && let Ok(btn) = sw.clone().downcast::<Button>()
                        && btn.has_css_class("neon-dock-item")
                    {
                        out.push(btn);
                    }
                    sub = sw.next_sibling();
                }
            }
        }
        child = w.next_sibling();
    }
    out
}

/// macOS Gaussian wave magnification is strictly disabled in Android Material 3 Expressive mode
/// (where icons use crisp M3 spring scale + active pill indicators instead).
pub(crate) fn is_wave_magnification_active(user_magnification: bool, is_android: bool) -> bool {
    user_magnification && !is_android
}

fn set_dock_button_wave_disabled(btn: &Button, disabled: bool) {
    if let Some(slot) = btn.child().and_then(|c| c.downcast::<DockWaveSlot>().ok()) {
        slot.set_wave_disabled(disabled);
    }
}

fn sync_dock_wave_slots_disabled(container: &GtkBox, disabled: bool) {
    for btn in collect_dock_item_buttons(container) {
        set_dock_button_wave_disabled(&btn, disabled);
    }
}

fn clear_dock_wave(
    wave: &Rc<RefCell<DockWaveState>>,
    container: &GtkBox,
    hide_state: &Rc<RefCell<DockHideState>>,
) {
    let has_active = {
        let mut w = wave.borrow_mut();
        w.target_cursor_rel = None;
        w.items
            .iter()
            .any(|it| it.cur_weight > 0.0005 || it.cur_parting.abs() > 0.015)
    };
    if has_active {
        ensure_wave_tick_running(wave, container, hide_state);
    }
}

fn invalidate_dock_wave(wave: &Rc<RefCell<DockWaveState>>, container: &GtkBox) {
    let mut w = wave.borrow_mut();
    w.target_cursor_rel = None;
    for item in &w.items {
        item.slot.reset_wave_transform();
    }
    if w.items.is_empty() {
        for btn in collect_dock_item_buttons(container) {
            if let Some(slot) = btn.child().and_then(|c| c.downcast::<DockWaveSlot>().ok()) {
                slot.reset_wave_transform();
            }
        }
    }
    w.items.clear();
    w.dirty = true;
    w.last_frame_us = None;
    if let Some(root) = container.root() {
        root.queue_draw();
    } else {
        container.queue_draw();
    }
}

/// Returns true when a pointer position mapped onto the dock icon container's primary axis
/// is over (or directly adjacent to) the icon strip, allowing edge-of-screen hover right below
/// the dock or bottom taskbar to animate icons while ignoring far-left/right taskbar zones.
pub(crate) fn is_cursor_within_dock_axis(axis_pos: f64, container_span: f64, pitch: f64) -> bool {
    if container_span < 20.0 {
        return false;
    }
    let edge_pad = (pitch.max(24.0) * 0.65).clamp(20.0, 48.0);
    axis_pos >= -edge_pad && axis_pos <= container_span + edge_pad
}

/// Returns true when a pointer in top-level dock `window` coordinates lies on or below the
/// floating dock pill / combined bottom taskbar (or on the screen-edge side of a vertical dock).
/// Once already magnified, the full transparent magnification headroom stays active so rising
/// icons never lose hover mid-wave.
pub(crate) fn is_cursor_within_dock_cross_axis(
    mx: f64,
    my: f64,
    win_w: f64,
    win_h: f64,
    combined: bool,
    position: &str,
    already_active: bool,
) -> bool {
    if combined || already_active || win_w < 1.0 || win_h < 1.0 {
        return true;
    }
    match position {
        "left" => mx <= (win_w - 4.0).max(16.0),
        "right" => mx >= 4.0_f64.min(win_w * 0.25),
        _ => my >= 8.0_f64.min(win_h * 0.25),
    }
}

fn update_dock_wave_from_window(
    wave: &Rc<RefCell<DockWaveState>>,
    window: &ApplicationWindow,
    wrapper: &GtkBox,
    container: &GtkBox,
    hide_state: &Rc<RefCell<DockHideState>>,
    mx: f64,
    my: f64,
) {
    let (mag, combined, position, vertical, icon_size, anim_gen) = {
        let st = hide_state.borrow();
        let vertical = !st.combined_mode && (st.position == "left" || st.position == "right");
        (
            is_wave_magnification_active(st.magnification, st.is_android),
            st.combined_mode,
            st.position.clone(),
            vertical,
            st.icon_size,
            st.anim_gen,
        )
    };
    {
        wave.borrow_mut().last_window_pos = Some((mx, my));
    }
    if !mag {
        clear_dock_wave(wave, container, hide_state);
        return;
    }

    let live_span = if vertical {
        f64::from(container.height())
    } else {
        f64::from(container.width())
    };
    let hidden_slide = wrapper.has_css_class("dock-hidden");
    if live_span < 20.0 || hidden_slide {
        // First frames right after Auto-Hide/Smart-Hide reveal: replay once `.dock-hidden` clears
        // and GTK lays out `container` so a pointer parked at the bottom edge animates automatically.
        let should_schedule = {
            let mut w = wave.borrow_mut();
            if !w.pending_replay {
                w.pending_replay = true;
                true
            } else {
                false
            }
        };
        if should_schedule {
            let wave_c = Rc::clone(wave);
            let win_c = window.clone();
            let wrap_c = wrapper.clone();
            let cont_c = container.clone();
            let st_c = Rc::clone(hide_state);
            glib::timeout_add_local_once(Duration::from_millis(55), move || {
                let pos = {
                    let mut w = wave_c.borrow_mut();
                    w.pending_replay = false;
                    w.dirty = true;
                    w.last_window_pos
                };
                if let Some((rx, ry)) = pos {
                    update_dock_wave_from_window(&wave_c, &win_c, &wrap_c, &cont_c, &st_c, rx, ry);
                }
            });
        }
        return;
    }

    // After a reveal slide-in transition finishes settling from `scale(0.96)` -> `scale(1.0)`,
    // refresh cached icon centers once so wave coordinates stay exact without needing mouse motion.
    let need_settle = {
        let mut w = wave.borrow_mut();
        if w.settled_anim_gen != anim_gen && !w.pending_settle {
            w.pending_settle = true;
            true
        } else {
            false
        }
    };
    if need_settle {
        let wave_c = Rc::clone(wave);
        let win_c = window.clone();
        let wrap_c = wrapper.clone();
        let cont_c = container.clone();
        let st_c = Rc::clone(hide_state);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            let pos = {
                let mut w = wave_c.borrow_mut();
                w.pending_settle = false;
                w.settled_anim_gen = st_c.borrow().anim_gen;
                w.dirty = true;
                w.last_window_pos
            };
            if let Some((rx, ry)) = pos {
                update_dock_wave_from_window(&wave_c, &win_c, &wrap_c, &cont_c, &st_c, rx, ry);
            }
        });
    }

    let already_active = {
        let w = wave.borrow();
        w.target_cursor_rel.is_some() || w.items.iter().any(|it| it.cur_weight > 0.02)
    };
    if !is_cursor_within_dock_cross_axis(
        mx,
        my,
        f64::from(window.width()),
        f64::from(window.height()),
        combined,
        &position,
        already_active,
    ) {
        clear_dock_wave(wave, container, hide_state);
        return;
    }

    let Some(pt) = window.compute_point(
        container,
        &gtk4::graphene::Point::new(mx as f32, my as f32),
    ) else {
        return;
    };
    let cx = f64::from(pt.x());
    let cy = f64::from(pt.y());
    let pitch = {
        let p = wave.borrow().pitch;
        if p > 16.0 {
            p
        } else {
            f64::from(icon_size.clamp(22, 64)) + 12.0
        }
    };
    let axis_pos = if vertical { cy } else { cx };
    if !is_cursor_within_dock_axis(axis_pos, live_span, pitch) {
        clear_dock_wave(wave, container, hide_state);
        return;
    }

    update_dock_wave(wave, container, hide_state, cx, cy);
}

#[derive(Debug, Clone, Copy)]
enum IntrinsicDockSlot {
    Button(f64),
    Separator(f64),
}

/// Computes exact un-magnified button centers relative to container center (`rel_center`) and
/// median icon pitch from intrinsic per-item spans (independent of live CSS wave margins).
fn compute_intrinsic_rest_centers(
    groups: &[Vec<IntrinsicDockSlot>],
    container_spacing: f64,
    group_spacing: f64,
) -> (Vec<f64>, f64) {
    let mut cursor = 0.0_f64;
    let mut raw_centers: Vec<f64> = Vec::new();
    let mut non_empty_groups = 0usize;

    for group in groups {
        if group.is_empty() {
            continue;
        }
        if non_empty_groups > 0 {
            cursor += container_spacing;
        }
        non_empty_groups += 1;

        for (i, slot) in group.iter().enumerate() {
            if i > 0 {
                cursor += group_spacing;
            }
            match *slot {
                IntrinsicDockSlot::Button(span) => {
                    raw_centers.push(cursor + span * 0.5);
                    cursor += span;
                }
                IntrinsicDockSlot::Separator(span) => {
                    cursor += span;
                }
            }
        }
    }

    let half_span = cursor * 0.5;
    let mut deltas: Vec<f64> = raw_centers
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .filter(|&d| d > 16.0 && d < 120.0)
        .collect();
    let pitch = if !deltas.is_empty() {
        deltas.sort_by(|a, b| a.total_cmp(b));
        deltas[deltas.len() / 2]
    } else {
        0.0
    };
    let rel_centers = raw_centers.into_iter().map(|c| c - half_span).collect();
    (rel_centers, pitch)
}

fn measure_intrinsic_dock_layout(
    container: &GtkBox,
    vertical: bool,
    icon_size: u32,
    prev_items: &[DockWaveItemState],
) -> (Vec<DockWaveItemState>, f64) {
    let fallback_btn_span = f64::from(icon_size.clamp(22, 64)) + if vertical { 12.0 } else { 10.0 };
    let compact = container.has_css_class("dock-compact");
    let sep_span = if compact && !vertical { 9.0 } else { 11.0 };
    let container_spacing = f64::from(container.spacing().max(0));

    let mut groups: Vec<Vec<IntrinsicDockSlot>> = Vec::new();
    let mut buttons: Vec<Button> = Vec::new();
    let mut group_spacing = container_spacing;

    let mut child = container.first_child();
    while let Some(w) = child {
        if w.is_visible() {
            if let Ok(btn) = w.clone().downcast::<Button>() {
                if btn.has_css_class("neon-dock-item") {
                    let allocated = if vertical { btn.height() } else { btn.width() };
                    let span = if allocated > 12 {
                        f64::from(allocated)
                    } else {
                        fallback_btn_span
                    };
                    buttons.push(btn);
                    groups.push(vec![IntrinsicDockSlot::Button(span)]);
                }
            } else if let Ok(inner_box) = w.clone().downcast::<GtkBox>() {
                group_spacing = f64::from(inner_box.spacing().max(0));
                let mut g = Vec::new();
                let mut sub = inner_box.first_child();
                while let Some(sw) = sub {
                    if sw.is_visible()
                        && let Ok(btn) = sw.clone().downcast::<Button>()
                        && btn.has_css_class("neon-dock-item")
                    {
                        let allocated = if vertical { btn.height() } else { btn.width() };
                        let span = if allocated > 12 {
                            f64::from(allocated)
                        } else {
                            fallback_btn_span
                        };
                        buttons.push(btn);
                        g.push(IntrinsicDockSlot::Button(span));
                    }
                    sub = sw.next_sibling();
                }
                if !g.is_empty() {
                    groups.push(g);
                }
            } else if w.has_css_class("neon-dock-separator") {
                groups.push(vec![IntrinsicDockSlot::Separator(sep_span)]);
            }
        }
        child = w.next_sibling();
    }

    let (rel_centers, measured_pitch) =
        compute_intrinsic_rest_centers(&groups, container_spacing, group_spacing);
    let pitch = if measured_pitch > 16.0 {
        measured_pitch
    } else {
        fallback_btn_span + group_spacing
    };
    let mut items = Vec::with_capacity(buttons.len());
    for (btn, rel_center) in buttons.into_iter().zip(rel_centers.into_iter()) {
        let Some(slot) = btn.child().and_then(|c| c.downcast::<DockWaveSlot>().ok()) else {
            continue;
        };
        let (cur_weight, cur_parting) = prev_items
            .iter()
            .find(|p| p.btn == btn)
            .map(|p| (p.cur_weight, p.cur_parting))
            .unwrap_or((0.0, 0.0));
        items.push(DockWaveItemState {
            btn,
            slot,
            rel_center,
            cur_weight,
            cur_parting,
        });
    }
    (items, pitch)
}

/// Ensures a single vsync-locked `GdkFrameClock` tick loop is driving all `DockWaveSlot`
/// GPU transforms on `container`. Runs at the display's native refresh rate (60/120/144/240Hz)
/// with ZERO CSS class churn, ZERO layout recalculations, and ZERO Wayland surface resizes,
/// and automatically stops with 0% CPU wakeups as soon as every icon settles.
fn ensure_wave_tick_running(
    wave: &Rc<RefCell<DockWaveState>>,
    container: &GtkBox,
    hide_state: &Rc<RefCell<DockHideState>>,
) {
    {
        let mut w = wave.borrow_mut();
        if w.tick_active {
            return;
        }
        w.tick_active = true;
        w.last_frame_us = None;
    }

    let wave_c = Rc::clone(wave);
    let hide_c = Rc::clone(hide_state);
    container.add_tick_callback(move |cont, clock| {
        if !cont.is_mapped() {
            let mut w = wave_c.borrow_mut();
            w.tick_active = false;
            w.last_frame_us = None;
            return glib::ControlFlow::Break;
        }

        let (mag, mag_scale, combined, headroom, position, vertical, icon_size, anim_on, speed_scale) = {
            let st = hide_c.borrow();
            let vertical = !st.combined_mode && (st.position == "left" || st.position == "right");
            (
                is_wave_magnification_active(st.magnification, st.is_android),
                st.magnification_scale,
                st.combined_mode,
                st.combined_headroom,
                st.position.clone(),
                vertical,
                st.icon_size,
                st.wave_animations_enabled,
                st.speed_scale,
            )
        };

        let now_us = clock.frame_time();
        let mut w = wave_c.borrow_mut();
        let dt_secs = match w.last_frame_us {
            Some(prev) if now_us > prev => ((now_us - prev) as f64 / 1_000_000.0).clamp(0.001, 0.050),
            _ => 1.0 / 60.0,
        };
        w.last_frame_us = Some(now_us);

        if w.dirty || w.vertical != vertical || w.items.is_empty() {
            let (items, pitch) = measure_intrinsic_dock_layout(cont, vertical, icon_size, &w.items);
            if items.is_empty() {
                w.tick_active = false;
                w.last_frame_us = None;
                return glib::ControlFlow::Break;
            }
            w.items = items;
            w.pitch = pitch;
            w.vertical = vertical;
            w.dirty = false;
        }

        let profile = compute_wave_profile(mag_scale, icon_size, combined, headroom, vertical);
        let target_cursor = if mag { w.target_cursor_rel } else { None };
        let pitch = w.pitch;
        let rate = if target_cursor.is_some() {
            28.0 * speed_scale
        } else {
            19.0 * speed_scale
        };

        let mut any_pending = false;
        let mut any_visual_change = false;

        for item in &mut w.items {
            let (target_w, target_p) = match target_cursor {
                Some(cursor_rel) => (
                    compute_wave_weight(cursor_rel, item.rel_center, pitch),
                    compute_wave_parting(cursor_rel, item.rel_center, pitch, profile.max_parting),
                ),
                None => (0.0, 0.0),
            };

            if anim_on {
                item.cur_weight = step_wave_exponential(item.cur_weight, target_w, dt_secs, rate);
                item.cur_parting = step_wave_exponential(item.cur_parting, target_p, dt_secs, rate);
            } else {
                item.cur_weight = target_w;
                item.cur_parting = target_p;
            }

            let dw = (target_w - item.cur_weight).abs();
            let dp = (target_p - item.cur_parting).abs();
            if dw < 0.0008 && dp < 0.02 {
                item.cur_weight = target_w;
                item.cur_parting = target_p;
            } else {
                any_pending = true;
            }

            let scale = (1.0 + profile.delta * item.cur_weight) as f32;
            let lift = (profile.max_lift * item.cur_weight) as f32;
            let part = item.cur_parting as f32;

            let (tx, ty, dot_tx, dot_ty) = if vertical {
                let edge_push = if position == "right" { -lift } else { lift };
                (edge_push, part, 0.0, part)
            } else {
                (part, -lift, part, 0.0)
            };

            if item.slot.set_wave_transform(tx, ty, dot_tx, dot_ty, scale) {
                any_visual_change = true;
            }
        }

        if any_visual_change {
            // Queue draw on the dock window root so pixels magnified into the transparent top
            // headroom above `.neon-dock-container` always repaint cleanly with zero trails.
            if let Some(root) = cont.root() {
                root.queue_draw();
            } else {
                cont.queue_draw();
            }
        }

        if !any_pending {
            w.tick_active = false;
            w.last_frame_us = None;
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

fn update_dock_wave(
    wave: &Rc<RefCell<DockWaveState>>,
    container: &GtkBox,
    hide_state: &Rc<RefCell<DockHideState>>,
    mx: f64,
    my: f64,
) {
    let (mag, vertical, icon_size) = {
        let st = hide_state.borrow();
        let vertical = !st.combined_mode && (st.position == "left" || st.position == "right");
        (
            is_wave_magnification_active(st.magnification, st.is_android),
            vertical,
            st.icon_size,
        )
    };
    if !mag {
        clear_dock_wave(wave, container, hide_state);
        return;
    }

    let live_span = if vertical {
        f64::from(container.height())
    } else {
        f64::from(container.width())
    };
    if live_span < 20.0 {
        return;
    }

    {
        let mut w = wave.borrow_mut();
        if w.dirty || w.vertical != vertical || w.items.is_empty() {
            let (items, pitch) =
                measure_intrinsic_dock_layout(container, vertical, icon_size, &w.items);
            if items.is_empty() {
                return;
            }
            w.items = items;
            w.pitch = pitch;
            w.vertical = vertical;
            w.dirty = false;
        }
        let cursor_rel = (if vertical { my } else { mx }) - live_span * 0.5;
        w.target_cursor_rel = Some(cursor_rel);
    }

    // Coalesce high-frequency pointer events cleanly into the single vsync-locked frame loop.
    ensure_wave_tick_running(wave, container, hide_state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use neon_ipc::{WindowInfo, WorkspaceInfo};

    #[test]
    fn empty_active_workspace_keeps_dock_visible_when_other_workspace_has_fullscreen_video() {
        let fs_video = WindowInfo {
            id: 42,
            workspace_id: 1,
            app_id: Some("brave-browser".into()),
            title: Some("Fullscreen Video".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            focused: false,
            minimized: false,
            maximized: false,
            fullscreen: true,
            tiled: false,
            always_on_top: false,
        };
        let mut snap = DesktopSnapshot {
            active_workspace_index: 1,
            overview_open: false,
            locked: false,
            workspaces: vec![
                WorkspaceInfo {
                    id: 1,
                    index: 0,
                    active: false,
                    pinned: false,
                    window_ids: vec![42],
                },
                WorkspaceInfo {
                    id: 2,
                    index: 1,
                    active: true,
                    pinned: false,
                    window_ids: vec![],
                },
            ],
            windows: vec![fs_video],
            outputs: vec![],
            effects: neon_ipc::EffectsInfo::default(),
            appearance: neon_ipc::AppearanceInfo::default(),
            window_behavior: neon_ipc::WindowBehaviorInfo {
                focus_follows_mouse: false,
                snap_gap: 12,
                button_layout: "left_traffic_lights".into(),
                ..Default::default()
            },
            power: neon_ipc::PowerInfo::default(),
            keyboard_locks: neon_ipc::KeyboardLockInfo::default(),
            xwayland_display: None,
        };

        // Empty Workspace 2 must keep Dock visible (no fullscreen, no overlap).
        assert_eq!(
            compute_dock_workspace_overlap(&snap, "bottom", 78, 600, 1320, 1920, 1002),
            (false, false)
        );

        // Switching back to Workspace 1 hides Dock for the fullscreen video.
        snap.active_workspace_index = 0;
        snap.workspaces[0].active = true;
        snap.workspaces[1].active = false;
        assert_eq!(
            compute_dock_workspace_overlap(&snap, "bottom", 78, 600, 1320, 1920, 1002),
            (true, true)
        );
    }

    #[test]
    fn dock_wave_magnification_forms_continuous_gaussian_bell_and_dipole_parting() {
        let pitch = 60.0;
        let center = 200.0;
        let peak = compute_wave_weight(center, center, pitch);
        let neighbor_1 = compute_wave_weight(center, center + pitch, pitch);
        let neighbor_1_left = compute_wave_weight(center, center - pitch, pitch);
        let neighbor_2 = compute_wave_weight(center, center + 2.0 * pitch, pitch);
        let far = compute_wave_weight(center, center + 4.0 * pitch, pitch);

        assert!((peak - 1.0).abs() < 1e-6);
        assert!((neighbor_1 - neighbor_1_left).abs() < 1e-6);
        assert!(neighbor_1 > 0.65 && neighbor_1 < peak);
        assert!(neighbor_2 > 0.20 && neighbor_2 < neighbor_1);
        assert_eq!(far, 0.0);

        // Zero-net-expansion dipole parting: hovered icon stays dead-center (0px drift),
        // neighbors part symmetrically outward, and distant icons rest at 0px.
        let p_self = compute_wave_parting(center, center, pitch, 6.0);
        let p_right = compute_wave_parting(center, center + pitch, pitch, 6.0);
        let p_left = compute_wave_parting(center, center - pitch, pitch, 6.0);
        let p_far = compute_wave_parting(center, center + 4.0 * pitch, pitch, 6.0);
        assert!(p_self.abs() < 1e-9);
        assert!(p_right > 4.0 && p_right <= 6.01);
        assert!((p_right + p_left).abs() < 1e-9);
        assert_eq!(p_far, 0.0);
    }

    #[test]
    fn dock_wrapper_axis_check_triggers_over_strip_and_clears_over_taskbar_wings() {
        let span = 320.0;
        let pitch = 48.0;
        // Anywhere across the icon strip and slightly into its side padding triggers animation.
        assert!(is_cursor_within_dock_axis(0.0, span, pitch));
        assert!(is_cursor_within_dock_axis(160.0, span, pitch));
        assert!(is_cursor_within_dock_axis(320.0, span, pitch));
        assert!(is_cursor_within_dock_axis(-10.0, span, pitch));
        assert!(is_cursor_within_dock_axis(330.0, span, pitch));

        // Cursor out over the Combined Bottom Taskbar left/right zones clears the wave cleanly.
        assert!(!is_cursor_within_dock_axis(-80.0, span, pitch));
        assert!(!is_cursor_within_dock_axis(410.0, span, pitch));
    }

    #[test]
    fn dock_wave_profile_scales_smoothly_and_exponential_step_is_refresh_rate_invariant() {
        let subtle = compute_wave_profile(1.10, 47, false, 0, false);
        let dramatic = compute_wave_profile(1.80, 47, false, 0, false);
        assert!((subtle.delta - 0.10).abs() < 1e-6);
        assert!((dramatic.delta - 0.80).abs() < 1e-6);
        assert!(dramatic.max_lift > subtle.max_lift);
        assert!(dramatic.max_parting > subtle.max_parting);

        // 60Hz (6 frames of 1/60s) and 144Hz (14.4 frames -> 120Hz = 12 frames of 1/120s)
        // must arrive at the exact same position after 100ms.
        let mut w60 = 0.0;
        for _ in 0..6 {
            w60 = step_wave_exponential(w60, 1.0, 1.0 / 60.0, 28.0);
        }
        let mut w120 = 0.0;
        for _ in 0..12 {
            w120 = step_wave_exponential(w120, 1.0, 1.0 / 120.0, 28.0);
        }
        let mut w240 = 0.0;
        for _ in 0..24 {
            w240 = step_wave_exponential(w240, 1.0, 1.0 / 240.0, 28.0);
        }
        assert!((w60 - w120).abs() < 1e-9);
        assert!((w60 - w240).abs() < 1e-9);
        assert!(w60 > 0.90 && w60 < 1.0);
    }

    #[test]
    fn dock_cross_axis_triggers_under_floating_dock_and_full_bottom_taskbar() {
        // Bottom edge right under the floating dock pill (y = 75 in a 76px window) animates.
        assert!(is_cursor_within_dock_cross_axis(200.0, 75.0, 420.0, 76.0, false, "bottom", false));
        // Over the floating dock pill itself animates.
        assert!(is_cursor_within_dock_cross_axis(200.0, 40.0, 420.0, 76.0, false, "bottom", false));
        // Far above the floating pill in transparent headroom does not start wave prematurely,
        // unless wave is already active (tracking a lifted icon).
        assert!(!is_cursor_within_dock_cross_axis(200.0, 2.0, 420.0, 76.0, false, "bottom", false));
        assert!(is_cursor_within_dock_cross_axis(200.0, 2.0, 420.0, 76.0, false, "bottom", true));
        // Combined Bottom Taskbar animates across its entire height right to the bottom screen pixel.
        assert!(is_cursor_within_dock_cross_axis(640.0, 0.0, 1280.0, 52.0, true, "bottom", false));
        assert!(is_cursor_within_dock_cross_axis(640.0, 51.0, 1280.0, 52.0, true, "bottom", false));
    }

    #[test]
    fn dock_hover_label_waits_for_long_dwell_and_uses_plain_text_style() {
        assert!(DOCK_LABEL_DWELL_MS >= 850);
        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        let pill_idx = css
            .find(".neon-dock-tooltip-pill {")
            .expect("dock tooltip pill selector exists");
        let pill_block = &css[pill_idx..pill_idx + 220];
        assert!(pill_block.contains("background-color: transparent;"));
        assert!(pill_block.contains("border: none;"));
        assert!(pill_block.contains("box-shadow: none;"));
    }

    #[test]
    fn dock_launch_hop_lives_strictly_on_icon_slot_never_double_stacking_on_button() {
        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        // Outer button must never apply its own dock-launch-hop transform (prevents double-jump).
        assert!(!css.contains("button.neon-dock-item.dock-launch-hop {"));
        // Single-node launch-hop must live on `.neon-dock-icon-slot`.
        assert!(css.contains("button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot"));
    }

    #[test]
    fn intrinsic_rest_centers_are_symmetric_and_invariant_to_wave_margins() {
        let groups = vec![
            vec![
                IntrinsicDockSlot::Button(56.0),
                IntrinsicDockSlot::Button(56.0),
                IntrinsicDockSlot::Button(56.0),
            ],
            vec![IntrinsicDockSlot::Separator(11.0)],
            vec![IntrinsicDockSlot::Button(56.0)],
            vec![IntrinsicDockSlot::Separator(11.0)],
            vec![IntrinsicDockSlot::Button(56.0)],
            vec![IntrinsicDockSlot::Button(56.0)],
        ];
        let (centers, pitch) = compute_intrinsic_rest_centers(&groups, 4.0, 4.0);
        assert_eq!(centers.len(), 6);
        // Adjacent buttons within pinned_box are exactly 56 + 4 = 60px apart.
        assert!((centers[1] - centers[0] - 60.0).abs() < 1e-6);
        assert!((centers[2] - centers[1] - 60.0).abs() < 1e-6);
        assert!((pitch - 60.0).abs() < 1e-6);
        // First and last centers are symmetric around 0 (since all button spans equal 56.0).
        assert!((centers[0] + centers[5]).abs() < 1e-6);
    }

    #[test]
    fn background_fullscreen_under_focused_maximized_window_keeps_smart_hide_sensor_enabled() {
        let bg_fullscreen = neon_ipc::WindowInfo {
            id: 4,
            workspace_id: 1,
            app_id: Some("brave-origin".into()),
            title: Some("Video".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            focused: false,
            minimized: false,
            maximized: false,
            fullscreen: true,
            tiled: false,
            always_on_top: false,
        };
        let fg_maximized = neon_ipc::WindowInfo {
            id: 6,
            workspace_id: 1,
            app_id: Some("antigravity".into()),
            title: Some("Antigravity".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            focused: true,
            minimized: false,
            maximized: true,
            fullscreen: false,
            tiled: false,
            always_on_top: false,
        };
        let mut snap = neon_ipc::DesktopSnapshot {
            active_workspace_index: 0,
            overview_open: false,
            locked: false,
            workspaces: vec![neon_ipc::WorkspaceInfo {
                id: 1,
                index: 0,
                active: true,
                pinned: false,
                window_ids: vec![4, 6],
            }],
            windows: vec![bg_fullscreen, fg_maximized],
            outputs: vec![neon_ipc::OutputInfo {
                name: "eDP-1".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale: 1.0,
                refresh_mhz: 60_000,
                available_refresh_rates_mhz: vec![60_000],
                primary: true,
                transform: "normal".into(),
            }],
            effects: neon_ipc::EffectsInfo::default(),
            appearance: neon_ipc::AppearanceInfo::default(),
            window_behavior: neon_ipc::WindowBehaviorInfo::default(),
            power: neon_ipc::PowerInfo::default(),
            keyboard_locks: neon_ipc::KeyboardLockInfo::default(),
            xwayland_display: None,
        };

        // Focused maximized window on top: Smart Hide hides dock (`overlaps == true`),
        // but does NOT suppress the edge sensor (`has_fullscreen == false`).
        assert_eq!(
            compute_dock_workspace_overlap(&snap, "bottom", 68, 560, 1360, 1920, 1080 - 68),
            (false, true)
        );

        // When the fullscreen window itself becomes focused, edge sensor IS suppressed.
        snap.windows[0].focused = true;
        snap.windows[1].focused = false;
        assert_eq!(
            compute_dock_workspace_overlap(&snap, "bottom", 68, 560, 1360, 1920, 1080 - 68),
            (true, true)
        );
    }

    #[test]
    fn android_dock_mode_disables_wave_magnification_and_preserves_macos_wave() {
        // Android Pixel taskbar style disables macOS wave magnification unconditionally.
        assert!(!is_wave_magnification_active(true, true));
        assert!(!is_wave_magnification_active(false, true));
        // macOS Liquid Glass dock respects user magnification toggle.
        assert!(is_wave_magnification_active(true, false));
        assert!(!is_wave_magnification_active(false, false));
    }
}
