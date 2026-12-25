//! macOS-inspired Bluetooth settings: clean unboxed adapter toggles, categorized
//! Audio Devices & Peripherals cards with crisp supersampled vector illustrations,
//! inline battery indicators, Nearby Device discovery, and a Manage Device dialog.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, FlowBox, Label, Orientation, ScrolledWindow,
    SelectionMode, Spinner, Switch, Window, cairo, glib, prelude::*,
};
use neon_system::bluetooth::{self, BluetoothDevice, BluetoothStatus};

use crate::{
    state::SettingsController,
    ui::{
        append_rows, boxed_card, confirm_action_dialog, info_row, page_shell, run_async,
        section_heading, setting_row,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceCategory {
    Audio,
    Peripheral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceArtwork {
    Headphones,
    Earbuds,
    Speaker,
    Mouse,
    Keyboard,
    Gamepad,
    Phone,
    Generic,
}

#[derive(Clone, PartialEq, Eq)]
struct BtSnapshot {
    status: BluetoothStatus,
    all_devices: Vec<BluetoothDevice>,
}

#[derive(Clone)]
struct BtView {
    root: GtkBox,
    ctrl: Rc<SettingsController>,
    header_box: GtkBox,
    power_sw: Switch,
    power_title: Label,
    power_sub: Label,
    scan_btn: Button,
    disc_sw: Switch,
    paired_box: GtkBox,
    nearby_box: GtkBox,
    syncing_switches: Rc<Cell<bool>>,
    is_discovering: Rc<Cell<bool>>,
    poll_active: Rc<Cell<bool>>,
    refresh_gen: Rc<Cell<u64>>,
    last_paired_sig: Rc<RefCell<Option<(bool, bool, bool, bool, Vec<BluetoothDevice>)>>>,
    last_nearby_sig: Rc<RefCell<Option<(bool, bool, bool, bool, Vec<BluetoothDevice>)>>>,
}

impl BtView {
    fn new(ctrl: Rc<SettingsController>) -> Self {
        let root = GtkBox::new(Orientation::Vertical, 2);

        let header_box = GtkBox::new(Orientation::Vertical, 6);
        header_box.add_css_class("bt-header-box");
        header_box.set_visible(false);

        let top_row = GtkBox::new(Orientation::Horizontal, 10);
        top_row.add_css_class("bt-header-row");
        top_row.set_valign(Align::Center);

        let power_sw = Switch::new();
        power_sw.set_valign(Align::Center);

        let power_text = GtkBox::new(Orientation::Vertical, 1);
        power_text.set_hexpand(true);
        power_text.set_valign(Align::Center);
        let power_title = Label::new(None);
        power_title.add_css_class("bt-header-title");
        power_title.set_halign(Align::Start);
        let power_sub = Label::new(None);
        power_sub.add_css_class("bt-header-sub");
        power_sub.set_halign(Align::Start);
        power_sub.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        power_text.append(&power_title);
        power_text.append(&power_sub);

        let scan_btn = Button::with_label("Scan");
        scan_btn.add_css_class("settings-secondary-btn");
        scan_btn.set_valign(Align::Center);

        top_row.append(&power_sw);
        top_row.append(&power_text);
        top_row.append(&scan_btn);
        header_box.append(&top_row);

        let disc_row = GtkBox::new(Orientation::Horizontal, 10);
        disc_row.add_css_class("bt-header-row");
        disc_row.set_valign(Align::Center);
        let disc_sw = Switch::new();
        disc_sw.set_valign(Align::Center);
        let disc_lbl = Label::new(Some("Make this computer discoverable"));
        disc_lbl.add_css_class("bt-switch-label");
        disc_lbl.set_halign(Align::Start);
        disc_lbl.set_valign(Align::Center);
        disc_row.append(&disc_sw);
        disc_row.append(&disc_lbl);
        header_box.append(&disc_row);

        let paired_box = GtkBox::new(Orientation::Vertical, 2);
        let nearby_box = GtkBox::new(Orientation::Vertical, 2);

        let load_card = boxed_card();
        let spin = Spinner::new();
        spin.start();
        load_card.append(&setting_row("Loading Bluetooth…", "", &spin));
        paired_box.append(&load_card);

        root.append(&header_box);
        root.append(&paired_box);
        root.append(&nearby_box);

        let view = Self {
            root,
            ctrl,
            header_box,
            power_sw,
            power_title,
            power_sub,
            scan_btn,
            disc_sw,
            paired_box,
            nearby_box,
            syncing_switches: Rc::new(Cell::new(false)),
            is_discovering: Rc::new(Cell::new(false)),
            poll_active: Rc::new(Cell::new(false)),
            refresh_gen: Rc::new(Cell::new(0)),
            last_paired_sig: Rc::new(RefCell::new(None)),
            last_nearby_sig: Rc::new(RefCell::new(None)),
        };

        // Wire power switch once (never recreated on refresh — zero flicker/focus loss).
        {
            let v = view.clone();
            view.power_sw.connect_state_set(move |sw, active| {
                if v.syncing_switches.get() {
                    return glib::Propagation::Proceed;
                }
                sw.set_sensitive(false);
                let v_done = v.clone();
                let sw_done = sw.clone();
                run_async(
                    move || bluetooth::set_bluetooth_powered(active),
                    move |res| {
                        sw_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(if active {
                                    "Bluetooth on"
                                } else {
                                    "Bluetooth off"
                                });
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&format!("Bluetooth failed: {e}"));
                            }
                        }
                        v_done.request_refresh();
                    },
                );
                glib::Propagation::Proceed
            });
        }

        // Wire single Scan / Stop button (auto-polls nearby devices while scanning).
        {
            let v = view.clone();
            view.scan_btn.connect_clicked(move |btn| {
                let enable_disc = !v.is_discovering.get();
                btn.set_sensitive(false);
                // Optimistically update button & discovery state so click feels instant.
                v.is_discovering.set(enable_disc);
                btn.set_label(if enable_disc { "Stop" } else { "Scan" });
                btn.set_tooltip_text(Some(if enable_disc {
                    "Stop scanning for nearby Bluetooth devices"
                } else {
                    "Scan for nearby Bluetooth devices"
                }));
                let v_done = v.clone();
                let btn_done = btn.clone();
                run_async(
                    move || bluetooth::set_bluetooth_discovery(enable_disc),
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(if enable_disc {
                                    "Scanning for devices…"
                                } else {
                                    "Stopped scanning"
                                });
                                if enable_disc {
                                    v_done.ensure_discovery_poll();
                                }
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&format!("Scan failed: {e}"));
                            }
                        }
                        v_done.request_refresh();
                    },
                );
            });
        }

        // Wire discoverable switch once.
        {
            let v = view.clone();
            view.disc_sw.connect_state_set(move |sw, active| {
                if v.syncing_switches.get() {
                    return glib::Propagation::Proceed;
                }
                sw.set_sensitive(false);
                let v_done = v.clone();
                let sw_done = sw.clone();
                run_async(
                    move || bluetooth::set_bluetooth_discoverable(active),
                    move |res| {
                        sw_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok(if active {
                                    "Now discoverable"
                                } else {
                                    "Hidden from discovery"
                                });
                            }
                            Err(e) => {
                                v_done.ctrl.set_status_err(&format!("Discoverable failed: {e}"));
                            }
                        }
                        v_done.request_refresh();
                    },
                );
                glib::Propagation::Proceed
            });
        }

        view
    }

    fn request_refresh(&self) {
        let gen_id = self.refresh_gen.get().wrapping_add(1);
        self.refresh_gen.set(gen_id);
        let v = self.clone();
        run_async(
            || BtSnapshot {
                status: bluetooth::query_bluetooth_status(),
                all_devices: bluetooth::list_all_bluetooth_devices(),
            },
            move |snap| {
                if v.refresh_gen.get() == gen_id {
                    v.apply_snapshot(snap);
                }
            },
        );
    }

    fn ensure_discovery_poll(&self) {
        if self.poll_active.replace(true) {
            return;
        }
        let v = self.clone();
        glib::timeout_add_local(Duration::from_secs(2), move || {
            if !v.is_discovering.get() || !v.root.is_mapped() {
                v.poll_active.set(false);
                return glib::ControlFlow::Break;
            }
            v.request_refresh();
            glib::ControlFlow::Continue
        });
    }

    fn apply_snapshot(&self, snap: BtSnapshot) {
        let is_light =
            self.ctrl.config.borrow().appearance.theme == neon_config::ThemeMode::NeonLight;
        let alias = snap
            .status
            .adapter_alias
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "This Computer".to_string());

        // Update persistent header controls in place (no teardown, no blink, no scroll reset).
        self.syncing_switches.set(true);
        self.power_sw.set_active(snap.status.powered);
        self.power_sw.set_sensitive(snap.status.available);
        self.disc_sw
            .set_active(snap.status.powered && snap.status.discoverable);
        self.disc_sw
            .set_sensitive(snap.status.available && snap.status.powered);
        self.syncing_switches.set(false);

        self.power_title.set_text(if !snap.status.available {
            "Bluetooth is unavailable"
        } else if snap.status.powered {
            "Bluetooth is on"
        } else {
            "Bluetooth is off"
        });
        let power_sub_txt = if !snap.status.available {
            "No Bluetooth adapter detected on this system".to_string()
        } else if snap.status.powered && snap.status.discoverable {
            format!("Discoverable as \"{alias}\"")
        } else if snap.status.powered {
            format!("Adapter: \"{alias}\"")
        } else {
            "Turn on Bluetooth to connect audio devices and peripherals".to_string()
        };
        self.power_sub.set_text(&power_sub_txt);

        self.is_discovering.set(snap.status.discovering);
        self.scan_btn
            .set_label(if snap.status.discovering { "Stop" } else { "Scan" });
        self.scan_btn
            .set_sensitive(snap.status.available && snap.status.powered);
        self.scan_btn
            .set_tooltip_text(Some(if snap.status.discovering {
                "Stop scanning for nearby Bluetooth devices"
            } else {
                "Scan for nearby Bluetooth devices"
            }));
        self.header_box.set_visible(true);

        if snap.status.discovering && self.root.is_mapped() {
            self.ensure_discovery_poll();
        }

        let mut paired_devs = Vec::new();
        let mut nearby_devs = Vec::new();
        for dev in snap.all_devices {
            if dev.paired || dev.connected {
                paired_devs.push(dev);
            } else {
                nearby_devs.push(dev);
            }
        }

        // Update paired cards (Audio Devices / Peripherals) ONLY when they actually changed.
        let show_no_paired_card = paired_devs.is_empty() && snap.status.powered && nearby_devs.is_empty();
        let paired_sig = (
            snap.status.available,
            snap.status.powered,
            is_light,
            show_no_paired_card,
            paired_devs.clone(),
        );
        if self.last_paired_sig.borrow().as_ref() != Some(&paired_sig) {
            *self.last_paired_sig.borrow_mut() = Some(paired_sig);
            clear_box(&self.paired_box);

            if !snap.status.available {
                let card = boxed_card();
                card.append(&info_row(
                    "Bluetooth Unavailable",
                    "Check hardware or BlueZ service",
                    "Offline",
                ));
                self.paired_box.append(&card);
            } else {
                let mut audio_devs = Vec::new();
                let mut peripheral_devs = Vec::new();
                for dev in paired_devs {
                    let (cat, art) = classify_device_artwork(dev.icon.as_deref(), &dev.name);
                    match cat {
                        DeviceCategory::Audio => audio_devs.push((dev, art)),
                        DeviceCategory::Peripheral => peripheral_devs.push((dev, art)),
                    }
                }
                let has_paired = !audio_devs.is_empty() || !peripheral_devs.is_empty();
                if !audio_devs.is_empty() {
                    self.paired_box.append(&section_heading("Audio Devices"));
                    let card = build_device_grid_card(self, audio_devs, 62, is_light);
                    self.paired_box.append(&card);
                }
                if !peripheral_devs.is_empty() {
                    self.paired_box.append(&section_heading("Peripherals"));
                    let card = build_device_grid_card(self, peripheral_devs, 54, is_light);
                    self.paired_box.append(&card);
                }
                if !has_paired && !snap.status.powered {
                    let card = boxed_card();
                    let empty = GtkBox::new(Orientation::Vertical, 6);
                    empty.add_css_class("bt-empty-box");
                    empty.set_halign(Align::Center);
                    let art = build_device_artwork(DeviceArtwork::Generic, 44, is_light);
                    art.set_halign(Align::Center);
                    let title = Label::new(Some("Bluetooth is Turned Off"));
                    title.add_css_class("bt-empty-title");
                    title.set_halign(Align::Center);
                    let sub =
                        Label::new(Some("Turn on Bluetooth above to view and connect your devices."));
                    sub.add_css_class("bt-empty-sub");
                    sub.set_halign(Align::Center);
                    sub.set_wrap(true);
                    empty.append(&art);
                    empty.append(&title);
                    empty.append(&sub);
                    card.append(&empty);
                    self.paired_box.append(&card);
                } else if !has_paired && snap.status.powered && nearby_devs.is_empty() {
                    let card = boxed_card();
                    let empty = GtkBox::new(Orientation::Vertical, 5);
                    empty.add_css_class("bt-empty-box");
                    empty.set_halign(Align::Center);
                    let art = build_device_artwork(DeviceArtwork::Headphones, 54, is_light);
                    art.set_halign(Align::Center);
                    let title = Label::new(Some("No Paired Devices"));
                    title.add_css_class("bt-empty-title");
                    title.set_halign(Align::Center);
                    let sub = Label::new(Some(
                        "Click Scan to find nearby headphones, speakers, mice, or keyboards.",
                    ));
                    sub.add_css_class("bt-empty-sub");
                    sub.set_halign(Align::Center);
                    sub.set_wrap(true);
                    sub.set_justify(gtk4::Justification::Center);
                    empty.append(&art);
                    empty.append(&title);
                    empty.append(&sub);
                    card.append(&empty);
                    self.paired_box.append(&card);
                }
            }
        }

        // Update Nearby Devices section independently so scanning never flickers paired cards.
        let nearby_sig = (
            snap.status.available,
            snap.status.powered,
            snap.status.discovering,
            is_light,
            nearby_devs.clone(),
        );
        if self.last_nearby_sig.borrow().as_ref() != Some(&nearby_sig) {
            *self.last_nearby_sig.borrow_mut() = Some(nearby_sig);
            clear_box(&self.nearby_box);

            if snap.status.available
                && snap.status.powered
                && (!nearby_devs.is_empty() || snap.status.discovering)
            {
                let heading_row = GtkBox::new(Orientation::Horizontal, 8);
                heading_row.add_css_class("bt-section-row");
                heading_row.set_valign(Align::Center);
                let lbl = section_heading("Nearby Devices");
                lbl.set_hexpand(true);
                heading_row.append(&lbl);
                if snap.status.discovering {
                    let spin = Spinner::new();
                    spin.start();
                    spin.set_valign(Align::Center);
                    heading_row.append(&spin);
                }
                self.nearby_box.append(&heading_row);

                let nearby_card = boxed_card();
                if nearby_devs.is_empty() {
                    nearby_card.append(&info_row(
                        "Searching…",
                        "Put your device in pairing mode",
                        "Scanning",
                    ));
                } else {
                    let mut rows = Vec::new();
                    for dev in nearby_devs.into_iter().take(16) {
                        let (_, art) = classify_device_artwork(dev.icon.as_deref(), &dev.name);
                        let row = GtkBox::new(Orientation::Horizontal, 10);
                        row.add_css_class("settings-row");
                        row.set_valign(Align::Center);

                        let icon = build_device_artwork(art, 34, is_light);
                        let text = GtkBox::new(Orientation::Vertical, 1);
                        text.set_hexpand(true);
                        text.set_valign(Align::Center);
                        let name_lbl = Label::new(Some(&dev.name));
                        name_lbl.add_css_class("bt-device-name");
                        name_lbl.set_halign(Align::Start);
                        name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                        let sub_lbl = Label::new(Some(artwork_type_label(art)));
                        sub_lbl.add_css_class("bt-device-status");
                        sub_lbl.set_halign(Align::Start);
                        text.append(&name_lbl);
                        text.append(&sub_lbl);

                        let pair_btn = Button::with_label("Connect");
                        pair_btn.add_css_class("bt-tile-btn");
                        pair_btn.set_valign(Align::Center);
                        let v_done = self.clone();
                        let path = dev.object_path.clone();
                        let name = dev.name.clone();
                        pair_btn.connect_clicked(move |btn| {
                            btn.set_sensitive(false);
                            let v_inner = v_done.clone();
                            let btn_done = btn.clone();
                            let p = path.clone();
                            v_done.ctrl.set_status_info(&format!("Pairing {name}…"));
                            run_async(
                                move || {
                                    bluetooth::pair_device(&p)?;
                                    let _ = bluetooth::set_device_connected(&p, true);
                                    Ok::<(), String>(())
                                },
                                move |res| {
                                    btn_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            v_inner.ctrl.set_status_ok("Paired & connected");
                                            v_inner.request_refresh();
                                        }
                                        Err(e) => {
                                            v_inner
                                                .ctrl
                                                .set_status_err(&format!("Pairing failed: {e}"));
                                        }
                                    }
                                },
                            );
                        });

                        row.append(&icon);
                        row.append(&text);
                        row.append(&pair_btn);
                        row.set_tooltip_text(Some(&dev.address));
                        rows.push(row);
                    }
                    append_rows(&nearby_card, rows);
                }
                self.nearby_box.append(&nearby_card);
            }
        }
    }
}

