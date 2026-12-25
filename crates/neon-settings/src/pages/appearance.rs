//! Appearance settings: Theme (Light/Dark/Auto), Accent Color, ultra-fast async
//! cached Wallpaper Gallery, Glass Blur / Corners / Shadows / High Contrast, and
//! dynamically discovered Cursor, Icon, GTK, and Font settings.

use std::{
    cell::RefCell,
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
    time::{Duration, UNIX_EPOCH},
};

use gtk4::{
    Align, Box as GtkBox, Button, ContentFit, DrawingArea, DropDown, FlowBox, Label, Orientation,
    Overlay, Picture, ScrolledWindow, SelectionMode, StringList, cairo, gdk, gdk_pixbuf, gio,
    glib, prelude::*,
};
use neon_config::{ThemeMode, normalize_ui_style};
use neon_ipc::{AppearanceUpdate, IpcRequest};

use crate::{
    state::{
        SettingsController, apply_system_cursor, apply_toolkit_appearance,
        build_appearance_request, build_effects_request,
    },
    ui::{
        append_rows, boxed_card, clamp_dropdown, dropdown_row, page_reset_footer, page_shell,
        row_separator, run_async, section_heading, setting_row, slider_row,
        style::{M3TonalPalette, parse_hex_rgb},
        toggle_row,
    },
};

const ACCENTS: &[(&str, &str, &str)] = &[
    ("Blue", "#0A84FF", "accent-blue"),
    ("Cyan", "#38BDF8", "accent-cyan"),
    ("Violet", "#AF52DE", "accent-violet"),
    ("Green", "#30D158", "accent-emerald"),
    ("Orange", "#FF9F0A", "accent-amber"),
    ("Rose", "#FF375F", "accent-rose"),
    ("Pink", "#EC4899", "accent-pink"),
];

struct DiscoveredWallpaper {
    source_path: String,
    thumb_path: PathBuf,
    title: String,
}

struct InstalledThemes {
    gtk_themes: Vec<String>,
    icon_themes: Vec<String>,
    cursor_themes: Vec<String>,
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    // ── Desktop UI Style (macOS Style vs Android Material 3 Expressive) ──────
    page.append(&section_heading("Desktop UI Style"));
    let ui_style_card = boxed_card();

    let ui_style_grid = GtkBox::new(Orientation::Horizontal, 12);
    ui_style_grid.add_css_class("ui-style-grid");
    ui_style_grid.set_homogeneous(true);
    ui_style_grid.set_hexpand(true);

    let (macos_card, macos_badge, macos_canvas) = build_ui_style_card(
        "macOS Style",
        "Liquid Glass · macOS Control Center, menu bar & magnifying dock",
        false,
        Rc::clone(&ctrl),
    );
    let (android_card, android_badge, android_canvas) = build_ui_style_card(
        "Android Style",
        "Material 3 Expressive · Dynamic tonal surfaces, Android Quick Settings & Pixel taskbar",
        true,
        Rc::clone(&ctrl),
    );

    let sync_ui_style_cards: Rc<dyn Fn(&str)> = {
        let mac_btn = macos_card.clone();
        let mac_b = macos_badge.clone();
        let mac_c = macos_canvas.clone();
        let and_btn = android_card.clone();
        let and_b = android_badge.clone();
        let and_c = android_canvas.clone();
        Rc::new(move |raw_style: &str| {
            let is_android = normalize_ui_style(raw_style) == "android";
            if is_android {
                mac_btn.remove_css_class("active");
                and_btn.add_css_class("active");
            } else {
                and_btn.remove_css_class("active");
                mac_btn.add_css_class("active");
            }
            mac_b.set_visible(!is_android);
            and_b.set_visible(is_android);
            mac_c.queue_draw();
            and_c.queue_draw();
        })
    };

    sync_ui_style_cards(&ctrl.config.borrow().appearance.ui_style);
    *ctrl.ui_style_sync_cb.borrow_mut() = Some(Rc::clone(&sync_ui_style_cards));

    {
        let ctrl_c = Rc::clone(&ctrl);
        macos_card.connect_clicked(move |_| {
            ctrl_c.set_ui_style("macos");
        });
    }
    {
        let ctrl_c = Rc::clone(&ctrl);
        android_card.connect_clicked(move |_| {
            ctrl_c.set_ui_style("android");
        });
    }

    ui_style_grid.append(&macos_card);
    ui_style_grid.append(&android_card);
    ui_style_card.append(&ui_style_grid);
    page.append(&ui_style_card);

    let redraw_style_previews: Rc<dyn Fn()> = {
        let mac_c = macos_canvas.clone();
        let and_c = android_canvas.clone();
        Rc::new(move || {
            mac_c.queue_draw();
            and_c.queue_draw();
        })
    };

    // ── Theme & Accent ───────────────────────────────────────────────────────
    page.append(&section_heading("Theme"));
    let style_card = boxed_card();

    let preview_row = GtkBox::new(Orientation::Horizontal, 10);
    preview_row.set_halign(Align::Center);
    preview_row.set_margin_top(10);
    preview_row.set_margin_bottom(8);

    let light_btn = build_style_preview_card("Light", "light");
    let dark_btn = build_style_preview_card("Dark", "dark");
    let auto_btn = build_style_preview_card("Auto", "auto");

    let cur_theme = ctrl.config.borrow().appearance.theme;
    match cur_theme {
        ThemeMode::NeonLight => light_btn.add_css_class("active"),
        ThemeMode::NeonDark => dark_btn.add_css_class("active"),
        ThemeMode::Auto => auto_btn.add_css_class("active"),
    }

    let style_btns = vec![
        (light_btn.clone(), ThemeMode::NeonLight, "Switched to Light"),
        (dark_btn.clone(), ThemeMode::NeonDark, "Switched to Dark"),
        (auto_btn.clone(), ThemeMode::Auto, "Switched to Auto"),
    ];
    for (btn, mode, msg) in &style_btns {
        let ctrl_c = Rc::clone(&ctrl);
        let redraw_c = Rc::clone(&redraw_style_previews);
        let mode = *mode;
        let msg = *msg;
        let all: Vec<Button> = style_btns.iter().map(|(b, _, _)| b.clone()).collect();
        let me = btn.clone();
        btn.connect_clicked(move |_| {
            ctrl_c.config.borrow_mut().appearance.theme = mode;
            for b in &all {
                b.remove_css_class("active");
            }
            me.add_css_class("active");
            let is_light = matches!(mode, ThemeMode::NeonLight);
            if let Some(settings) = gtk4::Settings::default() {
                settings.set_gtk_application_prefer_dark_theme(!is_light);
            }
            std::thread::spawn(move || {
                neon_system::portals::sync_system_color_scheme(is_light);
            });
            let req = build_appearance_request(&ctrl_c.config.borrow());
            ctrl_c.persist_and_sync(Some(req), msg);
            redraw_c();
        });
    }

    preview_row.append(&light_btn);
    preview_row.append(&dark_btn);
    preview_row.append(&auto_btn);
    style_card.append(&preview_row);
    style_card.append(&row_separator());

    // Accent swatches
    let accent_row_ctrl = GtkBox::new(Orientation::Horizontal, 6);
    accent_row_ctrl.set_valign(Align::Center);
    let cur_accent = ctrl.config.borrow().appearance.accent_color.clone();
    let mut swatch_btns: Vec<(Button, &'static str, &'static str)> = Vec::new();
    for &(name, hex, css) in ACCENTS {
        let b = Button::new();
        b.add_css_class("accent-circle");
        b.add_css_class(css);
        b.set_tooltip_text(Some(name));
        if cur_accent.eq_ignore_ascii_case(hex) {
            b.add_css_class("active");
        }
        accent_row_ctrl.append(&b);
        swatch_btns.push((b, name, hex));
    }
    for (btn, name, hex) in &swatch_btns {
        let ctrl_c = Rc::clone(&ctrl);
        let redraw_c = Rc::clone(&redraw_style_previews);
        let all: Vec<Button> = swatch_btns.iter().map(|(b, _, _)| b.clone()).collect();
        let me = btn.clone();
        let hex_s = (*hex).to_string();
        let name_s = *name;
        btn.connect_clicked(move |_| {
            ctrl_c.config.borrow_mut().appearance.accent_color = hex_s.clone();
            for b in &all {
                b.remove_css_class("active");
            }
            me.add_css_class("active");
            let req = build_appearance_request(&ctrl_c.config.borrow());
            ctrl_c.persist_and_sync(Some(req), &format!("Accent set to {name_s}"));
            redraw_c();
        });
    }
    style_card.append(&setting_row("Accent Color", "", &accent_row_ctrl));
    page.append(&style_card);

