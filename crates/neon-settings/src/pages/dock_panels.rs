//! Dedicated settings pages split cleanly out of Desktop & Dock:
//! - **Desktop** (`build_desktop_page`): Desktop icons & Top Bar controls
//! - **Dock & Taskbar** (`build_dock_page`): Panel mode, Dynamic Island, Dock geometry & visibility
//! - **Motion & Effects** (`build_effects_page`): Quality presets, animations, speed & window borders
//! - **Windows & Tiling** (`build_windows_page`): Auto-tiling, snapping, focus & titlebar buttons

use std::rc::Rc;

use gtk4::{Align, Box as GtkBox, Button, Orientation, ScrolledWindow, prelude::*};
use neon_config::{
    DockPosition, EffectsPreset, FocusMode, PanelMode, TilingLayout, WindowButtonLayout,
};

use crate::{
    state::{
        SettingsController, apply_window_button_layout, build_appearance_request,
        build_effects_request, build_window_behavior_request,
    },
    ui::{
        append_rows, boxed_card, dropdown_row, page_reset_footer, page_shell, section_heading,
        setting_row, slider_row, toggle_row,
    },
};

/// Desktop page: Desktop Icons and Top Bar configuration.
pub fn build_desktop_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let (
        show_desktop_icons,
        panel_visible,
        panel_smart_hide,
        panel_opacity,
        show_clock,
        show_workspaces,
    ) = {
        let c = ctrl.config.borrow();
        (
            c.desktop.show_desktop_icons,
            c.panel.visible,
            c.panel.smart_hide,
            f64::from(c.panel.transparency),
            c.panel.show_clock,
            c.panel.show_workspaces,
        )
    };

    page.append(&section_heading("Desktop"));
    let desktop_card = boxed_card();
    append_rows(
        &desktop_card,
        vec![toggle_row("Desktop Icons", "", show_desktop_icons, {
            let ctrl_c = Rc::clone(&ctrl);
            move |v| {
                ctrl_c.config.borrow_mut().desktop.show_desktop_icons = v;
                let req = build_appearance_request(&ctrl_c.config.borrow());
                ctrl_c.persist_and_sync(Some(req), "Updated desktop icons visibility");
            }
        })],
    );
    page.append(&desktop_card);

    page.append(&section_heading("Top Bar"));
    let topbar_card = boxed_card();
    append_rows(
        &topbar_card,
        vec![
            toggle_row("Top Bar", "", panel_visible, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().panel.visible = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated top bar visibility");
                }
            }),
            toggle_row("Smart Hide Top Bar", "", panel_smart_hide, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().panel.smart_hide = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(
                        Some(req),
                        if v {
                            "Enabled Smart Hide Top Bar"
                        } else {
                            "Disabled Smart Hide Top Bar"
                        },
                    );
                }
            }),
            slider_row("Top Bar Opacity", "", 0.00, 1.00, 0.05, panel_opacity, 2, {
                let ctrl_c = Rc::clone(&ctrl);
                move |val| {
                    ctrl_c.config.borrow_mut().panel.transparency = val as f32;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(
                        Some(req),
                        &format!("Top bar opacity: {:.0}%", val * 100.0),
                    );
                }
            }),
            toggle_row("Show Clock", "", show_clock, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().panel.show_clock = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated clock visibility");
                }
            }),
            toggle_row("Workspaces Button", "", show_workspaces, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().panel.show_workspaces = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated workspaces button");
                }
            }),
        ],
    );
    page.append(&topbar_card);

    page.append(&page_reset_footer("desktop", "Desktop", &ctrl));
    scroller
}

