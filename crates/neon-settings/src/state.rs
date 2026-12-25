//! Shared Settings state controller bridging XDG `neon-config`, non-blocking `neon-ipc`,
//! GTK toolkit synchronization, and auto-hiding transient feedback toasts.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    process::Command,
    rc::Rc,
    sync::mpsc,
    time::Duration,
};

use gtk4::{ApplicationWindow, Box as GtkBox, Label, glib, prelude::*};
use neon_config::{
    FocusMode, NeonConfig, ThemeMode, TilingLayout, WindowButtonLayout, normalize_ui_style,
    save_atomic,
};
use neon_ipc::{
    DesktopSnapshot, DiagnosticsInfo, IpcClient, IpcPayload, IpcRequest, IpcResult, OutputInfo,
};
use tracing::warn;

use crate::ui::style::{SettingsTheme, is_android_ui_style};

type NavCallback = Rc<dyn Fn(&str, Option<&str>)>;
type RebuildCallback = Rc<dyn Fn(&str)>;
type ButtonLayoutCallback = Rc<dyn Fn(WindowButtonLayout)>;
type UiStyleCallback = Rc<dyn Fn(&str)>;
type ProfileCallback = Rc<dyn Fn()>;
type SubpageBackCallback = Rc<dyn Fn() -> bool>;
type SubpageHeaderCallback = Rc<dyn Fn(Option<&str>)>;

enum WorkerMsg {
    PersistAndSync {
        config_path: PathBuf,
        ipc_socket: PathBuf,
        cfg: NeonConfig,
        req: Option<IpcRequest>,
    },
    PersistSilent {
        config_path: PathBuf,
        cfg: NeonConfig,
    },
    PushFull {
        ipc_socket: PathBuf,
        reqs: Vec<IpcRequest>,
    },
}

/// Central state & IPC controller shared across all Settings pages.
pub struct SettingsController {
    pub config_path: PathBuf,
    pub ipc_socket: PathBuf,
    pub config: RefCell<NeonConfig>,
    pub theme: SettingsTheme,
    pub status_label: Label,
    pub status_bar: GtkBox,
    pub window: ApplicationWindow,
    pub navigate_cb: RefCell<Option<NavCallback>>,
    pub rebuild_page_cb: RefCell<Option<RebuildCallback>>,
    pub button_layout_cb: RefCell<Option<ButtonLayoutCallback>>,
    pub ui_style_sync_cb: RefCell<Option<UiStyleCallback>>,
    pub profile_sync_cb: RefCell<Option<ProfileCallback>>,
    subpage_back_cbs: RefCell<HashMap<&'static str, SubpageBackCallback>>,
    pub subpage_header_cb: RefCell<Option<SubpageHeaderCallback>>,
    toast_generation: Rc<Cell<u64>>,
    worker_tx: mpsc::Sender<WorkerMsg>,
}