    // ── Wallpaper (100% Async + Persistent Disk Thumbnail Cache) ─────────────
    page.append(&section_heading("Wallpaper"));
    let wp_card = boxed_card();

    let wp_actions = GtkBox::new(Orientation::Horizontal, 8);
    wp_actions.set_valign(Align::Center);
    let auto_wp_btn = Button::with_label("Match Theme");
    auto_wp_btn.add_css_class("settings-secondary-btn");
    let add_wp_btn = Button::with_label("Choose Image…");
    add_wp_btn.add_css_class("settings-secondary-btn");
    wp_actions.append(&auto_wp_btn);
    wp_actions.append(&add_wp_btn);

    wp_card.append(&setting_row("Desktop Wallpaper", "", &wp_actions));
    wp_card.append(&row_separator());

    let wp_flow = FlowBox::new();
    wp_flow.set_selection_mode(SelectionMode::None);
    wp_flow.set_max_children_per_line(4);
    wp_flow.set_min_children_per_line(2);
    wp_flow.set_homogeneous(true);
    wp_flow.set_row_spacing(6);
    wp_flow.set_column_spacing(6);
    wp_flow.set_margin_top(8);
    wp_flow.set_margin_bottom(8);
    wp_flow.set_margin_start(10);
    wp_flow.set_margin_end(10);

