//! NEON DE Dedicated Liquid Glass Notification Center (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Opens cleanly when clicking the Top Bar or Combined Bottom Taskbar Clock/Date button:
//! - Rock-solid fixed outer geometry (`348 × 610`) so clicking any button (DND, month arrows,
//!   calendar days, dismiss, or Clear All) never grows, shrinks, or shifts the panel
//! - Header: Current formatted date + fixed-width supersampled **Do Not Disturb** pill
//! - Custom anti-aliased Liquid Glass **Mini Calendar** (4× supersampled Lucide chevrons,
//!   fixed 7×6 grid of true 1:1 `30×30` circular day buttons, click month title to jump to today)
//! - Scrollable list of **clickable notification cards** with crisp app icons, relative
//!   timestamps, theme-matched Freedesktop action buttons, and instant dismiss (`×`)

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, EventControllerKey,
    EventControllerScroll, EventControllerScrollFlags, GestureClick, GestureDrag, Grid, Label,
    Orientation, Overflow, PolicyType, ScrolledWindow, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, EffectsInfo, IpcRequest, WindowInfo};
use neon_system::notifications::NotificationStore;

use crate::{
    ipc_bridge::IpcCommandSender,
    notifications::{
        NotificationCardVariant, NotificationOverlay, activate_notification,
        build_notification_card,
    },
    qs_icons::{QsIconKind, QsVectorIcon},
};

const NC_WIDTH: i32 = 356;
const NC_HEIGHT: i32 = 648;
const CALENDAR_CELLS: usize = 42;

