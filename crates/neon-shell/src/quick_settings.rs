//! NEON DE Xiaomi HyperOS-Inspired Frosted-Glass Quick Settings / Control Center
//! (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Architecture:
//! - Tight-fitting `"neon-quick-settings"` layer surface anchored Top+Right (or Bottom+Right in
//!   Combined Bottom mode) so `neon-renderer` renders a true real-time GPU Gaussian-blurred
//!   desktop backdrop strictly inside the Control Center's rounded bounds.
//! - Paired with a transparent `"neon-quick-settings-backdrop"` click-catcher so clicking outside
//!   or pressing `Esc` dismisses Quick Settings cleanly.
//! - Uses an in-place `gtk4::Stack` (`"main"`, `"wifi"`, `"bluetooth"`) with horizontal slide
//!   transitions so clicking the Wi-Fi or Bluetooth arrow smoothly transitions inside the same
//!   Control Center card (HyperOS / Android expandable sub-menu pattern).
//! - Layout:
//!   1. Header: Battery pill (left) + compact rounded Power button (right)
//!   2. 2×1 HyperOS big rounded Wi-Fi & Bluetooth split connectivity cards
//!   3. Unified Display Brightness, Sound Output (+ Output Device dropdown), and Microphone Input
//!      (+ Input Device dropdown & mic volume/mute controls) rounded card
//!   4. 4 compact circular HyperOS quick-toggle buttons: Auto-Tiling, Layout (`Dwindle`/`Master`),
//!      Dark Mode, and Screenshot
//!   5. Compact rounded Power Mode pill selector (`Power Saver | Balanced | Performance`)

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, EventControllerKey, GestureClick,
    Label, Orientation, PasswordEntry, Revealer, RevealerTransitionType, Scale, ScrolledWindow,
    Separator, Stack, StackTransitionType, Switch, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, EffectsInfo, IpcRequest, WindowBehaviorInfo};
use neon_system::{
    SystemAction, SystemActionSender, SystemSnapshot,
    audio::AudioSink,
    bluetooth::{
        BluetoothDevice, list_all_bluetooth_devices, pair_device, set_bluetooth_discovery,
        set_device_connected,
    },
    network::{WifiAccessPoint, connect_wifi, list_wifi_networks},
    power::{BatteryState, read_backlight_percent},
};

use crate::{
    ipc_bridge::IpcCommandSender,
    notifications::NotificationOverlay,
    power_menu::PowerMenuOverlay,
    qs_icons::{QsIconKind, QsVectorIcon},
};

const QS_WIDTH: i32 = 324;

type StateChangeListeners = Rc<RefCell<Vec<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;
type AudioDeviceSig = Vec<(u32, String, bool)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Main,
    Wifi,
    Bluetooth,
}

enum SubpageBgEvent {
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

/// Live HyperOS-inspired frosted-glass Quick Settings panel anchored beneath the top-right cluster.
#[derive(Clone)]
pub struct QuickSettingsPanel {
    backdrop_window: ApplicationWindow,
    window: ApplicationWindow,
    ipc: IpcCommandSender,
    is_open: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    on_before_open: VoidCallback,
    on_state_listeners: StateChangeListeners,
    syncing: Rc<Cell<bool>>,
    // In-place Stack for Main / Wi-Fi / Bluetooth HyperOS sub-menus
    page_stack: Stack,
    active_page: Rc<Cell<ActivePage>>,
    // Header
    header_battery_box: GtkBox,
    header_battery_icon: QsVectorIcon,
    header_battery_lbl: Label,
    header_title_lbl: Label,
    // Connectivity Row: 2×1 HyperOS big rounded split cards
    wifi_pill: GtkBox,
    wifi_main_btn: Button,
    wifi_sub: Label,
    wifi_enabled_state: Rc<Cell<bool>>,
    bt_pill: GtkBox,
    bt_main_btn: Button,
    bt_sub: Label,
    bt_powered_state: Rc<Cell<bool>>,
    // In-Place Wi-Fi Sub-Menu widgets
    wifi_page_switch: Switch,
    wifi_page_status: Label,
    wifi_page_list: GtkBox,
    wifi_pw_revealer: Revealer,
    wifi_pw_entry: PasswordEntry,
    wifi_pw_ssid: Rc<RefCell<Option<String>>>,
    // In-Place Bluetooth Sub-Menu widgets
    bt_page_switch: Switch,
    bt_page_status: Label,
    bt_page_list: GtkBox,
    bg_tx: mpsc::Sender<SubpageBgEvent>,
    // Unified Display, Output & Input Audio Sliders Card
    brightness_card: GtkBox,
    sliders_divider: Separator,
    brightness_pct_label: Label,
    brightness_scale: Scale,
    audio_card: GtkBox,
    vol_pct_label: Label,
    volume_scale: Scale,
    mute_btn: Button,
    mute_icon: QsVectorIcon,
    out_dev_btn: Button,
    out_dev_lbl: Label,
    out_dev_chevron: QsVectorIcon,
    out_dev_revealer: Revealer,
    out_dev_list: GtkBox,
    last_sinks_sig: Rc<RefCell<AudioDeviceSig>>,
    mic_card: GtkBox,
    mic_pct_label: Label,
    mic_scale: Scale,
    mic_mute_btn: Button,
    mic_mute_icon: QsVectorIcon,
    in_dev_btn: Button,
    in_dev_lbl: Label,
    in_dev_chevron: QsVectorIcon,
    in_dev_revealer: Revealer,
    in_dev_list: GtkBox,
    last_sources_sig: Rc<RefCell<AudioDeviceSig>>,
    // Compact HyperOS Circular Quick-Toggle Tiles
    tiling_btn: Button,
    tiling_layout_btn: Button,
    tiling_layout_icon: QsVectorIcon,
    tiling_layout_lbl: Label,
    auto_tiling_enabled: Rc<Cell<bool>>,
    tiling_layout_name: Rc<RefCell<String>>,
    dark_mode_btn: Button,
    is_light_theme: Rc<Cell<bool>>,
    // Power Mode Rounded Pill Bar
    pm_saver_btn: Button,
    pm_balanced_btn: Button,
    pm_perf_btn: Button,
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
        toast_overlay: NotificationOverlay,
        power_menu: PowerMenuOverlay,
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
        //    its exact rounded rectangle in real time.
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
        let wifi_enabled_state = Rc::new(Cell::new(false));
        let bt_powered_state = Rc::new(Cell::new(false));
        let is_light_theme = Rc::new(Cell::new(false));
        let is_open = Rc::new(Cell::new(false));
        let anim_gen = Rc::new(Cell::new(0u64));
        let on_state_listeners: StateChangeListeners = Rc::new(RefCell::new(Vec::new()));
        let active_page = Rc::new(Cell::new(ActivePage::Main));
        let wifi_pw_ssid: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let (bg_tx, bg_rx) = mpsc::channel::<SubpageBgEvent>();
        let last_sinks_sig: Rc<RefCell<AudioDeviceSig>> = Rc::new(RefCell::new(Vec::new()));
        let last_sources_sig: Rc<RefCell<AudioDeviceSig>> = Rc::new(RefCell::new(Vec::new()));

        // Outer HyperOS frosted-glass container wrapping the in-place Stack
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-qs-panel-card");
        card.set_size_request(QS_WIDTH, -1);

        let page_stack = Stack::new();
        page_stack.set_hhomogeneous(true);
        page_stack.set_vhomogeneous(false);
        page_stack.set_transition_type(StackTransitionType::SlideLeftRight);
        page_stack.set_transition_duration(220);

