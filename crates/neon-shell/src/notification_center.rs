//! NEON DE Frosted Notification Center (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Compact layout matched pixel-for-pixel in width (`328px`) and height to Quick Settings:
//! - Minimal header showing only the current weekday and date (plus `Clear All` strictly when
//!   notifications are present)
//! - Scrollable list of clickable notification cards with swipe-to-dismiss and instant `×`
//! - Bottom segmented pill switcher (`Quick Settings | Notifications`) matching Quick Settings

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, EventControllerKey, GestureClick,
    GestureDrag, Label, Orientation, Overflow, PolicyType, ScrolledWindow, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, EffectsInfo, WindowInfo};
use neon_system::notifications::NotificationStore;

use crate::{
    ipc_bridge::IpcCommandSender,
    notifications::{
        NotificationCardVariant, NotificationOverlay, activate_notification,
        build_notification_card,
    },
    qs_icons::{QsIconKind, QsVectorIcon},
};

const NC_WIDTH: i32 = 328;
const NC_DEFAULT_HEIGHT: i32 = 562;

type StateChangeListeners = Rc<RefCell<Vec<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// Live frosted-glass Notification Center anchored beneath the Top Bar clock (or above the
/// Combined Bottom Taskbar clock).
#[derive(Clone)]
pub struct NotificationCenterPanel {
    backdrop_window: ApplicationWindow,
    window: ApplicationWindow,
    card: GtkBox,
    ipc: IpcCommandSender,
    store: Arc<NotificationStore>,
    toast_overlay: NotificationOverlay,
    windows: Rc<RefCell<Vec<WindowInfo>>>,
    is_open: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    anchor_bottom: Rc<Cell<bool>>,
    bottom_margin: Rc<Cell<i32>>,
    last_theme_sig: Rc<RefCell<Option<(String, String, bool, bool)>>>,
    on_before_open: VoidCallback,
    on_switch_to_qs: VoidCallback,
    macos_toggle_delegate: VoidCallback,
    macos_open_delegate: VoidCallback,
    on_state_listeners: StateChangeListeners,
    weekday_label: Label,
    date_label: Label,
    clear_btn: Button,
    clear_lbl: Label,
    clear_icon: QsVectorIcon,
    empty_icon: QsVectorIcon,
    empty_title: Label,
    empty_sub: Label,
    list_box: GtkBox,
    scroller: ScrolledWindow,
    empty_box: GtkBox,
}

