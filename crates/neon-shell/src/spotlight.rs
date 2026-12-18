//! NEON DE Authentic macOS Tahoe Spotlight Search Overlay (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Features:
//! - Floating Liquid Glass centered Spotlight modal with two-pane split layout:
//!   grouped fuzzy search results on the left + live Quick Look preview pane on the right
//!   (live image thumbnails, code/text previews, folder contents, giant calculator display,
//!   app quick actions, window switcher metadata, settings badges, and clipboard snippets).
//! - Category filter pills (`All`, `Apps`, `Files`, `Windows`, `Settings`, `Commands`, `Clipboard`)
//!   switchable via click or `Tab` / `Shift+Tab`.
//! - Full keyboard workflow (`↑`/`↓`, `Enter`, `Ctrl+Enter` reveal in Files, `Ctrl+C` copy, `Esc`).
//! - Same-UID Unix control socket (`$XDG_RUNTIME_DIR/neon-de/spotlight.sock`) so CLI (`neon-spotlight`),
//!   MCP (`toggle_shell_ui("spotlight")`), Top Bar, Combined Taskbar, and compositor hotkeys all toggle
//!   Spotlight instantaneously.

use std::{
    cell::{Cell, RefCell},
    f64::consts::PI,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DrawingArea, Entry,
    EventControllerKey, GestureClick, Image, Label, Orientation, PolicyType, ScrolledWindow,
    Separator, cairo, gdk, glib, pango, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{
    AppearanceInfo, DesktopSnapshot, EffectsInfo, IpcRequest, WindowInfo, WorkspaceInfo,
    bind_ipc_listener, current_uid, verify_peer_credentials,
};
use neon_system::{
    SystemAction, SystemActionSender, SystemSnapshot,
    clipboard::{ClipboardStore, write_wayland_clipboard_text},
};
use tracing::warn;

use crate::{
    desktop_apps::{DesktopApp, load_app_icon, resolve_window_desktop_app},
    file_ops::{copy_text_to_clipboard, open_path, open_terminal_in},
    ipc_bridge::IpcCommandSender,
    spotlight_engine::{
        FileIndex, ResultKind, SpotlightCommand, SpotlightFilter, SpotlightResult,
        run_spotlight_query, shorten_home_path,
    },
};

type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;
type BoolCallback = Rc<RefCell<Option<Box<dyn Fn(bool)>>>>;
type RecordCallback = Rc<RefCell<Option<Box<dyn Fn(bool)>>>>;

/// Control commands received via `$XDG_RUNTIME_DIR/neon-de/spotlight.sock`.
#[derive(Debug, Clone)]
pub enum SpotlightControlCmd {
    Toggle,
    Open,
    Close,
    OpenWithQuery(String),
}

/// Returns the per-session same-UID Unix socket path for controlling NEON Spotlight.
pub fn spotlight_control_socket_path() -> PathBuf {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", current_uid())));
    runtime_dir.join("neon-de").join("spotlight.sock")
}

/// Sends a control command (e.g. `"toggle"`, `"open"`, `"close"`, `"query:<text>"`) to the live
/// `neon-shell` Spotlight instance via its same-UID control socket.
pub fn send_spotlight_control(cmd: &str) -> Result<(), String> {
    let path = spotlight_control_socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| format!("Could not connect to Spotlight socket {}: {e}", path.display()))?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    writeln!(stream, "{cmd}")
        .map_err(|e| format!("Failed writing Spotlight command: {e}"))?;
    let _ = stream.flush();
    Ok(())
}

/// Starts a background listener thread on `$XDG_RUNTIME_DIR/neon-de/spotlight.sock`.
pub fn start_spotlight_control_listener() -> Receiver<SpotlightControlCmd> {
    let (tx, rx) = mpsc::channel();
    let sock_path = spotlight_control_socket_path();
    thread::spawn(move || {
        let listener = match bind_ipc_listener(&sock_path) {
            Ok(l) => l,
            Err(err) => {
                warn!(%err, path = %sock_path.display(), "Could not bind Spotlight control socket");
                return;
            }
        };
        let _ = listener.set_nonblocking(false);
        for incoming in listener.incoming() {
            let Ok(stream) = incoming else { continue };
            if verify_peer_credentials(&stream).is_err() {
                continue;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let cmd_str = line.trim();
                let parsed = if cmd_str.eq_ignore_ascii_case("toggle") || cmd_str.is_empty() {
                    Some(SpotlightControlCmd::Toggle)
                } else if cmd_str.eq_ignore_ascii_case("open") {
                    Some(SpotlightControlCmd::Open)
                } else if cmd_str.eq_ignore_ascii_case("close") {
                    Some(SpotlightControlCmd::Close)
                } else if let Some(q) = cmd_str.strip_prefix("query:") {
                    Some(SpotlightControlCmd::OpenWithQuery(q.trim().to_string()))
                } else {
                    None
                };
                if let Some(cmd) = parsed
                    && tx.send(cmd).is_err()
                {
                    break;
                }
            }
        }
    });
    rx
}

/// Draws a crisp macOS-style Spotlight magnifying glass icon for the Top Bar & Combined Taskbar.
pub fn draw_spotlight_menubar_icon(
    cr: &cairo::Context,
    w: i32,
    h: i32,
    light_theme: bool,
    drawer_bg_hidden: bool,
) {
    let (r, g, b, a) = if light_theme && !drawer_bg_hidden {
        (0.11, 0.11, 0.13, 0.90)
    } else {
        (1.0, 1.0, 1.0, 0.92)
    };
    let cx = (w as f64) * 0.45;
    let cy = (h as f64) * 0.44;
    let rad = (w.min(h) as f64) * 0.27;

    cr.set_source_rgba(r, g, b, a);
    cr.set_line_width(1.65);
    cr.set_line_cap(cairo::LineCap::Round);

    cr.arc(cx, cy, rad, 0.0, 2.0 * PI);
    let _ = cr.stroke();

    let angle = PI * 0.25;
    let x1 = cx + (rad + 0.5) * angle.cos();
    let y1 = cy + (rad + 0.5) * angle.sin();
    let x2 = cx + (rad + 4.2) * angle.cos();
    let y2 = cy + (rad + 4.2) * angle.sin();
    cr.move_to(x1, y1);
    cr.line_to(x2, y2);
    let _ = cr.stroke();
}

