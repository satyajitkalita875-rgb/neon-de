//! NEON DE Frosted-Glass Quick Settings / Control Center (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Architecture:
//! - Tight-fitting `"neon-quick-settings"` layer surface anchored Top+Right (or Bottom+Right in
//!   Combined Bottom mode) so `neon-renderer` renders a true real-time GPU Gaussian-blurred
//!   desktop backdrop strictly inside the Control Center's rounded bounds.
//! - Paired with a transparent `"neon-quick-settings-backdrop"` click-catcher so clicking outside
//!   or pressing `Esc` dismisses Quick Settings cleanly.
//! - **Inline Material 3 Expressive Dropdowns:** Clicking the Wi-Fi or Bluetooth chevron (`⌄`)
//!   smoothly drops open an inline frosted dropdown card directly beneath the connectivity pills
//!   inside Control Center (with M3 Fast Spatial spring chevron flip, trigger pill shape morphing,
//!   M3 Default Spatial spring drawer landing, and staggered waterfall row entrance), rather than
//!   replacing Control Center with a separate menu. Switching between Wi-Fi and Bluetooth morphs
//!   seamlessly in-place inside the same open drawer. Output & Input audio device dropdowns share
//!   the exact same M3 Expressive inline dropdown choreography.

use std::{
    cell::{Cell, RefCell},
    f64::consts::PI,
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DrawingArea,
    EventControllerKey, EventControllerScroll, EventControllerScrollFlags, Fixed, GestureClick,
    GestureDrag, Label, Orientation, Overflow, Overlay, PasswordEntry, PolicyType, Revealer,
    RevealerTransitionType,
    Scale, ScrolledWindow, Separator, Stack, StackTransitionType, Switch, cairo, gdk, gdk_pixbuf,
    glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, EffectsInfo, IpcRequest, WindowBehaviorInfo, WindowInfo};
use neon_system::{
    SystemAction, SystemActionSender, SystemSnapshot,
    audio::AudioSink,
    bluetooth::{
        BluetoothDevice, list_all_bluetooth_devices, pair_device, set_bluetooth_discovery,
        set_device_connected,
    },
    media::MediaStatus,
    network::{WifiAccessPoint, connect_wifi, list_wifi_networks},
    notifications::NotificationStore,
    power::{BatteryState, read_backlight_percent},
};

use crate::{
    ipc_bridge::IpcCommandSender,
    island_visuals::Spring1D,
    notifications::{
        NotificationCardVariant, NotificationOverlay, activate_notification,
        build_notification_card,
    },
    panel::{
        format_date_short, format_time_only, launch_sibling_binary,
        launch_sibling_binary_with_args,
    },
    power_menu::PowerMenuOverlay,
    qs_icons::{QsCircleBadge, QsIconKind, QsVectorIcon, render_supersampled_icon},
};

const QS_WIDTH: i32 = 328;
const QS_INNER_WIDTH: i32 = QS_WIDTH - 22;
const AUDIO_POPUP_INNER_WIDTH: i32 = QS_INNER_WIDTH - 38;
const ANDROID_QS_WIDTH: i32 = 356;
const QS_MEDIA_CARD_WIDTH: i32 = 149;
const QS_HERO_ROW_HEIGHT: i32 = 140;
const QS_SLIDER_PILL_WIDTH: i32 = 45;
const QS_SLIDER_PAIR_SPACING: i32 = 7;
const QS_CIRCLE_BTN_SIZE: i32 = 48;
const SWIPE_GAP: f64 = 14.0;
/// Material Design 3 Expressive Fast Spatial spring physics (matching `screenshot_ui.rs`).
const M3_LEAD_ZETA: f64 = 0.62;
const M3_LEAD_OMEGA: f64 = 26.5;
const M3_TRAIL_ZETA: f64 = 0.68;
const M3_TRAIL_OMEGA: f64 = 21.5;
const M3_SWIPE_ZETA: f64 = 0.78;
const M3_SWIPE_OMEGA: f64 = 21.5;
/// Scrollable body viewport height bounds for the Android Quick Settings shade (between the
/// sticky clock/battery header and sticky Settings/Power footer) so it never collapses under
/// `resizable(false)` and expanded inline drawers open smoothly without clipping the brightness bar.
const ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS: i32 = 460;
const ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS: i32 = 420;
const ANDROID_QS_MAX_HEIGHT: i32 = 600;

pub(crate) fn qs_card_width(is_android: bool) -> i32 {
    if is_android {
        ANDROID_QS_WIDTH
    } else {
        QS_WIDTH
    }
}

pub(crate) fn qs_view_page_name(is_android: bool) -> &'static str {
    if is_android { "android" } else { "macos" }
}

type StateChangeListeners = Rc<RefCell<Vec<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;
type AudioDeviceSig = Vec<(u32, String, bool)>;
type WifiListSig = Vec<(String, bool, u8, bool)>;
type BtListSig = Vec<(String, String, bool, bool)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveConnDropdown {
    None,
    Wifi,
    Bluetooth,
    AudioOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QsTileId {
    Airplane,
    Hotspot,
    Focus,
    DarkMode,
    Record,
    Displays,
    LowPower,
    Tiling,
    TilingLayout,
    MicMute,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ToggleRowPlan {
    focus: bool,
    tiles: Vec<QsTileId>,
}

fn plan_toggle_rows(cfg: &neon_config::ControlCenterConfig) -> Vec<ToggleRowPlan> {
    let mut rows: Vec<ToggleRowPlan> = Vec::new();
    let mut circles: Vec<QsTileId> = Vec::new();

    if cfg.tile_airplane {
        circles.push(QsTileId::Airplane);
    }
    if cfg.tile_hotspot {
        circles.push(QsTileId::Hotspot);
    }
    for (enabled, id) in [
        (cfg.tile_dark_mode, QsTileId::DarkMode),
        (cfg.tile_record, QsTileId::Record),
        (cfg.tile_displays, QsTileId::Displays),
        (cfg.tile_low_power, QsTileId::LowPower),
        (cfg.tile_tiling, QsTileId::Tiling),
        (cfg.tile_tiling_layout, QsTileId::TilingLayout),
        (cfg.tile_mic_mute, QsTileId::MicMute),
        (cfg.tile_settings, QsTileId::Settings),
    ] {
        if enabled {
            circles.push(id);
        }
    }

    if cfg.tile_focus {
        let mut focus_left = Vec::new();
        while focus_left.len() < 2 && !circles.is_empty() {
            focus_left.push(circles.remove(0));
        }
        rows.push(ToggleRowPlan {
            focus: true,
            tiles: focus_left,
        });
    }

    for chunk in circles.chunks(4) {
        rows.push(ToggleRowPlan {
            focus: false,
            tiles: chunk.to_vec(),
        });
    }
    rows
}

fn popup_origin_class(origin: ActiveConnDropdown) -> &'static str {
    match origin {
        ActiveConnDropdown::Bluetooth => "from-bt",
        ActiveConnDropdown::AudioOutput => "from-audio",
        ActiveConnDropdown::Wifi | ActiveConnDropdown::None => "from-wifi",
    }
}

fn popup_settings_page(origin: ActiveConnDropdown) -> &'static str {
    match origin {
        ActiveConnDropdown::Bluetooth => "bluetooth",
        ActiveConnDropdown::AudioOutput => "sound",
        ActiveConnDropdown::Wifi | ActiveConnDropdown::None => "network",
    }
}