fn clear_box(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Classifies a BlueZ device into Audio Devices vs Peripherals based on icon and name hints.
pub fn classify_device_artwork(icon: Option<&str>, name: &str) -> (DeviceCategory, DeviceArtwork) {
    let ic = icon.unwrap_or("").trim().to_ascii_lowercase();
    let nm = name.trim().to_ascii_lowercase();

    if ic.contains("earbud")
        || nm.contains("airpods")
            && !nm.contains("max")
        || nm.contains("earbud")
        || nm.contains("earphone")
        || nm.contains("tws")
        || nm.contains("buds")
        || nm.contains("wf-")
    {
        return (DeviceCategory::Audio, DeviceArtwork::Earbuds);
    }
    if ic.contains("headphone")
        || ic.contains("headset")
        || nm.contains("airpods max")
        || nm.contains("headphone")
        || nm.contains("headset")
        || nm.contains("wh-")
        || nm.contains("beats")
        || nm.contains("quietcomfort")
        || nm.contains("sony")
        || nm.contains("bose")
    {
        return (DeviceCategory::Audio, DeviceArtwork::Headphones);
    }
    if ic.contains("speaker")
        || ic.contains("audio-card")
        || nm.contains("speaker")
        || nm.contains("jbl")
        || nm.contains("soundbar")
        || nm.contains("boom")
        || nm.contains("homepod")
        || nm.contains("echo")
    {
        return (DeviceCategory::Audio, DeviceArtwork::Speaker);
    }
    if ic.contains("mouse") || nm.contains("mouse") || nm.contains("trackpad") {
        return (DeviceCategory::Peripheral, DeviceArtwork::Mouse);
    }
    if ic.contains("keyboard") || nm.contains("keyboard") {
        return (DeviceCategory::Peripheral, DeviceArtwork::Keyboard);
    }
    if ic.contains("gaming") || ic.contains("joystick") || nm.contains("controller")
        || nm.contains("gamepad") || nm.contains("xbox") || nm.contains("dualsense")
        || nm.contains("dualshock")
    {
        return (DeviceCategory::Peripheral, DeviceArtwork::Gamepad);
    }
    if ic.contains("phone") || nm.contains("iphone") || nm.contains("pixel")
        || nm.contains("galaxy") || nm.contains("android") || nm.contains("phone")
    {
        return (DeviceCategory::Peripheral, DeviceArtwork::Phone);
    }
    (DeviceCategory::Peripheral, DeviceArtwork::Generic)
}

fn artwork_type_label(art: DeviceArtwork) -> &'static str {
    match art {
        DeviceArtwork::Headphones => "Headphones",
        DeviceArtwork::Earbuds => "Earbuds",
        DeviceArtwork::Speaker => "Speaker",
        DeviceArtwork::Mouse => "Mouse",
        DeviceArtwork::Keyboard => "Keyboard",
        DeviceArtwork::Gamepad => "Controller",
        DeviceArtwork::Phone => "Phone",
        DeviceArtwork::Generic => "Bluetooth Device",
    }
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();
    let view = BtView::new(ctrl);
    page.append(&view.root);
    view.request_refresh();
    scroller
}

