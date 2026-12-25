//! Entrypoint for `neon-shell` — NEON DE's custom Rust + GTK4 Wayland desktop shell.

mod context_menu;
mod desktop_apps;
mod dock;
mod dock_preview;
mod dock_wave_slot;
mod dynamic_island;
mod file_ops;
mod ipc_bridge;
mod island_data;
mod island_visuals;
mod notification_center;
mod notifications;
mod overview;
mod panel;
mod polkit_dialog;
mod power_menu;
mod qs_icons;
mod quick_look;
mod quick_settings;
mod screenshot_ui;
mod sleep_timer;
mod spotlight;
mod spotlight_engine;
mod style;
mod wallpaper;
mod workspaces_panel;

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use clap::Parser;
use gtk4::{Application, gio, glib, prelude::*};
use neon_system::{
    clipboard::{ClipboardStore, start_clipboard_monitor},
    notifications::{
        NotificationAction, NotificationEvent, NotificationStore, NotificationUrgency,
        start_notification_daemon,
    },
    polkit::{PolkitAgentState, start_polkit_agent},
    previewer::{PreviewerCommand, start_previewer_daemon},
    start_system_monitor,
    tray::{TrayEvent, start_tray_service},
};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::{
    context_menu::ContextMenuOverlay,
    desktop_apps::{
        discover_applications, select_default_favorites, set_live_cursor_config,
        set_live_xwayland_display,
    },
    dock::Dock,
    dock_preview::DockPreviewPopup,
    dynamic_island::DynamicIsland,
    ipc_bridge::{ShellIpcUpdate, resolve_ipc_socket_path, start_ipc_bridge},
    notification_center::NotificationCenterPanel,
    notifications::NotificationOverlay,
    overview::Overview,
    panel::TopPanel,
    polkit_dialog::PolkitDialog,
    power_menu::PowerMenuOverlay,
    quick_look::QuickLookOverlay,
    quick_settings::QuickSettingsPanel,
    screenshot_ui::ScreenshotOverlay,
    spotlight::{
        SpotlightControlCmd, SpotlightOverlay, send_spotlight_control,
        start_spotlight_control_listener,
    },
    wallpaper::WallpaperLayer,
    workspaces_panel::WorkspacesPanel,
};

#[derive(Debug, Parser)]
#[command(name = "neon-shell", version, about)]
struct Cli {
    /// Explicit path to `neon-compositor`'s IPC Unix socket.
    #[arg(long)]
    ipc_socket: Option<PathBuf>,

    /// Open Quick Settings immediately on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_quick_settings: bool,

    /// Open a Quick Settings dropdown ("wifi" or "bluetooth") on startup (for UI verification).
    #[arg(long, hide = true)]
    open_qs_dropdown: Option<String>,

    /// Open fullscreen Power Menu immediately on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_power_menu: bool,

    /// Open Screenshot & Screen Record overlay on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_screenshot_ui: bool,

    /// Switch Screenshot overlay into Screen Record mode on startup (for UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    screenshot_record_mode: bool,

    /// Open left-edge Workspaces Sidebar immediately on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_workspaces: bool,

    /// Open the floating App Drawer immediately on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_overview: bool,

    /// Open a specific context menu on startup for automated UI verification
    /// (`desktop`, `desktop-sub`, `file`, `dock`, `dock-app`, `window`, `panel`, `panel-sub`).
    #[arg(long, hide = true)]
    open_context_menu: Option<String>,

    /// Open a preview PolicyKit authentication dialog on startup (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_polkit_test: bool,

    /// Open Notification Center on startup with sample notifications (for UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_notifications: bool,

    /// Push sample floating notification popup toasts on startup (for UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_toasts_test: bool,

    /// Force Combined Bottom Taskbar + Dynamic Island mode (for automated UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    force_combined_mode: bool,

    /// Preview a Dynamic Island state (`compact`, `media`, `notif`, `recording`, `idle`).
    #[arg(long, hide = true)]
    open_island_test: Option<String>,

    /// Open the frosted-glass Dock Hover Live Window Preview on startup (for UI verification).
    #[arg(long, hide = true, default_value_t = false)]
    open_dock_preview_test: bool,

    /// Toggle NEON Spotlight in the already-running `neon-shell` instance and exit.
    #[arg(long, default_value_t = false)]
    toggle_spotlight: bool,

    /// Open NEON Spotlight immediately on startup (optionally pre-filled with a query).
    #[arg(long, hide = true, default_value_t = false)]
    open_spotlight: bool,

    /// Send a Spotlight search query to the running `neon-shell` instance and exit.
    #[arg(long)]
    spotlight_query: Option<String>,

    /// Run ONLY the NEON Spotlight overlay + control socket (without spawning dock/panel/wallpaper).
    #[arg(long, default_value_t = false)]
    spotlight_only: bool,

    /// Disable registering the PolicyKit1 AuthenticationAgent with polkitd (for nested tests).
    #[arg(long, hide = true, default_value_t = false)]
    no_polkit: bool,

    /// Override desktop UI style (`macos` or `android`) for automated UI verification.
    #[arg(long, hide = true)]
    ui_style: Option<String>,
}