type StateChangeListeners = Rc<RefCell<Vec<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CalendarDate {
    year: i32,
    month: u32,
    day: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CalendarCellData {
    date: CalendarDate,
    in_view_month: bool,
}

#[derive(Clone)]
struct MiniCalendarWidget {
    card: GtkBox,
    prev_icon: QsVectorIcon,
    next_icon: QsVectorIcon,
    month_label: Label,
    cells: Vec<(Button, Label)>,
    cell_dates: Rc<RefCell<[CalendarCellData; CALENDAR_CELLS]>>,
    view_ym: Rc<Cell<(i32, u32)>>,
    selected: Rc<Cell<CalendarDate>>,
    today: Rc<Cell<CalendarDate>>,
}

impl MiniCalendarWidget {
    fn build() -> Self {
        let today_date = current_local_date();
        let initial_cells = build_calendar_cells(today_date.year, today_date.month);

        let card = GtkBox::new(Orientation::Vertical, 4);
        card.add_css_class("neon-nc-calendar-card");
        card.set_vexpand(false);
        card.set_valign(Align::Start);

        // Header row: [ < ]  [ November 2026 ]  [ > ]
        let header = GtkBox::new(Orientation::Horizontal, 4);
        header.add_css_class("neon-nc-cal-header");
        header.set_valign(Align::Center);
        header.set_vexpand(false);
        header.set_size_request(-1, 28);

        let prev_btn = Button::new();
        prev_btn.set_focus_on_click(false);
        prev_btn.add_css_class("neon-nc-cal-nav-btn");
        prev_btn.set_size_request(28, 28);
        prev_btn.set_hexpand(false);
        prev_btn.set_vexpand(false);
        prev_btn.set_halign(Align::Start);
        prev_btn.set_valign(Align::Center);
        prev_btn.set_tooltip_text(Some("Previous month"));
        let prev_icon = QsVectorIcon::new(QsIconKind::ChevronLeft, 14);
        prev_btn.set_child(Some(prev_icon.widget()));

        let month_btn = Button::new();
        month_btn.set_focus_on_click(false);
        month_btn.add_css_class("neon-nc-cal-month-btn");
        month_btn.set_hexpand(true);
        month_btn.set_vexpand(false);
        month_btn.set_halign(Align::Center);
        month_btn.set_valign(Align::Center);
        month_btn.set_tooltip_text(Some("Jump to today"));
        let month_label = Label::new(Some(&format_month_year(today_date.year, today_date.month)));
        month_label.add_css_class("neon-nc-cal-month-lbl");
        month_btn.set_child(Some(&month_label));

        let next_btn = Button::new();
        next_btn.set_focus_on_click(false);
        next_btn.add_css_class("neon-nc-cal-nav-btn");
        next_btn.set_size_request(28, 28);
        next_btn.set_hexpand(false);
        next_btn.set_vexpand(false);
        next_btn.set_halign(Align::End);
        next_btn.set_valign(Align::Center);
        next_btn.set_tooltip_text(Some("Next month"));
        let next_icon = QsVectorIcon::new(QsIconKind::ChevronRight, 14);
        next_btn.set_child(Some(next_icon.widget()));

        header.append(&prev_btn);
        header.append(&month_btn);
        header.append(&next_btn);
        card.append(&header);

        // Fixed 7-column homogeneous weekday row
        let weekdays_row = GtkBox::new(Orientation::Horizontal, 2);
        weekdays_row.set_homogeneous(true);
        weekdays_row.add_css_class("neon-nc-cal-weekdays");
        weekdays_row.set_size_request(-1, 18);
        for name in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] {
            let lbl = Label::new(Some(name));
            lbl.add_css_class("neon-nc-cal-day-name");
            lbl.set_halign(Align::Center);
            lbl.set_valign(Align::Center);
            weekdays_row.append(&lbl);
        }
        card.append(&weekdays_row);

        // Fixed 6×7 homogeneous grid of 42 true 1:1 30×30 circular day buttons
        let grid = Grid::new();
        grid.add_css_class("neon-nc-cal-grid");
        grid.set_column_homogeneous(true);
        grid.set_row_homogeneous(true);
        grid.set_column_spacing(2);
        grid.set_row_spacing(2);

        let mut cells = Vec::with_capacity(CALENDAR_CELLS);
        for idx in 0..CALENDAR_CELLS {
            let btn = Button::new();
            btn.set_focus_on_click(false);
            btn.add_css_class("neon-nc-cal-day");
            btn.set_size_request(30, 30);
            btn.set_hexpand(false);
            btn.set_vexpand(false);
            btn.set_halign(Align::Center);
            btn.set_valign(Align::Center);
            let lbl = Label::new(Some("1"));
            lbl.add_css_class("neon-nc-cal-day-lbl");
            lbl.set_halign(Align::Center);
            lbl.set_valign(Align::Center);
            btn.set_child(Some(&lbl));
            let col = (idx % 7) as i32;
            let row = (idx / 7) as i32;
            grid.attach(&btn, col, row, 1, 1);
            cells.push((btn, lbl));
        }
        card.append(&grid);

        let cal = Self {
            card,
            prev_icon,
            next_icon,
            month_label,
            cells,
            cell_dates: Rc::new(RefCell::new(initial_cells)),
            view_ym: Rc::new(Cell::new((today_date.year, today_date.month))),
            selected: Rc::new(Cell::new(today_date)),
            today: Rc::new(Cell::new(today_date)),
        };

        {
            let c = cal.clone();
            prev_btn.connect_clicked(move |_| c.step_month(-1));
        }
        {
            let c = cal.clone();
            next_btn.connect_clicked(move |_| c.step_month(1));
        }
        {
            let c = cal.clone();
            month_btn.connect_clicked(move |_| c.reset_to_today());
        }
        for (idx, (btn, _)) in cal.cells.iter().enumerate() {
            let c = cal.clone();
            btn.connect_clicked(move |_| {
                let cell = c.cell_dates.borrow()[idx];
                c.selected.set(cell.date);
                c.view_ym.set((cell.date.year, cell.date.month));
                c.render();
            });
        }

        // Scroll wheel over calendar steps months smoothly without changing layout geometry.
        {
            let scroll = EventControllerScroll::new(
                EventControllerScrollFlags::VERTICAL | EventControllerScrollFlags::DISCRETE,
            );
            let c = cal.clone();
            scroll.connect_scroll(move |_, _, dy| {
                if dy > 0.1 {
                    c.step_month(1);
                    glib::Propagation::Stop
                } else if dy < -0.1 {
                    c.step_month(-1);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            cal.card.add_controller(scroll);
        }

        cal.render();
        cal
    }

    fn step_month(&self, delta: i32) {
        let (y, m) = self.view_ym.get();
        let (ny, nm) = shift_month(y, m, delta);
        self.view_ym.set((ny, nm));
        self.render();
    }

    fn reset_to_today(&self) {
        let now = current_local_date();
        self.today.set(now);
        self.selected.set(now);
        self.view_ym.set((now.year, now.month));
        self.render();
    }

    fn queue_icon_redraw(&self) {
        self.prev_icon.widget().queue_draw();
        self.next_icon.widget().queue_draw();
    }

    fn render(&self) {
        let (vy, vm) = self.view_ym.get();
        let today = self.today.get();
        let selected = self.selected.get();
        self.month_label.set_text(&format_month_year(vy, vm));

        let next_cells = build_calendar_cells(vy, vm);
        *self.cell_dates.borrow_mut() = next_cells;

        for (idx, cell) in next_cells.iter().enumerate() {
            let (ref btn, ref lbl) = self.cells[idx];
            lbl.set_text(&cell.date.day.to_string());

            if cell.in_view_month {
                btn.remove_css_class("other-month");
            } else {
                btn.add_css_class("other-month");
            }

            if cell.date == today {
                btn.add_css_class("today");
            } else {
                btn.remove_css_class("today");
            }

            if cell.date == selected {
                btn.add_css_class("selected");
            } else {
                btn.remove_css_class("selected");
            }
        }
    }
}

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
    on_state_listeners: StateChangeListeners,
    weekday_label: Label,
    date_label: Label,
    dnd_btn: Button,
    dnd_icon: QsVectorIcon,
    dnd_label: Label,
    count_pill: Label,
    clear_btn: Button,
    clear_lbl: Label,
    clear_icon: QsVectorIcon,
    empty_icon: QsVectorIcon,
    empty_title: Label,
    empty_sub: Label,
    calendar: MiniCalendarWidget,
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
            .default_height(NC_HEIGHT)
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

        // Fixed-size outer Liquid Glass card with clean rounded overflow clipping so clicking
        // any control inside the panel never resizes the layer-shell surface.
        let card = GtkBox::new(Orientation::Vertical, 10);
        card.add_css_class("neon-nc-panel-card");
        card.set_size_request(NC_WIDTH, NC_HEIGHT);
        card.set_overflow(Overflow::Hidden);

        // =========================================================================
        // Header: Editorial Weekday + Date Title + Fixed-Width Vector DND Pill
        // =========================================================================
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

        let dnd_btn = Button::new();
        dnd_btn.set_focus_on_click(false);
        dnd_btn.add_css_class("neon-nc-dnd-btn");
        dnd_btn.set_valign(Align::Center);
        dnd_btn.set_size_request(82, 28);
        dnd_btn.set_tooltip_text(Some("Do Not Disturb (Silence popups)"));
        let dnd_inner = GtkBox::new(Orientation::Horizontal, 6);
        dnd_inner.set_halign(Align::Center);
        dnd_inner.set_valign(Align::Center);
        let dnd_icon = QsVectorIcon::new(QsIconKind::Bell, 15);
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
        // Custom Anti-Aliased Liquid Glass Mini Calendar (Fixed 7×6 Grid)
        // =========================================================================
        let calendar = MiniCalendarWidget::build();
        card.append(&calendar.card);

        // =========================================================================
        // Notifications Section Header (Fixed Height) + Fixed-Flex Scrollable List
        // =========================================================================
        let notif_head = GtkBox::new(Orientation::Horizontal, 7);
        notif_head.add_css_class("neon-nc-section-head");
        notif_head.set_valign(Align::Center);
        notif_head.set_size_request(-1, 28);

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
        clear_btn.set_focus_on_click(false);
        clear_btn.add_css_class("neon-nc-clear-btn");
        clear_btn.set_valign(Align::Center);
        clear_btn.set_size_request(-1, 26);
        clear_btn.set_tooltip_text(Some("Clear all notifications"));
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

        notif_head.append(&notif_title);
        notif_head.append(&count_pill);
        notif_head.append(&head_spacer);
        notif_head.append(&clear_btn);
        card.append(&notif_head);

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
            on_state_listeners: Rc::new(RefCell::new(Vec::new())),
            weekday_label,
            date_label,
            dnd_btn,
            dnd_icon,
            dnd_label,
            count_pill,
            clear_btn,
            clear_lbl,
            clear_icon,
            empty_icon,
            empty_title,
            empty_sub,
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
        self.dnd_icon.widget().queue_draw();
        self.clear_icon.widget().queue_draw();
        self.empty_icon.widget().queue_draw();
        self.calendar.queue_icon_redraw();
        self.refresh_notifications();
        self.window.queue_draw();
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
    }

    /// Switches live between macOS Liquid Glass Notification Center (`is_android == false`)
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
        self.dnd_icon.widget().queue_draw();
        self.clear_icon.widget().queue_draw();
        self.empty_icon.widget().queue_draw();
        self.calendar.queue_icon_redraw();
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
        self.calendar.reset_to_today();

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
        let is_android = self.is_android.get();
        if dnd {
            self.dnd_btn.add_css_class("active");
            self.dnd_icon.set_kind(QsIconKind::BellOff);
            self.dnd_label
                .set_text(if is_android { "DND on" } else { "DND On" });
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
        .unwrap_or_else(|| ("TODAY".to_string(), "Calendar".to_string()))
}

fn current_local_date() -> CalendarDate {
    glib::DateTime::now_local()
        .ok()
        .map(|dt| CalendarDate {
            year: dt.year(),
            month: dt.month().clamp(1, 12) as u32,
            day: dt.day_of_month().clamp(1, 31) as u32,
        })
        .unwrap_or(CalendarDate {
            year: 2026,
            month: 1,
            day: 1,
        })
}

fn format_month_year(year: i32, month: u32) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let name = MONTHS[(month.clamp(1, 12) - 1) as usize];
    format!("{name} {year}")
}

fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month.clamp(1, 12) as i32 - 1) + delta;
    let ny = total.div_euclid(12).clamp(1970, 2999);
    let nm = (total.rem_euclid(12) + 1) as u32;
    (ny, nm)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Returns Sunday = 0 .. Saturday = 6 for any Gregorian calendar date (Sakamoto's algorithm).
fn weekday_sun0(year: i32, month: u32, day: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let m = month.clamp(1, 12);
    let y = if m < 3 { year - 1 } else { year };
    ((y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + day as i32).rem_euclid(7)) as u32
}

/// Builds a fixed 42-cell (6×7) Sunday-first calendar grid for `(view_year, view_month)`.
fn build_calendar_cells(view_year: i32, view_month: u32) -> [CalendarCellData; CALENDAR_CELLS] {
    let mut out = [CalendarCellData {
        date: CalendarDate {
            year: view_year,
            month: view_month,
            day: 1,
        },
        in_view_month: true,
    }; CALENDAR_CELLS];

    let lead = weekday_sun0(view_year, view_month, 1) as usize;
    let (prev_y, prev_m) = shift_month(view_year, view_month, -1);
    let prev_days = days_in_month(prev_y, prev_m);
    let cur_days = days_in_month(view_year, view_month);
    let (next_y, next_m) = shift_month(view_year, view_month, 1);

    for (idx, slot) in out.iter_mut().enumerate() {
        if idx < lead {
            let day = prev_days - (lead - 1 - idx) as u32;
            *slot = CalendarCellData {
                date: CalendarDate {
                    year: prev_y,
                    month: prev_m,
                    day,
                },
                in_view_month: false,
            };
        } else if idx < lead + cur_days as usize {
            let day = (idx - lead + 1) as u32;
            *slot = CalendarCellData {
                date: CalendarDate {
                    year: view_year,
                    month: view_month,
                    day,
                },
                in_view_month: true,
            };
        } else {
            let day = (idx - lead - cur_days as usize + 1) as u32;
            *slot = CalendarCellData {
                date: CalendarDate {
                    year: next_y,
                    month: next_m,
                    day,
                },
                in_view_month: false,
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_grid_is_always_42_cells_and_handles_leap_years_and_rollovers() {
        // 2026-11-01 is Sunday, 2026-11-30 is Monday
        assert_eq!(weekday_sun0(2026, 11, 1), 0);
        assert_eq!(weekday_sun0(2026, 11, 30), 1);

        // Leap year February 2024 has 29 days, 2024-02-29 is Thursday (4)
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(weekday_sun0(2024, 2, 29), 4);

        // Month shifting wraps cleanly across year boundaries
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));

        // 42-cell grid for November 2026 starts on Nov 1 (Sun) and fills Dec 1..12
        let nov = build_calendar_cells(2026, 11);
        assert_eq!(nov[0].date, CalendarDate { year: 2026, month: 11, day: 1 });
        assert!(nov[0].in_view_month);
        assert_eq!(nov[29].date, CalendarDate { year: 2026, month: 11, day: 30 });
        assert!(nov[29].in_view_month);
        assert_eq!(nov[30].date, CalendarDate { year: 2026, month: 12, day: 1 });
        assert!(!nov[30].in_view_month);
        assert_eq!(nov[41].date, CalendarDate { year: 2026, month: 12, day: 12 });

        // Grid for December 2026 starts with leading Nov 29 (Sun), Nov 30 (Mon), then Dec 1 (Tue)
        let dec = build_calendar_cells(2026, 12);
        assert_eq!(dec[0].date, CalendarDate { year: 2026, month: 11, day: 29 });
        assert!(!dec[0].in_view_month);
        assert_eq!(dec[2].date, CalendarDate { year: 2026, month: 12, day: 1 });
        assert!(dec[2].in_view_month);
    }
}