    let wp_buttons: Rc<RefCell<Vec<(Button, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let current_wp = ctrl.config.borrow().appearance.wallpaper_path.clone();

    // Stream downscaled 220x136 JPEG thumbnails asynchronously from background worker
    // (cached permanently under ~/.cache/neon-de/wallpaper-thumbs/ so repeat opens take <10ms!)
    let (tx, rx) = mpsc::channel::<DiscoveredWallpaper>();
    std::thread::spawn(move || {
        let cache_dir = wallpaper_thumb_cache_dir();
        let _ = std::fs::create_dir_all(&cache_dir);
        for path in discover_wallpapers().into_iter().take(16) {
            if let Some(thumb_path) = ensure_cached_thumbnail(&path, &cache_dir) {
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Wallpaper")
                    .to_string();
                let item = DiscoveredWallpaper {
                    source_path: path.to_string_lossy().to_string(),
                    thumb_path,
                    title,
                };
                if tx.send(item).is_err() {
                    break;
                }
            }
        }
    });

    {
        let flow_c = wp_flow.clone();
        let btns_c = Rc::clone(&wp_buttons);
        let ctrl_c = Rc::clone(&ctrl);
        let cur_wp_c = current_wp.clone();
        glib::timeout_add_local(Duration::from_millis(16), move || {
            // Drain up to 3 thumbnails per frame to keep UI at locked 60 FPS
            for _ in 0..3 {
                match rx.try_recv() {
                    Ok(item) => {
                        let pic = if let Ok(tex) = gdk::Texture::from_filename(&item.thumb_path) {
                            Picture::for_paintable(&tex)
                        } else {
                            continue;
                        };
                        pic.set_size_request(96, 58);
                        pic.set_content_fit(ContentFit::Cover);
                        pic.add_css_class("wp-thumb-pic");

                        let btn = Button::new();
                        btn.add_css_class("wp-thumb-btn");
                        btn.set_tooltip_text(Some(&item.title));
                        if cur_wp_c.as_deref() == Some(item.source_path.as_str()) {
                            btn.add_css_class("active");
                        }
                        btn.set_child(Some(&pic));

                        let ctrl_click = Rc::clone(&ctrl_c);
                        let all_click = Rc::clone(&btns_c);
                        let path_click = item.source_path.clone();
                        btn.connect_clicked(move |_| {
                            ctrl_click.config.borrow_mut().appearance.wallpaper_path =
                                Some(path_click.clone());
                            for (b, bp) in all_click.borrow().iter() {
                                if bp == &path_click {
                                    b.add_css_class("active");
                                } else {
                                    b.remove_css_class("active");
                                }
                            }
                            let req = build_appearance_request(&ctrl_click.config.borrow());
                            ctrl_click.persist_and_sync(Some(req), "Wallpaper updated");
                        });

                        flow_c.insert(&btn, -1);
                        btns_c.borrow_mut().push((btn, item.source_path));
                    }
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                }
            }
            glib::ControlFlow::Continue
        });
    }

    {
        let ctrl_c = Rc::clone(&ctrl);
        let all = Rc::clone(&wp_buttons);
        auto_wp_btn.connect_clicked(move |_| {
            ctrl_c.config.borrow_mut().appearance.wallpaper_path = None;
            for (b, _) in all.borrow().iter() {
                b.remove_css_class("active");
            }
            let req = build_appearance_request(&ctrl_c.config.borrow());
            ctrl_c.persist_and_sync(Some(req), "Wallpaper reset to match theme");
        });
    }

    {
        let ctrl_c = Rc::clone(&ctrl);
        let all = Rc::clone(&wp_buttons);
        add_wp_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder()
                .title("Select Wallpaper")
                .modal(true)
                .build();
            let ctrl_inner = Rc::clone(&ctrl_c);
            let all_inner = Rc::clone(&all);
            dialog.open(Some(&ctrl_c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let p = path.to_string_lossy().to_string();
                    ctrl_inner.config.borrow_mut().appearance.wallpaper_path = Some(p);
                    for (b, _) in all_inner.borrow().iter() {
                        b.remove_css_class("active");
                    }
                    let req = build_appearance_request(&ctrl_inner.config.borrow());
                    ctrl_inner.persist_and_sync(Some(req), "Applied custom wallpaper");
                }
            });
        });
    }

    wp_card.append(&wp_flow);
    page.append(&wp_card);

    // ── Lock Screen Wallpaper (SDDM) ─────────────────────────────────────────
    let lock_wp_card = boxed_card();
    lock_wp_card.set_margin_top(6);

    let lock_preview_pic = Picture::new();
    lock_preview_pic.set_size_request(112, 64);
    lock_preview_pic.set_can_shrink(true);
    lock_preview_pic.set_content_fit(ContentFit::Cover);
    lock_preview_pic.add_css_class("wp-thumb-pic");
    lock_preview_pic.add_css_class("settings-lock-preview");

    let lock_status_lbl = Label::new(None);
    lock_status_lbl.add_css_class("settings-row-desc");
    lock_status_lbl.set_halign(Align::Start);
    lock_status_lbl.set_wrap(true);

    let refresh_lock_preview: Rc<dyn Fn()> = {
        let ctrl_r = Rc::clone(&ctrl);
        let pic_r = lock_preview_pic.clone();
        let lbl_r = lock_status_lbl.clone();
        Rc::new(move || {
            let (lock_p, desk_p) = {
                let c = ctrl_r.config.borrow();
                (
                    c.appearance.lock_screen_wallpaper_path.clone(),
                    c.appearance.wallpaper_path.clone(),
                )
            };
            let installed_wp = PathBuf::from(crate::pages::profile::SDDM_THEME_WALLPAPER);
            let effective = lock_p
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| desk_p.as_deref().map(PathBuf::from).filter(|p| p.is_file()))
                .or_else(|| installed_wp.is_file().then_some(installed_wp));
            if let Some(ref p) = effective
                && let Ok(tex) = gdk::Texture::from_filename(p)
            {
                pic_r.set_paintable(Some(&tex));
            }
            if lock_p.as_deref().is_some_and(|p| Path::new(p).is_file()) {
                lbl_r.set_text("Custom image ready — click Apply to Login Screen to update SDDM");
            } else {
                lbl_r.set_text("Using current desktop / default SDDM lock screen background");
            }
        })
    };
    refresh_lock_preview();

    let lock_choose_btn = Button::with_label("Choose Image…");
    lock_choose_btn.add_css_class("settings-secondary-btn");
    let lock_use_desk_btn = Button::with_label("Match Desktop");
    lock_use_desk_btn.add_css_class("settings-secondary-btn");
    let lock_apply_btn = Button::with_label("Apply to Login Screen");
    lock_apply_btn.add_css_class("settings-primary-btn");

    let lock_btn_row = GtkBox::new(Orientation::Horizontal, 8);
    lock_btn_row.set_halign(Align::End);
    lock_btn_row.set_valign(Align::Center);
    lock_btn_row.set_margin_top(8);
    lock_btn_row.set_margin_bottom(10);
    lock_btn_row.set_margin_start(12);
    lock_btn_row.set_margin_end(12);
    lock_btn_row.append(&lock_choose_btn);
    lock_btn_row.append(&lock_use_desk_btn);
    lock_btn_row.append(&lock_apply_btn);

    let lock_row = GtkBox::new(Orientation::Horizontal, 12);
    lock_row.add_css_class("settings-row");
    lock_row.set_valign(Align::Center);
    lock_row.append(&lock_preview_pic);

    let lock_meta = GtkBox::new(Orientation::Vertical, 4);
    lock_meta.set_hexpand(true);
    lock_meta.set_valign(Align::Center);
    let lock_title = Label::new(Some("Lock Screen Wallpaper"));
    lock_title.add_css_class("settings-row-title");
    lock_title.set_halign(Align::Start);
    lock_meta.append(&lock_title);
    lock_meta.append(&lock_status_lbl);
    lock_row.append(&lock_meta);
    lock_wp_card.append(&lock_row);
    lock_wp_card.append(&row_separator());
    lock_wp_card.append(&lock_btn_row);
    page.append(&lock_wp_card);

    {
        let ctrl_c = Rc::clone(&ctrl);
        let refresh_c = Rc::clone(&refresh_lock_preview);
        lock_choose_btn.connect_clicked(move |_| {
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&crate::pages::profile::image_file_filter());
            let dialog = gtk4::FileDialog::builder()
                .title("Select Lock Screen Wallpaper")
                .modal(true)
                .filters(&filters)
                .build();
            let ctrl_in = Rc::clone(&ctrl_c);
            let refresh_in = Rc::clone(&refresh_c);
            dialog.open(Some(&ctrl_c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(src_path) = file.path()
                {
                    let ctrl_done = Rc::clone(&ctrl_in);
                    let refresh_done = Rc::clone(&refresh_in);
                    run_async(
                        move || crate::pages::profile::save_lock_screen_wallpaper(&src_path),
                        move |result| match result {
                            Ok(saved) => {
                                ctrl_done.config.borrow_mut().appearance.lock_screen_wallpaper_path =
                                    Some(saved.to_string_lossy().to_string());
                                ctrl_done.persist_and_sync(None, "Lock screen wallpaper saved");
                                refresh_done();
                            }
                            Err(err) => ctrl_done.set_status_err(&err),
                        },
                    );
                }
            });
        });
    }

    {
        let ctrl_c = Rc::clone(&ctrl);
        let refresh_c = Rc::clone(&refresh_lock_preview);
        lock_use_desk_btn.connect_clicked(move |_| {
            let desk = ctrl_c
                .config
                .borrow()
                .appearance
                .wallpaper_path
                .clone()
                .map(PathBuf::from)
                .filter(|p| p.is_file());
            let Some(src_path) = desk else {
                ctrl_c.set_status_err("No custom desktop wallpaper is currently set");
                return;
            };
            let ctrl_done = Rc::clone(&ctrl_c);
            let refresh_done = Rc::clone(&refresh_c);
            run_async(
                move || crate::pages::profile::save_lock_screen_wallpaper(&src_path),
                move |result| match result {
                    Ok(saved) => {
                        ctrl_done.config.borrow_mut().appearance.lock_screen_wallpaper_path =
                            Some(saved.to_string_lossy().to_string());
                        ctrl_done.persist_and_sync(None, "Matched lock screen to desktop wallpaper");
                        refresh_done();
                    }
                    Err(err) => ctrl_done.set_status_err(&err),
                },
            );
        });
    }

    {
        let ctrl_c = Rc::clone(&ctrl);
        let btn_c = lock_apply_btn.clone();
        lock_apply_btn.connect_clicked(move |_| {
            let (lock_wp, desk_wp) = {
                let c = ctrl_c.config.borrow();
                (
                    c.appearance.lock_screen_wallpaper_path.clone(),
                    c.appearance.wallpaper_path.clone(),
                )
            };
            let wp_src = lock_wp
                .or(desk_wp)
                .map(PathBuf::from)
                .filter(|p| p.is_file());
            let Some(wp_path) = wp_src else {
                ctrl_c.set_status_err("Choose a lock screen wallpaper first");
                return;
            };
            btn_c.set_sensitive(false);
            let btn_done = btn_c.clone();
            let ctrl_done = Rc::clone(&ctrl_c);
            run_async(
                move || {
                    let optimized = crate::pages::profile::save_lock_screen_wallpaper(&wp_path)?;
                    crate::pages::profile::sync_to_sddm_via_pkexec(None, Some(&optimized), None)
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(msg) => ctrl_done.set_status_ok(&msg),
                        Err(err) => ctrl_done.set_status_err(&err),
                    }
                },
            );
        });
    }

    // ── Glass, Blur & Surfaces ───────────────────────────────────────────────
    page.append(&section_heading("Glass & Surface"));
    let blur_card = boxed_card();

    let (system_blur_pct, corner_radius, shadows_on, high_contrast) = {
        let c = ctrl.config.borrow();
        let effective_strength = if c.appearance.reduce_blur || !c.effects.blur_enabled {
            0.0
        } else {
            c.effects.blur_strength.clamp(0.0, 2.0)
        };
        (
            f64::from(effective_strength * 50.0).round(),
            f64::from(c.effects.corner_radius),
            c.effects.shadows_enabled,
            c.privacy_accessibility.high_contrast,
        )
    };

    append_rows(
        &blur_card,
        vec![
            slider_row(
                "System Blur",
                "",
                0.0,
                100.0,
                5.0,
                system_blur_pct,
                0,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |pct| {
                        let v = (pct / 50.0).clamp(0.0, 2.0) as f32;
                        let on = pct > 0.5;
                        {
                            let mut c = ctrl_c.config.borrow_mut();
                            c.effects.blur_strength = v;
                            c.effects.blur_enabled = on;
                            c.appearance.reduce_blur = !on;
                        }
                        let fx_req = build_effects_request(&ctrl_c.config.borrow());
                        let app_req = build_appearance_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(
                            Some(app_req),
                            &format!("System blur: {:.0}%", pct),
                        );
                        let _ = ctrl_c.send_ipc(fx_req);
                    }
                },
            ),
            slider_row(
                "Window Corner Radius",
                "",
                0.0,
                24.0,
                1.0,
                corner_radius,
                0,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |val| {
                        ctrl_c.config.borrow_mut().effects.corner_radius = val as f32;
                        let req = build_effects_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), &format!("Corner radius: {val:.0}px"));
                    }
                },
            ),
            toggle_row("Window Shadows", "", shadows_on, {
                let ctrl_c = Rc::clone(&ctrl);
                move |active| {
                    ctrl_c.config.borrow_mut().effects.shadows_enabled = active;
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated window shadows");
                }
            }),
            toggle_row("High Contrast", "", high_contrast, {
                let ctrl_c = Rc::clone(&ctrl);
                move |active| {
                    ctrl_c.config.borrow_mut().privacy_accessibility.high_contrast = active;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated high contrast mode");
                }
            }),
        ],
    );
    page.append(&blur_card);

    // ── Cursor, Icons, GTK Theme & Fonts (Themes Discovered Asynchronously) ──
    page.append(&section_heading("Cursor, Icons & Typography"));
    let theme_card = boxed_card();
    let theme_rows_holder = GtkBox::new(Orientation::Vertical, 0);
    theme_card.append(&theme_rows_holder);
    page.append(&theme_card);

    {
        let holder = theme_rows_holder.clone();
        let ctrl_done = Rc::clone(&ctrl);
        run_async(discover_installed_themes, move |themes| {
            populate_toolkit_card(&holder, ctrl_done, themes);
        });
    }

    page.append(&page_reset_footer("appearance", "Appearance", &ctrl));
    scroller
}