        // =========================================================================
        // PAGE 1: MAIN HYPEROS CONTROL CENTER
        // =========================================================================
        let main_page = GtkBox::new(Orientation::Vertical, 9);
        main_page.add_css_class("neon-qs-page");

        // --- Header: Battery Pill (left) + Compact Power Button (right) ---
        let header_row = GtkBox::new(Orientation::Horizontal, 8);
        header_row.set_valign(Align::Center);

        let header_battery_box = GtkBox::new(Orientation::Horizontal, 5);
        header_battery_box.add_css_class("neon-qs-status-pill");
        header_battery_box.set_valign(Align::Center);
        let header_battery_icon = QsVectorIcon::new_sized(
            QsIconKind::Battery {
                pct: 100,
                charging: false,
            },
            21,
            12,
        );
        let header_battery_lbl = Label::new(Some("100%"));
        header_battery_lbl.add_css_class("neon-cc-title");
        header_battery_box.append(header_battery_icon.widget());
        header_battery_box.append(&header_battery_lbl);

        let header_title_lbl = Label::new(Some("Control Center"));
        header_title_lbl.add_css_class("neon-cc-title");
        header_title_lbl.set_visible(false);

        let header_spacer = GtkBox::new(Orientation::Horizontal, 0);
        header_spacer.set_hexpand(true);

        let power_menu_btn = Button::new();
        power_menu_btn.add_css_class("neon-qs-header-power-btn");
        power_menu_btn.set_tooltip_text(Some("Power Menu"));
        let pm_btn_inner = GtkBox::new(Orientation::Horizontal, 5);
        pm_btn_inner.set_valign(Align::Center);
        let pm_btn_icon = QsVectorIcon::new(QsIconKind::Power, 13);
        let pm_btn_lbl = Label::new(Some("Power"));
        pm_btn_lbl.add_css_class("neon-qs-header-btn-lbl");
        pm_btn_inner.append(pm_btn_icon.widget());
        pm_btn_inner.append(&pm_btn_lbl);
        power_menu_btn.set_child(Some(&pm_btn_inner));

        header_row.append(&header_battery_box);
        header_row.append(&header_title_lbl);
        header_row.append(&header_spacer);
        header_row.append(&power_menu_btn);
        main_page.append(&header_row);

        // --- Row 1: Compact 2×1 Wi-Fi & Bluetooth Split Pills ---
        let conn_row = GtkBox::new(Orientation::Horizontal, 8);
        conn_row.set_homogeneous(true);
        conn_row.set_hexpand(true);

        let (wifi_pill, wifi_main_btn, wifi_sub, wifi_arrow_btn) =
            build_split_connectivity_pill(QsIconKind::Wifi { strength: 100 }, "Wi-Fi", "Checking…");
        {
            let sys_tx_w = sys_tx.clone();
            let wifi_state = Rc::clone(&wifi_enabled_state);
            wifi_main_btn.connect_clicked(move |_| {
                sys_tx_w.send(SystemAction::SetWifiEnabled(!wifi_state.get()));
            });
        }

        let (bt_pill, bt_main_btn, bt_sub, bt_arrow_btn) =
            build_split_connectivity_pill(QsIconKind::Bluetooth, "Bluetooth", "Checking…");
        {
            let sys_tx_b = sys_tx.clone();
            let bt_state = Rc::clone(&bt_powered_state);
            bt_main_btn.connect_clicked(move |_| {
                sys_tx_b.send(SystemAction::SetBluetoothPowered(!bt_state.get()));
            });
        }

        conn_row.append(&wifi_pill);
        conn_row.append(&bt_pill);
        main_page.append(&conn_row);

        // --- Row 2: Compact Display, Sound Output & Mic Input Sliders Card ---
        let sliders_stack = GtkBox::new(Orientation::Vertical, 6);
        sliders_stack.add_css_class("neon-qs-inner-card");

        // Display Brightness
        let brightness_card = GtkBox::new(Orientation::Vertical, 2);
        let bright_head = GtkBox::new(Orientation::Horizontal, 6);
        bright_head.set_valign(Align::Center);
        let bright_title = Label::new(Some("Display"));
        bright_title.add_css_class("neon-cc-title");
        bright_title.set_hexpand(true);
        bright_title.set_halign(Align::Start);

        let initial_brightness = read_backlight_percent();
        let brightness_pct_label =
            Label::new(Some(&format!("{}%", initial_brightness.unwrap_or(100))));
        brightness_pct_label.add_css_class("neon-cc-sub");
        bright_head.append(&bright_title);
        bright_head.append(&brightness_pct_label);

        let bright_row = GtkBox::new(Orientation::Horizontal, 8);
        bright_row.set_valign(Align::Center);
        let dim_sun = centered_slot_icon(QsIconKind::SunHigh, 15, 20, false);
        let brightness_scale = Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
        brightness_scale.add_css_class("neon-cc-slider");
        brightness_scale.set_draw_value(false);
        brightness_scale.set_hexpand(true);
        brightness_scale.set_valign(Align::Center);
        brightness_scale.set_value(f64::from(initial_brightness.unwrap_or(100)));
        {
            let sys_tx_br = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = brightness_pct_label.clone();
            brightness_scale.connect_value_changed(move |s| {
                let pct = s.value().round() as u32;
                pct_lbl.set_text(&format!("{pct}%"));
                if syncing_c.get() {
                    return;
                }
                sys_tx_br.send(SystemAction::SetBrightness(pct));
            });
        }
        bright_row.append(&dim_sun);
        bright_row.append(&brightness_scale);

        brightness_card.append(&bright_head);
        brightness_card.append(&bright_row);
        brightness_card.set_visible(initial_brightness.is_some());

        let sliders_divider = Separator::new(Orientation::Horizontal);
        sliders_divider.add_css_class("neon-cc-slider-divider");
        sliders_divider.set_visible(initial_brightness.is_some());

        // Sound Output (with inline Output Device Dropdown)
        let audio_card = GtkBox::new(Orientation::Vertical, 2);
        let audio_head = GtkBox::new(Orientation::Horizontal, 6);
        audio_head.set_valign(Align::Center);
        let sound_title = Label::new(Some("Output"));
        sound_title.add_css_class("neon-cc-title");
        sound_title.set_halign(Align::Start);

        let (out_dev_btn, out_dev_lbl, out_dev_chevron) = build_device_dropdown_pill("Speakers");
        out_dev_btn.set_tooltip_text(Some("Choose sound output device"));

        let out_head_spacer = GtkBox::new(Orientation::Horizontal, 0);
        out_head_spacer.set_hexpand(true);

        let vol_pct_label = Label::new(Some("70%"));
        vol_pct_label.add_css_class("neon-cc-sub");
        audio_head.append(&sound_title);
        audio_head.append(&out_dev_btn);
        audio_head.append(&out_head_spacer);
        audio_head.append(&vol_pct_label);

        let sound_row = GtkBox::new(Orientation::Horizontal, 8);
        sound_row.set_valign(Align::Center);

        let mute_icon = QsVectorIcon::new(QsIconKind::SpeakerHigh, 15);
        let mute_btn = Button::new();
        mute_btn.add_css_class("neon-cc-inline-icon-btn");
        mute_btn.set_size_request(20, 20);
        mute_btn.set_halign(Align::Center);
        mute_btn.set_valign(Align::Center);
        mute_btn.set_child(Some(mute_icon.widget()));
        mute_btn.set_tooltip_text(Some("Mute / Unmute Output"));
        {
            let sys_tx_m = sys_tx.clone();
            mute_btn.connect_clicked(move |_| {
                sys_tx_m.send(SystemAction::ToggleSinkMute);
            });
        }