fn main() {
    // Prefer GTK4's Cairo GSK renderer when the user has not explicitly overridden `GSK_RENDERER`.
    // GTK 4.22's default Vulkan renderer uses single-sample shaders on rounded rectangles and 1px
    // borders (producing jagged dotted corners on 1x displays), whereas Cairo uses 256-level
    // analytic scanline anti-aliasing across every card, pill, border, slider, and switch.
    // SAFETY: Invoked at the very start of `main()` before any worker threads or GTK init.
    // Disable GTK4/libadwaita D-Bus portal queries inside the desktop shell itself so `neon-shell`
    // can never block on `xdg-desktop-portal` startup during login (user apps launched from the
    // shell have these stripped so they retain normal XDG Desktop Portal integration).
    unsafe {
        if std::env::var_os("GSK_RENDERER").is_none() {
            std::env::set_var("GSK_RENDERER", "cairo");
        }
        if std::env::var_os("FREETYPE_PROPERTIES").is_none() {
            std::env::set_var(
                "FREETYPE_PROPERTIES",
                neon_system::portals::NEON_FREETYPE_PROPERTIES,
            );
        }
        if std::env::var_os("GTK_USE_PORTAL").is_none() {
            std::env::set_var("GTK_USE_PORTAL", "0");
        }
        if std::env::var_os("ADW_DISABLE_PORTAL").is_none() {
            std::env::set_var("ADW_DISABLE_PORTAL", "1");
        }
        match std::env::var("GDK_DEBUG") {
            Ok(existing) if existing.split(',').any(|tok| tok.trim() == "no-portals") => {}
            Ok(existing) if !existing.trim().is_empty() => {
                std::env::set_var("GDK_DEBUG", format!("{existing},no-portals"));
            }
            _ => {
                std::env::set_var("GDK_DEBUG", "no-portals");
            }
        }
    }

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("neon_shell=info,neon_ipc=info,neon_system=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();

    let cli = Cli::parse();
    if cli.toggle_spotlight {
        if let Err(err) = send_spotlight_control("toggle") {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(ref q) = cli.spotlight_query {
        if let Err(err) = send_spotlight_control(&format!("query:{q}")) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }
    let open_spotlight_on_start = cli.open_spotlight;
    let spotlight_only = cli.spotlight_only;
    let open_qs_on_start = cli.open_quick_settings;
    let open_qs_dropdown = cli.open_qs_dropdown.clone();
    let open_pm_on_start = cli.open_power_menu;
    let open_shot_on_start = cli.open_screenshot_ui;
    let shot_record_mode = cli.screenshot_record_mode;
    let open_ws_on_start = cli.open_workspaces;
    let open_overview_on_start = cli.open_overview;
    let open_ctx_on_start = cli.open_context_menu.clone();
    let open_polkit_on_start = cli.open_polkit_test;
    let open_notif_on_start = cli.open_notifications;
    let open_toasts_on_start = cli.open_toasts_test;
    let force_combined_mode = cli.force_combined_mode;
    let open_island_on_start = cli.open_island_test.clone();
    let open_dock_preview_on_start = cli.open_dock_preview_test;
    let no_polkit = cli.no_polkit;
    let ui_style_override: Option<&'static str> = cli
        .ui_style
        .as_deref()
        .map(neon_config::normalize_ui_style);
    let socket_path = resolve_ipc_socket_path(cli.ipc_socket);
    info!(ipc_socket = %socket_path.display(), "Starting NEON DE Desktop Shell");

    let notif_store = Arc::new(NotificationStore::new());
    let notif_rx = notif_store.subscribe();

    let notif_daemon = if spotlight_only {
        None
    } else {
        match start_notification_daemon(Arc::clone(&notif_store), None) {
            Ok(handle) => Some(handle),
            Err(err) => {
                warn!(%err, "Notification D-Bus daemon could not bind; continuing with in-process store");
                None
            }
        }
    };

    let polkit_state = Arc::new(PolkitAgentState::new());
    let polkit_rx = polkit_state.subscribe();
    let polkit_agent = if spotlight_only || no_polkit || open_polkit_on_start {
        None
    } else {
        match start_polkit_agent(Arc::clone(&polkit_state)) {
            Ok(handle) => Some(handle),
            Err(err) => {
                warn!(%err, "PolicyKit1 AuthenticationAgent did not register; privileged prompts may be unavailable");
                None
            }
        }
    };

    let (previewer_daemon, previewer_rx) = if spotlight_only {
        (None, None)
    } else {
        match start_previewer_daemon(None) {
            Ok((handle, rx)) => (Some(handle), Some(rx)),
            Err(err) => {
                warn!(%err, "NautilusPreviewer2 Quick Look D-Bus service could not bind");
                (None, None)
            }
        }
    };

    let (sys_tx, sys_rx) = start_system_monitor(Duration::from_secs(2));
    let (tray_tx, tray_rx) = start_tray_service();
    let clipboard_store = Arc::new(ClipboardStore::new());
    let clipboard_rx = start_clipboard_monitor(Arc::clone(&clipboard_store));
    let spotlight_ctrl_rx = start_spotlight_control_listener();

    let app = Application::builder()
        .application_id("org.neonde.shell")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let notif_rx = std::cell::RefCell::new(Some(notif_rx));
    let polkit_rx = std::cell::RefCell::new(Some(polkit_rx));
    let polkit_state_ui = Arc::clone(&polkit_state);
    let previewer_rx = std::cell::RefCell::new(previewer_rx);
    let previewer_handle_ui = previewer_daemon.clone();
    let ql_shutdown_ref: Rc<RefCell<Option<QuickLookOverlay>>> = Rc::new(RefCell::new(None));
    let ql_for_shutdown = Rc::clone(&ql_shutdown_ref);
    let sys_rx = std::cell::RefCell::new(Some(sys_rx));
    let tray_rx = std::cell::RefCell::new(Some(tray_rx));
    let clipboard_rx = std::cell::RefCell::new(Some(clipboard_rx));
    let spotlight_ctrl_rx = std::cell::RefCell::new(Some(spotlight_ctrl_rx));
    let clipboard_store_ui = Arc::clone(&clipboard_store);

    app.connect_activate(move |app| {
        let activate_started = std::time::Instant::now();
        let cfg_path = neon_config::default_config_path();
        let startup_cfg = neon_config::load_or_default(&cfg_path);
        let initial_ui_style = ui_style_override
            .unwrap_or_else(|| neon_config::normalize_ui_style(&startup_cfg.appearance.ui_style));
        let initial_is_android = initial_ui_style == "android";
        let initial_is_light = matches!(startup_cfg.appearance.theme, neon_config::ThemeMode::NeonLight);

        let mut startup_appearance = neon_ipc::AppearanceInfo {
            protocol_rev: 0,
            theme: match startup_cfg.appearance.theme {
                neon_config::ThemeMode::NeonLight => "neon_light".into(),
                neon_config::ThemeMode::Auto => "auto".into(),
                neon_config::ThemeMode::NeonDark => "neon_dark".into(),
            },
            accent_color: startup_cfg.appearance.accent_color.clone(),
            wallpaper: startup_cfg.appearance.wallpaper_path.clone(),
            reduce_blur: startup_cfg.appearance.reduce_blur,
            cursor_theme: Some(startup_cfg.appearance.cursor_theme.clone()),
            cursor_size: Some(startup_cfg.appearance.cursor_size),
            font_family: Some(startup_cfg.appearance.font_family.clone()),
            font_size: Some(startup_cfg.appearance.font_size.clamp(8, 24)),
            font_scale: Some(
                (startup_cfg.appearance.font_scale * startup_cfg.privacy_accessibility.text_scale)
                    .clamp(0.75, 2.0),
            ),
            ..Default::default()
        };
        ipc_bridge::overlay_legacy_appearance(&mut startup_appearance, &startup_cfg);
        startup_appearance.ui_style = initial_ui_style.into();
        let mut startup_effects = neon_ipc::EffectsInfo {
            enabled: startup_cfg.effects.enabled,
            reduced_motion: startup_cfg.effects.reduced_motion,
            speed_scale: startup_cfg.effects.speed_scale,
            ..Default::default()
        };
        ipc_bridge::overlay_legacy_effects(&mut startup_effects, 0, &startup_cfg);

        // Compile & apply the real configured CSS theme ONCE up front instead of parsing dark CSS,
        // building 14 windows, and immediately restyling the whole widget tree for light mode.
        let mut theme_ctrl = style::ShellThemeController::init_with(&startup_appearance, &startup_effects);

        let initial_apps = discover_applications();
        info!(
            app_count = initial_apps.len(),
            "Discovered installed XDG desktop applications"
        );
        let favorites = select_default_favorites(&initial_apps);
        let shared_apps = Rc::new(RefCell::new(initial_apps));

        let (ipc_sender, update_rx) = start_ipc_bridge(socket_path.clone());

        if spotlight_only {
            let latest_windows: Rc<RefCell<Vec<neon_ipc::WindowInfo>>> =
                Rc::new(RefCell::new(Vec::new()));
            let spotlight = SpotlightOverlay::build(
                app,
                Rc::clone(&shared_apps),
                Rc::clone(&latest_windows),
                Arc::clone(&clipboard_store_ui),
                ipc_sender.clone(),
                sys_tx.clone(),
            );
            if open_spotlight_on_start {
                let sl_open = spotlight.clone();
                glib::timeout_add_local_once(Duration::from_millis(250), move || {
                    sl_open.open();
                });
            }
            let spotlight_ctrl_rx_local = spotlight_ctrl_rx.borrow_mut().take();
            let sys_rx_local = sys_rx.borrow_mut().take();
            spotlight.set_ui_style(initial_is_android);
            let mut last_ui_style_android: Option<bool> = Some(initial_is_android);
            let mut last_cfg_stamp: Option<(Option<std::time::SystemTime>, u64, u64)> = None;
            let mut last_cfg: Option<neon_config::NeonConfig> = None;
            let mut last_raw_snap: Option<neon_ipc::DesktopSnapshot> = None;
            let mut legacy_poll_ticks: u32 = 0;
            glib::timeout_add_local(Duration::from_millis(50), move || {
                use std::os::unix::fs::MetadataExt;
                let mut apply_spotlight_snapshot =
                    |raw_snapshot: std::borrow::Cow<'_, neon_ipc::DesktopSnapshot>,
                     only_if_cfg_changed: bool| {
                        let rev = raw_snapshot.appearance.protocol_rev;
                        let need_legacy = rev < neon_ipc::APPEARANCE_PROTOCOL_REV;
                        if need_legacy {
                            let cur_stamp = std::fs::metadata(&cfg_path)
                                .ok()
                                .map(|m| (m.modified().ok(), m.ino(), m.len()));
                            let changed = last_cfg.is_none() || last_cfg_stamp != cur_stamp;
                            if only_if_cfg_changed && !changed {
                                return;
                            }
                            if changed {
                                last_cfg_stamp = cur_stamp;
                                last_cfg = Some(neon_config::load_or_default(&cfg_path));
                            }
                        } else if only_if_cfg_changed {
                            return;
                        }
                        let mut snapshot = raw_snapshot.into_owned();
                        if need_legacy
                            && let Some(ref cfg) = last_cfg
                        {
                            ipc_bridge::overlay_legacy_appearance(&mut snapshot.appearance, cfg);
                            ipc_bridge::overlay_legacy_effects(
                                &mut snapshot.effects,
                                snapshot.appearance.protocol_rev,
                                cfg,
                            );
                        }
                        if let Some(forced_style) = ui_style_override {
                            snapshot.appearance.ui_style = forced_style.into();
                        } else {
                            snapshot.appearance.ui_style =
                                neon_config::normalize_ui_style(&snapshot.appearance.ui_style)
                                    .into();
                        }
                        let is_android = snapshot.appearance.ui_style == "android";
                        *latest_windows.borrow_mut() = snapshot.windows.clone();
                        set_live_xwayland_display(snapshot.xwayland_display.as_deref());
                        theme_ctrl.apply_if_changed(&snapshot.appearance, &snapshot.effects);
                        if last_ui_style_android != Some(is_android) {
                            last_ui_style_android = Some(is_android);
                            spotlight.set_ui_style(is_android);
                        }
                        spotlight.update_snapshot(&snapshot);
                    };

                let mut pending_snap: Option<neon_ipc::DesktopSnapshot> = None;
                while let Ok(update) = update_rx.try_recv() {
                    match update {
                        ShellIpcUpdate::Snapshot(snapshot) => {
                            pending_snap = Some(snapshot);
                        }
                        ShellIpcUpdate::SpotlightToggleRequested => {
                            if let Some(snapshot) = pending_snap.take() {
                                if snapshot.appearance.protocol_rev
                                    < neon_ipc::APPEARANCE_PROTOCOL_REV
                                {
                                    last_raw_snap = Some(snapshot.clone());
                                } else {
                                    last_raw_snap = None;
                                }
                                apply_spotlight_snapshot(std::borrow::Cow::Owned(snapshot), false);
                            }
                            spotlight.toggle();
                        }
                        _ => {}
                    }
                }
                if let Some(snapshot) = pending_snap.take() {
                    if snapshot.appearance.protocol_rev < neon_ipc::APPEARANCE_PROTOCOL_REV {
                        last_raw_snap = Some(snapshot.clone());
                    } else {
                        last_raw_snap = None;
                    }
                    apply_spotlight_snapshot(std::borrow::Cow::Owned(snapshot), false);
                }
                legacy_poll_ticks = legacy_poll_ticks.wrapping_add(1);
                if legacy_poll_ticks.is_multiple_of(8)
                    && let Some(ref raw_snap) = last_raw_snap
                {
                    apply_spotlight_snapshot(std::borrow::Cow::Borrowed(raw_snap), true);
                }
                if let Some(rx) = sys_rx_local.as_ref() {
                    let mut latest_sys = None;
                    while let Ok(sys_snap) = rx.try_recv() {
                        latest_sys = Some(sys_snap);
                    }
                    if let Some(sys_snap) = latest_sys {
                        spotlight.update_system(&sys_snap);
                    }
                }
                if let Some(rx) = spotlight_ctrl_rx_local.as_ref() {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            SpotlightControlCmd::Toggle => spotlight.toggle(),
                            SpotlightControlCmd::Open => spotlight.open(),
                            SpotlightControlCmd::Close => spotlight.close(),
                            SpotlightControlCmd::OpenWithQuery(q) => {
                                spotlight.open_with_query(Some(&q));
                            }
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
            return;
        }

        // System-wide macOS right-click context menu overlay (Desktop, Files, Dock, Panel, Windows).
        let context_menu = ContextMenuOverlay::build(
            app,
            Rc::clone(&shared_apps),
            ipc_sender.clone(),
            sys_tx.clone(),
        );

        let latest_windows: Rc<RefCell<Vec<neon_ipc::WindowInfo>>> = Rc::new(RefCell::new(Vec::new()));

        // Background wallpaper layer renders behind all desktop windows & panels, loading the
        // user's real configured wallpaper directly on first paint without decoding a throwaway default.
        let wallpaper_layer = WallpaperLayer::build(
            app,
            context_menu.clone(),
            ipc_sender.clone(),
            startup_appearance.wallpaper.as_deref(),
            initial_is_light,
        );
        let screenshot_overlay =
            ScreenshotOverlay::build(app, ipc_sender.clone(), Arc::clone(&notif_store));
        let toast_overlay = NotificationOverlay::build(
            app,
            Arc::clone(&notif_store),
            ipc_sender.clone(),
            Rc::clone(&latest_windows),
        );
        let notification_center = NotificationCenterPanel::build(
            app,
            ipc_sender.clone(),
            Arc::clone(&notif_store),
            toast_overlay.clone(),
            Rc::clone(&latest_windows),
        );
        let dynamic_island = DynamicIsland::build(
            app,
            ipc_sender.clone(),
            sys_tx.clone(),
            Arc::clone(&notif_store),
            Arc::clone(&clipboard_store_ui),
            Rc::clone(&latest_windows),
        );
        let polkit_dialog = PolkitDialog::build(app, Arc::clone(&polkit_state_ui));
        let power_menu = PowerMenuOverlay::build(app, ipc_sender.clone(), sys_tx.clone());
        let quick_settings = QuickSettingsPanel::build(
            app,
            ipc_sender.clone(),
            sys_tx.clone(),
            Arc::clone(&notif_store),
            toast_overlay.clone(),
            power_menu.clone(),
            Rc::clone(&latest_windows),
        );
        if open_qs_on_start || open_qs_dropdown.is_some() {
            let qs_open = quick_settings.clone();
            let dd_choice = open_qs_dropdown.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                qs_open.open();
                if let Some(which) = dd_choice {
                    let qs_dd = qs_open.clone();
                    glib::timeout_add_local_once(Duration::from_millis(260), move || {
                        qs_dd.open_dropdown_for_test(&which);
                    });
                }
            });
        }
        if open_notif_on_start {
            let nc_open = notification_center.clone();
            let st_seed = Arc::clone(&notif_store);
            glib::timeout_add_local_once(Duration::from_millis(650), move || {
                st_seed.push_with_meta(
                    0,
                    "Google Chrome".into(),
                    "google-chrome".into(),
                    "ChatGPT response ready".into(),
                    "Finished generating implementation notes for NEON DE.".into(),
                    NotificationUrgency::Normal,
                    60000,
                    vec![
                        NotificationAction {
                            key: "default".into(),
                            label: "Open".into(),
                        },
                        NotificationAction {
                            key: "open_tab".into(),
                            label: "Open Tab".into(),
                        },
                    ],
                    Some("google-chrome".into()),
                    false,
                );
                st_seed.push_with_meta(
                    0,
                    "App Center".into(),
                    "system-software-update".into(),
                    "3 app updates available".into(),
                    "Firefox, Firmware Updater, and core24 are ready to install.".into(),
                    NotificationUrgency::Normal,
                    60000,
                    vec![NotificationAction {
                        key: "update".into(),
                        label: "Update All".into(),
                    }],
                    Some("snap-store".into()),
                    false,
                );
                nc_open.open();
            });
        }
        if open_toasts_on_start {
            let st_toast = Arc::clone(&notif_store);
            glib::timeout_add_local_once(Duration::from_millis(750), move || {
                st_toast.push_with_meta(
                    0,
                    "Google Chrome".into(),
                    "google-chrome".into(),
                    "ChatGPT response ready".into(),
                    "Finished generating implementation notes for NEON DE.".into(),
                    NotificationUrgency::Normal,
                    24000,
                    vec![
                        NotificationAction {
                            key: "open_tab".into(),
                            label: "Open Tab".into(),
                        },
                        NotificationAction {
                            key: "mute".into(),
                            label: "Mute".into(),
                        },
                    ],
                    Some("google-chrome".into()),
                    false,
                );
                st_toast.push_with_meta(
                    0,
                    "Power Manager".into(),
                    "".into(),
                    "Battery critically low (5%)".into(),
                    "Plug in your charger now to avoid losing unsaved work.".into(),
                    NotificationUrgency::Critical,
                    28000,
                    vec![NotificationAction {
                        key: "power_saver".into(),
                        label: "Power Saver".into(),
                    }],
                    None,
                    false,
                );
            });
        }
        if let Some(ref isl_mode) = open_island_on_start {
            let mode_s = isl_mode.clone();
            let isl = dynamic_island.clone();
            glib::timeout_add_local_once(Duration::from_millis(650), move || {
                isl.open_for_test(&mode_s);
            });
        }
        if open_pm_on_start {
            let pm_open = power_menu.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                pm_open.open();
            });
        }
        if open_polkit_on_start {
            let pk_open = polkit_dialog.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                pk_open.open_for_test();
            });
        }
        if open_shot_on_start {
            let shot_open = screenshot_overlay.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                shot_open.open();
                if shot_record_mode {
                    shot_open.set_record_mode_for_test();
                }
            });
        }

        let workspaces_panel = WorkspacesPanel::build(
            app,
            Rc::clone(&shared_apps),
            ipc_sender.clone(),
            context_menu.clone(),
        );
        let spotlight = SpotlightOverlay::build(
            app,
            Rc::clone(&shared_apps),
            Rc::clone(&latest_windows),
            Arc::clone(&clipboard_store_ui),
            ipc_sender.clone(),
            sys_tx.clone(),
        );
        let quick_look = QuickLookOverlay::build(app);
        if let Some(ref handle) = previewer_handle_ui {
            quick_look.attach_dbus_handle(handle.clone());
        }
        *ql_shutdown_ref.borrow_mut() = Some(quick_look.clone());
        if open_spotlight_on_start {
            let sl_open = spotlight.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                sl_open.open();
            });
        }
        if open_ws_on_start {
            let ws_open = workspaces_panel.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                ws_open.open();
            });
        }
        let top_panel = Rc::new(TopPanel::build(
            app,
            ipc_sender.clone(),
            tray_tx.clone(),
            quick_settings.clone(),
            notification_center.clone(),
            workspaces_panel.clone(),
            spotlight.clone(),
            context_menu.clone(),
        ));
        {
            let shot_stop = screenshot_overlay.clone();
            top_panel.set_on_stop_recording(move || {
                shot_stop.stop_recording();
            });
            let shot_stop2 = screenshot_overlay.clone();
            dynamic_island.set_on_stop_recording(move || {
                shot_stop2.stop_recording();
            });
            let nc_open = notification_center.clone();
            dynamic_island.set_on_open_notifications(move || {
                nc_open.open();
            });
            let shot_open_isl = screenshot_overlay.clone();
            dynamic_island.set_on_open_screenshot(move |record_mode| {
                shot_open_isl.open();
                if record_mode {
                    shot_open_isl.set_record_mode_for_test();
                }
            });
        }

        let dock_preview = DockPreviewPopup::build(
            app,
            Rc::clone(&shared_apps),
            ipc_sender.clone(),
        );
        if open_dock_preview_on_start {
            let dp_test = dock_preview.clone();
            glib::timeout_add_local(Duration::from_millis(400), move || {
                if dp_test.open_first_window_for_test() {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        }
        let dock = Rc::new(Dock::build(
            app,
            &favorites,
            Rc::clone(&shared_apps),
            ipc_sender.clone(),
            tray_tx.clone(),
            quick_settings.clone(),
            notification_center.clone(),
            workspaces_panel.clone(),
            spotlight.clone(),
            context_menu.clone(),
            dock_preview.clone(),
        ));
        {
            let shot_stop_dock = screenshot_overlay.clone();
            dock.set_on_stop_recording(move || {
                shot_stop_dock.stop_recording();
            });
            let dk_ws = Rc::clone(&dock);
            workspaces_panel.set_on_dock_elevate(move |open| {
                dk_ws.set_workspaces_open(open);
            });
            let isl_ws = dynamic_island.clone();
            workspaces_panel.add_on_state_change(move |open| {
                isl_ws.set_workspaces_open(open);
            });
            let isl_nc = dynamic_island.clone();
            notification_center.add_on_state_change(move |open| {
                isl_nc.set_suppressed(open);
            });
        }
        let overview =
            Overview::build(app, Rc::clone(&shared_apps), ipc_sender.clone(), context_menu.clone());
        if open_overview_on_start {
            let ov_open = Rc::clone(&overview);
            glib::timeout_add_local_once(Duration::from_millis(650), move || {
                ov_open.set_open(true);
            });
        }
        {
            let wl_ref = wallpaper_layer.clone();
            let ov_ref = Rc::clone(&overview);
            context_menu.set_on_desktop_refresh(move || {
                wl_ref.force_show_and_refresh();
                let _ = ov_ref.refresh_apps();
            });
            let ws_open = workspaces_panel.clone();
            context_menu.set_on_open_workspaces(move || {
                ws_open.open();
            });
            let ql_cm = quick_look.clone();
            context_menu.set_on_quick_look(move |paths| {
                ql_cm.open_desktop(paths);
            });
            let ql_wl = quick_look.clone();
            wallpaper_layer.set_on_quick_look(move |paths| {
                ql_wl.open_desktop(paths);
            });
            let wl_step = wallpaper_layer.clone();
            quick_look.set_on_step_desktop(move |dx, dy| wl_step.step_selection(dx, dy));
            let qs_open = quick_settings.clone();
            context_menu.set_on_open_quick_settings(move || {
                qs_open.open();
            });
            let qs_sl = quick_settings.clone();
            let nc_sl = notification_center.clone();
            let ws_sl = workspaces_panel.clone();
            let pm_sl = power_menu.clone();
            let shot_sl = screenshot_overlay.clone();
            spotlight.set_shell_hooks(
                move || qs_sl.open(),
                move || nc_sl.open(),
                move || ws_sl.open(),
                move || pm_sl.open(),
                move |record| {
                    shot_sl.open();
                    if record {
                        shot_sl.set_record_mode_for_test();
                    }
                },
            );
        }
        if let Some(ref ctx_mode) = open_ctx_on_start {
            let mode = ctx_mode.clone();
            let cm_test = context_menu.clone();
            let apps_test = Rc::clone(&shared_apps);
            glib::timeout_add_local_once(Duration::from_millis(850), move || match mode.as_str() {
                "desktop" => cm_test.open_desktop_menu(340, 180),
                "desktop-sub" => {
                    cm_test.open_desktop_menu(300, 160);
                    let cm2 = cm_test.clone();
                    glib::timeout_add_local_once(Duration::from_millis(220), move || {
                        cm2.open_submenu_for_row(2, true);
                    });
                }
                "file" => {
                    let desk = crate::file_ops::desktop_dir();
                    if let Ok(mut rd) = std::fs::read_dir(&desk)
                        && let Some(Ok(ent)) = rd.find(|e| {
                            e.as_ref()
                                .ok()
                                .is_some_and(|x| !x.file_name().to_string_lossy().starts_with('.'))
                        })
                    {
                        cm_test.open_file_menu(240, 180, ent.path());
                    }
                }
                "dock" => cm_test.open_dock_menu(640, 710),
                "dock-app" => {
                    let apps = apps_test.borrow();
                    let chrome = apps
                        .iter()
                        .find(|a| a.id.eq_ignore_ascii_case("google-chrome"))
                        .cloned()
                        .or_else(|| {
                            crate::desktop_apps::select_default_favorites(&apps)
                                .into_iter()
                                .next()
                        });
                    cm_test.open_dock_app_menu(520, 710, chrome, None);
                }
                "window" => cm_test.open_window_menu(520, 220, 1),
                "panel" => cm_test.open_panel_menu(640, 34, crate::context_menu::PanelMenuZone::General),
                "panel-sub" => {
                    cm_test.open_panel_menu(420, 34, crate::context_menu::PanelMenuZone::General);
                    let cm2 = cm_test.clone();
                    glib::timeout_add_local_once(Duration::from_millis(220), move || {
                        cm2.open_submenu_for_row(0, true);
                    });
                }
                _ => {}
            });
        }
        {
            let dk_refresh = Rc::clone(&dock);
            overview.set_on_apps_refreshed(move || {
                dk_refresh.invalidate_window_icons();
            });
        }
        {
            let ov_poll = Rc::clone(&overview);
            glib::timeout_add_local(Duration::from_secs(3), move || {
                let _ = ov_poll.refresh_apps();
                glib::ControlFlow::Continue
            });
        }
        {
            let wl_poll = wallpaper_layer.clone();
            glib::timeout_add_local(Duration::from_millis(1500), move || {
                wl_poll.poll_dir_if_visible();
                glib::ControlFlow::Continue
            });
        }
        {
            let tp_layer = Rc::clone(&top_panel);
            let dk_layer = Rc::clone(&dock);
            let tp_bg = Rc::clone(&top_panel);
            let dk_bg = Rc::clone(&dock);
            overview.set_chrome_hooks(
                move |elevated| {
                    tp_layer.set_drawer_layer_elevated(elevated);
                    dk_layer.set_overview_elevated(elevated);
                },
                move |hidden| {
                    tp_bg.set_drawer_bg_hidden(hidden);
                    dk_bg.set_drawer_bg_hidden(hidden);
                },
            );
        }
        // Mutual exclusion handoffs: opening any shell overlay immediately dismisses any other
        // active overlay with zero delayed-timer layer races.
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc = notification_center.clone();
            let pm = power_menu.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let sl = spotlight.clone();
            let ql = quick_look.clone();
            workspaces_panel.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                nc.close_immediate();
                pm.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
            });
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc = notification_center.clone();
            let pm = power_menu.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let ql = quick_look.clone();
            spotlight.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                nc.close_immediate();
                pm.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
                isl.close_clipboard();
            });
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc = notification_center.clone();
            let pm = power_menu.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let sl = spotlight.clone();
            quick_look.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                nc.close_immediate();
                pm.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ov.set_open_immediate(false);
                isl.close_clipboard();
            });
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let nc = notification_center.clone();
            let pm = power_menu.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let sl = spotlight.clone();
            let ql = quick_look.clone();
            quick_settings.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                nc.close_immediate();
                pm.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
                isl.close_clipboard();
            });
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc_h = notification_center.clone();
            let pm = power_menu.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let sl = spotlight.clone();
            let ql = quick_look.clone();
            notification_center.set_on_before_open(move || {
                if !qs.is_android_mode() {
                    nc_h.set_matched_height(qs.preferred_macos_height());
                }
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                pm.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
                isl.clear_notifications();
                isl.close_clipboard();
            });
        }
        {
            let qs_t = quick_settings.clone();
            let qs_o = quick_settings.clone();
            notification_center.set_macos_delegate(
                move || qs_t.toggle_notifications(),
                move || qs_o.open_notifications(),
            );
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc = notification_center.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let sl = spotlight.clone();
            let ql = quick_look.clone();
            power_menu.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                nc.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
                isl.close_clipboard();
            });
        }
        {
            let cm = context_menu.clone();
            let dp = dock_preview.clone();
            let qs = quick_settings.clone();
            let nc = notification_center.clone();
            let pm = power_menu.clone();
            let ws = workspaces_panel.clone();
            let shot = screenshot_overlay.clone();
            let ov = Rc::clone(&overview);
            let isl = dynamic_island.clone();
            let sl = spotlight.clone();
            let ql = quick_look.clone();
            polkit_dialog.set_on_before_open(move || {
                cm.close_immediate();
                dp.hide_immediate();
                qs.close_immediate();
                nc.close_immediate();
                pm.close_immediate();
                ws.close_immediate();
                shot.close_immediate();
                sl.close_immediate();
                ql.close_immediate();
                ov.set_open_immediate(false);
                isl.close_clipboard();
            });
        }

        let sys_rx_local = sys_rx.borrow_mut().take();
        let notif_rx_local = notif_rx.borrow_mut().take();
        let polkit_rx_local = polkit_rx.borrow_mut().take();
        let previewer_rx_local = previewer_rx.borrow_mut().take();
        let tray_rx_local = tray_rx.borrow_mut().take();
        let clipboard_rx_local = clipboard_rx.borrow_mut().take();
        let spotlight_ctrl_rx_local = spotlight_ctrl_rx.borrow_mut().take();
        let store_for_loop = Arc::clone(&notif_store);
        let mut last_sys = neon_system::SystemSnapshot::default();
        let mut last_rec_state: Option<u64> = None;
        quick_settings.set_ui_style(initial_is_android);
        quick_settings.apply_control_center_config(&startup_cfg.control_center);
        dock.set_ui_style(initial_is_android);
        dock_preview.set_ui_style(initial_is_android);
        top_panel.set_ui_style(initial_is_android);
        notification_center.set_ui_style(initial_is_android);
        toast_overlay.set_ui_style(initial_is_android);
        power_menu.set_ui_style(initial_is_android);
        spotlight.set_ui_style(initial_is_android);
        quick_look.set_ui_style(initial_is_android);
        context_menu.set_ui_style(initial_is_android);
        workspaces_panel.set_ui_style(initial_is_android);
        dynamic_island.set_ui_style(initial_is_android);
        overview.set_ui_style(initial_is_android);
        let mut last_ui_style_android: Option<bool> = Some(initial_is_android);

        info!(
            elapsed_ms = activate_started.elapsed().as_millis() as u64,
            "NEON DE Desktop Shell initial UI ready"
        );

        if open_island_on_start.is_none() {
            let eq_startup = neon_system::eq::load_eq_profile().sanitized();
            if eq_startup.enabled {
                sys_tx.send(neon_system::SystemAction::ApplyEqTopology(eq_startup));
            }
        }

        let mut legacy_cfg_stamp: Option<(Option<std::time::SystemTime>, u64, u64)> = None;
        let mut cc_cfg_stamp: Option<(Option<std::time::SystemTime>, u64, u64)> = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(&cfg_path)
                .ok()
                .map(|m| (m.modified().ok(), m.ino(), m.len()))
        };
        let mut legacy_cfg: Option<neon_config::NeonConfig> = None;
        let mut last_raw_snapshot: Option<neon_ipc::DesktopSnapshot> = None;
        let mut legacy_poll_ticks: u32 = 0;
        let clipboard_store_loop = Arc::clone(&clipboard_store_ui);
        clipboard_store_loop
            .set_recording_enabled(startup_cfg.privacy_accessibility.clipboard_history_enabled);
        let clip_hist_path = neon_system::clipboard::default_clipboard_history_path();
        let mut clip_file_stamp: Option<(Option<std::time::SystemTime>, u64, u64)> = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(&clip_hist_path)
                .ok()
                .map(|m| (m.modified().ok(), m.ino(), m.len()))
        };
        let sleep_timeout_secs = Rc::new(std::cell::Cell::new(u64::from(
            startup_cfg.power.suspend_timeout_seconds,
        )));
        let sleep_timeout_for_snap = Rc::clone(&sleep_timeout_secs);
        let auto_lock_secs = Rc::new(std::cell::Cell::new(u64::from(
            startup_cfg.privacy_accessibility.auto_lock_seconds,
        )));
        let lock_on_sleep = Rc::new(std::cell::Cell::new(
            startup_cfg.privacy_accessibility.lock_on_sleep,
        ));
        let clear_clipboard_on_lock = Rc::new(std::cell::Cell::new(
            startup_cfg.privacy_accessibility.clear_clipboard_on_lock,
        ));
        let notif_show_previews = Rc::new(std::cell::Cell::new(
            startup_cfg.notifications.show_previews,
        ));
        let notif_on_lock_screen = Rc::new(std::cell::Cell::new(
            startup_cfg.notifications.lock_screen_notifications,
        ));
        let notif_muted_apps = Rc::new(std::cell::RefCell::new(
            startup_cfg.notifications.muted_apps.clone(),
        ));
        let session_locked = Rc::new(std::cell::Cell::new(false));
        let session_locked_for_snap = Rc::clone(&session_locked);
        let clear_clip_for_snap = Rc::clone(&clear_clipboard_on_lock);
        let clipboard_for_snap = Arc::clone(&clipboard_store_loop);
        let mut has_power_snapshot = false;
        let mut latest_idle_secs: Option<u64> = None;
        let mut diag_poll_ticks: u32 = 0;
        let mut sleep_monitor = sleep_timer::IdleSleepMonitor::new();
        let mut lock_monitor = sleep_timer::IdleLockMonitor::new();
        let ipc_for_sleep = ipc_sender.clone();
        let sys_for_sleep = sys_tx.clone();

        let open_island_timer = open_island_on_start.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            use std::os::unix::fs::MetadataExt;
            let mut apply_snapshot =
                |raw_snapshot: std::borrow::Cow<'_, neon_ipc::DesktopSnapshot>,
                 only_if_cfg_changed: bool| {
                    let rev = raw_snapshot.appearance.protocol_rev;
                    let need_legacy = rev < neon_ipc::APPEARANCE_PROTOCOL_REV;
                    if need_legacy {
                        let cur_stamp = std::fs::metadata(&cfg_path)
                            .ok()
                            .map(|m| (m.modified().ok(), m.ino(), m.len()));
                        let changed = legacy_cfg.is_none() || cur_stamp != legacy_cfg_stamp;
                        if only_if_cfg_changed && !changed {
                            return;
                        }
                        if changed {
                            legacy_cfg_stamp = cur_stamp;
                            legacy_cfg = Some(neon_config::load_or_default(&cfg_path));
                        }
                    } else if only_if_cfg_changed {
                        return;
                    }
                    let mut snapshot = raw_snapshot.into_owned();
                    let next_sleep_timeout = if need_legacy
                        && let Some(ref cfg) = legacy_cfg
                    {
                        u64::from(cfg.power.suspend_timeout_seconds)
                    } else {
                        u64::from(snapshot.power.suspend_timeout_seconds)
                    };
                    sleep_timeout_for_snap.set(next_sleep_timeout);
                    if need_legacy
                        && let Some(ref cfg) = legacy_cfg
                    {
                        ipc_bridge::overlay_legacy_appearance(&mut snapshot.appearance, cfg);
                        ipc_bridge::overlay_legacy_effects(&mut snapshot.effects, rev, cfg);
                        ipc_bridge::overlay_legacy_window_behavior(
                            &mut snapshot.window_behavior,
                            rev,
                            cfg,
                        );
                        if rev < 2 {
                            snapshot.window_behavior.button_layout =
                                match cfg.windows.button_layout {
                                    neon_config::WindowButtonLayout::RightStandard => {
                                        "right_standard".into()
                                    }
                                    neon_config::WindowButtonLayout::LeftTrafficLights => {
                                        "left_traffic_lights".into()
                                    }
                                };
                        }
                    }
                    if force_combined_mode {
                        snapshot.appearance.panel_mode = "combined_bottom".into();
                        snapshot.appearance.panel_visible = false;
                    }
                    if let Some(forced_style) = ui_style_override {
                        snapshot.appearance.ui_style = forced_style.into();
                    } else {
                        snapshot.appearance.ui_style =
                            neon_config::normalize_ui_style(&snapshot.appearance.ui_style).into();
                    }
                    if open_overview_on_start {
                        snapshot.overview_open = true;
                    }
                    let prev_locked = session_locked_for_snap.replace(snapshot.locked);
                    if !prev_locked && snapshot.locked && clear_clip_for_snap.get() {
                        let _ = clipboard_for_snap.clear_all();
                        neon_system::clipboard::clear_wayland_clipboard();
                        dynamic_island.on_clipboard_updated();
                    }
                    let is_android = snapshot.appearance.ui_style == "android";
                    *latest_windows.borrow_mut() = snapshot.windows.clone();
                    let combined_mode = snapshot
                        .appearance
                        .panel_mode
                        .eq_ignore_ascii_case("combined_bottom");
                    let island_active =
                        combined_mode && snapshot.appearance.dynamic_island_enabled;

                    set_live_xwayland_display(snapshot.xwayland_display.as_deref());
                    set_live_cursor_config(
                        snapshot.appearance.cursor_theme.as_deref(),
                        snapshot.appearance.cursor_size,
                    );
                    theme_ctrl.apply_if_changed(&snapshot.appearance, &snapshot.effects);
                    theme_ctrl
                        .sync_button_layout_if_changed(&snapshot.window_behavior.button_layout);
                    if last_ui_style_android != Some(is_android) {
                        last_ui_style_android = Some(is_android);
                        quick_settings.set_ui_style(is_android);
                        dock.set_ui_style(is_android);
                        dock_preview.set_ui_style(is_android);
                        top_panel.set_ui_style(is_android);
                        notification_center.set_ui_style(is_android);
                        toast_overlay.set_ui_style(is_android);
                        power_menu.set_ui_style(is_android);
                        spotlight.set_ui_style(is_android);
                        quick_look.set_ui_style(is_android);
                        context_menu.set_ui_style(is_android);
                        workspaces_panel.set_ui_style(is_android);
                        dynamic_island.set_ui_style(is_android);
                        overview.set_ui_style(is_android);
                    }
                    wallpaper_layer.update(&snapshot.appearance);
                    quick_settings.update_appearance(&snapshot.appearance);
                    quick_settings.update_effects(&snapshot.effects);
                    quick_settings.update_window_behavior(&snapshot.window_behavior);
                    notification_center.update_appearance(&snapshot.appearance);
                    notification_center.update_effects(&snapshot.effects);
                    power_menu.update_effects(&snapshot.effects);
                    polkit_dialog.update_effects(&snapshot.effects);
                    context_menu.update_snapshot(&snapshot);
                    screenshot_overlay.update_snapshot(&snapshot);
                    spotlight.update_snapshot(&snapshot);
                    quick_look.update_snapshot(&snapshot);
                    top_panel.update(&snapshot);
                    workspaces_panel.update(&snapshot);
                    dock.update(&snapshot);

                    let bar_margin = dock.combined_bar_height() + 10;
                    let drawer_margin = if combined_mode {
                        bar_margin + 14
                    } else if snapshot.appearance.dock_position.eq_ignore_ascii_case("bottom")
                        && !snapshot.appearance.dock_auto_hide
                    {
                        (snapshot.appearance.dock_height as i32).max(56) + 28
                    } else {
                        32
                    };
                    overview.set_bottom_clearance(drawer_margin);
                    overview.update(&snapshot);
                    quick_settings.set_anchor_bottom(combined_mode, bar_margin);
                    notification_center.set_anchor_bottom(combined_mode, bar_margin);
                    toast_overlay.set_anchor_bottom(combined_mode, bar_margin);
                    toast_overlay.set_island_routed(island_active);
                    dynamic_island.sync_compositor_backdrop_caps(&snapshot);
                    if open_island_timer.is_none() {
                        dynamic_island.update_desktop(&snapshot, combined_mode);
                    }
                };

            let mut pending_snapshot: Option<neon_ipc::DesktopSnapshot> = None;
            while let Ok(update) = update_rx.try_recv() {
                match update {
                    ShellIpcUpdate::Snapshot(snapshot) => {
                        pending_snapshot = Some(snapshot);
                    }
                    other => {
                        if let Some(snapshot) = pending_snapshot.take() {
                            if snapshot.appearance.protocol_rev < neon_ipc::APPEARANCE_PROTOCOL_REV
                            {
                                last_raw_snapshot = Some(snapshot.clone());
                            } else {
                                last_raw_snapshot = None;
                            }
                            apply_snapshot(std::borrow::Cow::Owned(snapshot), false);
                        }
                        match other {
                            ShellIpcUpdate::Snapshot(_) => unreachable!(),
                            ShellIpcUpdate::Diagnostics(diag) => {
                                latest_idle_secs = Some(diag.idle_secs);
                            }
                            ShellIpcUpdate::OverviewToggled(open) => {
                                context_menu.close_immediate();
                                dock_preview.hide_immediate();
                                if open {
                                    quick_settings.close_immediate();
                                    notification_center.close_immediate();
                                    power_menu.close_immediate();
                                    screenshot_overlay.close_immediate();
                                    workspaces_panel.close_immediate();
                                    spotlight.close_immediate();
                                    quick_look.close_immediate();
                                }
                                overview.set_open(open);
                                dynamic_island.set_overview_open(open);
                            }
                            ShellIpcUpdate::ScreenshotUiRequested => {
                                context_menu.close_immediate();
                                dock_preview.hide_immediate();
                                quick_settings.close_immediate();
                                notification_center.close_immediate();
                                power_menu.close_immediate();
                                workspaces_panel.close_immediate();
                                spotlight.close_immediate();
                                quick_look.close_immediate();
                                overview.set_open_immediate(false);
                                dynamic_island.close_clipboard();
                                screenshot_overlay.open();
                            }
                            ShellIpcUpdate::ClipboardToggleRequested => {
                                context_menu.close_immediate();
                                dock_preview.hide_immediate();
                                quick_settings.close_immediate();
                                notification_center.close_immediate();
                                power_menu.close_immediate();
                                workspaces_panel.close_immediate();
                                screenshot_overlay.close_immediate();
                                spotlight.close_immediate();
                                quick_look.close_immediate();
                                overview.set_open_immediate(false);
                                dynamic_island.toggle_clipboard();
                            }
                            ShellIpcUpdate::DynamicIslandToggleRequested => {
                                context_menu.close_immediate();
                                dock_preview.hide_immediate();
                                quick_settings.close_immediate();
                                notification_center.close_immediate();
                                power_menu.close_immediate();
                                workspaces_panel.close_immediate();
                                screenshot_overlay.close_immediate();
                                spotlight.close_immediate();
                                quick_look.close_immediate();
                                overview.set_open_immediate(false);
                                dynamic_island.toggle_island();
                            }
                            ShellIpcUpdate::SpotlightToggleRequested => {
                                spotlight.toggle();
                            }
                            ShellIpcUpdate::QuickLookToggleRequested => {
                                if quick_look.is_open() {
                                    quick_look.close();
                                } else {
                                    let selected = wallpaper_layer.selected_paths();
                                    if !selected.is_empty() {
                                        quick_look.open_desktop(selected);
                                    }
                                }
                            }
                            ShellIpcUpdate::DragStateChanged(active) => {
                                dynamic_island.set_desktop_drag_active(active);
                            }
                            ShellIpcUpdate::KeyboardLockChanged(locks) => {
                                top_panel.update_keyboard_locks(locks);
                                if open_island_timer.is_none() {
                                    dynamic_island.update_keyboard_locks(locks);
                                }
                            }
                            ShellIpcUpdate::ContextMenuRequested { x, y, target } => {
                                context_menu.handle_compositor_request(x, y, target);
                            }
                        }
                    }
                }
            }
            if let Some(snapshot) = pending_snapshot.take() {
                if snapshot.appearance.protocol_rev < neon_ipc::APPEARANCE_PROTOCOL_REV {
                    last_raw_snapshot = Some(snapshot.clone());
                } else {
                    last_raw_snapshot = None;
                }
                apply_snapshot(std::borrow::Cow::Owned(snapshot), false);
            }

            // When talking to a pre-logout legacy compositor, re-check config.toml stamp every
            // ~400ms so Settings / Context Menu edits (UI style, Dock size, Panel mode, Desktop
            // icons) apply live without cloning `last_raw_snapshot` unless the file actually changed!
            legacy_poll_ticks = legacy_poll_ticks.wrapping_add(1);
            if legacy_poll_ticks.is_multiple_of(8) {
                let cur_stamp = std::fs::metadata(&cfg_path)
                    .ok()
                    .map(|m| (m.modified().ok(), m.ino(), m.len()));
                if cur_stamp != cc_cfg_stamp {
                    cc_cfg_stamp = cur_stamp;
                    let reloaded = neon_config::load_or_default(&cfg_path);
                    quick_settings.apply_control_center_config(&reloaded.control_center);
                    clipboard_store_loop
                        .set_recording_enabled(reloaded.privacy_accessibility.clipboard_history_enabled);
                    auto_lock_secs.set(u64::from(reloaded.privacy_accessibility.auto_lock_seconds));
                    lock_on_sleep.set(reloaded.privacy_accessibility.lock_on_sleep);
                    clear_clipboard_on_lock
                        .set(reloaded.privacy_accessibility.clear_clipboard_on_lock);
                    notif_show_previews.set(reloaded.notifications.show_previews);
                    notif_on_lock_screen.set(reloaded.notifications.lock_screen_notifications);
                    *notif_muted_apps.borrow_mut() = reloaded.notifications.muted_apps;
                    store_for_loop.set_do_not_disturb(reloaded.notifications.do_not_disturb);
                }
                let cur_clip_stamp = std::fs::metadata(&clip_hist_path)
                    .ok()
                    .map(|m| (m.modified().ok(), m.ino(), m.len()));
                if cur_clip_stamp != clip_file_stamp {
                    clip_file_stamp = cur_clip_stamp;
                    if clipboard_store_loop.reload_from_disk() {
                        dynamic_island.on_clipboard_updated();
                    }
                }
                if let Some(ref raw_snap) = last_raw_snapshot {
                    apply_snapshot(std::borrow::Cow::Borrowed(raw_snap), true);
                }
            }

            let cur_rec = screenshot_overlay.poll_recording_elapsed();
            if cur_rec != last_rec_state {
                last_rec_state = cur_rec;
                match cur_rec {
                    Some(secs) => {
                        top_panel.set_recording_status(true, secs);
                        dock.set_recording_status(true, secs);
                        if open_island_timer.is_none() {
                            dynamic_island.set_recording_status(true, secs);
                        }
                    }
                    None => {
                        top_panel.set_recording_status(false, 0);
                        dock.set_recording_status(false, 0);
                        if open_island_timer.is_none() {
                            dynamic_island.set_recording_status(false, 0);
                        }
                    }
                }
            }

            if let Some(rx) = sys_rx_local.as_ref() {
                let mut latest_sys = None;
                while let Ok(sys_snap) = rx.try_recv() {
                    latest_sys = Some(sys_snap);
                }
                if let Some(sys_snap) = latest_sys {
                    has_power_snapshot = true;
                    last_sys = sys_snap;
                    let unread = store_for_loop.active_count();
                    let dnd = store_for_loop.is_do_not_disturb();
                    top_panel.update_system(&last_sys, unread);
                    dock.update_system(&last_sys, unread);
                    quick_settings.update_system(&last_sys);
                    context_menu.update_system_snapshot(&last_sys);
                    spotlight.update_system(&last_sys);
                    if open_island_timer.is_none() {
                        dynamic_island.update_system(&last_sys, unread, dnd);
                    }
                }
            }

            if let Some(rx) = notif_rx_local.as_ref() {
                let mut notif_changed = false;
                while let Ok(evt) = rx.try_recv() {
                    notif_changed = true;
                    match evt {
                        NotificationEvent::Added(mut item) => {
                            let muted = {
                                let muted_list = notif_muted_apps.borrow();
                                muted_list.iter().any(|m| {
                                    let ml = m.trim().to_ascii_lowercase();
                                    !ml.is_empty()
                                        && (item.app_name.to_ascii_lowercase().contains(&ml)
                                            || item
                                                .desktop_entry
                                                .as_deref()
                                                .is_some_and(|de| de.to_ascii_lowercase().contains(&ml)))
                                })
                            };
                            let hidden_on_lock =
                                session_locked.get() && !notif_on_lock_screen.get();
                            if !muted && !hidden_on_lock {
                                if !notif_show_previews.get() && !item.body.is_empty() {
                                    item.body = "Notification content hidden".to_string();
                                }
                                if open_island_timer.is_none() {
                                    dynamic_island.push_notification(item.clone());
                                }
                                toast_overlay.push_toast(item);
                            }
                        }
                        NotificationEvent::Closed { id, .. } => {
                            toast_overlay.remove_toast(id);
                            if open_island_timer.is_none() {
                                dynamic_island.dismiss_notification(id);
                            }
                        }
                        NotificationEvent::Cleared => {
                            toast_overlay.clear_toasts();
                            if open_island_timer.is_none() {
                                dynamic_island.clear_notifications();
                            }
                        }
                        NotificationEvent::DndChanged(_) => {}
                    }
                }
                if notif_changed {
                    let unread = store_for_loop.active_count();
                    let dnd = store_for_loop.is_do_not_disturb();
                    notification_center.refresh_notifications();
                    quick_settings.refresh_notifications();
                    top_panel.update_system(&last_sys, unread);
                    dock.update_system(&last_sys, unread);
                    if open_island_timer.is_none() {
                        dynamic_island.update_notification_summary(unread, dnd);
                    }
                }
            }

            if let Some(rx) = spotlight_ctrl_rx_local.as_ref() {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        SpotlightControlCmd::Toggle => spotlight.toggle(),
                        SpotlightControlCmd::Open => spotlight.open(),
                        SpotlightControlCmd::Close => spotlight.close(),
                        SpotlightControlCmd::OpenWithQuery(q) => {
                            spotlight.open_with_query(Some(&q));
                        }
                    }
                }
            }

            if let Some(rx) = clipboard_rx_local.as_ref() {
                let mut clip_changed = false;
                while rx.try_recv().is_ok() {
                    clip_changed = true;
                }
                if clip_changed {
                    dynamic_island.on_clipboard_updated();
                }
            }

            if let Some(rx) = previewer_rx_local.as_ref() {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        PreviewerCommand::ShowFiles {
                            paths,
                            close_if_already_visible,
                            ..
                        } => {
                            quick_look.handle_dbus_show(paths, close_if_already_visible);
                        }
                        PreviewerCommand::Close => {
                            quick_look.close();
                        }
                    }
                }
            }

            if let Some(rx) = polkit_rx_local.as_ref() {
                while let Ok(evt) = rx.try_recv() {
                    polkit_dialog.handle_event(evt);
                }
            }

            if let Some(rx) = tray_rx_local.as_ref() {
                while let Ok(evt) = rx.try_recv() {
                    match evt {
                        TrayEvent::ItemsUpdated(items) => {
                            top_panel.update_tray_items(items.clone());
                    dock.update_tray_items(items);
                        }
                        TrayEvent::MenuLoaded {
                            key,
                            bus_name,
                            menu_path,
                            items,
                        } => {
                            top_panel.handle_tray_menu_loaded(
                                key.clone(),
                                bus_name.clone(),
                                menu_path.clone(),
                                items.clone(),
                            );
                            dock.handle_tray_menu_loaded(key, bus_name, menu_path, items);
                        }
                    }
                }
            }

            if open_island_timer.is_none() {
                diag_poll_ticks = diag_poll_ticks.wrapping_add(1);
                let configured_sleep_secs = sleep_timeout_secs.get();
                let configured_lock_secs = auto_lock_secs.get();
                if configured_sleep_secs == 0 && configured_lock_secs == 0 {
                    latest_idle_secs = None;
                } else if diag_poll_ticks.is_multiple_of(100) {
                    ipc_for_sleep.send(neon_ipc::IpcRequest::GetDiagnostics);
                }

                if let Some(idle_secs) = latest_idle_secs.take() {
                    let now_mono = std::time::Instant::now();
                    let now_real = std::time::SystemTime::now();
                    let media_playing = last_sys.media.available && last_sys.media.playing;
                    let recording_active = last_rec_state.is_some();
                    let keep_awake_active = dynamic_island.is_keep_awake_active();

                    let should_lock = lock_monitor.evaluate(
                        sleep_timer::LockCheckInput {
                            timeout_secs: configured_lock_secs,
                            compositor_idle_secs: idle_secs,
                            already_locked: session_locked.get(),
                            media_playing,
                            recording_active,
                            keep_awake_active,
                        },
                        now_mono,
                        now_real,
                    );
                    if should_lock {
                        info!(
                            idle_secs,
                            timeout_secs = configured_lock_secs,
                            "Auto-lock timer elapsed; locking session"
                        );
                        ipc_for_sleep.send(neon_ipc::IpcRequest::LockSession);
                    }

                    let should_suspend = sleep_monitor.evaluate(
                        sleep_timer::SleepCheckInput {
                            timeout_secs: configured_sleep_secs,
                            compositor_idle_secs: idle_secs,
                            has_power_snapshot,
                            media_playing,
                            recording_active,
                            keep_awake_active,
                            can_suspend: last_sys.power.can_suspend,
                        },
                        now_mono,
                        now_real,
                    );
                    if should_suspend {
                        if lock_on_sleep.get() && !session_locked.get() {
                            ipc_for_sleep.send(neon_ipc::IpcRequest::LockSession);
                        }
                        info!(
                            idle_secs,
                            timeout_secs = configured_sleep_secs,
                            "Sleep timer elapsed; suspending system"
                        );
                        sys_for_sleep.send(neon_system::SystemAction::InvokePowerAction(
                            "Suspend".into(),
                        ));
                    }
                }
            }

            glib::ControlFlow::Continue
        });
    });

    app.connect_shutdown(move |_| {
        if let Some(ql) = ql_for_shutdown.borrow().as_ref() {
            ql.close_immediate();
        }
        neon_system::eq::shutdown_eq_runtime();
    });
    let _keep_daemon = notif_daemon;
    let _keep_polkit = polkit_agent;
    let _keep_previewer = previewer_daemon;
    app.run_with_args::<&str>(&[]);
}
