//! Entrypoint for `neon-settings` — clean macOS System Settings–style GTK4 application
//! for NEON DE, exposing only genuine, live-working desktop settings with instant startup.

mod metadata;
mod navigation;
mod pages;
mod state;
mod system_info;
mod ui;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use clap::Parser;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DrawingArea, EventControllerKey,
    EventControllerMotion, Image, Label, ListBox, ListBoxRow, Orientation, PolicyType,
    ScrolledWindow, SearchEntry, SelectionMode, Separator, Stack, StackTransitionType,
    WindowHandle, cairo, gdk, glib, prelude::*,
};
use neon_config::{WindowButtonLayout, default_config_path, load_or_default};
use neon_ipc::{
    DesktopSnapshot, EventTopic, IpcClient, IpcEvent, IpcPayload, IpcRequest, IpcResult,
    IpcServerMessage, default_socket_path,
};

use crate::{
    metadata::search_settings,
    navigation::{
        ABOUT_CATEGORY, CategoryDef, NavigationHistory, PROFILE_CATEGORY, SIDEBAR_CATEGORIES,
        find_category,
    },
    state::{
        SettingsController, apply_system_cursor, apply_window_button_layout,
        apply_window_ui_style_class,
    },
    ui::{
        boxed_card, row_separator, section_heading,
        style::SettingsTheme,
    },
};

#[derive(Debug, Parser)]
#[command(name = "neon-settings", version, about)]
struct Args {
    /// Open directly to a specific settings category (e.g. appearance, displays, network, sound).
    #[arg(long)]
    page: Option<String>,
    /// Override the NEON DE config file path.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Override the neon-compositor IPC socket path.
    #[arg(long)]
    ipc_socket: Option<PathBuf>,
    /// Optional UI style override for live preview/testing (`macos` or `android`).
    #[arg(long, hide = true)]
    ui_style: Option<String>,
}

fn build_nav_badge(icon_name: &str, badge_class: &str) -> GtkBox {
    let badge = GtkBox::new(Orientation::Horizontal, 0);
    badge.add_css_class("nav-badge");
    badge.add_css_class(badge_class);
    badge.set_size_request(20, 20);
    badge.set_halign(Align::Start);
    badge.set_valign(Align::Center);
    badge.set_hexpand(false);
    badge.set_vexpand(false);

    let icon = Image::from_icon_name(icon_name);
    icon.set_pixel_size(12);
    icon.set_halign(Align::Center);
    icon.set_valign(Align::Center);
    icon.set_margin_start(4);
    icon.set_margin_end(4);
    badge.append(&icon);
    badge
}

const DEFAULT_SETTINGS_WIDTH: i32 = 720;
const DEFAULT_SETTINGS_HEIGHT: i32 = 605;

#[derive(Clone)]
struct VerticalZoomController {
    native_vert_max: Rc<Cell<bool>>,
    zoomed: Rc<Cell<bool>>,
    restore_size: Rc<Cell<(i32, i32)>>,
    ipc_socket: PathBuf,
}

impl VerticalZoomController {
    fn new(ipc_socket: PathBuf) -> Self {
        let native_vert_max = Rc::new(Cell::new(false));
        let native_done = Rc::clone(&native_vert_max);
        let sock = ipc_socket.clone();
        crate::ui::run_async(
            move || {
                let Ok(mut client) = IpcClient::connect(&sock) else {
                    return false;
                };
                match client.request(IpcRequest::GetState) {
                    Ok(IpcResult::Ok {
                        payload: IpcPayload::State { snapshot },
                    }) => snapshot.appearance.protocol_rev >= 8,
                    _ => false,
                }
            },
            move |supported| {
                native_done.set(supported);
            },
        );
        Self {
            native_vert_max,
            zoomed: Rc::new(Cell::new(false)),
            restore_size: Rc::new(Cell::new((DEFAULT_SETTINGS_WIDTH, DEFAULT_SETTINGS_HEIGHT))),
            ipc_socket,
        }
    }

    /// Toggles macOS-style vertical-only top-to-bottom maximize (centered horizontally).
    /// On updated `neon-compositor` (`protocol_rev >= 8`) this delegates directly to native
    /// `xdg_toplevel::maximize`; on older live compositors it resizes height to the work area
    /// while keeping width compact and centering via `CenterWindow`.
    fn toggle(&self, win: &ApplicationWindow) {
        if self.native_vert_max.get() {
            if win.is_maximized() {
                win.unmaximize();
            } else {
                win.maximize();
            }
            return;
        }
        if self.zoomed.get() {
            self.exit_fallback_zoom(win);
        } else {
            self.enter_fallback_zoom(win);
        }
    }

    fn enter_fallback_zoom(&self, win: &ApplicationWindow) {
        let cur_w = win.width().max(DEFAULT_SETTINGS_WIDTH).clamp(680, 760);
        let cur_h = win.height().max(DEFAULT_SETTINGS_HEIGHT);
        if !self.zoomed.get() {
            self.restore_size.set((cur_w, cur_h));
        }
        self.zoomed.set(true);

        let sock_query = self.ipc_socket.clone();
        let sock_done = self.ipc_socket.clone();
        let win_c = win.clone();
        crate::ui::run_async(
            move || query_fallback_work_area_height_and_id(&sock_query),
            move |(target_h, win_id)| {
                win_c.set_default_size(cur_w, target_h);
                if let Some(id) = win_id {
                    let sock_center = sock_done.clone();
                    glib::timeout_add_local_once(Duration::from_millis(40), move || {
                        std::thread::spawn(move || {
                            if let Ok(mut client) = IpcClient::connect(&sock_center) {
                                let _ = client.request(IpcRequest::CenterWindow { window_id: id });
                            }
                        });
                    });
                }
            },
        );
    }