/// Draws the larger crisp Spotlight magnifying glass inside the Spotlight search input header.
fn draw_spotlight_search_glyph(cr: &cairo::Context, w: i32, h: i32, light_theme: bool) {
    let (r, g, b, a) = if light_theme {
        (0.24, 0.24, 0.28, 0.78)
    } else {
        (0.95, 0.96, 1.0, 0.82)
    };
    let cx = (w as f64) * 0.44;
    let cy = (h as f64) * 0.44;
    let rad = (w.min(h) as f64) * 0.29;

    cr.set_source_rgba(r, g, b, a);
    cr.set_line_width(2.2);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.arc(cx, cy, rad, 0.0, 2.0 * PI);
    let _ = cr.stroke();

    let angle = PI * 0.25;
    let x1 = cx + (rad + 0.6) * angle.cos();
    let y1 = cy + (rad + 0.6) * angle.sin();
    let x2 = cx + (rad + 5.8) * angle.cos();
    let y2 = cy + (rad + 5.8) * angle.sin();
    cr.move_to(x1, y1);
    cr.line_to(x2, y2);
    let _ = cr.stroke();
}

struct SpotlightCallbacks {
    on_before_open: VoidCallback,
    on_state_changes: Rc<RefCell<Vec<BoolCallback>>>,
    on_open_qs: VoidCallback,
    on_open_nc: VoidCallback,
    on_open_ws: VoidCallback,
    on_open_power: VoidCallback,
    on_open_screenshot: RecordCallback,
}

/// Live NEON DE minimal macOS Spotlight overlay controller.
#[derive(Clone)]
pub struct SpotlightOverlay {
    window: ApplicationWindow,
    card: GtkBox,
    search_entry: Entry,
    search_glyph: DrawingArea,
    clear_btn: Button,
    top_sep: Separator,
    filter_row: GtkBox,
    filter_buttons: Rc<RefCell<Vec<(SpotlightFilter, Button)>>>,
    results_box: GtkBox,
    results_scroll: ScrolledWindow,
    bottom_sep: Separator,
    footer: GtkBox,
    hints_label: Label,
    footer_toast: Label,
    active_filter: Rc<Cell<SpotlightFilter>>,
    browse_empty: Rc<Cell<bool>>,
    results: Rc<RefCell<Vec<SpotlightResult>>>,
    row_widgets: Rc<RefCell<Vec<Button>>>,
    selected_idx: Rc<Cell<usize>>,
    is_open: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    is_light_theme: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    shared_apps: Rc<RefCell<Vec<DesktopApp>>>,
    latest_windows: Rc<RefCell<Vec<WindowInfo>>>,
    latest_workspaces: Rc<RefCell<Vec<WorkspaceInfo>>>,
    latest_sys: Rc<RefCell<SystemSnapshot>>,
    clipboard_store: Arc<ClipboardStore>,
    file_index: FileIndex,
    ipc: IpcCommandSender,
    sys_tx: SystemActionSender,
    callbacks: Rc<SpotlightCallbacks>,
}