fn populate_toolkit_card(
    holder: &GtkBox,
    ctrl: Rc<SettingsController>,
    themes: InstalledThemes,
) {
    let (cur_cursor, cur_size, cur_icon, cur_gtk, cur_font, cur_font_sz, cur_font_scale) = {
        let a = &ctrl.config.borrow().appearance;
        (
            a.cursor_theme.clone(),
            a.cursor_size,
            a.icon_theme.clone(),
            a.gtk_theme.clone(),
            a.font_family.clone(),
            f64::from(a.font_size),
            a.font_scale,
        )
    };

    let mut rows = Vec::new();

    // Cursor Theme
    let mut cursor_list = themes.cursor_themes;
    if !cursor_list.iter().any(|c| c == &cur_cursor) {
        cursor_list.insert(0, cur_cursor.clone());
    }
    let cursor_refs: Vec<&str> = cursor_list.iter().map(String::as_str).collect();
    let cursor_idx = cursor_list
        .iter()
        .position(|c| c == &cur_cursor)
        .unwrap_or(0) as u32;
    let cursor_dd = DropDown::new(Some(StringList::new(&cursor_refs)), gtk4::Expression::NONE);
    cursor_dd.set_valign(Align::Center);
    clamp_dropdown(&cursor_dd, 20);
    cursor_dd.set_selected(cursor_idx);
    {
        let ctrl_c = Rc::clone(&ctrl);
        let list = cursor_list.clone();
        cursor_dd.connect_selected_notify(move |d| {
            if let Some(name) = list.get(d.selected() as usize) {
                ctrl_c.config.borrow_mut().appearance.cursor_theme = name.clone();
                let sz = ctrl_c.config.borrow().appearance.cursor_size;
                apply_system_cursor(name, sz);
                let req = build_appearance_request(&ctrl_c.config.borrow());
                ctrl_c.persist_and_sync(Some(req), &format!("Cursor theme: {name}"));
            }
        });
    }
    rows.push(setting_row("Cursor Theme", "", &cursor_dd));

    // Pointer Size
    let cursor_sizes: [u32; 5] = [16, 18, 20, 24, 32];
    let cur_sz_idx = cursor_sizes
        .iter()
        .enumerate()
        .min_by_key(|(_, s)| (**s as i32 - cur_size as i32).abs())
        .map(|(i, _)| i as u32)
        .unwrap_or(2);
    rows.push(dropdown_row(
        "Pointer Size",
        "",
        &["16 px", "18 px", "20 px (macOS)", "24 px", "32 px"],
        cur_sz_idx,
        {
            let ctrl_c = Rc::clone(&ctrl);
            move |idx| {
                let sz = cursor_sizes.get(idx as usize).copied().unwrap_or(20);
                ctrl_c.config.borrow_mut().appearance.cursor_size = sz;
                let theme = ctrl_c.config.borrow().appearance.cursor_theme.clone();
                apply_system_cursor(&theme, sz);
                let req = build_appearance_request(&ctrl_c.config.borrow());
                ctrl_c.persist_and_sync(Some(req), &format!("Pointer size: {sz}px"));
            }
        },
    ));

    // Icon Theme
    let mut icon_list = themes.icon_themes;
    if !icon_list.iter().any(|i| i == &cur_icon) {
        icon_list.insert(0, cur_icon.clone());
    }
    let icon_refs: Vec<&str> = icon_list.iter().map(String::as_str).collect();
    let icon_idx = icon_list.iter().position(|i| i == &cur_icon).unwrap_or(0) as u32;
    let icon_dd = DropDown::new(Some(StringList::new(&icon_refs)), gtk4::Expression::NONE);
    icon_dd.set_valign(Align::Center);
    clamp_dropdown(&icon_dd, 20);
    icon_dd.set_selected(icon_idx);
    {
        let ctrl_c = Rc::clone(&ctrl);
        let list = icon_list.clone();
        icon_dd.connect_selected_notify(move |d| {
            if let Some(name) = list.get(d.selected() as usize) {
                ctrl_c.config.borrow_mut().appearance.icon_theme = name.clone();
                apply_toolkit_appearance(None, Some(name), None, None);
                let req = build_appearance_request(&ctrl_c.config.borrow());
                ctrl_c.persist_and_sync(Some(req), &format!("Icon theme: {name}"));
            }
        });
    }
    rows.push(setting_row("Icon Theme", "", &icon_dd));

    // GTK Theme
    if !themes.gtk_themes.is_empty() {
        let mut gtk_list = themes.gtk_themes;
        if !gtk_list.iter().any(|g| g == &cur_gtk) {
            gtk_list.insert(0, cur_gtk.clone());
        }
        let gtk_refs: Vec<&str> = gtk_list.iter().map(String::as_str).collect();
        let gtk_idx = gtk_list.iter().position(|g| g == &cur_gtk).unwrap_or(0) as u32;
        let gtk_dd = DropDown::new(Some(StringList::new(&gtk_refs)), gtk4::Expression::NONE);
        gtk_dd.set_valign(Align::Center);
        clamp_dropdown(&gtk_dd, 20);
        gtk_dd.set_selected(gtk_idx);
        {
            let ctrl_c = Rc::clone(&ctrl);
            let list = gtk_list.clone();
            gtk_dd.connect_selected_notify(move |d| {
                if let Some(name) = list.get(d.selected() as usize) {
                    ctrl_c.config.borrow_mut().appearance.gtk_theme = name.clone();
                    apply_toolkit_appearance(Some(name), None, None, None);
                    ctrl_c.persist_and_sync(None, &format!("GTK theme: {name}"));
                }
            });
        }
        rows.push(setting_row("GTK Theme", "", &gtk_dd));
    }

    // System Font, Size & Scale
    let font_families_owned = discover_installed_ui_fonts(&cur_font);
    let font_families: Vec<&str> = font_families_owned.iter().map(String::as_str).collect();
    let font_idx = font_families
        .iter()
        .position(|f| f.eq_ignore_ascii_case(cur_font.as_str()))
        .unwrap_or(0) as u32;

    rows.push(dropdown_row(
        "System Font",
        "",
        &font_families,
        font_idx,
        {
            let ctrl_c = Rc::clone(&ctrl);
            let fams = font_families_owned.clone();
            move |idx| {
                let fam = fams
                    .get(idx as usize)
                    .cloned()
                    .unwrap_or_else(|| "Inter".to_string());
                let (sz, sc) = {
                    let mut cfg = ctrl_c.config.borrow_mut();
                    cfg.appearance.font_family = fam.clone();
                    (cfg.appearance.font_size, cfg.appearance.font_scale)
                };
                let spec = format!("{fam} {sz}");
                apply_toolkit_appearance(None, None, Some(&spec), Some(sc));
                let req = IpcRequest::from(AppearanceUpdate {
                    font_family: Some(fam),
                    font_size: Some(sz),
                    font_scale: Some(sc),
                    ..Default::default()
                });
                ctrl_c.persist_and_sync(Some(req), &format!("Font: {spec}"));
            }
        },
    ));

    rows.push(slider_row(
        "Font Size",
        "",
        8.0,
        18.0,
        1.0,
        cur_font_sz,
        0,
        {
            let ctrl_c = Rc::clone(&ctrl);
            move |val| {
                let sz = val.round().clamp(8.0, 24.0) as u8;
                let (fam, sc) = {
                    let mut cfg = ctrl_c.config.borrow_mut();
                    cfg.appearance.font_size = sz;
                    (cfg.appearance.font_family.clone(), cfg.appearance.font_scale)
                };
                let spec = format!("{fam} {sz}");
                apply_toolkit_appearance(None, None, Some(&spec), Some(sc));
                let req = IpcRequest::from(AppearanceUpdate {
                    font_family: Some(fam),
                    font_size: Some(sz),
                    font_scale: Some(sc),
                    ..Default::default()
                });
                ctrl_c.persist_and_sync(Some(req), &format!("Font size: {sz} pt"));
            }
        },
    ));

    rows.push(slider_row(
        "Text Scaling",
        "",
        0.8,
        1.6,
        0.05,
        cur_font_scale,
        2,
        {
            let ctrl_c = Rc::clone(&ctrl);
            move |val| {
                let sc = val.clamp(0.75, 2.0);
                let (fam, sz) = {
                    let mut cfg = ctrl_c.config.borrow_mut();
                    cfg.appearance.font_scale = sc;
                    (cfg.appearance.font_family.clone(), cfg.appearance.font_size)
                };
                let spec = format!("{fam} {sz}");
                apply_toolkit_appearance(None, None, Some(&spec), Some(sc));
                let req = IpcRequest::from(AppearanceUpdate {
                    font_family: Some(fam),
                    font_size: Some(sz),
                    font_scale: Some(sc),
                    ..Default::default()
                });
                ctrl_c.persist_and_sync(Some(req), &format!("Text scaling: {sc:.2}x"));
            }
        },
    ));

    append_rows(holder, rows);
}

