//! NEON DE Dedicated Liquid Glass Notification Center (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Opens cleanly when clicking the Top Bar or Combined Bottom Taskbar Clock/Date button:
//! - Header: Current formatted date + interactive **Do Not Disturb** toggle + **Clear All**
//! - Compact Liquid Glass **Mini Calendar**
//! - Scrollable list of **clickable notification cards** with app icons, relative timestamps,
//!   Freedesktop action buttons, and instant dismiss (`×`)

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Calendar, EventControllerKey,
    GestureClick, Label, Orientation, PolicyType, ScrolledWindow, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{EffectsInfo, IpcRequest, WindowInfo};
use neon_system::notifications::NotificationStore;

use crate::{
    ipc_bridge::IpcCommandSender,
    notifications::{
        NotificationCardVariant, NotificationOverlay, activate_notification,
        build_notification_card,
    },
    qs_icons::{QsIconKind, QsVectorIcon},
};

const NC_WIDTH: i32 = 348;

type StateChangeListeners = Rc<RefCell<Vec<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// Live frosted-glass Notification Center anchored beneath the Top Bar clock (or above the
/// Combined Bottom Taskbar clock).
#[derive(Clone)]
pub struct NotificationCenterPanel {
    backdrop_window: ApplicationWindow,
    window: ApplicationWindow,
    ipc: IpcCommandSender,
    store: Arc<NotificationStore>,
    toast_overlay: NotificationOverlay,
    windows: Rc<RefCell<Vec<WindowInfo>>>,
    is_open: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    anchor_bottom: Rc<Cell<bool>>,
    bottom_margin: Rc<Cell<i32>>,
    on_before_open: VoidCallback,
    on_state_listeners: StateChangeListeners,
    weekday_label: Label,
    date_label: Label,
    dnd_btn: Button,
    dnd_icon: QsVectorIcon,
    dnd_label: Label,
    count_pill: Label,
    clear_btn: Button,
    calendar: Calendar,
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

        let card = GtkBox::new(Orientation::Vertical, 11);
        card.add_css_class("neon-nc-panel-card");
        card.set_size_request(NC_WIDTH, -1);

        // =========================================================================
        // Header: Editorial Weekday + Date Title + Supersampled Vector DND Pill
        // =========================================================================
        let header = GtkBox::new(Orientation::Horizontal, 8);
        header.add_css_class("neon-nc-header");
        header.set_valign(Align::Center);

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

        let dnd_btn = Button::new();
        dnd_btn.add_css_class("neon-nc-dnd-btn");
        dnd_btn.set_valign(Align::Center);
        dnd_btn.set_tooltip_text(Some("Do Not Disturb (Silence popups)"));
        let dnd_inner = GtkBox::new(Orientation::Horizontal, 6);
        dnd_inner.set_valign(Align::Center);
        let dnd_icon = QsVectorIcon::new(QsIconKind::Bell, 14);
        let dnd_label = Label::new(Some("DND"));
        dnd_label.add_css_class("neon-nc-dnd-lbl");
        dnd_inner.append(dnd_icon.widget());
        dnd_inner.append(&dnd_label);
        dnd_btn.set_child(Some(&dnd_inner));
        {
            let store_c = Arc::clone(&store);
            dnd_btn.connect_clicked(move |_| {
                let next = !store_c.is_do_not_disturb();
                store_c.set_do_not_disturb(next);
            });
        }

        header.append(&date_col);
        header.append(&dnd_btn);
        card.append(&header);

        // =========================================================================
        // Compact Liquid Glass Mini Calendar
        // =========================================================================
        let cal_card = GtkBox::new(Orientation::Vertical, 2);
        cal_card.add_css_class("neon-nc-calendar-card");
        let calendar = Calendar::new();
        calendar.add_css_class("neon-nc-calendar");
        calendar.set_show_heading(true);
        calendar.set_show_day_names(true);
        calendar.set_show_week_numbers(false);
        cal_card.append(&calendar);
        card.append(&cal_card);

        // =========================================================================
        // Notifications Section Header + Scrollable Clickable List / Empty State
        // =========================================================================
        let notif_head = GtkBox::new(Orientation::Horizontal, 7);
        notif_head.add_css_class("neon-nc-section-head");
        notif_head.set_valign(Align::Center);

