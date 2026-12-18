//! NEON DE Floating App Drawer (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Designed in the modern floating launcher aesthetic shared by **macOS Tahoe / Golden Gate**
//! (floating translucent Liquid Glass Apps overlay hovering above the Dock) and **Google's
//! Android Desktop / Material 3 Expressive** floating App Drawer (tonal rounded sheet hovering
//! above the Pixel Taskbar) — never taking over the screen fullscreen:
//! - Tight-fitting `"neon-overview"` floating panel anchored cleanly above the bottom Dock /
//!   Taskbar so `neon-renderer` applies real-time GPU Gaussian backdrop blur strictly inside its
//!   rounded silhouette while open windows and the live desktop remain visible all around it.
//! - Paired with a transparent `"neon-overview-backdrop"` click-catcher so clicking anywhere
//!   outside or pressing `Esc` dismisses the drawer instantaneously.
//! - Live instant search bar, dynamic XDG category filter pills (`All`, `Internet`, `Productivity`,
//!   `Creativity`, `Development`, `Utilities`, `Games`, `System`), smooth scrollable 5-column app
//!   grid, right-click application context menus, and zero-restart `macOS` ↔ `Android` styling.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, EventControllerKey,
    GestureClick, Grid, Label, Orientation, PolicyType, ScrolledWindow, Separator, gdk, glib,
    prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, DesktopSnapshot, IpcRequest};

use crate::{
    context_menu::ContextMenuOverlay,
    desktop_apps::{
        DesktopApp, compute_apps_dir_signature, discover_applications, load_app_icon,
        register_extra_icon_search_paths,
    },
    ipc_bridge::IpcCommandSender,
    qs_icons::{QsIconKind, QsVectorIcon},
};

const DRAWER_WIDTH: i32 = 688;
const DRAWER_HEIGHT: i32 = 534;
const DRAWER_COLS: usize = 5;
const DEFAULT_BOTTOM_MARGIN: i32 = 86;

type BoolCallback = Rc<RefCell<Option<Box<dyn Fn(bool)>>>>;
type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// High-level category tabs derived from XDG `.desktop` `Categories=` metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppCategory {
    All,
    Internet,
    Productivity,
    Creativity,
    Development,
    Utilities,
    Games,
    System,
}

impl AppCategory {
    const ORDERED: [Self; 8] = [
        Self::All,
        Self::Internet,
        Self::Productivity,
        Self::Creativity,
        Self::Development,
        Self::Utilities,
        Self::Games,
        Self::System,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Internet => "Internet",
            Self::Productivity => "Productivity",
            Self::Creativity => "Creativity",
            Self::Development => "Developer",
            Self::Utilities => "Utilities",
            Self::Games => "Games",
            Self::System => "System",
        }
    }
}

/// Classifies an installed [`DesktopApp`] into one user-friendly floating App Drawer category.
pub fn classify_app_category(app: &DesktopApp) -> AppCategory {
    for raw in &app.categories {
        let cat = raw.trim().to_ascii_lowercase();
        match cat.as_str() {
            "development" | "ide" | "webdevelopment" | "building" | "debugger"
            | "revisioncontrol" | "guidesigner" => return AppCategory::Development,
            "network" | "webbrowser" | "email" | "chat" | "instantmessaging" | "ircclient"
            | "filetransfer" | "p2p" | "telephony" => return AppCategory::Internet,
            "graphics" | "2dgraphics" | "3dgraphics" | "photography" | "vectorgraphics"
            | "rastergraphics" | "audiovideo" | "audio" | "video" | "music"
            | "audiovideoediting" | "player" | "recorder" => return AppCategory::Creativity,
            "office" | "wordprocessor" | "spreadsheet" | "presentation" | "calendar"
            | "finance" | "projectmanagement" | "publishing" => return AppCategory::Productivity,
            "game" | "arcadegame" | "actiongame" | "adventuregame" | "boardgame"
            | "cardgame" | "logicgame" | "roleplaying" | "simulation" | "sportsgame"
            | "strategygame" => return AppCategory::Games,
            "system" | "settings" | "desktopsettings" | "hardwaresettings" | "packagemanager"
            | "monitor" | "security" => return AppCategory::System,
            "utility" | "accessories" | "filemanager" | "terminalemulator" | "archiving"
            | "calculator" | "texteditor" | "clock" => return AppCategory::Utilities,
            _ => {}
        }
    }
    let lower_name = app.name.to_ascii_lowercase();
    if lower_name.contains("terminal")
        || lower_name.contains("kitty")
        || lower_name.contains("alacritty")
        || lower_name.contains("files")
        || lower_name.contains("calculator")
    {
        AppCategory::Utilities
    } else if lower_name.contains("settings") || lower_name.contains("system") {
        AppCategory::System
    } else if lower_name.contains("chrome")
        || lower_name.contains("firefox")
        || lower_name.contains("brave")
        || lower_name.contains("browser")
    {
        AppCategory::Internet
    } else {
        AppCategory::Utilities
    }
}