/// Dock & Taskbar page: Panel layout, Dynamic Island, and Dock geometry/visibility.
pub fn build_dock_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let (
        panel_mode,
        dynamic_island_enabled,
        dock_position,
        dock_icon_size,
        dock_height,
        dock_magnification,
        dock_magnification_scale,
        dock_auto_hide,
        dock_smart_hide,
        dock_opacity,
    ) = {
        let c = ctrl.config.borrow();
        (
            c.panel.mode,
            c.panel.dynamic_island_enabled,
            c.dock.position,
            f64::from(c.dock.icon_size),
            f64::from(c.dock.height),
            c.dock.magnification,
            f64::from(c.dock.magnification_scale.clamp(1.10, 1.80)),
            c.dock.auto_hide,
            c.dock.intelligent_hide,
            f64::from(c.dock.transparency),
        )
    };

    let panel_mode_idx = match panel_mode {
        PanelMode::TopAndDock => 0,
        PanelMode::CombinedBottom => 1,
    };
    let dock_pos_idx = match dock_position {
        DockPosition::Bottom => 0,
        DockPosition::Left => 1,
        DockPosition::Right => 2,
    };
    let dock_vis_idx = if dock_auto_hide {
        1
    } else if dock_smart_hide {
        2
    } else {
        0
    };

    page.append(&section_heading("Taskbar & Island"));
    let layout_card = boxed_card();
    append_rows(
        &layout_card,
        vec![
            dropdown_row(
                "Panel Mode",
                "",
                &["Top Bar + Dock", "Combined Bottom"],
                panel_mode_idx,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |idx| {
                        let next_mode = if idx == 1 {
                            PanelMode::CombinedBottom
                        } else {
                            PanelMode::TopAndDock
                        };
                        if ctrl_c.config.borrow().panel.mode != next_mode {
                            ctrl_c.config.borrow_mut().panel.mode = next_mode;
                            let req = build_appearance_request(&ctrl_c.config.borrow());
                            ctrl_c.persist_and_sync(Some(req), "Updated panel mode");
                        }
                    }
                },
            ),
            toggle_row("Dynamic Island", "", dynamic_island_enabled, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().panel.dynamic_island_enabled = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated Dynamic Island");
                }
            }),
        ],
    );
    page.append(&layout_card);

    page.append(&section_heading("Dock"));
    let dock_card = boxed_card();
    let mag_scale_row = slider_row(
        "Magnification Size",
        "",
        1.10,
        1.80,
        0.05,
        dock_magnification_scale,
        2,
        {
            let ctrl_c = Rc::clone(&ctrl);
            move |val| {
                let clamped = (val as f32).clamp(1.10, 1.80);
                ctrl_c.config.borrow_mut().dock.magnification_scale = clamped;
                let req = build_appearance_request(&ctrl_c.config.borrow());
                ctrl_c.persist_and_sync(
                    Some(req),
                    &format!("Magnification size: {clamped:.2}×"),
                );
            }
        },
    );
    mag_scale_row.set_sensitive(dock_magnification);
    append_rows(
        &dock_card,
        vec![
            dropdown_row("Position", "", &["Bottom", "Left", "Right"], dock_pos_idx, {
                let ctrl_c = Rc::clone(&ctrl);
                move |idx| {
                    ctrl_c.config.borrow_mut().dock.position = match idx {
                        1 => DockPosition::Left,
                        2 => DockPosition::Right,
                        _ => DockPosition::Bottom,
                    };
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated dock position");
                }
            }),
            slider_row("Icon Size", "", 22.0, 64.0, 2.0, dock_icon_size, 0, {
                let ctrl_c = Rc::clone(&ctrl);
                move |val| {
                    ctrl_c.config.borrow_mut().dock.icon_size = val.round() as u32;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(
                        Some(req),
                        &format!("Dock icon size: {:.0} px", val),
                    );
                }
            }),
            slider_row("Dock Height", "", 36.0, 88.0, 2.0, dock_height, 0, {
                let ctrl_c = Rc::clone(&ctrl);
                move |val| {
                    ctrl_c.config.borrow_mut().dock.height = val.round() as u32;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(
                        Some(req),
                        &format!("Dock height: {:.0} px", val),
                    );
                }
            }),
            toggle_row("Magnification", "", dock_magnification, {
                let ctrl_c = Rc::clone(&ctrl);
                let mag_row_c = mag_scale_row.clone();
                move |v| {
                    mag_row_c.set_sensitive(v);
                    ctrl_c.config.borrow_mut().dock.magnification = v;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated dock magnification");
                }
            }),
            mag_scale_row,
            dropdown_row(
                "Visibility",
                "",
                &["Always Visible", "Auto-Hide", "Smart Hide"],
                dock_vis_idx,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |idx| {
                        {
                            let mut cfg = ctrl_c.config.borrow_mut();
                            cfg.dock.auto_hide = idx == 1;
                            cfg.dock.intelligent_hide = idx == 2;
                        }
                        let req = build_appearance_request(&ctrl_c.config.borrow());
                        let note = match idx {
                            1 => "Dock set to Auto-Hide",
                            2 => "Dock set to Smart Hide",
                            _ => "Dock set to Always Visible",
                        };
                        ctrl_c.persist_and_sync(Some(req), note);
                    }
                },
            ),
            slider_row("Dock Opacity", "", 0.00, 1.00, 0.05, dock_opacity, 2, {
                let ctrl_c = Rc::clone(&ctrl);
                move |val| {
                    ctrl_c.config.borrow_mut().dock.transparency = val as f32;
                    let req = build_appearance_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), &format!("Dock opacity: {:.0}%", val * 100.0));
                }
            }),
        ],
    );
    page.append(&dock_card);

    page.append(&page_reset_footer("dock", "Dock & Taskbar", &ctrl));
    scroller
}