        let volume_scale = Scale::with_range(Orientation::Horizontal, 0.0, 150.0, 2.0);
        volume_scale.add_css_class("neon-cc-slider");
        volume_scale.set_draw_value(false);
        volume_scale.set_hexpand(true);
        volume_scale.set_valign(Align::Center);
        volume_scale.set_value(70.0);
        {
            let sys_tx_v = sys_tx.clone();
            let syncing_c = Rc::clone(&syncing);
            let pct_lbl = vol_pct_label.clone();
            volume_scale.connect_value_changed(move |s| {
                pct_lbl.set_text(&format!("{:.0}%", s.value()));
                if syncing_c.get() {
                    return;
                }
                let vol = (s.value() as f32) / 100.0;
                sys_tx_v.send(SystemAction::SetSinkVolume(vol));
            });
        }

        sound_row.append(&mute_btn);
        sound_row.append(&volume_scale);

        let out_dev_revealer = Revealer::new();
        out_dev_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        out_dev_revealer.set_transition_duration(180);
        out_dev_revealer.set_reveal_child(false);
        let out_dev_list = GtkBox::new(Orientation::Vertical, 3);
        out_dev_list.add_css_class("neon-qs-device-list");
        out_dev_revealer.set_child(Some(&out_dev_list));

        audio_card.append(&audio_head);
        audio_card.append(&sound_row);
        audio_card.append(&out_dev_revealer);

        let mic_divider = Separator::new(Orientation::Horizontal);
        mic_divider.add_css_class("neon-cc-slider-divider");

        // Microphone / Input (Input Device Dropdown + Input Volume Slider + Mute)
        let mic_card = GtkBox::new(Orientation::Vertical, 2);
        let mic_head = GtkBox::new(Orientation::Horizontal, 6);
        mic_head.set_valign(Align::Center);
        let mic_title = Label::new(Some("Input"));
        mic_title.add_css_class("neon-cc-title");
        mic_title.set_halign(Align::Start);

        let (in_dev_btn, in_dev_lbl, in_dev_chevron) = build_device_dropdown_pill("Microphone");
        in_dev_btn.set_tooltip_text(Some("Choose microphone input device"));

        let in_head_spacer = GtkBox::new(Orientation::Horizontal, 0);
        in_head_spacer.set_hexpand(true);

        let mic_pct_label = Label::new(Some("100%"));
        mic_pct_label.add_css_class("neon-cc-sub");
        mic_head.append(&mic_title);
        mic_head.append(&in_dev_btn);
        mic_head.append(&in_head_spacer);
        mic_head.append(&mic_pct_label);

        let mic_row = GtkBox::new(Orientation::Horizontal, 8);
        mic_row.set_valign(Align::Center);

        let mic_mute_icon = QsVectorIcon::new(QsIconKind::Mic, 15);
        let mic_mute_btn = Button::new();
        mic_mute_btn.add_css_class("neon-cc-inline-icon-btn");
        mic_mute_btn.set_size_request(20, 20);
        mic_mute_btn.set_halign(Align::Center);
        mic_mute_btn.set_valign(Align::Center);
        mic_mute_btn.set_child(Some(mic_mute_icon.widget()));
        mic_mute_btn.set_tooltip_text(Some("Mute / Unmute Microphone"));
        {
            let sys_tx_mm = sys_tx.clone();
            mic_mute_btn.connect_clicked(move |_| {
                sys_tx_mm.send(SystemAction::ToggleSourceMute);
            });
        }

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
            mic_scale.connect_value_changed(move |s| {
                pct_lbl.set_text(&format!("{:.0}%", s.value()));
                if syncing_c.get() {
                    return;
                }
                let vol = (s.value() as f32) / 100.0;
                sys_tx_mv.send(SystemAction::SetSourceVolume(vol));
            });
        }

        mic_row.append(&mic_mute_btn);
        mic_row.append(&mic_scale);

        let in_dev_revealer = Revealer::new();
        in_dev_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        in_dev_revealer.set_transition_duration(180);
        in_dev_revealer.set_reveal_child(false);
        let in_dev_list = GtkBox::new(Orientation::Vertical, 3);
        in_dev_list.add_css_class("neon-qs-device-list");
        in_dev_revealer.set_child(Some(&in_dev_list));

        mic_card.append(&mic_head);
        mic_card.append(&mic_row);
        mic_card.append(&in_dev_revealer);

        sliders_stack.append(&brightness_card);
        sliders_stack.append(&sliders_divider);
        sliders_stack.append(&audio_card);
        sliders_stack.append(&mic_divider);
        sliders_stack.append(&mic_card);
        main_page.append(&sliders_stack);

        // Toggle Output / Input device dropdowns mutually exclusively
        {
            let out_rev = out_dev_revealer.clone();
            let out_chev = out_dev_chevron.clone();
            let in_rev = in_dev_revealer.clone();
            let in_chev = in_dev_chevron.clone();
            out_dev_btn.connect_clicked(move |_| {
                let open = !out_rev.reveals_child();
                out_rev.set_reveal_child(open);
                if open {
                    out_chev.add_css_class("expanded");
                    in_rev.set_reveal_child(false);
                    in_chev.remove_css_class("expanded");
                } else {
                    out_chev.remove_css_class("expanded");
                }
            });
        }
        {
            let in_rev = in_dev_revealer.clone();
            let in_chev = in_dev_chevron.clone();
            let out_rev = out_dev_revealer.clone();
            let out_chev = out_dev_chevron.clone();
            in_dev_btn.connect_clicked(move |_| {
                let open = !in_rev.reveals_child();
                in_rev.set_reveal_child(open);
                if open {
                    in_chev.add_css_class("expanded");
                    out_rev.set_reveal_child(false);
                    out_chev.remove_css_class("expanded");
                } else {
                    in_chev.remove_css_class("expanded");
                }
            });
        }

        // --- Row 3: Compact Rounded HyperOS Circular Quick-Toggle Tiles ---
        let toggles_row = GtkBox::new(Orientation::Horizontal, 8);
        toggles_row.add_css_class("neon-qs-circles-row");
        toggles_row.set_homogeneous(true);
        toggles_row.set_hexpand(true);

        let auto_tiling_enabled = Rc::new(Cell::new(false));
        let tiling_layout_name = Rc::new(RefCell::new("dwindle".to_string()));

        let (tiling_col, tiling_btn, _, _) =
            build_hyperos_circle_tile(QsIconKind::Tiling, "Tiling");
        tiling_btn.set_tooltip_text(Some("Toggle Auto-Tiling (Super+T)"));

        let (layout_col, tiling_layout_btn, tiling_layout_icon, tiling_layout_lbl) =
            build_hyperos_circle_tile(QsIconKind::LayoutDwindle, "Dwindle");
        tiling_layout_btn.set_tooltip_text(Some("Switch Tiling Layout (Dwindle ↔ Master–Stack)"));

        let (dark_col, dark_mode_btn, _, _) =
            build_hyperos_circle_tile(QsIconKind::Moon, "Dark Mode");
        dark_mode_btn.add_css_class("active");
        dark_mode_btn.set_tooltip_text(Some("Toggle Dark / Light Theme"));

        let (shot_col, shot_btn, _, _) =
            build_hyperos_circle_tile(QsIconKind::Screenshot, "Screenshot");
        shot_btn.set_tooltip_text(Some("Screenshot & Screen Record"));