impl SpotlightOverlay {
    pub fn build(
        app: &Application,
        shared_apps: Rc<RefCell<Vec<DesktopApp>>>,
        latest_windows: Rc<RefCell<Vec<WindowInfo>>>,
        clipboard_store: Arc<ClipboardStore>,
        ipc: IpcCommandSender,
        sys_tx: SystemActionSender,
    ) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON Spotlight")
            .decorated(false)
            .build();
        window.add_css_class("neon-spotlight-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-spotlight"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let is_open = Rc::new(Cell::new(false));
        let is_light_theme = Rc::new(Cell::new(false));
        let anim_gen = Rc::new(Cell::new(0u64));
        let motion_enabled = Rc::new(Cell::new(true));
        let speed_scale = Rc::new(Cell::new(1.0));
        let active_filter = Rc::new(Cell::new(SpotlightFilter::All));
        let browse_empty = Rc::new(Cell::new(false));
        let results: Rc<RefCell<Vec<SpotlightResult>>> = Rc::new(RefCell::new(Vec::new()));
        let row_widgets: Rc<RefCell<Vec<Button>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_idx = Rc::new(Cell::new(0usize));
        let latest_workspaces: Rc<RefCell<Vec<WorkspaceInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let latest_sys: Rc<RefCell<SystemSnapshot>> =
            Rc::new(RefCell::new(SystemSnapshot::default()));
        let file_index = FileIndex::new_and_start();

        let callbacks = Rc::new(SpotlightCallbacks {
            on_before_open: Rc::new(RefCell::new(None)),
            on_state_changes: Rc::new(RefCell::new(Vec::new())),
            on_open_qs: Rc::new(RefCell::new(None)),
            on_open_nc: Rc::new(RefCell::new(None)),
            on_open_ws: Rc::new(RefCell::new(None)),
            on_open_power: Rc::new(RefCell::new(None)),
            on_open_screenshot: Rc::new(RefCell::new(None)),
        });

        let backdrop = GtkBox::new(Orientation::Vertical, 0);
        backdrop.add_css_class("neon-spotlight-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);
        backdrop.set_halign(Align::Fill);
        backdrop.set_valign(Align::Fill);

        // Minimal centered search surface: compact bar when empty, expands smoothly on query/browse
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-spotlight-card");
        card.add_css_class("sl-closed");
        card.set_size_request(580, -1);
        card.set_halign(Align::Center);
        card.set_valign(Align::Start);
        card.set_margin_top(156);

        // 1. Minimal Search Header Row
        let header_row = GtkBox::new(Orientation::Horizontal, 12);
        header_row.add_css_class("neon-spotlight-header");
        header_row.set_valign(Align::Center);

        let search_glyph = DrawingArea::new();
        search_glyph.set_content_width(20);
        search_glyph.set_content_height(20);
        search_glyph.set_valign(Align::Center);
        {
            let light_flag = Rc::clone(&is_light_theme);
            search_glyph.set_draw_func(move |_, cr, w, h| {
                draw_spotlight_search_glyph(cr, w, h, light_flag.get());
            });
        }

        let search_entry = Entry::new();
        search_entry.add_css_class("neon-spotlight-entry");
        search_entry.set_placeholder_text(Some("Spotlight Search"));
        search_entry.set_hexpand(true);
        search_entry.set_has_frame(false);

        let clear_btn = Button::from_icon_name("edit-clear-symbolic");
        clear_btn.add_css_class("neon-spotlight-clear-btn");
        clear_btn.set_valign(Align::Center);
        clear_btn.set_focusable(false);
        clear_btn.set_tooltip_text(Some("Clear"));
        clear_btn.set_visible(false);

        header_row.append(&search_glyph);
        header_row.append(&search_entry);
        header_row.append(&clear_btn);
        card.append(&header_row);

        let top_sep = Separator::new(Orientation::Horizontal);
        top_sep.add_css_class("neon-spotlight-sep");
        top_sep.set_visible(false);
        card.append(&top_sep);

        // 2. Quiet Category Tabs (visible only when expanded)
        let filter_row = GtkBox::new(Orientation::Horizontal, 4);
        filter_row.add_css_class("neon-spotlight-filters");
        filter_row.set_visible(false);
        let filter_buttons: Rc<RefCell<Vec<(SpotlightFilter, Button)>>> =
            Rc::new(RefCell::new(Vec::new()));
        for &flt in &SpotlightFilter::ALL {
            let chip = Button::with_label(flt.label());
            chip.add_css_class("neon-spotlight-chip");
            if flt == SpotlightFilter::All {
                chip.add_css_class("active");
            }
            chip.set_focusable(false);
            filter_row.append(&chip);
            filter_buttons.borrow_mut().push((flt, chip));
        }
        card.append(&filter_row);

        // 3. Single-Column Results List (shrinks cleanly to fit content, max 384px)
        let results_box = GtkBox::new(Orientation::Vertical, 2);
        results_box.add_css_class("neon-spotlight-results");
        results_box.set_hexpand(true);

        let results_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::Never)
            .vscrollbar_policy(PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(384)
            .hexpand(true)
            .child(&results_box)
            .build();
        results_scroll.add_css_class("neon-spotlight-scroll");
        results_scroll.set_visible(false);
        card.append(&results_scroll);

        // 4. Minimal Footer Bar (visible only when expanded)
        let bottom_sep = Separator::new(Orientation::Horizontal);
        bottom_sep.add_css_class("neon-spotlight-sep");
        bottom_sep.set_visible(false);
        card.append(&bottom_sep);

        let footer = GtkBox::new(Orientation::Horizontal, 12);
        footer.add_css_class("neon-spotlight-footer");
        footer.set_visible(false);

        let hints_label = Label::new(Some("↵ Open   •   Tab Filter   •   Esc Close"));
        hints_label.add_css_class("neon-spotlight-hints");
        hints_label.set_halign(Align::Start);
        hints_label.set_hexpand(true);

        let footer_toast = Label::new(None);
        footer_toast.add_css_class("neon-spotlight-toast");
        footer_toast.set_halign(Align::End);
        footer_toast.set_visible(false);

        footer.append(&hints_label);
        footer.append(&footer_toast);
        card.append(&footer);

        backdrop.append(&card);
        window.set_child(Some(&backdrop));
        window.set_visible(false);

        let overlay = Self {
            window,
            card,
            search_entry,
            search_glyph,
            clear_btn,
            top_sep,
            filter_row,
            filter_buttons,
            results_box,
            results_scroll,
            bottom_sep,
            footer,
            hints_label,
            footer_toast,
            active_filter,
            browse_empty,
            results,
            row_widgets,
            selected_idx,
            is_open,
            is_android: Rc::new(Cell::new(false)),
            is_light_theme,
            anim_gen,
            motion_enabled,
            speed_scale,
            shared_apps,
            latest_windows,
            latest_workspaces,
            latest_sys,
            clipboard_store,
            file_index,
            ipc,
            sys_tx,
            callbacks,
        };

        overlay.wire_interactions(&backdrop);
        overlay
    }

    fn wire_interactions(&self, backdrop: &GtkBox) {
        // Click outside the centered card dismisses Spotlight cleanly
        let click_outside = GestureClick::new();
        {
            let sl = self.clone();
            let card_c = self.card.clone();
            click_outside.connect_pressed(move |_, _, x, y| {
                let Some(card_bounds) = card_c.compute_bounds(card_c.parent().as_ref().unwrap_or(&card_c.clone().upcast())) else {
                    sl.close();
                    return;
                };
                let inside = x >= f64::from(card_bounds.x())
                    && x <= f64::from(card_bounds.x() + card_bounds.width())
                    && y >= f64::from(card_bounds.y())
                    && y <= f64::from(card_bounds.y() + card_bounds.height());
                if !inside {
                    sl.close();
                }
            });
        }
        backdrop.add_controller(click_outside);

        // Live search on every keystroke
        {
            let sl = self.clone();
            self.search_entry.connect_changed(move |entry| {
                let text = entry.text();
                let empty = text.trim().is_empty();
                sl.clear_btn.set_visible(!text.is_empty());
                if !empty {
                    sl.browse_empty.set(false);
                }
                sl.refresh_results();
            });
        }

        // Clear button
        {
            let sl = self.clone();
            self.clear_btn.connect_clicked(move |_| {
                sl.browse_empty.set(false);
                sl.search_entry.set_text("");
                sl.search_entry.grab_focus();
            });
        }

        // Filter chip clicks
        for (flt, chip) in self.filter_buttons.borrow().iter() {
            let sl = self.clone();
            let target = *flt;
            chip.connect_clicked(move |_| {
                sl.set_filter(target);
                sl.search_entry.grab_focus();
            });
        }

        // Global keyboard handler on Spotlight window (Capture phase so Up/Down/Tab/Enter/Esc always work!)
        let key_ctrl = EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        {
            let sl = self.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if !sl.is_open.get() {
                    return glib::Propagation::Proceed;
                }
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

                match key {
                    gdk::Key::Escape => {
                        sl.close();
                        glib::Propagation::Stop
                    }
                    gdk::Key::Down => {
                        if !sl.is_expanded() {
                            sl.browse_empty.set(true);
                            sl.refresh_results();
                        } else {
                            sl.move_selection(1);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::Up => {
                        if sl.is_expanded() {
                            sl.move_selection(-1);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::n if ctrl => {
                        if !sl.is_expanded() {
                            sl.browse_empty.set(true);
                            sl.refresh_results();
                        } else {
                            sl.move_selection(1);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::p if ctrl => {
                        if sl.is_expanded() {
                            sl.move_selection(-1);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::Tab => {
                        let cur = sl.active_filter.get();
                        sl.set_filter(if shift { cur.prev() } else { cur.next() });
                        glib::Propagation::Stop
                    }
                    gdk::Key::ISO_Left_Tab => {
                        let cur = sl.active_filter.get();
                        sl.set_filter(cur.prev());
                        glib::Propagation::Stop
                    }
                    gdk::Key::Return | gdk::Key::KP_Enter => {
                        if sl.is_expanded() {
                            sl.activate_selected(ctrl);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::c | gdk::Key::C if ctrl => {
                        // Only intercept Ctrl+C if no text is selected inside the search entry
                        let has_entry_sel = sl.search_entry.selection_bounds().is_some();
                        if !has_entry_sel && sl.copy_selected_to_clipboard() {
                            return glib::Propagation::Stop;
                        }
                        glib::Propagation::Proceed
                    }
                    _ => glib::Propagation::Proceed,
                }
            });
        }
        self.window.add_controller(key_ctrl);
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.callbacks.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    pub fn add_on_state_change<F: Fn(bool) + 'static>(&self, cb: F) {
        self.callbacks
            .on_state_changes
            .borrow_mut()
            .push(Rc::new(RefCell::new(Some(Box::new(cb)))));
    }

    pub fn set_shell_hooks<F1, F2, F3, F4, F5>(
        &self,
        open_qs: F1,
        open_nc: F2,
        open_ws: F3,
        open_power: F4,
        open_screenshot: F5,
    ) where
        F1: Fn() + 'static,
        F2: Fn() + 'static,
        F3: Fn() + 'static,
        F4: Fn() + 'static,
        F5: Fn(bool) + 'static,
    {
        *self.callbacks.on_open_qs.borrow_mut() = Some(Box::new(open_qs));
        *self.callbacks.on_open_nc.borrow_mut() = Some(Box::new(open_nc));
        *self.callbacks.on_open_ws.borrow_mut() = Some(Box::new(open_ws));
        *self.callbacks.on_open_power.borrow_mut() = Some(Box::new(open_power));
        *self.callbacks.on_open_screenshot.borrow_mut() = Some(Box::new(open_screenshot));
    }

    /// Switches live between macOS Spotlight (`is_android == false`) and
    /// Android Pixel Search Material 3 Expressive pill styling (`is_android == true`).
    pub fn set_ui_style(&self, is_android: bool) {
        if self.is_android.get() == is_android {
            return;
        }
        self.is_android.set(is_android);
        if is_android {
            self.window.add_css_class("ui-android");
            self.card.add_css_class("ui-android");
            self.search_entry.set_placeholder_text(Some("Search"));
        } else {
            self.window.remove_css_class("ui-android");
            self.card.remove_css_class("ui-android");
            self.search_entry
                .set_placeholder_text(Some("Spotlight Search"));
        }
        self.search_glyph.queue_draw();
        self.card.queue_draw();
        self.window.queue_draw();
    }

    pub fn update_snapshot(&self, snapshot: &DesktopSnapshot) {
        *self.latest_workspaces.borrow_mut() = snapshot.workspaces.clone();
        self.update_appearance(&snapshot.appearance);
        self.update_effects(&snapshot.effects);
    }

    pub fn update_appearance(&self, appearance: &AppearanceInfo) {
        let light = appearance.theme == "neon_light" || appearance.theme == "light";
        if self.is_light_theme.get() != light {
            self.is_light_theme.set(light);
            self.search_glyph.queue_draw();
        }
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale
            .set(effects.speed_scale.clamp(0.4, 2.5));
    }

    pub fn update_system(&self, sys: &SystemSnapshot) {
        *self.latest_sys.borrow_mut() = sys.clone();
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.is_open.get()
    }

    pub fn toggle(&self) {
        if self.is_open.get() {
            self.close();
        } else {
            self.open_with_query(None);
        }
    }

    pub fn open(&self) {
        self.open_with_query(None);
    }

    pub fn open_with_query(&self, initial_query: Option<&str>) {
        if let Some(cb) = self.callbacks.on_before_open.borrow().as_ref() {
            cb();
        }

        // Refresh stale file index quietly on background thread
        self.file_index.trigger_refresh(false);

        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        self.is_open.set(true);
        self.notify_state(true);

        self.browse_empty.set(false);
        self.active_filter.set(SpotlightFilter::All);
        for (f, btn) in self.filter_buttons.borrow().iter() {
            if *f == SpotlightFilter::All {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        if let Some(q) = initial_query {
            self.search_entry.set_text(q);
            self.search_entry.set_position(-1);
        } else {
            self.search_entry.set_text("");
        }
        self.footer_toast.set_visible(false);
        self.refresh_results();

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.card.remove_css_class("sl-closing");
        self.card.remove_css_class("sl-open");
        self.card.add_css_class("sl-closed");
        self.window.set_visible(true);
        self.window.present();
        self.search_entry.grab_focus();

        let card_c = self.card.clone();
        let entry_c = self.search_entry.clone();
        let anim_gen_c = Rc::clone(&self.anim_gen);
        glib::idle_add_local_once(move || {
            if anim_gen_c.get() != anim_id {
                return;
            }
            card_c.remove_css_class("sl-closed");
            card_c.add_css_class("sl-open");
            entry_c.grab_focus();
        });
    }

    pub fn close(&self) {
        if !self.is_open.get() {
            return;
        }
        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        self.is_open.set(false);
        self.notify_state(false);

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }

        if !self.motion_enabled.get() {
            self.card.remove_css_class("sl-open");
            self.card.remove_css_class("sl-closing");
            self.card.add_css_class("sl-closed");
            self.window.set_visible(false);
            return;
        }

        self.card.remove_css_class("sl-open");
        self.card.add_css_class("sl-closing");
        let dur_ms = ((90.0 / self.speed_scale.get()).round() as u64).clamp(50, 140);
        let win_c = self.window.clone();
        let card_c = self.card.clone();
        let anim_gen_c = Rc::clone(&self.anim_gen);
        glib::timeout_add_local_once(Duration::from_millis(dur_ms), move || {
            if anim_gen_c.get() != anim_id {
                return;
            }
            card_c.remove_css_class("sl-closing");
            card_c.add_css_class("sl-closed");
            win_c.set_visible(false);
        });
    }

    pub fn close_immediate(&self) {
        if !self.is_open.get() && !self.window.is_visible() {
            return;
        }
        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        self.is_open.set(false);
        self.notify_state(false);
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.card.remove_css_class("sl-open");
        self.card.remove_css_class("sl-closing");
        self.card.add_css_class("sl-closed");
        self.window.set_visible(false);
    }

    fn notify_state(&self, open: bool) {
        for cb_cell in self.callbacks.on_state_changes.borrow().iter() {
            if let Some(cb) = cb_cell.borrow().as_ref() {
                cb(open);
            }
        }
    }

    fn is_expanded(&self) -> bool {
        !self.search_entry.text().trim().is_empty()
            || self.active_filter.get() != SpotlightFilter::All
            || self.browse_empty.get()
    }

    fn sync_expanded_chrome(&self, expanded: bool) {
        self.top_sep.set_visible(expanded);
        self.filter_row.set_visible(expanded);
        self.results_scroll.set_visible(expanded);
        self.bottom_sep.set_visible(expanded);
        self.footer.set_visible(expanded);
    }

    fn set_filter(&self, filter: SpotlightFilter) {
        if self.active_filter.get() == filter {
            return;
        }
        self.active_filter.set(filter);
        for (f, btn) in self.filter_buttons.borrow().iter() {
            if *f == filter {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        self.refresh_results();
    }

    fn refresh_results(&self) {
        while let Some(child) = self.results_box.first_child() {
            self.results_box.remove(&child);
        }
        self.row_widgets.borrow_mut().clear();

        if !self.is_expanded() {
            self.results.borrow_mut().clear();
            self.selected_idx.set(0);
            self.sync_expanded_chrome(false);
            return;
        }

        self.sync_expanded_chrome(true);

        let query = self.search_entry.text().to_string();
        let filter = self.active_filter.get();
        let apps = self.shared_apps.borrow();
        let windows = self.latest_windows.borrow();
        let workspaces = self.latest_workspaces.borrow();
        let clips = self.clipboard_store.entries();

        let hits = run_spotlight_query(
            &query,
            filter,
            &apps,
            &windows,
            &workspaces,
            &clips,
            &self.file_index,
        );

        if hits.is_empty() {
            let empty_box = GtkBox::new(Orientation::Horizontal, 8);
            empty_box.add_css_class("neon-spotlight-empty");
            empty_box.set_halign(Align::Center);
            empty_box.set_valign(Align::Center);

            let empty_icon = Image::from_icon_name("system-search-symbolic");
            empty_icon.set_pixel_size(16);
            empty_icon.add_css_class("neon-spotlight-empty-icon");

            let empty_lbl = Label::new(Some("No results"));
            empty_lbl.add_css_class("neon-spotlight-empty-title");

            empty_box.append(&empty_icon);
            empty_box.append(&empty_lbl);
            self.results_box.append(&empty_box);
        } else {
            let mut last_section = "";
            for (idx, hit) in hits.iter().enumerate() {
                if hit.section != last_section {
                    last_section = hit.section;
                    if !matches!(hit.kind, ResultKind::Calculator { .. }) {
                        let sec_lbl = Label::new(Some(section_display_label(hit.section)));
                        sec_lbl.add_css_class("neon-spotlight-section");
                        if idx == 0 {
                            sec_lbl.add_css_class("first");
                        }
                        sec_lbl.set_halign(Align::Start);
                        sec_lbl.set_xalign(0.0);
                        self.results_box.append(&sec_lbl);
                    }
                }

                let row_btn = self.build_result_row(idx, hit, &apps);
                if idx == 0 {
                    row_btn.add_css_class("selected");
                }
                self.results_box.append(&row_btn);
                self.row_widgets.borrow_mut().push(row_btn);
            }
        }

        *self.results.borrow_mut() = hits;
        self.selected_idx.set(0);
        self.results_scroll.vadjustment().set_value(0.0);
        self.update_footer_hints();
    }

    fn build_result_row(&self, idx: usize, hit: &SpotlightResult, apps: &[DesktopApp]) -> Button {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/home"));

        let btn = Button::new();
        btn.add_css_class("neon-spotlight-row");
        btn.set_focusable(false);

        if let ResultKind::Calculator {
            expression, value, ..
        } = &hit.kind
        {
            btn.add_css_class("neon-spotlight-calc-row");
            let calc_box = GtkBox::new(Orientation::Horizontal, 12);
            calc_box.set_valign(Align::Center);
            calc_box.set_hexpand(true);

            let badge = build_minimal_glyph("accessories-calculator-symbolic", 26, 14);
            let expr_col = GtkBox::new(Orientation::Vertical, 1);
            expr_col.set_valign(Align::Center);
            expr_col.set_hexpand(true);

            let expr_lbl = Label::new(Some(expression));
            expr_lbl.add_css_class("neon-spotlight-calc-expr");
            expr_lbl.set_halign(Align::Start);
            expr_lbl.set_ellipsize(pango::EllipsizeMode::End);

            let copy_hint = Label::new(Some("Result • Enter to copy"));
            copy_hint.add_css_class("neon-spotlight-row-meta");
            copy_hint.set_halign(Align::Start);

            expr_col.append(&expr_lbl);
            expr_col.append(&copy_hint);

            let val_lbl = Label::new(Some(value));
            val_lbl.add_css_class("neon-spotlight-calc-value");
            val_lbl.set_valign(Align::Center);
            val_lbl.set_halign(Align::End);

            calc_box.append(&badge);
            calc_box.append(&expr_col);
            calc_box.append(&val_lbl);
            btn.set_child(Some(&calc_box));
        } else {
            let row_box = GtkBox::new(Orientation::Horizontal, 10);
            row_box.set_valign(Align::Center);
            row_box.set_hexpand(true);

            let icon_widget: gtk4::Widget = match &hit.kind {
                ResultKind::App { app } => {
                    let img = load_app_icon(app.icon.as_deref(), &app.id, 22);
                    img.add_css_class("neon-spotlight-row-icon");
                    img.upcast()
                }
                ResultKind::Window { app_id, title, .. } => {
                    let matched = resolve_window_desktop_app(Some(app_id), Some(title), apps);
                    let img = load_app_icon(
                        matched.and_then(|a| a.icon.as_deref()),
                        matched.map(|a| a.id.as_str()).unwrap_or(app_id),
                        22,
                    );
                    img.add_css_class("neon-spotlight-row-icon");
                    img.upcast()
                }
                ResultKind::Setting { icon_name, .. } => {
                    build_minimal_glyph(icon_name, 24, 14).upcast()
                }
                ResultKind::File { path, is_dir, .. } => {
                    build_minimal_glyph(file_icon_name(path, *is_dir), 24, 14).upcast()
                }
                ResultKind::Command { icon_name, .. } => {
                    build_minimal_glyph(icon_name, 24, 14).upcast()
                }
                ResultKind::Clipboard { .. } => {
                    build_minimal_glyph("edit-paste-symbolic", 24, 14).upcast()
                }
                ResultKind::Web { .. } => {
                    build_minimal_glyph("web-browser-symbolic", 24, 14).upcast()
                }
                ResultKind::Calculator { .. } => unreachable!(),
            };
            row_box.append(&icon_widget);

            let title_lbl = Label::new(Some(&hit.title));
            title_lbl.add_css_class("neon-spotlight-row-title");
            title_lbl.set_halign(Align::Start);
            title_lbl.set_xalign(0.0);
            title_lbl.set_hexpand(true);
            title_lbl.set_ellipsize(pango::EllipsizeMode::End);
            row_box.append(&title_lbl);

            let meta_text = compact_row_meta(hit, &home);
            if !meta_text.is_empty() {
                let meta_lbl = Label::new(Some(&meta_text));
                meta_lbl.add_css_class("neon-spotlight-row-meta");
                meta_lbl.set_halign(Align::End);
                meta_lbl.set_valign(Align::Center);
                meta_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
                meta_lbl.set_max_width_chars(24);
                row_box.append(&meta_lbl);
            }

            let enter_hint = Label::new(Some("↵"));
            enter_hint.add_css_class("neon-spotlight-row-enter");
            enter_hint.set_valign(Align::Center);
            row_box.append(&enter_hint);

            btn.set_child(Some(&row_box));
        }

        {
            let sl = self.clone();
            btn.connect_clicked(move |_| {
                if sl.selected_idx.get() == idx {
                    sl.activate_selected(false);
                } else {
                    sl.select_index(idx, false);
                }
            });
        }

        // Double-click activates immediately even on a previously unselected row
        let dbl = GestureClick::new();
        {
            let sl = self.clone();
            dbl.connect_pressed(move |_, n_press, _, _| {
                if n_press >= 2 {
                    sl.select_index(idx, false);
                    sl.activate_selected(false);
                }
            });
        }
        btn.add_controller(dbl);

        btn
    }

    fn move_selection(&self, delta: isize) {
        let len = self.results.borrow().len();
        if len == 0 {
            return;
        }
        let cur = self.selected_idx.get() as isize;
        let next = (cur + delta).rem_euclid(len as isize) as usize;
        self.select_index(next, true);
    }

    fn select_index(&self, idx: usize, scroll_into_view: bool) {
        let rows = self.row_widgets.borrow();
        if idx >= rows.len() {
            return;
        }
        let prev = self.selected_idx.get();
        if let Some(old) = rows.get(prev) {
            old.remove_css_class("selected");
        }
        if let Some(new_row) = rows.get(idx) {
            new_row.add_css_class("selected");
            if scroll_into_view {
                scroll_widget_into_view(&self.results_scroll, &self.results_box, new_row);
            }
        }
        drop(rows);
        self.selected_idx.set(idx);
        self.update_footer_hints();
    }

    fn update_footer_hints(&self) {
        let results = self.results.borrow();
        let text = match results.get(self.selected_idx.get()).map(|r| &r.kind) {
            Some(ResultKind::File { .. }) => "↵ Open   •   Ctrl+↵ Show in Files   •   Ctrl+C Copy Path",
            Some(ResultKind::Calculator { .. } | ResultKind::Clipboard { .. }) => {
                "↵ Copy   •   Tab Filter   •   Esc Close"
            }
            _ => "↵ Open   •   Tab Filter   •   Ctrl+C Copy",
        };
        self.hints_label.set_text(text);
    }

    fn show_toast(&self, msg: &str) {
        self.footer_toast.set_text(msg);
        self.footer_toast.set_visible(true);
        let lbl = self.footer_toast.clone();
        glib::timeout_add_local_once(Duration::from_millis(1600), move || {
            lbl.set_visible(false);
        });
    }

    fn copy_selected_to_clipboard(&self) -> bool {
        let results = self.results.borrow();
        let Some(hit) = results.get(self.selected_idx.get()).cloned() else {
            return false;
        };
        drop(results);

        let text = match hit.kind {
            ResultKind::Calculator { value, .. } => Some(value),
            ResultKind::File { path, .. } => Some(path.to_string_lossy().into_owned()),
            ResultKind::Clipboard { text, .. } => Some(text),
            ResultKind::Web { url, .. } => Some(url),
            ResultKind::App { app } => Some(app.exec_program),
            ResultKind::Window { title, .. } => Some(title),
            _ => None,
        };
        if let Some(t) = text {
            copy_text_to_clipboard(&t);
            let _ = write_wayland_clipboard_text(&t);
            self.show_toast("Copied to clipboard");
            true
        } else {
            false
        }
    }

    fn activate_selected(&self, secondary_reveal: bool) {
        let results = self.results.borrow();
        let Some(hit) = results.get(self.selected_idx.get()).cloned() else {
            return;
        };
        drop(results);

        match hit.kind {
            ResultKind::Calculator { value, .. } => {
                copy_text_to_clipboard(&value);
                let _ = write_wayland_clipboard_text(&value);
                self.show_toast(&format!("Copied {value}"));
                let sl = self.clone();
                glib::timeout_add_local_once(Duration::from_millis(450), move || sl.close());
            }
            ResultKind::App { app } => {
                app.launch();
                self.close();
            }
            ResultKind::Window { window_id, .. } => {
                self.ipc.send(IpcRequest::FocusWindow { window_id });
                self.close();
            }
            ResultKind::File { path, is_dir, .. } => {
                if secondary_reveal {
                    reveal_in_files(&path);
                } else if is_dir {
                    open_folder_in_files(&path);
                } else {
                    open_path(&path);
                }
                self.close();
            }
            ResultKind::Setting { category_id, .. } => {
                launch_neon_settings_page(Some(category_id));
                self.close();
            }
            ResultKind::Command { action, .. } => {
                self.execute_command(action);
            }
            ResultKind::Clipboard { text, .. } => {
                copy_text_to_clipboard(&text);
                let _ = write_wayland_clipboard_text(&text);
                self.show_toast("Copied to clipboard");
                let sl = self.clone();
                glib::timeout_add_local_once(Duration::from_millis(380), move || sl.close());
            }
            ResultKind::Web { url, .. } => {
                let _ = Command::new("xdg-open")
                    .arg(&url)
                    .env_remove("GTK_USE_PORTAL")
                    .env_remove("GDK_DEBUG")
                    .env_remove("ADW_DISABLE_PORTAL")
                    .env_remove("GSK_RENDERER")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                self.close();
            }
        }
    }

    fn execute_command(&self, action: SpotlightCommand) {
        match action {
            SpotlightCommand::ToggleDarkLight => {
                let next_theme = if self.is_light_theme.get() {
                    "neon_dark"
                } else {
                    "neon_light"
                };
                self.send_theme_update(next_theme);
                self.close();
            }
            SpotlightCommand::SetDarkMode => {
                self.send_theme_update("neon_dark");
                self.close();
            }
            SpotlightCommand::SetLightMode => {
                self.send_theme_update("neon_light");
                self.close();
            }
            SpotlightCommand::OpenQuickSettings => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_qs.borrow().as_ref() {
                    cb();
                }
            }
            SpotlightCommand::OpenNotifications => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_nc.borrow().as_ref() {
                    cb();
                }
            }
            SpotlightCommand::OpenWorkspaces => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_ws.borrow().as_ref() {
                    cb();
                }
            }
            SpotlightCommand::OpenLaunchpad => {
                self.close_immediate();
                self.ipc.send(IpcRequest::ToggleOverview);
            }
            SpotlightCommand::OpenPowerMenu => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_power.borrow().as_ref() {
                    cb();
                }
            }
            SpotlightCommand::TakeScreenshotInteractive => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_screenshot.borrow().as_ref() {
                    cb(false);
                }
            }
            SpotlightCommand::TakeScreenshotFull => {
                self.close_immediate();
                self.ipc.send(IpcRequest::TakeScreenshot {
                    path: None,
                    region: None,
                });
            }
            SpotlightCommand::StartScreenRecording => {
                self.close_immediate();
                if let Some(cb) = self.callbacks.on_open_screenshot.borrow().as_ref() {
                    cb(true);
                }
            }
            SpotlightCommand::LockScreen => {
                self.close_immediate();
                self.ipc.send(IpcRequest::LockSession);
            }
            SpotlightCommand::SuspendSystem => {
                self.close_immediate();
                let _ = self
                    .sys_tx
                    .send(SystemAction::InvokePowerAction("suspend".into()));
            }
            SpotlightCommand::RestartSystem => {
                self.close_immediate();
                let _ = self
                    .sys_tx
                    .send(SystemAction::InvokePowerAction("reboot".into()));
            }
            SpotlightCommand::ShutdownSystem => {
                self.close_immediate();
                let _ = self
                    .sys_tx
                    .send(SystemAction::InvokePowerAction("poweroff".into()));
            }
            SpotlightCommand::OpenFilesHome => {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/home"));
                open_folder_in_files(&home);
                self.close();
            }
            SpotlightCommand::OpenTrash => {
                let _ = Command::new("nautilus")
                    .arg("trash:///")
                    .env_remove("GTK_USE_PORTAL")
                    .env_remove("GDK_DEBUG")
                    .env_remove("ADW_DISABLE_PORTAL")
                    .env_remove("GSK_RENDERER")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                self.close();
            }
            SpotlightCommand::OpenTerminal => {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/home"));
                open_terminal_in(&home);
                self.close();
            }
            SpotlightCommand::OpenSettings => {
                launch_neon_settings_page(None);
                self.close();
            }
            SpotlightCommand::ToggleWifi => {
                let enabled = self.latest_sys.borrow().network.wifi_enabled;
                let _ = self.sys_tx.send(SystemAction::SetWifiEnabled(!enabled));
                self.close();
            }
            SpotlightCommand::ToggleBluetooth => {
                let powered = self.latest_sys.borrow().bluetooth.powered;
                let _ = self
                    .sys_tx
                    .send(SystemAction::SetBluetoothPowered(!powered));
                self.close();
            }
            SpotlightCommand::ToggleMute => {
                let _ = self.sys_tx.send(SystemAction::ToggleSinkMute);
                self.close();
            }
            SpotlightCommand::RefreshFileIndex => {
                self.file_index.trigger_refresh(true);
                self.show_toast("Re-indexing Home files…");
            }
        }
    }

    fn send_theme_update(&self, theme: &str) {
        self.ipc.send(IpcRequest::from(neon_ipc::AppearanceUpdate {
            theme: Some(theme.to_string()),
            ..Default::default()
        }));
    }
}

fn build_minimal_glyph(icon_name: &str, box_px: i32, icon_px: i32) -> GtkBox {
    let badge = GtkBox::new(Orientation::Horizontal, 0);
    badge.add_css_class("neon-spotlight-glyph-box");
    badge.set_size_request(box_px, box_px);
    badge.set_halign(Align::Center);
    badge.set_valign(Align::Center);
    badge.set_hexpand(false);
    badge.set_vexpand(false);

    let img = Image::from_icon_name(icon_name);
    img.set_pixel_size(icon_px);
    img.set_halign(Align::Center);
    img.set_valign(Align::Center);
    img.set_hexpand(true);
    img.set_vexpand(true);
    badge.append(&img);
    badge
}

fn section_display_label(section: &str) -> &'static str {
    match section {
        "TOP HIT" => "Top Hit",
        "APPLICATIONS" => "Applications",
        "OPEN WINDOWS" => "Windows",
        "FILES & FOLDERS" => "Files",
        "RECENT FILES" => "Recent",
        "SYSTEM SETTINGS" => "Settings",
        "COMMANDS" => "Commands",
        "CLIPBOARD" => "Clipboard",
        "WEB" => "Web",
        "CALCULATOR" => "Calculator",
        _ => "Results",
    }
}

fn compact_row_meta(hit: &SpotlightResult, home: &Path) -> String {
    match &hit.kind {
        ResultKind::App { .. } => "App".to_string(),
        ResultKind::Window { workspace_index, .. } => format!("Desktop {workspace_index}"),
        ResultKind::File { path, .. } => {
            shorten_home_path(path.parent().unwrap_or(path), home)
        }
        ResultKind::Setting { category_title, .. } => (*category_title).to_string(),
        ResultKind::Command { .. } => "Command".to_string(),
        ResultKind::Clipboard { age, .. } => age.clone(),
        ResultKind::Web { is_direct_url, .. } => {
            if *is_direct_url { "Open URL" } else { "Search Web" }.to_string()
        }
        ResultKind::Calculator { .. } => String::new(),
    }
}

fn file_icon_name(path: &Path, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder-symbolic";
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .as_deref()
    {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp") => "image-x-generic-symbolic",
        Some("mp4" | "mkv" | "webm" | "mov" | "avi") => "video-x-generic-symbolic",
        Some("mp3" | "wav" | "flac" | "ogg" | "m4a") => "audio-x-generic-symbolic",
        Some("zip" | "tar" | "gz" | "xz" | "7z" | "rar") => "package-x-generic-symbolic",
        Some("rs" | "c" | "h" | "py" | "js" | "ts" | "sh" | "json" | "toml") => {
            "text-x-script-symbolic"
        }
        _ => "text-x-generic-symbolic",
    }
}

fn scroll_widget_into_view(scroll: &ScrolledWindow, container: &GtkBox, row: &Button) {
    let Some(bounds) = row.compute_bounds(container) else {
        return;
    };
    let adj = scroll.vadjustment();
    let top = f64::from(bounds.y());
    let bottom = top + f64::from(bounds.height());
    let view_top = adj.value();
    let view_bottom = view_top + adj.page_size();
    if top < view_top {
        adj.set_value((top - 8.0).max(0.0));
    } else if bottom > view_bottom {
        adj.set_value((bottom - adj.page_size() + 8.0).max(0.0));
    }
}

fn launch_neon_settings_page(page: Option<&str>) {
    let mut cmd = if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && dir.join("neon-settings").exists()
    {
        Command::new(dir.join("neon-settings"))
    } else {
        Command::new("neon-settings")
    };
    if let Some(p) = page {
        cmd.arg("--page").arg(p);
    }
    cmd.env_remove("GTK_USE_PORTAL")
        .env_remove("GDK_DEBUG")
        .env_remove("ADW_DISABLE_PORTAL")
        .env_remove("GSK_RENDERER");
    if let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn open_folder_in_files(path: &Path) {
    let home_nautilus = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/bin/nautilus"));
    let bin = home_nautilus
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("nautilus"));
    match Command::new(&bin)
        .arg("--new-window")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(_) => open_path(path),
    }
}

fn reveal_in_files(path: &Path) {
    let home_nautilus = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".local/bin/nautilus"));
    let bin = home_nautilus
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("nautilus"));
    match Command::new(&bin)
        .arg("--select")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(_) => open_path(path.parent().unwrap_or(path)),
    }
}