        let notif_title = Label::new(Some("Notifications"));
        notif_title.add_css_class("neon-nc-section-title");
        notif_title.set_halign(Align::Start);

        let count_pill = Label::new(Some("0"));
        count_pill.add_css_class("neon-nc-count-pill");
        count_pill.set_valign(Align::Center);
        count_pill.set_visible(false);

        let head_spacer = GtkBox::new(Orientation::Horizontal, 0);
        head_spacer.set_hexpand(true);

        let clear_btn = Button::new();
        clear_btn.add_css_class("neon-nc-clear-btn");
        clear_btn.set_valign(Align::Center);
        clear_btn.set_tooltip_text(Some("Clear all notifications"));
        let clear_inner = GtkBox::new(Orientation::Horizontal, 5);
        clear_inner.set_valign(Align::Center);
        let clear_icon = QsVectorIcon::new(QsIconKind::Trash, 12);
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

        notif_head.append(&notif_title);
        notif_head.append(&count_pill);
        notif_head.append(&head_spacer);
        notif_head.append(&clear_btn);
        card.append(&notif_head);

        let list_box = GtkBox::new(Orientation::Vertical, 8);
        list_box.add_css_class("neon-nc-list");
        let scroller = ScrolledWindow::builder()
            .max_content_height(300)
            .propagate_natural_height(true)
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .build();
        scroller.add_css_class("neon-nc-scroller");
        scroller.set_child(Some(&list_box));
        card.append(&scroller);

        let empty_box = GtkBox::new(Orientation::Vertical, 6);
        empty_box.add_css_class("neon-nc-empty");
        empty_box.set_halign(Align::Center);
        empty_box.set_valign(Align::Center);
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

        window.set_child(Some(&card));
        window.set_visible(false);

        let panel = Self {
            backdrop_window,
            window,
            ipc,
            store,
            toast_overlay,
            windows,
            is_open: Rc::new(Cell::new(false)),
            anim_gen: Rc::new(Cell::new(0)),
            motion_enabled: Rc::new(Cell::new(true)),
            speed_scale: Rc::new(Cell::new(1.0)),
            anchor_bottom: Rc::new(Cell::new(false)),
            bottom_margin: Rc::new(Cell::new(82)),
            on_before_open: Rc::new(RefCell::new(None)),
            on_state_listeners: Rc::new(RefCell::new(Vec::new())),
            weekday_label,
            date_label,
            dnd_btn,
            dnd_icon,
            dnd_label,
            count_pill,
            clear_btn,
            calendar,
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

    pub fn add_on_state_change<F: Fn(bool) + 'static>(&self, cb: F) {
        self.on_state_listeners.borrow_mut().push(Box::new(cb));
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
    }

    /// Switches panel anchor between Top-Right (Classic Top Bar) and Bottom-Right (Combined Taskbar).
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

        let (wk_str, md_str) = format_header_date_parts();
        self.weekday_label.set_text(&wk_str);
        self.date_label.set_text(&md_str);
        if let Ok(now) = glib::DateTime::now_local() {
            self.calendar.select_day(&now);
        }

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        self.toast_overlay.set_suppressed(true);
        self.refresh_notifications();

        self.ipc.send(IpcRequest::AnimateOverlay {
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
        self.ipc.send(IpcRequest::AnimateOverlay {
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

    /// Rebuilds the Notification Center list and DND badge from live [`NotificationStore`].
    pub fn refresh_notifications(&self) {
        let dnd = self.store.is_do_not_disturb();
        if dnd {
            self.dnd_btn.add_css_class("active");
            self.dnd_icon.set_kind(QsIconKind::BellOff);
            self.dnd_label.set_text("DND On");
        } else {
            self.dnd_btn.remove_css_class("active");
            self.dnd_icon.set_kind(QsIconKind::Bell);
            self.dnd_label.set_text("DND");
        }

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
        self.count_pill.set_visible(count > 0);
        self.count_pill.set_text(&count.to_string());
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
            *card_slot.borrow_mut() = Some(row_card.clone());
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
        .unwrap_or_else(|| ("TODAY".to_string(), "Calendar".to_string()))
}