fn build_ui_style_card(
    title: &str,
    subtitle: &str,
    is_android: bool,
    ctrl: Rc<SettingsController>,
) -> (Button, Label, DrawingArea) {
    let btn = Button::new();
    btn.add_css_class("ui-style-card");
    btn.set_hexpand(true);

    let vbox = GtkBox::new(Orientation::Vertical, 8);
    vbox.set_hexpand(true);

    let preview_box = GtkBox::new(Orientation::Vertical, 0);
    preview_box.add_css_class("ui-style-preview-box");
    preview_box.set_overflow(gtk4::Overflow::Hidden);
    preview_box.set_hexpand(true);

    let canvas = DrawingArea::new();
    canvas.set_content_width(184);
    canvas.set_content_height(112);
    canvas.set_hexpand(true);
    canvas.set_vexpand(false);
    {
        let ctrl_draw = Rc::clone(&ctrl);
        canvas.set_draw_func(move |_, cr, w, h| {
            if w <= 0 || h <= 0 {
                return;
            }
            let (is_light, accent) = {
                let c = ctrl_draw.config.borrow();
                (
                    c.appearance.theme == ThemeMode::NeonLight,
                    c.appearance.accent_color.clone(),
                )
            };
            if is_android {
                draw_android_preview(cr, f64::from(w), f64::from(h), is_light, &accent);
            } else {
                draw_macos_preview(cr, f64::from(w), f64::from(h), is_light, &accent);
            }
        });
    }

    let badge = Label::new(Some("✓ Active"));
    badge.add_css_class("ui-style-check-badge");
    badge.set_halign(Align::End);
    badge.set_valign(Align::Start);
    badge.set_margin_top(6);
    badge.set_margin_end(6);

    let overlay = Overlay::new();
    overlay.set_child(Some(&canvas));
    overlay.add_overlay(&badge);
    preview_box.append(&overlay);

    let text_box = GtkBox::new(Orientation::Vertical, 2);
    text_box.set_hexpand(true);
    text_box.set_margin_start(2);
    text_box.set_margin_end(2);

    let title_lbl = Label::new(Some(title));
    title_lbl.add_css_class("ui-style-card-title");
    title_lbl.set_halign(Align::Start);
    title_lbl.set_xalign(0.0);

    let sub_lbl = Label::new(Some(subtitle));
    sub_lbl.add_css_class("ui-style-card-subtitle");
    sub_lbl.set_halign(Align::Start);
    sub_lbl.set_xalign(0.0);
    sub_lbl.set_wrap(true);
    sub_lbl.set_max_width_chars(30);

    text_box.append(&title_lbl);
    text_box.append(&sub_lbl);

    vbox.append(&preview_box);
    vbox.append(&text_box);
    btn.set_child(Some(&vbox));

    (btn, badge, canvas)
}

fn cairo_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