impl SettingsController {
    pub fn new(
        config_path: PathBuf,
        ipc_socket: PathBuf,
        config: NeonConfig,
        theme: SettingsTheme,
        status_label: Label,
        status_bar: GtkBox,
        window: ApplicationWindow,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        // Single dedicated background thread preserves write & IPC ordering without blocking GTK.
        std::thread::spawn(move || {
            while let Ok(msg) = rx.recv() {
                match msg {
                    WorkerMsg::PersistAndSync {
                        config_path,
                        ipc_socket,
                        cfg,
                        req,
                    } => {
                        if let Err(err) = save_atomic(&config_path, &cfg) {
                            warn!(?err, "Failed to persist NEON DE config");
                        }
                        if let Some(request) = req {
                            if let Ok(mut client) = IpcClient::connect(&ipc_socket) {
                                match client.request(request) {
                                    Ok(IpcResult::Ok {
                                        payload: IpcPayload::Appearance { appearance },
                                    }) if appearance.protocol_rev
                                        < neon_ipc::APPEARANCE_PROTOCOL_REV =>
                                    {
                                        // Pre-restart compositors persist their older config schema inside
                                        // UpdateAppearance, stripping newer panel_mode/dynamic_island fields.
                                        let _ = save_atomic(&config_path, &cfg);
                                    }
                                    Ok(IpcResult::Ok {
                                        payload: IpcPayload::WindowBehavior { behavior },
                                    }) => {
                                        let expected_layout = match cfg.windows.tiling_layout {
                                            TilingLayout::Dwindle => "dwindle",
                                            TilingLayout::MasterStack => "master_stack",
                                        };
                                        if behavior.auto_tiling != cfg.windows.auto_tiling
                                            || behavior.auto_snap != cfg.windows.auto_snap
                                            || behavior.snap_layouts_bar
                                                != cfg.windows.snap_layouts_bar
                                            || !behavior
                                                .tiling_layout
                                                .eq_ignore_ascii_case(expected_layout)
                                        {
                                            // Pre-restart compositor ignored newer tiling/snapping fields.
                                            let _ = save_atomic(&config_path, &cfg);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    WorkerMsg::PersistSilent { config_path, cfg } => {
                        if let Err(err) = save_atomic(&config_path, &cfg) {
                            warn!(?err, "Silent config save failed");
                        }
                    }
                    WorkerMsg::PushFull { ipc_socket, reqs } => {
                        if let Ok(mut client) = IpcClient::connect(&ipc_socket) {
                            for req in reqs {
                                let _ = client.request(req);
                            }
                        }
                    }
                }
            }
        });

        Self {
            config_path,
            ipc_socket,
            config: RefCell::new(config),
            theme,
            status_label,
            status_bar,
            window,
            navigate_cb: RefCell::new(None),
            rebuild_page_cb: RefCell::new(None),
            button_layout_cb: RefCell::new(None),
            ui_style_sync_cb: RefCell::new(None),
            profile_sync_cb: RefCell::new(None),
            subpage_back_cbs: RefCell::new(HashMap::new()),
            subpage_header_cb: RefCell::new(None),
            toast_generation: Rc::new(Cell::new(0)),
            worker_tx: tx,
        }
    }

    /// Saves the updated configuration atomically on the background worker, refreshes CSS only
    /// if theme/accent/ui_style changed, and sends live IPC updates without stalling the UI thread.
    pub fn persist_and_sync(&self, req: Option<IpcRequest>, note: &str) {
        let cfg = self.config.borrow().clone();
        apply_window_ui_style_class(&self.window, &cfg.appearance.ui_style);
        self.theme.update_with_font(
            cfg.appearance.theme,
            &cfg.appearance.accent_color,
            &cfg.appearance.ui_style,
            &cfg.appearance.font_family,
            cfg.appearance.font_size,
            cfg.appearance.font_scale,
        );

        let _ = self.worker_tx.send(WorkerMsg::PersistAndSync {
            config_path: self.config_path.clone(),
            ipc_socket: self.ipc_socket.clone(),
            cfg,
            req,
        });
        self.set_status_ok(note);
    }

    /// Switches the desktop UI style (`"macos"` or `"android"`), restyling NEON Settings live,
    /// persisting immediately to `config.toml`, and broadcasting `AppearanceUpdate { ui_style }`
    /// over IPC so the live shell switches instantaneously.
    pub fn set_ui_style(&self, raw_style: &str) -> &'static str {
        let normalized = normalize_ui_style(raw_style);
        self.config.borrow_mut().appearance.ui_style = normalized.to_string();
        let req = build_ui_style_update_request(normalized);
        let note = if normalized == "android" {
            "Switched to Android Style (Material 3 Expressive)"
        } else {
            "Switched to macOS Style (Liquid Glass)"
        };
        self.persist_and_sync(Some(req), note);
        self.notify_ui_style_changed(normalized);
        normalized
    }

    /// Applies live `DesktopSnapshot` updates from `neon-compositor`, keeping the active UI style
    /// card and window styling synchronized whenever the desktop style changes externally.
    pub fn sync_from_snapshot(&self, snapshot: &DesktopSnapshot) {
        let changed = {
            let mut cfg = self.config.borrow_mut();
            apply_snapshot_ui_style_to_config(&mut cfg, snapshot)
        };
        if let Some(style) = changed {
            let cfg = self.config.borrow().clone();
            apply_window_ui_style_class(&self.window, style);
            self.theme.update_with_font(
                cfg.appearance.theme,
                &cfg.appearance.accent_color,
                style,
                &cfg.appearance.font_family,
                cfg.appearance.font_size,
                cfg.appearance.font_scale,
            );
            self.notify_ui_style_changed(style);
        }
    }

    /// Notifies the Appearance page (if built) to update active UI style card highlights.
    pub fn notify_ui_style_changed(&self, style: &str) {
        let cb = self.ui_style_sync_cb.borrow().clone();
        if let Some(cb) = cb {
            cb(style);
        }
    }

    /// Notifies the sidebar profile card to refresh avatar, name, and handle live.
    pub fn notify_profile_changed(&self) {
        let cb = self.profile_sync_cb.borrow().clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Updates the top content header title & Back button when entering/leaving a drill-down subpage.
    pub fn notify_subpage_header(&self, subpage_title: Option<&str>) {
        let cb = self.subpage_header_cb.borrow().clone();
        if let Some(cb) = cb {
            cb(subpage_title);
        }
    }

    /// Registers a drill-down subpage back handler for a Settings category.
    pub fn register_subpage_back(&self, page_id: &'static str, cb: SubpageBackCallback) {
        self.subpage_back_cbs.borrow_mut().insert(page_id, cb);
    }

    /// Pops an active drill-down subpage if one is open. Returns `true` if handled.
    pub fn try_pop_subpage(&self) -> bool {
        let cbs: Vec<SubpageBackCallback> =
            self.subpage_back_cbs.borrow().values().cloned().collect();
        for cb in cbs {
            if cb() {
                return true;
            }
        }
        false
    }

    /// Saves configuration quietly on the background worker (e.g. last opened page).
    pub fn persist_silent(&self) {
        let cfg = self.config.borrow().clone();
        let _ = self.worker_tx.send(WorkerMsg::PersistSilent {
            config_path: self.config_path.clone(),
            cfg,
        });
    }

    fn show_toast(&self, msg: &str, variant: Option<&str>, auto_hide_ms: u64) {
        self.status_bar.remove_css_class("status-ok");
        self.status_bar.remove_css_class("status-error");
        if let Some(cls) = variant {
            self.status_bar.add_css_class(cls);
        }
        self.status_label.set_text(msg);
        self.status_bar.set_visible(true);

        // Use a monotonic generation counter instead of SourceId::remove() so fired timers
        // can never panic on subsequent clicks (e.g. changing wallpapers multiple times).
        let my_gen = self.toast_generation.get().wrapping_add(1);
        self.toast_generation.set(my_gen);
        let gen_c = Rc::clone(&self.toast_generation);
        let bar = self.status_bar.clone();
        glib::timeout_add_local_once(Duration::from_millis(auto_hide_ms), move || {
            if gen_c.get() == my_gen {
                bar.set_visible(false);
            }
        });
    }

    pub fn set_status_ok(&self, msg: &str) {
        self.show_toast(msg, Some("status-ok"), 2200);
    }

    pub fn set_status_err(&self, msg: &str) {
        self.show_toast(msg, Some("status-error"), 4000);
    }

    pub fn set_status_info(&self, msg: &str) {
        self.show_toast(msg, None, 2200);
    }

    /// Sends a typed IPC request to `neon-compositor` synchronously (prefer calling inside `run_async`).
    pub fn send_ipc(&self, req: IpcRequest) -> Result<IpcResult, String> {
        send_ipc_socket(&self.ipc_socket, req)
    }

    /// Pushes effects, appearance, and window-behavior settings live to `neon-compositor`.
    pub fn push_full_config_live(&self) {
        let cfg = self.config.borrow().clone();
        apply_window_ui_style_class(&self.window, &cfg.appearance.ui_style);
        self.theme.update_with_font(
            cfg.appearance.theme,
            &cfg.appearance.accent_color,
            &cfg.appearance.ui_style,
            &cfg.appearance.font_family,
            cfg.appearance.font_size,
            cfg.appearance.font_scale,
        );
        let reqs = vec![
            build_effects_request(&cfg),
            build_appearance_request(&cfg),
            build_window_behavior_request(&cfg),
        ];
        let _ = self.worker_tx.send(WorkerMsg::PushFull {
            ipc_socket: self.ipc_socket.clone(),
            reqs,
        });
    }

    /// Resets a single settings category back to defaults, syncs live, and refreshes the page UI.
    pub fn reset_category(&self, category_id: &str) {
        let changed = match category_id {
            "desktop" => {
                let mut cfg = self.config.borrow_mut();
                let def_panel = neon_config::PanelConfigData::default();
                cfg.desktop = neon_config::DesktopWorkspaceConfig::default();
                cfg.panel.visible = def_panel.visible;
                cfg.panel.smart_hide = def_panel.smart_hide;
                cfg.panel.transparency = def_panel.transparency;
                cfg.panel.show_clock = def_panel.show_clock;
                cfg.panel.show_workspaces = def_panel.show_workspaces;
                cfg.validate_and_clamp();
                true
            }
            "dock" => {
                let mut cfg = self.config.borrow_mut();
                let def_panel = neon_config::PanelConfigData::default();
                cfg.dock = neon_config::DockConfigData::default();
                cfg.panel.mode = def_panel.mode;
                cfg.panel.dynamic_island_enabled = def_panel.dynamic_island_enabled;
                cfg.validate_and_clamp();
                true
            }
            other => self.config.borrow_mut().reset_category(other),
        };
        if !changed {
            self.set_status_info("Already at default settings");
            return;
        }
        self.persist_silent();
        self.push_full_config_live();
        let (layout, font_spec, font_scale) = {
            let cfg = self.config.borrow();
            (
                cfg.windows.button_layout,
                format!("{} {}", cfg.appearance.font_family, cfg.appearance.font_size),
                cfg.appearance.font_scale,
            )
        };
        if matches!(category_id, "appearance" | "all") {
            apply_toolkit_appearance(None, None, Some(&font_spec), Some(font_scale));
        }
        apply_window_button_layout(layout);
        self.notify_button_layout_changed(layout);
        self.rebuild_page(category_id);
        self.set_status_ok("Restored default settings");
    }

    /// Updates `neon-settings`'s own header window buttons live when button side changes.
    pub fn notify_button_layout_changed(&self, layout: WindowButtonLayout) {
        let cb = self.button_layout_cb.borrow().clone();
        if let Some(cb) = cb {
            cb(layout);
        }
    }

    /// Navigates programmatically to any category (optionally focusing a setting id).
    #[allow(dead_code)]
    pub fn navigate_to(&self, category_id: &str, highlight_setting: Option<&str>) {
        let cb = self.navigate_cb.borrow().clone();
        if let Some(cb) = cb {
            cb(category_id, highlight_setting);
        }
    }

    /// Forces a lazy-cached page to rebuild with updated state.
    pub fn rebuild_page(&self, category_id: &str) {
        let cb = self.rebuild_page_cb.borrow().clone();
        if let Some(cb) = cb {
            cb(category_id);
        }
    }
}

pub fn send_ipc_socket(socket: &std::path::Path, req: IpcRequest) -> Result<IpcResult, String> {
    let mut client = IpcClient::connect(socket).map_err(|e| e.to_string())?;
    client.request(req).map_err(|e| e.to_string())
}

pub fn fetch_outputs_sync(socket: &std::path::Path) -> Vec<OutputInfo> {
    match send_ipc_socket(socket, IpcRequest::GetOutputs) {
        Ok(IpcResult::Ok {
            payload: IpcPayload::Outputs { outputs },
        }) => outputs,
        _ => Vec::new(),
    }
}

pub fn fetch_diagnostics_sync(socket: &std::path::Path) -> Option<DiagnosticsInfo> {
    match send_ipc_socket(socket, IpcRequest::GetDiagnostics) {
        Ok(IpcResult::Ok {
            payload: IpcPayload::Diagnostics { diagnostics },
        }) => Some(diagnostics),
        _ => None,
    }
}

pub fn build_effects_request(cfg: &NeonConfig) -> IpcRequest {
    IpcRequest::UpdateEffects {
        enabled: Some(cfg.effects.enabled),
        reduced_motion: Some(cfg.effects.reduced_motion),
        shadows_enabled: Some(cfg.effects.shadows_enabled),
        borders_enabled: Some(cfg.effects.borders_enabled),
        blur_enabled: Some(cfg.effects.blur_enabled),
        blur_strength: Some(cfg.effects.blur_strength),
        inactive_opacity: Some(cfg.effects.inactive_opacity),
        corner_radius: Some(cfg.effects.corner_radius),
        speed_scale: Some(cfg.effects.speed_scale),
        open_animation: Some(cfg.effects.open_animation),
        close_animation: Some(cfg.effects.close_animation),
        minimize_animation: Some(cfg.effects.minimize_animation),
        maximize_animation: Some(cfg.effects.maximize_animation),
        workspace_animation: Some(cfg.effects.workspace_animation),
        overview_animation: Some(cfg.effects.overview_animation),
        dock_animation: Some(cfg.effects.dock_animation),
    }
}

pub fn build_appearance_request(cfg: &NeonConfig) -> IpcRequest {
    let theme = match cfg.appearance.theme {
        ThemeMode::NeonDark => "neon_dark",
        ThemeMode::NeonLight => "neon_light",
        ThemeMode::Auto => "auto",
    };
    let dock_pos = match cfg.dock.position {
        neon_config::DockPosition::Bottom => "bottom",
        neon_config::DockPosition::Left => "left",
        neon_config::DockPosition::Right => "right",
    };
    IpcRequest::from(neon_ipc::AppearanceUpdate {
        theme: Some(theme.into()),
        ui_style: Some(normalize_ui_style(&cfg.appearance.ui_style).to_string()),
        accent_color: Some(cfg.appearance.accent_color.clone()),
        dock_transparency: Some(cfg.dock.transparency),
        dock_auto_hide: Some(cfg.dock.auto_hide),
        dock_smart_hide: Some(cfg.dock.intelligent_hide),
        dock_position: Some(dock_pos.into()),
        dock_icon_size: Some(cfg.dock.icon_size),
        dock_height: Some(cfg.dock.height),
        dock_magnification: Some(cfg.dock.magnification),
        dock_magnification_scale: Some(cfg.dock.magnification_scale),
        dock_pinned_apps: Some(cfg.dock.pinned_apps.clone()),
        panel_transparency: Some(cfg.panel.transparency),
        panel_visible: Some(cfg.panel.visible && cfg.panel.mode == neon_config::PanelMode::TopAndDock),
        panel_smart_hide: Some(cfg.panel.smart_hide),
        show_clock: Some(cfg.panel.show_clock),
        panel_mode: Some(match cfg.panel.mode {
            neon_config::PanelMode::TopAndDock => "top_and_dock".to_string(),
            neon_config::PanelMode::CombinedBottom => "combined_bottom".to_string(),
        }),
        dynamic_island_enabled: Some(cfg.panel.dynamic_island_enabled),
        clock_24h: Some(cfg.panel.clock_24h),
        show_workspaces: Some(cfg.panel.show_workspaces),
        show_app_title: Some(cfg.panel.show_app_title),
        show_system_tray: Some(cfg.panel.show_system_tray),
        show_battery: Some(cfg.panel.show_battery),
        show_quick_settings: Some(cfg.panel.show_quick_settings),
        show_desktop_icons: Some(cfg.desktop.show_desktop_icons),
        desktop_sort_by: Some(cfg.desktop.desktop_sort_by.clone()),
        desktop_auto_arrange: Some(cfg.desktop.desktop_auto_arrange),
        high_contrast: Some(cfg.privacy_accessibility.high_contrast),
        wallpaper: Some(cfg.appearance.wallpaper_path.clone().unwrap_or_default()),
        reduce_blur: Some(cfg.appearance.reduce_blur),
        blur_strength: Some(cfg.effects.blur_strength),
        icon_theme: Some(cfg.appearance.icon_theme.clone()),
        cursor_theme: Some(cfg.appearance.cursor_theme.clone()),
        cursor_size: Some(cfg.appearance.cursor_size),
        font_family: Some(cfg.appearance.font_family.clone()),
        font_size: Some(cfg.appearance.font_size),
        font_scale: Some(cfg.appearance.font_scale),
    })
}

pub fn build_window_behavior_request(cfg: &NeonConfig) -> IpcRequest {
    let layout = match cfg.windows.button_layout {
        WindowButtonLayout::RightStandard => "right_standard",
        WindowButtonLayout::LeftTrafficLights => "left_traffic_lights",
    };
    let tiling_layout = match cfg.windows.tiling_layout {
        TilingLayout::Dwindle => "dwindle",
        TilingLayout::MasterStack => "master_stack",
    };
    IpcRequest::UpdateWindowBehavior {
        focus_follows_mouse: Some(cfg.windows.focus_mode == FocusMode::FocusFollowsMouse),
        snap_gap: Some(cfg.windows.snap_gap),
        tiling_gap: Some(cfg.windows.tiling_gap),
        button_layout: Some(layout.into()),
        auto_tiling: Some(cfg.windows.auto_tiling),
        tiling_layout: Some(tiling_layout.into()),
        auto_snap: Some(cfg.windows.auto_snap),
        snap_layouts_bar: Some(cfg.windows.snap_layouts_bar),
    }
}

/// Applies cursor theme and pixel size immediately to GTK4, `gsettings`, GTK 3/4 `settings.ini`,
/// and `~/.icons/default/index.theme` + `~/.local/share/icons/default/index.theme`.
pub fn apply_system_cursor(theme: &str, size: u32) {
    if let Some(s) = gtk4::Settings::default() {
        s.set_gtk_cursor_theme_name(Some(theme));
        s.set_gtk_cursor_theme_size(size as i32);
    }
    let theme_owned = theme.to_string();
    std::thread::spawn(move || {
        neon_system::portals::sync_system_cursor_theme(&theme_owned, size);
    });
}

/// Applies GTK/icon theme and font scaling via GTK4, `gsettings`, and GTK 3/4 `settings.ini`
/// without blocking the UI thread.
pub fn apply_toolkit_appearance(
    gtk_theme: Option<&str>,
    icon_theme: Option<&str>,
    font_name: Option<&str>,
    text_scale: Option<f64>,
) {
    if let Some(s) = gtk4::Settings::default() {
        if let Some(icon) = icon_theme {
            s.set_gtk_icon_theme_name(Some(icon));
        }
        if let Some(font) = font_name {
            s.set_gtk_font_name(Some(font));
        }
    }
    let gtk_t = gtk_theme.map(str::to_string);
    let icon_t = icon_theme.map(str::to_string);
    let font_t = font_name.map(str::to_string);
    std::thread::spawn(move || {
        if let Some(v) = gtk_t {
            let _ = Command::new("gsettings")
                .args(["set", "org.gnome.desktop.interface", "gtk-theme", &v])
                .status();
        }
        if let Some(v) = icon_t {
            neon_system::portals::sync_system_icon_theme(&v);
        }
        if let Some(v) = font_t {
            let (fam, sz) = parse_font_spec(&v);
            neon_system::portals::sync_system_font(fam, sz, text_scale.unwrap_or(1.0));
        } else if let Some(scale) = text_scale {
            neon_system::portals::sync_system_text_scale(scale);
        }
    });
}

fn parse_font_spec(spec: &str) -> (&str, u8) {
    let trimmed = spec.trim();
    if let Some((fam, sz_str)) = trimmed.rsplit_once(' ')
        && let Ok(sz) = sz_str.trim().parse::<u8>()
        && !fam.trim().is_empty()
    {
        return (fam.trim(), sz.clamp(8, 24));
    }
    (if trimmed.is_empty() { "Inter" } else { trimmed }, 11)
}

/// Synchronizes window titlebar button layout (macOS left traffic lights vs right controls)
/// across GTK4, gsettings (`org.gnome.desktop.wm.preferences button-layout`), and GTK3/4 `settings.ini`.
pub fn apply_window_button_layout(layout: WindowButtonLayout) {
    let buttons_right = layout == WindowButtonLayout::RightStandard;
    let val = if buttons_right {
        ":minimize,maximize,close"
    } else {
        "close,minimize,maximize:"
    };
    if let Some(s) = gtk4::Settings::default() {
        s.set_gtk_decoration_layout(Some(val));
    }
    std::thread::spawn(move || {
        neon_system::portals::sync_window_button_layout(buttons_right);
    });
}

/// Toggles `.ui-android` on the main Settings window so Material 3 Expressive styling
/// activates immediately when Android style is selected and reverts cleanly to macOS style.
pub fn apply_window_ui_style_class(window: &ApplicationWindow, ui_style: &str) {
    if is_android_ui_style(ui_style) {
        window.add_css_class("ui-android");
    } else {
        window.remove_css_class("ui-android");
    }
}

/// Builds a targeted `AppearanceUpdate { ui_style: Some(...), ..Default::default() }` IPC request.
pub fn build_ui_style_update_request(raw_style: &str) -> IpcRequest {
    let normalized = normalize_ui_style(raw_style);
    IpcRequest::from(neon_ipc::AppearanceUpdate {
        ui_style: Some(normalized.to_string()),
        ..Default::default()
    })
}

/// Applies a live `DesktopSnapshot`'s `appearance.ui_style` to `cfg` when the compositor
/// supports `ui_style` (`protocol_rev >= APPEARANCE_PROTOCOL_REV`) and the style changed.
/// Returns `Some(normalized_style)` when updated, or `None` if ignored or unchanged.
pub fn apply_snapshot_ui_style_to_config(
    cfg: &mut NeonConfig,
    snapshot: &DesktopSnapshot,
) -> Option<&'static str> {
    if snapshot.appearance.protocol_rev < neon_ipc::APPEARANCE_PROTOCOL_REV {
        return None;
    }
    let incoming = normalize_ui_style(&snapshot.appearance.ui_style);
    let current = normalize_ui_style(&cfg.appearance.ui_style);
    if incoming == current {
        return None;
    }
    cfg.appearance.ui_style = incoming.to_string();
    Some(incoming)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neon_config::load_or_default;

    #[test]
    fn build_ui_style_update_request_normalizes_and_sets_only_ui_style() {
        let req_android = build_ui_style_update_request("material_you");
        match req_android {
            IpcRequest::UpdateAppearance {
                ui_style,
                theme,
                accent_color,
                ..
            } => {
                assert_eq!(ui_style.as_deref(), Some("android"));
                assert!(theme.is_none());
                assert!(accent_color.is_none());
            }
            other => panic!("expected UpdateAppearance, got {other:?}"),
        }

        let req_macos = build_ui_style_update_request("unknown");
        match req_macos {
            IpcRequest::UpdateAppearance { ui_style, .. } => {
                assert_eq!(ui_style.as_deref(), Some("macos"));
            }
            other => panic!("expected UpdateAppearance, got {other:?}"),
        }
    }

    #[test]
    fn build_appearance_request_includes_normalized_ui_style() {
        let mut cfg = NeonConfig::default();
        cfg.appearance.ui_style = "android".into();
        match build_appearance_request(&cfg) {
            IpcRequest::UpdateAppearance { ui_style, .. } => {
                assert_eq!(ui_style.as_deref(), Some("android"));
            }
            other => panic!("expected UpdateAppearance, got {other:?}"),
        }
    }

    fn make_test_snapshot(protocol_rev: u32, ui_style: &str) -> DesktopSnapshot {
        let mut appearance = neon_ipc::AppearanceInfo::default();
        appearance.protocol_rev = protocol_rev;
        appearance.ui_style = ui_style.to_string();
        DesktopSnapshot {
            active_workspace_index: 0,
            overview_open: false,
            locked: false,
            windows: Vec::new(),
            workspaces: Vec::new(),
            outputs: Vec::new(),
            effects: neon_ipc::EffectsInfo::default(),
            appearance,
            window_behavior: neon_ipc::WindowBehaviorInfo::default(),
            power: neon_ipc::PowerInfo::default(),
            keyboard_locks: neon_ipc::KeyboardLockInfo::default(),
            xwayland_display: None,
        }
    }

    #[test]
    fn snapshot_sync_updates_ui_style_only_for_current_protocol_rev() {
        let mut cfg = NeonConfig::default();
        assert_eq!(cfg.appearance.ui_style, "macos");

        // Legacy compositor snapshot should not clobber local config
        let legacy_snap = make_test_snapshot(neon_ipc::APPEARANCE_PROTOCOL_REV - 1, "android");
        assert_eq!(apply_snapshot_ui_style_to_config(&mut cfg, &legacy_snap), None);
        assert_eq!(cfg.appearance.ui_style, "macos");

        // Current compositor snapshot switches config live to android
        let mut live_snap = make_test_snapshot(neon_ipc::APPEARANCE_PROTOCOL_REV, "android");
        assert_eq!(
            apply_snapshot_ui_style_to_config(&mut cfg, &live_snap),
            Some("android")
        );
        assert_eq!(cfg.appearance.ui_style, "android");

        // Duplicate snapshot is a no-op
        assert_eq!(apply_snapshot_ui_style_to_config(&mut cfg, &live_snap), None);

        // Switching back to macos
        live_snap.appearance.ui_style = "macos".into();
        assert_eq!(
            apply_snapshot_ui_style_to_config(&mut cfg, &live_snap),
            Some("macos")
        );
        assert_eq!(cfg.appearance.ui_style, "macos");
    }

    #[test]
    fn ui_style_persists_roundtrip_to_config_toml() {
        let tmp = std::env::temp_dir().join(format!(
            "neon-settings-ui-style-test-{}.toml",
            std::process::id()
        ));
        let mut cfg = NeonConfig::default();
        cfg.appearance.ui_style = "android".into();
        save_atomic(&tmp, &cfg).expect("save_atomic should succeed");
        let loaded = load_or_default(&tmp);
        assert_eq!(loaded.appearance.ui_style, "android");
        let _ = std::fs::remove_file(&tmp);
    }
}