/// Floating App Drawer (macOS Golden Gate Liquid Glass / Android Material 3 Expressive).
pub struct Overview {
    pub window: ApplicationWindow,
    backdrop_window: ApplicationWindow,
    card: GtkBox,
    search_entry: Entry,
    clear_btn: Button,
    count_lbl: Label,
    cats_row: GtkBox,
    scroller: ScrolledWindow,
    grid_container: GtkBox,
    desired_open: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Cell<bool>,
    speed_scale: Cell<f64>,
    bottom_margin: Cell<i32>,
    suppress_reopen_until: Cell<Option<Instant>>,
    on_layer_elevate: BoolCallback,
    on_bg_hidden: BoolCallback,
    on_apps_refreshed: VoidCallback,
    all_apps: Rc<RefCell<Vec<DesktopApp>>>,
    last_apps_sig: Cell<u64>,
    last_icon_theme: RefCell<String>,
    grid_initialized: Rc<Cell<bool>>,
    active_category: Rc<Cell<AppCategory>>,
    available_categories: Rc<RefCell<Vec<AppCategory>>>,
    context_menu: ContextMenuOverlay,
    ipc: IpcCommandSender,
}

impl Overview {
    pub fn build(
        app: &Application,
        apps: Rc<RefCell<Vec<DesktopApp>>>,
        ipc: IpcCommandSender,
        context_menu: ContextMenuOverlay,
    ) -> Rc<Self> {
        // 1. Transparent click-outside backdrop so clicking anywhere on the desktop closes
        //    the floating App Drawer without dimming or covering open windows.
        let backdrop_window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE App Drawer Backdrop")
            .decorated(false)
            .build();
        backdrop_window.add_css_class("neon-overview-window");
        if gtk4_layer_shell::is_supported() {
            backdrop_window.init_layer_shell();
            backdrop_window.set_namespace(Some("neon-overview-backdrop"));
            backdrop_window.set_layer(Layer::Overlay);
            backdrop_window.set_anchor(Edge::Top, true);
            backdrop_window.set_anchor(Edge::Bottom, true);
            backdrop_window.set_anchor(Edge::Left, true);
            backdrop_window.set_anchor(Edge::Right, true);
            backdrop_window.set_exclusive_zone(-1);
            backdrop_window.set_keyboard_mode(KeyboardMode::None);
        }
        let backdrop_box = GtkBox::new(Orientation::Vertical, 0);
        backdrop_box.add_css_class("neon-overview-backdrop");
        backdrop_box.set_hexpand(true);
        backdrop_box.set_vexpand(true);
        backdrop_window.set_child(Some(&backdrop_box));
        backdrop_window.set_visible(false);

        // 2. Tight-fitting floating App Drawer window anchored above the bottom Dock / Taskbar
        //    (horizontally centered automatically when Left & Right anchors are false).
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE App Drawer")
            .decorated(false)
            .resizable(false)
            .default_width(DRAWER_WIDTH)
            .default_height(DRAWER_HEIGHT)
            .build();
        window.add_css_class("neon-overview-window");
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-overview"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Bottom, true);
            window.set_margin(Edge::Bottom, DEFAULT_BOTTOM_MARGIN);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-appdrawer-card");
        card.add_css_class("ad-closed");
        card.set_size_request(DRAWER_WIDTH, DRAWER_HEIGHT);
        card.set_hexpand(true);
        card.set_vexpand(true);

        // --- Header: Search Pill + App Count ---
        let header = GtkBox::new(Orientation::Horizontal, 10);
        header.add_css_class("neon-appdrawer-header");
        header.set_valign(Align::Center);

        let search_box = GtkBox::new(Orientation::Horizontal, 8);
        search_box.add_css_class("neon-appdrawer-search-box");
        search_box.set_hexpand(true);
        search_box.set_valign(Align::Center);

        let search_icon = QsVectorIcon::new(QsIconKind::Search, 15);
        search_icon.add_css_class("neon-appdrawer-search-icon");
        search_icon.widget().set_valign(Align::Center);

        let search_entry = Entry::new();
        search_entry.add_css_class("neon-appdrawer-search-entry");
        search_entry.set_placeholder_text(Some("Search Apps"));
        search_entry.set_hexpand(true);
        search_entry.set_has_frame(false);

        let clear_btn = Button::new();
        clear_btn.add_css_class("neon-appdrawer-clear-btn");
        clear_btn.set_focus_on_click(false);
        clear_btn.set_valign(Align::Center);
        clear_btn.set_size_request(22, 22);
        clear_btn.set_tooltip_text(Some("Clear search"));
        clear_btn.set_visible(false);
        let clear_ic = QsVectorIcon::new(QsIconKind::Close, 10);
        clear_btn.set_child(Some(clear_ic.widget()));

        search_box.append(search_icon.widget());
        search_box.append(&search_entry);
        search_box.append(&clear_btn);

        let count_lbl = Label::new(Some(""));
        count_lbl.add_css_class("neon-appdrawer-count-pill");
        count_lbl.set_valign(Align::Center);

        header.append(&search_box);
        header.append(&count_lbl);
        card.append(&header);

        // --- Category Filter Pills Row ---
        let cats_scroller = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::External)
            .vscrollbar_policy(PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        cats_scroller.add_css_class("neon-appdrawer-cats-scroller");

        let cats_row = GtkBox::new(Orientation::Horizontal, 6);
        cats_row.add_css_class("neon-appdrawer-cats-row");
        cats_row.set_halign(Align::Start);
        cats_scroller.set_child(Some(&cats_row));
        card.append(&cats_scroller);

        let divider = Separator::new(Orientation::Horizontal);
        divider.add_css_class("neon-appdrawer-divider");
        card.append(&divider);

        // --- Scrollable 5-Column App Grid ---
        let scroller = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .build();
        scroller.add_css_class("neon-appdrawer-scroller");

        let grid_container = GtkBox::new(Orientation::Vertical, 0);
        grid_container.add_css_class("neon-appdrawer-grid-wrap");
        grid_container.set_hexpand(true);
        grid_container.set_vexpand(true);
        grid_container.set_valign(Align::Start);
        scroller.set_child(Some(&grid_container));
        card.append(&scroller);

        window.set_child(Some(&card));

        let overview = Rc::new(Self {
            window,
            backdrop_window,
            card,
            search_entry,
            clear_btn,
            count_lbl,
            cats_row,
            scroller,
            grid_container,
            desired_open: Rc::new(Cell::new(false)),
            is_android: Rc::new(Cell::new(false)),
            anim_gen: Rc::new(Cell::new(0)),
            motion_enabled: Cell::new(true),
            speed_scale: Cell::new(1.0),
            bottom_margin: Cell::new(DEFAULT_BOTTOM_MARGIN),
            suppress_reopen_until: Cell::new(None),
            on_layer_elevate: Rc::new(RefCell::new(None)),
            on_bg_hidden: Rc::new(RefCell::new(None)),
            on_apps_refreshed: Rc::new(RefCell::new(None)),
            all_apps: apps,
            last_apps_sig: Cell::new(compute_apps_dir_signature()),
            last_icon_theme: RefCell::new(String::new()),
            grid_initialized: Rc::new(Cell::new(false)),
            active_category: Rc::new(Cell::new(AppCategory::All)),
            available_categories: Rc::new(RefCell::new(vec![AppCategory::All])),
            context_menu,
            ipc,
        });

        // Clicking anywhere on the transparent backdrop closes the floating App Drawer
        let backdrop_click = GestureClick::new();
        {
            let ov = Rc::clone(&overview);
            backdrop_click.connect_released(move |_, _, _, _| {
                ov.request_close();
            });
        }
        backdrop_box.add_controller(backdrop_click);

        // Clear search button
        {
            let entry = overview.search_entry.clone();
            overview.clear_btn.connect_clicked(move |_| {
                entry.set_text("");
                entry.grab_focus();
            });
        }

        // Keyboard navigation: Esc clears search first then closes; Tab/Shift+Tab cycles categories
        let key_ctrl = EventControllerKey::new();
        {
            let ov = Rc::clone(&overview);
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if key == gdk::Key::Escape {
                    if !ov.search_entry.text().is_empty() {
                        ov.search_entry.set_text("");
                    } else if ov.active_category.get() != AppCategory::All {
                        ov.select_category(AppCategory::All);
                    } else {
                        ov.request_close();
                    }
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Tab || key == gdk::Key::ISO_Left_Tab {
                    let backwards =
                        key == gdk::Key::ISO_Left_Tab || mods.contains(gdk::ModifierType::SHIFT_MASK);
                    ov.cycle_category(if backwards { -1 } else { 1 });
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        overview.window.add_controller(key_ctrl);

        // Enter in search launches first matching app and closes smoothly
        {
            let ov = Rc::clone(&overview);
            overview.search_entry.connect_activate(move |_| {
                let matches = ov.filtered_apps();
                if let Some(first) = matches.first() {
                    first.launch();
                    ov.request_close();
                }
            });
        }

        // Live search filters grid cleanly and resets scroll to top
        {
            let ov = Rc::clone(&overview);
            overview.search_entry.connect_changed(move |entry| {
                ov.clear_btn.set_visible(!entry.text().is_empty());
                ov.scroll_to_top();
                ov.rebuild_grid();
            });
        }

        overview.window.set_visible(false);
        // Defer constructing all ~100 App Drawer icon tiles until shortly after the desktop
        // wallpaper, panel, and dock have painted their first frame; opening the drawer earlier
        // builds the grid synchronously on demand via `ensure_grid_initialized()`.
        {
            let ov_warm = Rc::clone(&overview);
            glib::timeout_add_local_once(Duration::from_millis(160), move || {
                ov_warm.ensure_grid_initialized();
            });
        }
        overview
    }

    fn ensure_grid_initialized(self: &Rc<Self>) {
        if self.grid_initialized.replace(true) {
            return;
        }
        self.rebuild_categories();
        self.rebuild_grid();
    }

    /// Kept for API compatibility with `main.rs`; the floating App Drawer does not obscure the
    /// Top Bar or Dock so chrome backgrounds remain naturally visible.
    pub fn set_chrome_hooks<F, G>(&self, on_layer_elevate: F, on_bg_hidden: G)
    where
        F: Fn(bool) + 'static,
        G: Fn(bool) + 'static,
    {
        *self.on_layer_elevate.borrow_mut() = Some(Box::new(on_layer_elevate));
        *self.on_bg_hidden.borrow_mut() = Some(Box::new(on_bg_hidden));
    }

    /// Switches cleanly between **macOS Golden Gate** floating Liquid Glass and **Android / Google
    /// Material 3 Expressive** floating tonal sheet live with zero restart.
    pub fn set_ui_style(&self, is_android: bool) {
        self.is_android.set(is_android);
        for w in [
            self.window.upcast_ref::<gtk4::Widget>(),
            self.backdrop_window.upcast_ref::<gtk4::Widget>(),
            self.card.upcast_ref::<gtk4::Widget>(),
        ] {
            if is_android {
                w.add_css_class("ui-android");
            } else {
                w.remove_css_class("ui-android");
            }
        }
        self.search_entry.set_placeholder_text(Some(if is_android {
            "Search apps…"
        } else {
            "Search Apps"
        }));
    }

    /// Keeps the floating App Drawer hovering cleanly above the floating Dock or Combined Bottom
    /// Taskbar regardless of dock height or panel mode.
    pub fn set_bottom_clearance(&self, margin_px: i32) {
        let clamped = margin_px.clamp(16, 160);
        if self.bottom_margin.get() == clamped {
            return;
        }
        self.bottom_margin.set(clamped);
        if gtk4_layer_shell::is_supported() {
            self.window.set_margin(Edge::Bottom, clamped);
        }
    }

    /// Registers a callback invoked whenever newly installed/removed `.desktop` entries
    /// trigger an automatic application list refresh.
    pub fn set_on_apps_refreshed<F>(&self, cb: F)
    where
        F: Fn() + 'static,
    {
        *self.on_apps_refreshed.borrow_mut() = Some(Box::new(cb));
    }

    /// Re-scans XDG/Flatpak/Snap application directories if any `.desktop` file was added,
    /// edited, or removed since the last check, and rebuilds the floating App Drawer live.
    pub fn refresh_apps(self: &Rc<Self>) -> bool {
        let sig = compute_apps_dir_signature();
        if sig == self.last_apps_sig.get() {
            return false;
        }
        self.last_apps_sig.set(sig);
        register_extra_icon_search_paths();
        let fresh = discover_applications();
        tracing::info!(
            app_count = fresh.len(),
            "Detected desktop application changes; refreshing App Drawer & Dock"
        );
        *self.all_apps.borrow_mut() = fresh;
        self.grid_initialized.set(true);
        self.rebuild_categories();
        self.rebuild_grid();
        if let Some(cb) = self.on_apps_refreshed.borrow().as_ref() {
            cb();
        }
        true
    }

    pub fn update_appearance(&self, _appearance: &AppearanceInfo) {
        // Real-time frosted glass / M3 tonal colors are handled dynamically by CSS + neon-renderer.
    }

    pub fn request_close(self: &Rc<Self>) {
        self.set_open(false);
        self.ipc.send(IpcRequest::SetOverview { open: false });
    }

    /// Immediately closes the App Drawer with zero delayed timers (used when handing off directly
    /// to Mission Control, Quick Settings, Power Menu, or Screenshot UI) and suppresses stale
    /// `overview_open == true` IPC snapshots briefly until the compositor acknowledges close.
    pub fn set_open_immediate(self: &Rc<Self>, open: bool) {
        if open {
            self.set_open(true);
            return;
        }
        let was_active = self.desired_open.get() || self.window.is_visible();
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.desired_open.set(false);
        self.suppress_reopen_until
            .set(Some(Instant::now() + Duration::from_millis(450)));

        self.card.remove_css_class("ad-open");
        self.card.add_css_class("ad-closed");
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.window.set_visible(false);
        self.backdrop_window.set_visible(false);
        if was_active {
            self.ipc.send(IpcRequest::SetOverview { open: false });
        }
    }

    pub fn set_open(self: &Rc<Self>, open: bool) {
        if self.desired_open.get() == open && self.window.is_visible() == open {
            return;
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.desired_open.set(open);

        if open {
            self.suppress_reopen_until.set(None);
            self.ensure_grid_initialized();
            let _ = self.refresh_apps();

            if !self.search_entry.text().is_empty() {
                self.search_entry.set_text("");
            }
            if self.active_category.get() != AppCategory::All {
                self.active_category.set(AppCategory::All);
                self.rebuild_categories();
                self.rebuild_grid();
            }
            self.scroll_to_top();

            if gtk4_layer_shell::is_supported() {
                self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            }

            // Map transparent backdrop FIRST so the floating App Drawer always stacks above it.
            self.backdrop_window.set_visible(true);
            self.backdrop_window.present();

            self.card.remove_css_class("ad-open");
            self.card.add_css_class("ad-closed");
            self.window.set_visible(true);
            self.window.present();
            self.search_entry.grab_focus();

            let triggered = Rc::new(Cell::new(false));
            let ticks = Rc::new(Cell::new(0u8));
            {
                let gen_cell = Rc::clone(&self.anim_gen);
                let trig = Rc::clone(&triggered);
                let ticks_c = Rc::clone(&ticks);
                self.card.add_tick_callback(move |widget, _| {
                    if gen_cell.get() != epoch || trig.get() {
                        return glib::ControlFlow::Break;
                    }
                    let next = ticks_c.get().saturating_add(1);
                    ticks_c.set(next);
                    if next >= 2 {
                        trig.set(true);
                        widget.remove_css_class("ad-closed");
                        widget.add_css_class("ad-open");
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            }

            let card = self.card.clone();
            let gen_cell = Rc::clone(&self.anim_gen);
            glib::timeout_add_local_once(Duration::from_millis(55), move || {
                if gen_cell.get() == epoch && !triggered.get() {
                    triggered.set(true);
                    card.remove_css_class("ad-closed");
                    card.add_css_class("ad-open");
                }
            });
        } else {
            self.suppress_reopen_until
                .set(Some(Instant::now() + Duration::from_millis(350)));
            self.card.remove_css_class("ad-open");
            self.card.add_css_class("ad-closed");
            self.backdrop_window.set_visible(false);

            if !self.motion_enabled.get() {
                if gtk4_layer_shell::is_supported() {
                    self.window.set_keyboard_mode(KeyboardMode::None);
                }
                self.window.set_visible(false);
                return;
            }

            let speed = self.speed_scale.get().clamp(0.5, 2.5);
            let close_ms = ((190.0 / speed).round() as u64).clamp(80, 420);

            let win = self.window.clone();
            let gen_cell = Rc::clone(&self.anim_gen);
            glib::timeout_add_local_once(Duration::from_millis(close_ms), move || {
                if gen_cell.get() == epoch {
                    if gtk4_layer_shell::is_supported() {
                        win.set_keyboard_mode(KeyboardMode::None);
                    }
                    win.set_visible(false);
                }
            });
        }
    }

    pub fn update(self: &Rc<Self>, snapshot: &DesktopSnapshot) {
        self.motion_enabled.set(
            snapshot.effects.enabled
                && !snapshot.effects.reduced_motion
                && snapshot.effects.overview_animation,
        );
        self.speed_scale
            .set(snapshot.effects.speed_scale.clamp(0.5, 2.5));
        self.update_appearance(&snapshot.appearance);
        let light = snapshot.appearance.theme == "neon_light" || snapshot.appearance.theme == "light";
        let eff_icon_theme = neon_system::portals::resolve_effective_icon_theme(
            snapshot.appearance.icon_theme.as_deref(),
            light,
        );
        if *self.last_icon_theme.borrow() != eff_icon_theme {
            let had_prev = !self.last_icon_theme.borrow().is_empty();
            *self.last_icon_theme.borrow_mut() = eff_icon_theme;
            if had_prev && self.grid_initialized.get() {
                crate::desktop_apps::clear_icon_cache();
                self.rebuild_grid();
            }
        }
        if !snapshot.overview_open {
            self.suppress_reopen_until.set(None);
        }
        if snapshot.overview_open
            && self
                .suppress_reopen_until
                .get()
                .is_some_and(|until| Instant::now() < until)
        {
            return;
        }
        if self.desired_open.get() != snapshot.overview_open {
            self.set_open(snapshot.overview_open);
        }
    }

    fn scroll_to_top(&self) {
        let adj = self.scroller.vadjustment();
        adj.set_value(adj.lower());
    }

    fn select_category(self: &Rc<Self>, cat: AppCategory) {
        if self.active_category.get() == cat {
            return;
        }
        self.active_category.set(cat);
        self.scroll_to_top();
        self.rebuild_categories();
        self.rebuild_grid();
    }

    fn cycle_category(self: &Rc<Self>, delta: isize) {
        let cats = self.available_categories.borrow().clone();
        if cats.len() <= 1 {
            return;
        }
        let cur = self.active_category.get();
        let idx = cats.iter().position(|&c| c == cur).unwrap_or(0) as isize;
        let next_idx = (idx + delta).rem_euclid(cats.len() as isize) as usize;
        self.select_category(cats[next_idx]);
    }

    fn filtered_apps(&self) -> Vec<DesktopApp> {
        let query = self.search_entry.text().to_string();
        let q_trimmed = query.trim();
        let cat = self.active_category.get();
        self.all_apps
            .borrow()
            .iter()
            .filter(|a| {
                if !q_trimmed.is_empty() {
                    // Searching searches across ALL apps even if a category chip was selected
                    // (matching macOS Golden Gate Apps & Google Pixel Launcher behavior).
                    a.matches_query(q_trimmed)
                } else {
                    cat == AppCategory::All || classify_app_category(a) == cat
                }
            })
            .cloned()
            .collect()
    }

    fn rebuild_categories(self: &Rc<Self>) {
        while let Some(child) = self.cats_row.first_child() {
            self.cats_row.remove(&child);
        }

        let apps_guard = self.all_apps.borrow();
        let mut present = Vec::new();
        for cat in AppCategory::ORDERED {
            if cat == AppCategory::All
                || apps_guard.iter().any(|a| classify_app_category(a) == cat)
            {
                present.push(cat);
            }
        }
        drop(apps_guard);

        if !present.contains(&self.active_category.get()) {
            self.active_category.set(AppCategory::All);
        }
        *self.available_categories.borrow_mut() = present.clone();

        let active = self.active_category.get();
        for cat in present {
            let pill = Button::with_label(cat.label());
            pill.add_css_class("neon-appdrawer-cat-btn");
            pill.set_focus_on_click(false);
            if cat == active {
                pill.add_css_class("active");
            }
            let ov = Rc::clone(self);
            pill.connect_clicked(move |_| {
                ov.select_category(cat);
            });
            self.cats_row.append(&pill);
        }
    }

    fn rebuild_grid(self: &Rc<Self>) {
        while let Some(child) = self.grid_container.first_child() {
            self.grid_container.remove(&child);
        }

        let matches = self.filtered_apps();
        let query_text = self.search_entry.text().to_string();
        let trimmed = query_text.trim();
        let count_text = if trimmed.is_empty() {
            format!(
                "{} {}",
                matches.len(),
                if matches.len() == 1 { "app" } else { "apps" }
            )
        } else {
            format!(
                "{} {}",
                matches.len(),
                if matches.len() == 1 { "result" } else { "results" }
            )
        };
        self.count_lbl.set_text(&count_text);

        if matches.is_empty() {
            let empty_box = GtkBox::new(Orientation::Vertical, 10);
            empty_box.add_css_class("neon-appdrawer-empty");
            empty_box.set_halign(Align::Center);
            empty_box.set_valign(Align::Center);
            empty_box.set_vexpand(true);
            empty_box.set_margin_top(96);

            let empty_lbl = Label::new(Some(&if trimmed.is_empty() {
                "No applications in this category".to_string()
            } else {
                format!("No apps matching “{trimmed}”")
            }));
            empty_lbl.add_css_class("neon-appdrawer-empty-lbl");
            empty_box.append(&empty_lbl);

            let reset_btn = Button::with_label(if trimmed.is_empty() {
                "Show all apps"
            } else {
                "Clear search"
            });
            reset_btn.add_css_class("neon-appdrawer-reset-btn");
            reset_btn.set_focus_on_click(false);
            reset_btn.set_halign(Align::Center);
            let ov = Rc::clone(self);
            reset_btn.connect_clicked(move |_| {
                ov.search_entry.set_text("");
                ov.select_category(AppCategory::All);
                ov.search_entry.grab_focus();
            });
            empty_box.append(&reset_btn);
            self.grid_container.append(&empty_box);
            return;
        }

        let apps_grid = Grid::new();
        apps_grid.add_css_class("neon-appdrawer-grid");
        apps_grid.set_column_spacing(8);
        apps_grid.set_row_spacing(6);
        apps_grid.set_column_homogeneous(true);
        apps_grid.set_row_homogeneous(false);
        apps_grid.set_halign(Align::Fill);
        apps_grid.set_valign(Align::Start);
        apps_grid.set_hexpand(true);

        for (idx, app) in matches.iter().enumerate() {
            let col = (idx % DRAWER_COLS) as i32;
            let row = (idx / DRAWER_COLS) as i32;

            let tile = Button::new();
            tile.add_css_class("neon-appdrawer-tile");
            tile.set_focus_on_click(false);
            tile.set_has_tooltip(false);
            tile.set_hexpand(true);

            let vbox = GtkBox::new(Orientation::Vertical, 6);
            vbox.set_halign(Align::Center);
            vbox.set_valign(Align::Center);

            let icon = load_app_icon(app.icon.as_deref(), &app.name, 48);
            icon.add_css_class("neon-appdrawer-tile-icon");
            icon.set_halign(Align::Center);
            icon.set_valign(Align::Center);
            vbox.append(&icon);

            let name_lbl = Label::new(Some(&app.name));
            name_lbl.add_css_class("neon-appdrawer-tile-lbl");
            name_lbl.set_halign(Align::Center);
            name_lbl.set_max_width_chars(13);
            name_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            vbox.append(&name_lbl);

            tile.set_child(Some(&vbox));

            let app_clone = app.clone();
            let ov = Rc::clone(self);
            let win_launch = self.window.clone();
            let tile_launch = tile.clone();
            tile.connect_clicked(move |_| {
                if let Some((ox, oy)) = drawer_screen_origin(&win_launch, ov.bottom_margin.get())
                    && let Some(bounds) = tile_launch.compute_bounds(&win_launch)
                {
                    let cx = ox + (bounds.x() + bounds.width() * 0.5).round() as i32;
                    let cy = oy + (bounds.y() + bounds.height() * 0.5).round() as i32;
                    ov.ipc.send(IpcRequest::SetLaunchOrigin { x: cx, y: cy });
                }
                app_clone.launch();
                ov.request_close();
            });

            // Right-clicking any App Drawer tile opens the unified Application menu.
            let rc = GestureClick::new();
            rc.set_button(3);
            {
                let cm = self.context_menu.clone();
                let app_rc = app.clone();
                let win_c = self.window.clone();
                let tile_c = tile.clone();
                let ov_c = Rc::clone(self);
                rc.connect_pressed(move |gesture, _, lx, ly| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    let (ox, oy) = drawer_screen_origin(&win_c, ov_c.bottom_margin.get())
                        .unwrap_or((420, 220));
                    let (sx, sy) = tile_c
                        .compute_bounds(&win_c)
                        .map(|b| {
                            (
                                ox + (b.x() as f64 + lx).round() as i32,
                                oy + (b.y() as f64 + ly).round() as i32,
                            )
                        })
                        .unwrap_or((ox + lx.round() as i32, oy + ly.round() as i32));
                    cm.open_app_menu(sx, sy, app_rc.clone());
                });
            }
            tile.add_controller(rc);

            apps_grid.attach(&tile, col, row, 1, 1);
        }

        // Pad empty columns in Row 0 so sparse category/search views keep exact 5-column symmetry.
        if matches.len() < DRAWER_COLS {
            for empty_col in matches.len()..DRAWER_COLS {
                let spacer = GtkBox::new(Orientation::Vertical, 0);
                spacer.set_hexpand(true);
                spacer.set_size_request(116, 1);
                spacer.set_can_target(false);
                apps_grid.attach(&spacer, empty_col as i32, 0, 1, 1);
            }
        }

        self.grid_container.append(&apps_grid);
    }
}

/// Computes the approximate top-left screen coordinates of the bottom-centered floating App Drawer
/// for launch-origin spring zoom and right-click context menu placement.
fn drawer_screen_origin(window: &ApplicationWindow, bottom_margin: i32) -> Option<(i32, i32)> {
    let display = gdk::Display::default()?;
    let monitor = display
        .monitors()
        .item(0)
        .and_then(|obj| obj.downcast::<gdk::Monitor>().ok())?;
    let geo = monitor.geometry();
    let w = window.width().max(DRAWER_WIDTH);
    let h = window.height().max(DRAWER_HEIGHT);
    let x = geo.x() + ((geo.width() - w) / 2).max(0);
    let y = geo.y() + (geo.height() - h - bottom_margin).max(32);
    Some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app(name: &str, categories: &[&str]) -> DesktopApp {
        DesktopApp {
            id: name.to_ascii_lowercase(),
            name: name.to_string(),
            generic_name: None,
            comment: None,
            exec_program: name.to_ascii_lowercase(),
            exec_args: Vec::new(),
            working_dir: None,
            icon: None,
            startup_wm_class: None,
            categories: categories.iter().map(|s| (*s).to_string()).collect(),
            mime_types: Vec::new(),
            actions: Vec::new(),
            desktop_file: None,
            terminal: false,
        }
    }

    #[test]
    fn classifies_xdg_categories_for_floating_app_drawer() {
        assert_eq!(
            classify_app_category(&sample_app("Google Chrome", &["Network", "WebBrowser"])),
            AppCategory::Internet
        );
        assert_eq!(
            classify_app_category(&sample_app("VS Code", &["Development", "IDE"])),
            AppCategory::Development
        );
        assert_eq!(
            classify_app_category(&sample_app("DaVinci Resolve", &["AudioVideo", "Video"])),
            AppCategory::Creativity
        );
        assert_eq!(
            classify_app_category(&sample_app("LibreOffice Writer", &["Office", "WordProcessor"])),
            AppCategory::Productivity
        );
        assert_eq!(
            classify_app_category(&sample_app("NEON Settings", &["Settings", "System"])),
            AppCategory::System
        );
        assert_eq!(
            classify_app_category(&sample_app("Alacritty", &["System", "TerminalEmulator"])),
            AppCategory::System
        );
        assert_eq!(
            classify_app_category(&sample_app("Files", &["Utility", "FileManager"])),
            AppCategory::Utilities
        );
    }

    #[test]
    fn floating_app_drawer_css_defines_both_macos_and_android_styles() {
        let mut mac = AppearanceInfo::default();
        mac.ui_style = "macos".to_string();
        let mac_css = crate::style::build_shell_css(&mac, &neon_ipc::EffectsInfo::default());
        assert!(mac_css.contains(".neon-appdrawer-card"));
        assert!(mac_css.contains("button.neon-appdrawer-tile"));
        assert!(mac_css.contains("button.neon-appdrawer-cat-btn"));

        let mut andr = AppearanceInfo::default();
        andr.ui_style = "android".to_string();
        let andr_css = crate::style::build_shell_css(&andr, &neon_ipc::EffectsInfo::default());
        assert!(andr_css.contains(".neon-appdrawer-card.ui-android"));
        assert!(andr_css.contains(".ui-android button.neon-appdrawer-cat-btn"));
    }
}