fn build_device_grid_card(
    view: &BtView,
    devices: Vec<(BluetoothDevice, DeviceArtwork)>,
    icon_size: i32,
    is_light: bool,
) -> GtkBox {
    let card = boxed_card();
    card.add_css_class("bt-device-card");

    let flow = FlowBox::new();
    flow.set_selection_mode(SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(2);
    flow.set_column_spacing(10);
    flow.set_row_spacing(10);

    for (dev, art) in devices {
        let tile = build_device_tile(view, dev, art, icon_size, is_light);
        flow.insert(&tile, -1);
    }
    card.append(&flow);
    card
}

fn build_device_tile(
    view: &BtView,
    dev: BluetoothDevice,
    art: DeviceArtwork,
    icon_size: i32,
    is_light: bool,
) -> GtkBox {
    let tile = GtkBox::new(Orientation::Horizontal, 12);
    tile.add_css_class("bt-device-tile");
    tile.set_valign(Align::Center);
    tile.set_halign(Align::Fill);
    tile.set_hexpand(true);
    tile.set_tooltip_text(Some(&dev.address));

    let artwork = build_device_artwork(art, icon_size, is_light);
    artwork.set_valign(Align::Center);

    let meta = GtkBox::new(Orientation::Vertical, 2);
    meta.set_valign(Align::Center);
    meta.set_hexpand(true);

    let name_lbl = Label::new(Some(&dev.name));
    name_lbl.add_css_class("bt-device-name");
    name_lbl.set_halign(Align::Start);
    name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(18);
    meta.append(&name_lbl);

    let status_lbl = Label::new(Some(if dev.connected {
        "Connected"
    } else {
        "Not Connected"
    }));
    status_lbl.add_css_class("bt-device-status");
    status_lbl.set_halign(Align::Start);
    meta.append(&status_lbl);

    if let Some(pct) = dev.battery_percent {
        let bat_row = GtkBox::new(Orientation::Horizontal, 4);
        bat_row.set_valign(Align::Center);
        bat_row.set_margin_top(2);
        bat_row.append(&build_mini_battery_icon(pct, is_light));
        let bat_lbl = Label::new(Some(&format!("{pct}%")));
        bat_lbl.add_css_class("bt-battery-text");
        bat_lbl.set_valign(Align::Center);
        bat_row.append(&bat_lbl);
        meta.append(&bat_row);
    }

    let btns = GtkBox::new(Orientation::Vertical, 4);
    btns.set_halign(Align::Start);
    btns.set_margin_top(4);

    if !dev.connected {
        let conn_btn = Button::with_label("Connect");
        conn_btn.add_css_class("bt-tile-btn");
        conn_btn.set_halign(Align::Start);
        let v_done = view.clone();
        let path = dev.object_path.clone();
        let name = dev.name.clone();
        conn_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let v_inner = v_done.clone();
            let btn_done = btn.clone();
            let p = path.clone();
            v_done.ctrl.set_status_info(&format!("Connecting to {name}…"));
            run_async(
                move || bluetooth::set_device_connected(&p, true),
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            v_inner.ctrl.set_status_ok("Connected");
                            v_inner.request_refresh();
                        }
                        Err(e) => v_inner.ctrl.set_status_err(&format!("Connect failed: {e}")),
                    }
                },
            );
        });
        btns.append(&conn_btn);
    }

    let manage_btn = Button::with_label("Manage");
    manage_btn.add_css_class("bt-tile-btn");
    manage_btn.set_halign(Align::Start);
    {
        let v_m = view.clone();
        let dev_m = dev.clone();
        manage_btn.connect_clicked(move |_| {
            open_manage_device_dialog(&v_m, &dev_m, art, is_light);
        });
    }
    btns.append(&manage_btn);

    meta.append(&btns);
    tile.append(&artwork);
    tile.append(&meta);
    tile
}

