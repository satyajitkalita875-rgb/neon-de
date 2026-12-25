//! iOS / macOS-inspired Control Center (Quick Settings) customization page.
//!
//! Lets users add/remove modules, sliders, and quick-toggle tiles in place with zero flicker,
//! switch between **Essentials**, **Minimal**, and **Show All** presets, and configure header
//! visibility. All changes persist to `config.toml` and sync live into `neon-shell`.

use std::{f64::consts::PI, rc::Rc};

use gtk4::{
    Align, Box as GtkBox, Button, CenterBox, DrawingArea, Image, Label, Orientation,
    ScrolledWindow, Switch, cairo, glib, prelude::*,
};
use neon_config::ControlCenterConfig;

use crate::{
    state::SettingsController,
    ui::{
        append_rows, boxed_card, page_reset_footer, page_shell, row_separator, section_heading,
        setting_row,
    },
};

#[derive(Clone, Copy)]
struct ControlItem {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    icon: &'static str,
    badge_class: &'static str,
    get: fn(&ControlCenterConfig) -> bool,
    set: fn(&mut ControlCenterConfig, bool),
}

const CONTROL_ITEMS: &[ControlItem] = &[
    // Primary modules & sliders
    ControlItem {
        id: "connectivity",
        title: "Wi-Fi & Bluetooth",
        subtitle: "Connectivity split pills and inline network drawers",
        icon: "network-wireless-symbolic",
        badge_class: "nav-badge-blue",
        get: |c| c.show_connectivity,
        set: |c, v| c.show_connectivity = v,
    },
    ControlItem {
        id: "media",
        title: "Now Playing",
        subtitle: "Active media artwork, playback controls, and output picker",
        icon: "audio-x-generic-symbolic",
        badge_class: "nav-badge-pink",
        get: |c| c.show_media,
        set: |c, v| c.show_media = v,
    },
    ControlItem {
        id: "brightness",
        title: "Display Brightness",
        subtitle: "Vertical slider (auto-hides on desktops without backlight)",
        icon: "display-brightness-symbolic",
        badge_class: "nav-badge-orange",
        get: |c| c.show_brightness_slider,
        set: |c, v| c.show_brightness_slider = v,
    },
    ControlItem {
        id: "volume",
        title: "Sound Volume",
        subtitle: "Output volume slider with boost up to 150%",
        icon: "audio-volume-high-symbolic",
        badge_class: "nav-badge-blue",
        get: |c| c.show_volume_slider,
        set: |c, v| c.show_volume_slider = v,
    },
    ControlItem {
        id: "mic_slider",
        title: "Microphone Gain",
        subtitle: "Extra vertical slider for input gain (also in Sound popup)",
        icon: "audio-input-microphone-symbolic",
        badge_class: "nav-badge-red",
        get: |c| c.show_mic_slider,
        set: |c, v| c.show_mic_slider = v,
    },
    ControlItem {
        id: "power_mode",
        title: "Power Modes",
        subtitle: "Power Saver, Balanced, and Performance segmented bar",
        icon: "battery-good-symbolic",
        badge_class: "nav-badge-green",
        get: |c| c.show_power_mode,
        set: |c, v| c.show_power_mode = v,
    },
    // Quick toggle tiles
    ControlItem {
        id: "airplane",
        title: "Airplane Mode",
        subtitle: "Toggle Wi-Fi and Bluetooth radios together",
        icon: "airplane-mode-symbolic",
        badge_class: "nav-badge-orange",
        get: |c| c.tile_airplane,
        set: |c, v| c.tile_airplane = v,
    },
    ControlItem {
        id: "hotspot",
        title: "Hotspot",
        subtitle: "Share your connection as a Wi-Fi hotspot",
        icon: "network-wireless-hotspot-symbolic",
        badge_class: "nav-badge-green",
        get: |c| c.tile_hotspot,
        set: |c, v| c.tile_hotspot = v,
    },
    ControlItem {
        id: "focus",
        title: "Focus",
        subtitle: "Wide Do Not Disturb toggle to silence notifications",
        icon: "weather-clear-night-symbolic",
        badge_class: "nav-badge-indigo",
        get: |c| c.tile_focus,
        set: |c, v| c.tile_focus = v,
    },
    ControlItem {
        id: "dark_mode",
        title: "Dark Mode",
        subtitle: "Switch between Light and Dark appearance",
        icon: "neon-dark-half",
        badge_class: "nav-badge-slate",
        get: |c| c.tile_dark_mode,
        set: |c, v| c.tile_dark_mode = v,
    },
    ControlItem {
        id: "record",
        title: "Record & Screenshot",
        subtitle: "Capture screenshots or start screen recording",
        icon: "camera-video-symbolic",
        badge_class: "nav-badge-red",
        get: |c| c.tile_record,
        set: |c, v| c.tile_record = v,
    },
    ControlItem {
        id: "displays",
        title: "Displays",
        subtitle: "Quick shortcut to Displays & mirroring settings",
        icon: "video-display-symbolic",
        badge_class: "nav-badge-teal",
        get: |c| c.tile_displays,
        set: |c, v| c.tile_displays = v,
    },
    ControlItem {
        id: "settings",
        title: "Settings",
        subtitle: "Quick shortcut to open NEON Settings",
        icon: "preferences-system-symbolic",
        badge_class: "nav-badge-gray",
        get: |c| c.tile_settings,
        set: |c, v| c.tile_settings = v,
    },
    ControlItem {
        id: "low_power",
        title: "Low Power Tile",
        subtitle: "One-tap Battery Saver tile (overlaps with Power Modes bar)",
        icon: "battery-caution-symbolic",
        badge_class: "nav-badge-orange",
        get: |c| c.tile_low_power,
        set: |c, v| c.tile_low_power = v,
    },
    ControlItem {
        id: "mic_mute",
        title: "Mic Mute Tile",
        subtitle: "Quick microphone mute button (also in Sound popup)",
        icon: "microphone-sensitivity-muted-symbolic",
        badge_class: "nav-badge-red",
        get: |c| c.tile_mic_mute,
        set: |c, v| c.tile_mic_mute = v,
    },
    ControlItem {
        id: "tiling",
        title: "Auto-Tiling",
        subtitle: "Toggle automatic window tiling (shortcut: Super+T)",
        icon: "view-grid-symbolic",
        badge_class: "nav-badge-sky",
        get: |c| c.tile_tiling,
        set: |c, v| c.tile_tiling = v,
    },
    ControlItem {
        id: "tiling_layout",
        title: "Tiling Layout",
        subtitle: "Switch between Dwindle and Master–Stack layouts",
        icon: "view-dual-symbolic",
        badge_class: "nav-badge-violet",
        get: |c| c.tile_tiling_layout,
        set: |c, v| c.tile_tiling_layout = v,
    },
];