fn audio_device_icon_kind(name: &str, is_output: bool) -> QsIconKind {
    if !is_output {
        return QsIconKind::MicSmall;
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("headphone")
        || lower.contains("headset")
        || lower.contains("airpod")
        || lower.contains("buds")
        || lower.contains("earphone")
        || lower.contains("earbud")
        || lower.contains("3.5mm")
        || lower.contains("dac")
        || lower.contains("jade")
        || lower.contains("ja11")
    {
        QsIconKind::BtHeadphones
    } else if lower.contains("speaker")
        || lower.contains("hdmi")
        || lower.contains("displayport")
        || lower.contains("monitor")
        || lower.contains("tv")
        || lower.contains("built-in")
    {
        QsIconKind::BtSpeaker
    } else {
        QsIconKind::SpeakerSmall
    }
}

fn format_audio_popup_status(available: bool, count: usize, pct: u32, muted: bool, is_output: bool) -> String {
    if !available {
        return "Audio unavailable".to_string();
    }
    if count == 0 {
        return if is_output {
            "No output devices".to_string()
        } else {
            "No input devices".to_string()
        };
    }
    if muted {
        return format!("Muted · {pct}%");
    }
    let unit = if count == 1 { "device" } else { "devices" };
    format!("{count} {unit} · {pct}%")
}

enum DropdownBgEvent {
    WifiList(Vec<WifiAccessPoint>),
    WifiConnectResult {
        ssid: String,
        secured: bool,
        res: Result<(), String>,
    },
    BtList(Vec<BluetoothDevice>),
    BtActionResult {
        name: String,
        res: Result<(), String>,
    },
}

/// Live frosted-glass Quick Settings / Control Center with inline Material 3 Expressive dropdowns.
#[derive(Clone)]
pub struct QuickSettingsPanel {
    backdrop_window: ApplicationWindow,
    window: ApplicationWindow,
    card: GtkBox,
    view_stack: Stack,
    is_android: Rc<Cell<bool>>,
    clock_24h: Rc<Cell<bool>>,
    ipc: IpcCommandSender,
    notif_store: Arc<NotificationStore>,
    is_open: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    on_before_open: VoidCallback,
    on_state_listeners: StateChangeListeners,
    windows: Rc<RefCell<Vec<WindowInfo>>>,
    syncing: Rc<Cell<bool>>,
    // Unified macOS Quick Settings <-> Notifications horizontal swipe container
    swipe_spacer: GtkBox,
    swipe_fixed: Fixed,
    notif_page: GtkBox,
    nc_weekday_lbl: Label,
    nc_date_lbl: Label,
    nc_clear_btn: Button,
    nc_clear_icon: QsVectorIcon,
    nc_empty_icon: QsVectorIcon,
    nc_list_box: GtkBox,
    nc_scroller: ScrolledWindow,
    nc_empty_box: GtkBox,
    showing_notifications: Rc<Cell<bool>>,
    swipe_spring: Rc<RefCell<Spring1D>>,
    swipe_tick_active: Rc<Cell<bool>>,
    swipe_last_frame_us: Rc<Cell<Option<i64>>>,
    swipe_page_w: Rc<Cell<i32>>,
    swipe_page_h: Rc<Cell<i32>>,
    panel_switch_bar: ExpressivePillBar,
    // Header
    header_date_lbl: Label,
    last_header_date: Rc<RefCell<String>>,
    header_battery_box: GtkBox,
    header_battery_icon: QsVectorIcon,
    header_battery_lbl: Label,
    // Connectivity Row: 2×1 Split Pills with spring-flip dropdown chevrons
    wifi_pill: GtkBox,
    wifi_icon: QsVectorIcon,
    wifi_main_btn: Button,
    wifi_sub: Label,
    wifi_arrow_icon: QsVectorIcon,
    wifi_enabled_state: Rc<Cell<bool>>,
    bt_pill: GtkBox,
    bt_icon: QsVectorIcon,
    bt_main_btn: Button,
    bt_sub: Label,
    bt_arrow_icon: QsVectorIcon,
    bt_powered_state: Rc<Cell<bool>>,
    // Inline/Overlay Connectivity Popup (centered origin-morph popup on macOS, inline drawer on Android)
    main_page: GtkBox,
    conn_popup_layer: GtkBox,
    conn_popup_card: GtkBox,
    macos_conn_popup_slot: GtkBox,
    conn_dd_wrap: GtkBox,
    android_conn_dd_slot: GtkBox,
    active_conn_dd: Rc<Cell<ActiveConnDropdown>>,
    last_popup_origin: Rc<Cell<ActiveConnDropdown>>,
    conn_popup_gen: Rc<Cell<u64>>,
    conn_dd_revealer: Revealer,
    conn_dd_card: GtkBox,
    conn_dd_stack: Stack,
    wifi_dd_head_icon: QsCircleBadge,
    wifi_dd_switch: Switch,
    wifi_dd_status: Label,
    wifi_dd_list: GtkBox,
    wifi_rescan_icon: QsVectorIcon,
    wifi_pw_revealer: Revealer,
    wifi_pw_entry: PasswordEntry,
    wifi_pw_ssid: Rc<RefCell<Option<String>>>,
    last_wifi_sig: Rc<RefCell<Option<WifiListSig>>>,
    bt_dd_head_icon: QsCircleBadge,
    bt_dd_switch: Switch,
    bt_dd_status: Label,
    bt_dd_list: GtkBox,
    bt_rescan_icon: QsVectorIcon,
    last_bt_sig: Rc<RefCell<Option<BtListSig>>>,
    audio_popup_head_icon: QsCircleBadge,
    audio_popup_title: Label,
    audio_popup_status: Label,
    audio_rescan_icon: QsVectorIcon,
    audio_popup_mute_btn: Button,
    audio_popup_mute_icon: QsVectorIcon,
    audio_tab_bar: ExpressivePillBar,
    audio_swipe_spacer: GtkBox,
    audio_swipe_fixed: Fixed,
    audio_out_list_wrap: GtkBox,
    audio_in_page: GtkBox,
    audio_swipe_spring: Rc<RefCell<Spring1D>>,
    audio_swipe_tick_active: Rc<Cell<bool>>,
    audio_swipe_last_frame_us: Rc<Cell<Option<i64>>>,
    audio_swipe_page_w: Rc<Cell<i32>>,
    audio_swipe_page_h: Rc<Cell<i32>>,
    audio_popup_out_list: GtkBox,
    audio_popup_in_list: GtkBox,
    audio_popup_is_input: Rc<Cell<bool>>,
    audio_out_count: Rc<Cell<usize>>,
    audio_in_count: Rc<Cell<usize>>,
    audio_out_meta: Rc<Cell<(u32, bool, bool)>>,
    audio_in_meta: Rc<Cell<(u32, bool, bool)>>,
    last_popup_sinks_sig: Rc<RefCell<Option<(AudioDeviceSig, u32, bool)>>>,
    last_popup_sources_sig: Rc<RefCell<Option<(AudioDeviceSig, bool)>>>,
    bg_tx: mpsc::Sender<DropdownBgEvent>,
    bg_rx: Rc<RefCell<mpsc::Receiver<DropdownBgEvent>>>,
    bg_poll_active: Rc<Cell<bool>>,
    pending_system_snapshot: Rc<RefCell<Option<SystemSnapshot>>>,
    last_vol_edit: Rc<Cell<Option<(std::time::Instant, f64)>>>,
    last_android_clock: Rc<RefCell<(String, String)>>,
    // Hero Bento Row: MPRIS Media Card + Vertical Pill Sliders (Brightness & Volume)
    media_art_area: DrawingArea,
    media_art_path: Rc<RefCell<Option<String>>>,
    media_art_pixbuf: Rc<RefCell<Option<gdk_pixbuf::Pixbuf>>>,
    media_title_lbl: Label,
    media_sub_lbl: Label,
    media_prev_btn: Button,
    media_play_btn: Button,
    media_play_icon: QsVectorIcon,
    media_next_btn: Button,
    media_bus_name: Rc<RefCell<Option<String>>>,
    media_output_btn: Button,
    brightness_pill: VerticalPillSlider,
    volume_pill: VerticalPillSlider,
    mic_pill: VerticalPillSlider,
    // Audio & Microphone sync widgets (Android keeps inline drawers; macOS uses origin-morph popup)
    vol_pct_label: Label,
    volume_scale: Scale,
    out_dev_revealer: Revealer,
    out_dev_list: GtkBox,
    last_sinks_sig: Rc<RefCell<AudioDeviceSig>>,
    mic_card: GtkBox,
    mic_pct_label: Label,
    mic_scale: Scale,
    mic_mute_btn: Button,
    mic_mute_icon: QsVectorIcon,
    in_dev_revealer: Revealer,
    in_dev_list: GtkBox,
    last_sources_sig: Rc<RefCell<AudioDeviceSig>>,
    // Labeled Quick-Toggle Grid (Screenshot-matched desktop icons + NEON toggles)
    airplane_btn: Button,
    hotspot_btn: Button,
    hotspot_active_state: Rc<Cell<bool>>,
    dark_mode_btn: Button,
    low_power_btn: Button,
    active_power_profile: Rc<RefCell<String>>,
    dnd_btn: Button,
    dnd_icon: QsCircleBadge,
    dnd_sub: Label,
    tiling_btn: Button,
    tiling_layout_btn: Button,
    tiling_layout_icon: QsVectorIcon,
    mic_toggle_btn: Button,
    mic_toggle_icon: QsVectorIcon,
    auto_tiling_enabled: Rc<Cell<bool>>,
    tiling_layout_name: Rc<RefCell<String>>,
    is_light_theme: Rc<Cell<bool>>,
    accent_rgb: Rc<Cell<(f64, f64, f64)>>,
    // Power Mode Rounded Pill Bar (macOS, animated M3 Expressive sliding pill)
    pm_pill_bar: ExpressivePillBar,
    // Android 16 / Material 3 Expressive Quick Settings Shade widgets
    android_scroller: ScrolledWindow,
    android_scroll_gen: Rc<Cell<u64>>,
    android_clock_lbl: Label,
    android_date_lbl: Label,
    android_battery_pill: GtkBox,
    android_battery_icon: QsVectorIcon,
    android_battery_lbl: Label,
    android_brightness_card: GtkBox,
    android_brightness_scale: Scale,
    android_brightness_pct: Label,
    android_wifi_tile: GtkBox,
    android_wifi_icon: QsVectorIcon,
    android_wifi_main_btn: Button,
    android_wifi_sub: Label,
    android_wifi_chevron: QsVectorIcon,
    android_bt_tile: GtkBox,
    android_bt_icon: QsVectorIcon,
    android_bt_main_btn: Button,
    android_bt_sub: Label,
    android_bt_chevron: QsVectorIcon,
    android_dark_tile_btn: Button,
    android_dark_sub: Label,
    android_tiling_tile_btn: Button,
    android_tiling_sub: Label,
    android_layout_tile_btn: Button,
    android_layout_icon: QsVectorIcon,
    android_layout_sub: Label,
    android_audio_card: GtkBox,
    android_out_dev_btn: Button,
    android_out_dev_lbl: Label,
    android_out_dev_chevron: QsVectorIcon,
    android_vol_pct: Label,
    android_mute_btn: Button,
    android_mute_icon: QsVectorIcon,
    android_volume_scale: Scale,
    android_in_dev_btn: Button,
    android_in_dev_lbl: Label,
    android_in_dev_chevron: QsVectorIcon,
    android_mic_pct: Label,
    android_mic_mute_btn: Button,
    android_mic_mute_icon: QsVectorIcon,
    android_mic_scale: Scale,
    android_pm_saver_btn: Button,
    android_pm_balanced_btn: Button,
    android_pm_perf_btn: Button,
    // Control Center customization widget refs & live state
    control_center_cfg: Rc<RefCell<neon_config::ControlCenterConfig>>,
    last_cc_cfg: Rc<RefCell<Option<neon_config::ControlCenterConfig>>>,
    has_backlight: Rc<Cell<bool>>,
    has_battery: Rc<Cell<bool>>,
    conn_section: GtkBox,
    hero_row: GtkBox,
    media_card: GtkBox,
    sliders_pair: GtkBox,
    toggles_grid_box: GtkBox,
    airplane_cell: GtkBox,
    hotspot_cell: GtkBox,
    dark_mode_cell: GtkBox,
    shot_cell: GtkBox,
    displays_cell: GtkBox,
    low_power_cell: GtkBox,
    tiling_cell: GtkBox,
    tiling_layout_cell: GtkBox,
    mic_toggle_cell: GtkBox,
    settings_cell: GtkBox,
    android_grid: GtkBox,
    android_conn_section: GtkBox,
    android_row2: GtkBox,
    android_row3: GtkBox,
    android_shot_tile_btn: Button,
    android_out_box: GtkBox,
    android_audio_divider: Separator,
    android_in_box: GtkBox,
    android_pm_track: GtkBox,
    android_footer_settings_btn: Button,
    anchor_bottom: Rc<Cell<bool>>,
    bottom_margin: Rc<Cell<i32>>,
    sys_tx: SystemActionSender,
    toast_overlay: NotificationOverlay,
}

impl QuickSettingsPanel {
    pub fn build(
        app: &Application,
        ipc: IpcCommandSender,
        sys_tx: SystemActionSender,
        notif_store: Arc<NotificationStore>,
        toast_overlay: NotificationOverlay,
        power_menu: PowerMenuOverlay,
        windows: Rc<RefCell<Vec<WindowInfo>>>,
    ) -> Self {
        // 1. Fullscreen transparent click-catcher backdrop
        let backdrop_window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Quick Settings Backdrop")
            .decorated(false)
            .build();
        backdrop_window.add_css_class("neon-quicksettings-window");
        if gtk4_layer_shell::is_supported() {
            backdrop_window.init_layer_shell();
            backdrop_window.set_namespace(Some("neon-quick-settings-backdrop"));
            backdrop_window.set_layer(Layer::Overlay);
            backdrop_window.set_anchor(Edge::Top, true);
            backdrop_window.set_anchor(Edge::Bottom, true);
            backdrop_window.set_anchor(Edge::Left, true);
            backdrop_window.set_anchor(Edge::Right, true);
            backdrop_window.set_exclusive_zone(-1);
            backdrop_window.set_keyboard_mode(KeyboardMode::None);
        }
        let backdrop_box = GtkBox::new(Orientation::Vertical, 0);
        backdrop_box.add_css_class("neon-cc-backdrop");
        backdrop_box.set_hexpand(true);
        backdrop_box.set_vexpand(true);
        backdrop_window.set_child(Some(&backdrop_box));
        backdrop_window.set_visible(false);

        // 2. Tight-fitting Quick Settings surface anchored Top+Right so neon-renderer blurs
        //    its exact rounded rectangle in real time as inline dropdowns expand and collapse.
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Quick Settings")
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class("neon-quicksettings-window");
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-quick-settings"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Top, 38);
            window.set_margin(Edge::Right, 12);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let syncing = Rc::new(Cell::new(false));
        let motion_enabled = Rc::new(Cell::new(true));
        let speed_scale = Rc::new(Cell::new(1.0));
        let wifi_enabled_state = Rc::new(Cell::new(false));
        let bt_powered_state = Rc::new(Cell::new(false));
        let is_light_theme = Rc::new(Cell::new(false));
        let is_open = Rc::new(Cell::new(false));
        let anim_gen = Rc::new(Cell::new(0u64));
        let on_state_listeners: StateChangeListeners = Rc::new(RefCell::new(Vec::new()));
        let active_conn_dd = Rc::new(Cell::new(ActiveConnDropdown::None));
        let wifi_pw_ssid: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let (bg_tx, bg_rx) = mpsc::channel::<DropdownBgEvent>();
        let last_sinks_sig: Rc<RefCell<AudioDeviceSig>> = Rc::new(RefCell::new(Vec::new()));
        let last_sources_sig: Rc<RefCell<AudioDeviceSig>> = Rc::new(RefCell::new(Vec::new()));
        let last_wifi_sig: Rc<RefCell<Option<WifiListSig>>> = Rc::new(RefCell::new(None));
        let last_bt_sig: Rc<RefCell<Option<BtListSig>>> = Rc::new(RefCell::new(None));
        let android_scroll_gen = Rc::new(Cell::new(0u64));

        // Outer solid Settings-style Control Center card (no blur/glass, single unified surface)
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-qs-panel-card");
        card.set_size_request(QS_WIDTH, -1);
        card.set_overflow(Overflow::Hidden);

        let accent_rgb = Rc::new(Cell::new(parse_hex_rgb_f64("#0A84FF")));
        let main_page = GtkBox::new(Orientation::Vertical, 9);
        main_page.add_css_class("neon-qs-page");
        main_page.add_css_class("neon-qs-main-layer");

        // --- Row 0: Compact Header (Short Date left + Battery pill right) ---
        let header_row = GtkBox::new(Orientation::Horizontal, 8);
        header_row.add_css_class("neon-qs-header-row");
        header_row.set_valign(Align::Center);

        let init_header_date = format_date_short();
        let last_header_date = Rc::new(RefCell::new(init_header_date.clone()));
        let header_date_lbl = Label::new(Some(&init_header_date));
        header_date_lbl.add_css_class("neon-qs-header-date");
        header_date_lbl.set_halign(Align::Start);

        let header_spacer = GtkBox::new(Orientation::Horizontal, 0);
        header_spacer.set_hexpand(true);

        let header_battery_box = GtkBox::new(Orientation::Horizontal, 5);
        header_battery_box.add_css_class("neon-qs-status-pill");
        header_battery_box.set_valign(Align::Center);
        let header_battery_icon = QsVectorIcon::new_sized(
            QsIconKind::Battery {
                pct: 100,
                charging: false,
            },
            20,
            12,
        );
        let header_battery_lbl = Label::new(Some("100%"));
        header_battery_lbl.add_css_class("neon-qs-status-lbl");
        header_battery_box.append(header_battery_icon.widget());
        header_battery_box.append(&header_battery_lbl);

        let power_menu_btn = new_qs_button();
        power_menu_btn.add_css_class("neon-qs-header-power-btn");
        power_menu_btn.set_size_request(26, 26);
        power_menu_btn.set_valign(Align::Center);
        let power_menu_ic = QsVectorIcon::new(QsIconKind::Power, 14);
        power_menu_btn.set_child(Some(power_menu_ic.widget()));

        header_row.append(&header_date_lbl);
        header_row.append(&header_spacer);
        header_row.append(&header_battery_box);
        header_row.append(&power_menu_btn);
        main_page.append(&header_row);

        // --- Row 1: 2×1 Large Split Wi-Fi & Bluetooth Pills + Inline Dropdown Drawer ---
        let conn_section = GtkBox::new(Orientation::Vertical, 0);

        let conn_row = GtkBox::new(Orientation::Horizontal, 8);
        conn_row.set_homogeneous(true);
        conn_row.set_hexpand(true);

        let (wifi_pill, wifi_icon, wifi_main_btn, wifi_sub, wifi_arrow_btn, wifi_arrow_icon) =
            build_split_connectivity_pill(QsIconKind::Wifi { strength: 100 }, "Wi-Fi", "Checking…");
        wifi_pill.add_css_class("qs-accent-blue");
        {
            let sys_tx_w = sys_tx.clone();
            let wifi_state = Rc::clone(&wifi_enabled_state);
            wifi_main_btn.connect_clicked(move |_| {
                sys_tx_w.send(SystemAction::SetWifiEnabled(!wifi_state.get()));
            });
        }

        let (bt_pill, bt_icon, bt_main_btn, bt_sub, bt_arrow_btn, bt_arrow_icon) =
            build_split_connectivity_pill(QsIconKind::Bluetooth, "Bluetooth", "Checking…");
        bt_pill.add_css_class("qs-accent-blue");
        {
            let sys_tx_b = sys_tx.clone();
            let bt_state = Rc::clone(&bt_powered_state);
            bt_main_btn.connect_clicked(move |_| {
                sys_tx_b.send(SystemAction::SetBluetoothPowered(!bt_state.get()));
            });
        }

        conn_row.append(&wifi_pill);
        conn_row.append(&bt_pill);
        conn_section.append(&conn_row);

        // Inline Material 3 Expressive Dropdown Drawer expanding smoothly right inside Control Center
        let conn_dd_revealer = Revealer::new();
        conn_dd_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        conn_dd_revealer.set_transition_duration(230);
        conn_dd_revealer.set_reveal_child(false);

        let conn_dd_wrap = GtkBox::new(Orientation::Vertical, 0);
        conn_dd_wrap.set_margin_top(8);

        let conn_dd_card = GtkBox::new(Orientation::Vertical, 0);
        conn_dd_card.add_css_class("neon-qs-dd-drawer");

        let conn_dd_stack = Stack::new();
        conn_dd_stack.set_hhomogeneous(true);
        conn_dd_stack.set_vhomogeneous(false);
        conn_dd_stack.set_transition_type(StackTransitionType::Crossfade);
        conn_dd_stack.set_transition_duration(150);

        // --- Inline Wi-Fi Dropdown Body ---
        let wifi_dd_body = GtkBox::new(Orientation::Vertical, 6);
        let (
            wifi_dd_head,
            wifi_dd_head_icon,
            wifi_rescan_btn,
            wifi_rescan_icon,
            wifi_dd_switch,
            wifi_dd_status,
        ) = build_inline_dd_header(
            QsIconKind::Wifi { strength: 100 },
            "Wi-Fi",
            "Scanning nearby networks…",
        );
        wifi_dd_body.append(&wifi_dd_head);

        let wifi_pw_revealer = Revealer::new();
        wifi_pw_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        wifi_pw_revealer.set_transition_duration(190);
        wifi_pw_revealer.set_reveal_child(false);

        let wifi_pw_box = GtkBox::new(Orientation::Horizontal, 6);
        wifi_pw_box.add_css_class("neon-qs-pw-bar");
        let wifi_pw_entry = PasswordEntry::new();
        wifi_pw_entry.add_css_class("neon-qs-pw-entry");
        wifi_pw_entry.set_hexpand(true);
        wifi_pw_entry.set_show_peek_icon(true);
        wifi_pw_entry.set_placeholder_text(Some("Wi-Fi Password"));
        let wifi_pw_connect_btn = new_qs_label_button("Connect");
        wifi_pw_connect_btn.add_css_class("neon-qs-pw-connect-btn");
        wifi_pw_box.append(&wifi_pw_entry);
        wifi_pw_box.append(&wifi_pw_connect_btn);
        wifi_pw_revealer.set_child(Some(&wifi_pw_box));
        wifi_dd_body.append(&wifi_pw_revealer);

        let wifi_list_wrap = GtkBox::new(Orientation::Vertical, 0);
        wifi_list_wrap.add_css_class("neon-qs-dd-list-wrap");
        let wifi_scroller = ScrolledWindow::builder()
            .min_content_height(132)
            .max_content_height(200)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        wifi_scroller.add_css_class("neon-qs-dd-scroller");
        let wifi_dd_list = GtkBox::new(Orientation::Vertical, 4);
        wifi_scroller.set_child(Some(&wifi_dd_list));
        wifi_list_wrap.append(&wifi_scroller);
        wifi_dd_body.append(&wifi_list_wrap);

        // --- Inline Bluetooth Dropdown Body ---
        let bt_dd_body = GtkBox::new(Orientation::Vertical, 6);
        let (
            bt_dd_head,
            bt_dd_head_icon,
            bt_rescan_btn,
            bt_rescan_icon,
            bt_dd_switch,
            bt_dd_status,
        ) = build_inline_dd_header(QsIconKind::Bluetooth, "Bluetooth", "Loading devices…");
        bt_dd_body.append(&bt_dd_head);

        let bt_list_wrap = GtkBox::new(Orientation::Vertical, 0);
        bt_list_wrap.add_css_class("neon-qs-dd-list-wrap");
        let bt_scroller = ScrolledWindow::builder()
            .min_content_height(132)
            .max_content_height(200)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        bt_scroller.add_css_class("neon-qs-dd-scroller");
        let bt_dd_list = GtkBox::new(Orientation::Vertical, 4);
        bt_scroller.set_child(Some(&bt_dd_list));
        bt_list_wrap.append(&bt_scroller);
        bt_dd_body.append(&bt_list_wrap);

        // --- Origin-Morph Audio Output / Microphone Popup Body ---
        let audio_dd_body = GtkBox::new(Orientation::Vertical, 6);
        let (
            audio_dd_head,
            audio_popup_head_icon,
            audio_popup_title,
            audio_popup_status,
            audio_rescan_btn,
            audio_rescan_icon,
            audio_popup_mute_btn,
            audio_popup_mute_icon,
        ) = build_audio_popup_header(
            QsIconKind::AudioOutput,
            "Audio Output",
            "Loading devices…",
        );
        audio_dd_body.append(&audio_dd_head);

        let audio_tab_bar = ExpressivePillBar::new(
            "neon-qs-seg-track",
            "neon-qs-seg-btn-flat",
            &["Output", "Input"],
            0,
            PillBarStyle::Accent,
            Rc::clone(&is_light_theme),
            Rc::clone(&accent_rgb),
            Rc::clone(&motion_enabled),
            Rc::clone(&speed_scale),
        );
        audio_tab_bar.widget().add_css_class("neon-qs-popup-seg");
        audio_dd_body.append(audio_tab_bar.widget());

        let audio_out_list_wrap = GtkBox::new(Orientation::Vertical, 0);
        audio_out_list_wrap.add_css_class("neon-qs-dd-list-wrap");
        let audio_out_scroller = ScrolledWindow::builder()
            .min_content_height(132)
            .max_content_height(200)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        audio_out_scroller.add_css_class("neon-qs-dd-scroller");
        let audio_popup_out_list = GtkBox::new(Orientation::Vertical, 4);
        audio_out_scroller.set_child(Some(&audio_popup_out_list));
        audio_out_list_wrap.append(&audio_out_scroller);

        let audio_in_page = GtkBox::new(Orientation::Vertical, 6);
        let audio_in_list_wrap = GtkBox::new(Orientation::Vertical, 0);
        audio_in_list_wrap.add_css_class("neon-qs-dd-list-wrap");
        let audio_in_scroller = ScrolledWindow::builder()
            .min_content_height(88)
            .max_content_height(148)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        audio_in_scroller.add_css_class("neon-qs-dd-scroller");
        let audio_popup_in_list = GtkBox::new(Orientation::Vertical, 4);
        audio_in_scroller.set_child(Some(&audio_popup_in_list));
        audio_in_list_wrap.append(&audio_in_scroller);

        let mic_divider = Separator::new(Orientation::Horizontal);
        mic_divider.add_css_class("neon-cc-slider-divider");

        let mic_card = GtkBox::new(Orientation::Vertical, 4);
        let mic_head = GtkBox::new(Orientation::Horizontal, 6);
        mic_head.set_valign(Align::Center);
        let mic_gain_title = Label::new(Some("Mic gain"));
        mic_gain_title.add_css_class("neon-qs-popup-mic-label");
        mic_gain_title.set_halign(Align::Start);
        let mic_head_spacer = GtkBox::new(Orientation::Horizontal, 0);
        mic_head_spacer.set_hexpand(true);
        let mic_pct_label = Label::new(Some("100%"));
        mic_pct_label.add_css_class("neon-qs-popup-mic-val");
        mic_head.append(&mic_gain_title);
        mic_head.append(&mic_head_spacer);
        mic_head.append(&mic_pct_label);

        let mic_row = GtkBox::new(Orientation::Horizontal, 8);
        mic_row.set_valign(Align::Center);
        let mic_mute_icon = QsVectorIcon::new(QsIconKind::Mic, 16);
        let mic_mute_btn = new_qs_button();
        mic_mute_btn.add_css_class("neon-cc-inline-icon-btn");
        mic_mute_btn.set_size_request(26, 26);
        mic_mute_btn.set_halign(Align::Center);
        mic_mute_btn.set_valign(Align::Center);
        mic_mute_btn.set_child(Some(mic_mute_icon.widget()));
        {
            let sys_tx_mm = sys_tx.clone();
            mic_mute_btn.connect_clicked(move |_| {
                sys_tx_mm.send(SystemAction::ToggleSourceMute);
            });
        }

        let audio_popup_is_input = Rc::new(Cell::new(false));
        let audio_out_count = Rc::new(Cell::new(0usize));
        let audio_in_count = Rc::new(Cell::new(0usize));
        let audio_out_meta = Rc::new(Cell::new((70u32, false, true)));
        let audio_in_meta = Rc::new(Cell::new((100u32, false, true)));
        let last_popup_sinks_sig: Rc<RefCell<Option<(AudioDeviceSig, u32, bool)>>> =
            Rc::new(RefCell::new(None));
        let last_popup_sources_sig: Rc<RefCell<Option<(AudioDeviceSig, bool)>>> =
            Rc::new(RefCell::new(None));

        let mic_scale = Scale::with_range(Orientation::Horizontal, 0.0, 150.0, 2.0);
        mic_scale.add_css_class("neon-cc-slider");
        mic_scale.set_draw_value(false);
        mic_scale.set_hexpand(true);
        mic_scale.set_valign(Align::Center);
        mic_scale.set_value(100.0);
        {
            let sys_tx_mv = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = mic_pct_label.clone();
            let in_meta_c = Rc::clone(&audio_in_meta);
            let in_cnt_c = Rc::clone(&audio_in_count);
            let is_in_c = Rc::clone(&audio_popup_is_input);
            let status_lbl = audio_popup_status.clone();
            mic_scale.connect_value_changed(move |s| {
                let pct_u = s.value().round().clamp(0.0, 150.0) as u32;
                pct_lbl.set_text(&format!("{pct_u}%"));
                if syncing_c.get() {
                    return;
                }
                let (_, muted, avail) = in_meta_c.get();
                in_meta_c.set((pct_u, muted, avail));
                if is_in_c.get() {
                    status_lbl.set_text(&format_audio_popup_status(
                        avail,
                        in_cnt_c.get(),
                        pct_u,
                        muted,
                        false,
                    ));
                }
                let vol = (s.value() as f32) / 100.0;
                sys_tx_mv.send(SystemAction::SetSourceVolume(vol));
            });
        }

        mic_row.append(&mic_mute_btn);
        mic_row.append(&mic_scale);
        mic_card.append(&mic_head);
        mic_card.append(&mic_row);

        audio_in_page.append(&audio_in_list_wrap);
        audio_in_page.append(&mic_divider);
        audio_in_page.append(&mic_card);

        let init_audio_h = 204;
        audio_out_list_wrap.set_size_request(AUDIO_POPUP_INNER_WIDTH, init_audio_h);
        audio_in_page.set_size_request(AUDIO_POPUP_INNER_WIDTH, init_audio_h);
        audio_in_page.set_visible(false);

        let audio_swipe_spacer = GtkBox::new(Orientation::Vertical, 0);
        audio_swipe_spacer.set_size_request(AUDIO_POPUP_INNER_WIDTH, init_audio_h);

        let audio_swipe_fixed = Fixed::new();
        audio_swipe_fixed.set_hexpand(true);
        audio_swipe_fixed.set_vexpand(true);
        audio_swipe_fixed.set_overflow(Overflow::Hidden);
        let init_audio_stride = f64::from(AUDIO_POPUP_INNER_WIDTH) + SWIPE_GAP;
        audio_swipe_fixed.put(&audio_out_list_wrap, 0.0, 0.0);
        audio_swipe_fixed.put(&audio_in_page, init_audio_stride, 0.0);

        let audio_swipe_clip = Overlay::new();
        audio_swipe_clip.add_css_class("neon-qs-swipe-clip");
        audio_swipe_clip.set_overflow(Overflow::Hidden);
        audio_swipe_clip.set_child(Some(&audio_swipe_spacer));
        audio_swipe_clip.add_overlay(&audio_swipe_fixed);
        audio_swipe_clip.set_measure_overlay(&audio_swipe_fixed, false);
        audio_dd_body.append(&audio_swipe_clip);

        conn_dd_stack.add_named(&wifi_dd_body, Some("wifi"));
        conn_dd_stack.add_named(&bt_dd_body, Some("bluetooth"));
        conn_dd_stack.add_named(&audio_dd_body, Some("audio"));
        conn_dd_stack.set_visible_child_name("wifi");

        let conn_more_settings_btn = new_qs_label_button("More settings");
        conn_more_settings_btn.add_css_class("neon-qs-more-settings-btn");
        conn_more_settings_btn.set_hexpand(true);
        conn_more_settings_btn.set_margin_top(8);

        conn_dd_card.append(&conn_dd_stack);
        conn_dd_card.append(&conn_more_settings_btn);
        conn_dd_revealer.set_child(Some(&conn_dd_wrap));

        // Centered origin-morph popup overlay over `main_page` (matching HyperOS/OriginOS recording)
        let conn_popup_layer = GtkBox::new(Orientation::Vertical, 0);
        conn_popup_layer.add_css_class("neon-qs-popup-scrim");
        conn_popup_layer.set_hexpand(true);
        conn_popup_layer.set_vexpand(true);
        conn_popup_layer.set_visible(false);

        let conn_popup_card = GtkBox::new(Orientation::Vertical, 0);
        conn_popup_card.add_css_class("neon-qs-popup-card");
        conn_popup_card.set_valign(Align::Center);
        conn_popup_card.set_halign(Align::Fill);
        conn_popup_card.set_vexpand(true);
        conn_popup_card.set_margin_start(4);
        conn_popup_card.set_margin_end(4);

        let macos_conn_popup_slot = GtkBox::new(Orientation::Vertical, 0);
        macos_conn_popup_slot.append(&conn_dd_card);
        conn_popup_card.append(&macos_conn_popup_slot);
        conn_popup_layer.append(&conn_popup_card);

        let last_popup_origin = Rc::new(Cell::new(ActiveConnDropdown::Wifi));
        let conn_popup_gen = Rc::new(Cell::new(0u64));

        main_page.append(&conn_section);

        // --- Row 2: Hero Bento Row (Exact 50/50 split: Media Card left + 3 Vertical Pill Sliders right) ---
        let hero_row = GtkBox::new(Orientation::Horizontal, 8);
        hero_row.set_homogeneous(true);
        hero_row.set_hexpand(true);
        hero_row.set_size_request(-1, QS_HERO_ROW_HEIGHT);

        let media_card = GtkBox::new(Orientation::Vertical, 6);
        media_card.add_css_class("neon-qs-media-card");
        media_card.set_size_request(QS_MEDIA_CARD_WIDTH, QS_HERO_ROW_HEIGHT);
        media_card.set_hexpand(true);
        media_card.set_vexpand(false);

        let media_top = GtkBox::new(Orientation::Horizontal, 6);
        media_top.set_valign(Align::Start);

        let media_art_path: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let media_art_pixbuf: Rc<RefCell<Option<gdk_pixbuf::Pixbuf>>> = Rc::new(RefCell::new(None));
        let media_art_area = DrawingArea::new();
        media_art_area.set_content_width(38);
        media_art_area.set_content_height(38);
        media_art_area.set_size_request(38, 38);
        media_art_area.set_hexpand(false);
        media_art_area.set_vexpand(false);
        {
            let pb_rc = Rc::clone(&media_art_pixbuf);
            let light_rc = Rc::clone(&is_light_theme);
            media_art_area.set_draw_func(move |area, cr, w, h| {
                let scale = area.scale_factor().max(1);
                draw_album_art_surface(
                    cr,
                    w as f64,
                    h as f64,
                    scale,
                    pb_rc.borrow().as_ref(),
                    light_rc.get(),
                );
            });
        }

        let media_top_spacer = GtkBox::new(Orientation::Horizontal, 0);
        media_top_spacer.set_hexpand(true);

        let media_output_btn = new_qs_button();
        media_output_btn.add_css_class("neon-qs-media-output-btn");
        media_output_btn.set_size_request(26, 26);
        media_output_btn.set_halign(Align::End);
        media_output_btn.set_valign(Align::Start);
        let media_output_icon = QsVectorIcon::new(QsIconKind::AudioOutput, 17);
        media_output_btn.set_child(Some(media_output_icon.widget()));

        media_top.append(&media_art_area);
        media_top.append(&media_top_spacer);
        media_top.append(&media_output_btn);

        let media_meta = GtkBox::new(Orientation::Vertical, 1);
        media_meta.set_vexpand(true);
        media_meta.set_valign(Align::Center);

        let media_title_lbl = Label::new(Some("Not Playing"));
        media_title_lbl.add_css_class("neon-qs-media-title");
        media_title_lbl.set_halign(Align::Start);
        media_title_lbl.set_xalign(0.0);
        media_title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        media_title_lbl.set_max_width_chars(10);

        let media_sub_lbl = Label::new(Some("No active media"));
        media_sub_lbl.add_css_class("neon-qs-media-sub");
        media_sub_lbl.set_halign(Align::Start);
        media_sub_lbl.set_xalign(0.0);
        media_sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        media_sub_lbl.set_max_width_chars(12);

        media_meta.append(&media_title_lbl);
        media_meta.append(&media_sub_lbl);

        let media_controls = GtkBox::new(Orientation::Horizontal, 2);
        media_controls.set_homogeneous(true);
        media_controls.set_valign(Align::End);

        let media_bus_name: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        let media_prev_btn = new_qs_button();
        media_prev_btn.add_css_class("neon-qs-media-ctrl-btn");
        media_prev_btn.set_sensitive(false);
        let media_prev_icon = QsVectorIcon::new(QsIconKind::SeekBack, 18);
        media_prev_btn.set_child(Some(media_prev_icon.widget()));

        let media_play_btn = new_qs_button();
        media_play_btn.add_css_class("neon-qs-media-ctrl-btn");
        media_play_btn.add_css_class("play-pause");
        media_play_btn.set_sensitive(false);
        let media_play_icon = QsVectorIcon::new(QsIconKind::Play, 20);
        media_play_btn.set_child(Some(media_play_icon.widget()));

        let media_next_btn = new_qs_button();
        media_next_btn.add_css_class("neon-qs-media-ctrl-btn");
        media_next_btn.set_sensitive(false);
        let media_next_icon = QsVectorIcon::new(QsIconKind::SeekForward, 18);
        media_next_btn.set_child(Some(media_next_icon.widget()));

        for (btn, method) in [
            (&media_prev_btn, "Previous"),
            (&media_play_btn, "PlayPause"),
            (&media_next_btn, "Next"),
        ] {
            let tx = sys_tx.clone();
            let bus = Rc::clone(&media_bus_name);
            let method = method.to_string();
            btn.connect_clicked(move |_| {
                tx.send(SystemAction::MediaCommand {
                    bus_name: bus.borrow().clone(),
                    method: method.clone(),
                });
            });
        }

        media_controls.append(&media_prev_btn);
        media_controls.append(&media_play_btn);
        media_controls.append(&media_next_btn);

        media_card.append(&media_top);
        media_card.append(&media_meta);
        media_card.append(&media_controls);

        // Right side: Two vertical fill-pill sliders (Display Brightness + Output Volume 0..150%)
        let initial_brightness = read_backlight_percent();
        let brightness_scale = Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
        brightness_scale.set_value(f64::from(initial_brightness.unwrap_or(100)));
        let brightness_pct_label =
            Label::new(Some(&format!("{}%", initial_brightness.unwrap_or(100))));

        let brightness_pill = VerticalPillSlider::new(
            QS_SLIDER_PILL_WIDTH,
            QS_HERO_ROW_HEIGHT,
            5.0,
            100.0,
            f64::from(initial_brightness.unwrap_or(100)),
            QsIconKind::SunHigh,
            accent_rgb.get(),
            None,
        );
        brightness_pill.widget().set_hexpand(true);
        brightness_pill
            .widget()
            .set_visible(initial_brightness.is_some());

        let volume_scale = Scale::with_range(Orientation::Horizontal, 0.0, 150.0, 1.0);
        let last_vol_edit: Rc<Cell<Option<(std::time::Instant, f64)>>> = Rc::new(Cell::new(None));
        let vol_sync_peer: Rc<RefCell<Option<(Scale, Label)>>> = Rc::new(RefCell::new(None));
        volume_scale.set_value(70.0);
        let vol_pct_label = Label::new(Some("70%"));
        vol_pct_label.add_css_class("neon-cc-sub");

        let volume_pill = VerticalPillSlider::new(
            QS_SLIDER_PILL_WIDTH,
            QS_HERO_ROW_HEIGHT,
            0.0,
            150.0,
            70.0,
            QsIconKind::SpeakerHigh,
            accent_rgb.get(),
            {
                let sys_tx_m = sys_tx.clone();
                Some(Box::new(move || {
                    sys_tx_m.send(SystemAction::ToggleSinkMute);
                }))
            },
        );
        volume_pill.widget().set_hexpand(true);

        // Wire Brightness pill -> SystemAction + hidden brightness_scale/pct sync
        {
            let sys_tx_br = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let br_scale = brightness_scale.clone();
            let br_lbl = brightness_pct_label.clone();
            brightness_pill.connect_changed(move |val| {
                let pct = val.round().clamp(5.0, 100.0) as u32;
                br_lbl.set_text(&format!("{pct}%"));
                if syncing_c.get() {
                    return;
                }
                syncing_c.set(true);
                br_scale.set_value(f64::from(pct));
                syncing_c.set(false);
                sys_tx_br.send(SystemAction::SetBrightness(pct));
            });
        }
        {
            let sys_tx_br = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let br_lbl = brightness_pct_label.clone();
            let br_pill = brightness_pill.clone();
            brightness_scale.connect_value_changed(move |s| {
                let pct = s.value().round() as u32;
                br_lbl.set_text(&format!("{pct}%"));
                if syncing_c.get() {
                    return;
                }
                br_pill.set_value(f64::from(pct));
                sys_tx_br.send(SystemAction::SetBrightness(pct));
            });
        }

        // Wire Volume pill -> SystemAction + last_vol_edit guard + volume_scale/Android sync
        {
            let sys_tx_v = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let edit_c = Rc::clone(&last_vol_edit);
            let vol_lbl = vol_pct_label.clone();
            let v_scale = volume_scale.clone();
            let v_pill = volume_pill.clone();
            let peer_rc = Rc::clone(&vol_sync_peer);
            volume_pill.connect_changed(move |val| {
                let pct = val.round().clamp(0.0, 150.0);
                let pct_u = pct as u32;
                let pct_text = format!("{pct_u}%");
                vol_lbl.set_text(&pct_text);
                if syncing_c.get() {
                    return;
                }
                v_pill.set_muted(false);
                v_pill.set_icon(if pct_u == 0 {
                    QsIconKind::SpeakerMuted
                } else if pct_u >= 35 {
                    QsIconKind::SpeakerHigh
                } else {
                    QsIconKind::SpeakerLow
                });
                edit_c.set(Some((std::time::Instant::now(), pct)));
                syncing_c.set(true);
                v_scale.set_value(pct);
                if let Some((ref peer_scale, ref peer_lbl)) = *peer_rc.borrow() {
                    peer_scale.set_value(pct);
                    peer_lbl.set_text(&pct_text);
                }
                syncing_c.set(false);
                sys_tx_v.send(SystemAction::SetSinkVolume((pct / 100.0) as f32));
            });
        }
        {
            let sys_tx_v = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = vol_pct_label.clone();
            bind_qs_volume_scale(
                &volume_scale,
                &pct_lbl,
                Some(Rc::clone(&vol_sync_peer)),
                &syncing_c,
                &last_vol_edit,
                &sys_tx_v,
            );
            let v_pill = volume_pill.clone();
            let sync_v = Rc::clone(&syncing);
            volume_scale.connect_value_changed(move |s| {
                if sync_v.get() {
                    return;
                }
                v_pill.set_value(s.value());
            });
        }

        let mic_sync_peer: Rc<RefCell<Option<(Scale, Label)>>> = Rc::new(RefCell::new(None));
        let mic_pill = VerticalPillSlider::new(
            QS_SLIDER_PILL_WIDTH,
            QS_HERO_ROW_HEIGHT,
            0.0,
            150.0,
            100.0,
            QsIconKind::Mic,
            accent_rgb.get(),
            {
                let sys_tx_mm = sys_tx.clone();
                Some(Box::new(move || {
                    sys_tx_mm.send(SystemAction::ToggleSourceMute);
                }))
            },
        );
        mic_pill.widget().set_hexpand(true);

        {
            let sys_tx_mv = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let m_scale = mic_scale.clone();
            let m_lbl = mic_pct_label.clone();
            let m_pill = mic_pill.clone();
            let peer_rc = Rc::clone(&mic_sync_peer);
            let in_meta_c = Rc::clone(&audio_in_meta);
            let in_cnt_c = Rc::clone(&audio_in_count);
            let is_in_c = Rc::clone(&audio_popup_is_input);
            let status_lbl = audio_popup_status.clone();
            mic_pill.connect_changed(move |val| {
                let pct = val.round().clamp(0.0, 150.0);
                let pct_u = pct as u32;
                let pct_text = format!("{pct_u}%");
                m_lbl.set_text(&pct_text);
                if syncing_c.get() {
                    return;
                }
                m_pill.set_muted(false);
                m_pill.set_icon(if pct_u == 0 {
                    QsIconKind::MicMuted
                } else {
                    QsIconKind::Mic
                });
                let (_, _, avail) = in_meta_c.get();
                in_meta_c.set((pct_u, false, avail));
                if is_in_c.get() {
                    status_lbl.set_text(&format_audio_popup_status(
                        avail,
                        in_cnt_c.get(),
                        pct_u,
                        false,
                        false,
                    ));
                }
                syncing_c.set(true);
                m_scale.set_value(pct);
                if let Some((ref peer_scale, ref peer_lbl)) = *peer_rc.borrow() {
                    peer_scale.set_value(pct);
                    peer_lbl.set_text(&pct_text);
                }
                syncing_c.set(false);
                sys_tx_mv.send(SystemAction::SetSourceVolume((pct / 100.0) as f32));
            });
        }
        {
            let m_pill = mic_pill.clone();
            let sync_m = Rc::clone(&syncing);
            mic_scale.connect_value_changed(move |s| {
                if sync_m.get() {
                    return;
                }
                m_pill.set_value(s.value());
            });
        }

        let sliders_pair = GtkBox::new(Orientation::Horizontal, QS_SLIDER_PAIR_SPACING);
        sliders_pair.set_homogeneous(true);
        sliders_pair.set_hexpand(true);
        sliders_pair.append(brightness_pill.widget());
        sliders_pair.append(volume_pill.widget());
        sliders_pair.append(mic_pill.widget());

        hero_row.append(&media_card);
        hero_row.append(&sliders_pair);
        main_page.append(&hero_row);

        // Android inline Output / Input device list revealers (macOS uses the centered origin-morph popup)
        let out_dev_revealer = Revealer::new();
        out_dev_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        out_dev_revealer.set_transition_duration(220);
        out_dev_revealer.set_reveal_child(false);
        let out_dev_wrap = GtkBox::new(Orientation::Vertical, 0);
        out_dev_wrap.set_margin_top(2);
        let out_dev_list = GtkBox::new(Orientation::Vertical, 3);
        out_dev_list.add_css_class("neon-qs-device-list");
        out_dev_wrap.append(&out_dev_list);
        out_dev_revealer.set_child(Some(&out_dev_wrap));

        let in_dev_revealer = Revealer::new();
        in_dev_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        in_dev_revealer.set_transition_duration(220);
        in_dev_revealer.set_reveal_child(false);
        let in_dev_wrap = GtkBox::new(Orientation::Vertical, 0);
        in_dev_wrap.set_margin_top(2);
        let in_dev_list = GtkBox::new(Orientation::Vertical, 3);
        in_dev_list.add_css_class("neon-qs-device-list");
        in_dev_wrap.append(&in_dev_list);
        in_dev_revealer.set_child(Some(&in_dev_wrap));

        // --- Row 3, 4 & 5: Screenshot-matched Labeled Quick-Toggle Grid (names stay visible) ---
        let toggles_grid_box = GtkBox::new(Orientation::Vertical, 8);
        toggles_grid_box.add_css_class("neon-qs-circles-grid");

        let toggles_row_1 = GtkBox::new(Orientation::Horizontal, 8);
        toggles_row_1.set_homogeneous(true);
        toggles_row_1.set_hexpand(true);

        let row3_left = GtkBox::new(Orientation::Horizontal, 8);
        row3_left.set_homogeneous(true);
        row3_left.set_hexpand(true);

        let toggles_row_2 = GtkBox::new(Orientation::Horizontal, 8);
        toggles_row_2.set_homogeneous(true);
        toggles_row_2.set_hexpand(true);

        let toggles_row_3 = GtkBox::new(Orientation::Horizontal, 8);
        toggles_row_3.set_homogeneous(true);
        toggles_row_3.set_hexpand(true);

        let auto_tiling_enabled = Rc::new(Cell::new(false));
        let tiling_layout_name = Rc::new(RefCell::new("dwindle".to_string()));
        let hotspot_active_state = Rc::new(Cell::new(false));
        let pre_airplane_radios = Rc::new(Cell::new((true, false)));
        let active_power_profile = Rc::new(RefCell::new("balanced".to_string()));

        // Row 3: Airplane + Hotspot (left 2 circles) + Focus / DND wide pill (right 2x1)
        let (airplane_cell, airplane_btn, _) = build_labeled_circle_tile(
            QsIconKind::Airplane,
            "Airplane",
            "Toggle Airplane Mode (Wi-Fi & Bluetooth)",
            "qs-accent-amber",
        );

        let (hotspot_cell, hotspot_btn, _) = build_labeled_circle_tile(
            QsIconKind::Hotspot,
            "Hotspot",
            "Start / Stop Wi-Fi Hotspot",
            "qs-accent-green",
        );

        let (dnd_btn, dnd_icon, dnd_sub) = build_focus_pill();

        // Row 4: Dark Mode (half-circle), Record (concentric dot), Displays (overlapping frames), Low Power (battery)
        let (dark_mode_cell, dark_mode_btn, _) = build_labeled_circle_tile(
            QsIconKind::DarkModeHalf,
            "Dark",
            "Toggle Dark / Light Theme",
            "qs-accent-indigo",
        );
        dark_mode_btn.add_css_class("active");

        let (shot_cell, shot_btn, _) = build_labeled_circle_tile(
            QsIconKind::ScreenRecord,
            "Record",
            "Screenshot & Screen Record",
            "qs-accent-red",
        );

        let (displays_cell, displays_btn, _) = build_labeled_circle_tile(
            QsIconKind::Displays,
            "Displays",
            "Open Displays & Mirroring Settings",
            "qs-accent-blue",
        );

        let (low_power_cell, low_power_btn, _) = build_labeled_circle_tile(
            QsIconKind::BatteryLowPower,
            "Low Power",
            "Toggle Battery Saver Mode",
            "qs-accent-amber",
        );

        // Row 5: Existing NEON DE toggles (Auto-Tiling, Layout, Mic Mute, Settings)
        let (tiling_cell, tiling_btn, _) = build_labeled_circle_tile(
            QsIconKind::Tiling,
            "Tiling",
            "Toggle Auto-Tiling (Super+T)",
            "qs-accent-blue",
        );

        let (tiling_layout_cell, tiling_layout_btn, tiling_layout_icon) =
            build_labeled_circle_tile(
                QsIconKind::LayoutDwindle,
                "Layout",
                "Switch Tiling Layout (Dwindle ↔ Master–Stack)",
                "qs-accent-blue",
            );

        let (mic_toggle_cell, mic_toggle_btn, mic_toggle_icon) = build_labeled_circle_tile(
            QsIconKind::Mic,
            "Mic",
            "Mute / Unmute Microphone",
            "qs-accent-blue",
        );

        let (settings_cell, settings_btn, _) = build_labeled_circle_tile(
            QsIconKind::SettingsGear,
            "Settings",
            "Open NEON Settings",
            "qs-accent-blue",
        );

        {
            let sys_tx_a = sys_tx.clone();
            let wifi_st = Rc::clone(&wifi_enabled_state);
            let bt_st = Rc::clone(&bt_powered_state);
            let pre_st = Rc::clone(&pre_airplane_radios);
            let air_btn = airplane_btn.clone();
            airplane_btn.connect_clicked(move |_| {
                let wifi_on = wifi_st.get();
                let bt_on = bt_st.get();
                let currently_airplane = !wifi_on && !bt_on;
                if currently_airplane {
                    let (rw, rb) = pre_st.get();
                    let restore_wifi = if !rw && !rb { true } else { rw };
                    air_btn.remove_css_class("active");
                    sys_tx_a.send(SystemAction::SetAirplaneMode {
                        enabled: false,
                        restore_wifi,
                        restore_bt: rb,
                    });
                } else {
                    pre_st.set((wifi_on, bt_on));
                    air_btn.add_css_class("active");
                    sys_tx_a.send(SystemAction::SetAirplaneMode {
                        enabled: true,
                        restore_wifi: false,
                        restore_bt: false,
                    });
                }
            });
        }
        {
            let sys_tx_h = sys_tx.clone();
            let hs_st = Rc::clone(&hotspot_active_state);
            let hs_btn = hotspot_btn.clone();
            hotspot_btn.connect_clicked(move |_| {
                let next = !hs_st.get();
                hs_st.set(next);
                if next {
                    hs_btn.add_css_class("active");
                } else {
                    hs_btn.remove_css_class("active");
                }
                sys_tx_h.send(SystemAction::SetHotspotEnabled(next));
            });
        }
        {
            let ipc_t = ipc.clone();
            let is_light = Rc::clone(&is_light_theme);
            dark_mode_btn.connect_clicked(move |_| {
                let next_theme = if is_light.get() {
                    "neon_dark"
                } else {
                    "neon_light"
                };
                ipc_t.send(IpcRequest::from(neon_ipc::AppearanceUpdate {
                    theme: Some(next_theme.to_string()),
                    ..Default::default()
                }));
            });
        }
        {
            let store_c = Arc::clone(&notif_store);
            let btn_c = dnd_btn.clone();
            let icon_c = dnd_icon.clone();
            let sub_c = dnd_sub.clone();
            dnd_btn.connect_clicked(move |_| {
                let next = !store_c.is_do_not_disturb();
                store_c.set_do_not_disturb(next);
                sync_dnd_focus_ui(&btn_c, &icon_c, &sub_c, next);
            });
        }
        let pm_bar_slot: Rc<RefCell<Option<ExpressivePillBar>>> = Rc::new(RefCell::new(None));
        {
            let sys_tx_lp = sys_tx.clone();
            let prof_c = Rc::clone(&active_power_profile);
            let lp_btn = low_power_btn.clone();
            let pm_slot = Rc::clone(&pm_bar_slot);
            low_power_btn.connect_clicked(move |_| {
                let is_saver = prof_c.borrow().eq_ignore_ascii_case("power-saver");
                let next = if is_saver { "balanced" } else { "power-saver" };
                *prof_c.borrow_mut() = next.to_string();
                if next == "power-saver" {
                    lp_btn.add_css_class("active");
                } else {
                    lp_btn.remove_css_class("active");
                }
                if let Some(bar) = pm_slot.borrow().as_ref() {
                    bar.set_active(power_profile_index(next), true);
                }
                sys_tx_lp.send(SystemAction::SetPowerProfile(next.to_string()));
            });
        }
        {
            let ipc_t = ipc.clone();
            let enabled_c = Rc::clone(&auto_tiling_enabled);
            let layout_c = Rc::clone(&tiling_layout_name);
            let btn_c = tiling_btn.clone();
            let lbtn_c = tiling_layout_btn.clone();
            let lico_c = tiling_layout_icon.clone();
            tiling_btn.connect_clicked(move |_| {
                let next = !enabled_c.get();
                enabled_c.set(next);
                sync_tiling_tiles_ui(&btn_c, &lbtn_c, &lico_c, next, &layout_c.borrow());
                ipc_t.send(IpcRequest::UpdateWindowBehavior {
                    focus_follows_mouse: None,
                    snap_gap: None,
                    tiling_gap: None,
                    button_layout: None,
                    auto_tiling: Some(next),
                    tiling_layout: None,
                    auto_snap: None,
                    snap_layouts_bar: None,
                });
            });
        }
        {
            let ipc_t = ipc.clone();
            let enabled_c = Rc::clone(&auto_tiling_enabled);
            let layout_c = Rc::clone(&tiling_layout_name);
            let btn_c = tiling_btn.clone();
            let lbtn_c = tiling_layout_btn.clone();
            let lico_c = tiling_layout_icon.clone();
            tiling_layout_btn.connect_clicked(move |_| {
                let next_layout = if layout_c.borrow().eq_ignore_ascii_case("master_stack") {
                    "dwindle"
                } else {
                    "master_stack"
                };
                *layout_c.borrow_mut() = next_layout.to_string();
                sync_tiling_tiles_ui(&btn_c, &lbtn_c, &lico_c, enabled_c.get(), next_layout);
                ipc_t.send(IpcRequest::UpdateWindowBehavior {
                    focus_follows_mouse: None,
                    snap_gap: None,
                    tiling_gap: None,
                    button_layout: None,
                    auto_tiling: None,
                    tiling_layout: Some(next_layout.to_string()),
                    auto_snap: None,
                    snap_layouts_bar: None,
                });
            });
        }
        {
            let sys_tx_mm = sys_tx.clone();
            mic_toggle_btn.connect_clicked(move |_| {
                sys_tx_mm.send(SystemAction::ToggleSourceMute);
            });
        }

        row3_left.append(&airplane_cell);
        row3_left.append(&hotspot_cell);
        toggles_row_1.append(&row3_left);
        toggles_row_1.append(&dnd_btn);

        toggles_row_2.append(&dark_mode_cell);
        toggles_row_2.append(&shot_cell);
        toggles_row_2.append(&displays_cell);
        toggles_row_2.append(&low_power_cell);

        toggles_row_3.append(&tiling_cell);
        toggles_row_3.append(&tiling_layout_cell);
        toggles_row_3.append(&mic_toggle_cell);
        toggles_row_3.append(&settings_cell);

        toggles_grid_box.append(&toggles_row_1);
        toggles_grid_box.append(&toggles_row_2);
        toggles_grid_box.append(&toggles_row_3);
        main_page.append(&toggles_grid_box);

        // --- Row 5: Solid Settings-style Power Profile Bar with M3 Expressive Sliding Pill ---
        let pm_pill_bar = ExpressivePillBar::new(
            "neon-qs-seg-track",
            "neon-qs-seg-btn-flat",
            &["Power Saver", "Balanced", "Performance"],
            1,
            PillBarStyle::Accent,
            Rc::clone(&is_light_theme),
            Rc::clone(&accent_rgb),
            Rc::clone(&motion_enabled),
            Rc::clone(&speed_scale),
        );
        *pm_bar_slot.borrow_mut() = Some(pm_pill_bar.clone());

        for (idx, profile) in ["power-saver", "balanced", "performance"]
            .into_iter()
            .enumerate()
        {
            let tx = sys_tx.clone();
            let bar = pm_pill_bar.clone();
            let prof_state = Rc::clone(&active_power_profile);
            let lp_btn = low_power_btn.clone();
            let prof = profile.to_string();
            pm_pill_bar.buttons[idx].connect_clicked(move |_| {
                *prof_state.borrow_mut() = prof.clone();
                if prof == "power-saver" {
                    lp_btn.add_css_class("active");
                } else {
                    lp_btn.remove_css_class("active");
                }
                bar.set_active(idx, true);
                tx.send(SystemAction::SetPowerProfile(prof.clone()));
            });
        }
        main_page.append(pm_pill_bar.widget());

        // --- Minimal Notifications Page (paired in horizontal M3 Expressive swipe container) ---
        let notif_page = GtkBox::new(Orientation::Vertical, 10);
        notif_page.set_size_request(QS_INNER_WIDTH, -1);

        let nc_header = GtkBox::new(Orientation::Horizontal, 8);
        nc_header.add_css_class("neon-nc-header");
        nc_header.set_valign(Align::Center);
        nc_header.set_size_request(-1, 40);

        let nc_date_col = GtkBox::new(Orientation::Vertical, 1);
        nc_date_col.set_hexpand(true);
        nc_date_col.set_valign(Align::Center);

        let (nc_wk, nc_md) = format_notif_date_parts();
        let nc_weekday_lbl = Label::new(Some(&nc_wk));
        nc_weekday_lbl.add_css_class("neon-nc-weekday");
        nc_weekday_lbl.set_halign(Align::Start);

        let nc_date_lbl = Label::new(Some(&nc_md));
        nc_date_lbl.add_css_class("neon-nc-date-title");
        nc_date_lbl.set_halign(Align::Start);
        nc_date_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        nc_date_col.append(&nc_weekday_lbl);
        nc_date_col.append(&nc_date_lbl);

        let nc_clear_btn = Button::new();
        nc_clear_btn.set_focus_on_click(false);
        nc_clear_btn.add_css_class("neon-nc-clear-btn");
        nc_clear_btn.set_valign(Align::Center);
        nc_clear_btn.set_size_request(-1, 26);
        let nc_clear_inner = GtkBox::new(Orientation::Horizontal, 5);
        nc_clear_inner.set_halign(Align::Center);
        nc_clear_inner.set_valign(Align::Center);
        let nc_clear_icon = QsVectorIcon::new(QsIconKind::Trash, 14);
        let nc_clear_lbl = Label::new(Some("Clear All"));
        nc_clear_lbl.add_css_class("neon-nc-clear-lbl");
        nc_clear_inner.append(nc_clear_icon.widget());
        nc_clear_inner.append(&nc_clear_lbl);
        nc_clear_btn.set_child(Some(&nc_clear_inner));
        nc_clear_btn.set_visible(false);

        nc_header.append(&nc_date_col);
        nc_header.append(&nc_clear_btn);
        notif_page.append(&nc_header);

        let nc_list_box = GtkBox::new(Orientation::Vertical, 8);
        nc_list_box.add_css_class("neon-nc-list");
        let nc_scroller = ScrolledWindow::builder()
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .build();
        nc_scroller.add_css_class("neon-nc-scroller");
        nc_scroller.set_child(Some(&nc_list_box));
        notif_page.append(&nc_scroller);

        let nc_empty_box = GtkBox::new(Orientation::Vertical, 6);
        nc_empty_box.add_css_class("neon-nc-empty");
        nc_empty_box.set_halign(Align::Center);
        nc_empty_box.set_valign(Align::Center);
        nc_empty_box.set_vexpand(true);
        nc_empty_box.set_hexpand(true);
        let nc_empty_badge = GtkBox::new(Orientation::Horizontal, 0);
        nc_empty_badge.add_css_class("neon-nc-empty-badge");
        nc_empty_badge.set_size_request(44, 44);
        nc_empty_badge.set_halign(Align::Center);
        nc_empty_badge.set_valign(Align::Center);
        let nc_empty_icon = QsVectorIcon::new(QsIconKind::Bell, 20);
        nc_empty_icon.widget().set_hexpand(true);
        nc_empty_icon.widget().set_vexpand(true);
        nc_empty_badge.append(nc_empty_icon.widget());

        let nc_empty_title = Label::new(Some("All Caught Up"));
        nc_empty_title.add_css_class("neon-nc-empty-title");
        let nc_empty_sub = Label::new(Some("No new notifications"));
        nc_empty_sub.add_css_class("neon-nc-empty-sub");
        nc_empty_box.append(&nc_empty_badge);
        nc_empty_box.append(&nc_empty_title);
        nc_empty_box.append(&nc_empty_sub);
        notif_page.append(&nc_empty_box);
        notif_page.set_visible(false);

        // --- Row 6: Pinned Bottom Switcher Pill (Quick Settings <-> Notifications) ---
        let panel_switch_bar = ExpressivePillBar::new(
            "neon-panel-switch-track",
            "neon-panel-switch-btn-flat",
            &["Quick Settings", "Notifications"],
            0,
            PillBarStyle::Elevated,
            Rc::clone(&is_light_theme),
            Rc::clone(&accent_rgb),
            Rc::clone(&motion_enabled),
            Rc::clone(&speed_scale),
        );

        // =========================================================================
        // Android 16 / Material 3 Expressive Quick Settings Shade (`"android"` view)
        // =========================================================================
        let is_android = Rc::new(Cell::new(false));
        let clock_24h = Rc::new(Cell::new(true));

        let android_root = GtkBox::new(Orientation::Vertical, 6);
        android_root.add_css_class("neon-android-qs-page");

        let android_page = GtkBox::new(Orientation::Vertical, 8);

        // 1. Sticky Top Status Header (pinned ABOVE android_scroller so it NEVER scrolls off-screen)
        let android_header = GtkBox::new(Orientation::Horizontal, 8);
        android_header.add_css_class("neon-android-qs-header");
        android_header.set_valign(Align::Center);

        let android_datetime = GtkBox::new(Orientation::Vertical, 0);
        android_datetime.set_hexpand(true);
        android_datetime.set_halign(Align::Start);
        android_datetime.set_valign(Align::Center);

        let init_clock_str = format_time_only(clock_24h.get());
        let init_date_str = format_date_short();
        let last_android_clock = Rc::new(RefCell::new((
            init_clock_str.clone(),
            init_date_str.clone(),
        )));

        let android_clock_lbl = Label::new(Some(&init_clock_str));
        android_clock_lbl.add_css_class("neon-android-qs-clock");
        android_clock_lbl.set_halign(Align::Start);

        let android_date_lbl = Label::new(Some(&init_date_str));
        android_date_lbl.add_css_class("neon-android-qs-date");
        android_date_lbl.set_halign(Align::Start);

        android_datetime.append(&android_clock_lbl);
        android_datetime.append(&android_date_lbl);

        let android_header_actions = GtkBox::new(Orientation::Horizontal, 6);
        android_header_actions.set_valign(Align::Center);

        let android_battery_pill = GtkBox::new(Orientation::Horizontal, 5);
        android_battery_pill.add_css_class("neon-android-qs-battery-pill");
        android_battery_pill.set_valign(Align::Center);
        let android_battery_icon = QsVectorIcon::new_sized(
            QsIconKind::Battery {
                pct: 100,
                charging: false,
            },
            20,
            12,
        );
        let android_battery_lbl = Label::new(Some("100%"));
        android_battery_pill.append(android_battery_icon.widget());
        android_battery_pill.append(&android_battery_lbl);

        // Keep top sticky header uncluttered (Clock/Date + Battery pill); dedicated Settings
        // and Power controls live once in the sticky bottom Android 16 action bar.
        android_header_actions.append(&android_battery_pill);

        android_header.append(&android_datetime);
        android_header.append(&android_header_actions);
        android_root.append(&android_header);

        // 2. Expressive Thick Pill Brightness Slider
        let android_brightness_card = GtkBox::new(Orientation::Vertical, 0);
        android_brightness_card.add_css_class("neon-android-qs-slider-card");
        android_brightness_card.set_visible(initial_brightness.is_some());

        let android_bright_wrap = GtkBox::new(Orientation::Horizontal, 10);
        android_bright_wrap.add_css_class("neon-android-qs-slider-wrap");
        android_bright_wrap.set_valign(Align::Center);

        let android_sun_icon = QsVectorIcon::new(QsIconKind::SunHigh, 18);
        android_sun_icon.add_css_class("neon-android-qs-slider-icon");

        let android_brightness_scale = Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
        android_brightness_scale.add_css_class("neon-android-slider");
        android_brightness_scale.set_draw_value(false);
        android_brightness_scale.set_hexpand(true);
        android_brightness_scale.set_valign(Align::Center);
        android_brightness_scale.set_value(f64::from(initial_brightness.unwrap_or(100)));

        let android_brightness_pct =
            Label::new(Some(&format!("{}%", initial_brightness.unwrap_or(100))));
        android_brightness_pct.add_css_class("neon-android-qs-slider-pct");
        android_brightness_pct.set_width_chars(4);
        android_brightness_pct.set_xalign(1.0);
        {
            let sys_tx_br = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = android_brightness_pct.clone();
            let mac_pct_lbl = brightness_pct_label.clone();
            let mac_scale = brightness_scale.clone();
            android_brightness_scale.connect_value_changed(move |s| {
                let pct = s.value().round() as u32;
                pct_lbl.set_text(&format!("{pct}%"));
                if syncing_c.get() {
                    return;
                }
                syncing_c.set(true);
                mac_scale.set_value(f64::from(pct));
                mac_pct_lbl.set_text(&format!("{pct}%"));
                syncing_c.set(false);
                sys_tx_br.send(SystemAction::SetBrightness(pct));
            });
        }

        android_bright_wrap.append(android_sun_icon.widget());
        android_bright_wrap.append(&android_brightness_scale);
        android_bright_wrap.append(&android_brightness_pct);
        android_brightness_card.append(&android_bright_wrap);
        android_page.append(&android_brightness_card);

        // 3. 2-Column Material 3 Expressive Tile Grid (morphing 28px pill <-> 16px squircle)
        let android_grid = GtkBox::new(Orientation::Vertical, 6);
        android_grid.add_css_class("neon-android-qs-grid");

        // Row 1: Split Wi-Fi & Bluetooth tiles + inline M3 Expressive dropdown slot directly below
        let android_conn_section = GtkBox::new(Orientation::Vertical, 0);
        let android_row1 = GtkBox::new(Orientation::Horizontal, 8);
        android_row1.set_homogeneous(true);
        android_row1.set_hexpand(true);

        let (
            android_wifi_tile,
            android_wifi_icon,
            android_wifi_main_btn,
            android_wifi_sub,
            android_wifi_arrow_btn,
            android_wifi_chevron,
        ) = build_android_split_tile(QsIconKind::Wifi { strength: 100 }, "Wi-Fi", "Checking…");
        {
            let sys_tx_w = sys_tx.clone();
            let wifi_state = Rc::clone(&wifi_enabled_state);
            android_wifi_main_btn.connect_clicked(move |_| {
                sys_tx_w.send(SystemAction::SetWifiEnabled(!wifi_state.get()));
            });
        }

        let (
            android_bt_tile,
            android_bt_icon,
            android_bt_main_btn,
            android_bt_sub,
            android_bt_arrow_btn,
            android_bt_chevron,
        ) = build_android_split_tile(QsIconKind::Bluetooth, "Bluetooth", "Checking…");
        {
            let sys_tx_b = sys_tx.clone();
            let bt_state = Rc::clone(&bt_powered_state);
            android_bt_main_btn.connect_clicked(move |_| {
                sys_tx_b.send(SystemAction::SetBluetoothPowered(!bt_state.get()));
            });
        }

        android_row1.append(&android_wifi_tile);
        android_row1.append(&android_bt_tile);
        let android_conn_dd_slot = GtkBox::new(Orientation::Vertical, 0);
        android_conn_section.append(&android_row1);
        android_conn_section.append(&android_conn_dd_slot);
        android_grid.append(&android_conn_section);

        // Row 2: Dark Theme & Auto-Tiling expressive tiles
        let android_row2 = GtkBox::new(Orientation::Horizontal, 8);
        android_row2.set_homogeneous(true);
        android_row2.set_hexpand(true);

        let (android_dark_tile_btn, _, android_dark_sub) =
            build_android_toggle_tile(QsIconKind::Moon, "Dark Theme", "On");
        android_dark_tile_btn.add_css_class("active");
        android_dark_tile_btn.set_tooltip_text(Some("Toggle Dark / Light Theme"));
        {
            let ipc_t = ipc.clone();
            let is_light = Rc::clone(&is_light_theme);
            android_dark_tile_btn.connect_clicked(move |_| {
                let next_theme = if is_light.get() {
                    "neon_dark"
                } else {
                    "neon_light"
                };
                ipc_t.send(IpcRequest::from(neon_ipc::AppearanceUpdate {
                    theme: Some(next_theme.to_string()),
                    ..Default::default()
                }));
            });
        }

        let (android_tiling_tile_btn, _, android_tiling_sub) =
            build_android_toggle_tile(QsIconKind::Tiling, "Auto-Tiling", "Off");
        android_tiling_tile_btn.set_tooltip_text(Some("Toggle Auto-Tiling (Super+T)"));

        android_row2.append(&android_dark_tile_btn);
        android_row2.append(&android_tiling_tile_btn);
        android_grid.append(&android_row2);

        // Row 3: Layout & Screenshot expressive tiles
        let android_row3 = GtkBox::new(Orientation::Horizontal, 8);
        android_row3.set_homogeneous(true);
        android_row3.set_hexpand(true);

        let (android_layout_tile_btn, android_layout_icon, android_layout_sub) =
            build_android_toggle_tile(QsIconKind::LayoutDwindle, "Layout", "Dwindle");
        android_layout_tile_btn
            .set_tooltip_text(Some("Switch Tiling Layout (Dwindle ↔ Master–Stack)"));

        let (android_shot_tile_btn, _, _) =
            build_android_toggle_tile(QsIconKind::Screenshot, "Screenshot", "Capture");
        android_shot_tile_btn.set_tooltip_text(Some("Screenshot & Screen Record"));

        {
            let ipc_t = ipc.clone();
            let enabled_c = Rc::clone(&auto_tiling_enabled);
            let layout_c = Rc::clone(&tiling_layout_name);
            let m_btn = tiling_btn.clone();
            let m_lbtn = tiling_layout_btn.clone();
            let m_lico = tiling_layout_icon.clone();
            let a_tbtn = android_tiling_tile_btn.clone();
            let a_tsub = android_tiling_sub.clone();
            let a_lbtn = android_layout_tile_btn.clone();
            let a_lico = android_layout_icon.clone();
            let a_lsub = android_layout_sub.clone();
            android_tiling_tile_btn.connect_clicked(move |_| {
                let next = !enabled_c.get();
                enabled_c.set(next);
                let cur_layout = layout_c.borrow().clone();
                sync_tiling_tiles_ui(&m_btn, &m_lbtn, &m_lico, next, &cur_layout);
                sync_android_tiling_tiles_ui(
                    &a_tbtn,
                    &a_tsub,
                    &a_lbtn,
                    &a_lico,
                    &a_lsub,
                    next,
                    &cur_layout,
                );
                ipc_t.send(IpcRequest::UpdateWindowBehavior {
                    focus_follows_mouse: None,
                    snap_gap: None,
                    tiling_gap: None,
                    button_layout: None,
                    auto_tiling: Some(next),
                    tiling_layout: None,
                    auto_snap: None,
                    snap_layouts_bar: None,
                });
            });
        }
        {
            let ipc_t = ipc.clone();
            let enabled_c = Rc::clone(&auto_tiling_enabled);
            let layout_c = Rc::clone(&tiling_layout_name);
            let m_btn = tiling_btn.clone();
            let m_lbtn = tiling_layout_btn.clone();
            let m_lico = tiling_layout_icon.clone();
            let a_tbtn = android_tiling_tile_btn.clone();
            let a_tsub = android_tiling_sub.clone();
            let a_lbtn = android_layout_tile_btn.clone();
            let a_lico = android_layout_icon.clone();
            let a_lsub = android_layout_sub.clone();
            android_layout_tile_btn.connect_clicked(move |_| {
                let next_layout = if layout_c.borrow().eq_ignore_ascii_case("master_stack") {
                    "dwindle"
                } else {
                    "master_stack"
                };
                *layout_c.borrow_mut() = next_layout.to_string();
                let en = enabled_c.get();
                sync_tiling_tiles_ui(&m_btn, &m_lbtn, &m_lico, en, next_layout);
                sync_android_tiling_tiles_ui(
                    &a_tbtn,
                    &a_tsub,
                    &a_lbtn,
                    &a_lico,
                    &a_lsub,
                    en,
                    next_layout,
                );
                ipc_t.send(IpcRequest::UpdateWindowBehavior {
                    focus_follows_mouse: None,
                    snap_gap: None,
                    tiling_gap: None,
                    button_layout: None,
                    auto_tiling: None,
                    tiling_layout: Some(next_layout.to_string()),
                    auto_snap: None,
                    snap_layouts_bar: None,
                });
            });
        }

        android_row3.append(&android_layout_tile_btn);
        android_row3.append(&android_shot_tile_btn);
        android_grid.append(&android_row3);
        android_page.append(&android_grid);

        // 4. Expressive Media / Audio Output & Input Card
        let android_audio_card = GtkBox::new(Orientation::Vertical, 4);
        android_audio_card.add_css_class("neon-android-qs-audio-card");

        // Output sub-section
        let android_out_box = GtkBox::new(Orientation::Vertical, 2);
        let android_out_head = GtkBox::new(Orientation::Horizontal, 6);
        android_out_head.add_css_class("neon-android-qs-audio-head");
        android_out_head.set_valign(Align::Center);

        let android_out_title = Label::new(Some("Output"));
        android_out_title.add_css_class("neon-android-qs-tile-title");
        android_out_title.set_halign(Align::Start);

        let (android_out_dev_btn, android_out_dev_lbl, android_out_dev_chevron) =
            build_android_device_chip("Speakers");
        android_out_dev_btn.set_tooltip_text(Some("Choose sound output device"));

        let android_out_spacer = GtkBox::new(Orientation::Horizontal, 0);
        android_out_spacer.set_hexpand(true);

        let android_vol_pct = Label::new(Some("70%"));
        android_vol_pct.add_css_class("neon-android-qs-slider-pct");
        android_vol_pct.set_width_chars(4);
        android_vol_pct.set_xalign(1.0);

        android_out_head.append(&android_out_title);
        android_out_head.append(&android_out_dev_btn);
        android_out_head.append(&android_out_spacer);
        android_out_head.append(&android_vol_pct);

        let android_out_row = GtkBox::new(Orientation::Horizontal, 8);
        android_out_row.add_css_class("neon-android-qs-slider-wrap");
        android_out_row.set_valign(Align::Center);

        let android_mute_icon = QsVectorIcon::new(QsIconKind::SpeakerHigh, 17);
        let android_mute_btn = new_qs_button();
        android_mute_btn.add_css_class("neon-android-qs-mute-btn");
        android_mute_btn.set_size_request(32, 32);
        android_mute_btn.set_valign(Align::Center);
        android_mute_btn.set_tooltip_text(Some("Mute / Unmute Output"));
        android_mute_btn.set_child(Some(android_mute_icon.widget()));
        {
            let sys_tx_m = sys_tx.clone();
            android_mute_btn.connect_clicked(move |_| {
                sys_tx_m.send(SystemAction::ToggleSinkMute);
            });
        }

        let android_volume_scale = Scale::with_range(Orientation::Horizontal, 0.0, 150.0, 1.0);
        android_volume_scale.add_css_class("neon-android-slider");
        android_volume_scale.set_draw_value(false);
        android_volume_scale.set_hexpand(true);
        android_volume_scale.set_valign(Align::Center);
        android_volume_scale.set_value(70.0);
        {
            let sys_tx_v = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = android_vol_pct.clone();
            let mac_pct_lbl = vol_pct_label.clone();
            let mac_scale = volume_scale.clone();
            *vol_sync_peer.borrow_mut() =
                Some((android_volume_scale.clone(), pct_lbl.clone()));
            let android_peer: Rc<RefCell<Option<(Scale, Label)>>> =
                Rc::new(RefCell::new(Some((mac_scale, mac_pct_lbl))));
            bind_qs_volume_scale(
                &android_volume_scale,
                &pct_lbl,
                Some(android_peer),
                &syncing_c,
                &last_vol_edit,
                &sys_tx_v,
            );
        }

        android_out_row.append(&android_mute_btn);
        android_out_row.append(&android_volume_scale);

        let android_out_dd_slot = GtkBox::new(Orientation::Vertical, 0);
        android_out_dd_slot.append(&out_dev_revealer);
        android_out_box.append(&android_out_head);
        android_out_box.append(&android_out_row);
        android_out_box.append(&android_out_dd_slot);

        let android_audio_divider = Separator::new(Orientation::Horizontal);
        android_audio_divider.add_css_class("neon-android-qs-divider");

        // Input sub-section
        let android_in_box = GtkBox::new(Orientation::Vertical, 2);
        let android_in_head = GtkBox::new(Orientation::Horizontal, 6);
        android_in_head.add_css_class("neon-android-qs-audio-head");
        android_in_head.set_valign(Align::Center);

        let android_in_title = Label::new(Some("Input"));
        android_in_title.add_css_class("neon-android-qs-tile-title");
        android_in_title.set_halign(Align::Start);

        let (android_in_dev_btn, android_in_dev_lbl, android_in_dev_chevron) =
            build_android_device_chip("Microphone");
        android_in_dev_btn.set_tooltip_text(Some("Choose microphone input device"));

        let android_in_spacer = GtkBox::new(Orientation::Horizontal, 0);
        android_in_spacer.set_hexpand(true);

        let android_mic_pct = Label::new(Some("100%"));
        android_mic_pct.add_css_class("neon-android-qs-slider-pct");
        android_mic_pct.set_width_chars(4);
        android_mic_pct.set_xalign(1.0);

        android_in_head.append(&android_in_title);
        android_in_head.append(&android_in_dev_btn);
        android_in_head.append(&android_in_spacer);
        android_in_head.append(&android_mic_pct);

        let android_in_row = GtkBox::new(Orientation::Horizontal, 8);
        android_in_row.add_css_class("neon-android-qs-slider-wrap");
        android_in_row.set_valign(Align::Center);

        let android_mic_mute_icon = QsVectorIcon::new(QsIconKind::Mic, 17);
        let android_mic_mute_btn = new_qs_button();
        android_mic_mute_btn.add_css_class("neon-android-qs-mute-btn");
        android_mic_mute_btn.set_size_request(32, 32);
        android_mic_mute_btn.set_valign(Align::Center);
        android_mic_mute_btn.set_tooltip_text(Some("Mute / Unmute Microphone"));
        android_mic_mute_btn.set_child(Some(android_mic_mute_icon.widget()));
        {
            let sys_tx_mm = sys_tx.clone();
            android_mic_mute_btn.connect_clicked(move |_| {
                sys_tx_mm.send(SystemAction::ToggleSourceMute);
            });
        }

        let android_mic_scale = Scale::with_range(Orientation::Horizontal, 0.0, 150.0, 2.0);
        android_mic_scale.add_css_class("neon-android-slider");
        android_mic_scale.set_draw_value(false);
        android_mic_scale.set_hexpand(true);
        android_mic_scale.set_valign(Align::Center);
        android_mic_scale.set_value(100.0);
        {
            let sys_tx_mv = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = android_mic_pct.clone();
            let mac_pct_lbl = mic_pct_label.clone();
            let mac_scale = mic_scale.clone();
            let m_pill = mic_pill.clone();
            *mic_sync_peer.borrow_mut() =
                Some((android_mic_scale.clone(), pct_lbl.clone()));
            android_mic_scale.connect_value_changed(move |s| {
                let pct_u = s.value().round().clamp(0.0, 150.0) as u32;
                let pct_text = format!("{pct_u}%");
                pct_lbl.set_text(&pct_text);
                if syncing_c.get() {
                    return;
                }
                syncing_c.set(true);
                mac_scale.set_value(s.value());
                mac_pct_lbl.set_text(&pct_text);
                m_pill.set_value(s.value());
                syncing_c.set(false);
                let vol = (s.value() as f32) / 100.0;
                sys_tx_mv.send(SystemAction::SetSourceVolume(vol));
            });
        }

        android_in_row.append(&android_mic_mute_btn);
        android_in_row.append(&android_mic_scale);

        let android_in_dd_slot = GtkBox::new(Orientation::Vertical, 0);
        android_in_dd_slot.append(&in_dev_revealer);
        android_in_box.append(&android_in_head);
        android_in_box.append(&android_in_row);
        android_in_box.append(&android_in_dd_slot);

        android_audio_card.append(&android_out_box);
        android_audio_card.append(&android_audio_divider);
        android_audio_card.append(&android_in_box);
        android_page.append(&android_audio_card);

        // 5. Bottom M3 Expressive Power Mode Segmented Pill (Android naming)
        let android_pm_track = GtkBox::new(Orientation::Horizontal, 4);
        android_pm_track.add_css_class("neon-android-qs-seg-track");
        android_pm_track.set_homogeneous(true);

        let android_pm_saver_btn = build_android_power_seg_btn("Battery Saver");
        let android_pm_balanced_btn = build_android_power_seg_btn("Balanced");
        android_pm_balanced_btn.add_css_class("active");
        let android_pm_perf_btn = build_android_power_seg_btn("Performance");

        for (btn, profile) in [
            (&android_pm_saver_btn, "power-saver"),
            (&android_pm_balanced_btn, "balanced"),
            (&android_pm_perf_btn, "performance"),
        ] {
            let tx = sys_tx.clone();
            let m_bar = pm_pill_bar.clone();
            let a_saver = android_pm_saver_btn.clone();
            let a_bal = android_pm_balanced_btn.clone();
            let a_perf = android_pm_perf_btn.clone();
            let prof = profile.to_string();
            btn.connect_clicked(move |_| {
                m_bar.set_active(power_profile_index(&prof), true);
                set_active_power_seg(&a_saver, &a_bal, &a_perf, &prof);
                tx.send(SystemAction::SetPowerProfile(prof.clone()));
            });
        }

        android_pm_track.append(&android_pm_saver_btn);
        android_pm_track.append(&android_pm_balanced_btn);
        android_pm_track.append(&android_pm_perf_btn);
        android_page.append(&android_pm_track);

        // Wrap the scrollable Android body between the sticky top header and sticky bottom footer
        // so expanded Wi-Fi/Bluetooth/Audio drawers never scroll header or footer off-screen.
        let android_scroller = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .min_content_height(if initial_brightness.is_some() {
                ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS
            } else {
                ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS
            })
            .max_content_height(ANDROID_QS_MAX_HEIGHT)
            .build();
        android_scroller.add_css_class("neon-qs-dd-scroller");
        android_scroller.set_overlay_scrolling(true);
        android_scroller.set_child(Some(&android_page));
        android_root.append(&android_scroller);

        // 6. Sticky Footer Action Bar (single Settings pill left + single Power button right)
        let android_footer = GtkBox::new(Orientation::Horizontal, 8);
        android_footer.add_css_class("neon-android-qs-footer");
        android_footer.set_valign(Align::Center);

        let android_footer_settings_btn = new_qs_button();
        android_footer_settings_btn.add_css_class("neon-android-qs-footer-pill");
        android_footer_settings_btn.set_tooltip_text(Some("Open NEON Settings"));
        let footer_set_inner = GtkBox::new(Orientation::Horizontal, 7);
        footer_set_inner.set_valign(Align::Center);
        let footer_set_ic = QsVectorIcon::new(QsIconKind::SettingsGear, 15);
        let footer_set_lbl = Label::new(Some("Settings"));
        footer_set_inner.append(footer_set_ic.widget());
        footer_set_inner.append(&footer_set_lbl);
        android_footer_settings_btn.set_child(Some(&footer_set_inner));

        let android_footer_spacer = GtkBox::new(Orientation::Horizontal, 0);
        android_footer_spacer.set_hexpand(true);

        let android_footer_power_btn = new_qs_button();
        android_footer_power_btn.add_css_class("neon-android-qs-footer-power");
        android_footer_power_btn.set_tooltip_text(Some("Power Menu"));
        let footer_pwr_ic = QsVectorIcon::new(QsIconKind::Power, 16);
        android_footer_power_btn.set_child(Some(footer_pwr_ic.widget()));

        android_footer.append(&android_footer_settings_btn);
        android_footer.append(&android_footer_spacer);
        android_footer.append(&android_footer_power_btn);
        android_root.append(&android_footer);

        // Live-switchable Stack ("macos" unified swipe Control Center + Notifications <-> "android" Shade)
        let init_page_w = QS_INNER_WIDTH.max(main_page.measure(Orientation::Horizontal, -1).1);
        let init_page_h = main_page
            .measure(Orientation::Vertical, init_page_w)
            .1
            .max(460);
        main_page.set_size_request(init_page_w, init_page_h);
        notif_page.set_size_request(init_page_w, init_page_h);

        let swipe_spacer = GtkBox::new(Orientation::Vertical, 0);
        swipe_spacer.set_size_request(init_page_w, init_page_h);

        let swipe_fixed = Fixed::new();
        swipe_fixed.set_hexpand(true);
        swipe_fixed.set_vexpand(true);
        swipe_fixed.set_overflow(Overflow::Hidden);
        let init_stride = f64::from(init_page_w) + SWIPE_GAP;
        swipe_fixed.put(&main_page, 0.0, 0.0);
        swipe_fixed.put(&notif_page, init_stride, 0.0);

        let swipe_clip = Overlay::new();
        swipe_clip.add_css_class("neon-qs-swipe-clip");
        swipe_clip.set_overflow(Overflow::Hidden);
        swipe_clip.set_child(Some(&swipe_spacer));
        swipe_clip.add_overlay(&swipe_fixed);
        swipe_clip.set_measure_overlay(&swipe_fixed, false);

        let macos_root = GtkBox::new(Orientation::Vertical, 9);
        macos_root.append(&swipe_clip);
        macos_root.append(panel_switch_bar.widget());

        let macos_overlay = Overlay::new();
        macos_overlay.set_child(Some(&macos_root));
        macos_overlay.add_overlay(&conn_popup_layer);

        let view_stack = Stack::new();
        view_stack.set_hhomogeneous(false);
        view_stack.set_vhomogeneous(false);
        view_stack.set_transition_type(StackTransitionType::None);
        view_stack.add_named(&macos_overlay, Some("macos"));
        view_stack.add_named(&android_root, Some("android"));
        view_stack.set_visible_child_name("macos");

        card.append(&view_stack);
        window.set_child(Some(&card));
        window.set_visible(false);

        let panel = Self {
            backdrop_window,
            window,
            card,
            view_stack,
            is_android,
            clock_24h,
            ipc: ipc.clone(),
            notif_store,
            is_open,
            anim_gen,
            motion_enabled,
            speed_scale,
            on_before_open: Rc::new(RefCell::new(None)),
            on_state_listeners,
            windows,
            syncing,
            swipe_spacer,
            swipe_fixed,
            notif_page,
            nc_weekday_lbl,
            nc_date_lbl,
            nc_clear_btn,
            nc_clear_icon,
            nc_empty_icon,
            nc_list_box,
            nc_scroller,
            nc_empty_box,
            showing_notifications: Rc::new(Cell::new(false)),
            swipe_spring: Rc::new(RefCell::new(Spring1D::new(0.0))),
            swipe_tick_active: Rc::new(Cell::new(false)),
            swipe_last_frame_us: Rc::new(Cell::new(None)),
            swipe_page_w: Rc::new(Cell::new(init_page_w)),
            swipe_page_h: Rc::new(Cell::new(init_page_h)),
            panel_switch_bar,
            header_date_lbl,
            last_header_date,
            header_battery_box,
            header_battery_icon,
            header_battery_lbl,
            wifi_pill,
            wifi_icon,
            wifi_main_btn,
            wifi_sub,
            wifi_arrow_icon,
            wifi_enabled_state,
            bt_pill,
            bt_icon,
            bt_main_btn,
            bt_sub,
            bt_arrow_icon,
            bt_powered_state,
            main_page,
            conn_popup_layer,
            conn_popup_card,
            macos_conn_popup_slot,
            conn_dd_wrap,
            android_conn_dd_slot,
            active_conn_dd,
            last_popup_origin,
            conn_popup_gen,
            conn_dd_revealer,
            conn_dd_card,
            conn_dd_stack,
            wifi_dd_head_icon,
            wifi_dd_switch,
            wifi_dd_status,
            wifi_dd_list,
            wifi_rescan_icon,
            wifi_pw_revealer,
            wifi_pw_entry,
            wifi_pw_ssid,
            last_wifi_sig,
            bt_dd_head_icon,
            bt_dd_switch,
            bt_dd_status,
            bt_dd_list,
            bt_rescan_icon,
            last_bt_sig,
            audio_popup_head_icon,
            audio_popup_title,
            audio_popup_status,
            audio_rescan_icon,
            audio_popup_mute_btn,
            audio_popup_mute_icon,
            audio_tab_bar,
            audio_swipe_spacer,
            audio_swipe_fixed,
            audio_out_list_wrap,
            audio_in_page,
            audio_swipe_spring: Rc::new(RefCell::new(Spring1D::new(0.0))),
            audio_swipe_tick_active: Rc::new(Cell::new(false)),
            audio_swipe_last_frame_us: Rc::new(Cell::new(None)),
            audio_swipe_page_w: Rc::new(Cell::new(AUDIO_POPUP_INNER_WIDTH)),
            audio_swipe_page_h: Rc::new(Cell::new(init_audio_h)),
            audio_popup_out_list,
            audio_popup_in_list,
            audio_popup_is_input,
            audio_out_count,
            audio_in_count,
            audio_out_meta,
            audio_in_meta,
            last_popup_sinks_sig,
            last_popup_sources_sig,
            bg_tx,
            bg_rx: Rc::new(RefCell::new(bg_rx)),
            bg_poll_active: Rc::new(Cell::new(false)),
            pending_system_snapshot: Rc::new(RefCell::new(None)),
            last_vol_edit,
            last_android_clock,
            media_art_area,
            media_art_path,
            media_art_pixbuf,
            media_title_lbl,
            media_sub_lbl,
            media_prev_btn,
            media_play_btn,
            media_play_icon,
            media_next_btn,
            media_bus_name,
            media_output_btn,
            brightness_pill,
            volume_pill,
            mic_pill,
            vol_pct_label,
            volume_scale,
            out_dev_revealer,
            out_dev_list,
            last_sinks_sig,
            mic_card,
            mic_pct_label,
            mic_scale,
            mic_mute_btn,
            mic_mute_icon,
            in_dev_revealer,
            in_dev_list,
            last_sources_sig,
            airplane_btn,
            hotspot_btn,
            hotspot_active_state,
            dark_mode_btn,
            low_power_btn,
            active_power_profile,
            dnd_btn,
            dnd_icon,
            dnd_sub,
            tiling_btn,
            tiling_layout_btn,
            tiling_layout_icon,
            mic_toggle_btn,
            mic_toggle_icon,
            auto_tiling_enabled,
            tiling_layout_name,
            is_light_theme,
            accent_rgb,
            pm_pill_bar,
            android_scroller,
            android_scroll_gen,
            android_clock_lbl,
            android_date_lbl,
            android_battery_pill,
            android_battery_icon,
            android_battery_lbl,
            android_brightness_card,
            android_brightness_scale,
            android_brightness_pct,
            android_wifi_tile,
            android_wifi_icon,
            android_wifi_main_btn,
            android_wifi_sub,
            android_wifi_chevron,
            android_bt_tile,
            android_bt_icon,
            android_bt_main_btn,
            android_bt_sub,
            android_bt_chevron,
            android_dark_tile_btn,
            android_dark_sub,
            android_tiling_tile_btn,
            android_tiling_sub,
            android_layout_tile_btn,
            android_layout_icon,
            android_layout_sub,
            android_audio_card,
            android_out_dev_btn,
            android_out_dev_lbl,
            android_out_dev_chevron,
            android_vol_pct,
            android_mute_btn,
            android_mute_icon,
            android_volume_scale,
            android_in_dev_btn,
            android_in_dev_lbl,
            android_in_dev_chevron,
            android_mic_pct,
            android_mic_mute_btn,
            android_mic_mute_icon,
            android_mic_scale,
            android_pm_saver_btn,
            android_pm_balanced_btn,
            android_pm_perf_btn,
            control_center_cfg: Rc::new(RefCell::new(neon_config::ControlCenterConfig::default())),
            last_cc_cfg: Rc::new(RefCell::new(None)),
            has_backlight: Rc::new(Cell::new(initial_brightness.is_some())),
            has_battery: Rc::new(Cell::new(false)),
            conn_section,
            hero_row,
            media_card,
            sliders_pair,
            toggles_grid_box,
            airplane_cell,
            hotspot_cell,
            dark_mode_cell,
            shot_cell,
            displays_cell,
            low_power_cell,
            tiling_cell,
            tiling_layout_cell,
            mic_toggle_cell,
            settings_cell,
            android_grid,
            android_conn_section,
            android_row2,
            android_row3,
            android_shot_tile_btn: android_shot_tile_btn.clone(),
            android_out_box,
            android_audio_divider,
            android_in_box,
            android_pm_track,
            android_footer_settings_btn: android_footer_settings_btn.clone(),
            anchor_bottom: Rc::new(Cell::new(false)),
            bottom_margin: Rc::new(Cell::new(82)),
            sys_tx,
            toast_overlay,
        };

        // Wire pinned bottom panel switcher (Quick Settings <-> Notifications M3 Expressive swipe)
        {
            let p = panel.clone();
            panel.panel_switch_bar.buttons[0].connect_clicked(move |_| {
                p.set_macos_tab(false, true);
            });
        }
        {
            let p = panel.clone();
            panel.panel_switch_bar.buttons[1].connect_clicked(move |_| {
                p.set_macos_tab(true, true);
            });
        }
        {
            let store_c = Arc::clone(&panel.notif_store);
            let p = panel.clone();
            panel.nc_clear_btn.connect_clicked(move |_| {
                store_c.clear_all();
                p.refresh_notifications();
            });
        }
        panel.refresh_notifications();

        // Wire Power Menu buttons (macOS header + single Android sticky footer)
        for btn in [&power_menu_btn, &android_footer_power_btn] {
            let p = panel.clone();
            let pm = power_menu.clone();
            btn.connect_clicked(move |_| {
                p.close_immediate();
                pm.open();
            });
        }

        // Wire Settings buttons (macOS circle and Android footer)
        for btn in [&settings_btn, &android_footer_settings_btn] {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                p.close_immediate();
                launch_sibling_binary("neon-settings");
            });
        }
        // Popup "More settings" opens the matching Settings page (network / bluetooth / sound)
        {
            let p = panel.clone();
            conn_more_settings_btn.connect_clicked(move |_| {
                let page = popup_settings_page(p.active_conn_dd.get());
                p.close_immediate();
                launch_sibling_binary_with_args("neon-settings", &["--page", page]);
            });
        }

        // Clicking the dimmed Quick Settings area outside the centered Wi-Fi/Bluetooth popup card closes it
        {
            let p = panel.clone();
            let scrim_click = GestureClick::new();
            scrim_click.set_button(1);
            scrim_click.connect_pressed(move |_, _, x, y| {
                if p.active_conn_dd.get() == ActiveConnDropdown::None {
                    return;
                }
                if let Some(bounds) = p.conn_popup_card.compute_bounds(&p.conn_popup_layer) {
                    let xf = x as f32;
                    let yf = y as f32;
                    let inside = xf >= bounds.x()
                        && xf <= bounds.x() + bounds.width()
                        && yf >= bounds.y()
                        && yf <= bounds.y() + bounds.height();
                    if inside {
                        return;
                    }
                }
                p.close_conn_dropdown(false);
            });
            panel.conn_popup_layer.add_controller(scrim_click);
        }

        // Wire Media card audio-output button -> opens centered origin-morph Audio Output popup
        {
            let p = panel.clone();
            panel.media_output_btn.connect_clicked(move |_| {
                p.toggle_conn_dropdown(ActiveConnDropdown::AudioOutput);
            });
        }

        // Wire Audio Output / Input M3 Expressive sliding tab bar inside the centered popup
        {
            let p = panel.clone();
            panel.audio_tab_bar.buttons[0].connect_clicked(move |_| {
                p.set_audio_popup_tab(false, true);
            });
        }
        {
            let p = panel.clone();
            panel.audio_tab_bar.buttons[1].connect_clicked(move |_| {
                p.set_audio_popup_tab(true, true);
            });
        }

        // Wire Audio popup mute button (syncs with active Output / Input tab)
        {
            let p = panel.clone();
            panel.audio_popup_mute_btn.connect_clicked(move |_| {
                if p.audio_popup_is_input.get() {
                    p.sys_tx.send(SystemAction::ToggleSourceMute);
                } else {
                    p.sys_tx.send(SystemAction::ToggleSinkMute);
                }
            });
        }

        // Wire Displays tile -> opens NEON Settings Displays page
        {
            let p = panel.clone();
            displays_btn.connect_clicked(move |_| {
                p.close_immediate();
                launch_sibling_binary_with_args("neon-settings", &["--page", "displays"]);
            });
        }

        // Wire Screenshot buttons (macOS + Android) -> closes Quick Settings cleanly and opens Screenshot UI
        for btn in [&shot_btn, &android_shot_tile_btn] {
            let p = panel.clone();
            let ipc_s = ipc.clone();
            btn.connect_clicked(move |_| {
                p.close_immediate();
                ipc_s.send(IpcRequest::OpenScreenshotUi);
            });
        }

        // Wire Wi-Fi & Bluetooth chevrons (macOS + Android) -> shared inline M3 Expressive dropdown
        for btn in [&wifi_arrow_btn, &android_wifi_arrow_btn] {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                p.toggle_conn_dropdown(ActiveConnDropdown::Wifi);
            });
        }
        for btn in [&bt_arrow_btn, &android_bt_arrow_btn] {
            let p = panel.clone();
            btn.connect_clicked(move |_| {
                p.toggle_conn_dropdown(ActiveConnDropdown::Bluetooth);
            });
        }

        // Wire inline Output / Input audio device dropdowns (Android shade)
        panel.android_out_dev_btn.connect_clicked({
            let p = panel.clone();
            move |_| {
                let open = !p.out_dev_revealer.reveals_child();
                p.set_audio_dropdown_open(true, open);
            }
        });
        panel.android_in_dev_btn.connect_clicked({
            let p = panel.clone();
            move |_| {
                let open = !p.in_dev_revealer.reveals_child();
                p.set_audio_dropdown_open(false, open);
            }
        });

        // Live 1s diff-guarded clock & date refresh while open
        {
            let p = panel.clone();
            glib::timeout_add_local(Duration::from_secs(1), move || {
                if p.is_open.get() {
                    p.sync_header_date_if_changed();
                    if p.is_android.get() {
                        p.sync_android_clock_if_changed();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // Wire inline dropdown Rescan buttons with forward-only 360° CSS keyframes spin feedback
        {
            let p = panel.clone();
            let spin_gen = Rc::new(Cell::new(0u64));
            wifi_rescan_btn.connect_clicked(move |_| {
                trigger_spin_feedback(&p.wifi_rescan_icon, &spin_gen, p.motion_enabled.get());
                p.load_wifi_networks(true);
            });
        }
        {
            let p = panel.clone();
            let spin_gen = Rc::new(Cell::new(0u64));
            bt_rescan_btn.connect_clicked(move |_| {
                trigger_spin_feedback(&p.bt_rescan_icon, &spin_gen, p.motion_enabled.get());
                p.load_bluetooth_devices(true);
            });
        }
        {
            let p = panel.clone();
            let spin_gen = Rc::new(Cell::new(0u64));
            audio_rescan_btn.connect_clicked(move |_| {
                trigger_spin_feedback(&p.audio_rescan_icon, &spin_gen, p.motion_enabled.get());
                p.sys_tx.send(SystemAction::RefreshNow);
            });
        }

        // Wire inline dropdown power Switches (kept synced with the split connectivity pills above)
        {
            let p = panel.clone();
            panel.wifi_dd_switch.connect_state_set(move |_, active| {
                if !p.syncing.get() {
                    *p.last_wifi_sig.borrow_mut() = None;
                    p.wifi_enabled_state.set(active);
                    p.sys_tx.send(SystemAction::SetWifiEnabled(active));
                    if active {
                        let p2 = p.clone();
                        glib::timeout_add_local_once(Duration::from_millis(650), move || {
                            if p2.active_conn_dd.get() == ActiveConnDropdown::Wifi {
                                p2.load_wifi_networks(true);
                            }
                        });
                    } else {
                        p.wifi_dd_status.set_text("Wi-Fi is turned off");
                        clear_box(&p.wifi_dd_list);
                        append_placeholder(&p.wifi_dd_list, "Turn on Wi-Fi to view networks");
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let p = panel.clone();
            panel.bt_dd_switch.connect_state_set(move |_, active| {
                if !p.syncing.get() {
                    *p.last_bt_sig.borrow_mut() = None;
                    p.bt_powered_state.set(active);
                    p.sys_tx.send(SystemAction::SetBluetoothPowered(active));
                    if active {
                        p.bt_dd_status.set_text("Turning Bluetooth on…");
                        let p2 = p.clone();
                        glib::timeout_add_local_once(Duration::from_millis(900), move || {
                            if p2.active_conn_dd.get() == ActiveConnDropdown::Bluetooth {
                                p2.load_bluetooth_devices(false);
                            }
                        });
                    } else {
                        p.bt_dd_status.set_text("Bluetooth is turned off");
                        clear_box(&p.bt_dd_list);
                        append_placeholder(&p.bt_dd_list, "Turn on Bluetooth to view devices");
                    }
                }
                glib::Propagation::Proceed
            });
        }

        // Wire inline Wi-Fi password submit (button click + Enter key)
        {
            let p = panel.clone();
            wifi_pw_connect_btn.connect_clicked(move |_| p.submit_wifi_password());
        }
        {
            let p = panel.clone();
            panel
                .wifi_pw_entry
                .connect_activate(move |_| p.submit_wifi_password());
        }

        // Clicking anywhere on the fullscreen backdrop closes Quick Settings immediately
        {
            let outside_click = GestureClick::new();
            outside_click.set_button(0);
            outside_click.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let p = panel.clone();
            outside_click.connect_pressed(move |_, _, _, _| {
                if p.is_open.get() {
                    p.close();
                }
            });
            panel.backdrop_window.add_controller(outside_click);
        }

        // Escape key: collapses any open inline dropdown first, then closes Control Center
        for w in [&panel.window, &panel.backdrop_window] {
            let key_ctrl = EventControllerKey::new();
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape && p.is_open.get() {
                    if p.active_conn_dd.get() != ActiveConnDropdown::None {
                        p.close_conn_dropdown(false);
                    } else if p.out_dev_revealer.reveals_child() {
                        p.set_audio_dropdown_open(true, false);
                    } else if p.in_dev_revealer.reveals_child() {
                        p.set_audio_dropdown_open(false, false);
                    } else {
                        p.close();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            w.add_controller(key_ctrl);
        }

        panel
    }

    /// Updates the Quick Settings header short date strictly when formatted text changes.
    fn sync_header_date_if_changed(&self) {
        let next = format_date_short();
        let mut prev = self.last_header_date.borrow_mut();
        if *prev != next {
            self.header_date_lbl.set_text(&next);
            *prev = next;
        }
    }

    /// Updates the Android Quick Settings header clock & date strictly when formatted text changes.
    fn sync_android_clock_if_changed(&self) {
        let next_time = format_time_only(self.clock_24h.get());
        let next_date = format_date_short();
        let mut prev = self.last_android_clock.borrow_mut();
        if prev.0 != next_time {
            self.android_clock_lbl.set_text(&next_time);
            prev.0 = next_time;
        }
        if prev.1 != next_date {
            self.android_date_lbl.set_text(&next_date);
            prev.1 = next_date;
        }
    }

    /// Starts the 80ms background Wi-Fi / Bluetooth event poller strictly while Quick Settings is
    /// open (stopping cleanly with 0 idle wakeups when Quick Settings closes).
    fn ensure_bg_poll_running(&self) {
        if self.bg_poll_active.replace(true) {
            return;
        }
        let p = self.clone();
        glib::timeout_add_local(Duration::from_millis(80), move || {
            let mut drained = Vec::new();
            {
                let rx = p.bg_rx.borrow();
                while let Ok(evt) = rx.try_recv() {
                    drained.push(evt);
                }
            }
            for evt in drained {
                p.handle_bg_event(evt);
            }
            if p.is_open.get() || p.active_conn_dd.get() != ActiveConnDropdown::None {
                glib::ControlFlow::Continue
            } else {
                p.bg_poll_active.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    pub fn is_android_mode(&self) -> bool {
        self.is_android.get()
    }

    pub fn preferred_macos_height(&self) -> i32 {
        let allocated = self.card.height();
        if !self.is_android.get() && allocated >= 460 {
            allocated
        } else {
            self.card
                .measure(Orientation::Vertical, QS_WIDTH)
                .1
                .max(520)
        }
    }

    fn sync_swipe_geometry(&self) -> i32 {
        let was_visible = self.main_page.is_visible();
        if !was_visible {
            self.main_page.set_visible(true);
        }
        let main_nat_w = self.main_page.measure(Orientation::Horizontal, -1).1;
        let page_w = QS_INNER_WIDTH.max(main_nat_w);
        let nat = self.main_page.measure(Orientation::Vertical, page_w).1;
        if !was_visible {
            self.main_page.set_visible(false);
        }
        let page_h = if nat >= 120 {
            nat
        } else {
            self.swipe_page_h.get().max(260)
        };
        let w_changed = self.swipe_page_w.replace(page_w) != page_w;
        let h_changed = self.swipe_page_h.replace(page_h) != page_h;
        if w_changed || h_changed {
            self.swipe_spacer.set_size_request(page_w, page_h);
            self.main_page.set_size_request(page_w, page_h);
            self.notif_page.set_size_request(page_w, page_h);
        }
        page_h
    }

    fn apply_swipe_positions(&self, progress: f64) {
        let stride = f64::from(self.swipe_page_w.get()) + SWIPE_GAP;
        let (qs_x, notif_x) = swipe_positions(progress, stride);
        self.swipe_fixed.move_(&self.main_page, qs_x, 0.0);
        self.swipe_fixed.move_(&self.notif_page, notif_x, 0.0);
    }

    fn ensure_swipe_tick(&self) {
        if self.swipe_tick_active.replace(true) {
            return;
        }
        self.swipe_last_frame_us.set(None);
        let p = self.clone();
        self.swipe_fixed.add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            let raw_dt = match p.swipe_last_frame_us.get() {
                Some(prev) if now > prev => (now - prev) as f64 / 1_000_000.0,
                _ => 1.0 / 60.0,
            };
            p.swipe_last_frame_us.set(Some(now));
            let speed = p.speed_scale.get().clamp(0.5, 2.5);
            let mut sp = p.swipe_spring.borrow_mut();
            let moving = sp.step(
                (raw_dt * speed).min(0.05),
                M3_SWIPE_ZETA,
                M3_SWIPE_OMEGA,
                0.0012,
            );
            let val = sp.value;
            drop(sp);
            p.apply_swipe_positions(val);
            if moving {
                glib::ControlFlow::Continue
            } else {
                let show_notif = p.showing_notifications.get();
                p.main_page.set_visible(!show_notif);
                p.notif_page.set_visible(show_notif);
                p.swipe_tick_active.set(false);
                p.swipe_last_frame_us.set(None);
                glib::ControlFlow::Break
            }
        });
    }

    fn sync_nc_date_if_changed(&self) {
        let (wk, md) = format_notif_date_parts();
        if self.nc_weekday_lbl.text().as_str() != wk {
            self.nc_weekday_lbl.set_text(&wk);
        }
        if self.nc_date_lbl.text().as_str() != md {
            self.nc_date_lbl.set_text(&md);
        }
    }

    /// Switches between Quick Settings (`false`) and Notifications (`true`) inside the same
    /// frosted card using an interruptible Material 3 Expressive horizontal swipe:
    /// - QS -> Notifications: right-to-left (`p: 0.0 -> 1.0`)
    /// - Notifications -> QS: left-to-right (`p: 1.0 -> 0.0`)
    pub fn set_macos_tab(&self, show_notifications: bool, animate: bool) {
        if show_notifications {
            self.close_conn_dropdown(true);
            self.sync_nc_date_if_changed();
            self.refresh_notifications();
        } else {
            self.sync_header_date_if_changed();
        }
        self.sync_swipe_geometry();

        let prev = self.showing_notifications.replace(show_notifications);
        let target = if show_notifications { 1.0 } else { 0.0 };
        let should_anim = animate && self.motion_enabled.get() && prev != show_notifications;
        self.panel_switch_bar
            .set_active(usize::from(show_notifications), animate);

        if should_anim {
            self.main_page.set_visible(true);
            self.notif_page.set_visible(true);
            let cur = self.swipe_spring.borrow().value;
            self.apply_swipe_positions(cur);
            self.swipe_spring.borrow_mut().set_target(target);
            self.ensure_swipe_tick();
        } else {
            self.swipe_spring.borrow_mut().snap(target);
            self.apply_swipe_positions(target);
            self.main_page.set_visible(!show_notifications);
            self.notif_page.set_visible(show_notifications);
        }
    }

    /// Rebuilds the integrated macOS Notifications page list from live [`NotificationStore`].
    pub fn refresh_notifications(&self) {
        while let Some(child) = self.nc_list_box.first_child() {
            self.nc_list_box.remove(&child);
        }

        let history: Vec<_> = self
            .notif_store
            .history()
            .into_iter()
            .filter(|n| !n.dismissed)
            .collect();
        let count = history.len();

        self.nc_clear_btn.set_visible(count > 0);
        self.nc_scroller.set_visible(count > 0);
        self.nc_empty_box.set_visible(count == 0);

        for item in history {
            let id = item.id;
            let item_act = item.clone();
            let store_act = Arc::clone(&self.notif_store);
            let wins_act = Rc::clone(&self.windows);
            let ipc_act = self.ipc.clone();
            let qs_act = self.clone();

            let card_slot: Rc<RefCell<Option<GtkBox>>> = Rc::new(RefCell::new(None));
            let card_slot_dis = Rc::clone(&card_slot);
            let store_dis = Arc::clone(&self.notif_store);
            let qs_dis = self.clone();
            let motion_on = self.motion_enabled.get();

            let row_card = build_notification_card(
                &item,
                NotificationCardVariant::Panel,
                move |action_key| {
                    activate_notification(
                        &item_act,
                        action_key.as_deref(),
                        &store_act,
                        &wins_act.borrow(),
                        &ipc_act,
                    );
                    qs_act.close();
                },
                move || {
                    if motion_on
                        && let Some(card) = card_slot_dis.borrow().as_ref()
                        && !card.has_css_class("nc-item-exit")
                    {
                        card.add_css_class("nc-item-exit");
                        let st = Arc::clone(&store_dis);
                        let qs_c = qs_dis.clone();
                        glib::timeout_add_local_once(Duration::from_millis(180), move || {
                            st.dismiss(id, 2);
                            qs_c.refresh_notifications();
                        });
                        return;
                    }
                    store_dis.dismiss(id, 2);
                    qs_dis.refresh_notifications();
                },
            );
            *card_slot.borrow_mut() = Some(row_card.clone());

            let drag = GestureDrag::new();
            let card_swipe = row_card.clone();
            let store_swipe = Arc::clone(&self.notif_store);
            let qs_swipe = self.clone();
            let dismissed = Rc::new(Cell::new(false));
            drag.connect_drag_end(move |_, ox, oy| {
                if dismissed.get() {
                    return;
                }
                if ox.abs() >= 68.0 && ox.abs() > oy.abs() * 1.35 {
                    dismissed.set(true);
                    let exit_class = if ox < 0.0 {
                        "nc-item-exit-left"
                    } else {
                        "nc-item-exit"
                    };
                    if motion_on
                        && !card_swipe.has_css_class("nc-item-exit")
                        && !card_swipe.has_css_class("nc-item-exit-left")
                    {
                        card_swipe.add_css_class(exit_class);
                        let st = Arc::clone(&store_swipe);
                        let qs_c = qs_swipe.clone();
                        glib::timeout_add_local_once(Duration::from_millis(180), move || {
                            st.dismiss(id, 2);
                            qs_c.refresh_notifications();
                        });
                    } else {
                        store_swipe.dismiss(id, 2);
                        qs_swipe.refresh_notifications();
                    }
                }
            });
            row_card.add_controller(drag);

            self.nc_list_box.append(&row_card);
        }
    }

    pub fn add_on_state_change<F: Fn(bool) + 'static>(&self, cb: F) {
        self.on_state_listeners.borrow_mut().push(Box::new(cb));
    }

    /// Switches Quick Settings live between macOS Liquid Glass Control Center and
    /// Android 16 / Material 3 Expressive Quick Settings Shade with zero restart.
    pub fn set_ui_style(&self, is_android: bool) {
        let changed = self.is_android.replace(is_android) != is_android;
        self.reset_menus_immediate();

        if is_android {
            self.window.add_css_class("ui-android");
            self.backdrop_window.add_css_class("ui-android");
            self.card.add_css_class("ui-android");
        } else {
            self.window.remove_css_class("ui-android");
            self.backdrop_window.remove_css_class("ui-android");
            self.card.remove_css_class("ui-android");
        }

        // Move the shared connectivity dropdown content into the active view's slot
        if is_android {
            reparent_into_box(&self.conn_dd_card, &self.conn_dd_wrap);
            reparent_into_box(&self.conn_dd_revealer, &self.android_conn_dd_slot);
        } else {
            reparent_into_box(&self.conn_dd_card, &self.macos_conn_popup_slot);
        }

        self.card.set_size_request(qs_card_width(is_android), -1);
        self.view_stack
            .set_visible_child_name(qs_view_page_name(is_android));

        if is_android {
            self.sync_android_clock_if_changed();
        }

        if changed {
            if is_android {
                self.window.set_default_size(ANDROID_QS_WIDTH, -1);
            } else {
                self.window.set_default_size(QS_WIDTH, 1);
            }
            self.window.queue_resize();
            self.window.queue_draw();
        }
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
        let scale = |base: f64| -> u32 {
            if !self.motion_enabled.get() {
                0
            } else {
                (base / self.speed_scale.get()).round().clamp(60.0, 600.0) as u32
            }
        };
        self.conn_dd_revealer.set_transition_duration(scale(230.0));
        self.conn_dd_stack.set_transition_duration(scale(150.0));
        self.wifi_pw_revealer.set_transition_duration(scale(190.0));
        self.out_dev_revealer.set_transition_duration(scale(220.0));
        self.in_dev_revealer.set_transition_duration(scale(220.0));
    }

    /// Switches Quick Settings anchor between Top-Right and Bottom-Right (Combined Taskbar mode).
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
                self.window.set_margin(Edge::Bottom, m);
            } else {
                self.window.set_anchor(Edge::Bottom, false);
                self.window.set_anchor(Edge::Top, true);
                self.window.set_margin(Edge::Top, 38);
            }
            self.window.set_anchor(Edge::Right, true);
            self.window.set_margin(Edge::Right, 12);
        }
    }

    pub fn toggle(&self) {
        if self.is_open.get() {
            if !self.is_android.get() && self.showing_notifications.get() {
                self.set_macos_tab(false, true);
            } else {
                self.close();
            }
        } else {
            self.open();
        }
    }

    pub fn open(&self) {
        if self.is_open.get() && !self.is_android.get() && self.showing_notifications.get() {
            self.set_macos_tab(false, true);
            return;
        }
        self.show_overlay_window(false);
    }

    pub fn open_notifications(&self) {
        if self.is_open.get() && !self.is_android.get() {
            self.set_macos_tab(true, true);
            return;
        }
        self.show_overlay_window(true);
    }

    pub fn toggle_notifications(&self) {
        if self.is_open.get() && !self.is_android.get() && self.showing_notifications.get() {
            self.close();
        } else {
            self.open_notifications();
        }
    }

    fn show_overlay_window(&self, start_notifications: bool) {
        if let Some(cb) = self.on_before_open.borrow().as_ref() {
            cb();
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(true);
        self.notify_state_change(true);

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        self.toast_overlay.set_suppressed(true);
        if let Some(pending) = self.pending_system_snapshot.borrow_mut().take() {
            self.apply_system_snapshot(&pending);
        }
        self.sys_tx.send(SystemAction::RefreshNow);
        self.refresh_brightness();
        self.sync_header_date_if_changed();
        sync_dnd_focus_ui(
            &self.dnd_btn,
            &self.dnd_icon,
            &self.dnd_sub,
            self.notif_store.is_do_not_disturb(),
        );
        if self.is_android.get() {
            self.sync_android_clock_if_changed();
            self.android_scroller.vadjustment().set_value(0.0);
        } else {
            self.set_macos_tab(start_notifications, false);
            self.pm_pill_bar.queue_draw();
            self.panel_switch_bar.queue_draw();
        }
        self.ensure_bg_poll_running();

        self.ipc.send(IpcRequest::AnimateOverlay {
            namespace: "neon-quick-settings".into(),
            opening: true,
        });

        self.backdrop_window.set_visible(true);
        self.backdrop_window.present();
        self.backdrop_window.queue_draw();
        self.window.set_visible(true);
        self.window.present();
    }

    /// Immediately closes Quick Settings with zero delayed hide timers.
    pub fn close_immediate(&self) {
        let was_active = self.is_open.get() || self.window.is_visible();
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(false);
        self.reset_menus_immediate();
        if !self.is_android.get() {
            self.showing_notifications.set(false);
            self.swipe_spring.borrow_mut().snap(0.0);
            self.apply_swipe_positions(0.0);
            self.main_page.set_visible(true);
            self.notif_page.set_visible(false);
            self.panel_switch_bar.set_active(0, false);
        }
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.backdrop_window.set_visible(false);
        self.window.set_visible(false);
        self.toast_overlay.set_suppressed(false);
        if was_active {
            self.notify_state_change(false);
            if self.last_vol_edit.get().is_some() {
                self.sys_tx.send(SystemAction::RefreshNow);
            }
        }
    }

    pub fn close(&self) {
        if !self.is_open.get() && !self.window.is_visible() {
            return;
        }
        if !self.motion_enabled.get() {
            self.close_immediate();
            return;
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(false);
        self.notify_state_change(false);
        if self.last_vol_edit.get().is_some() {
            self.sys_tx.send(SystemAction::RefreshNow);
        }

        self.backdrop_window.set_visible(false);
        self.ipc.send(IpcRequest::AnimateOverlay {
            namespace: "neon-quick-settings".into(),
            opening: false,
        });

        let speed = self.speed_scale.get().clamp(0.5, 2.5);
        let hide_ms = ((235.0 / speed).round() as u64).clamp(90, 500);

        let this = self.clone();
        let gen_c = Rc::clone(&self.anim_gen);
        glib::timeout_add_local_once(Duration::from_millis(hide_ms), move || {
            if gen_c.get() == epoch {
                this.reset_menus_immediate();
                if !this.is_android.get() {
                    this.showing_notifications.set(false);
                    this.swipe_spring.borrow_mut().snap(0.0);
                    this.apply_swipe_positions(0.0);
                    this.main_page.set_visible(true);
                    this.notif_page.set_visible(false);
                    this.panel_switch_bar.set_active(0, false);
                }
                if gtk4_layer_shell::is_supported() {
                    this.window.set_keyboard_mode(KeyboardMode::None);
                }
                this.window.set_visible(false);
                this.backdrop_window.set_visible(false);
                this.toast_overlay.set_suppressed(false);
            }
        });
    }

    fn reset_menus_immediate(&self) {
        self.collapse_audio_dropdowns_immediate();
        self.close_conn_dropdown(true);
    }

    fn sync_audio_swipe_geometry(&self) -> (i32, i32) {
        let page_w = if self.is_android.get() {
            (ANDROID_QS_WIDTH - 52).max(AUDIO_POPUP_INNER_WIDTH)
        } else {
            (self.swipe_page_w.get() - 38).max(AUDIO_POPUP_INNER_WIDTH)
        };
        let out_was = self.audio_out_list_wrap.is_visible();
        let in_was = self.audio_in_page.is_visible();
        if !out_was {
            self.audio_out_list_wrap.set_visible(true);
        }
        if !in_was {
            self.audio_in_page.set_visible(true);
        }
        let out_h = self
            .audio_out_list_wrap
            .measure(Orientation::Vertical, page_w)
            .1;
        let in_h = self.audio_in_page.measure(Orientation::Vertical, page_w).1;
        if !out_was {
            self.audio_out_list_wrap.set_visible(false);
        }
        if !in_was {
            self.audio_in_page.set_visible(false);
        }
        let page_h = out_h.max(in_h).max(168);
        let w_changed = self.audio_swipe_page_w.replace(page_w) != page_w;
        let h_changed = self.audio_swipe_page_h.replace(page_h) != page_h;
        if w_changed || h_changed {
            self.audio_swipe_spacer.set_size_request(page_w, page_h);
            self.audio_out_list_wrap.set_size_request(page_w, page_h);
            self.audio_in_page.set_size_request(page_w, page_h);
        }
        (page_w, page_h)
    }

    fn apply_audio_swipe_positions(&self, progress: f64) {
        let stride = f64::from(self.audio_swipe_page_w.get()) + SWIPE_GAP;
        let (out_x, in_x) = swipe_positions(progress, stride);
        self.audio_swipe_fixed
            .move_(&self.audio_out_list_wrap, out_x, 0.0);
        self.audio_swipe_fixed.move_(&self.audio_in_page, in_x, 0.0);
    }

    fn ensure_audio_swipe_tick(&self) {
        if self.audio_swipe_tick_active.replace(true) {
            return;
        }
        self.audio_swipe_last_frame_us.set(None);
        let p = self.clone();
        self.audio_swipe_fixed.add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            let raw_dt = match p.audio_swipe_last_frame_us.get() {
                Some(prev) if now > prev => (now - prev) as f64 / 1_000_000.0,
                _ => 1.0 / 60.0,
            };
            p.audio_swipe_last_frame_us.set(Some(now));
            let speed = p.speed_scale.get().clamp(0.5, 2.5);
            let mut sp = p.audio_swipe_spring.borrow_mut();
            let moving = sp.step(
                (raw_dt * speed).min(0.05),
                M3_SWIPE_ZETA,
                M3_SWIPE_OMEGA,
                0.0012,
            );
            let val = sp.value;
            drop(sp);
            p.apply_audio_swipe_positions(val);
            if moving {
                glib::ControlFlow::Continue
            } else {
                let is_input = p.audio_popup_is_input.get();
                p.audio_out_list_wrap.set_visible(!is_input);
                p.audio_in_page.set_visible(is_input);
                p.audio_swipe_tick_active.set(false);
                p.audio_swipe_last_frame_us.set(None);
                glib::ControlFlow::Break
            }
        });
    }

    fn set_audio_popup_tab(&self, is_input: bool, animate: bool) {
        self.sync_audio_swipe_geometry();
        let prev = self.audio_popup_is_input.replace(is_input);
        let target = if is_input { 1.0 } else { 0.0 };
        let should_anim = animate && self.motion_enabled.get() && prev != is_input;
        self.audio_tab_bar
            .set_active(usize::from(is_input), animate);

        if should_anim {
            self.audio_out_list_wrap.set_visible(true);
            self.audio_in_page.set_visible(true);
            let cur = self.audio_swipe_spring.borrow().value;
            self.apply_audio_swipe_positions(cur);
            self.audio_swipe_spring.borrow_mut().set_target(target);
            self.ensure_audio_swipe_tick();
        } else {
            self.audio_swipe_spring.borrow_mut().snap(target);
            self.apply_audio_swipe_positions(target);
            self.audio_out_list_wrap.set_visible(!is_input);
            self.audio_in_page.set_visible(is_input);
        }
        self.sync_audio_popup_header();
    }

    fn sync_audio_popup_header(&self) {
        let is_input = self.audio_popup_is_input.get();
        if is_input {
            let (pct, muted, avail) = self.audio_in_meta.get();
            let count = self.audio_in_count.get();
            let icon = if !avail || muted || pct == 0 {
                QsIconKind::MicMuted
            } else {
                QsIconKind::Mic
            };
            self.audio_popup_head_icon.set_kind(icon);
            self.audio_popup_title.set_text("Microphone");
            self.audio_popup_status.set_text(&format_audio_popup_status(
                avail, count, pct, muted, false,
            ));
            self.audio_popup_mute_icon.set_kind(icon);
            if muted {
                self.audio_popup_mute_btn.add_css_class("muted");
            } else {
                self.audio_popup_mute_btn.remove_css_class("muted");
            }
        } else {
            let (pct, muted, avail) = self.audio_out_meta.get();
            let count = self.audio_out_count.get();
            let head_icon = if !avail || muted || pct == 0 {
                QsIconKind::SpeakerMuted
            } else {
                QsIconKind::AudioOutput
            };
            let mute_icon = if muted || pct == 0 {
                QsIconKind::SpeakerMuted
            } else if pct >= 35 {
                QsIconKind::SpeakerHigh
            } else {
                QsIconKind::SpeakerLow
            };
            self.audio_popup_head_icon.set_kind(head_icon);
            self.audio_popup_title.set_text("Audio Output");
            self.audio_popup_status.set_text(&format_audio_popup_status(
                avail, count, pct, muted, true,
            ));
            self.audio_popup_mute_icon.set_kind(mute_icon);
            if muted {
                self.audio_popup_mute_btn.add_css_class("muted");
            } else {
                self.audio_popup_mute_btn.remove_css_class("muted");
            }
        }
    }

    fn collapse_audio_dropdowns_immediate(&self) {
        self.android_scroll_gen
            .set(self.android_scroll_gen.get().wrapping_add(1));
        let prev_out = self.out_dev_revealer.transition_duration();
        let prev_in = self.in_dev_revealer.transition_duration();
        self.out_dev_revealer.set_transition_duration(0);
        self.in_dev_revealer.set_transition_duration(0);
        self.out_dev_revealer.set_reveal_child(false);
        self.in_dev_revealer.set_reveal_child(false);
        self.out_dev_revealer.set_transition_duration(prev_out);
        self.in_dev_revealer.set_transition_duration(prev_in);
        self.media_output_btn.remove_css_class("active");
        self.out_dev_list.remove_css_class("dd-entering");
        self.in_dev_list.remove_css_class("dd-entering");
        self.android_out_dev_chevron.remove_css_class("expanded");
        self.android_in_dev_chevron.remove_css_class("expanded");
        self.android_out_dev_btn.remove_css_class("dropdown-open");
        self.android_in_dev_btn.remove_css_class("dropdown-open");
    }

    fn set_audio_dropdown_open(&self, is_output: bool, open: bool) {
        let (
            target_rev,
            target_list,
            android_target_btn,
            android_target_chev,
            other_rev,
            other_list,
            android_other_btn,
            android_other_chev,
        ) = if is_output {
            (
                &self.out_dev_revealer,
                &self.out_dev_list,
                &self.android_out_dev_btn,
                &self.android_out_dev_chevron,
                &self.in_dev_revealer,
                &self.in_dev_list,
                &self.android_in_dev_btn,
                &self.android_in_dev_chevron,
            )
        } else {
            (
                &self.in_dev_revealer,
                &self.in_dev_list,
                &self.android_in_dev_btn,
                &self.android_in_dev_chevron,
                &self.out_dev_revealer,
                &self.out_dev_list,
                &self.android_out_dev_btn,
                &self.android_out_dev_chevron,
            )
        };

        if open {
            self.close_conn_dropdown(false);
            if other_rev.reveals_child() {
                if self.motion_enabled.get() {
                    let close_dur =
                        ((160.0 / self.speed_scale.get()).round() as u32).clamp(70, 260);
                    other_rev.set_transition_duration(close_dur);
                } else {
                    other_rev.set_transition_duration(0);
                }
                other_list.remove_css_class("dd-entering");
                other_rev.set_reveal_child(false);
            }
            android_other_btn.remove_css_class("dropdown-open");
            android_other_chev.remove_css_class("expanded");

            android_target_btn.add_css_class("dropdown-open");
            android_target_chev.add_css_class("expanded");
            let open_dur = if self.motion_enabled.get() {
                let dur = ((220.0 / self.speed_scale.get()).round() as u32).clamp(100, 360);
                target_rev.set_transition_duration(dur);
                trigger_drawer_spring_entrance(target_list.upcast_ref());
                cascade_box_rows(target_list);
                dur
            } else {
                target_rev.set_transition_duration(0);
                0
            };
            target_rev.set_reveal_child(true);
            if self.is_android.get() {
                smooth_scroll_android_drawer_to_reveal(
                    &self.android_scroller,
                    target_rev.upcast_ref(),
                    &self.android_scroll_gen,
                    open_dur,
                    self.motion_enabled.get(),
                );
            }
        } else {
            self.android_scroll_gen
                .set(self.android_scroll_gen.get().wrapping_add(1));
            target_list.remove_css_class("dd-entering");
            if self.motion_enabled.get() {
                let dur = ((170.0 / self.speed_scale.get()).round() as u32).clamp(75, 280);
                target_rev.set_transition_duration(dur);
            } else {
                target_rev.set_transition_duration(0);
            }
            target_rev.set_reveal_child(false);
            android_target_btn.remove_css_class("dropdown-open");
            android_target_chev.remove_css_class("expanded");
        }
    }

    fn toggle_conn_dropdown(&self, target: ActiveConnDropdown) {
        if self.active_conn_dd.get() == target {
            self.close_conn_dropdown(false);
        } else {
            self.open_conn_dropdown(target);
        }
    }

    fn close_conn_dropdown(&self, immediate: bool) {
        let prev_origin = match self.active_conn_dd.get() {
            ActiveConnDropdown::None => self.last_popup_origin.get(),
            other => other,
        };
        let gen_id = self.conn_popup_gen.get().wrapping_add(1);
        self.conn_popup_gen.set(gen_id);
        self.active_conn_dd.set(ActiveConnDropdown::None);
        self.wifi_pill.remove_css_class("dropdown-open");
        self.bt_pill.remove_css_class("dropdown-open");
        self.wifi_arrow_icon.remove_css_class("expanded");
        self.bt_arrow_icon.remove_css_class("expanded");
        self.android_wifi_tile.remove_css_class("dropdown-open");
        self.android_bt_tile.remove_css_class("dropdown-open");
        self.android_wifi_chevron.remove_css_class("expanded");
        self.android_bt_chevron.remove_css_class("expanded");
        self.media_output_btn.remove_css_class("active");
        self.conn_dd_card.remove_css_class("dd-entering");
        self.conn_dd_card.remove_css_class("dd-morph");
        self.wifi_pw_revealer.set_reveal_child(false);
        *self.wifi_pw_ssid.borrow_mut() = None;

        // macOS centered origin-morph popup dismissal
        self.main_page.remove_css_class("popup-dimmed");
        if !self.is_android.get() {
            if immediate || !self.motion_enabled.get() || !self.conn_popup_layer.is_visible() {
                self.conn_popup_card.remove_css_class("popup-prep");
                self.conn_popup_card.remove_css_class("from-wifi");
                self.conn_popup_card.remove_css_class("from-bt");
                self.conn_popup_card.remove_css_class("from-audio");
                self.conn_popup_layer.set_visible(false);
            } else {
                let origin_cls = popup_origin_class(prev_origin);
                self.conn_popup_card.remove_css_class("popup-prep");
                self.conn_popup_card.remove_css_class("from-wifi");
                self.conn_popup_card.remove_css_class("from-bt");
                self.conn_popup_card.remove_css_class("from-audio");
                self.conn_popup_card.add_css_class(origin_cls);

                let layer = self.conn_popup_layer.clone();
                let card = self.conn_popup_card.clone();
                let gen_c = Rc::clone(&self.conn_popup_gen);
                let hide_ms = ((220.0 / self.speed_scale.get()).round() as u64).clamp(110, 360);
                glib::timeout_add_local_once(Duration::from_millis(hide_ms), move || {
                    if gen_c.get() == gen_id {
                        layer.set_visible(false);
                        card.remove_css_class("from-wifi");
                        card.remove_css_class("from-bt");
                        card.remove_css_class("from-audio");
                        card.remove_css_class("popup-prep");
                    }
                });
            }
        } else {
            self.conn_popup_layer.set_visible(false);
            if immediate {
                let prev = self.conn_dd_revealer.transition_duration();
                self.conn_dd_revealer.set_transition_duration(0);
                self.conn_dd_revealer.set_reveal_child(false);
                self.conn_dd_revealer.set_transition_duration(prev);
            } else {
                if self.motion_enabled.get() {
                    let dur = ((175.0 / self.speed_scale.get()).round() as u32).clamp(80, 290);
                    self.conn_dd_revealer.set_transition_duration(dur);
                } else {
                    self.conn_dd_revealer.set_transition_duration(0);
                }
                self.conn_dd_revealer.set_reveal_child(false);
            }
        }

        if gtk4_layer_shell::is_supported() && self.is_open.get() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }
    }

    fn open_conn_dropdown(&self, target: ActiveConnDropdown) {
        if target == ActiveConnDropdown::None {
            self.close_conn_dropdown(false);
            return;
        }

        // Collapse Android inline audio device drawers smoothly so the shade stays compact
        let close_audio_dur = if self.motion_enabled.get() {
            ((160.0 / self.speed_scale.get()).round() as u32).clamp(70, 260)
        } else {
            0
        };
        if self.out_dev_revealer.reveals_child() {
            self.out_dev_revealer
                .set_transition_duration(close_audio_dur);
            self.out_dev_list.remove_css_class("dd-entering");
            self.out_dev_revealer.set_reveal_child(false);
        }
        self.android_out_dev_btn.remove_css_class("dropdown-open");
        self.android_out_dev_chevron.remove_css_class("expanded");
        if self.in_dev_revealer.reveals_child() {
            self.in_dev_revealer
                .set_transition_duration(close_audio_dur);
            self.in_dev_list.remove_css_class("dd-entering");
            self.in_dev_revealer.set_reveal_child(false);
        }
        self.android_in_dev_btn.remove_css_class("dropdown-open");
        self.android_in_dev_chevron.remove_css_class("expanded");
        self.wifi_pw_revealer.set_reveal_child(false);
        *self.wifi_pw_ssid.borrow_mut() = None;

        let already_open_macos = !self.is_android.get() && self.conn_popup_layer.is_visible()
            && self.active_conn_dd.get() != ActiveConnDropdown::None;
        let already_revealed = self.conn_dd_revealer.reveals_child();
        let prev_target = self.active_conn_dd.get();
        let gen_id = self.conn_popup_gen.get().wrapping_add(1);
        self.conn_popup_gen.set(gen_id);
        self.active_conn_dd.set(target);
        self.last_popup_origin.set(target);

        match target {
            ActiveConnDropdown::Wifi => {
                self.wifi_pill.add_css_class("dropdown-open");
                self.wifi_arrow_icon.add_css_class("expanded");
                self.bt_pill.remove_css_class("dropdown-open");
                self.bt_arrow_icon.remove_css_class("expanded");
                self.media_output_btn.remove_css_class("active");
                self.android_wifi_tile.add_css_class("dropdown-open");
                self.android_wifi_chevron.add_css_class("expanded");
                self.android_bt_tile.remove_css_class("dropdown-open");
                self.android_bt_chevron.remove_css_class("expanded");

                self.syncing.set(true);
                self.wifi_dd_switch.set_active(self.wifi_enabled_state.get());
                self.syncing.set(false);
                self.conn_dd_stack.set_visible_child_name("wifi");
                if prev_target != ActiveConnDropdown::Wifi {
                    *self.last_wifi_sig.borrow_mut() = None;
                }
                // Show cached networks immediately without flashing, then gently refresh in background
                self.load_wifi_networks(false);
                if self.wifi_enabled_state.get() {
                    let p = self.clone();
                    glib::timeout_add_local_once(Duration::from_millis(450), move || {
                        if p.is_open.get()
                            && p.active_conn_dd.get() == ActiveConnDropdown::Wifi
                            && p.wifi_enabled_state.get()
                        {
                            p.load_wifi_networks(true);
                        }
                    });
                }
            }
            ActiveConnDropdown::Bluetooth => {
                self.bt_pill.add_css_class("dropdown-open");
                self.bt_arrow_icon.add_css_class("expanded");
                self.wifi_pill.remove_css_class("dropdown-open");
                self.wifi_arrow_icon.remove_css_class("expanded");
                self.media_output_btn.remove_css_class("active");
                self.android_bt_tile.add_css_class("dropdown-open");
                self.android_bt_chevron.add_css_class("expanded");
                self.android_wifi_tile.remove_css_class("dropdown-open");
                self.android_wifi_chevron.remove_css_class("expanded");

                self.syncing.set(true);
                self.bt_dd_switch.set_active(self.bt_powered_state.get());
                self.syncing.set(false);
                self.conn_dd_stack.set_visible_child_name("bluetooth");
                if prev_target != ActiveConnDropdown::Bluetooth {
                    *self.last_bt_sig.borrow_mut() = None;
                }
                self.load_bluetooth_devices(false);
            }
            ActiveConnDropdown::AudioOutput => {
                self.wifi_pill.remove_css_class("dropdown-open");
                self.wifi_arrow_icon.remove_css_class("expanded");
                self.bt_pill.remove_css_class("dropdown-open");
                self.bt_arrow_icon.remove_css_class("expanded");
                self.android_wifi_tile.remove_css_class("dropdown-open");
                self.android_wifi_chevron.remove_css_class("expanded");
                self.android_bt_tile.remove_css_class("dropdown-open");
                self.android_bt_chevron.remove_css_class("expanded");
                self.media_output_btn.add_css_class("active");

                self.set_audio_popup_tab(false, false);
                self.conn_dd_stack.set_visible_child_name("audio");
                self.audio_tab_bar.queue_draw();
                if self.motion_enabled.get() {
                    cascade_box_rows(&self.audio_popup_out_list);
                }
                self.sys_tx.send(SystemAction::RefreshNow);
            }
            ActiveConnDropdown::None => unreachable!(),
        }

        if !self.is_android.get() {
            let origin_cls = popup_origin_class(target);
            if already_open_macos || !self.motion_enabled.get() {
                self.conn_popup_card.remove_css_class("popup-prep");
                self.conn_popup_card.remove_css_class("from-wifi");
                self.conn_popup_card.remove_css_class("from-bt");
                self.conn_popup_card.remove_css_class("from-audio");
                self.conn_popup_layer.set_visible(true);
                self.main_page.add_css_class("popup-dimmed");
            } else {
                // Commit starting transform anchored to the trigger (Wi-Fi pill, Bluetooth pill, or
                // Media card Audio Output button), then release on paint frame 2 so the card glides
                // & scales smoothly into center while Quick Settings gently recedes behind it.
                self.conn_popup_card.add_css_class("popup-prep");
                self.conn_popup_card.remove_css_class("from-wifi");
                self.conn_popup_card.remove_css_class("from-bt");
                self.conn_popup_card.remove_css_class("from-audio");
                self.conn_popup_card.add_css_class(origin_cls);
                self.conn_popup_layer.set_visible(true);

                let card = self.conn_popup_card.clone();
                let main_p = self.main_page.clone();
                let gen_c = Rc::clone(&self.conn_popup_gen);
                let ticks = Rc::new(Cell::new(0u8));
                card.add_tick_callback(move |w, _| {
                    if gen_c.get() != gen_id {
                        return glib::ControlFlow::Break;
                    }
                    let n = ticks.get().saturating_add(1);
                    ticks.set(n);
                    if n >= 2 {
                        w.remove_css_class("popup-prep");
                        w.remove_css_class("from-wifi");
                        w.remove_css_class("from-bt");
                        w.remove_css_class("from-audio");
                        main_p.add_css_class("popup-dimmed");
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            }
            return;
        }

        if self.motion_enabled.get() {
            if !already_revealed {
                let dur = ((230.0 / self.speed_scale.get()).round() as u32).clamp(110, 380);
                self.conn_dd_revealer.set_transition_duration(dur);
                trigger_drawer_spring_entrance(self.conn_dd_card.upcast_ref());
            } else {
                // Smooth subtle morph settle when switching Wi-Fi <-> Bluetooth in-place
                let card = self.conn_dd_card.clone();
                card.add_css_class("dd-morph");
                let ticks = Rc::new(Cell::new(0u8));
                card.add_tick_callback(move |w, _| {
                    let n = ticks.get().saturating_add(1);
                    ticks.set(n);
                    if n >= 2 {
                        w.remove_css_class("dd-morph");
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            }
        } else {
            self.conn_dd_revealer.set_transition_duration(0);
        }
        self.conn_dd_revealer.set_reveal_child(true);
    }

    /// Programmatically opens an inline Control Center dropdown (`wifi`, `bluetooth`, `output`, `input`).
    pub fn open_dropdown_for_test(&self, which: &str) {
        match which {
            "wifi" => self.open_conn_dropdown(ActiveConnDropdown::Wifi),
            "bluetooth" => self.open_conn_dropdown(ActiveConnDropdown::Bluetooth),
            "output" => {
                if self.is_android.get() {
                    self.set_audio_dropdown_open(true, true);
                } else {
                    self.open_conn_dropdown(ActiveConnDropdown::AudioOutput);
                }
            }
            "input" => {
                if self.is_android.get() {
                    self.set_audio_dropdown_open(false, true);
                } else {
                    self.open_conn_dropdown(ActiveConnDropdown::AudioOutput);
                    self.set_audio_popup_tab(true, false);
                }
            }
            _ => {}
        }
    }

    fn load_wifi_networks(&self, rescan: bool) {
        self.ensure_bg_poll_running();
        if !rescan {
            clear_box(&self.wifi_dd_list);
            append_placeholder(&self.wifi_dd_list, "Loading nearby networks…");
        }
        self.wifi_dd_status.set_text(if rescan {
            "Scanning nearby networks…"
        } else {
            "Loading networks…"
        });
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let nets = list_wifi_networks(rescan);
            let _ = tx.send(DropdownBgEvent::WifiList(nets));
        });
    }

    fn load_bluetooth_devices(&self, discover: bool) {
        self.ensure_bg_poll_running();
        if !discover {
            clear_box(&self.bt_dd_list);
            append_placeholder(&self.bt_dd_list, "Loading Bluetooth devices…");
        }
        self.bt_dd_status.set_text(if discover {
            "Scanning for nearby devices…"
        } else {
            "Loading devices…"
        });
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            if discover {
                let _ = set_bluetooth_discovery(true);
                std::thread::sleep(Duration::from_millis(1600));
            }
            let devs = list_all_bluetooth_devices();
            let _ = tx.send(DropdownBgEvent::BtList(devs));
            if discover {
                std::thread::sleep(Duration::from_millis(2800));
                let devs2 = list_all_bluetooth_devices();
                let _ = tx.send(DropdownBgEvent::BtList(devs2));
                let _ = set_bluetooth_discovery(false);
            }
        });
    }

    fn submit_wifi_password(&self) {
        self.ensure_bg_poll_running();
        let Some(ssid) = self.wifi_pw_ssid.borrow().clone() else {
            return;
        };
        let pw = self.wifi_pw_entry.text().to_string();
        if pw.is_empty() {
            return;
        }
        self.wifi_pw_entry.set_text("");
        self.wifi_pw_revealer.set_reveal_child(false);
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }
        self.wifi_dd_status
            .set_text(&format!("Connecting to {ssid}…"));
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let res = connect_wifi(&ssid, Some(&pw));
            let _ = tx.send(DropdownBgEvent::WifiConnectResult {
                ssid,
                secured: true,
                res,
            });
        });
    }

    fn handle_bg_event(&self, evt: DropdownBgEvent) {
        match evt {
            DropdownBgEvent::WifiList(aps) => {
                if self.active_conn_dd.get() != ActiveConnDropdown::Wifi {
                    return;
                }
                if !self.wifi_enabled_state.get() {
                    *self.last_wifi_sig.borrow_mut() = None;
                    clear_box(&self.wifi_dd_list);
                    self.wifi_dd_status.set_text("Wi-Fi is turned off");
                    append_placeholder(&self.wifi_dd_list, "Turn on Wi-Fi to view networks");
                    return;
                }
                self.wifi_dd_status.set_text(&format!(
                    "{} network{} available",
                    aps.len(),
                    if aps.len() == 1 { "" } else { "s" }
                ));
                let sig: WifiListSig = aps
                    .iter()
                    .map(|ap| {
                        (
                            ap.ssid.clone(),
                            ap.in_use,
                            ap.strength / 25,
                            !ap.security.eq_ignore_ascii_case("open"),
                        )
                    })
                    .collect();
                let had_rows = self.last_wifi_sig.borrow().is_some();
                if self.last_wifi_sig.borrow().as_ref() == Some(&sig) {
                    return;
                }
                *self.last_wifi_sig.borrow_mut() = Some(sig);

                clear_box(&self.wifi_dd_list);
                if aps.is_empty() {
                    append_placeholder(&self.wifi_dd_list, "No nearby Wi-Fi networks found");
                    return;
                }
                let animate = self.motion_enabled.get() && !had_rows;
                for (idx, ap) in aps.into_iter().enumerate() {
                    let row_btn = new_qs_button();
                    row_btn.add_css_class("neon-qs-dd-item");
                    if ap.in_use {
                        row_btn.add_css_class("connected");
                    }

                    let hbox = GtkBox::new(Orientation::Horizontal, 9);
                    hbox.set_valign(Align::Center);

                    let icon_badge = build_dd_icon_circle(
                        QsIconKind::Wifi { strength: ap.strength },
                        ap.in_use,
                    );

                    let secured = !ap.security.eq_ignore_ascii_case("open");
                    let text_col = GtkBox::new(Orientation::Vertical, 0);
                    text_col.set_hexpand(true);
                    text_col.set_valign(Align::Center);

                    let ssid_lbl = Label::new(Some(&ap.ssid));
                    ssid_lbl.add_css_class("neon-qs-dd-name");
                    ssid_lbl.set_halign(Align::Start);
                    ssid_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    ssid_lbl.set_max_width_chars(22);

                    let sub_text = if ap.in_use {
                        "Connected"
                    } else if secured {
                        "Secured"
                    } else {
                        "Open"
                    };
                    let sub_lbl = Label::new(Some(sub_text));
                    sub_lbl.add_css_class("neon-qs-dd-sub");
                    if ap.in_use {
                        sub_lbl.add_css_class("connected");
                    }
                    sub_lbl.set_halign(Align::Start);

                    text_col.append(&ssid_lbl);
                    text_col.append(&sub_lbl);

                    hbox.append(icon_badge.widget());
                    hbox.append(&text_col);

                    if ap.in_use {
                        let check_ic = QsVectorIcon::new(QsIconKind::Check, 14);
                        check_ic.add_css_class("neon-qs-dd-check");
                        hbox.append(check_ic.widget());
                    } else if secured {
                        let lock_ic = QsVectorIcon::new(QsIconKind::Lock, 12);
                        lock_ic.widget().set_opacity(0.62);
                        hbox.append(lock_ic.widget());
                    }

                    row_btn.set_child(Some(&hbox));

                    let ssid = ap.ssid.clone();
                    let in_use = ap.in_use;
                    let p = self.clone();
                    row_btn.connect_clicked(move |_| {
                        if in_use {
                            return;
                        }
                        p.wifi_pw_revealer.set_reveal_child(false);
                        p.wifi_dd_status
                            .set_text(&format!("Connecting to {ssid}…"));
                        let tx = p.bg_tx.clone();
                        let s_clone = ssid.clone();
                        std::thread::spawn(move || {
                            let res = connect_wifi(&s_clone, None);
                            let _ = tx.send(DropdownBgEvent::WifiConnectResult {
                                ssid: s_clone,
                                secured,
                                res,
                            });
                        });
                    });

                    if animate {
                        stagger_dd_row(&row_btn, idx);
                    }
                    self.wifi_dd_list.append(&row_btn);
                }
            }
            DropdownBgEvent::WifiConnectResult { ssid, secured, res } => {
                if self.active_conn_dd.get() != ActiveConnDropdown::Wifi {
                    return;
                }
                match res {
                    Ok(()) => {
                        self.wifi_dd_status
                            .set_text(&format!("Connected to {ssid}"));
                        self.wifi_pw_revealer.set_reveal_child(false);
                        *self.wifi_pw_ssid.borrow_mut() = None;
                        self.sys_tx.send(SystemAction::RefreshNow);
                        self.load_wifi_networks(false);
                    }
                    Err(err) => {
                        if secured {
                            *self.wifi_pw_ssid.borrow_mut() = Some(ssid.clone());
                            self.wifi_pw_entry
                                .set_placeholder_text(Some(&format!("Password for {ssid}")));
                            self.wifi_pw_revealer.set_reveal_child(true);
                            if gtk4_layer_shell::is_supported() {
                                self.window.set_keyboard_mode(KeyboardMode::Exclusive);
                            }
                            self.wifi_pw_entry.grab_focus();
                            self.wifi_dd_status
                                .set_text(&format!("Enter password for {ssid}"));
                        } else {
                            let short: String = err.chars().take(34).collect();
                            self.wifi_dd_status.set_text(&short);
                        }
                    }
                }
            }
            DropdownBgEvent::BtList(devs) => {
                if self.active_conn_dd.get() != ActiveConnDropdown::Bluetooth {
                    return;
                }
                if !self.bt_powered_state.get() {
                    *self.last_bt_sig.borrow_mut() = None;
                    clear_box(&self.bt_dd_list);
                    self.bt_dd_status.set_text("Bluetooth is turned off");
                    append_placeholder(&self.bt_dd_list, "Turn on Bluetooth to view devices");
                    return;
                }
                self.bt_dd_status.set_text(&format!(
                    "{} device{} found",
                    devs.len(),
                    if devs.len() == 1 { "" } else { "s" }
                ));
                let sig: BtListSig = devs
                    .iter()
                    .map(|d| (d.object_path.clone(), d.name.clone(), d.connected, d.paired))
                    .collect();
                let had_rows = self.last_bt_sig.borrow().is_some();
                if self.last_bt_sig.borrow().as_ref() == Some(&sig) {
                    return;
                }
                *self.last_bt_sig.borrow_mut() = Some(sig);

                clear_box(&self.bt_dd_list);
                if devs.is_empty() {
                    append_bt_empty_state(&self.bt_dd_list, "No paired devices available");
                    return;
                }
                let animate = self.motion_enabled.get() && !had_rows;
                for (idx, dev) in devs.into_iter().enumerate() {
                    let row_btn = new_qs_button();
                    row_btn.add_css_class("neon-qs-dd-item");
                    if dev.connected {
                        row_btn.add_css_class("connected");
                    }

                    let hbox = GtkBox::new(Orientation::Horizontal, 9);
                    hbox.set_valign(Align::Center);

                    let icon_badge = build_dd_icon_circle(
                        QsIconKind::from_bt_hint(dev.icon.as_deref()),
                        dev.connected,
                    );

                    let text_col = GtkBox::new(Orientation::Vertical, 0);
                    text_col.set_hexpand(true);
                    text_col.set_valign(Align::Center);

                    let name_lbl = Label::new(Some(&dev.name));
                    name_lbl.add_css_class("neon-qs-dd-name");
                    name_lbl.set_halign(Align::Start);
                    name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                    name_lbl.set_max_width_chars(22);

                    let state_text = if dev.connected {
                        "Connected"
                    } else if dev.paired {
                        "Paired"
                    } else {
                        "Available"
                    };
                    let state_lbl = Label::new(Some(state_text));
                    state_lbl.add_css_class("neon-qs-dd-sub");
                    if dev.connected {
                        state_lbl.add_css_class("connected");
                    }
                    state_lbl.set_halign(Align::Start);

                    text_col.append(&name_lbl);
                    text_col.append(&state_lbl);

                    hbox.append(icon_badge.widget());
                    hbox.append(&text_col);
                    if dev.connected {
                        let check_ic = QsVectorIcon::new(QsIconKind::Check, 14);
                        check_ic.add_css_class("neon-qs-dd-check");
                        hbox.append(check_ic.widget());
                    }
                    row_btn.set_child(Some(&hbox));

                    let obj_path = dev.object_path.clone();
                    let name = dev.name.clone();
                    let connected = dev.connected;
                    let paired = dev.paired;
                    let p = self.clone();
                    row_btn.connect_clicked(move |_| {
                        let verb = if connected {
                            "Disconnecting"
                        } else if paired {
                            "Connecting"
                        } else {
                            "Pairing"
                        };
                        p.bt_dd_status.set_text(&format!("{verb} {name}…"));
                        let tx = p.bg_tx.clone();
                        let path_c = obj_path.clone();
                        let name_c = name.clone();
                        std::thread::spawn(move || {
                            let res = if connected {
                                set_device_connected(&path_c, false)
                            } else if paired {
                                set_device_connected(&path_c, true)
                            } else {
                                pair_device(&path_c)
                                    .and_then(|()| set_device_connected(&path_c, true))
                            };
                            let _ = tx.send(DropdownBgEvent::BtActionResult { name: name_c, res });
                        });
                    });

                    if animate {
                        stagger_dd_row(&row_btn, idx);
                    }
                    self.bt_dd_list.append(&row_btn);
                }
            }
            DropdownBgEvent::BtActionResult { name, res } => {
                if self.active_conn_dd.get() != ActiveConnDropdown::Bluetooth {
                    return;
                }
                match res {
                    Ok(()) => self.bt_dd_status.set_text(&format!("Updated {name}")),
                    Err(err) => {
                        let brief: String = err.chars().take(48).collect();
                        self.bt_dd_status.set_text(&brief);
                    }
                }
                self.sys_tx.send(SystemAction::RefreshNow);
                self.load_bluetooth_devices(false);
            }
        }
    }

    fn rebuild_audio_device_list(&self, is_output: bool, devices: &[AudioSink]) {
        let sig: AudioDeviceSig = devices
            .iter()
            .map(|d| (d.id, d.name.clone(), d.is_default))
            .collect();
        let cache = if is_output {
            &self.last_sinks_sig
        } else {
            &self.last_sources_sig
        };
        if *cache.borrow() == sig {
            return;
        }
        *cache.borrow_mut() = sig;

        let list = if is_output {
            &self.out_dev_list
        } else {
            &self.in_dev_list
        };
        clear_box(list);

        if devices.is_empty() {
            append_placeholder(
                list,
                if is_output {
                    "No output devices detected"
                } else {
                    "No input devices detected"
                },
            );
            return;
        }

        let icon_kind = if is_output {
            QsIconKind::SpeakerSmall
        } else {
            QsIconKind::MicSmall
        };

        for dev in devices {
            let btn = new_qs_button();
            btn.add_css_class("neon-qs-device-item");
            if dev.is_default {
                btn.add_css_class("active");
            }
            btn.set_tooltip_text(Some(&dev.name));

            let row = GtkBox::new(Orientation::Horizontal, 9);
            row.set_valign(Align::Center);

            let icon_wrap = QsCircleBadge::new(Some(icon_kind), 28, 16);
            icon_wrap.add_css_class("neon-qs-device-icon-circle");

            let lbl = Label::new(Some(&dev.name));
            lbl.add_css_class("neon-qs-device-item-lbl");
            lbl.set_hexpand(true);
            lbl.set_halign(Align::Start);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            lbl.set_max_width_chars(24);
            row.append(icon_wrap.widget());
            row.append(&lbl);

            if dev.is_default {
                let check = QsVectorIcon::new(QsIconKind::Check, 13);
                check.add_css_class("neon-qs-dd-check");
                row.append(check.widget());
            }
            btn.set_child(Some(&row));

            let dev_id = dev.id;
            let dev_name = dev.name.clone();
            let p = self.clone();
            let android_pill_lbl = if is_output {
                self.android_out_dev_lbl.clone()
            } else {
                self.android_in_dev_lbl.clone()
            };
            btn.connect_clicked(move |_| {
                let short = compact_audio_device_name(&dev_name);
                android_pill_lbl.set_text(&short);
                p.set_audio_dropdown_open(is_output, false);
                if is_output {
                    p.sys_tx.send(SystemAction::SetDefaultSink(dev_id));
                } else {
                    p.sys_tx.send(SystemAction::SetDefaultSource(dev_id));
                }
            });
            list.append(&btn);
        }
    }

    fn rebuild_audio_popup_list(
        &self,
        is_output: bool,
        devices: &[AudioSink],
        effective_pct: u32,
        muted: bool,
    ) {
        let base_sig: AudioDeviceSig = devices
            .iter()
            .map(|d| (d.id, d.name.clone(), d.is_default))
            .collect();
        let had_rows = if is_output {
            let next = (base_sig, effective_pct, muted);
            let prev = self.last_popup_sinks_sig.borrow().clone();
            if prev.as_ref() == Some(&next) {
                return;
            }
            *self.last_popup_sinks_sig.borrow_mut() = Some(next);
            prev.is_some()
        } else {
            let next = (base_sig, muted);
            let prev = self.last_popup_sources_sig.borrow().clone();
            if prev.as_ref() == Some(&next) {
                return;
            }
            *self.last_popup_sources_sig.borrow_mut() = Some(next);
            prev.is_some()
        };

        let list = if is_output {
            &self.audio_popup_out_list
        } else {
            &self.audio_popup_in_list
        };
        clear_box(list);

        if devices.is_empty() {
            append_popup_empty_state(
                list,
                if is_output {
                    QsIconKind::AudioOutput
                } else {
                    QsIconKind::Mic
                },
                if is_output {
                    "No output devices detected"
                } else {
                    "No input devices detected"
                },
            );
            return;
        }

        let animate = self.motion_enabled.get()
            && !had_rows
            && self.active_conn_dd.get() == ActiveConnDropdown::AudioOutput;
        for (idx, dev) in devices.iter().enumerate() {
            let row_btn = new_qs_button();
            row_btn.add_css_class("neon-qs-dd-item");
            if dev.is_default {
                row_btn.add_css_class("connected");
            }
            row_btn.set_tooltip_text(Some(&dev.name));

            let hbox = GtkBox::new(Orientation::Horizontal, 9);
            hbox.set_valign(Align::Center);

            let icon_kind = audio_device_icon_kind(&dev.name, is_output);
            let icon_badge = build_dd_icon_circle(icon_kind, dev.is_default);

            let text_col = GtkBox::new(Orientation::Vertical, 0);
            text_col.set_hexpand(true);
            text_col.set_valign(Align::Center);

            let name_lbl = Label::new(Some(&dev.name));
            name_lbl.add_css_class("neon-qs-dd-name");
            name_lbl.set_halign(Align::Start);
            name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            name_lbl.set_max_width_chars(22);

            let state_text = if dev.is_default {
                if is_output {
                    if muted {
                        format!("Muted · {effective_pct}%")
                    } else {
                        format!("Active · {effective_pct}%")
                    }
                } else if muted {
                    "Muted".to_string()
                } else {
                    "Active".to_string()
                }
            } else {
                "Available".to_string()
            };
            let state_lbl = Label::new(Some(&state_text));
            state_lbl.add_css_class("neon-qs-dd-sub");
            if dev.is_default {
                state_lbl.add_css_class("connected");
            }
            state_lbl.set_halign(Align::Start);

            text_col.append(&name_lbl);
            text_col.append(&state_lbl);

            hbox.append(icon_badge.widget());
            hbox.append(&text_col);
            if dev.is_default {
                let check_ic = QsVectorIcon::new(QsIconKind::Check, 14);
                check_ic.add_css_class("neon-qs-dd-check");
                hbox.append(check_ic.widget());
            }
            row_btn.set_child(Some(&hbox));

            let dev_id = dev.id;
            let dev_name = dev.name.clone();
            let p = self.clone();
            let android_pill_lbl = if is_output {
                self.android_out_dev_lbl.clone()
            } else {
                self.android_in_dev_lbl.clone()
            };
            row_btn.connect_clicked(move |_| {
                android_pill_lbl.set_text(&compact_audio_device_name(&dev_name));
                if is_output {
                    p.sys_tx.send(SystemAction::SetDefaultSink(dev_id));
                } else {
                    p.sys_tx.send(SystemAction::SetDefaultSource(dev_id));
                }
            });

            if animate {
                stagger_dd_row(&row_btn, idx);
            }
            list.append(&row_btn);
        }
        if self.active_conn_dd.get() == ActiveConnDropdown::AudioOutput {
            self.sync_audio_swipe_geometry();
        }
    }

    fn notify_state_change(&self, open: bool) {
        for cb in self.on_state_listeners.borrow().iter() {
            cb(open);
        }
    }

    fn refresh_brightness(&self) {
        let allow_slider = self.control_center_cfg.borrow().show_brightness_slider;
        if let Some(pct) = read_backlight_percent() {
            self.has_backlight.set(true);
            self.brightness_pill.widget().set_visible(allow_slider);
            self.android_brightness_card.set_visible(allow_slider);
            self.android_scroller.set_min_content_height(if allow_slider {
                ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS
            } else {
                ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS
            });
            self.syncing.set(true);
            self.brightness_pill.set_value(f64::from(pct));
            self.android_brightness_scale.set_value(f64::from(pct));
            self.android_brightness_pct.set_text(&format!("{pct}%"));
            self.syncing.set(false);
        } else {
            self.has_backlight.set(false);
            self.brightness_pill.widget().set_visible(false);
            self.android_brightness_card.set_visible(false);
            self.android_scroller
                .set_min_content_height(ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS);
        }
        self.sync_hero_row_visibility();
    }

    fn sync_hero_row_visibility(&self) {
        let cfg = self.control_center_cfg.borrow();
        let show_br = cfg.show_brightness_slider && self.has_backlight.get();
        let any_slider = show_br || cfg.show_volume_slider || cfg.show_mic_slider;
        self.brightness_pill.widget().set_visible(show_br);
        self.volume_pill.widget().set_visible(cfg.show_volume_slider);
        self.mic_pill.widget().set_visible(cfg.show_mic_slider);
        self.sliders_pair.set_visible(any_slider);
        self.media_card.set_visible(cfg.show_media);
        self.hero_row.set_visible(cfg.show_media || any_slider);
        self.hero_row.set_homogeneous(cfg.show_media && any_slider);
    }

    /// Applies user Control Center customization live without restarting `neon-shell` or compositor.
    pub fn apply_control_center_config(&self, cfg: &neon_config::ControlCenterConfig) {
        if self.last_cc_cfg.borrow().as_ref() == Some(cfg) {
            return;
        }
        *self.control_center_cfg.borrow_mut() = cfg.clone();
        *self.last_cc_cfg.borrow_mut() = Some(cfg.clone());

        // Header & Notifications switcher tab
        let show_bat = self.has_battery.get() && cfg.show_battery;
        self.header_battery_box.set_visible(show_bat);
        self.android_battery_pill.set_visible(show_bat);
        self.panel_switch_bar
            .widget()
            .set_visible(cfg.show_notifications_tab);
        if !cfg.show_notifications_tab && self.showing_notifications.get() {
            self.set_macos_tab(false, false);
        }

        // Connectivity pills
        self.conn_section.set_visible(cfg.show_connectivity);
        if !cfg.show_connectivity
            && matches!(
                self.active_conn_dd.get(),
                ActiveConnDropdown::Wifi | ActiveConnDropdown::Bluetooth
            )
        {
            self.close_conn_dropdown(false);
        }

        // Hero row (Media + Brightness / Volume / Mic sliders)
        self.sync_hero_row_visibility();
        if !cfg.show_media
            && !cfg.show_volume_slider
            && !cfg.show_mic_slider
            && self.active_conn_dd.get() == ActiveConnDropdown::AudioOutput
        {
            self.close_conn_dropdown(false);
        }

        // macOS quick toggle grid: dynamically re-pack visible tiles into 4-slot rows
        let all_tiles: [gtk4::Widget; 11] = [
            self.airplane_cell.clone().upcast(),
            self.hotspot_cell.clone().upcast(),
            self.dnd_btn.clone().upcast(),
            self.dark_mode_cell.clone().upcast(),
            self.shot_cell.clone().upcast(),
            self.displays_cell.clone().upcast(),
            self.low_power_cell.clone().upcast(),
            self.tiling_cell.clone().upcast(),
            self.tiling_layout_cell.clone().upcast(),
            self.mic_toggle_cell.clone().upcast(),
            self.settings_cell.clone().upcast(),
        ];
        for widget in &all_tiles {
            if let Some(parent) = widget.parent().and_downcast::<GtkBox>() {
                parent.remove(widget);
            }
        }
        while let Some(row) = self.toggles_grid_box.first_child() {
            if let Some(row_box) = row.downcast_ref::<GtkBox>() {
                while let Some(child) = row_box.first_child() {
                    row_box.remove(&child);
                }
            }
            self.toggles_grid_box.remove(&row);
        }

        let plan = plan_toggle_rows(cfg);
        let tile_widget = |id: QsTileId| -> gtk4::Widget {
            match id {
                QsTileId::Airplane => self.airplane_cell.clone().upcast(),
                QsTileId::Hotspot => self.hotspot_cell.clone().upcast(),
                QsTileId::Focus => self.dnd_btn.clone().upcast(),
                QsTileId::DarkMode => self.dark_mode_cell.clone().upcast(),
                QsTileId::Record => self.shot_cell.clone().upcast(),
                QsTileId::Displays => self.displays_cell.clone().upcast(),
                QsTileId::LowPower => self.low_power_cell.clone().upcast(),
                QsTileId::Tiling => self.tiling_cell.clone().upcast(),
                QsTileId::TilingLayout => self.tiling_layout_cell.clone().upcast(),
                QsTileId::MicMute => self.mic_toggle_cell.clone().upcast(),
                QsTileId::Settings => self.settings_cell.clone().upcast(),
            }
        };

        for row_plan in &plan {
            let row_box = GtkBox::new(Orientation::Horizontal, 8);
            row_box.set_homogeneous(true);
            row_box.set_hexpand(true);
            if row_plan.focus {
                if row_plan.tiles.is_empty() {
                    row_box.append(&self.dnd_btn);
                } else {
                    let left_pair = GtkBox::new(Orientation::Horizontal, 8);
                    left_pair.set_homogeneous(true);
                    left_pair.set_hexpand(true);
                    for id in &row_plan.tiles {
                        left_pair.append(&tile_widget(*id));
                    }
                    for _ in row_plan.tiles.len()..2 {
                        let spacer = GtkBox::new(Orientation::Horizontal, 0);
                        spacer.set_hexpand(true);
                        left_pair.append(&spacer);
                    }
                    row_box.append(&left_pair);
                    row_box.append(&self.dnd_btn);
                }
            } else {
                for id in &row_plan.tiles {
                    row_box.append(&tile_widget(*id));
                }
                for _ in row_plan.tiles.len()..4 {
                    let spacer = GtkBox::new(Orientation::Horizontal, 0);
                    spacer.set_hexpand(true);
                    row_box.append(&spacer);
                }
            }
            self.toggles_grid_box.append(&row_box);
        }
        self.toggles_grid_box.set_visible(!plan.is_empty());

        // Power modes bar
        self.pm_pill_bar.widget().set_visible(cfg.show_power_mode);

        // Android 16 QS shade parity
        let show_br = cfg.show_brightness_slider && self.has_backlight.get();
        self.android_brightness_card.set_visible(show_br);
        let android_tall = show_br && cfg.show_connectivity && (cfg.show_volume_slider || cfg.show_mic_slider);
        self.android_scroller.set_min_content_height(if android_tall {
            ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS
        } else {
            240
        });
        self.android_conn_section.set_visible(cfg.show_connectivity);
        self.android_dark_tile_btn.set_visible(cfg.tile_dark_mode);
        self.android_tiling_tile_btn.set_visible(cfg.tile_tiling);
        self.android_row2
            .set_visible(cfg.tile_dark_mode || cfg.tile_tiling);
        self.android_row2
            .set_homogeneous(cfg.tile_dark_mode && cfg.tile_tiling);
        self.android_layout_tile_btn
            .set_visible(cfg.tile_tiling_layout);
        self.android_shot_tile_btn.set_visible(cfg.tile_record);
        self.android_row3
            .set_visible(cfg.tile_tiling_layout || cfg.tile_record);
        self.android_row3
            .set_homogeneous(cfg.tile_tiling_layout && cfg.tile_record);
        self.android_grid.set_visible(
            cfg.show_connectivity
                || cfg.tile_dark_mode
                || cfg.tile_tiling
                || cfg.tile_tiling_layout
                || cfg.tile_record,
        );
        self.android_out_box.set_visible(cfg.show_volume_slider);
        self.android_in_box.set_visible(cfg.show_mic_slider);
        self.android_audio_divider
            .set_visible(cfg.show_volume_slider && cfg.show_mic_slider);
        self.android_audio_card
            .set_visible(cfg.show_volume_slider || cfg.show_mic_slider);
        self.android_pm_track.set_visible(cfg.show_power_mode);
        self.android_footer_settings_btn
            .set_visible(cfg.tile_settings);

        self.sync_swipe_geometry();
    }

    pub fn update_appearance(&self, appearance: &AppearanceInfo) {
        let light = appearance.theme == "neon_light" || appearance.theme == "light";
        let accent = parse_hex_rgb_f64(&appearance.accent_color);
        self.is_light_theme.set(light);
        self.accent_rgb.set(accent);
        self.clock_24h.set(appearance.clock_24h);
        self.brightness_pill.set_theme(light, accent);
        self.volume_pill.set_theme(light, accent);
        self.mic_pill.set_theme(light, accent);
        self.pm_pill_bar.queue_draw();
        self.panel_switch_bar.queue_draw();
        self.audio_tab_bar.queue_draw();
        self.nc_clear_icon.widget().queue_draw();
        self.nc_empty_icon.widget().queue_draw();
        self.media_art_area.queue_draw();
        if self.is_android.get() && self.is_open.get() {
            self.sync_android_clock_if_changed();
        }
        if light {
            self.dark_mode_btn.remove_css_class("active");
            self.android_dark_tile_btn.remove_css_class("active");
            self.android_dark_sub.set_text("Off");
        } else {
            self.dark_mode_btn.add_css_class("active");
            self.android_dark_tile_btn.add_css_class("active");
            self.android_dark_sub.set_text("On");
        }
    }

    /// Syncs the compact Auto-Tiling & Layout tiles (both macOS and Android views) with live compositor state.
    pub fn update_window_behavior(&self, wb: &WindowBehaviorInfo) {
        let layout = if wb.tiling_layout.eq_ignore_ascii_case("master_stack") {
            "master_stack"
        } else {
            "dwindle"
        };
        self.auto_tiling_enabled.set(wb.auto_tiling);
        *self.tiling_layout_name.borrow_mut() = layout.to_string();
        sync_tiling_tiles_ui(
            &self.tiling_btn,
            &self.tiling_layout_btn,
            &self.tiling_layout_icon,
            wb.auto_tiling,
            layout,
        );
        sync_android_tiling_tiles_ui(
            &self.android_tiling_tile_btn,
            &self.android_tiling_sub,
            &self.android_layout_tile_btn,
            &self.android_layout_icon,
            &self.android_layout_sub,
            wb.auto_tiling,
            layout,
        );
    }

    pub fn update_system(&self, snap: &SystemSnapshot) {
        // Avoid mutating dozens of hidden GTK widgets every 2s while Quick Settings is closed;
        // stash the latest snapshot and flush it instantaneously in `open()`.
        if !self.is_open.get() && !self.window.is_visible() {
            let mut stashed = snap.clone();
            let (effective_pct, keep_edit) = neon_system::audio::resolve_volume_edit_guard(
                f64::from(stashed.audio.volume_percent()),
                self.last_vol_edit.get(),
                std::time::Instant::now(),
            );
            if keep_edit {
                stashed.audio.volume = (effective_pct / 100.0) as f32;
            } else {
                self.last_vol_edit.set(None);
            }
            *self.pending_system_snapshot.borrow_mut() = Some(stashed);
            return;
        }
        *self.pending_system_snapshot.borrow_mut() = None;
        self.apply_system_snapshot(snap);
    }

    fn apply_system_snapshot(&self, snap: &SystemSnapshot) {
        self.syncing.set(true);

        // Header battery (macOS + Android)
        self.has_battery.set(snap.power.has_battery);
        let allow_battery = self.control_center_cfg.borrow().show_battery;
        if snap.power.has_battery {
            let pct = snap.power.battery_percentage.round().clamp(0.0, 100.0) as u8;
            let charging = matches!(
                snap.power.battery_state,
                BatteryState::Charging | BatteryState::PendingCharge
            );
            let bat_kind = QsIconKind::Battery { pct, charging };
            let pct_text = format!("{pct}%");
            self.header_battery_icon.set_kind(bat_kind);
            self.header_battery_lbl.set_text(&pct_text);
            self.header_battery_box.set_visible(allow_battery);
            self.android_battery_icon.set_kind(bat_kind);
            self.android_battery_lbl.set_text(&pct_text);
            self.android_battery_pill.set_visible(allow_battery);
        } else {
            self.header_battery_box.set_visible(false);
            self.android_battery_pill.set_visible(false);
        }

        // Sync Do Not Disturb / Focus pill live
        sync_dnd_focus_ui(
            &self.dnd_btn,
            &self.dnd_icon,
            &self.dnd_sub,
            self.notif_store.is_do_not_disturb(),
        );

        // Sync Airplane Mode & Hotspot tiles live
        let airplane_on = !snap.network.wifi_enabled && !snap.bluetooth.powered;
        if airplane_on {
            self.airplane_btn.add_css_class("active");
        } else {
            self.airplane_btn.remove_css_class("active");
        }
        self.hotspot_active_state.set(snap.network.hotspot_active);
        if snap.network.hotspot_active {
            self.hotspot_btn.add_css_class("active");
        } else {
            self.hotspot_btn.remove_css_class("active");
        }

        // Live MPRIS Media Player card
        self.apply_media_status(&snap.media);

        // Wi-Fi tile + inline dropdown switch & live signal/off icon (macOS + Android)
        self.wifi_enabled_state.set(snap.network.wifi_enabled);
        self.wifi_main_btn.set_sensitive(snap.network.available);
        self.android_wifi_main_btn.set_sensitive(snap.network.available);
        self.wifi_dd_switch.set_active(snap.network.wifi_enabled);
        if snap.network.wifi_enabled {
            let strength = snap.network.wifi_strength.unwrap_or(100);
            let wifi_kind = QsIconKind::Wifi { strength };
            self.wifi_icon.set_kind(wifi_kind);
            self.android_wifi_icon.set_kind(wifi_kind);
            self.wifi_dd_head_icon.set_kind(wifi_kind);
            self.wifi_pill.add_css_class("active");
            self.android_wifi_tile.add_css_class("active");
            let sub = snap.network.primary_name.as_deref().unwrap_or("On");
            self.wifi_sub.set_text(sub);
            self.android_wifi_sub.set_text(sub);
        } else {
            self.wifi_icon.set_kind(QsIconKind::WifiOff);
            self.android_wifi_icon.set_kind(QsIconKind::WifiOff);
            self.wifi_dd_head_icon.set_kind(QsIconKind::WifiOff);
            self.wifi_pill.remove_css_class("active");
            self.android_wifi_tile.remove_css_class("active");
            self.wifi_sub.set_text("Off");
            self.android_wifi_sub.set_text("Off");
        }

        // Bluetooth tile + inline dropdown switch & live on/connected/off icon (macOS + Android)
        self.bt_powered_state.set(snap.bluetooth.powered);
        self.bt_main_btn.set_sensitive(snap.bluetooth.available);
        self.android_bt_main_btn.set_sensitive(snap.bluetooth.available);
        self.bt_dd_switch.set_active(snap.bluetooth.powered);
        if snap.bluetooth.powered {
            self.bt_pill.add_css_class("active");
            self.android_bt_tile.add_css_class("active");
            let connected: Vec<&str> = snap
                .bluetooth
                .devices
                .iter()
                .filter(|d| d.connected)
                .map(|d| d.name.as_str())
                .collect();
            let bt_kind = if connected.is_empty() {
                QsIconKind::Bluetooth
            } else {
                QsIconKind::BluetoothConnected
            };
            self.bt_icon.set_kind(bt_kind);
            self.android_bt_icon.set_kind(bt_kind);
            self.bt_dd_head_icon.set_kind(bt_kind);
            let sub = match connected.len() {
                0 => "On".to_string(),
                1 => connected[0].to_string(),
                n => format!("{n} Connected"),
            };
            self.bt_sub.set_text(&sub);
            self.android_bt_sub.set_text(&sub);
        } else {
            self.bt_icon.set_kind(QsIconKind::BluetoothOff);
            self.android_bt_icon.set_kind(QsIconKind::BluetoothOff);
            self.bt_dd_head_icon.set_kind(QsIconKind::BluetoothOff);
            self.bt_pill.remove_css_class("active");
            self.android_bt_tile.remove_css_class("active");
            self.bt_sub.set_text("Off");
            self.android_bt_sub.set_text("Off");
        }

        // Audio Output + Output Device Dropdown & Origin-Morph Popup (macOS + Android)
        if snap.audio.available {
            let sink = snap
                .audio
                .default_sink_name
                .as_deref()
                .unwrap_or("Speakers");
            let short_sink = compact_audio_device_name(sink);
            self.media_output_btn.set_tooltip_text(None);
            self.android_audio_card.set_tooltip_text(None);
            self.android_out_dev_lbl.set_text(&short_sink);
            self.android_out_dev_btn
                .set_sensitive(!snap.audio.sinks.is_empty());
            self.rebuild_audio_device_list(true, &snap.audio.sinks);

            let (effective_pct, keep_edit) = neon_system::audio::resolve_volume_edit_guard(
                f64::from(snap.audio.volume_percent()),
                self.last_vol_edit.get(),
                std::time::Instant::now(),
            );
            if !keep_edit {
                self.last_vol_edit.set(None);
            }
            let pct = effective_pct.round() as u32;
            self.audio_out_count.set(snap.audio.sinks.len());
            self.audio_out_meta.set((pct, snap.audio.muted, true));
            self.rebuild_audio_popup_list(true, &snap.audio.sinks, pct, snap.audio.muted);
            let vol_text = format!("{pct}%");
            self.volume_scale.set_value(f64::from(pct));
            self.vol_pct_label.set_text(&vol_text);
            self.volume_pill.set_value(f64::from(pct));
            self.volume_pill.set_muted(snap.audio.muted);
            self.android_volume_scale.set_value(f64::from(pct));
            self.android_vol_pct.set_text(&vol_text);
            let icon = if snap.audio.muted || pct == 0 {
                QsIconKind::SpeakerMuted
            } else if pct >= 35 {
                QsIconKind::SpeakerHigh
            } else {
                QsIconKind::SpeakerLow
            };
            self.volume_pill.set_icon(icon);
            self.android_mute_icon.set_kind(icon);
            if snap.audio.muted {
                self.android_mute_btn.add_css_class("muted");
            } else {
                self.android_mute_btn.remove_css_class("muted");
            }

            // Audio Input + Input Device Dropdown & Popup Input Tab (macOS + Android)
            let source = snap
                .audio
                .default_source_name
                .as_deref()
                .unwrap_or("Microphone");
            let short_source = compact_audio_device_name(source);
            self.mic_card.set_tooltip_text(None);
            self.android_in_dev_lbl.set_text(&short_source);
            self.android_in_dev_btn
                .set_sensitive(!snap.audio.sources.is_empty());
            self.rebuild_audio_device_list(false, &snap.audio.sources);

            let mic_pct = snap.audio.mic_volume_percent();
            self.audio_in_count.set(snap.audio.sources.len());
            self.audio_in_meta
                .set((mic_pct, snap.audio.mic_muted, true));
            self.rebuild_audio_popup_list(false, &snap.audio.sources, mic_pct, snap.audio.mic_muted);
            let mic_text = format!("{mic_pct}%");
            self.mic_scale.set_value(f64::from(mic_pct));
            self.mic_pct_label.set_text(&mic_text);
            self.mic_pill.set_value(f64::from(mic_pct));
            self.mic_pill.set_muted(snap.audio.mic_muted);
            self.android_mic_scale.set_value(f64::from(mic_pct));
            self.android_mic_pct.set_text(&mic_text);
            let mic_icon = if snap.audio.mic_muted || mic_pct == 0 {
                QsIconKind::MicMuted
            } else {
                QsIconKind::Mic
            };
            self.mic_pill.set_icon(mic_icon);
            self.mic_mute_icon.set_kind(mic_icon);
            self.mic_toggle_icon.set_kind(mic_icon);
            self.android_mic_mute_icon.set_kind(mic_icon);
            if snap.audio.mic_muted {
                self.mic_mute_btn.add_css_class("muted");
                self.mic_toggle_btn.remove_css_class("qs-accent-blue");
                self.mic_toggle_btn.add_css_class("qs-accent-red");
                self.mic_toggle_btn.add_css_class("active");
                self.android_mic_mute_btn.add_css_class("muted");
            } else {
                self.mic_mute_btn.remove_css_class("muted");
                self.mic_toggle_btn.remove_css_class("qs-accent-red");
                self.mic_toggle_btn.add_css_class("qs-accent-blue");
                self.mic_toggle_btn.remove_css_class("active");
                self.android_mic_mute_btn.remove_css_class("muted");
            }
            self.sync_audio_popup_header();
        } else {
            self.vol_pct_label.set_text("—");
            self.mic_pct_label.set_text("—");
            self.android_vol_pct.set_text("—");
            self.android_mic_pct.set_text("—");
            self.android_out_dev_lbl.set_text("Unavailable");
            self.android_in_dev_lbl.set_text("Unavailable");
            self.audio_out_count.set(0);
            self.audio_in_count.set(0);
            self.audio_out_meta.set((0, false, false));
            self.audio_in_meta.set((0, false, false));
            self.rebuild_audio_popup_list(true, &[], 0, false);
            self.rebuild_audio_popup_list(false, &[], 0, false);
            self.sync_audio_popup_header();
        }

        // Power Mode pill bar (macOS + Android) + Low Power circle
        let active_prof = snap
            .power
            .active_profile
            .as_deref()
            .unwrap_or("balanced");
        *self.active_power_profile.borrow_mut() = active_prof.to_string();
        if active_prof.eq_ignore_ascii_case("power-saver") {
            self.low_power_btn.add_css_class("active");
        } else {
            self.low_power_btn.remove_css_class("active");
        }
        self.pm_pill_bar
            .set_active(power_profile_index(active_prof), self.is_open.get());
        set_active_power_seg(
            &self.android_pm_saver_btn,
            &self.android_pm_balanced_btn,
            &self.android_pm_perf_btn,
            active_prof,
        );

        self.syncing.set(false);
    }

    fn apply_media_status(&self, media: &MediaStatus) {
        *self.media_bus_name.borrow_mut() = media.bus_name.clone();
        let has_player = media.available;
        self.media_prev_btn.set_sensitive(has_player);
        self.media_play_btn.set_sensitive(has_player);
        self.media_next_btn.set_sensitive(has_player);

        let title = media
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if has_player { "Media Ready" } else { "Not Playing" });
        let subtitle = format_media_subtitle(
            media.artist.as_deref(),
            media.player_name.as_deref(),
            has_player,
        );
        self.media_title_lbl.set_text(title);
        self.media_sub_lbl.set_text(&subtitle);
        self.media_play_icon.set_kind(if media.playing {
            QsIconKind::Pause
        } else {
            QsIconKind::Play
        });

        let next_art = media.art_path.as_deref().map(str::to_string);
        if *self.media_art_path.borrow() != next_art {
            let loaded = next_art
                .as_deref()
                .and_then(|p| gdk_pixbuf::Pixbuf::from_file_at_scale(p, 128, 128, true).ok());
            *self.media_art_path.borrow_mut() = next_art;
            *self.media_art_pixbuf.borrow_mut() = loaded;
            self.media_art_area.queue_draw();
        }
    }
}

/// Triggers a clean, zero-overshoot smooth entrance (`translateY(-4px) scale(0.99) -> 1.0`),
/// waiting 2 paint frames so GTK4 commits frame 0 inside a newly-revealed `GtkRevealer` first.
fn trigger_drawer_spring_entrance(widget: &gtk4::Widget) {
    widget.add_css_class("dd-entering");
    let ticks = Rc::new(Cell::new(0u8));
    widget.add_tick_callback(move |w, _| {
        let n = ticks.get().saturating_add(1);
        ticks.set(n);
        if n >= 2 {
            w.remove_css_class("dd-entering");
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// Applies subtle, monotonic staggered entrance to a dropdown list row and cleans up its
/// `dd-stagger-*` delay class immediately after arrival so subsequent hover/click has 0ms lag.
fn stagger_dd_row(btn: &Button, idx: usize) {
    let slot = idx.min(5);
    let stagger_class = format!("dd-stagger-{slot}");
    for i in 0..=5 {
        btn.remove_css_class(&format!("dd-stagger-{i}"));
    }
    btn.add_css_class(&stagger_class);
    btn.add_css_class("dd-row-enter");
    let ticks = Rc::new(Cell::new(0u8));
    btn.add_tick_callback(move |w, _| {
        let n = ticks.get().saturating_add(1);
        ticks.set(n);
        if n >= 2 {
            w.remove_css_class("dd-row-enter");
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    let btn_cleanup = btn.clone();
    let cleanup_ms = 260 + (slot as u64) * 20;
    glib::timeout_add_local_once(Duration::from_millis(cleanup_ms), move || {
        btn_cleanup.remove_css_class(&stagger_class);
    });
}

/// Smoothly follows an expanding Android audio dropdown on the GTK frame clock, scrolling
/// ONLY the minimum distance required to keep the dropdown visible (never jumping abruptly
/// or chopping off the brightness slider when content already fits in the viewport).
fn smooth_scroll_android_drawer_to_reveal(
    scroller: &ScrolledWindow,
    revealer: &gtk4::Widget,
    scroll_gen: &Rc<Cell<u64>>,
    duration_ms: u32,
    motion_enabled: bool,
) {
    let token = scroll_gen.get().wrapping_add(1);
    scroll_gen.set(token);

    let scroller_c = scroller.clone();
    let rev_c = revealer.clone();
    let gen_c = Rc::clone(scroll_gen);
    let total_us = (f64::from(duration_ms.max(120)) + 40.0) * 1000.0;
    let start_us: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));

    scroller.add_tick_callback(move |sc, clock| {
        if gen_c.get() != token {
            return glib::ControlFlow::Break;
        }
        let now_us = clock.frame_time();
        let origin_us = match start_us.get() {
            Some(t) => t,
            None => {
                start_us.set(Some(now_us));
                now_us
            }
        };
        let elapsed_us = (now_us - origin_us).max(0) as f64;
        let adj = scroller_c.vadjustment();
        let max_scroll = (adj.upper() - adj.page_size()).max(0.0);

        if max_scroll > 0.5
            && let Some(content) = scroller_c.child()
            && let Some(bounds) = rev_c.compute_bounds(&content)
        {
            let needed_bottom = f64::from(bounds.y() + bounds.height()) + 12.0;
            let visible_bottom = adj.value() + adj.page_size();
            if needed_bottom > visible_bottom {
                let desired = (needed_bottom - adj.page_size()).clamp(0.0, max_scroll);
                if !motion_enabled {
                    adj.set_value(desired);
                    return glib::ControlFlow::Break;
                }
                let next = adj.value() + (desired - adj.value()) * 0.28;
                adj.set_value(next.min(desired));
            }
        }

        if elapsed_us >= total_us {
            // Final settle on the last tick
            if max_scroll > 0.5
                && let Some(content) = scroller_c.child()
                && let Some(bounds) = rev_c.compute_bounds(&content)
            {
                let needed_bottom = f64::from(bounds.y() + bounds.height()) + 12.0;
                if needed_bottom > adj.value() + adj.page_size() {
                    let desired = (needed_bottom - adj.page_size()).clamp(0.0, max_scroll);
                    adj.set_value(desired);
                }
            }
            let _ = sc;
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// Applies staggered M3 Expressive entrance across all existing button rows of a container.
fn cascade_box_rows(bx: &GtkBox) {
    let mut idx = 0usize;
    let mut child = bx.first_child();
    while let Some(w) = child {
        if let Ok(btn) = w.clone().downcast::<Button>() {
            stagger_dd_row(&btn, idx);
            idx += 1;
        }
        child = w.next_sibling();
    }
}

/// Creates a Quick Settings button that never grabs GTK4 keyboard focus on pointer click
/// (eliminating rectangular focus-ring flashes behind circular and pill buttons).
fn new_qs_button() -> Button {
    let btn = Button::new();
    btn.set_focus_on_click(false);
    btn
}

/// Creates a labeled Quick Settings button with pointer click-focus rings disabled.
fn new_qs_label_button(label: &str) -> Button {
    let btn = Button::with_label(label);
    btn.set_focus_on_click(false);
    btn
}

/// Triggers a clean forward-only 360° CSS keyframes spin (`@keyframes neon-qs-spin-360`, 480ms)
/// on a Refresh/Scan icon with a generation guard so repeated clicks restart cleanly without rewind.
fn trigger_spin_feedback(icon: &QsVectorIcon, spin_gen: &Rc<Cell<u64>>, motion_enabled: bool) {
    if !motion_enabled {
        return;
    }
    let next = spin_gen.get().wrapping_add(1);
    spin_gen.set(next);
    let w = icon.widget().clone();
    w.remove_css_class("spinning");
    let gen_tick = Rc::clone(spin_gen);
    w.add_tick_callback(move |w_inner, _| {
        if gen_tick.get() == next {
            w_inner.add_css_class("spinning");
        }
        glib::ControlFlow::Break
    });
    let gen_done = Rc::clone(spin_gen);
    glib::timeout_add_local_once(Duration::from_millis(500), move || {
        if gen_done.get() == next {
            w.remove_css_class("spinning");
        }
    });
}

fn clear_box(bx: &GtkBox) {
    while let Some(child) = bx.first_child() {
        bx.remove(&child);
    }
}

fn append_placeholder(bx: &GtkBox, text: &str) {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("neon-cc-sub");
    lbl.set_margin_top(10);
    lbl.set_margin_bottom(10);
    lbl.set_halign(Align::Center);
    bx.append(&lbl);
}

fn append_popup_empty_state(bx: &GtkBox, icon_kind: QsIconKind, text: &str) {
    let col = GtkBox::new(Orientation::Vertical, 10);
    col.set_halign(Align::Center);
    col.set_valign(Align::Center);
    col.set_vexpand(true);
    col.set_margin_top(26);
    col.set_margin_bottom(26);

    let icon = QsVectorIcon::new(icon_kind, 34);
    icon.add_css_class("neon-qs-empty-icon");
    let lbl = Label::new(Some(text));
    lbl.add_css_class("neon-cc-sub");
    lbl.set_halign(Align::Center);

    col.append(icon.widget());
    col.append(&lbl);
    bx.append(&col);
}

fn append_bt_empty_state(bx: &GtkBox, text: &str) {
    append_popup_empty_state(bx, QsIconKind::Bluetooth, text);
}

fn compact_audio_device_name(raw: &str) -> String {
    let cleaned = raw
        .replace("Family 17h/19h/1ah HD Audio Controller", "Built-in Audio")
        .replace("HD Audio Controller", "Built-in Audio")
        .replace("Analog Stereo", "")
        .replace("Digital Stereo", "Digital")
        .replace("(IEC958)", "")
        .trim()
        .to_string();
    let candidate = if cleaned.is_empty() {
        raw.trim().to_string()
    } else {
        cleaned
    };
    if candidate.chars().count() > 18 {
        let mut s: String = candidate.chars().take(17).collect();
        s.push('…');
        s
    } else {
        candidate
    }
}

/// Builds a large OriginOS/iOS-style split connectivity pill (left icon+label toggle, right `⌄` drawer trigger).
fn build_split_connectivity_pill(
    icon_kind: QsIconKind,
    title: &str,
    subtitle: &str,
) -> (GtkBox, QsVectorIcon, Button, Label, Button, QsVectorIcon) {
    let pill = GtkBox::new(Orientation::Horizontal, 0);
    pill.add_css_class("neon-qs-split-pill");
    pill.set_hexpand(true);

    let main_btn = new_qs_button();
    main_btn.add_css_class("neon-qs-split-main");
    main_btn.set_hexpand(true);

    let main_row = GtkBox::new(Orientation::Horizontal, 8);
    main_row.set_valign(Align::Center);

    let icon = QsVectorIcon::new(icon_kind, 21);
    icon.add_css_class("neon-qs-pill-icon");

    let text = GtkBox::new(Orientation::Vertical, 1);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-qs-pill-title");
    title_lbl.set_halign(Align::Start);

    let sub_lbl = Label::new(Some(subtitle));
    sub_lbl.add_css_class("neon-qs-pill-sub");
    sub_lbl.set_halign(Align::Start);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    sub_lbl.set_max_width_chars(7);

    text.append(&title_lbl);
    text.append(&sub_lbl);

    main_row.append(icon.widget());
    main_row.append(&text);
    main_btn.set_child(Some(&main_row));

    let sep = Separator::new(Orientation::Vertical);
    sep.add_css_class("neon-qs-split-sep");

    let arrow_btn = new_qs_button();
    arrow_btn.add_css_class("neon-qs-split-arrow");
    let arrow_icon = QsVectorIcon::new(QsIconKind::ChevronDown, 12);
    arrow_icon.add_css_class("neon-qs-split-icon");
    arrow_icon.add_css_class("neon-qs-chevron");
    arrow_btn.set_child(Some(arrow_icon.widget()));

    pill.append(&main_btn);
    pill.append(&sep);
    pill.append(&arrow_btn);

    (pill, icon, main_btn, sub_lbl, arrow_btn, arrow_icon)
}

/// Builds the compact inline dropdown header (`[Icon] Title / Status ... [Scan] [Switch]`).
fn build_inline_dd_header(
    icon_kind: QsIconKind,
    title: &str,
    initial_status: &str,
) -> (GtkBox, QsCircleBadge, Button, QsVectorIcon, Switch, Label) {
    let head = GtkBox::new(Orientation::Horizontal, 8);
    head.add_css_class("neon-qs-dd-header");
    head.set_valign(Align::Center);

    let badge = QsCircleBadge::new(Some(icon_kind), 26, 14);
    badge.add_css_class("neon-qs-dd-head-badge");

    let title_stack = GtkBox::new(Orientation::Vertical, 0);
    title_stack.set_hexpand(true);
    title_stack.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-qs-dd-title");
    title_lbl.set_halign(Align::Start);

    let status_lbl = Label::new(Some(initial_status));
    status_lbl.add_css_class("neon-qs-dd-status");
    status_lbl.set_halign(Align::Start);
    status_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    status_lbl.set_max_width_chars(24);

    title_stack.append(&title_lbl);
    title_stack.append(&status_lbl);

    let rescan_btn = new_qs_button();
    rescan_btn.add_css_class("neon-qs-dd-icon-btn");
    rescan_btn.set_size_request(28, 28);
    rescan_btn.set_hexpand(false);
    rescan_btn.set_vexpand(false);
    rescan_btn.set_halign(Align::Center);
    rescan_btn.set_valign(Align::Center);
    let rescan_circle = QsCircleBadge::new(None, 28, 14);
    rescan_circle.add_css_class("neon-qs-dd-icon-btn-bg");
    let rescan_ic = QsVectorIcon::new(QsIconKind::Refresh, 14);
    rescan_ic.add_css_class("neon-qs-spin-icon");
    rescan_ic.widget().set_halign(Align::Center);
    rescan_ic.widget().set_valign(Align::Center);
    rescan_circle.widget().add_overlay(rescan_ic.widget());
    rescan_btn.set_child(Some(rescan_circle.widget()));

    let sw = Switch::new();
    sw.add_css_class("neon-qs-dd-switch");
    sw.set_hexpand(false);
    sw.set_vexpand(false);
    sw.set_halign(Align::Center);
    sw.set_valign(Align::Center);

    head.append(badge.widget());
    head.append(&title_stack);
    head.append(&rescan_btn);
    head.append(&sw);
    (head, badge, rescan_btn, rescan_ic, sw, status_lbl)
}

/// Builds the Audio Output / Microphone origin-morph popup header (`[Icon] Title / Status ... [Refresh] [Mute]`).
#[allow(clippy::type_complexity)]
fn build_audio_popup_header(
    icon_kind: QsIconKind,
    title: &str,
    initial_status: &str,
) -> (
    GtkBox,
    QsCircleBadge,
    Label,
    Label,
    Button,
    QsVectorIcon,
    Button,
    QsVectorIcon,
) {
    let head = GtkBox::new(Orientation::Horizontal, 8);
    head.add_css_class("neon-qs-dd-header");
    head.set_valign(Align::Center);

    let badge = QsCircleBadge::new(Some(icon_kind), 26, 14);
    badge.add_css_class("neon-qs-dd-head-badge");

    let title_stack = GtkBox::new(Orientation::Vertical, 0);
    title_stack.set_hexpand(true);
    title_stack.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-qs-dd-title");
    title_lbl.set_halign(Align::Start);

    let status_lbl = Label::new(Some(initial_status));
    status_lbl.add_css_class("neon-qs-dd-status");
    status_lbl.set_halign(Align::Start);
    status_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    status_lbl.set_max_width_chars(22);

    title_stack.append(&title_lbl);
    title_stack.append(&status_lbl);

    let rescan_btn = new_qs_button();
    rescan_btn.add_css_class("neon-qs-dd-icon-btn");
    rescan_btn.set_size_request(28, 28);
    rescan_btn.set_hexpand(false);
    rescan_btn.set_vexpand(false);
    rescan_btn.set_halign(Align::Center);
    rescan_btn.set_valign(Align::Center);
    let rescan_circle = QsCircleBadge::new(None, 28, 14);
    rescan_circle.add_css_class("neon-qs-dd-icon-btn-bg");
    let rescan_ic = QsVectorIcon::new(QsIconKind::Refresh, 14);
    rescan_ic.add_css_class("neon-qs-spin-icon");
    rescan_ic.widget().set_halign(Align::Center);
    rescan_ic.widget().set_valign(Align::Center);
    rescan_circle.widget().add_overlay(rescan_ic.widget());
    rescan_btn.set_child(Some(rescan_circle.widget()));

    let mute_btn = new_qs_button();
    mute_btn.add_css_class("neon-qs-dd-icon-btn");
    mute_btn.set_size_request(28, 28);
    mute_btn.set_hexpand(false);
    mute_btn.set_vexpand(false);
    mute_btn.set_halign(Align::Center);
    mute_btn.set_valign(Align::Center);
    let mute_circle = QsCircleBadge::new(None, 28, 14);
    mute_circle.add_css_class("neon-qs-dd-icon-btn-bg");
    let mute_ic = QsVectorIcon::new(QsIconKind::SpeakerHigh, 14);
    mute_ic.widget().set_halign(Align::Center);
    mute_ic.widget().set_valign(Align::Center);
    mute_circle.widget().add_overlay(mute_ic.widget());
    mute_btn.set_child(Some(mute_circle.widget()));

    head.append(badge.widget());
    head.append(&title_stack);
    head.append(&rescan_btn);
    head.append(&mute_btn);
    (
        head,
        badge,
        title_lbl,
        status_lbl,
        rescan_btn,
        rescan_ic,
        mute_btn,
        mute_ic,
    )
}

/// Builds a 50×50 circular toggle with its name permanently centered below (no black hover tooltip).
fn build_labeled_circle_tile(
    icon_kind: QsIconKind,
    label_text: &str,
    _tooltip: &str,
    color_class: &str,
) -> (GtkBox, Button, QsVectorIcon) {
    let cell = GtkBox::new(Orientation::Vertical, 3);
    cell.add_css_class("neon-qs-tile-cell");
    cell.set_halign(Align::Center);
    cell.set_valign(Align::Start);

    let btn = new_qs_button();
    btn.add_css_class("neon-qs-circle-btn");
    btn.add_css_class(color_class);
    btn.set_size_request(QS_CIRCLE_BTN_SIZE, QS_CIRCLE_BTN_SIZE);
    btn.set_hexpand(false);
    btn.set_vexpand(false);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);

    let icon = QsVectorIcon::new(icon_kind, 24);
    icon.add_css_class("neon-qs-circle-icon");
    btn.set_child(Some(icon.widget()));

    let name_lbl = Label::new(Some(label_text));
    name_lbl.add_css_class("neon-qs-tile-name");
    name_lbl.set_halign(Align::Center);

    cell.append(&btn);
    cell.append(&name_lbl);
    (cell, btn, icon)
}

/// Builds the wide Focus / Do Not Disturb pill matching the screenshot's Row 3 right module.
fn build_focus_pill() -> (Button, QsCircleBadge, Label) {
    let btn = new_qs_button();
    btn.add_css_class("neon-qs-focus-pill");
    btn.set_hexpand(true);
    btn.set_valign(Align::Start);

    let row = GtkBox::new(Orientation::Horizontal, 9);
    row.set_valign(Align::Center);

    let badge = QsCircleBadge::new(Some(QsIconKind::Moon), 32, 16);
    badge.add_css_class("neon-qs-focus-badge");

    let text_col = GtkBox::new(Orientation::Vertical, 0);
    text_col.set_valign(Align::Center);
    text_col.set_hexpand(true);

    let title = Label::new(Some("Focus"));
    title.add_css_class("neon-qs-pill-title");
    title.set_halign(Align::Start);

    let sub = Label::new(Some("Off"));
    sub.add_css_class("neon-qs-pill-sub");
    sub.set_halign(Align::Start);

    text_col.append(&title);
    text_col.append(&sub);

    row.append(badge.widget());
    row.append(&text_col);
    btn.set_child(Some(&row));

    (btn, badge, sub)
}

fn sync_dnd_focus_ui(btn: &Button, icon: &QsCircleBadge, sub: &Label, dnd_on: bool) {
    icon.set_kind(QsIconKind::Moon);
    if dnd_on {
        btn.add_css_class("active");
        sub.set_text("On");
    } else {
        btn.remove_css_class("active");
        sub.set_text("Off");
    }
}

fn sync_tiling_tiles_ui(
    tiling_btn: &Button,
    layout_btn: &Button,
    layout_icon: &QsVectorIcon,
    enabled: bool,
    layout: &str,
) {
    let is_master = layout.eq_ignore_ascii_case("master_stack");
    layout_icon.set_kind(if is_master {
        QsIconKind::LayoutMaster
    } else {
        QsIconKind::LayoutDwindle
    });
    if enabled {
        tiling_btn.add_css_class("active");
        layout_btn.add_css_class("active");
    } else {
        tiling_btn.remove_css_class("active");
        layout_btn.remove_css_class("active");
    }
}

fn parse_hex_rgb_f64(hex: &str) -> (f64, f64, f64) {
    let s = hex.trim().strip_prefix('#').unwrap_or("");
    if s.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        )
    {
        return (
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
        );
    }
    (10.0 / 255.0, 132.0 / 255.0, 1.0)
}

fn format_media_subtitle(artist: Option<&str>, player_name: Option<&str>, available: bool) -> String {
    if !available {
        return "No active media".to_string();
    }
    match (
        artist.map(str::trim).filter(|s| !s.is_empty()),
        player_name.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(p)) if !a.eq_ignore_ascii_case(p) => format!("{a} · {p}"),
        (Some(a), _) => a.to_string(),
        (None, Some(p)) => p.to_string(),
        (None, None) => "Connected player".to_string(),
    }
}

fn vertical_slider_value_from_y(y: f64, height: f64, min: f64, max: f64) -> f64 {
    if height <= 1.0 || max <= min {
        return min;
    }
    let frac = (1.0 - y / height).clamp(0.0, 1.0);
    min + frac * (max - min)
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -0.5 * PI, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * PI);
    cr.arc(x + r, y + h - r, r, 0.5 * PI, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn draw_album_art_surface(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    scale: i32,
    pixbuf: Option<&gdk_pixbuf::Pixbuf>,
    light: bool,
) {
    cr.save().ok();
    rounded_rect_path(cr, 0.0, 0.0, w, h, 10.0);
    cr.clip();

    if let Some(pb) = pixbuf {
        let pw = pb.width() as f64;
        let ph = pb.height() as f64;
        if pw > 0.0 && ph > 0.0 {
            let s = (w / pw).max(h / ph);
            let dw = pw * s;
            let dh = ph * s;
            let ox = (w - dw) * 0.5;
            let oy = (h - dh) * 0.5;
            cr.save().ok();
            cr.translate(ox, oy);
            cr.scale(s, s);
            cr.set_source_pixbuf(pb, 0.0, 0.0);
            let _ = cr.paint();
            cr.restore().ok();
        }
    } else {
        if light {
            cr.set_source_rgb(0.902, 0.902, 0.925);
        } else {
            cr.set_source_rgb(0.196, 0.196, 0.220);
        }
        let _ = cr.paint();

        let glyph_rgba = if light {
            (0.43, 0.43, 0.45, 0.92)
        } else {
            (0.82, 0.82, 0.86, 0.92)
        };
        if let Some(surf) = render_supersampled_icon(QsIconKind::MusicNote, 20, 20, scale, glyph_rgba)
        {
            surf.set_device_scale(scale as f64, scale as f64);
            let _ = cr.set_source_surface(&surf, (w - 20.0) * 0.5, (h - 20.0) * 0.5);
            let _ = cr.paint();
        }
    }

    cr.restore().ok();
    rounded_rect_path(cr, 0.5, 0.5, (w - 1.0).max(0.0), (h - 1.0).max(0.0), 9.5);
    cr.set_line_width(1.0);
    if light {
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.08);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    }
    let _ = cr.stroke();
}

struct VerticalSliderState {
    min: f64,
    max: f64,
    value: f64,
    light: bool,
    muted: bool,
    dragging: bool,
    icon_kind: QsIconKind,
    active_icon_rgb: (f64, f64, f64),
    on_changed: Option<Rc<dyn Fn(f64)>>,
}

/// Custom solid vertical fill-pill slider matching the OriginOS/iOS Control Center reference.
#[derive(Clone)]
struct VerticalPillSlider {
    area: DrawingArea,
    state: Rc<RefCell<VerticalSliderState>>,
}

impl VerticalPillSlider {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width: i32,
        height: i32,
        min: f64,
        max: f64,
        initial: f64,
        icon_kind: QsIconKind,
        active_icon_rgb: (f64, f64, f64),
        on_right_click: Option<Box<dyn Fn()>>,
    ) -> Self {
        let area = DrawingArea::new();
        area.set_content_width(width);
        area.set_content_height(height);
        area.set_size_request(width, height);
        area.set_hexpand(false);
        area.set_vexpand(false);
        area.set_valign(Align::Fill);
        area.add_css_class("neon-qs-vert-pill");

        let state = Rc::new(RefCell::new(VerticalSliderState {
            min,
            max,
            value: initial.clamp(min, max),
            light: false,
            muted: false,
            dragging: false,
            icon_kind,
            active_icon_rgb,
            on_changed: None,
        }));

        {
            let st = Rc::clone(&state);
            area.set_draw_func(move |w_ref, cr, w, h| {
                let s = st.borrow();
                let wf = w as f64;
                let hf = h as f64;
                let radius = (wf * 0.44).clamp(16.0, 22.0);
                let frac = if s.max > s.min {
                    ((s.value - s.min) / (s.max - s.min)).clamp(0.0, 1.0)
                } else {
                    0.0
                };

                // Clip entire pill to rounded capsule silhouette
                cr.save().ok();
                rounded_rect_path(cr, 0.0, 0.0, wf, hf, radius);
                cr.clip();

                // Solid Settings-style track background (zero blur/glass)
                if s.light {
                    cr.set_source_rgb(0.894, 0.894, 0.918); // #E4E4EA
                } else {
                    cr.set_source_rgb(0.196, 0.196, 0.220); // #323238
                }
                let _ = cr.paint();

                // Live system accent rising fill (muted uses subdued neutral fill)
                let fill_h = hf * frac;
                let (ar, ag, ab) = s.active_icon_rgb;
                if fill_h > 0.5 {
                    if s.muted {
                        if s.light {
                            cr.set_source_rgb(0.76, 0.76, 0.80);
                        } else {
                            cr.set_source_rgb(0.32, 0.32, 0.36);
                        }
                    } else {
                        cr.set_source_rgb(ar, ag, ab);
                    }
                    cr.rectangle(0.0, hf - fill_h, wf, fill_h + 1.0);
                    let _ = cr.fill();
                }

                // Crisp 4× supersampled icon anchored cleanly near bottom; adapts color to fill coverage
                let slim = wf < 56.0;
                let extra_slim = wf < 42.0;
                let icon_size = if extra_slim {
                    18
                } else if slim {
                    20
                } else {
                    22
                };
                let bottom_pad = if extra_slim {
                    12.0
                } else if slim {
                    14.0
                } else {
                    16.0
                };
                let scale = w_ref.scale_factor().max(1);
                let icon_center_from_bottom = bottom_pad + icon_size as f64 * 0.5;
                let icon_on_fill = !s.muted && fill_h >= icon_center_from_bottom;
                let accent_lum = 0.2126 * ar + 0.7152 * ag + 0.0722 * ab;
                let icon_rgba = if s.muted {
                    (1.0, 0.231, 0.188, 1.0) // #FF3B30
                } else if icon_on_fill {
                    if accent_lum > 0.76 {
                        (0.09, 0.10, 0.13, 0.96)
                    } else {
                        (1.0, 1.0, 1.0, 0.98)
                    }
                } else if s.light {
                    (0.114, 0.114, 0.122, 0.86)
                } else {
                    (0.961, 0.961, 0.969, 0.90)
                };
                if let Some(surf) =
                    render_supersampled_icon(s.icon_kind, icon_size, icon_size, scale, icon_rgba)
                {
                    surf.set_device_scale(scale as f64, scale as f64);
                    let ix = (wf - icon_size as f64) * 0.5;
                    let iy = hf - bottom_pad - icon_size as f64;
                    let _ = cr.set_source_surface(&surf, ix, iy);
                    let _ = cr.paint();
                }

                // Subtle live percentage readout while dragging or above 100% boost
                if s.dragging || s.value > 100.5 {
                    let text = format!("{:.0}%", s.value.round());
                    let top_on_fill = !s.muted && fill_h > hf - 24.0;
                    if top_on_fill {
                        if accent_lum > 0.76 {
                            cr.set_source_rgba(0.09, 0.10, 0.13, 0.92);
                        } else {
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
                        }
                    } else if s.light {
                        cr.set_source_rgba(0.114, 0.114, 0.122, 0.85);
                    } else {
                        cr.set_source_rgba(0.961, 0.961, 0.969, 0.90);
                    }
                    cr.select_font_face("Inter", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
                    cr.set_font_size(if extra_slim {
                        9.0
                    } else if slim {
                        9.5
                    } else {
                        10.5
                    });
                    if let Ok(ext) = cr.text_extents(&text) {
                        cr.move_to((wf - ext.width()) * 0.5 - ext.x_bearing(), 20.0);
                        let _ = cr.show_text(&text);
                    }
                }

                cr.restore().ok();

                // Crisp 1px Settings hairline border
                rounded_rect_path(cr, 0.5, 0.5, (wf - 1.0).max(0.0), (hf - 1.0).max(0.0), radius - 0.5);
                cr.set_line_width(1.0);
                if s.light {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.08);
                } else {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
                }
                let _ = cr.stroke();
            });
        }

        let slider = Self { area, state };

        // Left-click jump
        {
            let sl = slider.clone();
            let click = GestureClick::new();
            click.set_button(1);
            click.connect_pressed(move |_, _, _x, y| {
                let h = sl.area.height() as f64;
                sl.apply_pointer_y(y, h, true);
            });
            slider.area.add_controller(click);
        }

        // Right-click optional action (e.g. mute toggle on Volume pill)
        if let Some(cb) = on_right_click {
            let rclick = GestureClick::new();
            rclick.set_button(3);
            rclick.connect_pressed(move |_, _, _, _| cb());
            slider.area.add_controller(rclick);
        }

        // Smooth 1:1 vertical drag
        {
            let sl = slider.clone();
            let drag = GestureDrag::new();
            drag.set_button(1);
            let start_y = Rc::new(Cell::new(0.0_f64));
            {
                let sl_b = sl.clone();
                let sy = Rc::clone(&start_y);
                drag.connect_drag_begin(move |_, _x, y| {
                    sy.set(y);
                    sl_b.state.borrow_mut().dragging = true;
                    let h = sl_b.area.height() as f64;
                    sl_b.apply_pointer_y(y, h, true);
                });
            }
            {
                let sl_u = sl.clone();
                let sy = Rc::clone(&start_y);
                drag.connect_drag_update(move |_, _dx, dy| {
                    let h = sl_u.area.height() as f64;
                    sl_u.apply_pointer_y(sy.get() + dy, h, true);
                });
            }
            {
                let sl_e = sl.clone();
                drag.connect_drag_end(move |_, _, _| {
                    sl_e.state.borrow_mut().dragging = false;
                    sl_e.area.queue_draw();
                });
            }
            slider.area.add_controller(drag);
        }

        // Vertical scroll wheel (±5% per notch)
        {
            let sl = slider.clone();
            let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
            scroll.connect_scroll(move |_, _dx, dy| {
                let delta = -dy * 5.0;
                let (next, emit) = {
                    let mut s = sl.state.borrow_mut();
                    let nv = (s.value + delta).clamp(s.min, s.max);
                    let changed = (nv - s.value).abs() > 0.01;
                    s.value = nv;
                    (nv, changed)
                };
                if emit {
                    sl.area.queue_draw();
                    sl.emit_changed(next);
                }
                glib::Propagation::Stop
            });
            slider.area.add_controller(scroll);
        }

        slider
    }

    fn widget(&self) -> &DrawingArea {
        &self.area
    }

    fn connect_changed<F: Fn(f64) + 'static>(&self, cb: F) {
        self.state.borrow_mut().on_changed = Some(Rc::new(cb));
    }

    fn set_value(&self, value: f64) {
        let mut s = self.state.borrow_mut();
        let clamped = value.clamp(s.min, s.max);
        if (s.value - clamped).abs() > 0.05 {
            s.value = clamped;
            drop(s);
            self.area.queue_draw();
        }
    }

    fn set_icon(&self, kind: QsIconKind) {
        let mut s = self.state.borrow_mut();
        if s.icon_kind != kind {
            s.icon_kind = kind;
            drop(s);
            self.area.queue_draw();
        }
    }

    fn set_muted(&self, muted: bool) {
        let mut s = self.state.borrow_mut();
        if s.muted != muted {
            s.muted = muted;
            drop(s);
            self.area.queue_draw();
        }
    }

    fn set_theme(&self, light: bool, active_icon_rgb: (f64, f64, f64)) {
        let mut s = self.state.borrow_mut();
        if s.light != light || s.active_icon_rgb != active_icon_rgb {
            s.light = light;
            s.active_icon_rgb = active_icon_rgb;
            drop(s);
            self.area.queue_draw();
        }
    }

    fn apply_pointer_y(&self, y: f64, h: f64, emit: bool) {
        let (next, changed) = {
            let mut s = self.state.borrow_mut();
            let nv = vertical_slider_value_from_y(y, h, s.min, s.max);
            let ch = (nv - s.value).abs() > 0.05;
            s.value = nv;
            (nv, ch)
        };
        self.area.queue_draw();
        if emit && changed {
            self.emit_changed(next);
        }
    }

    fn emit_changed(&self, val: f64) {
        let cb = self.state.borrow().on_changed.clone();
        if let Some(cb) = cb {
            cb(val);
        }
    }
}

/// Builds a 4× supersampled 28×28 circular icon badge for inline Wi-Fi and Bluetooth dropdown rows.
fn build_dd_icon_circle(kind: QsIconKind, connected: bool) -> QsCircleBadge {
    let badge = QsCircleBadge::new(Some(kind), 28, 15);
    badge.add_css_class("neon-qs-dd-icon-circle");
    if connected {
        badge.add_css_class("connected");
    }
    badge
}

fn bind_qs_volume_scale(
    scale: &Scale,
    pct_label: &Label,
    peer: Option<Rc<RefCell<Option<(Scale, Label)>>>>,
    syncing: &Rc<Cell<bool>>,
    last_vol_edit: &Rc<Cell<Option<(std::time::Instant, f64)>>>,
    sys_tx: &SystemActionSender,
) {
    let pct_lbl = pct_label.clone();
    let syncing_c = Rc::clone(syncing);
    let last_vol_edit_c = Rc::clone(last_vol_edit);
    let sys_tx_c = sys_tx.clone();
    scale.connect_value_changed(move |s| {
        let pct = s.value().round().clamp(0.0, 150.0);
        let pct_text = format!("{pct:.0}%");
        pct_lbl.set_text(&pct_text);
        if syncing_c.get() {
            return;
        }
        last_vol_edit_c.set(Some((std::time::Instant::now(), pct)));
        if let Some(ref peer_rc) = peer {
            if let Some((ref peer_scale, ref peer_lbl)) = *peer_rc.borrow() {
                syncing_c.set(true);
                peer_scale.set_value(pct);
                peer_lbl.set_text(&pct_text);
                syncing_c.set(false);
            }
        }
        sys_tx_c.send(SystemAction::SetSinkVolume((pct / 100.0) as f32));
    });
}

fn power_profile_index(profile: &str) -> usize {
    if profile.eq_ignore_ascii_case("power-saver") {
        0
    } else if profile.eq_ignore_ascii_case("performance") {
        2
    } else {
        1
    }
}

/// Computes horizontal `(quick_settings_x, notifications_x)` offsets inside `swipe_fixed`.
/// - `p = 0.0` shows Quick Settings; `p = 1.0` shows Notifications.
/// - QS -> Notifications (`0.0 -> 1.0`): slides right-to-left (`qs_x: 0 -> -stride`, `notif_x: +stride -> 0`).
/// - Notifications -> QS (`1.0 -> 0.0`): slides left-to-right (`qs_x: -stride -> 0`, `notif_x: 0 -> +stride`).
fn swipe_positions(progress: f64, stride: f64) -> (f64, f64) {
    (-progress * stride, (1.0 - progress) * stride)
}

fn format_notif_date_parts() -> (String, String) {
    glib::DateTime::now_local()
        .ok()
        .and_then(|dt| {
            let weekday = dt.format("%A").ok()?.to_string().to_uppercase();
            let month_day = dt.format("%B %-d").ok()?.to_string();
            Some((weekday, month_day))
        })
        .unwrap_or_else(|| ("TODAY".to_string(), "Date".to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PillBarStyle {
    Accent,
    Elevated,
}

/// Velocity-preserving Material Design 3 Expressive 2-edge elastic pill spring.
#[derive(Debug, Clone, Copy)]
struct M3TabSpring {
    left: Spring1D,
    right: Spring1D,
    moving_right: bool,
    initialized: bool,
}

impl M3TabSpring {
    const fn new() -> Self {
        Self {
            left: Spring1D::new(0.0),
            right: Spring1D::new(0.0),
            moving_right: true,
            initialized: false,
        }
    }

    fn snap(&mut self, x: f64, w: f64) {
        self.left.snap(x);
        self.right.snap(x + w);
        self.initialized = true;
    }

    fn retarget(&mut self, x: f64, w: f64) {
        let next_right = x + w;
        if !self.initialized {
            self.snap(x, w);
            return;
        }
        let cur_center = (self.left.value + self.right.value) * 0.5;
        let dst_center = (x + next_right) * 0.5;
        self.moving_right = dst_center >= cur_center;
        self.left.set_target(x);
        self.right.set_target(next_right);
    }

    fn step(&mut self, dt: f64) -> bool {
        let (l_zeta, l_omega, r_zeta, r_omega) = if self.moving_right {
            (M3_TRAIL_ZETA, M3_TRAIL_OMEGA, M3_LEAD_ZETA, M3_LEAD_OMEGA)
        } else {
            (M3_LEAD_ZETA, M3_LEAD_OMEGA, M3_TRAIL_ZETA, M3_TRAIL_OMEGA)
        };
        let a = self.left.step(dt, l_zeta, l_omega, 0.18);
        let b = self.right.step(dt, r_zeta, r_omega, 0.18);
        a || b
    }

    fn is_settled(&self) -> bool {
        self.left.is_settled(0.18) && self.right.is_settled(0.18)
    }
}

fn pill_button_bounds_in_canvas(btn: &Button, canvas: &DrawingArea) -> Option<(f64, f64)> {
    if canvas.width() <= 24 || btn.width() <= 0 {
        return None;
    }
    let bounds = btn.compute_bounds(canvas)?;
    let w = f64::from(bounds.width());
    if w <= 12.0 {
        return None;
    }
    Some((f64::from(bounds.x()), w))
}

/// Reusable Cairo segmented pill bar with Material Design 3 Expressive 2-edge elastic spring motion.
#[derive(Clone)]
struct ExpressivePillBar {
    overlay: Overlay,
    canvas: DrawingArea,
    buttons: Rc<Vec<Button>>,
    active_index: Rc<Cell<usize>>,
    spring: Rc<RefCell<M3TabSpring>>,
    running: Rc<Cell<bool>>,
    last_frame_us: Rc<Cell<Option<i64>>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
}

impl ExpressivePillBar {
    #[allow(clippy::too_many_arguments)]
    fn new(
        track_css_class: &str,
        btn_css_class: &str,
        labels: &[&str],
        initial_active: usize,
        style: PillBarStyle,
        is_light: Rc<Cell<bool>>,
        accent_rgb: Rc<Cell<(f64, f64, f64)>>,
        motion_enabled: Rc<Cell<bool>>,
        speed_scale: Rc<Cell<f64>>,
    ) -> Self {
        let overlay = Overlay::new();
        overlay.add_css_class(track_css_class);
        overlay.set_valign(Align::Center);

        let canvas = DrawingArea::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_can_target(false);
        overlay.set_child(Some(&canvas));

        let row = GtkBox::new(Orientation::Horizontal, 3);
        row.set_homogeneous(true);
        row.set_valign(Align::Center);

        let mut buttons = Vec::with_capacity(labels.len());
        for (i, label) in labels.iter().enumerate() {
            let btn = new_qs_label_button(label);
            btn.add_css_class(btn_css_class);
            btn.set_hexpand(true);
            if i == initial_active {
                btn.add_css_class("active");
            }
            row.append(&btn);
            buttons.push(btn);
        }
        overlay.add_overlay(&row);
        overlay.set_measure_overlay(&row, true);

        let buttons_rc = Rc::new(buttons);
        let active_index = Rc::new(Cell::new(initial_active));
        let spring = Rc::new(RefCell::new(M3TabSpring::new()));
        let running = Rc::new(Cell::new(false));
        let last_frame_us = Rc::new(Cell::new(None));

        {
            let sp_draw = Rc::clone(&spring);
            let btns_draw = Rc::clone(&buttons_rc);
            let idx_draw = Rc::clone(&active_index);
            let run_draw = Rc::clone(&running);
            let light_draw = Rc::clone(&is_light);
            let accent_draw = Rc::clone(&accent_rgb);
            canvas.set_draw_func(move |area, cr, w, h| {
                let wf = f64::from(w);
                let hf = f64::from(h);
                if wf <= 24.0 || hf < 8.0 {
                    return;
                }
                let mut sp = sp_draw.borrow_mut();
                if let Some(btn) = btns_draw.get(idx_draw.get())
                    && let Some((bx, bw)) = pill_button_bounds_in_canvas(btn, area)
                {
                    if !sp.initialized {
                        sp.snap(bx, bw);
                    } else if !run_draw.get()
                        && ((sp.left.target - bx).abs() > 1.0
                            || (sp.right.target - (bx + bw)).abs() > 1.0)
                    {
                        sp.snap(bx, bw);
                    }
                }
                if !sp.initialized {
                    return;
                }
                let x0 = sp.left.value.clamp(0.5, (wf - 8.0).max(0.5));
                let x1 = sp.right.value.clamp(x0 + 8.0, (wf - 0.5).max(x0 + 8.0));
                let pw = (x1 - x0).max(8.0);
                let ph = (hf - 1.0).max(8.0);
                let py = 0.5;
                let radius = ph * 0.5;
                let vel_glow = ((sp.left.velocity.abs() + sp.right.velocity.abs()) / 950.0)
                    .clamp(0.0, 1.0);
                drop(sp);

                cr.set_antialias(cairo::Antialias::Best);
                rounded_rect_path(cr, x0, py, pw, ph, radius);
                match style {
                    PillBarStyle::Accent => {
                        let (ar, ag, ab) = accent_draw.get();
                        let lift = 0.06 * vel_glow;
                        cr.set_source_rgba(
                            ar + (1.0 - ar) * lift,
                            ag + (1.0 - ag) * lift,
                            ab + (1.0 - ab) * lift,
                            1.0,
                        );
                        let _ = cr.fill();
                    }
                    PillBarStyle::Elevated => {
                        let light = light_draw.get();
                        if light {
                            cr.set_source_rgba(0.059, 0.090, 0.165, 0.06);
                            rounded_rect_path(cr, x0, py + 0.8, pw, ph, radius);
                            let _ = cr.fill();

                            rounded_rect_path(cr, x0, py, pw, ph, radius);
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
                            let _ = cr.fill_preserve();
                            cr.set_source_rgba(0.059, 0.090, 0.165, 0.09 + 0.05 * vel_glow);
                            cr.set_line_width(1.0);
                            let _ = cr.stroke();
                        } else {
                            let lift = 0.06 * vel_glow;
                            cr.set_source_rgba(0.24 + lift, 0.24 + lift, 0.27 + lift, 0.96);
                            let _ = cr.fill_preserve();
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14 + 0.08 * vel_glow);
                            cr.set_line_width(1.0);
                            let _ = cr.stroke();
                        }
                    }
                }
            });
        }

        Self {
            overlay,
            canvas,
            buttons: buttons_rc,
            active_index,
            spring,
            running,
            last_frame_us,
            motion_enabled,
            speed_scale,
        }
    }

    fn widget(&self) -> &Overlay {
        &self.overlay
    }

    fn queue_draw(&self) {
        self.canvas.queue_draw();
    }

    fn set_active(&self, index: usize, animate: bool) {
        let clamped = index.min(self.buttons.len().saturating_sub(1));
        let prev = self.active_index.replace(clamped);
        for (i, btn) in self.buttons.iter().enumerate() {
            if i == clamped {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        let Some(btn) = self.buttons.get(clamped) else {
            return;
        };
        if let Some((x, w)) = pill_button_bounds_in_canvas(btn, &self.canvas) {
            if !animate
                || !self.motion_enabled.get()
                || (prev == clamped && self.spring.borrow().initialized && self.spring.borrow().is_settled())
            {
                if prev != clamped || !self.spring.borrow().initialized {
                    self.spring.borrow_mut().snap(x, w);
                    self.canvas.queue_draw();
                }
                return;
            }
            self.spring.borrow_mut().retarget(x, w);
            self.ensure_tick();
        } else {
            self.spring.borrow_mut().initialized = false;
            self.canvas.queue_draw();
        }
    }

    fn ensure_tick(&self) {
        if self.running.replace(true) {
            return;
        }
        self.last_frame_us.set(None);
        let sp = Rc::clone(&self.spring);
        let run = Rc::clone(&self.running);
        let last_us = Rc::clone(&self.last_frame_us);
        let speed_ref = Rc::clone(&self.speed_scale);
        let btns = Rc::clone(&self.buttons);
        let idx = Rc::clone(&self.active_index);
        self.canvas.add_tick_callback(move |area, clock| {
            let now = clock.frame_time();
            let raw_dt = match last_us.get() {
                Some(prev) if now > prev => (now - prev) as f64 / 1_000_000.0,
                _ => 1.0 / 60.0,
            };
            last_us.set(Some(now));
            let speed = speed_ref.get().clamp(0.5, 2.5);
            let mut guard = sp.borrow_mut();
            if let Some(btn) = btns.get(idx.get())
                && let Some((x, w)) = pill_button_bounds_in_canvas(btn, area)
            {
                guard.left.set_target(x);
                guard.right.set_target(x + w);
            }
            let active = guard.step((raw_dt * speed).min(0.05));
            drop(guard);
            area.queue_draw();
            if active {
                glib::ControlFlow::Continue
            } else {
                run.set(false);
                last_us.set(None);
                glib::ControlFlow::Break
            }
        });
    }
}

fn build_power_seg_btn(label: &str) -> Button {
    let btn = new_qs_label_button(label);
    btn.add_css_class("neon-qs-seg-btn");
    btn.set_hexpand(true);
    btn
}

fn set_active_power_seg(saver: &Button, balanced: &Button, perf: &Button, active: &str) {
    for (btn, key) in [
        (saver, "power-saver"),
        (balanced, "balanced"),
        (perf, "performance"),
    ] {
        if active == key {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
    }
}

/// Cleanly moves a shared widget (such as an inline dropdown `Revealer`) into a target `GtkBox`.
fn reparent_into_box(child: &impl IsA<gtk4::Widget>, target: &GtkBox) {
    if let Some(cur_parent) = child.parent() {
        if cur_parent == *target {
            return;
        }
        if let Ok(cur_box) = cur_parent.downcast::<GtkBox>() {
            cur_box.remove(child);
        }
    }
    target.append(child);
}

/// Builds an Android 16 / Material 3 Expressive split connectivity tile (`[Icon Title/Sub] [⌄]`)
/// that morphs smoothly between a `28px` pill (inactive) and `16px` expressive squircle (`.active`).
fn build_android_split_tile(
    icon_kind: QsIconKind,
    title: &str,
    subtitle: &str,
) -> (GtkBox, QsVectorIcon, Button, Label, Button, QsVectorIcon) {
    let tile = GtkBox::new(Orientation::Horizontal, 0);
    tile.add_css_class("neon-android-qs-split-tile");
    tile.set_hexpand(true);

    let main_btn = new_qs_button();
    main_btn.add_css_class("neon-android-qs-tile-main");
    main_btn.set_hexpand(true);

    let main_row = GtkBox::new(Orientation::Horizontal, 9);
    main_row.set_valign(Align::Center);

    let icon = QsVectorIcon::new(icon_kind, 20);
    icon.add_css_class("neon-android-qs-tile-icon");

    let text = GtkBox::new(Orientation::Vertical, 1);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-android-qs-tile-title");
    title_lbl.set_halign(Align::Start);

    let sub_lbl = Label::new(Some(subtitle));
    sub_lbl.add_css_class("neon-android-qs-tile-sub");
    sub_lbl.set_halign(Align::Start);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    sub_lbl.set_max_width_chars(11);

    text.append(&title_lbl);
    text.append(&sub_lbl);

    main_row.append(icon.widget());
    main_row.append(&text);
    main_btn.set_child(Some(&main_row));

    let sep = Separator::new(Orientation::Vertical);
    sep.add_css_class("neon-qs-split-sep");

    let arrow_btn = new_qs_button();
    arrow_btn.add_css_class("neon-android-qs-tile-arrow");
    arrow_btn.set_tooltip_text(Some(&format!("Expand {title} drawer")));
    let chevron = QsVectorIcon::new(QsIconKind::ChevronDown, 13);
    chevron.add_css_class("neon-android-qs-tile-chevron");
    chevron.add_css_class("neon-qs-chevron");
    arrow_btn.set_child(Some(chevron.widget()));

    tile.append(&main_btn);
    tile.append(&sep);
    tile.append(&arrow_btn);

    (tile, icon, main_btn, sub_lbl, arrow_btn, chevron)
}

/// Builds a Material 3 Expressive 2-column quick-toggle tile (`[Icon Title/Sub]`).
fn build_android_toggle_tile(
    icon_kind: QsIconKind,
    title: &str,
    subtitle: &str,
) -> (Button, QsVectorIcon, Label) {
    let btn = new_qs_button();
    btn.add_css_class("neon-android-qs-tile");
    btn.set_hexpand(true);

    let row = GtkBox::new(Orientation::Horizontal, 10);
    row.set_valign(Align::Center);

    let icon = QsVectorIcon::new(icon_kind, 19);
    icon.add_css_class("neon-android-qs-tile-icon");

    let text = GtkBox::new(Orientation::Vertical, 1);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-android-qs-tile-title");
    title_lbl.set_halign(Align::Start);

    let sub_lbl = Label::new(Some(subtitle));
    sub_lbl.add_css_class("neon-android-qs-tile-sub");
    sub_lbl.set_halign(Align::Start);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    sub_lbl.set_max_width_chars(13);

    text.append(&title_lbl);
    text.append(&sub_lbl);

    row.append(icon.widget());
    row.append(&text);
    btn.set_child(Some(&row));

    (btn, icon, sub_lbl)
}

/// Builds an Android Material 3 Expressive tonal device selector chip (`Speakers ▾`).
fn build_android_device_chip(initial_text: &str) -> (Button, Label, QsVectorIcon) {
    let btn = new_qs_button();
    btn.add_css_class("neon-android-qs-chip");
    btn.set_valign(Align::Center);

    let row = GtkBox::new(Orientation::Horizontal, 4);
    row.set_valign(Align::Center);

    let lbl = Label::new(Some(initial_text));
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    lbl.set_max_width_chars(16);

    let chevron = QsVectorIcon::new(QsIconKind::ChevronDown, 10);
    chevron.add_css_class("neon-qs-chevron");

    row.append(&lbl);
    row.append(chevron.widget());
    btn.set_child(Some(&row));

    (btn, lbl, chevron)
}

fn build_android_power_seg_btn(label: &str) -> Button {
    let btn = new_qs_label_button(label);
    btn.add_css_class("neon-android-qs-seg-btn");
    btn.set_hexpand(true);
    btn
}

fn sync_android_tiling_tiles_ui(
    tiling_btn: &Button,
    tiling_sub: &Label,
    layout_btn: &Button,
    layout_icon: &QsVectorIcon,
    layout_sub: &Label,
    enabled: bool,
    layout: &str,
) {
    let is_master = layout.eq_ignore_ascii_case("master_stack");
    tiling_sub.set_text(if enabled { "On" } else { "Off" });
    layout_sub.set_text(if is_master { "Master" } else { "Dwindle" });
    layout_icon.set_kind(if is_master {
        QsIconKind::LayoutMaster
    } else {
        QsIconKind::LayoutDwindle
    });
    if enabled {
        tiling_btn.add_css_class("active");
        layout_btn.add_css_class("active");
    } else {
        tiling_btn.remove_css_class("active");
        layout_btn.remove_css_class("active");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_control_center_dropdowns_use_m3_expressive_motion() {
        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        // Inline M3 Expressive dropdown drawer & staggered row cascade present
        assert!(css.contains(".neon-qs-dd-drawer {"));
        assert!(css.contains(".neon-qs-dd-drawer.dd-entering {"));
        assert!(css.contains("button.neon-qs-dd-item.dd-row-enter {"));
        assert!(css.contains(".neon-qs-split-pill.dropdown-open {"));
        assert!(css.contains("button.neon-qs-device-btn.dropdown-open {"));
        // Monotonic smooth deceleration curves on chevron & inline dropdown drawer (zero overshoot clipping)
        let chev_pos = css.find(".neon-qs-chevron {").expect("chevron rule");
        let chev_block = &css[chev_pos..chev_pos + 160];
        assert!(chev_block.contains("cubic-bezier(0.31, 0.94, 0.34, 1.00)"));
        assert!(css.contains("@keyframes neon-qs-spin-360"));
        let drawer_pos = css.find(".neon-qs-dd-drawer {").expect("drawer rule");
        let drawer_block = &css[drawer_pos..drawer_pos + 420];
        assert!(drawer_block.contains("cubic-bezier(0.20, 0.90, 0.25, 1.00)"));
        // Separate sub-page menu rules fully removed
        assert!(!css.contains(".neon-qs-subpage-card"));
        assert!(!css.contains("button.neon-qs-back-btn"));
    }

    #[test]
    fn android_ui_style_switches_qs_view_and_emits_m3_expressive_contract() {
        assert_eq!(qs_view_page_name(false), "macos");
        assert_eq!(qs_view_page_name(true), "android");
        assert_eq!(qs_card_width(false), QS_WIDTH);
        assert_eq!(qs_card_width(true), ANDROID_QS_WIDTH);
        assert!(qs_card_width(true) > qs_card_width(false));
        assert!(ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS >= 420);
        assert!(ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS > ANDROID_QS_MIN_HEIGHT_NO_BRIGHTNESS);
        assert!(ANDROID_QS_MAX_HEIGHT >= ANDROID_QS_MIN_HEIGHT_WITH_BRIGHTNESS);
        assert!(ANDROID_QS_MAX_HEIGHT <= 640);

        let android_appearance = neon_ipc::AppearanceInfo {
            ui_style: "android".into(),
            ..Default::default()
        };
        let css = crate::style::build_shell_css(
            &android_appearance,
            &neon_ipc::EffectsInfo::default(),
        );
        assert!(css.contains(".ui-android"));
        assert!(css.contains(".neon-android-qs-page"));
        assert!(css.contains(".neon-android-qs-tile"));
        assert!(css.contains(".neon-android-qs-split-tile"));
        assert!(css.contains(".neon-android-slider"));
        assert!(css.contains(".neon-android-dock-drawer-btn"));
    }

    #[test]
    fn vertical_slider_math_and_media_subtitle_format_cleanly() {
        assert!((vertical_slider_value_from_y(0.0, 148.0, 0.0, 150.0) - 150.0).abs() < 1e-6);
        assert!((vertical_slider_value_from_y(148.0, 148.0, 0.0, 150.0) - 0.0).abs() < 1e-6);
        assert!((vertical_slider_value_from_y(74.0, 148.0, 0.0, 150.0) - 75.0).abs() < 1e-6);
        assert!((vertical_slider_value_from_y(-20.0, 148.0, 5.0, 100.0) - 100.0).abs() < 1e-6);
        assert!((vertical_slider_value_from_y(200.0, 148.0, 5.0, 100.0) - 5.0).abs() < 1e-6);

        assert_eq!(format_media_subtitle(None, None, false), "No active media");
        assert_eq!(
            format_media_subtitle(Some("Chris Brown"), Some("Rhythmbox"), true),
            "Chris Brown · Rhythmbox"
        );
        assert_eq!(
            format_media_subtitle(Some("Spotify"), Some("Spotify"), true),
            "Spotify"
        );
        assert_eq!(
            format_media_subtitle(None, Some("Brave"), true),
            "Brave"
        );
    }

    #[test]
    fn vertical_slider_reentrant_callback_never_panics() {
        let state = Rc::new(RefCell::new(VerticalSliderState {
            min: 0.0,
            max: 150.0,
            value: 70.0,
            light: true,
            muted: false,
            dragging: false,
            icon_kind: QsIconKind::SpeakerHigh,
            active_icon_rgb: (0.04, 0.52, 1.0),
            on_changed: None,
        }));
        let st_cb = Rc::clone(&state);
        state.borrow_mut().on_changed = Some(Rc::new(move |val| {
            // Re-entrantly mutate slider state inside callback (exact pattern that previously panicked)
            st_cb.borrow_mut().value = val.round().clamp(0.0, 150.0);
            st_cb.borrow_mut().muted = false;
        }));
        let cb = state.borrow().on_changed.clone();
        if let Some(cb) = cb {
            cb(125.4);
        }
        assert!((state.borrow().value - 125.0).abs() < 1e-6);
        // Three slim vertical sliders (Brightness, Volume, Mic Input) fit symmetrically in the hero right half
        assert_eq!(QS_WIDTH, 328);
        assert_eq!(QS_INNER_WIDTH, 306);
        assert_eq!(QS_MEDIA_CARD_WIDTH * 2 + 8, QS_INNER_WIDTH);
        assert_eq!(QS_SLIDER_PILL_WIDTH * 3 + QS_SLIDER_PAIR_SPACING * 2, QS_MEDIA_CARD_WIDTH);
        assert_eq!(AUDIO_POPUP_INNER_WIDTH, QS_INNER_WIDTH - 38);
    }

    #[test]
    fn audio_popup_helpers_and_origin_morph_css_match_wifi_and_bluetooth() {
        assert_eq!(popup_origin_class(ActiveConnDropdown::Wifi), "from-wifi");
        assert_eq!(popup_origin_class(ActiveConnDropdown::Bluetooth), "from-bt");
        assert_eq!(
            popup_origin_class(ActiveConnDropdown::AudioOutput),
            "from-audio"
        );
        assert_eq!(popup_settings_page(ActiveConnDropdown::Wifi), "network");
        assert_eq!(
            popup_settings_page(ActiveConnDropdown::Bluetooth),
            "bluetooth"
        );
        assert_eq!(
            popup_settings_page(ActiveConnDropdown::AudioOutput),
            "sound"
        );

        assert_eq!(
            audio_device_icon_kind("USB-C to 3.5mm Headphone Jack Adapter Analog Stereo", true),
            QsIconKind::BtHeadphones
        );
        assert_eq!(
            audio_device_icon_kind("Jade Audio Plus JA11", true),
            QsIconKind::BtHeadphones
        );
        assert_eq!(
            audio_device_icon_kind("Built-in Audio Analog Stereo", true),
            QsIconKind::BtSpeaker
        );
        assert_eq!(
            audio_device_icon_kind("HDMI / DisplayPort", true),
            QsIconKind::BtSpeaker
        );
        assert_eq!(
            audio_device_icon_kind("Internal Microphone", false),
            QsIconKind::MicSmall
        );

        assert_eq!(
            format_audio_popup_status(false, 2, 70, false, true),
            "Audio unavailable"
        );
        assert_eq!(
            format_audio_popup_status(true, 0, 70, false, true),
            "No output devices"
        );
        assert_eq!(
            format_audio_popup_status(true, 1, 70, false, true),
            "1 device · 70%"
        );
        assert_eq!(
            format_audio_popup_status(true, 2, 150, false, true),
            "2 devices · 150%"
        );
        assert_eq!(
            format_audio_popup_status(true, 2, 70, true, true),
            "Muted · 70%"
        );

        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        let from_audio_pos = css
            .find(".neon-qs-popup-card.from-audio {")
            .expect(".from-audio rule");
        let from_audio_block = &css[from_audio_pos..from_audio_pos + 120];
        assert!(from_audio_block.contains("translate(-20px, -88px) scale(0.58)"));
        assert!(css.contains(".neon-qs-popup-card button.neon-qs-dd-item:hover"));
        assert!(css.contains(".neon-qs-popup-card button.neon-qs-dd-icon-btn.muted"));
        assert!(css.contains(".neon-qs-tile-name {"));
        assert!(!css.contains(".neon-qs-tile-name.name-hidden"));
        assert!(css.contains("button.neon-qs-focus-pill.active"));
        assert!(css.contains("button.neon-qs-header-power-btn"));
        assert!(css.contains("qs-accent-amber"));
        assert!(css.contains("qs-accent-green"));
    }

    #[test]
    fn unified_swipe_positions_and_m3_pill_spring_behave_expressively() {
        let stride = f64::from(QS_INNER_WIDTH) + SWIPE_GAP;
        assert_eq!(swipe_positions(0.0, stride), (0.0, stride));
        assert_eq!(swipe_positions(1.0, stride), (-stride, 0.0));
        // Mid-transition moving QS -> Notifications (0.0 -> 1.0) glides strictly right-to-left.
        let (qs_mid, notif_mid) = swipe_positions(0.5, stride);
        assert!(qs_mid < 0.0 && qs_mid > -stride);
        assert!(notif_mid > 0.0 && notif_mid < stride);

        assert_eq!(power_profile_index("power-saver"), 0);
        assert_eq!(power_profile_index("POWER-SAVER"), 0);
        assert_eq!(power_profile_index("balanced"), 1);
        assert_eq!(power_profile_index("performance"), 2);
        assert_eq!(power_profile_index("unknown"), 1);

        // Moving right: leading (right) edge outpaces trailing (left) edge, stretching elastically.
        let mut sp = M3TabSpring::new();
        sp.snap(0.0, 90.0);
        sp.retarget(186.0, 90.0);
        for _ in 0..4 {
            assert!(sp.step(1.0 / 60.0));
        }
        let width_mid_right = sp.right.value - sp.left.value;
        assert!(width_mid_right > 95.0, "expected elastic pill stretch moving right, got {width_mid_right}");
        for _ in 0..90 {
            if !sp.step(1.0 / 60.0) {
                break;
            }
        }
        assert!(sp.is_settled());
        assert!((sp.left.value - 186.0).abs() < 0.25);
        assert!((sp.right.value - 276.0).abs() < 0.25);

        // Moving left: leading (left) edge outpaces trailing (right) edge.
        sp.retarget(0.0, 90.0);
        for _ in 0..4 {
            assert!(sp.step(1.0 / 60.0));
        }
        let width_mid_left = sp.right.value - sp.left.value;
        assert!(width_mid_left > 95.0, "expected elastic pill stretch moving left, got {width_mid_left}");
        for _ in 0..90 {
            if !sp.step(1.0 / 60.0) {
                break;
            }
        }
        assert!(sp.is_settled());
        assert!(sp.left.value.abs() < 0.25);
        assert!((sp.right.value - 90.0).abs() < 0.25);

        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        assert!(css.contains("button.neon-qs-seg-btn-flat"));
        assert!(css.contains("button.neon-panel-switch-btn-flat"));
        assert!(css.contains(".neon-qs-swipe-clip"));
    }

    #[test]
    fn control_center_toggle_row_packing_is_balanced_across_presets() {
        let essentials = plan_toggle_rows(&neon_config::ControlCenterConfig::default());
        assert_eq!(essentials.len(), 2);
        assert!(essentials[0].focus);
        assert_eq!(
            essentials[0].tiles,
            vec![QsTileId::Airplane, QsTileId::Hotspot]
        );
        assert!(!essentials[1].focus);
        assert_eq!(
            essentials[1].tiles,
            vec![
                QsTileId::DarkMode,
                QsTileId::Record,
                QsTileId::Displays,
                QsTileId::Settings
            ]
        );

        let minimal = plan_toggle_rows(&neon_config::ControlCenterConfig::minimal());
        assert_eq!(minimal.len(), 1);
        assert!(minimal[0].focus);
        assert_eq!(minimal[0].tiles, vec![QsTileId::DarkMode, QsTileId::Settings]);

        let all = plan_toggle_rows(&neon_config::ControlCenterConfig::all_enabled());
        assert_eq!(all.len(), 3);
        assert!(all[0].focus);
        assert_eq!(all[0].tiles, vec![QsTileId::Airplane, QsTileId::Hotspot]);
        assert_eq!(all[1].tiles.len(), 4);
        assert_eq!(all[2].tiles.len(), 4);

        let empty_cfg = neon_config::ControlCenterConfig {
            tile_airplane: false,
            tile_hotspot: false,
            tile_focus: false,
            tile_dark_mode: false,
            tile_record: false,
            tile_displays: false,
            tile_settings: false,
            tile_low_power: false,
            tile_mic_mute: false,
            tile_tiling: false,
            tile_tiling_layout: false,
            ..Default::default()
        };
        assert!(plan_toggle_rows(&empty_cfg).is_empty());
    }
}