fn draw_macos_preview(cr: &cairo::Context, w: f64, h: f64, light: bool, accent_hex: &str) {
    cr.set_antialias(cairo::Antialias::Best);
    let (ar, ag, ab) = parse_hex_rgb(accent_hex).unwrap_or((10.0 / 255.0, 132.0 / 255.0, 1.0));

    // Crisp macOS wallpaper gradient backdrop
    let bg = cairo::LinearGradient::new(0.0, 0.0, w, h);
    if light {
        bg.add_color_stop_rgb(0.0, 0.44, 0.72, 0.98);
        bg.add_color_stop_rgb(0.52, 0.28, 0.52, 0.94);
        bg.add_color_stop_rgb(1.0, 0.48, 0.36, 0.88);
    } else {
        bg.add_color_stop_rgb(0.0, 0.08, 0.11, 0.25);
        bg.add_color_stop_rgb(0.55, 0.13, 0.23, 0.44);
        bg.add_color_stop_rgb(1.0, 0.24, 0.15, 0.42);
    }
    let _ = cr.set_source(&bg);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Soft glowing orb accent in backdrop
    let glow = cairo::RadialGradient::new(w * 0.25, h * 0.35, 2.0, w * 0.25, h * 0.35, w * 0.55);
    glow.add_color_stop_rgba(0.0, ar, ag, ab, if light { 0.32 } else { 0.36 });
    glow.add_color_stop_rgba(1.0, ar, ag, ab, 0.0);
    let _ = cr.set_source(&glow);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // 1. macOS Top Menu Bar (full-width translucent bar)
    let bar_h = 12.0;
    if light {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.62);
    } else {
        cr.set_source_rgba(0.09, 0.10, 0.14, 0.62);
    }
    cr.rectangle(0.0, 0.0, w, bar_h);
    let _ = cr.fill();
    cr.set_source_rgba(1.0, 1.0, 1.0, if light { 0.40 } else { 0.14 });
    cr.rectangle(0.0, bar_h - 0.6, w, 0.6);
    let _ = cr.fill();

    let bar_fg = if light {
        (0.10, 0.10, 0.14, 0.85)
    } else {
        (0.96, 0.97, 1.0, 0.88)
    };
    cr.set_source_rgba(bar_fg.0, bar_fg.1, bar_fg.2, bar_fg.3);
    cr.arc(9.0, bar_h * 0.5, 2.4, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
    for (idx, mw) in [14.0, 11.0, 12.0].iter().enumerate() {
        cairo_rounded_rect(cr, 16.0 + (idx as f64) * 16.0, 4.5, *mw, 3.0, 1.5);
        let _ = cr.fill();
    }
    // Right menu bar icons & clock bar
    cairo_rounded_rect(cr, w - 26.0, 4.5, 18.0, 3.0, 1.5);
    let _ = cr.fill();
    cr.arc(w - 32.0, bar_h * 0.5, 2.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    // 2. Mini macOS App Window (left side, traffic lights)
    let win_x = 10.0;
    let win_y = 20.0;
    let win_w = (w * 0.44).max(66.0);
    let win_h = 54.0;
    cairo_rounded_rect(cr, win_x, win_y, win_w, win_h, 6.0);
    if light {
        cr.set_source_rgba(0.98, 0.98, 0.99, 0.88);
    } else {
        cr.set_source_rgba(0.15, 0.16, 0.19, 0.86);
    }
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, if light { 0.72 } else { 0.18 });
    cr.set_line_width(0.8);
    let _ = cr.stroke();

    // Authentic traffic light dots
    for (i, (r, g, b)) in [
        (1.0, 0.37, 0.34),
        (0.99, 0.74, 0.18),
        (0.16, 0.78, 0.25),
    ]
    .iter()
    .enumerate()
    {
        cr.set_source_rgb(*r, *g, *b);
        cr.arc(win_x + 7.5 + (i as f64) * 6.0, win_y + 7.0, 2.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }
    // Subtle window skeleton rows
    for row in 0..3 {
        let ry = win_y + 16.0 + (row as f64) * 10.5;
        cairo_rounded_rect(cr, win_x + 7.0, ry, win_w - 16.0, 5.0, 2.5);
        if light {
            cr.set_source_rgba(0.12, 0.14, 0.18, if row == 0 { 0.16 } else { 0.09 });
        } else {
            cr.set_source_rgba(1.0, 1.0, 1.0, if row == 0 { 0.18 } else { 0.09 });
        }
        let _ = cr.fill();
    }

    // 3. macOS Liquid Glass Control Center Card (top-right)
    let cc_w = (w * 0.42).max(74.0);
    let cc_h = 62.0;
    let cc_x = w - cc_w - 8.0;
    let cc_y = 17.0;
    cairo_rounded_rect(cr, cc_x, cc_y, cc_w, cc_h, 9.0);
    if light {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.70);
    } else {
        cr.set_source_rgba(0.13, 0.15, 0.20, 0.76);
    }
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, if light { 0.85 } else { 0.28 });
    cr.set_line_width(0.9);
    let _ = cr.stroke();

    // Control Center connectivity tile (left) & media tile (right)
    let inner_pad = 5.0;
    let half_w = (cc_w - inner_pad * 3.0) * 0.5;
    cairo_rounded_rect(cr, cc_x + inner_pad, cc_y + inner_pad, half_w, 26.0, 5.5);
    cr.set_source_rgba(
        if light { 1.0 } else { 0.24 },
        if light { 1.0 } else { 0.26 },
        if light { 1.0 } else { 0.32 },
        if light { 0.76 } else { 0.72 },
    );
    let _ = cr.fill();
    // Active Wi-Fi & BT accent circles inside left tile
    for idx in 0..2 {
        let cy = cc_y + inner_pad + 7.0 + (idx as f64) * 12.0;
        cr.set_source_rgb(ar, ag, ab);
        cr.arc(cc_x + inner_pad + 6.5, cy, 3.6, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cairo_rounded_rect(cr, cc_x + inner_pad + 12.5, cy - 1.5, (half_w - 16.0).max(6.0), 3.0, 1.5);
        cr.set_source_rgba(bar_fg.0, bar_fg.1, bar_fg.2, 0.55);
        let _ = cr.fill();
    }

    // Right compact square tile
    cairo_rounded_rect(
        cr,
        cc_x + inner_pad * 2.0 + half_w,
        cc_y + inner_pad,
        half_w,
        26.0,
        5.5,
    );
    cr.set_source_rgba(
        if light { 1.0 } else { 0.24 },
        if light { 1.0 } else { 0.26 },
        if light { 1.0 } else { 0.32 },
        if light { 0.76 } else { 0.72 },
    );
    let _ = cr.fill();
    cairo_rounded_rect(
        cr,
        cc_x + inner_pad * 2.0 + half_w + 5.0,
        cc_y + inner_pad + 5.0,
        10.0,
        10.0,
        3.0,
    );
    cr.set_source_rgba(ar, ag, ab, 0.85);
    let _ = cr.fill();

    // Two sleek macOS glass sliders at bottom of Control Center
    for (idx, fill_frac) in [0.72, 0.54].iter().enumerate() {
        let sy = cc_y + 37.0 + (idx as f64) * 11.5;
        let sw = cc_w - inner_pad * 2.0;
        cairo_rounded_rect(cr, cc_x + inner_pad, sy, sw, 6.5, 3.25);
        cr.set_source_rgba(
            if light { 0.0 } else { 1.0 },
            if light { 0.0 } else { 1.0 },
            if light { 0.0 } else { 1.0 },
            0.14,
        );
        let _ = cr.fill();
        let fw = (sw * fill_frac).max(8.0);
        cairo_rounded_rect(cr, cc_x + inner_pad, sy, fw, 6.5, 3.25);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
        let _ = cr.fill();
    }

    // 4. Floating macOS Magnifying Dock at bottom center
    let dock_w = (w * 0.56).min(118.0);
    let dock_h = 18.0;
    let dock_x = (w - dock_w) * 0.5;
    let dock_y = h - dock_h - 5.0;
    cairo_rounded_rect(cr, dock_x, dock_y, dock_w, dock_h, 7.0);
    if light {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.58);
    } else {
        cr.set_source_rgba(0.15, 0.17, 0.22, 0.68);
    }
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, if light { 0.82 } else { 0.28 });
    cr.set_line_width(0.85);
    let _ = cr.stroke();

    let dock_colors = [
        (0.04, 0.52, 1.0),
        (0.19, 0.82, 0.35),
        (0.69, 0.32, 0.87),
        (1.0, 0.62, 0.04),
        (1.0, 0.22, 0.37),
    ];
    let step = dock_w / 6.0;
    for (i, (r, g, b)) in dock_colors.iter().enumerate() {
        let is_center = i == 2;
        let sz = if is_center { 13.5 } else { 10.5 };
        let ix = dock_x + step * (i as f64 + 1.0) - sz * 0.5;
        let iy = if is_center {
            dock_y + (dock_h - sz) * 0.5 - 2.6
        } else {
            dock_y + (dock_h - sz) * 0.5
        };
        cairo_rounded_rect(cr, ix, iy, sz, sz, 3.2);
        cr.set_source_rgb(*r, *g, *b);
        let _ = cr.fill();
    }
}