#[derive(Clone)]
struct ControlCenterView {
    ctrl: Rc<SettingsController>,
    preset_btns: [Button; 3],
    included_card: GtkBox,
    available_card: GtkBox,
    included_heading: Label,
    available_heading: Label,
    battery_sw: Switch,
    notif_tab_sw: Switch,
    syncing: Rc<std::cell::Cell<bool>>,
}

impl ControlCenterView {
    fn render(&self) {
        let cfg = self.ctrl.config.borrow().control_center.clone();

        // Sync preset segment highlights.
        let presets = [
            ControlCenterConfig::default(),
            ControlCenterConfig::minimal(),
            ControlCenterConfig::all_enabled(),
        ];
        for (idx, btn) in self.preset_btns.iter().enumerate() {
            if cfg == presets[idx] {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }

        // Sync header & navigation switches without firing persist loops.
        self.syncing.set(true);
        self.battery_sw.set_active(cfg.show_battery);
        self.notif_tab_sw.set_active(cfg.show_notifications_tab);
        self.syncing.set(false);

        let included: Vec<ControlItem> = CONTROL_ITEMS
            .iter()
            .copied()
            .filter(|item| (item.get)(&cfg))
            .collect();
        let available: Vec<ControlItem> = CONTROL_ITEMS
            .iter()
            .copied()
            .filter(|item| !(item.get)(&cfg))
            .collect();

        self.included_heading
            .set_text(&format!("INCLUDED CONTROLS ({})", included.len()));
        self.available_heading
            .set_text(&format!("MORE CONTROLS ({})", available.len()));

        clear_children(&self.included_card);
        clear_children(&self.available_card);

        if included.is_empty() {
            let empty = Label::new(Some(
                "No controls included. Click + below to add modules or quick-toggle tiles.",
            ));
            empty.add_css_class("cc-empty-hint");
            empty.set_halign(Align::Start);
            empty.set_wrap(true);
            self.included_card.append(&empty);
        } else {
            for (idx, item) in included.into_iter().enumerate() {
                if idx > 0 {
                    self.included_card.append(&row_separator());
                }
                self.included_card.append(&self.build_item_row(item, true));
            }
        }

        if available.is_empty() {
            let empty = Label::new(Some("Every available control is already in Control Center."));
            empty.add_css_class("cc-empty-hint");
            empty.set_halign(Align::Start);
            empty.set_wrap(true);
            self.available_card.append(&empty);
        } else {
            for (idx, item) in available.into_iter().enumerate() {
                if idx > 0 {
                    self.available_card.append(&row_separator());
                }
                self.available_card.append(&self.build_item_row(item, false));
            }
        }
    }

    fn build_item_row(&self, item: ControlItem, included: bool) -> GtkBox {
        let row = GtkBox::new(Orientation::Horizontal, 10);
        row.add_css_class("settings-row");
        row.set_valign(Align::Center);

        let badge = CenterBox::new();
        badge.add_css_class("cc-item-badge");
        badge.add_css_class(item.badge_class);
        badge.set_size_request(28, 28);
        badge.set_hexpand(false);
        badge.set_vexpand(false);
        badge.set_halign(Align::Start);
        badge.set_valign(Align::Center);
        if item.icon == "neon-dark-half" {
            let half = DrawingArea::new();
            half.set_content_width(16);
            half.set_content_height(16);
            half.set_halign(Align::Center);
            half.set_valign(Align::Center);
            half.set_draw_func(|_, cr, w, h| {
                let cx = w as f64 / 2.0;
                let cy = h as f64 / 2.0;
                let r = (w.min(h) as f64) * 0.40;
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
                cr.set_line_width(1.4);
                cr.arc(cx, cy, r, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                cr.arc(cx, cy, r, -PI / 2.0, PI / 2.0);
                cr.close_path();
                let _ = cr.fill();
            });
            badge.set_center_widget(Some(&half));
        } else {
            let icon = Image::from_icon_name(item.icon);
            icon.set_pixel_size(15);
            icon.set_halign(Align::Center);
            icon.set_valign(Align::Center);
            badge.set_center_widget(Some(&icon));
        }

        let text = GtkBox::new(Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(Align::Center);
        let title = Label::new(Some(item.title));
        title.add_css_class("settings-row-title");
        title.set_halign(Align::Start);
        let sub = Label::new(Some(item.subtitle));
        sub.add_css_class("settings-row-desc");
        sub.set_halign(Align::Start);
        sub.set_wrap(true);
        text.append(&title);
        text.append(&sub);

        let action_btn = Button::new();
        action_btn.add_css_class("cc-toggle-circle");
        action_btn.add_css_class(if included { "cc-remove" } else { "cc-add" });
        action_btn.set_size_request(22, 22);
        action_btn.set_hexpand(false);
        action_btn.set_vexpand(false);
        action_btn.set_halign(Align::End);
        action_btn.set_valign(Align::Center);
        action_btn.set_tooltip_text(Some(if included {
            "Remove from Control Center"
        } else {
            "Add to Control Center"
        }));
        let glyph = DrawingArea::new();
        glyph.set_content_width(12);
        glyph.set_content_height(12);
        glyph.set_halign(Align::Center);
        glyph.set_valign(Align::Center);
        glyph.set_draw_func(move |area, cr, w, h| {
            let fg = area.color();
            cr.set_source_rgba(
                f64::from(fg.red()),
                f64::from(fg.green()),
                f64::from(fg.blue()),
                f64::from(fg.alpha()),
            );
            cr.set_line_width(2.0);
            cr.set_line_cap(cairo::LineCap::Round);
            let cx = w as f64 / 2.0;
            let cy = h as f64 / 2.0;
            let half = 4.2;
            cr.move_to(cx - half, cy);
            cr.line_to(cx + half, cy);
            if !included {
                cr.move_to(cx, cy - half);
                cr.line_to(cx, cy + half);
            }
            let _ = cr.stroke();
        });
        action_btn.set_child(Some(&glyph));

        let view = self.clone();
        action_btn.connect_clicked(move |_| {
            {
                let mut cfg = view.ctrl.config.borrow_mut();
                (item.set)(&mut cfg.control_center, !included);
            }
            view.ctrl.persist_silent();
            let msg = if included {
                format!("Removed {} from Control Center", item.title)
            } else {
                format!("Added {} to Control Center", item.title)
            };
            view.ctrl.set_status_ok(&msg);
            view.render();
        });

        row.append(&badge);
        row.append(&text);
        row.append(&action_btn);
        row
    }
}

fn clear_children(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, col) = page_shell();

    // Quick presets segmented bar (Essentials / Minimal / Show All)
    let intro = Label::new(Some(
        "Customize which modules and quick-toggle tiles appear in Quick Settings. Changes apply live.",
    ));
    intro.add_css_class("settings-row-desc");
    intro.set_halign(Align::Start);
    intro.set_wrap(true);
    intro.set_margin_bottom(8);
    col.append(&intro);

    let preset_track = GtkBox::new(Orientation::Horizontal, 2);
    preset_track.add_css_class("settings-seg-track");
    preset_track.add_css_class("cc-preset-bar");
    preset_track.set_homogeneous(true);

    let btn_essentials = Button::with_label("Essentials");
    btn_essentials.add_css_class("settings-seg-btn");
    btn_essentials.set_tooltip_text(Some("Recommended everyday controls without duplicates"));

    let btn_minimal = Button::with_label("Minimal");
    btn_minimal.add_css_class("settings-seg-btn");
    btn_minimal.set_tooltip_text(Some("Compact panel with only core daily controls"));

    let btn_all = Button::with_label("Show All");
    btn_all.add_css_class("settings-seg-btn");
    btn_all.set_tooltip_text(Some("Include every module, slider, and power-user tile"));

    preset_track.append(&btn_essentials);
    preset_track.append(&btn_minimal);
    preset_track.append(&btn_all);
    col.append(&preset_track);

    let included_heading = section_heading("INCLUDED CONTROLS");
    let included_card = boxed_card();
    col.append(&included_heading);
    col.append(&included_card);

    let available_heading = section_heading("MORE CONTROLS");
    let available_card = boxed_card();
    col.append(&available_heading);
    col.append(&available_card);

    col.append(&section_heading("HEADER & NAVIGATION"));
    let header_card = boxed_card();
    let battery_sw = Switch::new();
    battery_sw.set_valign(Align::Center);
    let notif_tab_sw = Switch::new();
    notif_tab_sw.set_valign(Align::Center);
    append_rows(
        &header_card,
        vec![
            setting_row(
                "Battery Indicator",
                "Show battery percentage pill in the header (laptops only)",
                &battery_sw,
            ),
            setting_row(
                "Notifications Tab",
                "Show the Quick Settings / Notifications switcher pill",
                &notif_tab_sw,
            ),
        ],
    );
    col.append(&header_card);

    let view = ControlCenterView {
        ctrl: Rc::clone(&ctrl),
        preset_btns: [btn_essentials, btn_minimal, btn_all],
        included_card,
        available_card,
        included_heading,
        available_heading,
        battery_sw: battery_sw.clone(),
        notif_tab_sw: notif_tab_sw.clone(),
        syncing: Rc::new(std::cell::Cell::new(false)),
    };

    for (idx, (label, builder)) in [
        ("Essentials", ControlCenterConfig::default as fn() -> ControlCenterConfig),
        ("Minimal", ControlCenterConfig::minimal as fn() -> ControlCenterConfig),
        ("Show All", ControlCenterConfig::all_enabled as fn() -> ControlCenterConfig),
    ]
    .into_iter()
    .enumerate()
    {
        let v = view.clone();
        view.preset_btns[idx].connect_clicked(move |_| {
            v.ctrl.config.borrow_mut().control_center = builder();
            v.ctrl.persist_silent();
            v.ctrl
                .set_status_ok(&format!("Control Center set to {label}"));
            v.render();
        });
    }

    {
        let v = view.clone();
        battery_sw.connect_state_set(move |_, active| {
            if !v.syncing.get() {
                v.ctrl.config.borrow_mut().control_center.show_battery = active;
                v.ctrl.persist_silent();
                v.ctrl.set_status_ok(if active {
                    "Battery indicator shown in Control Center"
                } else {
                    "Battery indicator hidden in Control Center"
                });
                v.render();
            }
            glib::Propagation::Proceed
        });
    }
    {
        let v = view.clone();
        notif_tab_sw.connect_state_set(move |_, active| {
            if !v.syncing.get() {
                v.ctrl
                    .config
                    .borrow_mut()
                    .control_center
                    .show_notifications_tab = active;
                v.ctrl.persist_silent();
                v.ctrl.set_status_ok(if active {
                    "Notifications tab shown in Control Center"
                } else {
                    "Notifications tab hidden in Control Center"
                });
                v.render();
            }
            glib::Propagation::Proceed
        });
    }

    view.render();

    col.append(&page_reset_footer("control_center", "Control Center", &ctrl));
    scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_items_have_unique_ids_and_toggle_cleanly() {
        let mut ids = std::collections::HashSet::new();
        let mut cfg = ControlCenterConfig::default();
        for item in CONTROL_ITEMS {
            assert!(ids.insert(item.id), "duplicate control item id: {}", item.id);
            let before = (item.get)(&cfg);
            (item.set)(&mut cfg, !before);
            assert_eq!((item.get)(&cfg), !before, "toggle failed for {}", item.id);
            (item.set)(&mut cfg, before);
            assert_eq!((item.get)(&cfg), before, "restore failed for {}", item.id);
        }
        assert_eq!(cfg, ControlCenterConfig::default());
        assert_eq!(CONTROL_ITEMS.len(), 17);
    }
}