/// Motion & Effects page: Quality presets, animation toggles, speed, borders & inactive opacity.
pub fn build_effects_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let fx = ctrl.config.borrow().effects.clone();
    let seg = GtkBox::new(Orientation::Horizontal, 2);
    seg.add_css_class("settings-seg-track");
    seg.set_valign(Align::Center);

    let presets = [
        ("Performance", EffectsPreset::Performance),
        ("Balanced", EffectsPreset::Balanced),
        ("Visual", EffectsPreset::VisualQuality),
    ];
    for (label, preset) in presets {
        let btn = Button::with_label(label);
        btn.add_css_class("settings-seg-btn");
        if fx.preset == preset {
            btn.add_css_class("active");
        }
        let ctrl_c = Rc::clone(&ctrl);
        btn.connect_clicked(move |_| {
            {
                let mut cfg = ctrl_c.config.borrow_mut();
                cfg.effects.apply_preset(preset);
                cfg.appearance.reduce_blur = matches!(preset, EffectsPreset::Performance);
            }
            let fx_req = build_effects_request(&ctrl_c.config.borrow());
            let app_req = build_appearance_request(&ctrl_c.config.borrow());
            ctrl_c.persist_and_sync(Some(fx_req), &format!("Applied {label} preset"));
            let _ = ctrl_c.send_ipc(app_req);
            ctrl_c.rebuild_page("effects");
        });
        seg.append(&btn);
    }

    page.append(&section_heading("Motion"));
    let motion_card = boxed_card();
    append_rows(
        &motion_card,
        vec![
            setting_row("Quality Preset", "", &seg),
            toggle_row("Animations", "", fx.enabled && !fx.reduced_motion, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    let needs_rebuild = {
                        let mut cfg = ctrl_c.config.borrow_mut();
                        cfg.effects.enabled = v;
                        if v {
                            let was_reduced = cfg.effects.reduced_motion;
                            cfg.effects.reduced_motion = false;
                            let all_off = !cfg.effects.open_animation
                                && !cfg.effects.close_animation
                                && !cfg.effects.minimize_animation
                                && !cfg.effects.maximize_animation
                                && !cfg.effects.workspace_animation
                                && !cfg.effects.overview_animation
                                && !cfg.effects.dock_animation;
                            if all_off {
                                cfg.effects.open_animation = true;
                                cfg.effects.close_animation = true;
                                cfg.effects.minimize_animation = true;
                                cfg.effects.maximize_animation = true;
                                cfg.effects.workspace_animation = true;
                                cfg.effects.overview_animation = true;
                                cfg.effects.dock_animation = true;
                            }
                            was_reduced || all_off
                        } else {
                            false
                        }
                    };
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated animations");
                    if needs_rebuild {
                        ctrl_c.rebuild_page("effects");
                    }
                }
            }),
            toggle_row("Reduced Motion", "", fx.reduced_motion, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    {
                        let mut cfg = ctrl_c.config.borrow_mut();
                        cfg.effects.reduced_motion = v;
                        if !v && cfg.effects.enabled {
                            let all_off = !cfg.effects.open_animation
                                && !cfg.effects.close_animation
                                && !cfg.effects.minimize_animation
                                && !cfg.effects.maximize_animation
                                && !cfg.effects.workspace_animation
                                && !cfg.effects.overview_animation
                                && !cfg.effects.dock_animation;
                            if all_off {
                                cfg.effects.open_animation = true;
                                cfg.effects.close_animation = true;
                                cfg.effects.minimize_animation = true;
                                cfg.effects.maximize_animation = true;
                                cfg.effects.workspace_animation = true;
                                cfg.effects.overview_animation = true;
                                cfg.effects.dock_animation = true;
                            }
                        }
                    }
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated reduced motion");
                    ctrl_c.rebuild_page("effects");
                }
            }),
            slider_row("Animation Speed", "", 0.5, 2.5, 0.1, fx.speed_scale, 1, {
                let ctrl_c = Rc::clone(&ctrl);
                move |val| {
                    ctrl_c.config.borrow_mut().effects.speed_scale = val;
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), &format!("Animation speed: {val:.1}x"));
                }
            }),
        ],
    );
    page.append(&motion_card);

    page.append(&section_heading("Transitions"));
    let transitions_card = boxed_card();
    append_rows(
        &transitions_card,
        vec![
            toggle_row(
                "App Open & Close",
                "",
                fx.open_animation && fx.close_animation,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |v| {
                        let needs_rebuild = {
                            let mut cfg = ctrl_c.config.borrow_mut();
                            cfg.effects.open_animation = v;
                            cfg.effects.close_animation = v;
                            if v && (!cfg.effects.enabled || cfg.effects.reduced_motion) {
                                cfg.effects.enabled = true;
                                cfg.effects.reduced_motion = false;
                                true
                            } else {
                                false
                            }
                        };
                        let req = build_effects_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), "Updated app open & close animations");
                        if needs_rebuild {
                            ctrl_c.rebuild_page("effects");
                        }
                    }
                },
            ),
            toggle_row(
                "Minimize & Maximize",
                "",
                fx.minimize_animation && fx.maximize_animation,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |v| {
                        let needs_rebuild = {
                            let mut cfg = ctrl_c.config.borrow_mut();
                            cfg.effects.minimize_animation = v;
                            cfg.effects.maximize_animation = v;
                            if v && (!cfg.effects.enabled || cfg.effects.reduced_motion) {
                                cfg.effects.enabled = true;
                                cfg.effects.reduced_motion = false;
                                true
                            } else {
                                false
                            }
                        };
                        let req = build_effects_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), "Updated minimize & maximize animations");
                        if needs_rebuild {
                            ctrl_c.rebuild_page("effects");
                        }
                    }
                },
            ),
            toggle_row(
                "Workspaces & Overview",
                "",
                fx.workspace_animation && fx.overview_animation,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |v| {
                        let needs_rebuild = {
                            let mut cfg = ctrl_c.config.borrow_mut();
                            cfg.effects.workspace_animation = v;
                            cfg.effects.overview_animation = v;
                            if v && (!cfg.effects.enabled || cfg.effects.reduced_motion) {
                                cfg.effects.enabled = true;
                                cfg.effects.reduced_motion = false;
                                true
                            } else {
                                false
                            }
                        };
                        let req = build_effects_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), "Updated workspace & overview animations");
                        if needs_rebuild {
                            ctrl_c.rebuild_page("effects");
                        }
                    }
                },
            ),
            toggle_row("Dock Spring", "", fx.dock_animation, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    let needs_rebuild = {
                        let mut cfg = ctrl_c.config.borrow_mut();
                        cfg.effects.dock_animation = v;
                        if v && (!cfg.effects.enabled || cfg.effects.reduced_motion) {
                            cfg.effects.enabled = true;
                            cfg.effects.reduced_motion = false;
                            true
                        } else {
                            false
                        }
                    };
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated Dock spring animations");
                    if needs_rebuild {
                        ctrl_c.rebuild_page("effects");
                    }
                }
            }),
        ],
    );
    page.append(&transitions_card);

    page.append(&section_heading("Window Surfaces"));
    let surface_card = boxed_card();
    append_rows(
        &surface_card,
        vec![
            toggle_row("Window Borders", "", fx.borders_enabled, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().effects.borders_enabled = v;
                    let req = build_effects_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated window borders");
                }
            }),
            slider_row(
                "Inactive Window Opacity",
                "",
                0.70,
                1.00,
                0.02,
                f64::from(fx.inactive_opacity),
                2,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |val| {
                        ctrl_c.config.borrow_mut().effects.inactive_opacity = val as f32;
                        let req = build_effects_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(
                            Some(req),
                            &format!("Inactive opacity: {:.0}%", val * 100.0),
                        );
                    }
                },
            ),
        ],
    );
    page.append(&surface_card);

    page.append(&page_reset_footer("effects", "Motion & Effects", &ctrl));
    scroller
}