    fn exit_fallback_zoom(&self, win: &ApplicationWindow) {
        self.zoomed.set(false);
        let (rw, rh) = self.restore_size.get();
        win.set_default_size(rw.clamp(680, 760), rh.clamp(460, 780));
        let sock = self.ipc_socket.clone();
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            std::thread::spawn(move || {
                if let Ok(mut client) = IpcClient::connect(&sock)
                    && let Ok(IpcResult::Ok {
                        payload: IpcPayload::State { snapshot },
                    }) = client.request(IpcRequest::GetState)
                    && let Some(id) = find_settings_window_id(&snapshot.windows)
                {
                    let _ = client.request(IpcRequest::CenterWindow { window_id: id });
                }
            });
        });
    }
}

fn find_settings_window_id(windows: &[neon_ipc::WindowInfo]) -> Option<u64> {
    windows
        .iter()
        .find(|w| {
            w.app_id
                .as_deref()
                .map(|a| {
                    let low = a.to_ascii_lowercase();
                    low.contains("neonde.settings") || low == "neon-settings"
                })
                .unwrap_or(false)
        })
        .map(|w| w.id)
}

fn query_fallback_work_area_height_and_id(sock: &PathBuf) -> (i32, Option<u64>) {
    let Ok(mut client) = IpcClient::connect(sock) else {
        return (960, None);
    };
    let Ok(IpcResult::Ok {
        payload: IpcPayload::State { snapshot: state },
    }) = client.request(IpcRequest::GetState)
    else {
        return (960, None);
    };
    let out_h = state
        .outputs
        .iter()
        .find(|o| o.primary)
        .or_else(|| state.outputs.first())
        .map(|o| o.height)
        .unwrap_or(1080);
    let combined = state.appearance.panel_mode == "combined_bottom";
    let top_reserve = if !combined && state.appearance.panel_visible && !state.appearance.panel_smart_hide
    {
        32
    } else {
        0
    };
    let bot_reserve = if state.appearance.dock_auto_hide || state.appearance.dock_smart_hide {
        0
    } else if combined {
        state.appearance.dock_height as i32 + 12
    } else if state.appearance.dock_position == "bottom" {
        state.appearance.dock_height as i32 + 14
    } else {
        0
    };
    let work_h = (out_h - top_reserve - bot_reserve).clamp(560, out_h.max(560));
    (work_h, find_settings_window_id(&state.windows))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrafficDotKind {
    Close,
    Minimize,
    Maximize,
}

fn render_supersampled_traffic_dot(
    kind: TrafficDotKind,
    size_px: i32,
    scale: i32,
    active_window: bool,
    hovered_group: bool,
    pressed: bool,
) -> Option<cairo::ImageSurface> {
    let pw = (size_px * scale).max(1);
    let ph = pw;
    const SS: i32 = 4;
    let sw = pw * SS;
    let sh = ph * SS;

    let mut hi = cairo::ImageSurface::create(cairo::Format::ARgb32, sw, sh).ok()?;
    {
        let cr = cairo::Context::new(&hi).ok()?;
        cr.set_antialias(cairo::Antialias::Best);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);

        let s = f64::from(sw) / f64::from(size_px);
        cr.scale(s, s);

        let cx = f64::from(size_px) * 0.5;
        let cy = f64::from(size_px) * 0.5;
        let radius = 6.0;

        let show_color = active_window || hovered_group;
        let (r, g, b, rim_r, rim_g, rim_b, glyph_r, glyph_g, glyph_b) = if !show_color {
            (0.55, 0.56, 0.60, 0.45, 0.46, 0.50, 0.0, 0.0, 0.0)
        } else {
            match kind {
                TrafficDotKind::Close => {
                    if pressed {
                        (0.875, 0.294, 0.267, 0.70, 0.20, 0.18, 0.32, 0.02, 0.02)
                    } else {
                        (1.000, 0.373, 0.341, 0.85, 0.25, 0.22, 0.34, 0.03, 0.03)
                    }
                }
                TrafficDotKind::Minimize => {
                    if pressed {
                        (0.875, 0.631, 0.125, 0.70, 0.48, 0.06, 0.42, 0.24, 0.01)
                    } else {
                        (0.996, 0.737, 0.180, 0.85, 0.58, 0.08, 0.45, 0.26, 0.01)
                    }
                }
                TrafficDotKind::Maximize => {
                    if pressed {
                        (0.122, 0.659, 0.204, 0.07, 0.50, 0.14, 0.02, 0.30, 0.05)
                    } else {
                        (0.157, 0.784, 0.251, 0.10, 0.62, 0.17, 0.03, 0.34, 0.06)
                    }
                }
            }
        };

        // Mathematically perfect anti-aliased disc
        cr.new_path();
        cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(r, g, b, if show_color { 1.0 } else { 0.45 });
        let _ = cr.fill();

        // Subtle inner hairline rim for crisp depth without jagged outer edges
        if show_color {
            cr.new_path();
            cr.arc(cx, cy, radius - 0.35, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(rim_r, rim_g, rim_b, 0.55);
            cr.set_line_width(0.7);
            let _ = cr.stroke();
        }

        // Authentic macOS hover glyphs (×, −, +)
        if hovered_group {
            cr.set_source_rgba(glyph_r, glyph_g, glyph_b, 0.86);
            cr.set_line_width(1.25);
            cr.new_path();
            match kind {
                TrafficDotKind::Close => {
                    let d = 2.45;
                    cr.move_to(cx - d, cy - d);
                    cr.line_to(cx + d, cy + d);
                    cr.move_to(cx + d, cy - d);
                    cr.line_to(cx - d, cy + d);
                }
                TrafficDotKind::Minimize => {
                    let d = 3.0;
                    cr.move_to(cx - d, cy);
                    cr.line_to(cx + d, cy);
                }
                TrafficDotKind::Maximize => {
                    let d = 2.8;
                    cr.move_to(cx - d, cy);
                    cr.line_to(cx + d, cy);
                    cr.move_to(cx, cy - d);
                    cr.line_to(cx, cy + d);
                }
            }
            let _ = cr.stroke();
        }
    }

    hi.flush();
    let src_stride = hi.stride() as usize;
    let src_data = hi.data().ok()?;
    let mut dst = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
    let dst_stride = dst.stride() as usize;
    {
        let mut dst_data = dst.data().ok()?;
        let ss = SS as usize;
        for y in 0..(ph as usize) {
            for x in 0..(pw as usize) {
                let (mut b, mut g, mut r, mut a) = (0u32, 0u32, 0u32, 0u32);
                for sy in 0..ss {
                    let row = (y * ss + sy) * src_stride;
                    for sx in 0..ss {
                        let idx = row + (x * ss + sx) * 4;
                        b += u32::from(src_data[idx]);
                        g += u32::from(src_data[idx + 1]);
                        r += u32::from(src_data[idx + 2]);
                        a += u32::from(src_data[idx + 3]);
                    }
                }
                let out_idx = y * dst_stride + x * 4;
                dst_data[out_idx] = ((b + 8) >> 4) as u8;
                dst_data[out_idx + 1] = ((g + 8) >> 4) as u8;
                dst_data[out_idx + 2] = ((r + 8) >> 4) as u8;
                dst_data[out_idx + 3] = ((a + 8) >> 4) as u8;
            }
        }
    }
    dst.mark_dirty();
    Some(dst)
}

fn make_traffic_dot_button(
    kind: TrafficDotKind,
    tooltip: &str,
    window: &ApplicationWindow,
    hovered_group: &Rc<Cell<bool>>,
) -> (Button, DrawingArea) {
    let btn = Button::new();
    btn.add_css_class("mac-dot");
    btn.set_size_request(14, 14);
    btn.set_hexpand(false);
    btn.set_vexpand(false);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.set_focusable(false);

    let area = DrawingArea::new();
    area.set_content_width(14);
    area.set_content_height(14);
    area.set_size_request(14, 14);
    area.set_hexpand(false);
    area.set_vexpand(false);
    area.set_halign(Align::Center);
    area.set_valign(Align::Center);
    area.set_can_target(false);

    let win_c = window.clone();
    let hov_c = Rc::clone(hovered_group);
    let btn_c = btn.clone();
    area.set_draw_func(move |widget, cr, w, h| {
        if w <= 0 || h <= 0 {
            return;
        }
        let scale = widget.scale_factor().clamp(1, 4);
        let active = win_c.is_active();
        let hovered = hov_c.get();
        let pressed = btn_c.state_flags().contains(gtk4::StateFlags::ACTIVE);
        if let Some(surf) =
            render_supersampled_traffic_dot(kind, w.min(h), scale, active, hovered, pressed)
        {
            let _ = cr.save();
            let inv = 1.0 / f64::from(scale);
            cr.scale(inv, inv);
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    });

    btn.set_child(Some(&area));
    (btn, area)
}

fn build_window_controls(
    window: &ApplicationWindow,
    zoom: &VerticalZoomController,
    right_order: bool,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 7);
    row.set_valign(Align::Center);
    row.set_halign(Align::Center);
    row.set_hexpand(false);
    row.set_vexpand(false);

    let hovered_group = Rc::new(Cell::new(false));

    let (close_btn, close_area) =
        make_traffic_dot_button(TrafficDotKind::Close, "Close", window, &hovered_group);
    {
        let win = window.clone();
        close_btn.connect_clicked(move |_| win.close());
    }

    let (min_btn, min_area) =
        make_traffic_dot_button(TrafficDotKind::Minimize, "Minimize", window, &hovered_group);
    {
        let win = window.clone();
        min_btn.connect_clicked(move |_| win.minimize());
    }

    let (max_btn, max_area) = make_traffic_dot_button(
        TrafficDotKind::Maximize,
        "Maximize Vertically",
        window,
        &hovered_group,
    );
    {
        let win = window.clone();
        let zoom_c = zoom.clone();
        max_btn.connect_clicked(move |_| {
            zoom_c.toggle(&win);
        });
    }

    // Hovering anywhere over the 3-dot cluster reveals authentic macOS × / − / + glyphs smoothly.
    let motion = EventControllerMotion::new();
    {
        let hov = Rc::clone(&hovered_group);
        let a1 = close_area.clone();
        let a2 = min_area.clone();
        let a3 = max_area.clone();
        motion.connect_enter(move |_, _, _| {
            hov.set(true);
            a1.queue_draw();
            a2.queue_draw();
            a3.queue_draw();
        });
    }
    {
        let hov = Rc::clone(&hovered_group);
        let a1 = close_area.clone();
        let a2 = min_area.clone();
        let a3 = max_area.clone();
        motion.connect_leave(move |_| {
            hov.set(false);
            a1.queue_draw();
            a2.queue_draw();
            a3.queue_draw();
        });
    }
    row.add_controller(motion);

    // Redraw traffic lights cleanly when window focus changes (active vs backdrop)
    {
        let a1 = close_area;
        let a2 = min_area;
        let a3 = max_area;
        window.connect_is_active_notify(move |_| {
            a1.queue_draw();
            a2.queue_draw();
            a3.queue_draw();
        });
    }

    if right_order {
        row.add_css_class("settings-right-controls");
        row.append(&min_btn);
        row.append(&max_btn);
        row.append(&close_btn);
    } else {
        row.add_css_class("settings-sidebar-top");
        row.append(&close_btn);
        row.append(&min_btn);
        row.append(&max_btn);
    }
    row
}

fn main() {
    // SAFETY: Invoked at the start of `main()` before worker threads or GTK/FreeType init.
    if std::env::var_os("FREETYPE_PROPERTIES").is_none() {
        unsafe {
            std::env::set_var(
                "FREETYPE_PROPERTIES",
                neon_system::portals::NEON_FREETYPE_PROPERTIES,
            );
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "neon_settings=info".into()),
        )
        .init();

    let args = Args::parse();
    let has_custom_config = args.config.is_some();
    let config_path = args.config.unwrap_or_else(default_config_path);
    let ipc_socket = args.ipc_socket.unwrap_or_else(|| {
        std::env::var_os("NEON_IPC_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let wd = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
                default_socket_path(&wd)
            })
    });
    let initial_page_arg = args.page;
    let ui_style_override = args.ui_style;
    let is_preview = has_custom_config || ui_style_override.is_some();

    let app_flags = if is_preview {
        gtk4::gio::ApplicationFlags::NON_UNIQUE
    } else {
        gtk4::gio::ApplicationFlags::FLAGS_NONE
    };
    let app = Application::builder()
        .application_id("org.neonde.settings")
        .flags(app_flags)
        .build();

    app.connect_activate(move |app| {
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }

        let mut cfg = load_or_default(&config_path);
        if let Some(ref style) = ui_style_override {
            cfg.appearance.ui_style = neon_config::normalize_ui_style(style).to_string();
        }
        let initial_page = initial_page_arg
            .as_deref()
            .and_then(find_category)
            .or_else(|| find_category(&cfg.session.last_settings_page))
            .map(|c| c.id.to_string())
            .unwrap_or_else(|| "appearance".to_string());

        let theme = SettingsTheme::install_with_font(
            cfg.appearance.theme,
            &cfg.appearance.accent_color,
            &cfg.appearance.ui_style,
            &cfg.appearance.font_family,
            cfg.appearance.font_size,
            cfg.appearance.font_scale,
        );
        if let Some(s) = gtk4::Settings::default() {
            let is_light = cfg.appearance.theme == neon_config::ThemeMode::NeonLight;
            let eff_icon = neon_system::portals::resolve_effective_icon_theme(
                Some(&cfg.appearance.icon_theme),
                is_light,
            );
            s.set_gtk_icon_theme_name(Some(&eff_icon));
        }
        apply_system_cursor(&cfg.appearance.cursor_theme, cfg.appearance.cursor_size);
        apply_window_button_layout(cfg.windows.button_layout);

        let window = ApplicationWindow::builder()
            .application(app)
            .title("Settings")
            .default_width(DEFAULT_SETTINGS_WIDTH)
            .default_height(DEFAULT_SETTINGS_HEIGHT)
            .decorated(false)
            .build();
        window.add_css_class("neon-settings-window");
        apply_window_ui_style_class(&window, &cfg.appearance.ui_style);

        let zoom = VerticalZoomController::new(ipc_socket.clone());
        {
            // Intercept double-click / Super+Up full-width maximize on pre-restart compositors
            // (`protocol_rev < 8`) and convert it immediately into vertical-only centered zoom.
            let zoom_c = zoom.clone();
            window.connect_maximized_notify(move |win| {
                if !zoom_c.native_vert_max.get() && win.is_maximized() {
                    win.unmaximize();
                    let win_idle = win.clone();
                    let z = zoom_c.clone();
                    glib::timeout_add_local_once(Duration::from_millis(25), move || {
                        if z.zoomed.get() {
                            z.exit_fallback_zoom(&win_idle);
                        } else {
                            z.enter_fallback_zoom(&win_idle);
                        }
                    });
                }
            });
        }

        // Auto-hiding transient feedback toast (hidden by default — zero permanent green bar)
        let status_bar = GtkBox::new(Orientation::Horizontal, 8);
        status_bar.add_css_class("settings-status-bar");
        status_bar.set_visible(false);
        let status_label = Label::new(None);
        status_label.set_halign(Align::Start);
        status_label.set_hexpand(true);
        status_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        status_bar.append(&status_label);

        let ctrl = Rc::new(SettingsController::new(
            config_path.clone(),
            ipc_socket.clone(),
            cfg,
            theme,
            status_label.clone(),
            status_bar.clone(),
            window.clone(),
        ));

        // ── Unified macOS Split Window (Sidebar | Content Pane) ──────────────
        let split = GtkBox::new(Orientation::Horizontal, 0);
        split.set_hexpand(true);
        split.set_vexpand(true);

        // ── Left Sidebar (Traffic Lights + Search + Compact Colored Icon List) ─
        let sidebar = GtkBox::new(Orientation::Vertical, 0);
        sidebar.add_css_class("settings-sidebar");
        sidebar.set_width_request(222);
        // Explicitly stop hexpand propagation from row labels so the sidebar never steals width.
        sidebar.set_hexpand(false);

        // Draggable sidebar top with macOS traffic lights (shown when Left layout is active)
        let sidebar_handle = WindowHandle::new();
        let sidebar_top_box = GtkBox::new(Orientation::Horizontal, 0);
        sidebar_top_box.set_valign(Align::Center);
        let left_controls = build_window_controls(&window, &zoom, false);
        let sidebar_top_spacer = GtkBox::new(Orientation::Horizontal, 0);
        sidebar_top_spacer.add_css_class("settings-sidebar-top-spacer");
        sidebar_top_box.append(&left_controls);
        sidebar_top_box.append(&sidebar_top_spacer);
        sidebar_handle.set_child(Some(&sidebar_top_box));
        sidebar.append(&sidebar_handle);

        // Compact macOS Search Field directly under traffic lights
        let search = SearchEntry::new();
        search.add_css_class("settings-search");
        search.set_placeholder_text(Some("Search"));
        sidebar.append(&search);

        // Pinned Apple-Account / iCloud-style User Profile card at top of sidebar
        let profile_card_btn = Button::new();
        profile_card_btn.add_css_class("settings-profile-card");
        profile_card_btn.set_hexpand(true);
        profile_card_btn.set_vexpand(false);
        let profile_row = GtkBox::new(Orientation::Horizontal, 10);
        profile_row.set_valign(Align::Center);
        profile_row.set_halign(Align::Fill);

        let (sidebar_avatar_area, sidebar_avatar_state) =
            pages::profile::build_circular_avatar(38);
        let profile_text_col = GtkBox::new(Orientation::Vertical, 1);
        profile_text_col.set_hexpand(true);
        profile_text_col.set_valign(Align::Center);
        let sidebar_profile_name = Label::new(None);
        sidebar_profile_name.add_css_class("settings-profile-name");
        sidebar_profile_name.set_halign(Align::Start);
        sidebar_profile_name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let sidebar_profile_sub = Label::new(None);
        sidebar_profile_sub.add_css_class("settings-profile-sub");
        sidebar_profile_sub.set_halign(Align::Start);
        sidebar_profile_sub.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        profile_text_col.append(&sidebar_profile_name);
        profile_text_col.append(&sidebar_profile_sub);

        profile_row.append(&sidebar_avatar_area);
        profile_row.append(&profile_text_col);
        profile_card_btn.set_child(Some(&profile_row));
        sidebar.append(&profile_card_btn);

        let refresh_sidebar_profile: Rc<dyn Fn()> = {
            let ctrl_p = Rc::clone(&ctrl);
            let av_state = Rc::clone(&sidebar_avatar_state);
            let av_area = sidebar_avatar_area.clone();
            let name_l = sidebar_profile_name.clone();
            let sub_l = sidebar_profile_sub.clone();
            Rc::new(move || {
                let profile = ctrl_p.config.borrow().profile.clone();
                let disp = pages::profile::resolve_display_name(&profile);
                let av_path = pages::profile::resolve_avatar_path(&profile);
                if profile.created {
                    name_l.set_text(&disp);
                    let handle = profile.handle.trim();
                    if !handle.is_empty() {
                        sub_l.set_text(handle);
                    } else {
                        sub_l.set_text("NEON Profile");
                    }
                } else {
                    name_l.set_text("Set Up Profile");
                    sub_l.set_text(&format!("{} • Name & Photo", pages::profile::current_username()));
                }
                *av_state.borrow_mut() = (av_path, disp);
                av_area.queue_draw();
            })
        };
        refresh_sidebar_profile();
        *ctrl.profile_sync_cb.borrow_mut() = Some(Rc::clone(&refresh_sidebar_profile));

        let profile_sep = Separator::new(Orientation::Horizontal);
        profile_sep.add_css_class("settings-sidebar-sep");
        sidebar.append(&profile_sep);

        // Scrollable Category List
        let nav_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::External)
            .vscrollbar_policy(PolicyType::Automatic)
            .propagate_natural_width(false)
            .vexpand(true)
            .build();

        let nav_list = ListBox::new();
        nav_list.add_css_class("settings-nav-list");
        nav_list.set_selection_mode(SelectionMode::Single);
        nav_list.set_vexpand(true);

        let mut nav_rows: Vec<(ListBoxRow, &'static CategoryDef)> = Vec::new();
        let mut sep_rows: Vec<ListBoxRow> = Vec::new();
        let mut last_group: Option<u8> = None;

        for cat in SIDEBAR_CATEGORIES {
            if let Some(prev) = last_group
                && prev != cat.group
            {
                let sep = Separator::new(Orientation::Horizontal);
                sep.add_css_class("settings-sidebar-sep");
                let sep_row = ListBoxRow::new();
                sep_row.add_css_class("settings-sidebar-sep-row");
                sep_row.set_selectable(false);
                sep_row.set_activatable(false);
                sep_row.set_focusable(false);
                sep_row.set_child(Some(&sep));
                nav_list.append(&sep_row);
                sep_rows.push(sep_row);
            }
            last_group = Some(cat.group);

            let row_box = GtkBox::new(Orientation::Horizontal, 9);
            row_box.set_valign(Align::Center);
            row_box.set_halign(Align::Fill);
            let badge = build_nav_badge(cat.icon, cat.badge_class);
            let lbl = Label::new(Some(cat.title));
            lbl.set_halign(Align::Start);
            lbl.set_hexpand(true);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row_box.append(&badge);
            row_box.append(&lbl);

            let row = ListBoxRow::new();
            row.add_css_class("settings-nav-row");
            row.set_widget_name(cat.id);
            row.set_child(Some(&row_box));
            nav_list.append(&row);
            nav_rows.push((row, cat));
        }

        nav_scroll.set_child(Some(&nav_list));
        sidebar.append(&nav_scroll);

        // Pinned "About NEON DE" button at sidebar bottom
        let about_sep = Separator::new(Orientation::Horizontal);
        about_sep.add_css_class("settings-sidebar-sep");
        sidebar.append(&about_sep);

        let about_footer_btn = Button::new();
        about_footer_btn.add_css_class("settings-about-footer-btn");
        about_footer_btn.set_vexpand(false);
        about_footer_btn.set_valign(Align::End);
        let about_row = GtkBox::new(Orientation::Horizontal, 9);
        about_row.set_valign(Align::Center);
        about_row.set_halign(Align::Fill);
        let about_badge = build_nav_badge(ABOUT_CATEGORY.icon, ABOUT_CATEGORY.badge_class);
        let about_lbl = Label::new(Some(ABOUT_CATEGORY.title));
        about_lbl.set_halign(Align::Start);
        about_lbl.set_hexpand(true);
        about_row.append(&about_badge);
        about_row.append(&about_lbl);
        about_footer_btn.set_child(Some(&about_row));
        sidebar.append(&about_footer_btn);

        // ── Right Content Pane (< > Title Header + Stack + Auto-Hiding Toast) ─
        let content_pane = GtkBox::new(Orientation::Vertical, 0);
        content_pane.set_size_request(DEFAULT_SETTINGS_WIDTH - 222, -1);
        content_pane.set_hexpand(true);
        content_pane.set_vexpand(true);

        let content_handle = WindowHandle::new();
        let content_header = GtkBox::new(Orientation::Horizontal, 2);
        content_header.add_css_class("settings-content-header");
        content_header.set_valign(Align::Center);

        let back_btn = Button::from_icon_name("go-previous-symbolic");
        back_btn.add_css_class("nav-chevron-btn");
        back_btn.set_sensitive(false);
        back_btn.set_tooltip_text(Some("Back (Alt+Left)"));

        let fwd_btn = Button::from_icon_name("go-next-symbolic");
        fwd_btn.add_css_class("nav-chevron-btn");
        fwd_btn.set_sensitive(false);
        fwd_btn.set_tooltip_text(Some("Forward (Alt+Right)"));

        let page_title_label = Label::new(Some("Appearance"));
        page_title_label.add_css_class("settings-header-title");
        page_title_label.set_halign(Align::Start);
        page_title_label.set_hexpand(true);
        page_title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let right_controls = build_window_controls(&window, &zoom, true);

        content_header.append(&back_btn);
        content_header.append(&fwd_btn);
        content_header.append(&page_title_label);
        content_header.append(&right_controls);
        content_handle.set_child(Some(&content_header));
        content_pane.append(&content_handle);

        let apply_header_button_layout = {
            let left_c = left_controls.clone();
            let spacer_c = sidebar_top_spacer.clone();
            let right_c = right_controls.clone();
            Rc::new(move |layout: WindowButtonLayout| {
                let is_right = layout == WindowButtonLayout::RightStandard;
                left_c.set_visible(!is_right);
                spacer_c.set_visible(is_right);
                right_c.set_visible(is_right);
            })
        };
        apply_header_button_layout(ctrl.config.borrow().windows.button_layout);
        *ctrl.button_layout_cb.borrow_mut() = Some(apply_header_button_layout);

        let stack = Stack::new();
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(210);
        stack.set_hhomogeneous(true);
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        // Search results page
        let search_results_outer = GtkBox::new(Orientation::Vertical, 0);
        search_results_outer.set_hexpand(true);
        let search_results_col = GtkBox::new(Orientation::Vertical, 4);
        search_results_col.add_css_class("settings-content-clamp");
        search_results_col.set_hexpand(true);
        search_results_outer.append(&search_results_col);
        let search_results_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(PolicyType::External)
            .vscrollbar_policy(PolicyType::Automatic)
            .propagate_natural_width(false)
            .hexpand(true)
            .vexpand(true)
            .child(&search_results_outer)
            .build();
        stack.add_named(&search_results_scroll, Some("__search__"));

        content_pane.append(&stack);
        content_pane.append(&status_bar);

        let built_pages: Rc<RefCell<HashMap<String, ScrolledWindow>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let history = Rc::new(RefCell::new(NavigationHistory::default()));
        let active_page_id = Rc::new(RefCell::new(String::new()));
        let suppress_nav_signal = Rc::new(RefCell::new(false));
        let nav_rows_rc = Rc::new(nav_rows);

        let navigate_core: Rc<dyn Fn(&str, bool, Option<&str>)> = {
            let ctrl = Rc::clone(&ctrl);
            let stack = stack.clone();
            let title_lbl = page_title_label.clone();
            let nav_list = nav_list.clone();
            let nav_rows = Rc::clone(&nav_rows_rc);
            let about_btn_c = about_footer_btn.clone();
            let profile_btn_c = profile_card_btn.clone();
            let built_pages = Rc::clone(&built_pages);
            let history = Rc::clone(&history);
            let back_btn = back_btn.clone();
            let fwd_btn = fwd_btn.clone();
            let active_id = Rc::clone(&active_page_id);
            let suppress = Rc::clone(&suppress_nav_signal);

            Rc::new(move |raw_id: &str, record_history: bool, highlight: Option<&str>| {
                let Some(cat) = find_category(raw_id) else {
                    return;
                };
                let id = cat.id;
                let was_same = active_id.borrow().as_str() == id;
                // Leaving a category or re-clicking it resets any nested drill-down subpage cleanly.
                let _ = ctrl.try_pop_subpage();
                if was_same && highlight.is_none() {
                    title_lbl.set_text(cat.title);
                    back_btn.set_sensitive(history.borrow().can_go_back());
                    return;
                }

                if !built_pages.borrow().contains_key(id) {
                    let widget = pages::build_page(id, Rc::clone(&ctrl));
                    stack.add_named(&widget, Some(id));
                    built_pages.borrow_mut().insert(id.to_string(), widget);
                }

                stack.set_visible_child_name(id);
                title_lbl.set_text(cat.title);
                *active_id.borrow_mut() = id.to_string();

                if record_history {
                    history.borrow_mut().visit(id);
                }
                back_btn.set_sensitive(history.borrow().can_go_back());
                fwd_btn.set_sensitive(history.borrow().can_go_forward());

                *suppress.borrow_mut() = true;
                if id == PROFILE_CATEGORY.id {
                    nav_list.unselect_all();
                    about_btn_c.remove_css_class("active");
                    profile_btn_c.add_css_class("active");
                } else if id == ABOUT_CATEGORY.id {
                    nav_list.unselect_all();
                    profile_btn_c.remove_css_class("active");
                    about_btn_c.add_css_class("active");
                } else {
                    profile_btn_c.remove_css_class("active");
                    about_btn_c.remove_css_class("active");
                    if let Some((row, _)) = nav_rows.iter().find(|(_, c)| c.id == id) {
                        nav_list.select_row(Some(row));
                    }
                }
                *suppress.borrow_mut() = false;

                if ctrl.config.borrow().session.last_settings_page != id {
                    ctrl.config.borrow_mut().session.last_settings_page = id.to_string();
                    ctrl.persist_silent();
                }

                if let Some(setting_name) = highlight {
                    ctrl.set_status_info(&format!("{} → {setting_name}", cat.title));
                }
            })
        };

        {
            let nav_fn = Rc::clone(&navigate_core);
            let search_c = search.clone();
            *ctrl.navigate_cb.borrow_mut() = Some(Rc::new(move |id, highlight| {
                if !search_c.text().is_empty() {
                    search_c.set_text("");
                }
                nav_fn(id, true, highlight);
            }));
        }
        {
            let ctrl_c = Rc::clone(&ctrl);
            let stack_c = stack.clone();
            let built_c = Rc::clone(&built_pages);
            let active_c = Rc::clone(&active_page_id);
            *ctrl.rebuild_page_cb.borrow_mut() = Some(Rc::new(move |raw_id| {
                let Some(cat) = find_category(raw_id) else {
                    return;
                };
                let id = cat.id;
                let ctrl_idle = Rc::clone(&ctrl_c);
                let stack_idle = stack_c.clone();
                let built_idle = Rc::clone(&built_c);
                let active_idle = Rc::clone(&active_c);
                glib::idle_add_local_once(move || {
                    let prev_tr = stack_idle.transition_type();
                    stack_idle.set_transition_type(StackTransitionType::None);
                    if let Some(old) = built_idle.borrow_mut().remove(id) {
                        stack_idle.remove(&old);
                    }
                    let fresh = pages::build_page(id, Rc::clone(&ctrl_idle));
                    stack_idle.add_named(&fresh, Some(id));
                    built_idle.borrow_mut().insert(id.to_string(), fresh);
                    if active_idle.borrow().as_str() == id {
                        stack_idle.set_visible_child_name(id);
                    }
                    stack_idle.set_transition_type(prev_tr);
                });
            }));
        }

        // Sidebar selection
        {
            let nav_fn = Rc::clone(&navigate_core);
            let suppress = Rc::clone(&suppress_nav_signal);
            let search_c = search.clone();
            nav_list.connect_row_selected(move |_, row| {
                if *suppress.borrow() {
                    return;
                }
                if let Some(row) = row {
                    let id = row.widget_name();
                    if !search_c.text().is_empty() {
                        search_c.set_text("");
                    }
                    nav_fn(id.as_str(), true, None);
                }
            });
        }

        // Profile card click (Apple Account / iCloud style top entry)
        {
            let nav_fn = Rc::clone(&navigate_core);
            let search_c = search.clone();
            profile_card_btn.connect_clicked(move |_| {
                if !search_c.text().is_empty() {
                    search_c.set_text("");
                }
                nav_fn(PROFILE_CATEGORY.id, true, None);
            });
        }

        // About footer click
        {
            let nav_fn = Rc::clone(&navigate_core);
            let search_c = search.clone();
            about_footer_btn.connect_clicked(move |_| {
                if !search_c.text().is_empty() {
                    search_c.set_text("");
                }
                nav_fn(ABOUT_CATEGORY.id, true, None);
            });
        }

        {
            let title_lbl_c = page_title_label.clone();
            let active_c = Rc::clone(&active_page_id);
            let history_c = Rc::clone(&history);
            let back_c = back_btn.clone();
            *ctrl.subpage_header_cb.borrow_mut() = Some(Rc::new(move |sub_title| {
                if let Some(st) = sub_title {
                    title_lbl_c.set_text(st);
                    back_c.set_sensitive(true);
                } else {
                    let active = active_c.borrow().clone();
                    if let Some(cat) = find_category(&active) {
                        title_lbl_c.set_text(cat.title);
                    }
                    back_c.set_sensitive(history_c.borrow().can_go_back());
                }
            }));
        }

        // Back & Forward buttons
        {
            let history_c = Rc::clone(&history);
            let nav_fn = Rc::clone(&navigate_core);
            let back_c = back_btn.clone();
            let fwd_c = fwd_btn.clone();
            let search_c = search.clone();
            let ctrl_c = Rc::clone(&ctrl);
            back_btn.connect_clicked(move |_| {
                if !search_c.text().is_empty() {
                    search_c.set_text("");
                    return;
                }
                if ctrl_c.try_pop_subpage() {
                    back_c.set_sensitive(history_c.borrow().can_go_back());
                    fwd_c.set_sensitive(history_c.borrow().can_go_forward());
                    return;
                }
                if let Some(prev) = history_c.borrow_mut().go_back() {
                    nav_fn(&prev, false, None);
                }
                back_c.set_sensitive(history_c.borrow().can_go_back());
                fwd_c.set_sensitive(history_c.borrow().can_go_forward());
            });
        }
        {
            let history_c = Rc::clone(&history);
            let nav_fn = Rc::clone(&navigate_core);
            let back_c = back_btn.clone();
            let fwd_c = fwd_btn.clone();
            let search_c = search.clone();
            fwd_btn.connect_clicked(move |_| {
                if !search_c.text().is_empty() {
                    search_c.set_text("");
                    return;
                }
                if let Some(next) = history_c.borrow_mut().go_forward() {
                    nav_fn(&next, false, None);
                }
                back_c.set_sensitive(history_c.borrow().can_go_back());
                fwd_c.set_sensitive(history_c.borrow().can_go_forward());
            });
        }

        // Keyboard shortcuts: Ctrl+F, Escape, Alt+Left, Alt+Right
        {
            let key_ctrl = EventControllerKey::new();
            let entry = search.clone();
            let history_c = Rc::clone(&history);
            let nav_fn = Rc::clone(&navigate_core);
            let back_c = back_btn.clone();
            let fwd_c = fwd_btn.clone();
            let ctrl_c = Rc::clone(&ctrl);
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if mods.contains(gdk::ModifierType::CONTROL_MASK)
                    && matches!(key, gdk::Key::f | gdk::Key::F)
                {
                    entry.grab_focus();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Escape {
                    if !entry.text().is_empty() {
                        entry.set_text("");
                        return glib::Propagation::Stop;
                    }
                    if ctrl_c.try_pop_subpage() {
                        back_c.set_sensitive(history_c.borrow().can_go_back());
                        return glib::Propagation::Stop;
                    }
                }
                if mods.contains(gdk::ModifierType::ALT_MASK) && key == gdk::Key::Left {
                    if ctrl_c.try_pop_subpage() {
                        back_c.set_sensitive(history_c.borrow().can_go_back());
                        return glib::Propagation::Stop;
                    }
                    if let Some(prev) = history_c.borrow_mut().go_back() {
                        nav_fn(&prev, false, None);
                        back_c.set_sensitive(history_c.borrow().can_go_back());
                        fwd_c.set_sensitive(history_c.borrow().can_go_forward());
                        return glib::Propagation::Stop;
                    }
                }
                if mods.contains(gdk::ModifierType::ALT_MASK) && key == gdk::Key::Right {
                    if let Some(next) = history_c.borrow_mut().go_forward() {
                        nav_fn(&next, false, None);
                        back_c.set_sensitive(history_c.borrow().can_go_back());
                        fwd_c.set_sensitive(history_c.borrow().can_go_forward());
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        // Global Search
        {
            let nav_rows_c = Rc::clone(&nav_rows_rc);
            let sep_rows_c = sep_rows.clone();
            let stack_c = stack.clone();
            let title_c = page_title_label.clone();
            let results_col = search_results_col.clone();
            let active_c = Rc::clone(&active_page_id);
            let nav_fn = Rc::clone(&navigate_core);
            let search_entry_c = search.clone();

            search.connect_search_changed(move |entry| {
                let raw = entry.text();
                let q = raw.trim().to_ascii_lowercase();

                for (row, cat) in nav_rows_c.iter() {
                    let visible = q.is_empty()
                        || cat.title.to_ascii_lowercase().contains(&q)
                        || cat.description.to_ascii_lowercase().contains(&q)
                        || cat.keywords.contains(&q);
                    row.set_visible(visible);
                }
                for sep in &sep_rows_c {
                    sep.set_visible(q.is_empty());
                }

                while let Some(child) = results_col.first_child() {
                    results_col.remove(&child);
                }

                if q.is_empty() {
                    let active = active_c.borrow().clone();
                    if let Some(cat) = find_category(&active) {
                        stack_c.set_visible_child_name(cat.id);
                        title_c.set_text(cat.title);
                    }
                    return;
                }

                title_c.set_text(&format!("Search: {}", raw.trim()));
                let hits = search_settings(&q);

                let heading = section_heading(&format!(
                    "{} matching setting{}",
                    hits.len(),
                    if hits.len() == 1 { "" } else { "s" }
                ));
                results_col.append(&heading);

                let card = boxed_card();
                if hits.is_empty() {
                    let empty = Label::new(Some(
                        "No matching settings found. Try wifi, wallpaper, blur, brightness, sound, or battery.",
                    ));
                    empty.add_css_class("settings-row-desc");
                    empty.set_margin_top(14);
                    empty.set_margin_bottom(14);
                    empty.set_margin_start(14);
                    empty.set_margin_end(14);
                    empty.set_wrap(true);
                    card.append(&empty);
                } else {
                    for (idx, hit) in hits.iter().take(20).enumerate() {
                        if idx > 0 {
                            card.append(&row_separator());
                        }
                        let btn = Button::new();
                        btn.add_css_class("search-hit-btn");

                        let row = GtkBox::new(Orientation::Horizontal, 10);
                        row.set_valign(Align::Center);
                        let text = GtkBox::new(Orientation::Vertical, 2);
                        text.set_hexpand(true);

                        let name_lbl = Label::new(Some(hit.setting.name));
                        name_lbl.add_css_class("settings-row-title");
                        name_lbl.set_halign(Align::Start);

                        let desc_lbl = Label::new(Some(hit.setting.description));
                        desc_lbl.add_css_class("settings-row-desc");
                        desc_lbl.set_halign(Align::Start);
                        desc_lbl.set_wrap(true);

                        text.append(&name_lbl);
                        text.append(&desc_lbl);

                        let cat_pill = Label::new(Some(hit.setting.category_title));
                        cat_pill.add_css_class("settings-badge");
                        cat_pill.set_valign(Align::Center);

                        row.append(&text);
                        row.append(&cat_pill);
                        btn.set_child(Some(&row));

                        let nav_click = Rc::clone(&nav_fn);
                        let entry_click = search_entry_c.clone();
                        let target_cat = hit.setting.category_id;
                        let target_name = hit.setting.name;
                        btn.connect_clicked(move |_| {
                            entry_click.set_text("");
                            nav_click(target_cat, true, Some(target_name));
                        });
                        card.append(&btn);
                    }
                }
                results_col.append(&card);
                stack_c.set_visible_child_name("__search__");
            });
        }

        split.append(&sidebar);
        split.append(&content_pane);
        window.set_child(Some(&split));

        // Subscribe to live compositor DesktopSnapshot updates so UI style changes made
        // externally (e.g. via IPC or another client) stay live-synced in NEON Settings.
        if ui_style_override.is_none() {
            let (snap_tx, snap_rx) = std::sync::mpsc::channel::<DesktopSnapshot>();
            let sock = ipc_socket.clone();
            std::thread::spawn(move || {
                loop {
                    let Ok(mut client) = IpcClient::connect(&sock) else {
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    };
                    if let Ok(IpcResult::Ok {
                        payload: IpcPayload::State { snapshot },
                    }) = client.request(IpcRequest::GetState)
                        && snap_tx.send(snapshot).is_err()
                    {
                        return;
                    }
                    if client.subscribe(vec![EventTopic::Effects]).is_err() {
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    let _ = client.set_read_timeout(None);
                    while let Ok(msg) = client.read_next_message() {
                        if let IpcServerMessage::Event {
                            event: IpcEvent::StateChanged { snapshot },
                            ..
                        } = msg
                            && snap_tx.send(snapshot).is_err()
                        {
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            });

            let ctrl_sync = Rc::clone(&ctrl);
            let win_weak = window.downgrade();
            glib::timeout_add_local(Duration::from_millis(250), move || {
                if win_weak.upgrade().is_none() {
                    return glib::ControlFlow::Break;
                }
                let mut latest: Option<DesktopSnapshot> = None;
                while let Ok(snap) = snap_rx.try_recv() {
                    latest = Some(snap);
                }
                if let Some(snap) = latest {
                    ctrl_sync.sync_from_snapshot(&snap);
                }
                glib::ControlFlow::Continue
            });
        }

        // Present the window IMMEDIATELY, then build the initial page on the first frame
        // so opening Settings from the Dock or App Drawer feels instantaneous!
        window.present();
        let nav_init = Rc::clone(&navigate_core);
        glib::idle_add_local_once(move || {
            nav_init(&initial_page, true, None);
        });
    });

    app.run_with_args::<&str>(&[]);
}