fn draw_android_preview(cr: &cairo::Context, w: f64, h: f64, light: bool, accent_hex: &str) {
    cr.set_antialias(cairo::Antialias::Best);
    let m3 = M3TonalPalette::from_accent(accent_hex, light);

    let c_surf = parse_hex_rgb(&m3.surface).unwrap_or((0.09, 0.10, 0.12));
    let c_sc = parse_hex_rgb(&m3.surface_container).unwrap_or((0.14, 0.16, 0.19));
    let c_sch = parse_hex_rgb(&m3.surface_container_high).unwrap_or((0.18, 0.20, 0.24));
    let c_schh = parse_hex_rgb(&m3.surface_container_highest).unwrap_or((0.24, 0.27, 0.32));
    let c_pri = parse_hex_rgb(&m3.primary).unwrap_or((0.52, 0.76, 0.96));
    let c_on_pri = parse_hex_rgb(&m3.on_primary).unwrap_or((0.05, 0.15, 0.26));
    let c_pri_c = parse_hex_rgb(&m3.primary_container).unwrap_or((0.12, 0.28, 0.45));
    let c_on_pri_c = parse_hex_rgb(&m3.on_primary_container).unwrap_or((0.85, 0.92, 0.99));
    let c_on_surf = parse_hex_rgb(&m3.on_surface).unwrap_or((0.92, 0.93, 0.95));

    // Dynamic Material You tonal wallpaper backdrop
    let bg = cairo::LinearGradient::new(0.0, 0.0, w, h);
    bg.add_color_stop_rgb(0.0, c_surf.0, c_surf.1, c_surf.2);
    bg.add_color_stop_rgb(0.55, c_pri_c.0, c_pri_c.1, c_pri_c.2);
    bg.add_color_stop_rgb(1.0, c_sc.0, c_sc.1, c_sc.2);
    let _ = cr.set_source(&bg);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Organic Material You expressive tonal blob
    cr.set_source_rgba(c_pri.0, c_pri.1, c_pri.2, if light { 0.22 } else { 0.18 });
    cr.arc(w * 0.18, h * 0.56, h * 0.42, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    // 1. Android Status Bar (Left clock "12:30" + Right tonal status pill)
    let bar_h = 14.0;
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(7.8);
    cr.set_source_rgba(c_on_surf.0, c_on_surf.1, c_on_surf.2, 0.95);
    cr.move_to(8.0, 10.2);
    let _ = cr.show_text("12:30");

    // Notification dot beside clock
    cr.set_source_rgb(c_pri.0, c_pri.1, c_pri.2);
    cr.arc(34.5, 7.5, 2.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    // Right status pill capsule (Wi-Fi + battery)
    let pill_w = 34.0;
    cairo_rounded_rect(cr, w - pill_w - 7.0, 3.0, pill_w, 8.5, 4.25);
    cr.set_source_rgba(c_sch.0, c_sch.1, c_sch.2, 0.88);
    let _ = cr.fill();
    cr.set_source_rgba(c_on_surf.0, c_on_surf.1, c_on_surf.2, 0.85);
    cr.arc(w - pill_w + 1.0, 7.25, 1.8, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
    cairo_rounded_rect(cr, w - 21.0, 5.3, 10.0, 4.0, 1.6);
    let _ = cr.fill();

    // 2. Android Material 3 Expressive Quick Settings Shade (upper-right / dominant card)
    let qs_w = (w * 0.62).max(110.0);
    let qs_h = 64.0;
    let qs_x = w - qs_w - 8.0;
    let qs_y = 16.0;
    cairo_rounded_rect(cr, qs_x, qs_y, qs_w, qs_h, 13.0);
    cr.set_source_rgb(c_sc.0, c_sc.1, c_sc.2);
    let _ = cr.fill();

    // Thick Material 3 Expressive pill slider at top of QS shade (with vertical pill handle!)
    let pad = 6.5;
    let sl_x = qs_x + pad;
    let sl_y = qs_y + pad;
    let sl_w = qs_w - pad * 2.0;
    let sl_h = 11.5;
    cairo_rounded_rect(cr, sl_x, sl_y, sl_w, sl_h, sl_h * 0.5);
    cr.set_source_rgb(c_schh.0, c_schh.1, c_schh.2);
    let _ = cr.fill();
    let fill_w = sl_w * 0.66;
    cairo_rounded_rect(cr, sl_x, sl_y, fill_w - 3.5, sl_h, sl_h * 0.5);
    cr.set_source_rgb(c_pri.0, c_pri.1, c_pri.2);
    let _ = cr.fill();
    // Expressive vertical pill handle with gap
    cairo_rounded_rect(cr, sl_x + fill_w - 1.0, sl_y - 1.5, 3.0, sl_h + 3.0, 1.5);
    cr.set_source_rgb(c_pri.0, c_pri.1, c_pri.2);
    let _ = cr.fill();

    // 2x2 Quick Settings Tiles showing pill <-> squircle shape morph!
    let gap = 4.5;
    let tile_w = (sl_w - gap) * 0.5;
    let tile_h = 17.5;
    let row1_y = sl_y + sl_h + 5.5;
    let row2_y = row1_y + tile_h + gap;

    let tiles = [
        // (x, y, radius, fill_rgb, fg_rgb) — active tiles morph into expressive squircles!
        (sl_x, row1_y, 6.0, c_pri, c_on_pri),
        (sl_x + tile_w + gap, row1_y, 6.0, c_pri_c, c_on_pri_c),
        // inactive tiles stay full M3 pills!
        (sl_x, row2_y, tile_h * 0.5, c_schh, c_on_surf),
        (sl_x + tile_w + gap, row2_y, tile_h * 0.5, c_schh, c_on_surf),
    ];
    for (tx, ty, tr, fill_c, fg_c) in tiles {
        cairo_rounded_rect(cr, tx, ty, tile_w, tile_h, tr);
        cr.set_source_rgb(fill_c.0, fill_c.1, fill_c.2);
        let _ = cr.fill();
        // Icon dot + label bar inside tile
        cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.92);
        cr.arc(tx + 8.5, ty + tile_h * 0.5, 2.7, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cairo_rounded_rect(cr, tx + 14.0, ty + tile_h * 0.5 - 1.5, (tile_w - 20.0).max(8.0), 3.0, 1.5);
        cr.set_source_rgba(fg_c.0, fg_c.1, fg_c.2, 0.72);
        let _ = cr.fill();
    }

    // Subtle M3 clock widget on left desktop space
    cairo_rounded_rect(cr, 9.0, 24.0, (qs_x - 16.0).max(26.0), 34.0, 11.0);
    cr.set_source_rgba(c_pri_c.0, c_pri_c.1, c_pri_c.2, 0.85);
    let _ = cr.fill();
    cairo_rounded_rect(cr, 14.0, 32.0, (qs_x - 26.0).max(16.0), 6.0, 3.0);
    cr.set_source_rgba(c_on_pri_c.0, c_on_pri_c.1, c_on_pri_c.2, 0.85);
    let _ = cr.fill();
    cairo_rounded_rect(cr, 14.0, 42.0, (qs_x - 32.0).max(12.0), 4.0, 2.0);
    cr.set_source_rgba(c_on_pri_c.0, c_on_pri_c.1, c_on_pri_c.2, 0.55);
    let _ = cr.fill();

    // 3. Android Pixel Taskbar Dock at bottom center (tonal pill + App Drawer squircle + circular icons)
    let dock_w = (w * 0.72).min(138.0);
    let dock_h = 20.0;
    let dock_x = (w - dock_w) * 0.5;
    let dock_y = h - dock_h - 4.5;
    cairo_rounded_rect(cr, dock_x, dock_y, dock_w, dock_h, dock_h * 0.5);
    cr.set_source_rgb(c_sch.0, c_sch.1, c_sch.2);
    let _ = cr.fill();

    // Squircle App Drawer button on left of taskbar
    let ad_sz = 12.0;
    let ad_x = dock_x + 6.0;
    let ad_y = dock_y + (dock_h - ad_sz) * 0.5;
    cairo_rounded_rect(cr, ad_x, ad_y, ad_sz, ad_sz, 4.0);
    cr.set_source_rgb(c_pri_c.0, c_pri_c.1, c_pri_c.2);
    let _ = cr.fill();
    cr.set_source_rgb(c_on_pri_c.0, c_on_pri_c.1, c_on_pri_c.2);
    for gy in 0..2 {
        for gx in 0..2 {
            cr.arc(
                ad_x + 4.0 + (gx as f64) * 4.0,
                ad_y + 4.0 + (gy as f64) * 4.0,
                1.05,
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        }
    }

    // Subtle divider between App Drawer and pinned apps
    cr.set_source_rgba(c_on_surf.0, c_on_surf.1, c_on_surf.2, 0.20);
    cr.rectangle(ad_x + ad_sz + 5.0, dock_y + 5.0, 0.9, dock_h - 10.0);
    let _ = cr.fill();

    // Circular Material You app icons + active pill indicator bar
    let icons_start = ad_x + ad_sz + 13.0;
    let icons_span = dock_w - (icons_start - dock_x) - 8.0;
    let icon_colors = [c_pri, c_pri_c, c_schh, c_pri];
    let count = icon_colors.len();
    let stride = if count > 1 {
        icons_span / (count as f64)
    } else {
        icons_span
    };
    for (i, ic) in icon_colors.iter().enumerate() {
        let cx = icons_start + stride * (i as f64 + 0.5);
        let cy = dock_y + dock_h * 0.5 - 0.5;
        cr.set_source_rgb(ic.0, ic.1, ic.2);
        cr.arc(cx, cy, 5.2, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        if i == 0 {
            // Active app pill bar underneath
            cairo_rounded_rect(cr, cx - 4.0, dock_y + dock_h - 3.0, 8.0, 1.8, 0.9);
            cr.set_source_rgb(c_pri.0, c_pri.1, c_pri.2);
            let _ = cr.fill();
        }
    }
    let _ = bar_h;
}

fn build_style_preview_card(label: &str, kind: &str) -> Button {
    let btn = Button::new();
    btn.add_css_class("style-preview-btn");

    let vbox = GtkBox::new(Orientation::Vertical, 6);
    vbox.set_halign(Align::Center);

    let frame = GtkBox::new(Orientation::Vertical, 0);
    frame.add_css_class("style-preview-frame");
    frame.add_css_class(match kind {
        "light" => "style-preview-light-bg",
        "auto" => "style-preview-auto-bg",
        _ => "style-preview-dark-bg",
    });
    frame.set_halign(Align::Center);
    frame.set_valign(Align::Center);

    let mini = GtkBox::new(Orientation::Vertical, 0);
    mini.add_css_class(if kind == "light" {
        "style-mini-win-light"
    } else {
        "style-mini-win-dark"
    });
    mini.set_halign(Align::Center);
    mini.set_valign(Align::Center);
    frame.append(&mini);

    let lbl = Label::new(Some(label));
    lbl.add_css_class("settings-row-title");
    vbox.append(&frame);
    vbox.append(&lbl);
    btn.set_child(Some(&vbox));
    btn
}

fn wallpaper_thumb_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(xdg).join("neon-de/wallpaper-thumbs");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache/neon-de/wallpaper-thumbs");
    }
    PathBuf::from("/tmp/neon-de-wallpaper-thumbs")
}

fn ensure_cached_thumbnail(src: &Path, cache_dir: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(src).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut hasher = DefaultHasher::new();
    src.hash(&mut hasher);
    meta.len().hash(&mut hasher);
    mtime.hash(&mut hasher);
    let key = format!("{:016x}.jpg", hasher.finish());
    let dest = cache_dir.join(key);

    if dest.exists() {
        return Some(dest);
    }

    let pb = gdk_pixbuf::Pixbuf::from_file_at_scale(src, 220, 136, true).ok()?;
    let tmp = dest.with_extension("jpg.tmp");
    pb.savev(&tmp, "jpeg", &[("quality", "80")]).ok()?;
    let _ = std::fs::rename(&tmp, &dest);
    Some(dest)
}

fn discover_wallpapers() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Pictures/Wallpapers"));
    }
    dirs.push(PathBuf::from("/usr/share/backgrounds"));

    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && let Some(ext) = path.extension().and_then(|s| s.to_str())
                && matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "webp"
                )
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn discover_installed_themes() -> InstalledThemes {
    let mut icon_dirs = vec![PathBuf::from("/usr/share/icons")];
    let mut gtk_dirs = vec![PathBuf::from("/usr/share/themes")];
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        icon_dirs.push(h.join(".local/share/icons"));
        icon_dirs.push(h.join(".icons"));
        gtk_dirs.push(h.join(".local/share/themes"));
        gtk_dirs.push(h.join(".themes"));
    }

    let mut cursors = Vec::new();
    let mut icons = Vec::new();
    for dir in icon_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if matches!(name, "default" | "hicolor" | "locolor") {
                continue;
            }
            if p.join("cursors").is_dir() && !cursors.iter().any(|x| x == name) {
                cursors.push(name.to_string());
            }
            // Include any theme with `index.theme` and at least one non-cursor icon directory
            // (covering `apps/`, `scalable/`, `48x48/`, numeric dirs like `48/` in Numix-Circle,
            // and dual icon+cursor themes like `Adwaita` / `Yaru` / `bloom`), while excluding
            // cursor-only packs that only contain `cursors/`.
            let has_icon_dirs = std::fs::read_dir(&p).ok().is_some_and(|rd| {
                rd.flatten().any(|sub| {
                    let sub_path = sub.path();
                    sub_path.is_dir()
                        && sub_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| !matches!(n, "cursors" | "cursors_scalable"))
                })
            });
            if p.join("index.theme").is_file()
                && has_icon_dirs
                && !icons.iter().any(|x| x == name)
            {
                icons.push(name.to_string());
            }
        }
    }
    cursors.sort();
    icons.sort();

    let mut gtk_themes = Vec::new();
    for dir in gtk_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if matches!(name, "Default" | "Emacs") {
                continue;
            }
            if (p.join("gtk-3.0").is_dir() || p.join("gtk-4.0").is_dir() || p.join("index.theme").is_file())
                && !gtk_themes.iter().any(|x| x == name)
            {
                gtk_themes.push(name.to_string());
            }
        }
    }
    gtk_themes.sort();

    InstalledThemes {
        gtk_themes,
        icon_themes: icons,
        cursor_themes: cursors,
    }
}