fn open_manage_device_dialog(
    view: &BtView,
    dev: &BluetoothDevice,
    art: DeviceArtwork,
    is_light: bool,
) {
    let dialog = Window::builder()
        .transient_for(&view.ctrl.window)
        .modal(true)
        .resizable(false)
        .title(&dev.name)
        .default_width(370)
        .build();
    dialog.add_css_class("neon-settings-window");
    if view.ctrl.window.has_css_class("ui-android") {
        dialog.add_css_class("ui-android");
    }

    let vbox = GtkBox::new(Orientation::Vertical, 10);
    vbox.set_margin_top(18);
    vbox.set_margin_bottom(16);
    vbox.set_margin_start(20);
    vbox.set_margin_end(20);

    let hdr = GtkBox::new(Orientation::Horizontal, 12);
    hdr.set_valign(Align::Center);
    let icon = build_device_artwork(art, 52, is_light);
    let hdr_text = GtkBox::new(Orientation::Vertical, 2);
    hdr_text.set_hexpand(true);
    let title = Label::new(Some(&dev.name));
    title.add_css_class("bt-empty-title");
    title.set_halign(Align::Start);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let state_lbl = Label::new(Some(if dev.connected {
        "Connected"
    } else {
        "Not Connected"
    }));
    state_lbl.add_css_class("bt-device-status");
    state_lbl.set_halign(Align::Start);
    hdr_text.append(&title);
    hdr_text.append(&state_lbl);
    hdr.append(&icon);
    hdr.append(&hdr_text);
    vbox.append(&hdr);

    let card = boxed_card();
    let mut rows = vec![
        info_row("Type", "", artwork_type_label(art)),
        info_row("Address", "", &dev.address),
    ];
    if let Some(pct) = dev.battery_percent {
        rows.push(info_row("Battery", "", &format!("{pct}%")));
    }
    let trust_sw = Switch::new();
    trust_sw.set_active(dev.trusted);
    trust_sw.set_valign(Align::Center);
    {
        let v_t = view.clone();
        let path_t = dev.object_path.clone();
        trust_sw.connect_state_set(move |_, active| {
            let v_done = v_t.clone();
            let p = path_t.clone();
            run_async(
                move || bluetooth::set_device_trusted(&p, active),
                move |res| match res {
                    Ok(()) => {
                        v_done.ctrl.set_status_ok(if active {
                            "Auto-connect enabled"
                        } else {
                            "Auto-connect disabled"
                        });
                        v_done.request_refresh();
                    }
                    Err(e) => v_done.ctrl.set_status_err(&format!("Failed: {e}")),
                },
            );
            glib::Propagation::Proceed
        });
    }
    rows.push(setting_row("Auto-Connect", "Trust this device", &trust_sw));
    append_rows(&card, rows);
    vbox.append(&card);

    let actions = GtkBox::new(Orientation::Horizontal, 8);
    actions.set_margin_top(6);

    let forget_btn = Button::with_label("Forget Device…");
    forget_btn.add_css_class("settings-destructive-btn");
    {
        let dlg = dialog.clone();
        let v_r = view.clone();
        let path_r = dev.object_path.clone();
        let name_r = dev.name.clone();
        forget_btn.connect_clicked(move |_| {
            dlg.close();
            let v_inner = v_r.clone();
            let p = path_r.clone();
            confirm_action_dialog(
                &v_r.ctrl.window,
                &format!("Forget {name_r}?"),
                "This removes the paired Bluetooth device.",
                "Forget",
                true,
                move || {
                    let v_done = v_inner.clone();
                    run_async(
                        move || bluetooth::remove_device(&p),
                        move |res| match res {
                            Ok(()) => {
                                v_done.ctrl.set_status_ok("Removed device");
                                v_done.request_refresh();
                            }
                            Err(e) => v_done.ctrl.set_status_err(&format!("Remove failed: {e}")),
                        },
                    );
                },
            );
        });
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let toggle_conn_btn = Button::with_label(if dev.connected {
        "Disconnect"
    } else {
        "Connect"
    });
    toggle_conn_btn.add_css_class("settings-secondary-btn");
    {
        let dlg = dialog.clone();
        let v_c = view.clone();
        let path = dev.object_path.clone();
        let target_conn = !dev.connected;
        toggle_conn_btn.connect_clicked(move |_| {
            dlg.close();
            let v_done = v_c.clone();
            let p = path.clone();
            run_async(
                move || bluetooth::set_device_connected(&p, target_conn),
                move |res| match res {
                    Ok(()) => {
                        v_done.ctrl.set_status_ok(if target_conn {
                            "Connected"
                        } else {
                            "Disconnected"
                        });
                        v_done.request_refresh();
                    }
                    Err(e) => v_done.ctrl.set_status_err(&format!("Bluetooth failed: {e}")),
                },
            );
        });
    }

    let done_btn = Button::with_label("Done");
    done_btn.add_css_class("settings-primary-btn");
    {
        let dlg = dialog.clone();
        done_btn.connect_clicked(move |_| dlg.close());
    }

    actions.append(&forget_btn);
    actions.append(&spacer);
    actions.append(&toggle_conn_btn);
    actions.append(&done_btn);
    vbox.append(&actions);

    dialog.set_child(Some(&vbox));
    dialog.present();
}

/// Crisp miniature Cairo battery glyph matching the macOS Bluetooth card readout.
fn build_mini_battery_icon(percent: u8, is_light: bool) -> DrawingArea {
    let area = DrawingArea::new();
    area.set_content_width(18);
    area.set_content_height(10);
    area.set_size_request(18, 10);
    area.set_valign(Align::Center);
    area.set_hexpand(false);
    area.set_vexpand(false);

    area.set_draw_func(move |_, cr, w, h| {
        cr.set_antialias(cairo::Antialias::Best);
        let wf = f64::from(w);
        let hf = f64::from(h);
        let bx = 0.75;
        let by = (hf - 7.5) * 0.5;
        let bw = wf - 3.6;
        let bh = 7.5;

        let (stroke_rgb, fill_rgb) = if is_light {
            ((0.36, 0.39, 0.44), (0.14, 0.16, 0.20))
        } else {
            ((0.68, 0.71, 0.76), (0.90, 0.92, 0.95))
        };
        let fill_color = if percent <= 20 {
            (0.92, 0.26, 0.26)
        } else {
            fill_rgb
        };

        // Outline
        rounded_rect(cr, bx, by, bw, bh, 2.0);
        cr.set_source_rgba(stroke_rgb.0, stroke_rgb.1, stroke_rgb.2, 0.85);
        cr.set_line_width(0.95);
        let _ = cr.stroke();

        // Nub
        rounded_rect(cr, bx + bw + 0.8, by + 2.0, 1.6, 3.5, 0.6);
        cr.set_source_rgba(stroke_rgb.0, stroke_rgb.1, stroke_rgb.2, 0.75);
        let _ = cr.fill();

        // Fill bar
        let frac = (f64::from(percent.min(100)) / 100.0).clamp(0.08, 1.0);
        let pad = 1.4;
        rounded_rect(cr, bx + pad, by + pad, (bw - pad * 2.0) * frac, bh - pad * 2.0, 0.9);
        cr.set_source_rgba(fill_color.0, fill_color.1, fill_color.2, 0.92);
        let _ = cr.fill();
    });
    area
}

/// Crisp anti-aliased Cairo vector illustration for every Bluetooth device category.
fn build_device_artwork(art: DeviceArtwork, size: i32, is_light: bool) -> DrawingArea {
    let area = DrawingArea::new();
    area.set_content_width(size);
    area.set_content_height(size);
    area.set_size_request(size, size);
    area.set_hexpand(false);
    area.set_vexpand(false);
    area.set_can_target(false);

    area.set_draw_func(move |_, cr, w, h| {
        if w <= 0 || h <= 0 {
            return;
        }
        cr.set_antialias(cairo::Antialias::Best);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        let s = f64::from(w.min(h)) / 64.0;
        let ox = (f64::from(w) - 64.0 * s) * 0.5;
        let oy = (f64::from(h) - 64.0 * s) * 0.5;
        cr.translate(ox, oy);
        cr.scale(s, s);

        match art {
            DeviceArtwork::Headphones => draw_headphones(cr, is_light),
            DeviceArtwork::Earbuds => draw_earbuds(cr, is_light),
            DeviceArtwork::Speaker => draw_speaker(cr, is_light),
            DeviceArtwork::Mouse => draw_mouse(cr, is_light),
            DeviceArtwork::Keyboard => draw_keyboard(cr, is_light),
            DeviceArtwork::Gamepad => draw_gamepad(cr, is_light),
            DeviceArtwork::Phone => draw_phone(cr, is_light),
            DeviceArtwork::Generic => draw_generic_bt(cr, is_light),
        }
    });

    area
}

fn draw_headphones(cr: &cairo::Context, is_light: bool) {
    // Soft ground contact shadow
    let sh = cairo::RadialGradient::new(32.0, 56.5, 2.0, 32.0, 56.5, 18.0);
    sh.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, if is_light { 0.14 } else { 0.34 });
    sh.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
    let _ = cr.set_source(&sh);
    cr.save().ok();
    cr.translate(32.0, 56.5);
    cr.scale(1.0, 0.25);
    cr.arc(0.0, 0.0, 18.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
    cr.restore().ok();

    // Sleek stainless arms
    let arm_grad = cairo::LinearGradient::new(10.0, 0.0, 54.0, 0.0);
    arm_grad.add_color_stop_rgba(0.0, 0.55, 0.60, 0.66, 1.0);
    arm_grad.add_color_stop_rgba(0.5, 0.85, 0.88, 0.92, 1.0);
    arm_grad.add_color_stop_rgba(1.0, 0.48, 0.53, 0.60, 1.0);
    let _ = cr.set_source(&arm_grad);
    cr.set_line_width(3.0);
    cr.move_to(14.0, 36.0);
    cr.curve_to(13.0, 12.0, 22.0, 8.0, 32.0, 8.0);
    cr.curve_to(42.0, 8.0, 51.0, 12.0, 50.0, 36.0);
    let _ = cr.stroke();

    // Canopy mesh arch (Sky Blue / aluminum tint like AirPods Max)
    let arch = cairo::LinearGradient::new(16.0, 7.0, 48.0, 14.0);
    arch.add_color_stop_rgba(0.0, 0.42, 0.53, 0.67, 1.0);
    arch.add_color_stop_rgba(0.5, 0.58, 0.69, 0.82, 1.0);
    arch.add_color_stop_rgba(1.0, 0.36, 0.47, 0.62, 1.0);
    let _ = cr.set_source(&arch);
    cr.set_line_width(4.8);
    cr.move_to(18.0, 14.5);
    cr.curve_to(22.0, 7.5, 42.0, 7.5, 46.0, 14.5);
    let _ = cr.stroke();

    // Subtle fabric rim highlight on canopy
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
    cr.set_line_width(0.9);
    cr.move_to(20.0, 13.0);
    cr.curve_to(24.0, 7.8, 40.0, 7.8, 44.0, 13.0);
    let _ = cr.stroke();

    // Left & right anodized aluminum earcups + inner cushions
    for (cx, cushion_x, angle) in [(16.5, 22.2, -0.14_f64), (47.5, 41.8, 0.14_f64)] {
        cr.save().ok();
        cr.translate(cushion_x, 40.5);
        cr.rotate(angle);
        rounded_rect(cr, -4.5, -11.5, 9.0, 23.0, 4.2);
        cr.set_source_rgba(0.24, 0.31, 0.40, 0.96);
        let _ = cr.fill();
        cr.restore().ok();

        cr.save().ok();
        cr.translate(cx, 40.5);
        cr.rotate(angle);
        rounded_rect(cr, -6.2, -13.2, 12.4, 26.4, 6.0);
        let cup = cairo::LinearGradient::new(-6.0, -13.0, 6.0, 13.0);
        cup.add_color_stop_rgba(0.0, 0.66, 0.76, 0.87, 1.0);
        cup.add_color_stop_rgba(0.55, 0.48, 0.60, 0.73, 1.0);
        cup.add_color_stop_rgba(1.0, 0.33, 0.44, 0.58, 1.0);
        let _ = cr.set_source(&cup);
        let _ = cr.fill();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.38);
        cr.set_line_width(0.8);
        let _ = cr.stroke();
        cr.restore().ok();
    }
}