/// Windows & Tiling page: Auto-tiling, snapping, focus mode, and window button layout.
pub fn build_windows_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let win_cfg = ctrl.config.borrow().windows.clone();
    let tiling_layout_idx = match win_cfg.tiling_layout {
        TilingLayout::Dwindle => 0,
        TilingLayout::MasterStack => 1,
    };
    let focus_idx = match win_cfg.focus_mode {
        FocusMode::ClickToFocus => 0,
        FocusMode::FocusFollowsMouse => 1,
    };
    let btn_layout_idx = match win_cfg.button_layout {
        WindowButtonLayout::LeftTrafficLights => 0,
        WindowButtonLayout::RightStandard => 1,
    };

    page.append(&section_heading("Auto-Tiling"));
    let tiling_card = boxed_card();
    append_rows(
        &tiling_card,
        vec![
            toggle_row("Auto-Tiling", "", win_cfg.auto_tiling, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().windows.auto_tiling = v;
                    let req = build_window_behavior_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(
                        Some(req),
                        if v {
                            "Enabled Auto-Tiling"
                        } else {
                            "Disabled Auto-Tiling"
                        },
                    );
                }
            }),
            dropdown_row(
                "Tiling Layout",
                "",
                &["Dwindle", "Master–Stack"],
                tiling_layout_idx,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |idx| {
                        let layout = if idx == 1 {
                            TilingLayout::MasterStack
                        } else {
                            TilingLayout::Dwindle
                        };
                        ctrl_c.config.borrow_mut().windows.tiling_layout = layout;
                        let req = build_window_behavior_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(
                            Some(req),
                            if idx == 1 {
                                "Tiling layout: Master–Stack"
                            } else {
                                "Tiling layout: Dwindle"
                            },
                        );
                    }
                },
            ),
            slider_row(
                "Tiling Gap",
                "",
                0.0,
                24.0,
                1.0,
                f64::from(win_cfg.tiling_gap),
                0,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |val| {
                        ctrl_c.config.borrow_mut().windows.tiling_gap = val.round() as i32;
                        let req = build_window_behavior_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), &format!("Tiling gap: {val:.0}px"));
                    }
                },
            ),
        ],
    );
    page.append(&tiling_card);

    page.append(&section_heading("Snapping"));
    let snap_card = boxed_card();
    append_rows(
        &snap_card,
        vec![
            toggle_row("Edge Snapping", "", win_cfg.auto_snap, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().windows.auto_snap = v;
                    let req = build_window_behavior_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated window snapping");
                }
            }),
            toggle_row("Snap Layouts Bar", "", win_cfg.snap_layouts_bar, {
                let ctrl_c = Rc::clone(&ctrl);
                move |v| {
                    ctrl_c.config.borrow_mut().windows.snap_layouts_bar = v;
                    let req = build_window_behavior_request(&ctrl_c.config.borrow());
                    ctrl_c.persist_and_sync(Some(req), "Updated Snap Layouts bar");
                }
            }),
            slider_row(
                "Snap Gap",
                "",
                0.0,
                24.0,
                1.0,
                f64::from(win_cfg.snap_gap),
                0,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |val| {
                        ctrl_c.config.borrow_mut().windows.snap_gap = val.round() as i32;
                        let req = build_window_behavior_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), &format!("Snap gap: {val:.0}px"));
                    }
                },
            ),
        ],
    );
    page.append(&snap_card);

    page.append(&section_heading("Behavior"));
    let behavior_card = boxed_card();
    append_rows(
        &behavior_card,
        vec![
            dropdown_row(
                "Window Focus",
                "",
                &["Click to Focus", "Focus Follows Mouse"],
                focus_idx,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |idx| {
                        ctrl_c.config.borrow_mut().windows.focus_mode = if idx == 1 {
                            FocusMode::FocusFollowsMouse
                        } else {
                            FocusMode::ClickToFocus
                        };
                        let req = build_window_behavior_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), "Updated window focus policy");
                    }
                },
            ),
            dropdown_row(
                "Window Buttons",
                "",
                &["Left (macOS)", "Right (Standard)"],
                btn_layout_idx,
                {
                    let ctrl_c = Rc::clone(&ctrl);
                    move |idx| {
                        let layout = if idx == 1 {
                            WindowButtonLayout::RightStandard
                        } else {
                            WindowButtonLayout::LeftTrafficLights
                        };
                        ctrl_c.config.borrow_mut().windows.button_layout = layout;
                        apply_window_button_layout(layout);
                        ctrl_c.notify_button_layout_changed(layout);
                        let req = build_window_behavior_request(&ctrl_c.config.borrow());
                        ctrl_c.persist_and_sync(Some(req), "Updated window button layout");
                    }
                },
            ),
        ],
    );
    page.append(&behavior_card);

    page.append(&page_reset_footer("windows", "Windows & Tiling", &ctrl));
    scroller
}