impl NotificationCenterPanel {
    pub fn build(
        app: &Application,
        ipc: IpcCommandSender,
        store: Arc<NotificationStore>,
        toast_overlay: NotificationOverlay,
        windows: Rc<RefCell<Vec<WindowInfo>>>,
    ) -> Self {
        let backdrop_window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Notification Center Backdrop")
            .decorated(false)
            .build();
        backdrop_window.add_css_class("neon-notification-center-window");
        if gtk4_layer_shell::is_supported() {
            backdrop_window.init_layer_shell();
            backdrop_window.set_namespace(Some("neon-notification-center-backdrop"));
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

        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Notification Center")
            .decorated(false)
            .resizable(false)
            .default_width(NC_WIDTH)
            .default_height(NC_DEFAULT_HEIGHT)
            .build();
        window.add_css_class("neon-notification-center-window");
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-notification-center"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, false);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Top, 38);
            window.set_margin(Edge::Right, 12);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        // Fixed-width frosted card matched dynamically in height to Quick Settings.
        let card = GtkBox::new(Orientation::Vertical, 10);
        card.add_css_class("neon-nc-panel-card");
        card.set_size_request(NC_WIDTH, NC_DEFAULT_HEIGHT);
        card.set_overflow(Overflow::Hidden);

        // Minimal header: Day + Date only (Clear All appears strictly when notifications exist).
        let header = GtkBox::new(Orientation::Horizontal, 8);
        header.add_css_class("neon-nc-header");
        header.set_valign(Align::Center);
        header.set_size_request(-1, 40);

        let date_col = GtkBox::new(Orientation::Vertical, 1);
        date_col.set_hexpand(true);
        date_col.set_valign(Align::Center);

        let (wk_str, md_str) = format_header_date_parts();
        let weekday_label = Label::new(Some(&wk_str));
        weekday_label.add_css_class("neon-nc-weekday");
        weekday_label.set_halign(Align::Start);

        let date_label = Label::new(Some(&md_str));
        date_label.add_css_class("neon-nc-date-title");
        date_label.set_halign(Align::Start);
        date_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        date_col.append(&weekday_label);
        date_col.append(&date_label);

        let clear_btn = Button::new();
        clear_btn.set_focus_on_click(false);
        clear_btn.add_css_class("neon-nc-clear-btn");
        clear_btn.set_valign(Align::Center);
        clear_btn.set_size_request(-1, 26);
        let clear_inner = GtkBox::new(Orientation::Horizontal, 5);
        clear_inner.set_halign(Align::Center);
        clear_inner.set_valign(Align::Center);
        let clear_icon = QsVectorIcon::new(QsIconKind::Trash, 14);
        let clear_lbl = Label::new(Some("Clear All"));
        clear_lbl.add_css_class("neon-nc-clear-lbl");
        clear_inner.append(clear_icon.widget());
        clear_inner.append(&clear_lbl);
        clear_btn.set_child(Some(&clear_inner));
        clear_btn.set_visible(false);
        {
            let store_c = Arc::clone(&store);
            clear_btn.connect_clicked(move |_| {
                store_c.clear_all();
            });
        }

        header.append(&date_col);
        header.append(&clear_btn);
        card.append(&header);

        let list_box = GtkBox::new(Orientation::Vertical, 8);
        list_box.add_css_class("neon-nc-list");
        let scroller = ScrolledWindow::builder()
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .build();
        scroller.add_css_class("neon-nc-scroller");
        scroller.set_child(Some(&list_box));
        card.append(&scroller);

        let empty_box = GtkBox::new(Orientation::Vertical, 6);
        empty_box.add_css_class("neon-nc-empty");
        empty_box.set_halign(Align::Center);
        empty_box.set_valign(Align::Center);
        empty_box.set_vexpand(true);
        empty_box.set_hexpand(true);
        let empty_badge = GtkBox::new(Orientation::Horizontal, 0);
        empty_badge.add_css_class("neon-nc-empty-badge");
        empty_badge.set_size_request(44, 44);
        empty_badge.set_halign(Align::Center);
        empty_badge.set_valign(Align::Center);
        let empty_icon = QsVectorIcon::new(QsIconKind::Bell, 20);
        empty_icon.widget().set_hexpand(true);
        empty_icon.widget().set_vexpand(true);
        empty_badge.append(empty_icon.widget());

        let empty_title = Label::new(Some("All Caught Up"));
        empty_title.add_css_class("neon-nc-empty-title");
        let empty_sub = Label::new(Some("No new notifications"));
        empty_sub.add_css_class("neon-nc-empty-sub");
        empty_box.append(&empty_badge);
        empty_box.append(&empty_title);
        empty_box.append(&empty_sub);
        card.append(&empty_box);

        // Bottom Quick Settings <-> Notifications switcher pill (matched to Quick Settings).
        let on_switch_to_qs: VoidCallback = Rc::new(RefCell::new(None));
        let switch_track = GtkBox::new(Orientation::Horizontal, 3);
        switch_track.add_css_class("neon-panel-switch-track");
        switch_track.set_homogeneous(true);
        switch_track.set_valign(Align::End);

        let switch_qs_btn = Button::with_label("Quick Settings");
        switch_qs_btn.set_focus_on_click(false);
        switch_qs_btn.add_css_class("neon-panel-switch-btn");
        {
            let cb_ref = Rc::clone(&on_switch_to_qs);
            switch_qs_btn.connect_clicked(move |_| {
                if let Some(cb) = cb_ref.borrow().as_ref() {
                    cb();
                }
            });
        }

        let switch_nc_btn = Button::with_label("Notifications");
        switch_nc_btn.set_focus_on_click(false);
        switch_nc_btn.add_css_class("neon-panel-switch-btn");
        switch_nc_btn.add_css_class("active");

        switch_track.append(&switch_qs_btn);
        switch_track.append(&switch_nc_btn);
        card.append(&switch_track);

        window.set_child(Some(&card));
        window.set_visible(false);

        let panel = Self {
            backdrop_window,
            window,
            card,
            ipc,
            store,
            toast_overlay,
            windows,
            is_open: Rc::new(Cell::new(false)),
            is_android: Rc::new(Cell::new(false)),
            anim_gen: Rc::new(Cell::new(0)),
            motion_enabled: Rc::new(Cell::new(true)),
            speed_scale: Rc::new(Cell::new(1.0)),
            anchor_bottom: Rc::new(Cell::new(false)),
            bottom_margin: Rc::new(Cell::new(82)),
            last_theme_sig: Rc::new(RefCell::new(None)),
            on_before_open: Rc::new(RefCell::new(None)),
            on_switch_to_qs,
            macos_toggle_delegate: Rc::new(RefCell::new(None)),
            macos_open_delegate: Rc::new(RefCell::new(None)),
            on_state_listeners: Rc::new(RefCell::new(Vec::new())),
            weekday_label,
            date_label,
            clear_btn,
            clear_lbl,
            clear_icon,
            empty_icon,
            empty_title,
            empty_sub,
            list_box,
            scroller,
            empty_box,
        };

        // Clicking outside dismisses cleanly.
        {
            let click = GestureClick::new();
            click.set_button(0);
            let p = panel.clone();
            click.connect_pressed(move |_, _, _, _| {
                p.close();
            });
            backdrop_box.add_controller(click);
        }

        // Escape dismisses cleanly from either window.
        for w in [&panel.window, &panel.backdrop_window] {
            let key_ctrl = EventControllerKey::new();
            let p = panel.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape && p.is_open.get() {
                    p.close();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            w.add_controller(key_ctrl);
        }

        panel.refresh_notifications();
        panel
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    pub fn set_on_switch_to_qs<F: Fn() + 'static>(&self, cb: F) {
        *self.on_switch_to_qs.borrow_mut() = Some(Box::new(cb));
    }

    /// Routes macOS Notification Center opens/toggles into the unified Quick Settings swipe card.
    pub fn set_macos_delegate<FT, FO>(&self, on_toggle: FT, on_open: FO)
    where
        FT: Fn() + 'static,
        FO: Fn() + 'static,
    {
        *self.macos_toggle_delegate.borrow_mut() = Some(Box::new(on_toggle));
        *self.macos_open_delegate.borrow_mut() = Some(Box::new(on_open));
    }

    pub fn set_matched_height(&self, height: i32) {
        let h = height.clamp(460, 760);
        self.card.set_size_request(NC_WIDTH, h);
        self.window.set_default_size(NC_WIDTH, h);
    }

    pub fn add_on_state_change<F: Fn(bool) + 'static>(&self, cb: F) {
        self.on_state_listeners.borrow_mut().push(Box::new(cb));
    }

    /// Synchronizes vector icons and notification card themes live when the system theme,
    /// accent color, high-contrast mode, or blur setting changes.
    pub fn update_appearance(&self, appearance: &AppearanceInfo) {
        let sig = (
            appearance.theme.clone(),
            appearance.accent_color.clone(),
            appearance.high_contrast,
            appearance.reduce_blur,
        );
        if self.last_theme_sig.borrow().as_ref() == Some(&sig) {
            return;
        }
        *self.last_theme_sig.borrow_mut() = Some(sig);
        self.clear_icon.widget().queue_draw();
        self.empty_icon.widget().queue_draw();
        self.refresh_notifications();
        self.window.queue_draw();
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
    }

    /// Switches live between macOS frosted Notification Center (`is_android == false`)
    /// and Android Material 3 Expressive Notification Shade (`is_android == true`).
    pub fn set_ui_style(&self, is_android: bool) {
        if self.is_android.get() == is_android {
            return;
        }
        self.is_android.set(is_android);

        if is_android {
            self.window.add_css_class("ui-android");
            self.backdrop_window.add_css_class("ui-android");
            self.card.add_css_class("ui-android");
            self.clear_lbl.set_text("Clear all");
            self.empty_title.set_text("No notifications");
            self.empty_sub.set_text("You're all caught up");
        } else {
            self.window.remove_css_class("ui-android");
            self.backdrop_window.remove_css_class("ui-android");
            self.card.remove_css_class("ui-android");
            self.clear_lbl.set_text("Clear All");
            self.empty_title.set_text("All Caught Up");
            self.empty_sub.set_text("No new notifications");
        }

        self.sync_window_anchors();
        self.clear_icon.widget().queue_draw();
        self.empty_icon.widget().queue_draw();
        self.refresh_notifications();
        self.window.queue_draw();
    }

    fn sync_window_anchors(&self) {
        if !gtk4_layer_shell::is_supported() {
            return;
        }
        let bottom = self.anchor_bottom.get();
        let m = self.bottom_margin.get();
        if bottom {
            self.window.set_anchor(Edge::Top, false);
            self.window.set_anchor(Edge::Bottom, true);
            self.window.set_anchor(Edge::Left, false);
            self.window.set_anchor(Edge::Right, true);
            self.window.set_margin(Edge::Bottom, m);
            self.window.set_margin(Edge::Right, 12);
        } else if self.is_android.get() {
            // Android Status Bar places the Clock on the far LEFT; open Notification Shade beneath it.
            self.window.set_anchor(Edge::Bottom, false);
            self.window.set_anchor(Edge::Top, true);
            self.window.set_anchor(Edge::Right, false);
            self.window.set_anchor(Edge::Left, true);
            self.window.set_margin(Edge::Top, 38);
            self.window.set_margin(Edge::Left, 12);
        } else {
            self.window.set_anchor(Edge::Bottom, false);
            self.window.set_anchor(Edge::Top, true);
            self.window.set_anchor(Edge::Left, false);
            self.window.set_anchor(Edge::Right, true);
            self.window.set_margin(Edge::Top, 38);
            self.window.set_margin(Edge::Right, 12);
        }
    }

    /// Switches panel anchor between Top (Classic Top Bar) and Bottom-Right (Combined Taskbar).
    pub fn set_anchor_bottom(&self, bottom: bool, bottom_margin: i32) {
        let m = bottom_margin.clamp(48, 160);
        if self.anchor_bottom.get() == bottom && (!bottom || self.bottom_margin.get() == m) {
            return;
        }
        self.anchor_bottom.set(bottom);
        self.bottom_margin.set(m);
        self.sync_window_anchors();
    }

    pub fn toggle(&self) {
        if !self.is_android.get()
            && let Some(cb) = self.macos_toggle_delegate.borrow().as_ref()
        {
            cb();
            return;
        }
        if self.is_open.get() {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open(&self) {
        if !self.is_android.get()
            && let Some(cb) = self.macos_open_delegate.borrow().as_ref()
        {
            cb();
            return;
        }
        if let Some(cb) = self.on_before_open.borrow().as_ref() {
            cb();
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(true);
        self.notify_state_change(true);

        let (wk_str, md_str) = format_header_date_parts();
        self.weekday_label.set_text(&wk_str);
        self.date_label.set_text(&md_str);

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        self.toast_overlay.set_suppressed(true);
        self.refresh_notifications();

        self.ipc.send(neon_ipc::IpcRequest::AnimateOverlay {
            namespace: "neon-notification-center".into(),
            opening: true,
        });

        // Map click-catcher backdrop FIRST, then the Notification Center card on top.
        self.backdrop_window.set_visible(true);
        self.backdrop_window.present();
        self.backdrop_window.queue_draw();
        self.window.set_visible(true);
        self.window.present();
    }

    pub fn close_immediate(&self) {
        let was_active = self.is_open.get() || self.window.is_visible();
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(false);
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
        self.ipc.send(neon_ipc::IpcRequest::AnimateOverlay {
            namespace: "neon-notification-center".into(),
            opening: false,
        });

        let speed = self.speed_scale.get().clamp(0.5, 2.5);
        let hide_ms = ((235.0 / speed).round() as u64).clamp(90, 500);

        let this = self.clone();
        let gen_c = Rc::clone(&self.anim_gen);
        glib::timeout_add_local_once(Duration::from_millis(hide_ms), move || {
            if gen_c.get() == epoch {
                if gtk4_layer_shell::is_supported() {
                    this.window.set_keyboard_mode(KeyboardMode::None);
                }
                this.window.set_visible(false);
                this.backdrop_window.set_visible(false);
                this.toast_overlay.set_suppressed(false);
            }
        });
    }

    /// Rebuilds the Notification Center list from live [`NotificationStore`].
    pub fn refresh_notifications(&self) {
        let is_android = self.is_android.get();

        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let history: Vec<_> = self
            .store
            .history()
            .into_iter()
            .filter(|n| !n.dismissed)
            .collect();
        let count = history.len();

        self.clear_btn.set_visible(count > 0);
        self.scroller.set_visible(count > 0);
        self.empty_box.set_visible(count == 0);

        for item in history {
            let id = item.id;
            let item_act = item.clone();
            let store_act = Arc::clone(&self.store);
            let wins_act = Rc::clone(&self.windows);
            let ipc_act = self.ipc.clone();
            let nc_act = self.clone();

            let card_slot: Rc<RefCell<Option<GtkBox>>> = Rc::new(RefCell::new(None));
            let card_slot_dis = Rc::clone(&card_slot);
            let store_dis = Arc::clone(&self.store);
            let nc_dis = self.clone();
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
                    nc_act.close();
                },
                move || {
                    if motion_on
                        && let Some(card) = card_slot_dis.borrow().as_ref()
                        && !card.has_css_class("nc-item-exit")
                    {
                        card.add_css_class("nc-item-exit");
                        let st = Arc::clone(&store_dis);
                        let nc_c = nc_dis.clone();
                        glib::timeout_add_local_once(Duration::from_millis(180), move || {
                            st.dismiss(id, 2);
                            nc_c.refresh_notifications();
                        });
                        return;
                    }
                    store_dis.dismiss(id, 2);
                    nc_dis.refresh_notifications();
                },
            );
            if is_android {
                row_card.add_css_class("ui-android");
            }
            *card_slot.borrow_mut() = Some(row_card.clone());

            // Android-style horizontal swipe-to-dismiss gesture (left or right > 68px)
            {
                let drag = GestureDrag::new();
                let card_swipe = row_card.clone();
                let store_swipe = Arc::clone(&self.store);
                let nc_swipe = self.clone();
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
                            let nc_c = nc_swipe.clone();
                            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                                st.dismiss(id, 2);
                                nc_c.refresh_notifications();
                            });
                        } else {
                            store_swipe.dismiss(id, 2);
                            nc_swipe.refresh_notifications();
                        }
                    }
                });
                row_card.add_controller(drag);
            }

            self.list_box.append(&row_card);
        }
    }

    fn notify_state_change(&self, open: bool) {
        for cb in self.on_state_listeners.borrow().iter() {
            cb(open);
        }
    }
}

fn format_header_date_parts() -> (String, String) {
    glib::DateTime::now_local()
        .ok()
        .and_then(|dt| {
            let weekday = dt.format("%A").ok()?.to_string().to_uppercase();
            let month_day = dt.format("%B %-d").ok()?.to_string();
            Some((weekday, month_day))
        })
        .unwrap_or_else(|| ("TODAY".to_string(), "Date".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_panel_matches_qs_width_and_defines_panel_switcher_css() {
        assert_eq!(NC_WIDTH, 328);
        assert!(NC_DEFAULT_HEIGHT >= 500 && NC_DEFAULT_HEIGHT <= 640);
        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        assert!(css.contains(".neon-panel-switch-track {"));
        assert!(css.contains("button.neon-panel-switch-btn.active {"));
    }
}