fn draw_earbuds(cr: &cairo::Context, is_light: bool) {
    let body_top = if is_light { (0.98, 0.99, 1.0) } else { (0.90, 0.92, 0.96) };
    let body_bot = if is_light { (0.78, 0.81, 0.86) } else { (0.58, 0.62, 0.70) };

    for (x, flip) in [(21.0_f64, 1.0_f64), (43.0_f64, -1.0_f64)] {
        cr.save().ok();
        cr.translate(x, 30.0);
        cr.scale(flip, 1.0);

        // Stem
        rounded_rect(cr, -3.2, -1.0, 6.2, 23.0, 3.0);
        let g = cairo::LinearGradient::new(-3.0, 0.0, 3.0, 22.0);
        g.add_color_stop_rgba(0.0, body_top.0, body_top.1, body_top.2, 1.0);
        g.add_color_stop_rgba(1.0, body_bot.0, body_bot.1, body_bot.2, 1.0);
        let _ = cr.set_source(&g);
        let _ = cr.fill();
        cr.set_source_rgba(0.25, 0.28, 0.35, 0.28);
        cr.set_line_width(0.9);
        let _ = cr.stroke();

        // Rounded bud head
        cr.save().ok();
        cr.translate(2.5, -5.0);
        cr.scale(1.18, 0.88);
        cr.arc(0.0, 0.0, 7.6, 0.0, std::f64::consts::TAU);
        let _ = cr.set_source(&g);
        let _ = cr.fill();
        cr.set_source_rgba(0.25, 0.28, 0.35, 0.28);
        cr.set_line_width(0.9);
        let _ = cr.stroke();
        cr.restore().ok();

        // Acoustic grill dot
        cr.arc(6.0, -5.5, 2.2, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(0.16, 0.19, 0.24, 0.85);
        let _ = cr.fill();

        cr.restore().ok();
    }
}

fn draw_speaker(cr: &cairo::Context, is_light: bool) {
    rounded_rect(cr, 17.0, 12.0, 30.0, 42.0, 9.0);
    let body = cairo::LinearGradient::new(17.0, 0.0, 47.0, 0.0);
    body.add_color_stop_rgba(0.0, 0.26, 0.30, 0.36, 1.0);
    body.add_color_stop_rgba(0.42, 0.42, 0.46, 0.52, 1.0);
    body.add_color_stop_rgba(1.0, 0.20, 0.23, 0.29, 1.0);
    let _ = cr.set_source(&body);
    let _ = cr.fill();
    cr.set_source_rgba(1.0, 1.0, 1.0, if is_light { 0.18 } else { 0.28 });
    cr.set_line_width(0.9);
    let _ = cr.stroke();

    // Subtle fabric dots
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    for r in 0..6 {
        for c in 0..5 {
            cr.arc(23.5 + c as f64 * 4.2, 20.0 + r as f64 * 4.5, 0.9, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    }
    // Top subtle ring
    cr.arc(32.0, 12.8, 12.0, 0.0, std::f64::consts::PI);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
    cr.set_line_width(0.8);
    let _ = cr.stroke();
}

fn draw_mouse(cr: &cairo::Context, is_light: bool) {
    // Soft shadow
    let sh = cairo::RadialGradient::new(32.0, 56.0, 2.0, 32.0, 56.0, 15.0);
    sh.add_color_stop_rgba(0.0, 0.0, 0.0, 0.0, if is_light { 0.14 } else { 0.34 });
    sh.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
    let _ = cr.set_source(&sh);
    cr.save().ok();
    cr.translate(32.0, 56.0);
    cr.scale(1.0, 0.28);
    cr.arc(0.0, 0.0, 15.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
    cr.restore().ok();

    rounded_rect(cr, 18.0, 9.5, 28.0, 45.0, 14.0);
    let g = cairo::LinearGradient::new(18.0, 9.0, 46.0, 55.0);
    if is_light {
        g.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 1.0);
        g.add_color_stop_rgba(0.55, 0.94, 0.95, 0.97, 1.0);
        g.add_color_stop_rgba(1.0, 0.80, 0.83, 0.88, 1.0);
    } else {
        g.add_color_stop_rgba(0.0, 0.94, 0.95, 0.98, 1.0);
        g.add_color_stop_rgba(0.6, 0.78, 0.81, 0.87, 1.0);
        g.add_color_stop_rgba(1.0, 0.56, 0.60, 0.67, 1.0);
    }
    let _ = cr.set_source(&g);
    let _ = cr.fill();
    cr.set_source_rgba(0.32, 0.36, 0.42, 0.30);
    cr.set_line_width(0.95);
    let _ = cr.stroke();

    // Subtle Apple Magic Mouse center contour & minimal emblem dot
    cr.set_source_rgba(0.52, 0.56, 0.62, 0.22);
    cr.set_line_width(0.85);
    cr.move_to(32.0, 11.0);
    cr.line_to(32.0, 23.0);
    let _ = cr.stroke();
}

fn draw_keyboard(cr: &cairo::Context, is_light: bool) {
    // Slim aluminum deck
    rounded_rect(cr, 3.0, 18.0, 58.0, 28.0, 4.0);
    let body = cairo::LinearGradient::new(3.0, 18.0, 3.0, 46.0);
    body.add_color_stop_rgba(0.0, 0.89, 0.91, 0.94, 1.0);
    body.add_color_stop_rgba(1.0, 0.74, 0.77, 0.82, 1.0);
    let _ = cr.set_source(&body);
    let _ = cr.fill();
    cr.set_source_rgba(0.30, 0.34, 0.40, if is_light { 0.34 } else { 0.48 });
    cr.set_line_width(0.9);
    let _ = cr.stroke();

    // Crisp miniature keycap rows
    let key_fill = if is_light { (1.0, 1.0, 1.0) } else { (0.95, 0.96, 0.99) };
    let key_edge = (0.36, 0.40, 0.46);
    for row in 0..4 {
        let y = 21.2 + row as f64 * 5.6;
        let cols = if row == 3 { 8 } else { 11 };
        for col in 0..cols {
            let (kx, kw) = if row == 3 {
                match col {
                    3 => (19.0, 26.0), // Spacebar
                    0..=2 => (6.0 + col as f64 * 4.2, 3.4),
                    _ => (46.0 + (col - 4) as f64 * 3.1, 2.5),
                }
            } else {
                (6.0 + col as f64 * 4.8, 3.9)
            };
            rounded_rect(cr, kx, y, kw, 4.1, 0.9);
            cr.set_source_rgba(key_fill.0, key_fill.1, key_fill.2, 0.98);
            let _ = cr.fill();
            cr.set_source_rgba(key_edge.0, key_edge.1, key_edge.2, 0.25);
            cr.set_line_width(0.5);
            let _ = cr.stroke();
        }
    }
}

fn draw_gamepad(cr: &cairo::Context, _is_light: bool) {
    rounded_rect(cr, 8.0, 20.0, 48.0, 25.0, 12.0);
    let g = cairo::LinearGradient::new(8.0, 20.0, 8.0, 45.0);
    g.add_color_stop_rgba(0.0, 0.28, 0.32, 0.39, 1.0);
    g.add_color_stop_rgba(1.0, 0.16, 0.19, 0.25, 1.0);
    let _ = cr.set_source(&g);
    let _ = cr.fill();

    // D-pad
    cr.set_source_rgba(0.88, 0.91, 0.96, 0.85);
    rounded_rect(cr, 18.0, 29.0, 10.0, 3.0, 1.0);
    let _ = cr.fill();
    rounded_rect(cr, 21.5, 25.5, 3.0, 10.0, 1.0);
    let _ = cr.fill();

    // Action buttons
    for (cx, cy, r, g_, b) in [
        (42.0, 27.0, 0.22, 0.80, 0.45),
        (46.0, 30.8, 0.95, 0.30, 0.35),
        (38.0, 30.8, 0.20, 0.56, 1.0),
        (42.0, 34.6, 0.98, 0.72, 0.18),
    ] {
        cr.arc(cx, cy, 2.0, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(r, g_, b, 0.92);
        let _ = cr.fill();
    }
}

fn draw_phone(cr: &cairo::Context, _is_light: bool) {
    rounded_rect(cr, 19.0, 8.0, 26.0, 48.0, 5.5);
    let frame = cairo::LinearGradient::new(19.0, 8.0, 45.0, 56.0);
    frame.add_color_stop_rgba(0.0, 0.26, 0.30, 0.38, 1.0);
    frame.add_color_stop_rgba(1.0, 0.14, 0.16, 0.22, 1.0);
    let _ = cr.set_source(&frame);
    let _ = cr.fill();

    rounded_rect(cr, 21.2, 10.2, 21.6, 43.6, 4.0);
    let screen = cairo::LinearGradient::new(21.0, 10.0, 43.0, 54.0);
    screen.add_color_stop_rgba(0.0, 0.14, 0.50, 0.96, 1.0);
    screen.add_color_stop_rgba(1.0, 0.42, 0.24, 0.88, 1.0);
    let _ = cr.set_source(&screen);
    let _ = cr.fill();

    // Dynamic Island pill
    rounded_rect(cr, 27.5, 12.2, 9.0, 2.4, 1.2);
    cr.set_source_rgba(0.05, 0.06, 0.08, 0.95);
    let _ = cr.fill();
}

fn draw_generic_bt(cr: &cairo::Context, _is_light: bool) {
    cr.arc(32.0, 32.0, 24.0, 0.0, std::f64::consts::TAU);
    let bg = cairo::LinearGradient::new(10.0, 8.0, 54.0, 56.0);
    bg.add_color_stop_rgba(0.0, 0.16, 0.58, 1.0, 1.0);
    bg.add_color_stop_rgba(1.0, 0.04, 0.40, 0.90, 1.0);
    let _ = cr.set_source(&bg);
    let _ = cr.fill();

    // Crisp classic Bluetooth rune
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    cr.set_line_width(3.0);
    cr.move_to(24.0, 24.0);
    cr.line_to(40.0, 40.0);
    cr.line_to(32.0, 48.0);
    cr.line_to(32.0, 16.0);
    cr.line_to(40.0, 24.0);
    cr.line_to(24.0, 40.0);
    let _ = cr.stroke();
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -pi * 0.5, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, pi * 0.5);
    cr.arc(x + rad, y + h - rad, rad, pi * 0.5, pi);
    cr.arc(x + rad, y + rad, rad, pi, pi * 1.5);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_audio_and_peripherals_accurately() {
        assert_eq!(
            classify_device_artwork(Some("audio-headphones"), "AirPods Max"),
            (DeviceCategory::Audio, DeviceArtwork::Headphones)
        );
        assert_eq!(
            classify_device_artwork(None, "AirPods Pro"),
            (DeviceCategory::Audio, DeviceArtwork::Earbuds)
        );
        assert_eq!(
            classify_device_artwork(Some("audio-speakers"), "JBL Flip 6"),
            (DeviceCategory::Audio, DeviceArtwork::Speaker)
        );
        assert_eq!(
            classify_device_artwork(Some("input-mouse"), "Magic Mouse"),
            (DeviceCategory::Peripheral, DeviceArtwork::Mouse)
        );
        assert_eq!(
            classify_device_artwork(Some("input-keyboard"), "Magic Keyboard"),
            (DeviceCategory::Peripheral, DeviceArtwork::Keyboard)
        );
        assert_eq!(
            classify_device_artwork(None, "DualSense Wireless Controller"),
            (DeviceCategory::Peripheral, DeviceArtwork::Gamepad)
        );
    }
}