        {
            let ipc_t = ipc.clone();
            let enabled_c = Rc::clone(&auto_tiling_enabled);
            let layout_c = Rc::clone(&tiling_layout_name);
            let btn_c = tiling_btn.clone();
            let lbtn_c = tiling_layout_btn.clone();
            let lico_c = tiling_layout_icon.clone();
            let llbl_c = tiling_layout_lbl.clone();
            tiling_btn.connect_clicked(move |_| {
                let next = !enabled_c.get();
                enabled_c.set(next);
                sync_tiling_tiles_ui(&btn_c, &lbtn_c, &lico_c, &llbl_c, next, &layout_c.borrow());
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
            let llbl_c = tiling_layout_lbl.clone();
            tiling_layout_btn.connect_clicked(move |_| {
                let next_layout = if layout_c.borrow().eq_ignore_ascii_case("master_stack") {
                    "dwindle"
                } else {
                    "master_stack"
                };
                *layout_c.borrow_mut() = next_layout.to_string();
                sync_tiling_tiles_ui(&btn_c, &lbtn_c, &lico_c, &llbl_c, enabled_c.get(), next_layout);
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

        toggles_row.append(&tiling_col);
        toggles_row.append(&layout_col);
        toggles_row.append(&dark_col);
        toggles_row.append(&shot_col);
        main_page.append(&toggles_row);

        // --- Row 4: Compact HyperOS Rounded Pill Power Mode Bar ---
        let pm_track = GtkBox::new(Orientation::Horizontal, 4);
        pm_track.add_css_class("neon-qs-seg-track");
        pm_track.set_homogeneous(true);

        let pm_saver_btn = build_power_seg_btn("Power Saver");
        let pm_balanced_btn = build_power_seg_btn("Balanced");
        pm_balanced_btn.add_css_class("active");
        let pm_perf_btn = build_power_seg_btn("Performance");

        for (btn, profile) in [
            (&pm_saver_btn, "power-saver"),
            (&pm_balanced_btn, "balanced"),
            (&pm_perf_btn, "performance"),
        ] {
            let tx = sys_tx.clone();
            let b_saver = pm_saver_btn.clone();
            let b_bal = pm_balanced_btn.clone();
            let b_perf = pm_perf_btn.clone();
            let prof = profile.to_string();
            btn.connect_clicked(move |_| {
                set_active_power_seg(&b_saver, &b_bal, &b_perf, &prof);
                tx.send(SystemAction::SetPowerProfile(prof.clone()));
            });
        }

        pm_track.append(&pm_saver_btn);
        pm_track.append(&pm_balanced_btn);
        pm_track.append(&pm_perf_btn);
        main_page.append(&pm_track);

        // =========================================================================
        // PAGE 2: REFINED IN-PLACE WI-FI SUB-MENU
        // =========================================================================
        let wifi_page = GtkBox::new(Orientation::Vertical, 9);
        wifi_page.add_css_class("neon-qs-page");
        let (wifi_sub_head, wifi_back_btn, wifi_rescan_btn, wifi_page_switch, wifi_page_status) =
            build_subpage_header("Wi-Fi", "Scanning nearby networks…");
        wifi_page.append(&wifi_sub_head);

        // Inline Wi-Fi password bar wrapped in a smooth Revealer
        let wifi_pw_revealer = Revealer::new();
        wifi_pw_revealer.set_transition_type(RevealerTransitionType::SlideDown);
        wifi_pw_revealer.set_transition_duration(200);
        wifi_pw_revealer.set_reveal_child(false);

        let wifi_pw_box = GtkBox::new(Orientation::Horizontal, 6);
        let wifi_pw_entry = PasswordEntry::new();
        wifi_pw_entry.add_css_class("neon-qs-pw-entry");
        wifi_pw_entry.set_hexpand(true);
        wifi_pw_entry.set_show_peek_icon(true);
        wifi_pw_entry.set_placeholder_text(Some("Wi-Fi Password"));
        let wifi_pw_connect_btn = Button::with_label("Connect");
        wifi_pw_connect_btn.add_css_class("neon-qs-pw-connect-btn");
        wifi_pw_box.append(&wifi_pw_entry);
        wifi_pw_box.append(&wifi_pw_connect_btn);
        wifi_pw_revealer.set_child(Some(&wifi_pw_box));
        wifi_page.append(&wifi_pw_revealer);

        let wifi_list_card = GtkBox::new(Orientation::Vertical, 0);
        wifi_list_card.add_css_class("neon-qs-subpage-card");
        let wifi_scroller = ScrolledWindow::builder()
            .max_content_height(292)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        let wifi_page_list = GtkBox::new(Orientation::Vertical, 3);
        wifi_scroller.set_child(Some(&wifi_page_list));
        wifi_list_card.append(&wifi_scroller);
        wifi_page.append(&wifi_list_card);

        // =========================================================================
        // PAGE 3: REFINED IN-PLACE BLUETOOTH SUB-MENU
        // =========================================================================
        let bt_page = GtkBox::new(Orientation::Vertical, 9);
        bt_page.add_css_class("neon-qs-page");
        let (bt_sub_head, bt_back_btn, bt_rescan_btn, bt_page_switch, bt_page_status) =
            build_subpage_header("Bluetooth", "Loading devices…");
        bt_page.append(&bt_sub_head);

        let bt_list_card = GtkBox::new(Orientation::Vertical, 0);
        bt_list_card.add_css_class("neon-qs-subpage-card");
        let bt_scroller = ScrolledWindow::builder()
            .max_content_height(292)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        let bt_page_list = GtkBox::new(Orientation::Vertical, 3);
        bt_scroller.set_child(Some(&bt_page_list));
        bt_list_card.append(&bt_scroller);
        bt_page.append(&bt_list_card);

        page_stack.add_named(&main_page, Some("main"));
        page_stack.add_named(&wifi_page, Some("wifi"));
        page_stack.add_named(&bt_page, Some("bluetooth"));
        page_stack.set_visible_child_name("main");

        card.append(&page_stack);
        window.set_child(Some(&card));
        window.set_visible(false);

        let panel = Self {
            backdrop_window,
            window,
            ipc: ipc.clone(),
            is_open,
            anim_gen,
            motion_enabled: Rc::new(Cell::new(true)),
            speed_scale: Rc::new(Cell::new(1.0)),
            on_before_open: Rc::new(RefCell::new(None)),
            on_state_listeners,
            syncing,
            page_stack,
            active_page,
            header_battery_box,
            header_battery_icon,
            header_battery_lbl,
            header_title_lbl,
            wifi_pill,
            wifi_main_btn,
            wifi_sub,
            wifi_enabled_state,
            bt_pill,
            bt_main_btn,
            bt_sub,
            bt_powered_state,
            wifi_page_switch,
            wifi_page_status,
            wifi_page_list,
            wifi_pw_revealer,
            wifi_pw_entry,
            wifi_pw_ssid,
            bt_page_switch,
            bt_page_status,
            bt_page_list,
            bg_tx,
            brightness_card,
            sliders_divider,
            brightness_pct_label,
            brightness_scale,
            audio_card,
            vol_pct_label,
            volume_scale,
            mute_btn,
            mute_icon,
            out_dev_btn,
            out_dev_lbl,
            out_dev_chevron,
            out_dev_revealer,
            out_dev_list,
            last_sinks_sig,
            mic_card,
            mic_pct_label,
            mic_scale,
            mic_mute_btn,
            mic_mute_icon,
            in_dev_btn,
            in_dev_lbl,
            in_dev_chevron,
            in_dev_revealer,
            in_dev_list,
            last_sources_sig,
            tiling_btn,
            tiling_layout_btn,
            tiling_layout_icon,
            tiling_layout_lbl,
            auto_tiling_enabled,
            tiling_layout_name,
            dark_mode_btn,
            is_light_theme,
            pm_saver_btn,
            pm_balanced_btn,
            pm_perf_btn,
            anchor_bottom: Rc::new(Cell::new(false)),
            bottom_margin: Rc::new(Cell::new(82)),
            sys_tx,
            toast_overlay,
        };

        // Wire Power Menu button -> closes Quick Settings cleanly and opens Power Menu
        {
            let p = panel.clone();
            let pm = power_menu;
            power_menu_btn.connect_clicked(move |_| {
                p.close_immediate();
                pm.open();
            });
        }

        // Wire Screenshot button -> closes Quick Settings cleanly and opens Screenshot UI
        {
            let p = panel.clone();
            let ipc_s = ipc;
            shot_btn.connect_clicked(move |_| {
                p.close_immediate();
                ipc_s.send(IpcRequest::OpenScreenshotUi);
            });
        }

        // Wire Wi-Fi & Bluetooth arrows -> smooth in-place HyperOS sub-menu navigation
        {
            let p = panel.clone();
            wifi_arrow_btn.connect_clicked(move |_| p.open_subpage(ActivePage::Wifi));
        }
        {
            let p = panel.clone();
            bt_arrow_btn.connect_clicked(move |_| p.open_subpage(ActivePage::Bluetooth));
        }
        {
            let p = panel.clone();
            wifi_back_btn.connect_clicked(move |_| p.return_to_main(false));
        }
        {
            let p = panel.clone();
            bt_back_btn.connect_clicked(move |_| p.return_to_main(false));
        }

        // Wire sub-page Rescan buttons
        {
            let p = panel.clone();
            wifi_rescan_btn.connect_clicked(move |_| p.load_wifi_networks(true));
        }
        {
            let p = panel.clone();
            bt_rescan_btn.connect_clicked(move |_| p.load_bluetooth_devices(true));
        }

        // Wire sub-page power Switches
        {
            let p = panel.clone();
            panel.wifi_page_switch.connect_state_set(move |_, active| {
                if !p.syncing.get() {
                    p.wifi_enabled_state.set(active);
                    p.sys_tx.send(SystemAction::SetWifiEnabled(active));
                    if active {
                        let p2 = p.clone();
                        glib::timeout_add_local_once(Duration::from_millis(650), move || {
                            if p2.active_page.get() == ActivePage::Wifi {
                                p2.load_wifi_networks(true);
                            }
                        });
                    } else {
                        p.wifi_page_status.set_text("Wi-Fi is turned off");
                        clear_box(&p.wifi_page_list);
                        append_placeholder(&p.wifi_page_list, "Turn on Wi-Fi to view networks");
                    }
                }
                glib::Propagation::Proceed
            });
        }
        {
            let p = panel.clone();
            panel.bt_page_switch.connect_state_set(move |_, active| {
                if !p.syncing.get() {
                    p.bt_powered_state.set(active);
                    p.sys_tx.send(SystemAction::SetBluetoothPowered(active));
                    if active {
                        p.bt_page_status.set_text("Turning Bluetooth on…");
                        let p2 = p.clone();
                        glib::timeout_add_local_once(Duration::from_millis(900), move || {
                            if p2.active_page.get() == ActivePage::Bluetooth {
                                p2.load_bluetooth_devices(false);
                            }
                        });
                    } else {
                        p.bt_page_status.set_text("Bluetooth is turned off");
                        clear_box(&p.bt_page_list);
                        append_placeholder(&p.bt_page_list, "Turn on Bluetooth to view devices");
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

        // Escape key: navigates back from Wi-Fi/Bluetooth sub-menu, or closes from Main
        for w in [&panel.window, &panel.backdrop_window] {
            let key_ctrl = EventControllerKey::new();
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape && p.is_open.get() {
                    if p.active_page.get() != ActivePage::Main {
                        p.return_to_main(false);
                    } else {
                        p.close();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            w.add_controller(key_ctrl);
        }

        // Poll background Wi-Fi / Bluetooth worker responses cleanly on the GTK main loop
        {
            let p = panel.clone();
            glib::timeout_add_local(Duration::from_millis(80), move || {
                while let Ok(evt) = bg_rx.try_recv() {
                    p.handle_bg_event(evt);
                }
                glib::ControlFlow::Continue
            });
        }

        panel
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    pub fn add_on_state_change<F: Fn(bool) + 'static>(&self, cb: F) {
        self.on_state_listeners.borrow_mut().push(Box::new(cb));
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
        let dur = if self.motion_enabled.get() {
            ((220.0 / self.speed_scale.get()).round() as u32).clamp(90, 400)
        } else {
            0
        };
        self.page_stack.set_transition_duration(dur);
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
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open(&self) {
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
        self.sys_tx.send(SystemAction::RefreshNow);
        self.refresh_brightness();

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
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.backdrop_window.set_visible(false);
        self.window.set_visible(false);
        self.toast_overlay.set_suppressed(false);
        if was_active {
            self.notify_state_change(false);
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
        self.out_dev_revealer.set_reveal_child(false);
        self.out_dev_chevron.remove_css_class("expanded");
        self.in_dev_revealer.set_reveal_child(false);
        self.in_dev_chevron.remove_css_class("expanded");
        self.return_to_main(true);
    }

    fn return_to_main(&self, immediate: bool) {
        self.active_page.set(ActivePage::Main);
        self.wifi_pw_revealer.set_reveal_child(false);
        *self.wifi_pw_ssid.borrow_mut() = None;
        if immediate {
            let prev_dur = self.page_stack.transition_duration();
            self.page_stack.set_transition_duration(0);
            self.page_stack.set_visible_child_name("main");
            self.page_stack.set_transition_duration(prev_dur);
        } else {
            self.page_stack.set_visible_child_name("main");
        }
        if gtk4_layer_shell::is_supported() && self.is_open.get() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }
    }

    fn open_subpage(&self, page: ActivePage) {
        self.out_dev_revealer.set_reveal_child(false);
        self.out_dev_chevron.remove_css_class("expanded");
        self.in_dev_revealer.set_reveal_child(false);
        self.in_dev_chevron.remove_css_class("expanded");
        self.wifi_pw_revealer.set_reveal_child(false);
        *self.wifi_pw_ssid.borrow_mut() = None;

        self.active_page.set(page);
        match page {
            ActivePage::Wifi => {
                self.syncing.set(true);
                self.wifi_page_switch.set_active(self.wifi_enabled_state.get());
                self.syncing.set(false);
                self.page_stack.set_visible_child_name("wifi");
                self.load_wifi_networks(false);
                self.load_wifi_networks(true);
            }
            ActivePage::Bluetooth => {
                self.syncing.set(true);
                self.bt_page_switch.set_active(self.bt_powered_state.get());
                self.syncing.set(false);
                self.page_stack.set_visible_child_name("bluetooth");
                self.load_bluetooth_devices(false);
            }
            ActivePage::Main => self.return_to_main(false),
        }
    }

    /// Programmatically navigates to the in-place Wi-Fi or Bluetooth sub-menu (used for UI verification).
    pub fn open_dropdown_for_test(&self, which: &str) {
        match which {
            "wifi" => self.open_subpage(ActivePage::Wifi),
            "bluetooth" => self.open_subpage(ActivePage::Bluetooth),
            _ => {}
        }
    }

    fn load_wifi_networks(&self, rescan: bool) {
        if !rescan {
            clear_box(&self.wifi_page_list);
            append_placeholder(&self.wifi_page_list, "Loading nearby networks…");
        }
        self.wifi_page_status.set_text(if rescan {
            "Scanning nearby networks…"
        } else {
            "Loading networks…"
        });
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let nets = list_wifi_networks(rescan);
            let _ = tx.send(SubpageBgEvent::WifiList(nets));
        });
    }

    fn load_bluetooth_devices(&self, discover: bool) {
        if !discover {
            clear_box(&self.bt_page_list);
            append_placeholder(&self.bt_page_list, "Loading Bluetooth devices…");
        }
        self.bt_page_status.set_text(if discover {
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
            let _ = tx.send(SubpageBgEvent::BtList(devs));
            if discover {
                std::thread::sleep(Duration::from_millis(2800));
                let devs2 = list_all_bluetooth_devices();
                let _ = tx.send(SubpageBgEvent::BtList(devs2));
                let _ = set_bluetooth_discovery(false);
            }
        });
    }

    fn submit_wifi_password(&self) {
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
        self.wifi_page_status
            .set_text(&format!("Connecting to {ssid}…"));
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let res = connect_wifi(&ssid, Some(&pw));
            let _ = tx.send(SubpageBgEvent::WifiConnectResult {
                ssid,
                secured: true,
                res,
            });
        });
    }

    fn handle_bg_event(&self, evt: SubpageBgEvent) {
        match evt {
            SubpageBgEvent::WifiList(aps) => {
                if self.active_page.get() != ActivePage::Wifi {
                    return;
                }
                clear_box(&self.wifi_page_list);
                if !self.wifi_enabled_state.get() {
                    self.wifi_page_status.set_text("Wi-Fi is turned off");
                    append_placeholder(&self.wifi_page_list, "Turn on Wi-Fi to view networks");
                    return;
                }
                self.wifi_page_status.set_text(&format!(
                    "{} network{} available",
                    aps.len(),
                    if aps.len() == 1 { "" } else { "s" }
                ));
                if aps.is_empty() {
                    append_placeholder(&self.wifi_page_list, "No nearby Wi-Fi networks found");
                    return;
                }
                for ap in aps {
                    let row_btn = Button::new();
                    row_btn.add_css_class("neon-qs-dd-item");
                    if ap.in_use {
                        row_btn.add_css_class("connected");
                    }

                    let hbox = GtkBox::new(Orientation::Horizontal, 9);
                    hbox.set_valign(Align::Center);

                    let sig_icon = QsVectorIcon::new(QsIconKind::Wifi { strength: ap.strength }, 14);
                    let icon_badge = build_dd_icon_circle(&sig_icon, ap.in_use);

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

                    hbox.append(&icon_badge);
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
                        p.wifi_page_status
                            .set_text(&format!("Connecting to {ssid}…"));
                        let tx = p.bg_tx.clone();
                        let s_clone = ssid.clone();
                        std::thread::spawn(move || {
                            let res = connect_wifi(&s_clone, None);
                            let _ = tx.send(SubpageBgEvent::WifiConnectResult {
                                ssid: s_clone,
                                secured,
                                res,
                            });
                        });
                    });

                    self.wifi_page_list.append(&row_btn);
                }
            }
            SubpageBgEvent::WifiConnectResult { ssid, secured, res } => {
                if self.active_page.get() != ActivePage::Wifi {
                    return;
                }
                match res {
                    Ok(()) => {
                        self.wifi_page_status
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
                            self.wifi_page_status
                                .set_text(&format!("Enter password for {ssid}"));
                        } else {
                            let short: String = err.chars().take(34).collect();
                            self.wifi_page_status.set_text(&short);
                        }
                    }
                }
            }
            SubpageBgEvent::BtList(devs) => {
                if self.active_page.get() != ActivePage::Bluetooth {
                    return;
                }
                clear_box(&self.bt_page_list);
                if !self.bt_powered_state.get() {
                    self.bt_page_status.set_text("Bluetooth is turned off");
                    append_placeholder(&self.bt_page_list, "Turn on Bluetooth to view devices");
                    return;
                }
                self.bt_page_status.set_text(&format!(
                    "{} device{} found",
                    devs.len(),
                    if devs.len() == 1 { "" } else { "s" }
                ));
                if devs.is_empty() {
                    append_placeholder(
                        &self.bt_page_list,
                        "No Bluetooth devices — tap refresh to scan",
                    );
                    return;
                }
                for dev in devs {
                    let row_btn = Button::new();
                    row_btn.add_css_class("neon-qs-dd-item");
                    if dev.connected {
                        row_btn.add_css_class("connected");
                    }

                    let hbox = GtkBox::new(Orientation::Horizontal, 9);
                    hbox.set_valign(Align::Center);

                    let ic = QsVectorIcon::new(QsIconKind::from_bt_hint(dev.icon.as_deref()), 14);
                    let icon_badge = build_dd_icon_circle(&ic, dev.connected);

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

                    hbox.append(&icon_badge);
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
                        p.bt_page_status.set_text(&format!("{verb} {name}…"));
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
                            let _ = tx.send(SubpageBgEvent::BtActionResult { name: name_c, res });
                        });
                    });

                    self.bt_page_list.append(&row_btn);
                }
            }
            SubpageBgEvent::BtActionResult { name, res } => {
                if self.active_page.get() != ActivePage::Bluetooth {
                    return;
                }
                match res {
                    Ok(()) => self.bt_page_status.set_text(&format!("Updated {name}")),
                    Err(err) => {
                        let brief: String = err.chars().take(48).collect();
                        self.bt_page_status.set_text(&brief);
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
            let btn = Button::new();
            btn.add_css_class("neon-qs-device-item");
            if dev.is_default {
                btn.add_css_class("active");
            }
            btn.set_tooltip_text(Some(&dev.name));

            let row = GtkBox::new(Orientation::Horizontal, 7);
            row.set_valign(Align::Center);
            let ic = QsVectorIcon::new(icon_kind, 14);
            let lbl = Label::new(Some(&dev.name));
            lbl.add_css_class("neon-qs-device-item-lbl");
            lbl.set_hexpand(true);
            lbl.set_halign(Align::Start);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            lbl.set_max_width_chars(26);
            row.append(ic.widget());
            row.append(&lbl);

            if dev.is_default {
                let check = QsVectorIcon::new(QsIconKind::Check, 14);
                row.append(check.widget());
            }
            btn.set_child(Some(&row));

            let dev_id = dev.id;
            let dev_name = dev.name.clone();
            let tx = self.sys_tx.clone();
            let rev = if is_output {
                self.out_dev_revealer.clone()
            } else {
                self.in_dev_revealer.clone()
            };
            let chev = if is_output {
                self.out_dev_chevron.clone()
            } else {
                self.in_dev_chevron.clone()
            };
            let pill_lbl = if is_output {
                self.out_dev_lbl.clone()
            } else {
                self.in_dev_lbl.clone()
            };
            btn.connect_clicked(move |_| {
                pill_lbl.set_text(&compact_audio_device_name(&dev_name));
                rev.set_reveal_child(false);
                chev.remove_css_class("expanded");
                if is_output {
                    tx.send(SystemAction::SetDefaultSink(dev_id));
                } else {
                    tx.send(SystemAction::SetDefaultSource(dev_id));
                }
            });
            list.append(&btn);
        }
    }

    fn notify_state_change(&self, open: bool) {
        for cb in self.on_state_listeners.borrow().iter() {
            cb(open);
        }
    }

    fn refresh_brightness(&self) {
        if let Some(pct) = read_backlight_percent() {
            self.brightness_card.set_visible(true);
            self.sliders_divider.set_visible(true);
            self.syncing.set(true);
            self.brightness_scale.set_value(f64::from(pct));
            self.brightness_pct_label.set_text(&format!("{pct}%"));
            self.syncing.set(false);
        } else {
            self.brightness_card.set_visible(false);
            self.sliders_divider.set_visible(false);
        }
    }

    pub fn update_appearance(&self, appearance: &AppearanceInfo) {
        let light = appearance.theme == "neon_light" || appearance.theme == "light";
        self.is_light_theme.set(light);
        if light {
            self.dark_mode_btn.remove_css_class("active");
        } else {
            self.dark_mode_btn.add_css_class("active");
        }
    }

    /// Syncs the compact HyperOS Auto-Tiling & Layout circular tiles with live compositor state.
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
            &self.tiling_layout_lbl,
            wb.auto_tiling,
            layout,
        );
    }

    pub fn update_system(&self, snap: &SystemSnapshot) {
        self.syncing.set(true);

        // Header battery
        if snap.power.has_battery {
            let pct = snap.power.battery_percentage.round().clamp(0.0, 100.0) as u8;
            let charging = matches!(
                snap.power.battery_state,
                BatteryState::Charging | BatteryState::PendingCharge
            );
            self.header_battery_icon
                .set_kind(QsIconKind::Battery { pct, charging });
            self.header_battery_lbl.set_text(&format!("{pct}%"));
            self.header_battery_box.set_visible(true);
            self.header_title_lbl.set_visible(false);
        } else {
            self.header_battery_box.set_visible(false);
            self.header_title_lbl.set_visible(true);
        }

        // Wi-Fi tile + sub-page switch
        self.wifi_enabled_state.set(snap.network.wifi_enabled);
        self.wifi_main_btn.set_sensitive(snap.network.available);
        self.wifi_page_switch.set_active(snap.network.wifi_enabled);
        if snap.network.wifi_enabled {
            self.wifi_pill.add_css_class("active");
            let sub = snap.network.primary_name.as_deref().unwrap_or("On");
            self.wifi_sub.set_text(sub);
        } else {
            self.wifi_pill.remove_css_class("active");
            self.wifi_sub.set_text("Off");
        }

        // Bluetooth tile + sub-page switch
        self.bt_powered_state.set(snap.bluetooth.powered);
        self.bt_main_btn.set_sensitive(snap.bluetooth.available);
        self.bt_page_switch.set_active(snap.bluetooth.powered);
        if snap.bluetooth.powered {
            self.bt_pill.add_css_class("active");
            let connected: Vec<&str> = snap
                .bluetooth
                .devices
                .iter()
                .filter(|d| d.connected)
                .map(|d| d.name.as_str())
                .collect();
            let sub = match connected.len() {
                0 => "On".to_string(),
                1 => connected[0].to_string(),
                n => format!("{n} Connected"),
            };
            self.bt_sub.set_text(&sub);
        } else {
            self.bt_pill.remove_css_class("active");
            self.bt_sub.set_text("Off");
        }

        // Audio Output + Output Device Dropdown
        if snap.audio.available {
            let sink = snap
                .audio
                .default_sink_name
                .as_deref()
                .unwrap_or("Speakers");
            self.audio_card.set_tooltip_text(Some(sink));
            self.out_dev_lbl.set_text(&compact_audio_device_name(sink));
            self.out_dev_btn.set_sensitive(!snap.audio.sinks.is_empty());
            self.rebuild_audio_device_list(true, &snap.audio.sinks);

            let pct = snap.audio.volume_percent();
            self.volume_scale.set_value(f64::from(pct));
            self.vol_pct_label.set_text(&format!("{pct}%"));
            let icon = if snap.audio.muted || pct == 0 {
                QsIconKind::SpeakerMuted
            } else if pct >= 35 {
                QsIconKind::SpeakerHigh
            } else {
                QsIconKind::SpeakerLow
            };
            self.mute_icon.set_kind(icon);
            if snap.audio.muted {
                self.mute_btn.add_css_class("muted");
            } else {
                self.mute_btn.remove_css_class("muted");
            }

            // Audio Input + Input Device Dropdown
            let source = snap
                .audio
                .default_source_name
                .as_deref()
                .unwrap_or("Microphone");
            self.mic_card.set_tooltip_text(Some(source));
            self.in_dev_lbl.set_text(&compact_audio_device_name(source));
            self.in_dev_btn.set_sensitive(!snap.audio.sources.is_empty());
            self.rebuild_audio_device_list(false, &snap.audio.sources);

            let mic_pct = snap.audio.mic_volume_percent();
            self.mic_scale.set_value(f64::from(mic_pct));
            self.mic_pct_label.set_text(&format!("{mic_pct}%"));
            let mic_icon = if snap.audio.mic_muted || mic_pct == 0 {
                QsIconKind::MicMuted
            } else {
                QsIconKind::Mic
            };
            self.mic_mute_icon.set_kind(mic_icon);
            if snap.audio.mic_muted {
                self.mic_mute_btn.add_css_class("muted");
            } else {
                self.mic_mute_btn.remove_css_class("muted");
            }
        } else {
            self.vol_pct_label.set_text("—");
            self.mic_pct_label.set_text("—");
            self.out_dev_lbl.set_text("Unavailable");
            self.in_dev_lbl.set_text("Unavailable");
        }

        // Power Mode pill bar
        let active_prof = snap
            .power
            .active_profile
            .as_deref()
            .unwrap_or("balanced");
        set_active_power_seg(
            &self.pm_saver_btn,
            &self.pm_balanced_btn,
            &self.pm_perf_btn,
            active_prof,
        );

        self.syncing.set(false);
    }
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

/// Builds a HyperOS big rounded split connectivity tile (left toggle + right `>` sub-menu arrow).
fn build_split_connectivity_pill(
    icon_kind: QsIconKind,
    title: &str,
    subtitle: &str,
) -> (GtkBox, Button, Label, Button) {
    let pill = GtkBox::new(Orientation::Horizontal, 0);
    pill.add_css_class("neon-qs-split-pill");
    pill.set_hexpand(true);

    let main_btn = Button::new();
    main_btn.add_css_class("neon-qs-split-main");
    main_btn.set_hexpand(true);

    let main_row = GtkBox::new(Orientation::Horizontal, 7);
    main_row.set_valign(Align::Center);

    let icon_circle = GtkBox::new(Orientation::Horizontal, 0);
    icon_circle.add_css_class("neon-qs-tile-icon-circle");
    icon_circle.set_size_request(28, 28);
    icon_circle.set_hexpand(false);
    icon_circle.set_vexpand(false);
    icon_circle.set_halign(Align::Center);
    icon_circle.set_valign(Align::Center);
    let icon = QsVectorIcon::new(icon_kind, 14);
    icon.add_css_class("neon-qs-split-icon");
    icon.widget().set_halign(Align::Center);
    icon.widget().set_valign(Align::Center);
    icon.widget().set_hexpand(true);
    icon.widget().set_vexpand(true);
    icon_circle.append(icon.widget());

    let text = GtkBox::new(Orientation::Vertical, 0);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-qs-pill-title");
    title_lbl.set_halign(Align::Start);

    let sub_lbl = Label::new(Some(subtitle));
    sub_lbl.add_css_class("neon-qs-pill-sub");
    sub_lbl.set_halign(Align::Start);
    sub_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    sub_lbl.set_max_width_chars(11);

    text.append(&title_lbl);
    text.append(&sub_lbl);

    main_row.append(&icon_circle);
    main_row.append(&text);
    main_btn.set_child(Some(&main_row));

    let sep = Separator::new(Orientation::Vertical);
    sep.add_css_class("neon-qs-split-sep");

    let arrow_btn = Button::new();
    arrow_btn.add_css_class("neon-qs-split-arrow");
    arrow_btn.set_tooltip_text(Some(&format!("Open {title} list")));
    let arrow_icon = QsVectorIcon::new(QsIconKind::ChevronRight, 13);
    arrow_icon.add_css_class("neon-qs-split-icon");
    arrow_btn.set_child(Some(arrow_icon.widget()));

    pill.append(&main_btn);
    pill.append(&sep);
    pill.append(&arrow_btn);

    (pill, main_btn, sub_lbl, arrow_btn)
}

/// Builds a compact clickable device dropdown pill (`Built-in Audio ▾`).
fn build_device_dropdown_pill(initial_text: &str) -> (Button, Label, QsVectorIcon) {
    let btn = Button::new();
    btn.add_css_class("neon-qs-device-btn");
    btn.set_valign(Align::Center);

    let row = GtkBox::new(Orientation::Horizontal, 4);
    row.set_valign(Align::Center);

    let lbl = Label::new(Some(initial_text));
    lbl.add_css_class("neon-qs-device-btn-lbl");
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    lbl.set_max_width_chars(17);

    let chevron = QsVectorIcon::new(QsIconKind::ChevronDown, 10);
    chevron.add_css_class("neon-qs-chevron");

    row.append(&lbl);
    row.append(chevron.widget());
    btn.set_child(Some(&row));

    (btn, lbl, chevron)
}

/// Builds a compact Liquid Glass circular quick-toggle button with a short label below.
fn build_hyperos_circle_tile(
    icon_kind: QsIconKind,
    label: &str,
) -> (GtkBox, Button, QsVectorIcon, Label) {
    let col = GtkBox::new(Orientation::Vertical, 4);
    col.set_halign(Align::Center);
    col.set_valign(Align::Center);
    col.set_hexpand(true);

    let btn = Button::new();
    btn.add_css_class("neon-qs-circle-btn");
    btn.set_size_request(44, 44);
    btn.set_hexpand(false);
    btn.set_vexpand(false);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);

    let icon = QsVectorIcon::new(icon_kind, 18);
    icon.add_css_class("neon-qs-circle-icon");
    icon.widget().set_halign(Align::Center);
    icon.widget().set_valign(Align::Center);
    icon.widget().set_hexpand(true);
    icon.widget().set_vexpand(true);
    btn.set_child(Some(icon.widget()));

    let lbl = Label::new(Some(label));
    lbl.add_css_class("neon-qs-circle-lbl");
    lbl.set_halign(Align::Center);
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

    col.append(&btn);
    col.append(&lbl);
    (col, btn, icon, lbl)
}

fn sync_tiling_tiles_ui(
    tiling_btn: &Button,
    layout_btn: &Button,
    layout_icon: &QsVectorIcon,
    layout_lbl: &Label,
    enabled: bool,
    layout: &str,
) {
    let is_master = layout.eq_ignore_ascii_case("master_stack");
    layout_lbl.set_text(if is_master { "Master" } else { "Dwindle" });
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

/// Builds a true 1:1 28×28 circular icon badge for Wi-Fi and Bluetooth sub-menu list rows.
fn build_dd_icon_circle(icon: &QsVectorIcon, connected: bool) -> GtkBox {
    let badge = GtkBox::new(Orientation::Horizontal, 0);
    badge.add_css_class("neon-qs-dd-icon-circle");
    if connected {
        badge.add_css_class("connected");
    }
    badge.set_size_request(28, 28);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(Align::Center);
    badge.set_valign(Align::Center);
    icon.widget().set_halign(Align::Center);
    icon.widget().set_valign(Align::Center);
    icon.widget().set_hexpand(true);
    icon.widget().set_vexpand(true);
    badge.append(icon.widget());
    badge
}

/// Builds a compact, properly-padded in-place sub-menu header (`← Title/Status ... [Scan] [Switch]`)
/// with exact 1:1 circular Back and Scan buttons that never clip against the `Stack` boundary.
fn build_subpage_header(title: &str, initial_status: &str) -> (GtkBox, Button, Button, Switch, Label) {
    let head = GtkBox::new(Orientation::Horizontal, 8);
    head.add_css_class("neon-qs-sub-header");
    head.set_valign(Align::Center);

    let back_btn = Button::new();
    back_btn.add_css_class("neon-qs-back-btn");
    back_btn.set_size_request(30, 30);
    back_btn.set_hexpand(false);
    back_btn.set_vexpand(false);
    back_btn.set_halign(Align::Center);
    back_btn.set_valign(Align::Center);
    back_btn.set_tooltip_text(Some("Back to Control Center"));
    let back_ic = QsVectorIcon::new(QsIconKind::ChevronLeft, 15);
    back_ic.widget().set_halign(Align::Center);
    back_ic.widget().set_valign(Align::Center);
    back_ic.widget().set_hexpand(true);
    back_ic.widget().set_vexpand(true);
    back_btn.set_child(Some(back_ic.widget()));

    let title_stack = GtkBox::new(Orientation::Vertical, 0);
    title_stack.set_hexpand(true);
    title_stack.set_valign(Align::Center);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("neon-qs-subpage-title");
    title_lbl.set_halign(Align::Start);

    let status_lbl = Label::new(Some(initial_status));
    status_lbl.add_css_class("neon-qs-subpage-status");
    status_lbl.set_halign(Align::Start);
    status_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    status_lbl.set_max_width_chars(22);

    title_stack.append(&title_lbl);
    title_stack.append(&status_lbl);

    let rescan_btn = Button::new();
    rescan_btn.add_css_class("neon-qs-sub-icon-btn");
    rescan_btn.set_size_request(30, 30);
    rescan_btn.set_hexpand(false);
    rescan_btn.set_vexpand(false);
    rescan_btn.set_halign(Align::Center);
    rescan_btn.set_valign(Align::Center);
    rescan_btn.set_tooltip_text(Some("Scan"));
    let rescan_ic = QsVectorIcon::new(QsIconKind::Refresh, 14);
    rescan_ic.widget().set_halign(Align::Center);
    rescan_ic.widget().set_valign(Align::Center);
    rescan_ic.widget().set_hexpand(true);
    rescan_ic.widget().set_vexpand(true);
    rescan_btn.set_child(Some(rescan_ic.widget()));

    let sw = Switch::new();
    sw.add_css_class("neon-qs-sub-switch");
    sw.set_hexpand(false);
    sw.set_vexpand(false);
    sw.set_halign(Align::Center);
    sw.set_valign(Align::Center);

    head.append(&back_btn);
    head.append(&title_stack);
    head.append(&rescan_btn);
    head.append(&sw);
    (head, back_btn, rescan_btn, sw, status_lbl)
}

fn build_power_seg_btn(label: &str) -> Button {
    let btn = Button::with_label(label);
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

fn centered_slot_icon(kind: QsIconKind, pixel_size: i32, slot_px: i32, muted: bool) -> GtkBox {
    let slot = GtkBox::new(Orientation::Horizontal, 0);
    slot.set_size_request(slot_px, slot_px);
    slot.set_hexpand(false);
    slot.set_vexpand(false);
    slot.set_halign(Align::Center);
    slot.set_valign(Align::Center);

    let icon = QsVectorIcon::new(kind, pixel_size);
    icon.add_css_class(if muted {
        "neon-cc-slider-icon-muted"
    } else {
        "neon-cc-slider-icon"
    });
    slot.append(icon.widget());
    slot
}