/// Curated clean UI font families shown in Settings when actually installed on the machine.
const PREFERRED_UI_FONTS: &[&str] = &[
    "Inter",
    "Ubuntu Sans",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Roboto",
    "Noto Sans",
    "SF Pro Text",
    "Segoe UI",
    "IBM Plex Sans",
    "Geist",
    "Plus Jakarta Sans",
    "Fira Sans",
    "Source Sans 3",
    "Open Sans",
    "Lato",
    "Poppins",
    "Manrope",
    "Work Sans",
    "DM Sans",
    "Nunito",
    "Rubik",
    "Liberation Sans",
    "DejaVu Sans",
];

fn discover_installed_ui_fonts(cur_font: &str) -> Vec<String> {
    let raw = std::process::Command::new("fc-list")
        .args([":", "family"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    select_installed_ui_fonts(&raw, cur_font)
}

fn select_installed_ui_fonts(fc_list_output: &str, cur_font: &str) -> Vec<String> {
    let mut installed = std::collections::HashSet::<String>::new();
    for line in fc_list_output.lines() {
        for part in line.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                installed.insert(trimmed.to_ascii_lowercase());
            }
        }
    }

    let mut out = Vec::new();
    if !installed.is_empty() {
        for fam in PREFERRED_UI_FONTS {
            if installed.contains(&fam.to_ascii_lowercase()) {
                out.push((*fam).to_string());
            }
        }
    }
    if out.is_empty() {
        for fam in ["Inter", "Ubuntu", "Noto Sans", "DejaVu Sans"] {
            out.push(fam.to_string());
        }
    }

    let cur = cur_font.trim();
    if !cur.is_empty() && !out.iter().any(|f| f.eq_ignore_ascii_case(cur)) {
        out.insert(0, cur.to_string());
    }
    out
}

#[cfg(test)]
mod font_picker_tests {
    use super::*;

    #[test]
    fn filters_to_installed_ui_fonts_in_curated_order_and_preserves_custom_current() {
        let sample = "DejaVu Sans\nInter,Inter Regular\nRoboto\nUbuntu\nUbuntu Sans\nNoto Sans,Noto Sans Regular\nLiberation Sans\n";
        let list = select_installed_ui_fonts(sample, "Ubuntu");
        assert_eq!(
            list,
            vec![
                "Inter",
                "Ubuntu Sans",
                "Ubuntu",
                "Roboto",
                "Noto Sans",
                "Liberation Sans",
                "DejaVu Sans",
            ]
        );
        assert!(!list.iter().any(|f| f == "Cantarell" || f == "Adwaita Sans"));

        let with_custom = select_installed_ui_fonts(sample, "JetBrains Mono");
        assert_eq!(with_custom.first().map(String::as_str), Some("JetBrains Mono"));
    }

    #[test]
    fn falls_back_cleanly_when_fc_list_is_empty() {
        let list = select_installed_ui_fonts("", "Inter");
        assert_eq!(list, vec!["Inter", "Ubuntu", "Noto Sans", "DejaVu Sans"]);
    }
}
