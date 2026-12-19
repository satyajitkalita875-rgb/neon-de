//! NEON DE macOS Tahoe ("Liquid Glass") Visual Design Language — Neon Dark & Neon Light themes,
//! GPU-blurred translucent glass backdrops, specular luminous rims, spring open/close animations,
//! authentic macOS menu bar & Control Center, floating glass dock, and blurred Launchpad.

use gtk4::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, gdk::Display, prelude::*};
use neon_ipc::{AppearanceInfo, EffectsInfo};

#[path = "android_style.rs"]
mod android_style;

/// Holds the active `CssProvider` so theme and motion updates apply instantaneously with zero restart.
pub struct ShellThemeController {
    provider: CssProvider,
    last_applied: Option<AppearanceInfo>,
    last_effects: Option<EffectsInfo>,
    last_synced_light: Option<bool>,
    last_synced_accent: Option<String>,
    last_synced_icon_theme: Option<String>,
    last_synced_cursor: Option<(String, u32)>,
    last_synced_font: Option<(String, u8, i32)>,
    last_synced_buttons_right: Option<bool>,
}

impl ShellThemeController {
    #[allow(dead_code)]
    pub fn init() -> Self {
        Self::init_with(&AppearanceInfo::default(), &EffectsInfo::default())
    }

    pub fn init_with(appearance: &AppearanceInfo, effects: &EffectsInfo) -> Self {
        let provider = CssProvider::new();
        provider.load_from_string(&build_shell_css(appearance, effects));
        apply_gtk_settings(appearance);
        crate::desktop_apps::register_extra_icon_search_paths();
        if let Some(display) = Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let mut ctrl = Self {
            provider,
            last_applied: Some(appearance.clone()),
            last_effects: Some(effects.clone()),
            last_synced_light: None,
            last_synced_accent: None,
            last_synced_icon_theme: None,
            last_synced_cursor: None,
            last_synced_font: None,
            last_synced_buttons_right: None,
        };
        ctrl.sync_external_theme_if_needed(appearance);
        ctrl
    }

    pub fn apply_if_changed(&mut self, appearance: &AppearanceInfo, effects: &EffectsInfo) {
        if self.last_applied.as_ref() == Some(appearance)
            && self.last_effects.as_ref() == Some(effects)
        {
            return;
        }
        apply_gtk_settings(appearance);
        self.provider
            .load_from_string(&build_shell_css(appearance, effects));
        self.last_applied = Some(appearance.clone());
        self.last_effects = Some(effects.clone());
        self.sync_external_theme_if_needed(appearance);
    }

    fn sync_external_theme_if_needed(&mut self, appearance: &AppearanceInfo) {
        // Propagate Light/Dark theme, accent context-menu CSS, icon theme, and cursor theme/size
        // live across GTK3/GTK4, XDG Desktop Portals, gsettings, and XCursor default inheritance.
        let is_light = appearance.theme == "neon_light" || appearance.theme == "light";
        let accent_hex = appearance.accent_color.clone();
        let eff_icon = neon_system::portals::resolve_effective_icon_theme(
            appearance.icon_theme.as_deref(),
            is_light,
        );
        let light_changed = self.last_synced_light != Some(is_light);
        let accent_changed = self.last_synced_accent.as_deref() != Some(accent_hex.as_str());
        if light_changed {
            self.last_synced_light = Some(is_light);
            self.last_synced_accent = Some(accent_hex.clone());
            self.last_synced_icon_theme = Some(eff_icon.clone());
            let icon_for_thread = appearance.icon_theme.clone();
            std::thread::spawn(move || {
                neon_system::portals::sync_system_color_scheme_with_icon(
                    is_light,
                    icon_for_thread.as_deref(),
                );
                neon_system::portals::sync_gtk_context_menu_css(is_light, &accent_hex);
            });
        } else {
            if accent_changed {
                self.last_synced_accent = Some(accent_hex.clone());
                std::thread::spawn(move || {
                    neon_system::portals::sync_gtk_context_menu_css(is_light, &accent_hex);
                });
            }
            if self.last_synced_icon_theme.as_deref() != Some(eff_icon.as_str()) {
                self.last_synced_icon_theme = Some(eff_icon.clone());
                crate::desktop_apps::clear_icon_cache();
                std::thread::spawn(move || {
                    neon_system::portals::sync_system_icon_theme(&eff_icon);
                });
            }
        }

        if let Some(ref ct) = appearance.cursor_theme
            && !ct.trim().is_empty()
        {
            let cursor_key = (ct.trim().to_string(), appearance.cursor_size.unwrap_or(20).clamp(16, 48));
            if self.last_synced_cursor.as_ref() != Some(&cursor_key) {
                self.last_synced_cursor = Some(cursor_key.clone());
                std::thread::spawn(move || {
                    neon_system::portals::sync_system_cursor_theme(&cursor_key.0, cursor_key.1);
                });
            }
        }

        let font_fam = neon_system::portals::sanitize_font_family_name(
            appearance.font_family.as_deref().unwrap_or("Inter"),
        );
        let font_sz = appearance.font_size.unwrap_or(11).clamp(8, 24);
        let font_sc = appearance
            .font_scale
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.75, 2.0);
        let font_key = (font_fam.clone(), font_sz, (font_sc * 100.0).round() as i32);
        if self.last_synced_font.as_ref() != Some(&font_key) {
            self.last_synced_font = Some(font_key);
            std::thread::spawn(move || {
                neon_system::portals::sync_system_font(&font_fam, font_sz, font_sc);
            });
        }
    }

    pub fn sync_button_layout_if_changed(&mut self, button_layout: &str) {
        let buttons_right = matches!(
            button_layout.to_lowercase().as_str(),
            "right" | "right_standard"
        );
        if self.last_synced_buttons_right == Some(buttons_right) {
            return;
        }
        self.last_synced_buttons_right = Some(buttons_right);
        if let Some(settings) = gtk4::Settings::default() {
            let val = if buttons_right {
                ":minimize,maximize,close"
            } else {
                "close,minimize,maximize:"
            };
            settings.set_gtk_decoration_layout(Some(val));
        }
        std::thread::spawn(move || {
            neon_system::portals::sync_window_button_layout(buttons_right);
        });
    }
}

fn apply_gtk_settings(appearance: &AppearanceInfo) {
    let is_light = appearance.theme == "neon_light" || appearance.theme == "light";
    let icon_theme = neon_system::portals::resolve_effective_icon_theme(
        appearance.icon_theme.as_deref(),
        is_light,
    );
    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_icon_theme_name(Some(&icon_theme));
        settings.set_gtk_application_prefer_dark_theme(!is_light);
        let font_fam = neon_system::portals::sanitize_font_family_name(
            appearance.font_family.as_deref().unwrap_or("Inter"),
        );
        let font_sz = appearance.font_size.unwrap_or(11).clamp(8, 24);
        settings.set_gtk_font_name(Some(&format!("{font_fam} {font_sz}")));
        // Clean, zero-fringe macOS/GNOME typography across transparent glass & opaque surfaces:
        // grayscale AA (`rgba = none`) avoids Cairo's ARGB32 subpixel-mask artifacts and sRGB
        // orange/cyan halos, while `gtk-font-rendering = automatic` + `gtk-hint-font-metrics = false`
        // preserves even fractional glyph positioning and uniform stem contrast.
        settings.set_gtk_xft_antialias(1);
        settings.set_gtk_xft_hinting(1);
        settings.set_gtk_xft_hintstyle(Some("hintslight"));
        settings.set_gtk_xft_rgba(Some("none"));
        settings.set_gtk_hint_font_metrics(false);
        if let Some(pspec) = settings.find_property("gtk-font-rendering")
            && let Some(enum_cls) = gtk4::glib::EnumClass::with_type(pspec.value_type())
            && let Some(val) = enum_cls.to_value_by_nick("automatic")
        {
            settings.set_property_from_value("gtk-font-rendering", &val);
        }
        if let Some(ref ct) = appearance.cursor_theme
            && !ct.trim().is_empty()
        {
            settings.set_gtk_cursor_theme_name(Some(ct));
        }
        if let Some(cs) = appearance.cursor_size {
            settings.set_gtk_cursor_theme_size(cs.clamp(16, 48) as i32);
        }
    }
}

pub fn build_shell_css(appearance: &AppearanceInfo, effects: &EffectsInfo) -> String {
    let motion_on = effects.enabled && !effects.reduced_motion;
    let dock_motion_on = motion_on && effects.dock_animation;
    let overview_motion_on = motion_on && effects.overview_animation;
    let speed = effects.speed_scale.clamp(0.5, 2.5);

    let scale_ms = |enabled: bool, base: u32| -> u32 {
        if !enabled {
            0
        } else {
            ((base as f64) / speed).round().clamp(35.0, 1200.0) as u32
        }
    };
    let scale_delay = |enabled: bool, base: u32| -> u32 {
        if !enabled {
            0
        } else {
            ((base as f64) / speed).round().clamp(0.0, 400.0) as u32
        }
    };

    // Official Material 3 Expressive motion curves (m3.material.io/styles/motion/overview/how-it-works)
    let m3_fast_sp = "cubic-bezier(0.42, 1.67, 0.21, 0.90)";
    let m3_def_sp = "cubic-bezier(0.38, 1.21, 0.22, 1.00)";
    let m3_exit_sp = "cubic-bezier(0.38, 1.18, 0.22, 1.00)";
    let m3_fast_fx = "cubic-bezier(0.31, 0.94, 0.34, 1.00)";
    let m3_def_fx = "cubic-bezier(0.34, 0.80, 0.34, 1.00)";
    let m3_slow_fx = "cubic-bezier(0.34, 0.88, 0.34, 1.00)";

    let d_fast_sp = scale_ms(motion_on, 350);
    let d_def_sp = scale_ms(motion_on, 460);
    let d_fast_fx = scale_ms(motion_on, 150);
    let d_def_fx = scale_ms(motion_on, 200);
    let d_slow_fx = scale_ms(motion_on, 240);

    // Dock-specific Material 3 Expressive motion tokens
    let d_dock_sp = scale_ms(dock_motion_on, 350);
    let d_dock_wave = scale_ms(dock_motion_on, 125);
    let d_dock_reveal = scale_ms(dock_motion_on, 440);
    let d_dock_hide = scale_ms(dock_motion_on, 220);
    let d_dock_fx = scale_ms(dock_motion_on, 160);
    let dock_hop_tf = if dock_motion_on {
        "translateY(-7px) scale(1.08)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_hop_tb_flush_tf = if dock_motion_on {
        "translateY(-3px) scale(1.06)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_hop_v_tf = if dock_motion_on {
        "translateY(0px) scale(1.08)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_enter_tf = if dock_motion_on {
        "translateY(8px) scale(0.78)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_active_mag_tf = if dock_motion_on {
        "translateY(0px) scale(0.92)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_active_tf = if dock_motion_on {
        "translateY(0px) scale(0.92)"
    } else {
        "translateY(0px) scale(1.0)"
    };
    let dock_enter_op = if dock_motion_on { "0" } else { "1" };

    // Overview / Launchpad / Mission Control tokens
    let d_ov_in = scale_ms(overview_motion_on, 500);
    let d_ov_out = scale_ms(overview_motion_on, 370);
    let d_ov_fast = scale_ms(overview_motion_on, 350);
    let d_ov_fx_in = scale_ms(overview_motion_on, 180);
    let d_ov_fx_def = scale_ms(overview_motion_on, 200);
    let d_ov_fx_out = scale_ms(overview_motion_on, 220);
    let d_ov_bg_out = scale_ms(overview_motion_on, 280);
    let d_ov_bg_del = scale_delay(overview_motion_on, 100);
    let d_ov_fade_del = scale_delay(overview_motion_on, 70);
    let d_ov_lp_out = scale_ms(overview_motion_on, 240);
    let d_desk_in = scale_ms(overview_motion_on, 360);
    let d_desk_rm = scale_ms(overview_motion_on, 240);
    let d_desk_rm_fx = scale_ms(overview_motion_on, 165);

    let d_st_in_1 = scale_delay(overview_motion_on, 24);
    let d_st_in_2 = scale_delay(overview_motion_on, 48);
    let d_st_in_3 = scale_delay(overview_motion_on, 72);
    let d_st_in_4 = scale_delay(overview_motion_on, 96);
    let d_st_in_5 = scale_delay(overview_motion_on, 115);

    let d_st_out_0_f = scale_delay(overview_motion_on, 65);
    let d_st_out_1_t = scale_delay(overview_motion_on, 18);
    let d_st_out_1_f = scale_delay(overview_motion_on, 80);
    let d_st_out_2_t = scale_delay(overview_motion_on, 36);
    let d_st_out_2_f = scale_delay(overview_motion_on, 95);
    let d_st_out_3_t = scale_delay(overview_motion_on, 54);
    let d_st_out_3_f = scale_delay(overview_motion_on, 110);
    let d_st_out_4_t = scale_delay(overview_motion_on, 72);
    let d_st_out_4_f = scale_delay(overview_motion_on, 125);
    let d_st_out_5_t = scale_delay(overview_motion_on, 86);
    let d_st_out_5_f = scale_delay(overview_motion_on, 138);

    // Power Menu staggered wave delays
    let d_pm_1 = scale_delay(motion_on, 28);
    let d_pm_2 = scale_delay(motion_on, 56);
    let d_pm_3 = scale_delay(motion_on, 84);
    let d_pm_4 = scale_delay(motion_on, 112);

    let is_light = appearance.theme == "neon_light" || appearance.theme == "light";
    let high_contrast = appearance.high_contrast;
    let reduce_blur = appearance.reduce_blur || appearance.blur_strength <= 0.01;
    let blur_s = appearance.blur_strength.clamp(0.0, 2.0);
    let accent = &appearance.accent_color;
    let dock_h = appearance.dock_height.clamp(36, 88);
    let panel_a = if high_contrast {
        1.0
    } else if reduce_blur {
        appearance.panel_transparency.clamp(0.0, 1.0)
    } else {
        (appearance.panel_transparency * 0.62).clamp(0.0, 0.92)
    };
    let dock_a = if high_contrast {
        1.0
    } else if reduce_blur {
        appearance.dock_transparency.clamp(0.0, 1.0)
    } else {
        (appearance.dock_transparency * 0.56).clamp(0.0, 0.90)
    };

    let cc_blur_px = (14.0 * blur_s).clamp(2.0, 24.0);
    let lp_blur_px = (24.0 * blur_s).clamp(10.0, 34.0);
    let tahoe_blur_light = if high_contrast || reduce_blur {
        "none".to_string()
    } else {
        format!("blur({cc_blur_px:.0}px) saturate(1.35) brightness(1.10)")
    };
    let launchpad_blur_light = if high_contrast {
        "none".to_string()
    } else if reduce_blur {
        "blur(8px) saturate(1.18) brightness(0.94)".to_string()
    } else {
        format!("blur({lp_blur_px:.0}px) saturate(1.32) brightness(0.92)")
    };
    let tahoe_blur_dark = if high_contrast || reduce_blur {
        "none".to_string()
    } else {
        format!("blur({cc_blur_px:.0}px) saturate(1.40) brightness(0.78)")
    };
    let launchpad_blur_dark = if high_contrast {
        "none".to_string()
    } else if reduce_blur {
        "blur(8px) saturate(1.22) brightness(0.80)".to_string()
    } else {
        format!("blur({lp_blur_px:.0}px) saturate(1.42) brightness(0.78)")
    };

    let (
        panel_bg,
        dock_bg,
        tahoe_glass_bg,
        tahoe_card_bg,
        tahoe_card_hover,
        tahoe_blur_filter,
        launchpad_blur_filter,
        _scrim_bg,
        fg_primary,
        fg_muted,
        border_glass,
        border_subtle,
        specular_inset,
        ws_dot_bg,
        slider_trough,
        slider_fill,
        _popover_bg,
    ) = if is_light {
        (
        format!("rgba(246, 248, 253, {panel_a:.2})"),
        format!("rgba(246, 249, 255, {dock_a:.2})"),
            if high_contrast {
                "#FFFFFF"
            } else if reduce_blur {
                "rgba(244, 247, 253, 0.94)"
            } else {
                "rgba(244, 247, 253, 0.68)"
            },
            if high_contrast {
                "#F1F5F9"
            } else if reduce_blur {
                "rgba(255, 255, 255, 0.86)"
            } else {
                "rgba(255, 255, 255, 0.56)"
            },
            "rgba(255, 255, 255, 0.76)",
            tahoe_blur_light,
            launchpad_blur_light,
            if high_contrast {
                "rgba(232, 238, 248, 0.94)"
            } else {
                "rgba(14, 18, 30, 0.14)"
            },
            "#0B1220",
            if high_contrast { "#0F172A" } else { "#475569" },
            if high_contrast {
                "#0F172A"
            } else {
                "rgba(255, 255, 255, 0.82)"
            },
            if high_contrast {
                "#0F172A"
            } else {
                "rgba(15, 23, 42, 0.12)"
            },
            "inset 0 1px 0 rgba(255, 255, 255, 0.90), inset 0 -1px 0 rgba(15, 23, 42, 0.06)",
            "rgba(15, 23, 42, 0.28)",
            "rgba(15, 23, 42, 0.14)",
            "#FFFFFF",
            "rgba(246, 248, 253, 0.92)",
        )
    } else {
        (
        format!("rgba(16, 18, 26, {panel_a:.2})"),
        format!("rgba(20, 23, 34, {dock_a:.2})"),
            if high_contrast {
                "#0B1120"
            } else if reduce_blur {
                "rgba(22, 25, 36, 0.94)"
            } else {
                "rgba(24, 28, 42, 0.62)"
            },
            if high_contrast {
                "#111827"
            } else if reduce_blur {
                "rgba(255, 255, 255, 0.09)"
            } else {
                "rgba(255, 255, 255, 0.11)"
            },
            "rgba(255, 255, 255, 0.17)",
            tahoe_blur_dark,
            launchpad_blur_dark,
            if high_contrast {
                "rgba(12, 15, 24, 0.94)"
            } else {
                "rgba(10, 14, 24, 0.22)"
            },
            if high_contrast { "#FFFFFF" } else { "#F8FAFC" },
            if high_contrast { "#E2E8F0" } else { "#CBD5E1" },
            if high_contrast {
                "#F8FAFC"
            } else {
                "rgba(255, 255, 255, 0.30)"
            },
            if high_contrast {
                "#F8FAFC"
            } else {
                "rgba(255, 255, 255, 0.14)"
            },
            "inset 0 1px 0 rgba(255, 255, 255, 0.32), inset 0 -1px 0 rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.36)",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.94)",
            "rgba(22, 26, 38, 0.90)",
        )
    };

    let (
        cc_glass_bg,
        cc_glass_grad,
        cc_glass_hover,
        cc_glass_border,
        cc_glass_shadow,
        cc_badge_idle,
        cc_slider_trough,
        cc_slider_fill,
        cc_active_circle_bg,
        cc_active_circle_fg,
    ) = if is_light {
        (
            if high_contrast {
                "#FFFFFF"
            } else if reduce_blur {
                "rgba(242, 246, 255, 0.92)"
            } else {
                "rgba(242, 247, 255, 0.68)"
            },
            if high_contrast {
                "none"
            } else {
                "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.18) 100%)"
            },
            "rgba(255, 255, 255, 0.84)",
            if high_contrast {
                "#0F172A"
            } else {
                "rgba(255, 255, 255, 0.88)"
            },
            "0 8px 22px rgba(15, 23, 42, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.96), inset 0 -1px 0 rgba(15, 23, 42, 0.06)",
            "rgba(15, 23, 42, 0.11)",
            "rgba(15, 23, 42, 0.16)",
            "#0A84FF",
            "rgba(255, 255, 255, 0.97)",
            "#0A84FF",
        )
    } else {
        (
            if high_contrast {
                "#0F172A"
            } else if reduce_blur {
                "rgba(22, 28, 42, 0.86)"
            } else {
                "rgba(22, 32, 50, 0.54)"
            },
            if high_contrast {
                "none"
            } else {
                "linear-gradient(180deg, rgba(255, 255, 255, 0.16) 0%, rgba(255, 255, 255, 0.04) 55%, rgba(255, 255, 255, 0.10) 100%)"
            },
            "rgba(255, 255, 255, 0.19)",
            if high_contrast {
                "#F8FAFC"
            } else {
                "rgba(255, 255, 255, 0.34)"
            },
            "0 8px 22px rgba(0, 0, 0, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.40), inset 0 -1px 0 rgba(255, 255, 255, 0.10)",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.24)",
            "#FFFFFF",
            "rgba(255, 255, 255, 0.94)",
            "#0A84FF",
        )
    };

    // Unified Liquid Glass surface alpha for floating overlays (App Drawer, Quick Settings,
    // Notification Center) coupled directly to the user's Dock & Top Bar transparency so all
    // shell surfaces share the exact same translucent frosted-glass look while preserving
    // crystal-clear legibility over busy desktop windows.
    let chrome_t = ((appearance.panel_transparency + appearance.dock_transparency) * 0.5)
        .clamp(0.0, 1.0);
    let glass_overlay_a_light = if high_contrast {
        1.0
    } else if reduce_blur {
        (0.88 + chrome_t * 0.10).clamp(0.88, 0.98)
    } else {
        (0.46 + chrome_t * 0.42).clamp(0.46, 0.92)
    };
    let glass_overlay_a_dark = if high_contrast {
        1.0
    } else if reduce_blur {
        (0.86 + chrome_t * 0.10).clamp(0.86, 0.98)
    } else {
        (0.28 + chrome_t * 0.48).clamp(0.28, 0.86)
    };

    let (
        qs_panel_bg,
        qs_panel_grad,
        qs_panel_border,
        qs_panel_shadow,
        qs_text_shadow,
        qs_inner_bg,
        qs_pill_bg,
        qs_pill_hover,
        qs_pill_active_fg,
        pm_scrim_bg,
    ) = if is_light {
        (
            if high_contrast {
                "#FFFFFF".to_string()
            } else {
                format!("rgba(246, 248, 253, {glass_overlay_a_light:.2})")
            },
            "none",
            border_glass,
            if high_contrast { "none" } else { specular_inset },
            "none",
            if high_contrast { "#F1F5F9" } else { "rgba(255, 255, 255, 0.46)" },
            if high_contrast { "#E2E8F0" } else { "rgba(255, 255, 255, 0.56)" },
            "rgba(255, 255, 255, 0.80)",
            "#FFFFFF",
            if high_contrast { "rgba(15, 23, 42, 0.56)" } else { "rgba(15, 23, 42, 0.28)" },
        )
    } else {
        (
            if high_contrast {
                "#0B1120".to_string()
            } else {
                format!("rgba(16, 18, 26, {glass_overlay_a_dark:.2})")
            },
            "none",
            border_glass,
            if high_contrast { "none" } else { specular_inset },
            "0 1px 2px rgba(0, 0, 0, 0.30)",
            if high_contrast { "#111827" } else { "rgba(255, 255, 255, 0.085)" },
            if high_contrast { "#1E293B" } else { "rgba(255, 255, 255, 0.115)" },
            "rgba(255, 255, 255, 0.19)",
            "#FFFFFF",
            if high_contrast { "rgba(4, 7, 14, 0.78)" } else { "rgba(4, 7, 14, 0.52)" },
        )
    };

    let (
        pm_card_bg,
        pm_card_border,
        pm_card_shadow,
        pm_tile_bg,
        pm_tile_hover_bg,
        pm_tile_border,
        pm_well_bg,
        pm_danger_well_bg,
        pm_danger_fg,
        pm_danger_hover_bg,
        pm_cancel_bg,
        pm_cancel_hover_bg,
    ) = if is_light {
        (
            if high_contrast {
                "#FFFFFF"
            } else {
                "rgba(250, 251, 255, 0.94)"
            },
            if high_contrast {
                "#0F172A"
            } else {
                "rgba(15, 23, 42, 0.12)"
            },
            "0 24px 60px rgba(15, 23, 42, 0.20), 0 4px 14px rgba(15, 23, 42, 0.08)",
            "rgba(15, 23, 42, 0.032)",
            "rgba(15, 23, 42, 0.068)",
            "rgba(15, 23, 42, 0.08)",
            "rgba(15, 23, 42, 0.075)",
            "rgba(220, 38, 38, 0.11)",
            "#DC2626",
            "rgba(220, 38, 38, 0.085)",
            "rgba(15, 23, 42, 0.07)",
            "rgba(15, 23, 42, 0.12)",
        )
    } else {
        (
            if high_contrast {
                "#0B1120"
            } else {
                "rgba(22, 26, 36, 0.92)"
            },
            if high_contrast {
                "#F8FAFC"
            } else {
                "rgba(255, 255, 255, 0.13)"
            },
            "0 28px 68px rgba(0, 0, 0, 0.50), 0 4px 16px rgba(0, 0, 0, 0.28)",
            "rgba(255, 255, 255, 0.04)",
            "rgba(255, 255, 255, 0.095)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(255, 255, 255, 0.095)",
            "rgba(239, 68, 68, 0.18)",
            "#F87171",
            "rgba(239, 68, 68, 0.13)",
            "rgba(255, 255, 255, 0.10)",
            "rgba(255, 255, 255, 0.16)",
        )
    };

    // Derive clean, hue-accurate solid accent tones from the user's live accent color.
    // Avoiding diagonal navy-mixed gradients + translucent white borders/inset bars eliminates
    // muddy accent shifts and GTK4 rounded-rect edge aliasing across active pills & circles.
    let accent_rgb = parse_hex_rgb(accent);
    let accent_mid = format!("#{:02x}{:02x}{:02x}", accent_rgb.0, accent_rgb.1, accent_rgb.2);
    let accent_lum = (0.2126 * f32::from(accent_rgb.0)
        + 0.7152 * f32::from(accent_rgb.1)
        + 0.0722 * f32::from(accent_rgb.2))
        / 255.0;
    let accent_hover = if accent_lum > 0.62 {
        mix_rgb(accent_rgb, (0, 0, 0), 0.10)
    } else {
        mix_rgb(accent_rgb, (255, 255, 255), 0.10)
    };
    let qs_active_shadow = format!(
        "0 2px 6px rgba({}, {}, {}, 0.24)",
        accent_rgb.0, accent_rgb.1, accent_rgb.2
    );
    let qs_active_item_bg = format!(
        "rgba({}, {}, {}, 0.18)",
        accent_rgb.0, accent_rgb.1, accent_rgb.2
    );
    let qs_active_fg = if accent_lum > 0.78 {
        "#090E1A"
    } else {
        qs_pill_active_fg
    };
    let (
        qs_glass_pill_bg,
        qs_glass_card_bg,
        _qs_glass_circle_bg,
        qs_glass_circle_hover_bg,
        qs_glass_border,
        qs_glass_border_strong,
        _qs_tile_icon_bg,
        qs_pill_shadow,
        qs_card_shadow,
        qs_circle_shadow,
        shot_shutter_ring,
        shot_shutter_ring_hover,
    ) = if is_light {
        (
            "rgba(255, 255, 255, 0.64)",
            "rgba(255, 255, 255, 0.56)",
            "rgba(255, 255, 255, 0.68)",
            "rgba(255, 255, 255, 0.88)",
            "rgba(255, 255, 255, 0.72)",
            "rgba(255, 255, 255, 0.88)",
            "rgba(15, 23, 42, 0.075)",
            "0 1px 2px rgba(15, 23, 42, 0.05)",
            "0 1px 2px rgba(15, 23, 42, 0.05)",
            "0 1px 3px rgba(15, 23, 42, 0.06)",
            "rgba(15, 23, 42, 0.34)",
            "rgba(15, 23, 42, 0.58)",
        )
    } else {
        (
            "rgba(255, 255, 255, 0.12)",
            "rgba(255, 255, 255, 0.095)",
            "rgba(255, 255, 255, 0.13)",
            "rgba(255, 255, 255, 0.21)",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.28)",
            "rgba(255, 255, 255, 0.13)",
            "0 1px 2px rgba(0, 0, 0, 0.12)",
            "0 1px 2px rgba(0, 0, 0, 0.12)",
            "0 1px 3px rgba(0, 0, 0, 0.14)",
            "rgba(255, 255, 255, 0.82)",
            "#FFFFFF",
        )
    };
    // Solid opaque Settings-UI tokens + frosted tint shared by Quick Settings & Notification Center.
    let qs_frosted_panel_bg = if high_contrast || reduce_blur {
        if is_light { "#F5F5F7" } else { "#222225" }
    } else if is_light {
        "rgba(245, 245, 247, 0.70)"
    } else {
        "rgba(34, 34, 37, 0.70)"
    };
    let qs_frosted_rim = if is_light {
        "inset 0 1px 0 rgba(255, 255, 255, 0.72)"
    } else {
        "inset 0 1px 0 rgba(255, 255, 255, 0.18)"
    };
    let (
        _set_panel_bg,
        set_panel_border,
        set_panel_shadow,
        set_card_bg,
        set_card_border,
        set_card_shadow,
        set_well_bg,
        set_well_hover_bg,
        set_fg,
        set_muted,
        set_sep,
        set_accent_red,
    ) = if is_light {
        (
            "#F5F5F7",
            "rgba(0, 0, 0, 0.10)",
            "0 14px 34px rgba(0, 0, 0, 0.14), 0 1px 3px rgba(0, 0, 0, 0.06)",
            "#FFFFFF",
            "rgba(0, 0, 0, 0.08)",
            "0 1px 2px rgba(0, 0, 0, 0.04)",
            "#E6E6EC",
            "#DCDCE4",
            "#1D1D1F",
            "#6E6E73",
            "rgba(0, 0, 0, 0.08)",
            "#FF3B30",
        )
    } else {
        (
            "#222225",
            "rgba(255, 255, 255, 0.09)",
            "0 18px 42px rgba(0, 0, 0, 0.44), 0 1px 3px rgba(0, 0, 0, 0.24)",
            "#2B2B2F",
            "rgba(255, 255, 255, 0.08)",
            "0 1px 3px rgba(0, 0, 0, 0.18)",
            "#323238",
            "#3C3C44",
            "#F5F5F7",
            "#98989F",
            "rgba(255, 255, 255, 0.10)",
            "#FF453A",
        )
    };
    let (
        toast_bg,
        toast_shadow,
        notif_badge_bg,
        notif_crit_bg,
        notif_crit_border,
        notif_crit_fg,
        notif_crit_badge_bg,
        notif_item_hover_bg,
    ) = if is_light {
        (
            if high_contrast {
                "#FFFFFF"
            } else {
                "rgba(249, 251, 255, 0.94)"
            },
            "0 6px 18px rgba(15, 23, 42, 0.11)",
            if high_contrast {
                "#E2E8F0"
            } else {
                "rgba(15, 23, 42, 0.055)"
            },
            "rgba(239, 68, 68, 0.08)",
            "rgba(220, 38, 38, 0.34)",
            "#DC2626",
            "rgba(239, 68, 68, 0.12)",
            "rgba(15, 23, 42, 0.045)",
        )
    } else {
        (
            if high_contrast {
                "#0B1120"
            } else if reduce_blur {
                "rgba(18, 21, 30, 0.96)"
            } else {
                "rgba(20, 24, 34, 0.89)"
            },
            "0 6px 18px rgba(0, 0, 0, 0.24)",
            if high_contrast {
                "#1E293B"
            } else {
                "rgba(255, 255, 255, 0.075)"
            },
            "rgba(239, 68, 68, 0.14)",
            "rgba(248, 113, 113, 0.42)",
            "#FCA5A5",
            "rgba(239, 68, 68, 0.20)",
            "rgba(255, 255, 255, 0.075)",
        )
    };

    let (
        ctx_bg,
        ctx_border,
        ctx_sep,
        ctx_shadow,
        ctx_dialog_shadow,
        ctx_sub_open_bg,
        ctx_dialog_bg,
        ctx_input_bg,
    ) = if is_light {
        (
            if high_contrast {
                "#FFFFFF"
            } else if reduce_blur {
                "rgba(246, 246, 248, 0.96)"
            } else {
                "rgba(246, 246, 248, 0.70)"
            },
            if high_contrast {
                "#0F172A"
            } else {
                "rgba(0, 0, 0, 0.12)"
            },
            if high_contrast {
                "rgba(15, 23, 42, 0.24)"
            } else {
                "rgba(0, 0, 0, 0.10)"
            },
            "0 2px 6px rgba(0, 0, 0, 0.07), 0 1px 2px rgba(0, 0, 0, 0.04), inset 0 1px 0 rgba(255, 255, 255, 0.72)",
            "0 10px 26px rgba(0, 0, 0, 0.20), 0 2px 6px rgba(0, 0, 0, 0.09), inset 0 1px 0 rgba(255, 255, 255, 0.78)",
            "rgba(0, 0, 0, 0.075)",
            if high_contrast {
                "#FFFFFF"
            } else {
                "rgba(248, 250, 254, 0.95)"
            },
            "rgba(15, 23, 42, 0.06)",
        )
    } else {
        (
            if high_contrast {
                "#0B1120"
            } else if reduce_blur {
                "rgba(36, 37, 42, 0.96)"
            } else {
                "rgba(38, 39, 44, 0.72)"
            },
            if high_contrast {
                "#F8FAFC"
            } else {
                "rgba(255, 255, 255, 0.17)"
            },
            if high_contrast {
                "rgba(255, 255, 255, 0.28)"
            } else {
                "rgba(255, 255, 255, 0.12)"
            },
            "0 2px 8px rgba(0, 0, 0, 0.16), 0 1px 2px rgba(0, 0, 0, 0.10), inset 0 1px 0 rgba(255, 255, 255, 0.09)",
            "0 12px 30px rgba(0, 0, 0, 0.48), 0 2px 6px rgba(0, 0, 0, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.14)",
            "rgba(255, 255, 255, 0.11)",
            if high_contrast {
                "#0B1120"
            } else {
                "rgba(24, 28, 40, 0.94)"
            },
            "rgba(255, 255, 255, 0.08)",
        )
    };

    let (
        ws_scrim_bg,
        ws_tray_bg,
        ws_tray_grad,
        ws_tray_shadow,
        ws_empty_bg,
        ws_thumb_bg,
        ws_thumb_border,
        ws_win_frame_bg,
        ws_win_border,
        ws_win_shadow,
        ws_hover_shadow,
        ws_add_bg,
        ws_add_hover,
    ) = if is_light {
        (
            if high_contrast {
                "rgba(232, 238, 248, 0.94)"
            } else {
                "rgba(236, 242, 255, 0.12)"
            },
            if high_contrast {
                "#FFFFFF"
            } else if reduce_blur {
                "rgba(244, 248, 255, 0.92)"
            } else {
                "rgba(244, 248, 255, 0.42)"
            },
            if high_contrast {
                "none"
            } else {
                "linear-gradient(180deg, rgba(255, 255, 255, 0.30) 0%, rgba(255, 255, 255, 0.06) 100%)"
            },
            "0 10px 28px rgba(15, 23, 42, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.90), inset 0 -1px 0 rgba(15, 23, 42, 0.06)",
            if high_contrast {
                "#FFFFFF"
            } else if reduce_blur {
                "rgba(244, 248, 255, 0.94)"
            } else {
                "rgba(244, 248, 255, 0.54)"
            },
            "rgba(236, 241, 250, 0.86)",
            "rgba(15, 23, 42, 0.14)",
            "rgba(246, 249, 255, 0.82)",
            "rgba(255, 255, 255, 0.80)",
            "0 16px 38px rgba(15, 23, 42, 0.22), 0 3px 10px rgba(15, 23, 42, 0.12)",
            "0 22px 50px rgba(15, 23, 42, 0.28)",
            if high_contrast { "#E2E8F0" } else { "rgba(255, 255, 255, 0.38)" },
            "rgba(255, 255, 255, 0.64)",
        )
    } else {
        (
            if high_contrast {
                "rgba(10, 14, 24, 0.94)"
            } else {
                "rgba(8, 12, 22, 0.24)"
            },
            if high_contrast {
                "#0B1120"
            } else if reduce_blur {
                "rgba(18, 22, 34, 0.92)"
            } else {
                "rgba(18, 22, 34, 0.48)"
            },
            if high_contrast {
                "none"
            } else {
                "linear-gradient(180deg, rgba(255, 255, 255, 0.13) 0%, rgba(255, 255, 255, 0.03) 55%, rgba(255, 255, 255, 0.08) 100%)"
            },
            "0 12px 32px rgba(0, 0, 0, 0.38), inset 0 1px 0 rgba(255, 255, 255, 0.34), inset 0 -1px 0 rgba(255, 255, 255, 0.08)",
            if high_contrast {
                "#0B1120"
            } else if reduce_blur {
                "rgba(18, 22, 34, 0.92)"
            } else {
                "rgba(16, 20, 32, 0.56)"
            },
            "rgba(14, 18, 30, 0.72)",
            "rgba(255, 255, 255, 0.20)",
            "rgba(16, 20, 32, 0.82)",
            "rgba(255, 255, 255, 0.22)",
            "0 18px 44px rgba(0, 0, 0, 0.44), 0 4px 12px rgba(0, 0, 0, 0.26)",
            "0 24px 54px rgba(0, 0, 0, 0.54)",
            if high_contrast { "#1E293B" } else { "rgba(255, 255, 255, 0.10)" },
            "rgba(255, 255, 255, 0.19)",
        )
    };

    let _ = (tahoe_glass_bg, tahoe_blur_filter, launchpad_blur_filter, slider_fill);

    let font_fam = neon_system::portals::sanitize_font_family_name(
        appearance.font_family.as_deref().unwrap_or("Inter"),
    );
    let font_sz = appearance.font_size.unwrap_or(11).clamp(8, 24);
    let font_sc = appearance
        .font_scale
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(0.75, 2.0);
    let font_mult = neon_system::portals::effective_font_multiplier(font_sz, font_sc);

    let css = format!(
        r#"
* {{
    font-family: "{font_fam}", "Inter", "SF Pro Text", "Adwaita Sans", "Ubuntu Sans", "Noto Sans", "Roboto", sans-serif;
}}

window.neon-panel-window,
window.neon-dock-window,
window.neon-overview-window,
window.neon-quicksettings-window,
window.neon-workspaces-window,
window.neon-powermenu-window,
window.neon-edge-sensor-window,
window.neon-toast-window,
window.neon-screenshot-window,
window.neon-contextmenu-window,
window.neon-ctx-backdrop-window,
window.neon-dialog-window,
window.neon-polkit-window,
window.neon-notification-center-window,
window.neon-dynamic-island-window,
window.neon-dock-tooltip-window,
window.neon-quicklook-window {{
    background-color: transparent;
    background-image: none;
    box-shadow: none;
    border: none;
    outline: none;
}}

/* Almost-zero alpha guarantees GTK commits an interactive input buffer while staying 100% invisible */
.neon-edge-sensor-strip {{
    background-color: rgba(0, 0, 0, 0.004);
    min-width: 6px;
    min-height: 6px;
}}

window.neon-wallpaper-window {{
    background-image: linear-gradient(140deg, #0b1020 0%, #15213d 50%, #1e1b3a 100%);
}}

/* ===================== TOP MENU BAR (macOS Tahoe Liquid Glass) ===================== */

.neon-top-panel {{
    background-color: {panel_bg};
    border-bottom: 1px solid {border_subtle};
    box-shadow: inset 0 -1px 0 rgba(255, 255, 255, 0.05);
    padding: 0 12px;
    min-height: 30px;
    color: {fg_primary};
    font-size: 13px;
    transition: background-color {d_def_fx}ms {m3_def_fx},
                border-color {d_def_fx}ms {m3_def_fx},
                color {d_def_fx}ms {m3_def_fx},
                transform {d_def_sp}ms {m3_def_sp},
                opacity {d_def_fx}ms {m3_def_fx};
}}

.neon-top-panel.panel-hidden {{
    transform: translateY(-34px);
    opacity: 0;
    transition: transform {d_slow_fx}ms {m3_slow_fx}, opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-rec-pill {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.16) 0%, rgba(255, 255, 255, 0.04) 100%);
    background-color: rgba(239, 68, 68, 0.80);
    color: #FFFFFF;
    border: 1px solid rgba(254, 202, 202, 0.48);
    box-shadow: 0 3px 12px rgba(220, 38, 38, 0.34);
    border-radius: 12px;
    padding: 2px 11px;
    min-height: 22px;
    margin-right: 6px;
    font-size: 11px;
    font-weight: 700;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-rec-pill:hover {{
    background-color: rgba(239, 68, 68, 0.92);
    border-color: rgba(255, 255, 255, 0.62);
    transform: scale(1.04);
}}

button.neon-rec-pill:active {{
    transform: scale(0.93);
}}

.neon-rec-dot {{
    background-color: #FFFFFF;
    box-shadow: 0 0 6px rgba(255, 255, 255, 0.85);
    border-radius: 999px;
    min-width: 7px;
    min-height: 7px;
}}

.neon-rec-label {{
    color: #FFFFFF;
    font-size: 11px;
    font-weight: 700;
}}

.neon-top-panel.drawer-open {{
    background-color: transparent;
    border-bottom-color: transparent;
    box-shadow: none;
    color: #FFFFFF;
}}

.neon-top-panel.drawer-open button.neon-brand-button,
.neon-top-panel.drawer-open button.neon-ws-taskview-btn,
.neon-top-panel.drawer-open button.neon-clock-btn,
.neon-top-panel.drawer-open button.neon-tray-btn,
.neon-top-panel.drawer-open .neon-app-title {{
    color: #FFFFFF;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.45);
}}

button.neon-ws-taskview-btn {{
    background-image: none;
    background-color: transparent;
    color: {fg_primary};
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 8px;
    padding: 3px 8px;
    min-width: 30px;
    min-height: 24px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-ws-taskview-btn:hover {{
    background-color: {tahoe_card_hover};
    border-color: {border_subtle};
}}

button.neon-ws-taskview-btn.active {{
    background-color: alpha({accent}, 0.28);
    border-color: alpha({accent}, 0.52);
}}

button.neon-ws-taskview-btn:active {{
    transform: scale(0.92);
}}

button.neon-brand-button {{
    background-image: none;
    background-color: transparent;
    color: {fg_primary};
    border: none;
    box-shadow: none;
    border-radius: 7px;
    padding: 2px 9px;
    min-height: 22px;
    font-weight: 700;
    letter-spacing: 0.4px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx}, transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-brand-button:hover,
button.neon-brand-button.active {{
    background-color: {tahoe_card_hover};
}}

button.neon-brand-button:active {{
    transform: scale(0.94);
}}

.neon-app-title {{
    color: {fg_primary};
    font-weight: 600;
    font-size: 13px;
    margin-left: 4px;
}}

button.neon-ws-dot {{
    background-image: none;
    background-color: {ws_dot_bg};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 7px;
    min-height: 7px;
    padding: 0;
    margin: 0 2px;
    transition: min-width {d_fast_sp}ms {m3_fast_sp},
                transform {d_fast_sp}ms {m3_fast_sp},
                background-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-ws-dot:hover {{
    background-color: {fg_primary};
    min-width: 12px;
}}

button.neon-ws-dot:active {{
    transform: scale(0.88);
}}

button.neon-ws-dot.occupied {{
    background-color: {fg_muted};
}}

button.neon-ws-dot.active {{
    background-color: {fg_primary};
    min-width: 22px;
}}

button.neon-clock-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 7px;
    padding: 2px 10px;
    min-height: 22px;
    color: {fg_primary};
    font-weight: 600;
    font-size: 13px;
    letter-spacing: 0.2px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx}, transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-clock-btn:hover {{
    background-color: {tahoe_card_hover};
}}

button.neon-clock-btn:active {{
    transform: scale(0.95);
}}

button.neon-tray-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 7px;
    padding: 2px 7px;
    min-height: 22px;
    color: {fg_primary};
    font-size: 12px;
    font-weight: 500;
    transition: background-color {d_fast_fx}ms {m3_fast_fx}, transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-tray-btn:hover {{
    background-color: {tahoe_card_hover};
}}

button.neon-tray-btn:active {{
    transform: scale(0.93);
}}

button.neon-tray-btn.active {{
    background-color: alpha({accent}, 0.28);
    color: {fg_primary};
}}

.neon-tray-apps {{
    margin-right: 2px;
}}

button.neon-tray-app-btn {{
    padding: 2px 5px;
    min-width: 24px;
    min-height: 22px;
    border-radius: 6px;
}}

button.neon-status-icon-btn {{
    padding: 2px 6px;
    min-width: 24px;
    min-height: 22px;
    border-radius: 7px;
}}

.neon-tray-sep {{
    background-color: {border_subtle};
    min-width: 1px;
    min-height: 14px;
    margin: 0 4px;
}}

button.neon-cc-toggle-btn {{
    padding: 2px 10px;
    border-radius: 999px;
}}

button.neon-cc-toggle-btn.active {{
    background-color: {tahoe_card_hover};
    box-shadow: inset 0 0 0 1px {border_glass};
}}

.neon-notif-dot {{
    background-color: {accent};
    border-radius: 999px;
    min-width: 6px;
    min-height: 6px;
    margin-left: 2px;
}}

/* ===================== FLOATING LIQUID GLASS DOCK (macOS Tahoe) ===================== */

.neon-dock-wrapper {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 16px 24px 5px 24px;
    transition: transform {d_dock_reveal}ms {m3_def_sp},
                opacity {d_dock_fx}ms {m3_def_fx};
}}

.neon-dock-wrapper.dock-hidden {{
    transform: translateY(96px) scale(0.96);
    opacity: 0;
    transition: transform {d_dock_hide}ms {m3_slow_fx},
                opacity {d_dock_fx}ms {m3_fast_fx};
}}

.neon-dock-wrapper.combined-taskbar {{
    padding: 0;
}}

/* 24px transparent click-through pop-out headroom above Combined Bottom Taskbar so clicked
   launch-hop icons and magnified hover icons rise cleanly ABOVE the panel border without clipping. */
.neon-dock-wrapper.combined-taskbar.combined-headroom {{
    padding: 24px 0 0 0;
}}

.neon-taskbar-combined {{
    background-color: {panel_bg};
    border-top: 1px solid {border_glass};
    box-shadow: 0 -2px 10px rgba(0, 0, 0, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.24);
    padding: 0 16px;
    min-height: {dock_h}px;
    color: {fg_primary};
    transition: background-color {d_def_fx}ms {m3_def_fx},
                border-color {d_def_fx}ms {m3_def_fx};
}}

.neon-taskbar-combined.drawer-open {{
    background-color: rgba(255, 255, 255, 0.10);
    border-top-color: rgba(255, 255, 255, 0.20);
    color: #FFFFFF;
}}

.neon-taskbar-combined.drawer-open button.neon-tray-btn,
.neon-taskbar-combined.drawer-open button.neon-clock-btn,
.neon-taskbar-combined.drawer-open .neon-taskbar-clock-time {{
    color: #FFFFFF;
}}

.neon-taskbar-combined.drawer-open .neon-taskbar-clock-date {{
    color: rgba(248, 250, 252, 0.78);
}}

.neon-taskbar-combined button.neon-ws-taskview-btn {{
    min-width: 34px;
    min-height: 30px;
    padding: 4px 9px;
    border-radius: 9px;
}}

.neon-taskbar-combined button.neon-clock-btn {{
    padding: 2px 10px;
    min-height: 28px;
}}

.neon-taskbar-clock-stack {{
    padding: 0;
    margin: 0;
}}

.neon-taskbar-clock-time {{
    font-size: 12px;
    font-weight: 600;
    color: {fg_primary};
    font-feature-settings: "tnum";
}}

.neon-taskbar-clock-date {{
    font-size: 11px;
    font-weight: 500;
    color: {fg_muted};
    font-feature-settings: "tnum";
}}

.neon-taskbar-left,
.neon-taskbar-right {{
    color: {fg_primary};
}}

.neon-dock-container {{
    background-color: {dock_bg};
    border: 1px solid {border_glass};
    border-radius: 20px;
    padding: 6px 12px;
    min-height: {dock_h}px;
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.28), {specular_inset};
    transition: background-color {d_def_fx}ms {m3_def_fx},
                border-color {d_def_fx}ms {m3_def_fx},
                transform {d_dock_reveal}ms {m3_def_sp},
                opacity {d_dock_fx}ms {m3_def_fx};
}}

.neon-dock-container.dock-hidden {{
    transform: translateY(96px) scale(0.92);
    opacity: 0;
    transition: transform {d_dock_hide}ms {m3_slow_fx},
                opacity {d_dock_fx}ms {m3_fast_fx};
}}

.neon-dock-container.drawer-open {{
    background-color: rgba(255, 255, 255, 0.11);
    border-color: rgba(255, 255, 255, 0.20);
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.22);
}}

.neon-dock-container.drawer-open .neon-dock-separator {{
    background-color: rgba(255, 255, 255, 0.26);
}}

/* Declared AFTER .drawer-open so Combined Bottom Taskbar never draws an inner pill during App Drawer */
.neon-dock-container.in-taskbar,
.neon-dock-container.in-taskbar.drawer-open {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 0 6px;
    border-radius: 0;
    min-height: 0;
}}

.neon-dock-wrapper.dock-vertical {{
    padding: 16px 7px;
}}

.neon-dock-container.dock-vertical {{
    padding: 8px 6px;
    min-width: {dock_h}px;
    min-height: 0;
}}

.neon-dock-container.dock-vertical .neon-dock-separator {{
    min-width: 24px;
    min-height: 1px;
    margin: 5px 0;
}}

window.neon-dock-window button,
window.neon-dock-window button:hover,
window.neon-dock-window button:active,
window.neon-dock-window button:focus,
window.neon-dock-window button:focus-visible,
window.neon-panel-window button,
window.neon-panel-window button:hover,
window.neon-panel-window button:active,
window.neon-panel-window button:focus,
window.neon-panel-window button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

button.neon-dock-item {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 12px;
    padding: 0;
    margin: 0;
    min-width: 24px;
    min-height: 24px;
    color: {fg_primary};
    transform: translateY(0px) scale(1.0);
    transition: transform 200ms cubic-bezier(0.22, 1.0, 0.36, 1.0),
                opacity {d_dock_fx}ms {m3_fast_fx},
                background-color {d_dock_fx}ms {m3_fast_fx};
}}

.neon-dock-icon-slot {{
    padding: 6px 5px;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_dock_wave}ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

.neon-dock-container.in-taskbar .neon-dock-icon-slot {{
    padding: 5px 5px;
}}

.neon-dock-container.dock-vertical .neon-dock-icon-slot {{
    padding: 5px 6px;
}}

button.neon-dock-item.dock-icon-enter {{
    opacity: {dock_enter_op};
    transform: {dock_enter_tf};
    transition: none;
}}

.neon-dock-container.dock-compact {{
    border-radius: 15px;
    padding: 4px 8px;
}}

.neon-dock-container.dock-compact button.neon-dock-item {{
    border-radius: 9px;
    padding: 0;
    min-width: 22px;
    min-height: 22px;
}}

.neon-dock-container.dock-compact .neon-dock-icon-slot {{
    padding: 4px 3px;
}}

.neon-dock-container.dock-compact .neon-dock-dot {{
    min-width: 4px;
    min-height: 3px;
    margin-bottom: 1px;
}}

.neon-dock-container.dock-compact .neon-dock-dot.focused {{
    min-width: 10px;
}}

.neon-dock-container.dock-compact .neon-dock-separator {{
    min-height: 18px;
    margin: 0 4px;
}}

button.neon-dock-item:hover {{
    background-color: rgba(255, 255, 255, 0.11);
}}

/* Continuous macOS Gaussian wave magnification is rendered directly on GPU via DockWaveSlot
   (gsk::Transform in snapshot()) synced to GdkFrameClock vsync with zero CSS/layout churn. */

/* Single-node click launch-hop lives strictly on `.neon-dock-icon-slot` (never on outer
   `button.neon-dock-item`) so hover magnification, press, and launch-hop share one transform
   element with zero double-stacking catapult jump and a grounded indicator dot. */
button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot,
.neon-dock-container.dock-magnify button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot,
.neon-dock-container.in-taskbar.dock-magnify button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot,
.neon-dock-wrapper.combined-taskbar.combined-headroom .neon-dock-container.in-taskbar.dock-magnify button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot {{
    transform: {dock_hop_tf};
    transition: transform 170ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

.neon-dock-wrapper.combined-taskbar:not(.combined-headroom) .neon-dock-container.in-taskbar button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot,
.neon-dock-wrapper.combined-taskbar:not(.combined-headroom) .neon-dock-container.in-taskbar.dock-magnify button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot {{
    transform: {dock_hop_tb_flush_tf};
    transition: transform 170ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

.neon-dock-container.dock-vertical button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot,
.neon-dock-container.dock-vertical.dock-magnify button.neon-dock-item.dock-launch-hop .neon-dock-icon-slot {{
    transform: {dock_hop_v_tf};
    transition: transform 170ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

button.neon-dock-item:active .neon-dock-icon-slot,
.neon-dock-wrapper.combined-taskbar:not(.combined-headroom) .neon-dock-container.in-taskbar.dock-magnify button.neon-dock-item:active .neon-dock-icon-slot,
.neon-dock-container.dock-vertical.dock-magnify button.neon-dock-item:active .neon-dock-icon-slot {{
    transform: {dock_active_tf};
}}

.neon-dock-container.dock-magnify button.neon-dock-item:active .neon-dock-icon-slot,
.neon-dock-wrapper.combined-taskbar.combined-headroom .neon-dock-container.in-taskbar.dock-magnify button.neon-dock-item:active .neon-dock-icon-slot {{
    transform: {dock_active_mag_tf};
}}

button.neon-dock-item.focused {{
    background-color: transparent;
}}

.neon-dock-dot {{
    background-color: transparent;
    border-radius: 999px;
    min-width: 5px;
    min-height: 4px;
    margin-bottom: 1px;
    transition: min-width {d_dock_sp}ms {m3_fast_sp},
                background-color {d_dock_fx}ms {m3_fast_fx};
}}

.neon-dock-dot.running {{
    background-color: {fg_muted};
}}

.neon-dock-dot.focused {{
    background-color: {accent};
    min-width: 14px;
}}

.neon-dock-separator {{
    background-color: {border_glass};
    min-width: 1px;
    min-height: 24px;
    margin: 0 5px;
}}

/* ===================== ADAPTIVE WALLPAPER CONTRAST FOR TRANSLUCENT BARS ===================== */
.neon-top-panel.bar-on-dark:not(.ui-android),
.neon-taskbar-combined.bar-on-dark:not(.ui-android),
.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-taskbar-left,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-taskbar-right,
.neon-dock-container.bar-on-dark:not(.ui-android) {{
    color: #F8FAFC;
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-brand-button,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-clock-btn,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-tray-btn,
.neon-top-panel.bar-on-dark:not(.ui-android) .neon-app-title,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-clock-btn,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-tray-btn,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-taskbar-clock-time,
.neon-dock-container.bar-on-dark:not(.ui-android) button.neon-dock-item {{
    color: #F8FAFC;
    text-shadow: 0 1px 3px rgba(0, 0, 0, 0.42);
}}

.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-taskbar-clock-date {{
    color: rgba(248, 250, 252, 0.80);
    text-shadow: 0 1px 3px rgba(0, 0, 0, 0.42);
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-brand-button:hover,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn:hover,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-clock-btn:hover,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-tray-btn:hover,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn:hover,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-clock-btn:hover,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-tray-btn:hover,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-dock-item:hover,
.neon-dock-container.bar-on-dark:not(.ui-android) button.neon-dock-item:hover {{
    background-color: rgba(255, 255, 255, 0.16);
    color: #FFFFFF;
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn.active,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-tray-btn.active,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-cc-toggle-btn.active,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-taskview-btn.active,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-tray-btn.active,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-cc-toggle-btn.active {{
    color: #FFFFFF;
    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.24);
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-dot,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-dot {{
    background-color: rgba(248, 250, 252, 0.36);
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-dot.occupied,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-dot.occupied {{
    background-color: rgba(248, 250, 252, 0.66);
}}

.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-dot:hover,
.neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-dot.active,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-dot:hover,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) button.neon-ws-dot.active {{
    background-color: #FFFFFF;
}}

.neon-top-panel.bar-on-dark:not(.ui-android) .neon-tray-sep,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-tray-sep,
.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-dock-separator,
.neon-dock-container.bar-on-dark:not(.ui-android) .neon-dock-separator {{
    background-color: rgba(255, 255, 255, 0.24);
}}

.neon-taskbar-combined.bar-on-dark:not(.ui-android) .neon-dock-dot.running,
.neon-dock-container.bar-on-dark:not(.ui-android) .neon-dock-dot.running {{
    background-color: rgba(248, 250, 252, 0.80);
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android),
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android),
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-taskbar-left,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-taskbar-right,
.neon-dock-container.bar-on-light:not(.drawer-open):not(.ui-android) {{
    color: #0B1220;
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-brand-button,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-clock-btn,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) .neon-app-title,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) .neon-panel-keylock-pill,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-clock-btn,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-taskbar-clock-time,
.neon-dock-container.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-dock-item {{
    color: #0B1220;
    text-shadow: none;
}}

.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-taskbar-clock-date {{
    color: rgba(15, 23, 42, 0.72);
    text-shadow: none;
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-brand-button:hover,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn:hover,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-clock-btn:hover,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn:hover,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn:hover,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-clock-btn:hover,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn:hover,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-dock-item:hover,
.neon-dock-container.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-dock-item:hover {{
    background-color: rgba(15, 23, 42, 0.10);
    color: #0B1220;
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn.active,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn.active,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-cc-toggle-btn.active,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-taskview-btn.active,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-tray-btn.active,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-cc-toggle-btn.active {{
    color: #0B1220;
    box-shadow: inset 0 0 0 1px rgba(15, 23, 42, 0.18);
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot {{
    background-color: rgba(15, 23, 42, 0.30);
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot.occupied,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot.occupied {{
    background-color: rgba(15, 23, 42, 0.56);
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot:hover,
.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot.active,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot:hover,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) button.neon-ws-dot.active {{
    background-color: #0B1220;
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) .neon-tray-sep,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-tray-sep,
.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-dock-separator,
.neon-dock-container.bar-on-light:not(.drawer-open):not(.ui-android) .neon-dock-separator {{
    background-color: rgba(15, 23, 42, 0.20);
}}

.neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-dock-dot.running,
.neon-dock-container.bar-on-light:not(.drawer-open):not(.ui-android) .neon-dock-dot.running {{
    background-color: rgba(15, 23, 42, 0.68);
}}

/* Minimal Long-Dwell Floating Dock App Name (plain normal text, no pill box) */
.neon-dock-tooltip-wrap {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 4px 8px 6px 8px;
}}

.neon-dock-tooltip-pill {{
    background-color: transparent;
    background-image: none;
    border: none;
    border-radius: 0;
    padding: 0 2px;
    box-shadow: none;
}}

.neon-dock-tooltip-label {{
    color: #FFFFFF;
    font-size: 12px;
    font-weight: 500;
    letter-spacing: 0.1px;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.88), 0 0 2px rgba(0, 0, 0, 0.72);
}}

/* ===================== LIQUID GLASS FLOATING CONTROL CENTER ===================== */

.neon-cc-backdrop {{
    /* Non-zero alpha (1/255, visually imperceptible) forces GTK4/GSK Vulkan & GL to
       always paint and attach a full-screen wl_buffer so click-outside dismissal works. */
    background-color: rgba(0, 0, 0, 0.005);
    background-image: none;
    border: none;
    box-shadow: none;
}}

.neon-cc-surface {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 8px 10px 22px 22px;
    transition: opacity 220ms cubic-bezier(0.22, 1.0, 0.36, 1.0),
                transform 260ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

.neon-cc-surface.cc-closed {{
    opacity: 0;
    transform: translateY(-18px) scale(0.92);
}}

.neon-cc-surface.cc-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

/* Shared floating Liquid Glass lens surface */
.neon-cc-glass {{
    background-color: {cc_glass_bg};
    background-image: {cc_glass_grad};
    border: 1px solid {cc_glass_border};
    box-shadow: {cc_glass_shadow};
    color: {fg_primary};
}}

/* 2×1 Stadium Pills (Wi-Fi & Focus: exact 152 × 70 px border-box = 126+24+2 × 68+2) */
button.neon-cc-stadium-pill {{
    background-color: {cc_glass_bg};
    background-image: {cc_glass_grad};
    border: 1px solid {cc_glass_border};
    box-shadow: {cc_glass_shadow};
    border-radius: 999px;
    min-width: 126px;
    min-height: 68px;
    padding: 0 12px 0 12px;
    color: {fg_primary};
    transition: background-color 160ms ease, border-color 160ms ease, transform 150ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

button.neon-cc-stadium-pill:hover {{
    background-color: {cc_glass_hover};
    transform: scale(1.02);
}}

button.neon-cc-stadium-pill:active {{
    transform: scale(0.97);
}}

.neon-cc-pill-badge {{
    background-color: {cc_badge_idle};
    color: {fg_primary};
    border-radius: 999px;
    min-width: 42px;
    min-height: 42px;
    padding: 0;
    transition: background-color 180ms ease, color 180ms ease;
}}

button.neon-cc-stadium-pill.wifi-style.active .neon-cc-pill-badge {{
    background-color: {cc_active_circle_bg};
    color: {cc_active_circle_fg};
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.16);
}}

button.neon-cc-stadium-pill.active:not(.wifi-style) {{
    border-color: alpha({accent}, 0.65);
    background-color: alpha({accent}, 0.28);
}}

button.neon-cc-stadium-pill.active:not(.wifi-style) .neon-cc-pill-badge {{
    background-color: {cc_active_circle_bg};
    color: #5E5CE6;
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.16);
}}

/* 1×1 Floating Circular Buttons (68 × 68 px) */
button.neon-cc-circle-btn {{
    background-color: {cc_glass_bg};
    background-image: {cc_glass_grad};
    border: 1px solid {cc_glass_border};
    box-shadow: {cc_glass_shadow};
    border-radius: 999px;
    min-width: 68px;
    min-height: 68px;
    padding: 0;
    color: {fg_primary};
    transition: background-color 180ms ease, color 180ms ease, border-color 180ms ease, transform 150ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

button.neon-cc-circle-btn:hover {{
    background-color: {cc_glass_hover};
    transform: scale(1.04);
}}

button.neon-cc-circle-btn:active {{
    transform: scale(0.95);
}}

button.neon-cc-circle-btn.active {{
    background-image: none;
    background-color: {cc_active_circle_bg};
    color: {cc_active_circle_fg};
    border-color: rgba(255, 255, 255, 0.96);
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.22);
}}

button.neon-cc-circle-btn.active:hover {{
    background-color: #FFFFFF;
}}

/* 2×2 Now Playing Liquid Glass Card (exact 152 × 152 px border-box = 124+26+2 × 128+22+2) */
.neon-cc-media-card {{
    border-radius: 26px;
    padding: 12px 13px 10px 13px;
    min-width: 124px;
    min-height: 128px;
}}

.neon-cc-media-art {{
    border-radius: 12px;
    border: 1px solid rgba(255, 255, 255, 0.24);
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.24);
}}

.neon-cc-media-art-placeholder {{
    background-image: linear-gradient(135deg, alpha({accent}, 0.55) 0%, rgba(99, 102, 241, 0.65) 100%);
    color: #FFFFFF;
}}

button.neon-cc-media-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    padding: 0;
    min-width: 30px;
    min-height: 30px;
    color: {fg_primary};
    transition: background-color 140ms ease, transform 130ms ease;
}}

button.neon-cc-media-btn:hover {{
    background-color: {cc_badge_idle};
    transform: scale(1.08);
}}

button.neon-cc-media-btn:active {{
    transform: scale(0.92);
}}

button.neon-cc-media-btn:disabled {{
    opacity: 0.42;
}}

/* Full-width Display & Sound Liquid Glass Cards (exact 316 px border-box = 282+32+2) */
.neon-cc-slider-card {{
    border-radius: 26px;
    padding: 11px 16px 12px 16px;
    min-width: 282px;
}}

.neon-cc-title {{
    color: {fg_primary};
    font-weight: 700;
    font-size: 12px;
    letter-spacing: 0.1px;
}}

.neon-cc-sub {{
    color: {fg_muted};
    font-weight: 500;
    font-size: 10.5px;
}}

.neon-qs-title {{
    color: {fg_primary};
    font-weight: 600;
    font-size: 13px;
}}

.neon-qs-muted {{
    color: {fg_muted};
    font-size: 11px;
}}

.neon-cc-slider-icon {{
    color: {fg_primary};
}}

.neon-cc-slider-icon-muted {{
    color: {fg_primary};
    opacity: 0.78;
}}

button.neon-cc-inline-icon-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    margin: 0;
    color: {fg_primary};
    transition: background-color 140ms ease, opacity 140ms ease;
}}

button.neon-cc-inline-icon-btn:hover {{
    background-color: {cc_badge_idle};
}}

button.neon-cc-inline-icon-btn.muted {{
    color: #F87171;
}}

.neon-cc-slider-divider {{
    background-color: {border_subtle};
    min-height: 1px;
    margin: 1px 0;
}}

button.neon-cc-output-circle {{
    background-image: none;
    background-color: {cc_badge_idle};
    border: 1px solid {border_subtle};
    box-shadow: none;
    border-radius: 999px;
    min-width: 22px;
    min-height: 22px;
    padding: 0;
    margin: 0 0 0 2px;
    color: {fg_primary};
    transition: background-color 150ms ease, transform 140ms ease;
}}

button.neon-cc-output-circle:hover {{
    background-color: {cc_glass_hover};
    transform: scale(1.06);
}}

/* Sleek Minimal Sliders (Clean translucent track + crisp bright fill + smooth round knob) */
scale.neon-cc-slider {{
    padding: 5px 0;
    margin: 0;
}}

scale.neon-cc-slider > trough {{
    background-image: none;
    background-color: {cc_slider_trough};
    border: none;
    border-radius: 999px;
    min-height: 5px;
    box-shadow: none;
}}

scale.neon-cc-slider > trough > highlight {{
    background-image: none;
    background-color: {cc_slider_fill};
    border: none;
    margin: 0;
    border-radius: 999px;
}}

scale.neon-cc-slider > trough > slider,
scale.neon-cc-slider > trough > slider:hover,
scale.neon-cc-slider > trough > slider:active {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    outline: none;
    border-radius: 999px;
    min-width: 14px;
    min-height: 14px;
    padding: 0;
    margin: -4.5px 0;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.22);
    transition: transform {d_fast_sp}ms {m3_fast_sp};
}}

scale.neon-cc-slider:hover > trough > slider {{
    transform: scale(1.10);
}}

scale.neon-cc-slider:active > trough > slider {{
    transform: scale(1.18);
}}

/* Compact System Power Glass Pill (exact 316 px border-box = 302+12+2) */
.neon-cc-power-pill {{
    border-radius: 26px;
    padding: 5px 6px;
    min-width: 302px;
}}

button.neon-cc-power-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 20px;
    padding: 6px 4px;
    min-height: 40px;
    color: {fg_primary};
    transform: translateY(0px) scale(1.0);
    transition: background-color 150ms ease, color 150ms ease, transform 130ms ease;
}}

button.neon-cc-power-btn:hover {{
    background-color: {cc_badge_idle};
    transform: translateY(-1px) scale(1.0);
}}

button.neon-cc-power-btn.danger:hover {{
    background-color: alpha(#EF4444, 0.26);
    color: #FCA5A5;
}}

button.neon-cc-power-btn:active {{
    transform: translateY(0px) scale(0.95);
}}

.neon-cc-power-lbl {{
    font-size: 10px;
    font-weight: 600;
    color: {fg_muted};
}}

.neon-cc-confirm-card {{
    border-radius: 20px;
    border-color: alpha({accent}, 0.60);
    padding: 9px 13px;
}}

button.neon-cc-small-btn {{
    background-image: none;
    background-color: {cc_badge_idle};
    color: {fg_primary};
    border: none;
    border-radius: 999px;
    padding: 4px 11px;
    font-size: 11px;
    font-weight: 600;
    transition: background-color 140ms ease;
}}

button.neon-cc-small-btn:hover {{
    background-color: {cc_glass_hover};
}}

button.neon-power-confirm-btn {{
    background-image: none;
    background-color: {accent};
    color: #FFFFFF;
    border: none;
    border-radius: 999px;
    padding: 4px 12px;
    font-size: 11px;
    font-weight: 700;
}}

button.neon-power-confirm-btn.danger {{
    background-color: #DC2626;
}}

.neon-cc-notif-item {{
    background-color: {cc_badge_idle};
    border-radius: 14px;
    padding: 7px 10px;
}}

/* Centered bottom Liquid Glass capsule pill ("Open Settings") */
button.neon-cc-bottom-pill {{
    background-color: {cc_glass_bg};
    background-image: {cc_glass_grad};
    border: 1px solid {cc_glass_border};
    box-shadow: {cc_glass_shadow};
    border-radius: 999px;
    padding: 6px 20px;
    min-height: 28px;
    color: {fg_primary};
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.1px;
    transition: background-color 150ms ease, transform 140ms ease;
}}

button.neon-cc-bottom-pill:hover {{
    background-color: {cc_glass_hover};
    transform: scale(1.03);
}}

button.neon-cc-bottom-pill:active {{
    transform: scale(0.96);
}}

/* Segmented Control (Power Profiles & Launchpad/Mission Control) */
.neon-segment-track {{
    background-color: {slider_trough};
    border: 1px solid {border_subtle};
    border-radius: 999px;
    padding: 3px;
}}

button.neon-segment-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    padding: 5px 12px;
    color: {fg_muted};
    font-size: 12px;
    font-weight: 600;
    transition: background-color 160ms ease, color 160ms ease;
}}

button.neon-segment-btn:hover {{
    color: {fg_primary};
}}

button.neon-segment-btn.active {{
    background-color: {accent};
    color: #FFFFFF;
    box-shadow: 0 2px 8px alpha({accent}, 0.35);
}}

button.neon-pill-button {{
    background-image: none;
    background-color: {tahoe_card_bg};
    color: {fg_primary};
    border: 1px solid {border_subtle};
    border-radius: 12px;
    padding: 6px 12px;
    min-height: 28px;
    font-size: 12px;
    font-weight: 600;
    transition: background-color 140ms ease, border-color 140ms ease;
}}

button.neon-pill-button:hover {{
    border-color: {accent};
    background-color: {tahoe_card_hover};
}}

/* ===================== FLOATING APP DRAWER (MACOS GOLDEN GATE) ===================== */

.neon-overview-backdrop {{
    background-color: rgba(0, 0, 0, 0.004);
}}

.neon-appdrawer-card {{
    background-color: {qs_panel_bg};
    background-image: {qs_panel_grad};
    border: 1px solid {qs_panel_border};
    border-radius: 24px;
    padding: 16px 18px 14px 18px;
    box-shadow: {qs_panel_shadow};
    color: {fg_primary};
    text-shadow: {qs_text_shadow};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_ov_lp_out}ms {m3_slow_fx},
                opacity {d_ov_fx_in}ms {m3_def_fx};
}}

.neon-appdrawer-card.ad-closed {{
    opacity: 0;
    transform: translateY(16px) scale(0.95);
}}

.neon-appdrawer-card.ad-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_ov_in}ms {m3_def_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-appdrawer-card button,
.neon-appdrawer-card button:hover,
.neon-appdrawer-card button:active,
.neon-appdrawer-card button:focus,
.neon-appdrawer-card button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.neon-appdrawer-header {{
    padding: 0 2px 10px 2px;
}}

.neon-appdrawer-search-box {{
    background-color: {qs_glass_pill_bg};
    background-image: none;
    border: 1px solid {qs_glass_border};
    border-radius: 14px;
    padding: 0 10px 0 12px;
    min-height: 36px;
    box-shadow: {qs_pill_shadow};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-appdrawer-search-box:focus-within {{
    background-color: {qs_pill_hover};
    border-color: alpha({accent}, 0.58);
}}

.neon-appdrawer-search-icon {{
    color: {fg_muted};
    opacity: 0.85;
}}

entry.neon-appdrawer-search-entry {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    color: {fg_primary};
    caret-color: {accent};
    font-size: 13.5px;
    font-weight: 500;
    min-height: 34px;
    padding: 0;
}}

entry.neon-appdrawer-search-entry text placeholder {{
    color: {fg_muted};
    opacity: 0.78;
}}

button.neon-appdrawer-clear-btn {{
    background-color: {qs_pill_hover};
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 11px;
    min-width: 22px;
    min-height: 22px;
    padding: 0;
    color: {fg_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-appdrawer-clear-btn:hover {{
    background-color: {qs_glass_circle_hover_bg};
    color: {fg_primary};
}}

button.neon-appdrawer-clear-btn:active {{
    transform: scale(0.90);
}}

.neon-appdrawer-count-pill {{
    background-color: {qs_glass_pill_bg};
    border: 1px solid {qs_glass_border};
    border-radius: 12px;
    padding: 5px 11px;
    box-shadow: {qs_pill_shadow};
    font-size: 11px;
    font-weight: 600;
    color: {fg_muted};
    font-feature-settings: "tnum";
}}

.neon-appdrawer-cats-scroller {{
    background-color: transparent;
}}

.neon-appdrawer-cats-row {{
    padding: 0 2px 2px 2px;
}}

button.neon-appdrawer-cat-btn {{
    background-image: none;
    background-color: {qs_glass_pill_bg};
    border: 1px solid {qs_glass_border};
    box-shadow: {qs_pill_shadow};
    border-radius: 13px;
    padding: 4px 12px;
    min-height: 26px;
    font-size: 11.5px;
    font-weight: 600;
    color: {fg_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-appdrawer-cat-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border_strong};
    color: {fg_primary};
}}

button.neon-appdrawer-cat-btn:active {{
    transform: scale(0.95);
}}

button.neon-appdrawer-cat-btn.active {{
    background-color: {accent_mid};
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
    box-shadow: {qs_active_shadow};
}}

button.neon-appdrawer-cat-btn.active:hover {{
    background-color: {accent_hover};
    color: {qs_active_fg};
}}

.neon-appdrawer-divider {{
    background-color: {border_subtle};
    min-height: 1px;
    margin: 9px 2px 4px 2px;
}}

.neon-appdrawer-scroller {{
    background-color: transparent;
}}

.neon-appdrawer-scroller scrollbar {{
    background-color: transparent;
    border: none;
}}

.neon-appdrawer-scroller scrollbar slider {{
    background-color: {qs_pill_hover};
    border-radius: 999px;
    min-width: 4px;
    min-height: 28px;
    margin: 2px;
}}

.neon-appdrawer-grid-wrap {{
    padding: 6px 2px 6px 2px;
}}

button.neon-appdrawer-tile {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 16px;
    padding: 8px 6px 6px 6px;
    min-width: 100px;
    min-height: 76px;
    color: {fg_primary};
    transform: translateY(0px) scale(1.0);
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-appdrawer-tile:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border};
    transform: translateY(-2px) scale(1.0);
}}

button.neon-appdrawer-tile:active {{
    background-color: {qs_pill_bg};
    transform: translateY(0px) scale(0.95);
}}

.neon-appdrawer-tile-lbl {{
    color: {fg_primary};
    font-size: 11.5px;
    font-weight: 500;
}}

.neon-appdrawer-empty-lbl {{
    color: {fg_muted};
    font-size: 13px;
    font-weight: 600;
}}

button.neon-appdrawer-reset-btn {{
    background-image: none;
    background-color: {qs_pill_bg};
    border: 1px solid {qs_glass_border};
    box-shadow: none;
    border-radius: 14px;
    padding: 6px 16px;
    font-size: 12px;
    font-weight: 600;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-appdrawer-reset-btn:hover {{
    background-color: {qs_pill_hover};
}}

button.neon-appdrawer-reset-btn:active {{
    transform: scale(0.95);
}}

button.neon-workspace-card {{
    background-image: none;
    background-color: {tahoe_card_bg};
    border: 1px solid {border_subtle};
    box-shadow: {specular_inset};
    border-radius: 18px;
    padding: 12px 16px;
    min-width: 176px;
    min-height: 92px;
    color: {fg_primary};
    transition: border-color 160ms ease, background-color 160ms ease, transform 160ms ease;
}}

button.neon-workspace-card:hover {{
    border-color: {border_glass};
    transform: translateY(-2px);
}}

button.neon-workspace-card.active {{
    border-color: {accent};
    background-color: alpha({accent}, 0.20);
}}

.neon-window-card {{
    background-color: {tahoe_card_bg};
    border: 1px solid {border_subtle};
    box-shadow: {specular_inset};
    border-radius: 18px;
    padding: 12px 14px;
    min-width: 220px;
    color: {fg_primary};
}}

.neon-window-card.focused {{
    border-color: {accent};
}}

button.neon-close-button {{
    background-image: none;
    background-color: rgba(239, 68, 68, 0.25);
    color: #FCA5A5;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 22px;
    min-height: 22px;
    padding: 0 6px;
}}

button.neon-close-button:hover {{
    background-color: rgba(239, 68, 68, 0.88);
    color: #FFFFFF;
}}

/* ===================== FULLSCREEN MISSION CONTROL / WORKSPACES EXPOSÉ (LIQUID GLASS × MATERIAL 3 EXPRESSIVE) ===================== */
/* Official M3 Expressive motion physics tokens (m3.material.io/styles/motion/overview/how-it-works):
 * - Fast Spatial:    350ms cubic-bezier(0.42, 1.67, 0.21, 0.90)  (lively overshoot for hover/press/switch)
 * - Default Spatial: 500ms cubic-bezier(0.38, 1.21, 0.22, 1.00)  (organic bounce for IN entrances)
 * - Fast Effects:    150ms cubic-bezier(0.31, 0.94, 0.34, 1.00)  (zero-bounce opacity & color)
 * - Default Effects: 200ms cubic-bezier(0.34, 0.80, 0.34, 1.00)  (zero-bounce backdrop & scrim fade)
 * - Slow Effects:    240ms cubic-bezier(0.34, 0.88, 0.34, 1.00)  (smooth zero-bounce OUT retreat)
 */

.neon-ws-mc-overlay {{
    transition: opacity {d_ov_fx_def}ms {m3_def_fx};
}}

.neon-ws-mc-overlay.ws-closed {{
    opacity: 0;
    transition: none;
}}

.neon-ws-mc-overlay.ws-open {{
    opacity: 1;
    transition: opacity {d_ov_fx_def}ms {m3_def_fx};
}}

.neon-ws-mc-overlay.ws-closing {{
    opacity: 0;
    /* Keep blurred backdrop vivid during the expressive glide-out, then dissolve smoothly */
    transition: opacity {d_ov_bg_out}ms {m3_slow_fx} {d_ov_bg_del}ms;
}}

.neon-ws-mc-blur-bg {{
    filter: none;
    transform: none;
}}

.neon-ws-mc-content {{
    background-color: {ws_scrim_bg};
    color: {fg_primary};
}}

/* Floating Liquid Glass Top Desk Capsule (visual twin of the floating Dock & Quick Settings) */
.neon-ws-desk-tray {{
    background-color: {ws_tray_bg};
    background-image: {ws_tray_grad};
    border: 1px solid {border_glass};
    border-radius: 22px;
    padding: 8px 8px 7px 8px;
    box-shadow: {ws_tray_shadow};
    color: {fg_primary};
    transition: transform {d_ov_in}ms {m3_def_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-ws-mc-overlay.ws-closed .neon-ws-desk-tray {{
    opacity: 0;
    transform: translateY(-42px) scale(0.90);
    transition: none;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-desk-tray {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-ws-mc-overlay.ws-closing .neon-ws-desk-tray {{
    opacity: 0;
    transform: translateY(-46px) scale(0.90);
    /* Mirror the IN Material 3 Expressive spatial glide cleanly upward */
    transition: transform {d_ov_out}ms {m3_exit_sp},
                opacity {d_ov_fx_out}ms {m3_def_fx} {d_ov_fade_del}ms;
}}

.neon-ws-desk-tray.drag-active {{
    border-color: alpha({accent}, 0.72);
    box-shadow: 0 0 0 1px alpha({accent}, 0.32), {ws_tray_shadow};
}}

.neon-ws-desk-scroll,
.neon-ws-desk-scroll > viewport {{
    background-color: transparent;
    background-image: none;
    border: none;
}}

.neon-ws-desk-scroll scrollbar {{
    background-color: transparent;
    border: none;
}}

.neon-ws-desk-scroll scrollbar slider {{
    background-color: {border_glass};
    border-radius: 999px;
    min-height: 4px;
}}

.neon-ws-desk-row {{
    padding: 2px 2px 1px 2px;
}}

.neon-ws-tray-sep {{
    background-color: {border_subtle};
    min-width: 1px;
    margin: 12px 2px 30px 2px;
}}

.neon-ws-desk-col {{
    padding: 1px;
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_desk_in}ms {m3_fast_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-ws-desk-col.ws-desk-enter {{
    opacity: 0;
    transform: translateY(-12px) scale(0.76);
    transition: none;
}}

.neon-ws-desk-col.ws-desk-removing {{
    opacity: 0;
    transform: translateY(-10px) scale(0.74);
    transition: transform {d_desk_rm}ms {m3_exit_sp},
                opacity {d_desk_rm_fx}ms {m3_fast_fx};
}}

.neon-ws-desk-col:hover {{
    transform: translateY(-2px) scale(1.0);
}}

.neon-ws-desk-col.ws-desk-removing:hover {{
    transform: translateY(-10px) scale(0.74);
}}

.neon-ws-desk-col.drop-target {{
    transform: translateY(0px) scale(1.06);
}}

.neon-ws-desk-ring {{
    padding: 3px;
    border-radius: 13px;
    border: 2px solid transparent;
    background-color: transparent;
    transition: border-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00);
}}

.neon-ws-desk-col:hover .neon-ws-desk-ring {{
    border-color: {cc_glass_border};
    background-color: {qs_inner_bg};
}}

.neon-ws-desk-ring.active {{
    border-color: {accent};
    background-color: alpha({accent}, 0.20);
    box-shadow: 0 0 0 1px alpha({accent}, 0.36), 0 6px 16px alpha({accent}, 0.24);
}}

.neon-ws-desk-col:hover .neon-ws-desk-ring.active {{
    border-color: {accent};
    background-color: alpha({accent}, 0.26);
}}

.neon-ws-desk-col.drop-target .neon-ws-desk-ring {{
    border-color: {accent};
    background-color: alpha({accent}, 0.32);
    box-shadow: 0 0 0 2px alpha({accent}, 0.55), 0 10px 24px alpha({accent}, 0.36);
}}

.neon-ws-desk-thumb {{
    background-color: {ws_thumb_bg};
    border: 1px solid {ws_thumb_border};
    border-radius: 10px;
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.24);
}}

.neon-ws-desk-mini-win {{
    background-color: {ws_win_frame_bg};
    border: 1px solid rgba(255, 255, 255, 0.28);
    border-radius: 3px;
    box-shadow: 0 2px 5px rgba(0, 0, 0, 0.40);
}}

.neon-ws-desk-label {{
    color: {fg_muted};
    font-size: 11.5px;
    font-weight: 500;
    letter-spacing: 0.1px;
    transition: color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00);
}}

.neon-ws-desk-col:hover .neon-ws-desk-label {{
    color: {fg_primary};
}}

.neon-ws-desk-label.active {{
    color: {fg_primary};
    font-weight: 700;
}}

.neon-ws-add-label {{
    opacity: 0.78;
}}

.neon-ws-add-col:hover .neon-ws-add-label {{
    color: {fg_primary};
    opacity: 1.0;
}}

/* Dock-mirrored active accent indicator pill beneath each Desk label */
.neon-ws-desk-indicator {{
    background-color: transparent;
    border-radius: 999px;
    min-width: 5px;
    min-height: 3px;
    margin-top: 1px;
    transition: min-width 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90),
                background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                opacity 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00);
}}

.neon-ws-desk-indicator.occupied {{
    background-color: {fg_muted};
    opacity: 0.65;
}}

.neon-ws-desk-indicator.active {{
    background-color: {accent};
    min-width: 18px;
    box-shadow: 0 0 8px alpha({accent}, 0.60);
}}

.neon-ws-add-col {{
    padding: 1px;
    transform: translateY(0px) scale(1.0);
    transition: transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

.neon-ws-add-col:hover {{
    transform: translateY(-2px) scale(1.0);
}}

.neon-ws-add-col.drop-target {{
    transform: translateY(0px) scale(1.06);
}}

.neon-ws-add-ring {{
    padding: 3px;
    border-radius: 13px;
    border: 2px solid transparent;
    background-color: transparent;
    transition: border-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00);
}}

.neon-ws-add-col:hover .neon-ws-add-ring {{
    border-color: {cc_glass_border};
    background-color: {qs_inner_bg};
}}

.neon-ws-add-col.drop-target .neon-ws-add-ring {{
    border-color: {accent};
    background-color: alpha({accent}, 0.28);
    box-shadow: 0 0 0 2px alpha({accent}, 0.50), 0 10px 24px alpha({accent}, 0.34);
}}

button.neon-ws-desk-add-btn {{
    background-image: {ws_tray_grad};
    background-color: {ws_add_bg};
    color: {fg_primary};
    border: 1px solid {ws_thumb_border};
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.16), {specular_inset};
    border-radius: 10px;
    padding: 0;
    transition: background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                border-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

button.neon-ws-desk-add-btn:hover {{
    background-color: {ws_add_hover};
    border-color: {border_glass};
}}

button.neon-ws-desk-add-btn:active,
button.neon-ws-desk-add-btn.add-pulse {{
    transform: scale(0.92);
}}

.neon-ws-add-col.drop-target button.neon-ws-desk-add-btn {{
    background-image: none;
    background-color: alpha({accent}, 0.34);
    color: #FFFFFF;
    border-color: alpha({accent}, 0.80);
}}

/* Pure borderless container for anti-aliased Cairo vector circle buttons (zero GSK 4-dot border artifacts) */
button.neon-ws-vec-circle-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    border-radius: 0;
    min-width: 0;
    min-height: 0;
    padding: 0;
    margin: 0;
    opacity: 0;
    transform: scale(0.80);
    transition: opacity 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

.neon-ws-desk-col:hover button.neon-ws-pin-btn,
.neon-ws-desk-col:hover button.neon-ws-thumb-close,
.neon-ws-expose-card:hover button.neon-ws-expose-close {{
    opacity: 1.0;
    transform: scale(1.0);
}}

.neon-ws-desk-col:hover button.neon-ws-vec-circle-btn:hover,
.neon-ws-expose-card:hover button.neon-ws-vec-circle-btn:hover {{
    opacity: 1.0;
    transform: scale(1.12);
}}

.neon-ws-desk-col:hover button.neon-ws-vec-circle-btn:active,
.neon-ws-expose-card:hover button.neon-ws-vec-circle-btn:active {{
    transform: scale(0.92);
}}

/* ── Center Exposé Window Spread Stage & Cards (M3 Expressive Choreography) ── */

.neon-ws-expose-stage {{
    background-color: transparent;
    transition: transform {d_ov_fast}ms {m3_fast_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-ws-expose-stage.ws-stage-enter {{
    opacity: 0;
    transform: translateY(14px) scale(0.94);
    transition: none;
}}

.neon-ws-mc-overlay.ws-closed .neon-ws-expose-stage {{
    opacity: 0;
    transform: translateY(22px) scale(0.92);
    transition: none;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-stage {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_ov_in}ms {m3_def_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-ws-mc-overlay.ws-closing .neon-ws-expose-stage {{
    opacity: 1;
    transform: translateY(16px) scale(0.93);
    transition: transform {d_ov_out}ms {m3_exit_sp};
}}

.neon-ws-expose-card {{
    border-radius: 12px;
    transition: transform {d_ov_fast}ms {m3_fast_sp},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-ws-mc-overlay.ws-closed .neon-ws-expose-card {{
    opacity: 0;
    transform: translateY(18px) scale(0.88);
    transition: none;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-card {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_ov_in}ms {m3_def_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-0 {{ transition-delay: 0ms; }}
.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-1 {{ transition-delay: {d_st_in_1}ms; }}
.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-2 {{ transition-delay: {d_st_in_2}ms; }}
.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-3 {{ transition-delay: {d_st_in_3}ms; }}
.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-4 {{ transition-delay: {d_st_in_4}ms; }}
.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.neon-ws-stagger-5 {{ transition-delay: {d_st_in_5}ms; }}

.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card {{
    opacity: 0;
    transform: translateY(22px) scale(0.86);
    /* Mirror the expressive IN card wave cleanly without premature double-fade */
    transition: transform {d_ov_out}ms {m3_exit_sp},
                opacity {d_ov_fx_out}ms {m3_def_fx};
}}

.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-0 {{ transition-delay: 0ms, {d_st_out_0_f}ms; }}
.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-1 {{ transition-delay: {d_st_out_1_t}ms, {d_st_out_1_f}ms; }}
.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-2 {{ transition-delay: {d_st_out_2_t}ms, {d_st_out_2_f}ms; }}
.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-3 {{ transition-delay: {d_st_out_3_t}ms, {d_st_out_3_f}ms; }}
.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-4 {{ transition-delay: {d_st_out_4_t}ms, {d_st_out_4_f}ms; }}
.neon-ws-mc-overlay.ws-closing .neon-ws-expose-card.neon-ws-stagger-5 {{ transition-delay: {d_st_out_5_t}ms, {d_st_out_5_f}ms; }}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-card:hover {{
    transform: translateY(-3px) scale(1.024);
    transition: transform {d_ov_fast}ms {m3_fast_sp},
                opacity {d_fast_fx}ms {m3_fast_fx};
    transition-delay: 0ms;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.minimized {{
    opacity: 0.84;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-expose-card.dragging-source {{
    opacity: 0.20;
    transform: translateY(0px) scale(0.95);
    transition-delay: 0ms;
}}

.neon-ws-expose-frame {{
    background-color: {ws_win_frame_bg};
    border: 1px solid {ws_win_border};
    border-radius: 12px;
    box-shadow: {ws_win_shadow};
    transition: border-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00);
}}

.neon-ws-expose-card.focused .neon-ws-expose-frame {{
    border-color: alpha({accent}, 0.72);
    box-shadow: 0 0 0 1px alpha({accent}, 0.34), {ws_win_shadow};
}}

.neon-ws-expose-card:hover .neon-ws-expose-frame {{
    border-color: {accent};
    box-shadow: 0 0 0 2px alpha({accent}, 0.48), {ws_hover_shadow};
}}

.neon-ws-expose-placeholder {{
    background-color: {qs_panel_bg};
    background-image: {cc_glass_grad};
    padding: 16px;
}}

.neon-ws-expose-placeholder-title {{
    color: {fg_primary};
    font-size: 13px;
    font-weight: 600;
}}

/* Frosted Liquid Glass hover title pill (Light & Dark native) */
.neon-ws-expose-title-pill {{
    background-color: {cc_glass_bg};
    background-image: {cc_glass_grad};
    border: 1px solid {cc_glass_border};
    border-radius: 999px;
    padding: 5px 12px 5px 9px;
    box-shadow: {cc_glass_shadow};
    opacity: 0;
    transform: translateY(4px) scale(0.94);
    transition: opacity 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

.neon-ws-expose-card:hover .neon-ws-expose-title-pill,
.neon-ws-expose-title-pill.always-visible {{
    opacity: 1.0;
    transform: translateY(0px) scale(1.0);
}}

.neon-ws-expose-title-text {{
    color: {fg_primary};
    font-size: 12px;
    font-weight: 600;
}}

.neon-ws-expose-min-tag {{
    background-color: alpha({accent}, 0.24);
    border: 1px solid alpha({accent}, 0.42);
    color: {fg_primary};
    border-radius: 999px;
    padding: 1px 7px;
    font-size: 10.5px;
    font-weight: 600;
}}

/* ── Floating 60 FPS Dragged Window Ghost ── */

.neon-ws-drag-ghost {{
    background-color: {ws_win_frame_bg};
    border: 2px solid {accent};
    border-radius: 12px;
    box-shadow: 0 24px 58px rgba(0, 0, 0, 0.54), 0 0 0 2px alpha({accent}, 0.38);
    opacity: 0.95;
}}

/* ── Liquid Glass Empty Desk State Card ── */

.neon-ws-empty-state {{
    background-color: {ws_empty_bg};
    background-image: {ws_tray_grad};
    border: 1px solid {border_glass};
    border-radius: 24px;
    padding: 22px 28px;
    box-shadow: {ws_tray_shadow};
    color: {fg_primary};
    transition: transform {d_ov_in}ms {m3_def_sp},
                opacity {d_ov_fx_in}ms {m3_fast_fx};
}}

.neon-ws-mc-overlay.ws-closed .neon-ws-empty-state {{
    opacity: 0;
    transform: translateY(24px) scale(0.86);
    transition: none;
}}

.neon-ws-mc-overlay.ws-open .neon-ws-empty-state {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-ws-mc-overlay.ws-closing .neon-ws-empty-state {{
    opacity: 0;
    transform: translateY(24px) scale(0.86);
    transition: transform {d_ov_out}ms {m3_exit_sp},
                opacity {d_ov_fx_out}ms {m3_def_fx} {d_ov_fade_del}ms;
}}

.neon-ws-empty-badge {{
    background-color: alpha({accent}, 0.22);
    border: 1px solid alpha({accent}, 0.44);
    border-radius: 999px;
    min-width: 44px;
    min-height: 44px;
    color: {accent};
}}

.neon-ws-empty-title {{
    color: {fg_primary};
    font-size: 16px;
    font-weight: 700;
    letter-spacing: 0.1px;
}}

.neon-ws-empty-sub {{
    color: {fg_muted};
    font-size: 12px;
    font-weight: 500;
}}

/* ===================== NOTIFICATION TOASTS & SHARED CARDS (LIQUID GLASS × M3 EXPRESSIVE) ===================== */

.neon-toast-stack {{
    padding: 10px 20px 24px 20px;
}}

.neon-toast-card {{
    background-color: {toast_bg};
    background-image: {qs_panel_grad};
    border: 1px solid {qs_glass_border_strong};
    border-radius: 20px;
    padding: 12px 13px 11px 12px;
    color: {fg_primary};
    box-shadow: {toast_shadow};
    min-width: 340px;
    opacity: 1;
    transform: translateX(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp},
                opacity {d_def_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-toast-card:hover {{
    border-color: {border_glass};
}}

.neon-toast-card.toast-enter {{
    opacity: 0;
    transform: translateX(48px) scale(0.92);
    transition: none;
}}

.neon-toast-card.toast-exit {{
    opacity: 0;
    transform: translateX(40px) scale(0.94);
    transition: transform {d_slow_fx}ms {m3_slow_fx},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-toast-card.critical {{
    background-image: none;
    background-color: {notif_crit_bg};
    border-color: {notif_crit_border};
}}

.neon-toast-progress {{
    margin-top: 9px;
    color: {accent};
}}

.neon-toast-progress.critical {{
    color: {notif_crit_fg};
}}

/* Shared Liquid Glass squircle icon badge for toasts & Notification Center items */
.neon-notif-icon-badge {{
    background-image: none;
    background-color: {notif_badge_bg};
    border: 1px solid {qs_glass_border};
    border-radius: 11px;
    color: {fg_primary};
    box-shadow: none;
}}

.neon-notif-icon-badge.critical {{
    background-color: {notif_crit_badge_bg};
    border-color: {notif_crit_border};
    color: {notif_crit_fg};
}}

.neon-notif-app {{
    font-size: 11px;
    font-weight: 600;
    color: {fg_muted};
    letter-spacing: 0.1px;
}}

.neon-notif-time {{
    font-size: 11px;
    font-weight: 500;
    color: {fg_muted};
    opacity: 0.80;
    font-feature-settings: "tnum";
}}

.neon-notif-urgent-tag {{
    background-color: {notif_crit_badge_bg};
    border: 1px solid {notif_crit_border};
    border-radius: 999px;
    padding: 0 6px;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.25px;
    color: {notif_crit_fg};
}}

/* True 1:1 22×22 Circular Dismiss Button (subtle low-profile ghost -> calm neutral glass on hover) */
button.neon-notif-dismiss-btn {{
    background-image: none;
    background-color: transparent;
    color: {fg_muted};
    opacity: 0.68;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    min-width: 22px;
    min-height: 22px;
    padding: 0;
    margin: 0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                opacity {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-nc-item:hover button.neon-notif-dismiss-btn,
.neon-toast-card:hover button.neon-notif-dismiss-btn {{
    background-color: {qs_inner_bg};
    opacity: 0.92;
}}

button.neon-notif-dismiss-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border_strong};
    color: {fg_primary};
    opacity: 1.0;
}}

button.neon-notif-dismiss-btn:active {{
    transform: scale(0.90);
}}

button.neon-notif-body-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 10px;
    padding: 2px 4px;
    margin: 0 -4px;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-notif-body-btn:hover {{
    background-color: {notif_item_hover_bg};
}}

.neon-notif-title {{
    font-size: 13px;
    font-weight: 600;
    letter-spacing: -0.1px;
    color: {fg_primary};
}}

.neon-notif-body {{
    font-size: 12px;
    font-weight: 400;
    color: {fg_muted};
}}

.neon-notif-actions-row {{
    margin-top: 6px;
}}

button.neon-notif-action-btn {{
    background-image: none;
    background-color: {qs_glass_pill_bg};
    border: 1px solid {qs_glass_border};
    box-shadow: {qs_pill_shadow};
    border-radius: 999px;
    padding: 4px 12px;
    min-height: 26px;
    font-size: 11px;
    font-weight: 600;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-notif-action-btn:hover {{
    background-image: none;
    background-color: {qs_glass_circle_hover_bg};
    border-color: {qs_glass_border_strong};
    color: {fg_primary};
}}

button.neon-notif-action-btn.primary {{
    background-color: {accent_mid};
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
    box-shadow: {qs_active_shadow};
}}

button.neon-notif-action-btn.primary:hover {{
    background-color: {accent_hover};
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
}}

.critical button.neon-notif-action-btn.primary {{
    background-image: none;
    background-color: #EF4444;
    border-color: transparent;
    color: #FFFFFF;
    box-shadow: 0 2px 6px rgba(239, 68, 68, 0.28);
}}

.critical button.neon-notif-action-btn.primary:hover,
.critical button.neon-notif-action-btn:hover {{
    background-image: none;
    background-color: #DC2626;
    border-color: transparent;
    color: #FFFFFF;
}}

button.neon-notif-action-btn:active {{
    transform: scale(0.96);
}}

/* ===================== SUBTLE FROSTED QUICK SETTINGS ===================== */

.neon-qs-panel-card {{
    background-color: {qs_frosted_panel_bg};
    background-image: none;
    border: 1px solid {set_panel_border};
    border-radius: 24px;
    padding: 10px;
    box-shadow: {qs_frosted_rim};
    color: {set_fg};
    text-shadow: none;
}}

.neon-qs-panel-card button,
.neon-qs-panel-card button:hover,
.neon-qs-panel-card button:active,
.neon-qs-panel-card button:focus,
.neon-qs-panel-card button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.neon-qs-page {{
    padding: 0;
}}

.neon-qs-header-row {{
    padding: 0 4px;
    min-height: 22px;
}}

.neon-qs-header-date {{
    font-size: 13px;
    font-weight: 600;
    color: {set_fg};
    letter-spacing: -0.1px;
}}

.neon-qs-status-pill {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 999px;
    padding: 2px 9px;
    min-height: 20px;
    box-shadow: none;
    color: {set_fg};
}}

.neon-qs-status-lbl {{
    font-size: 11px;
    font-weight: 600;
    color: {set_fg};
    font-feature-settings: "tnum";
}}

button.neon-qs-header-power-btn,
button.neon-qs-header-power-btn:focus,
button.neon-qs-header-power-btn:focus-visible {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 999px;
    box-shadow: none;
    min-width: 26px;
    min-height: 26px;
    padding: 0;
    margin: 0;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-header-power-btn:hover {{
    background-color: {set_accent_red};
    border-color: transparent;
    color: #FFFFFF;
}}

button.neon-qs-header-power-btn:active {{
    transform: scale(0.92);
}}

/* Large 2x1 Split Connectivity Pills (OriginOS/iOS solid white when active) */
.neon-qs-split-pill {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 22px;
    min-height: 56px;
    box-shadow: none;
    color: {set_fg};
    transition: background-color {d_def_fx}ms {m3_def_fx},
                border-color {d_def_fx}ms {m3_def_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-split-pill:hover {{
    background-color: {set_well_hover_bg};
}}

.neon-qs-split-pill.dropdown-open {{
    border-color: alpha({accent}, 0.55);
}}

.neon-qs-split-pill.active {{
    background-color: {accent_mid};
    background-image: none;
    border: 1px solid transparent;
    border-radius: 22px;
    box-shadow: {qs_active_shadow};
    color: {qs_active_fg};
}}

.neon-qs-split-pill.active:hover {{
    background-color: {accent_hover};
    background-image: none;
}}

.neon-qs-split-pill .neon-qs-pill-icon {{
    color: {set_fg};
}}

.neon-qs-split-pill.active.qs-accent-blue .neon-qs-pill-icon {{
    color: {qs_active_fg};
}}

.neon-qs-split-pill.active .neon-qs-pill-title {{
    color: {qs_active_fg};
}}

.neon-qs-split-pill.active .neon-qs-pill-sub {{
    color: {qs_active_fg};
    opacity: 0.86;
}}

.neon-qs-split-pill.active .neon-qs-split-icon,
.neon-qs-split-pill.active button.neon-qs-split-arrow {{
    color: {qs_active_fg};
}}

.neon-qs-split-pill.active .neon-qs-split-sep {{
    background-color: rgba(255, 255, 255, 0.24);
}}

button.neon-qs-split-main {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 22px 0 0 22px;
    padding: 6px 2px 6px 9px;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-split-main:hover {{
    background-color: rgba(128, 128, 140, 0.10);
}}

button.neon-qs-split-main:active {{
    transform: scale(0.97);
}}

.neon-qs-split-sep {{
    background-color: {set_sep};
    min-width: 1px;
    margin: 12px 0;
}}

button.neon-qs-split-arrow {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 0 22px 22px 0;
    min-width: 22px;
    padding: 0 5px 0 3px;
    color: {set_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-split-pill.dropdown-open button.neon-qs-split-arrow {{
    background-color: rgba(128, 128, 140, 0.14);
}}

button.neon-qs-split-arrow:hover {{
    background-color: rgba(128, 128, 140, 0.16);
}}

button.neon-qs-split-arrow:active {{
    transform: scale(0.91);
}}

/* Smooth Monotonic Chevron Flip (0deg <-> 180deg, zero overshoot clipping) */
.neon-qs-chevron {{
    transform: rotate(0deg);
    transition: transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-chevron.expanded {{
    transform: rotate(180deg);
}}

.neon-qs-pill-title {{
    font-size: 12.5px;
    font-weight: 700;
    color: {set_fg};
}}

.neon-qs-pill-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: {set_muted};
    opacity: 0.92;
}}

/* Hero Bento Row: Solid Settings-Style MPRIS Media Card */
.neon-qs-media-card {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 20px;
    padding: 10px;
    box-shadow: {set_card_shadow};
    color: {set_fg};
}}

button.neon-qs-media-output-btn {{
    background-image: none;
    background-color: {set_well_bg};
    border: 1px solid {set_card_border};
    border-radius: 999px;
    min-width: 26px;
    min-height: 26px;
    padding: 0;
    color: {set_muted};
    box-shadow: none;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-media-output-btn:hover {{
    background-color: {set_well_hover_bg};
    color: {set_fg};
}}

button.neon-qs-media-output-btn.active {{
    background-color: {accent_mid};
    border-color: transparent;
    color: #FFFFFF;
}}

button.neon-qs-media-output-btn:active {{
    transform: scale(0.92);
}}

.neon-qs-media-title {{
    font-size: 13px;
    font-weight: 700;
    color: {set_fg};
    letter-spacing: -0.1px;
}}

.neon-qs-media-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: {set_muted};
}}

button.neon-qs-media-ctrl-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 999px;
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    box-shadow: none;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-media-ctrl-btn:hover {{
    background-color: {set_well_bg};
}}

button.neon-qs-media-ctrl-btn:active {{
    transform: scale(0.88);
}}

button.neon-qs-media-ctrl-btn:disabled {{
    color: {set_muted};
    opacity: 0.42;
}}

.neon-qs-vert-pill {{
    background-color: transparent;
}}

/* ===================== ORIGIN-MORPH WI-FI & BLUETOOTH POPUP OVERLAY ===================== */

.neon-qs-main-layer {{
    opacity: 1;
    transform: translate(0px, 0px) scale(1.0);
    transition: transform 240ms cubic-bezier(0.23, 1.0, 0.32, 1.0),
                opacity 210ms cubic-bezier(0.23, 1.0, 0.32, 1.0);
}}

.neon-qs-main-layer.popup-dimmed {{
    opacity: 0.22;
    transform: translate(0px, 0px) scale(0.94);
}}

.neon-qs-popup-scrim {{
    background-color: transparent;
    padding: 4px;
}}

.neon-qs-popup-card {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 24px;
    padding: 14px;
    box-shadow: {set_panel_shadow};
    color: {set_fg};
    opacity: 1;
    transform: translate(0px, 0px) scale(1.0);
    transition: transform 260ms cubic-bezier(0.23, 1.0, 0.32, 1.0),
                opacity 200ms cubic-bezier(0.23, 1.0, 0.32, 1.0);
}}

.neon-qs-popup-card.from-wifi {{
    opacity: 0;
    transform: translate(-49px, -130px) scale(0.58);
}}

.neon-qs-popup-card.from-bt {{
    opacity: 0;
    transform: translate(49px, -130px) scale(0.58);
}}

.neon-qs-popup-card.from-audio {{
    opacity: 0;
    transform: translate(-20px, -88px) scale(0.58);
}}

.neon-qs-popup-card.popup-prep {{
    transition: none;
}}

.neon-qs-popup-card .neon-qs-dd-title {{
    font-size: 15.5px;
    font-weight: 700;
    color: {set_fg};
}}

.neon-qs-popup-card .neon-qs-dd-status {{
    color: {set_muted};
}}

.neon-qs-popup-card .neon-qs-dd-list-wrap {{
    background-color: transparent;
    border: none;
    padding: 2px 0;
}}

.neon-qs-popup-card .neon-qs-dd-scroller scrollbar slider {{
    background-color: alpha({set_muted}, 0.45);
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn {{
    color: {set_fg};
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {set_well_bg};
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-border {{
    color: {set_card_border};
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn:hover .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {set_well_hover_bg};
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn.muted {{
    color: #FFFFFF;
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn.muted .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {set_accent_red};
}}

.neon-qs-popup-card button.neon-qs-dd-icon-btn.muted .neon-qs-dd-icon-btn-bg .neon-qs-circle-border {{
    color: transparent;
}}

.neon-qs-popup-card button.neon-qs-dd-item:hover {{
    background-color: {set_well_bg};
    transition-delay: 0ms;
}}

.neon-qs-popup-card button.neon-qs-dd-item.connected:hover {{
    background-color: {accent_hover};
}}

.neon-qs-popup-card .neon-qs-popup-seg {{
    padding: 2px;
    margin: 2px 0;
}}

.neon-qs-popup-card .neon-qs-popup-seg button.neon-qs-seg-btn,
.neon-qs-popup-card .neon-qs-popup-seg button.neon-qs-seg-btn-flat {{
    padding: 3px 6px;
    min-height: 24px;
    font-size: 11px;
}}

.neon-qs-popup-card .neon-cc-slider-divider {{
    background-color: {set_card_border};
}}

.neon-qs-popup-card .neon-qs-popup-mic-label {{
    font-size: 11px;
    font-weight: 600;
    color: {set_muted};
}}

.neon-qs-popup-card .neon-qs-popup-mic-val {{
    font-size: 11px;
    font-weight: 600;
    color: {set_fg};
}}

.neon-qs-popup-card .neon-cc-sub {{
    color: {set_muted};
}}

.neon-qs-popup-card button.neon-cc-inline-icon-btn {{
    color: {set_fg};
}}

.neon-qs-popup-card button.neon-cc-inline-icon-btn:hover {{
    background-color: {set_well_bg};
}}

.neon-qs-popup-card button.neon-cc-inline-icon-btn.muted {{
    color: {set_accent_red};
}}

.neon-qs-popup-card scale.neon-cc-slider > trough {{
    background-color: {set_well_bg};
}}

.neon-qs-popup-card scale.neon-cc-slider > trough > highlight {{
    background-color: {accent_mid};
}}

.neon-qs-popup-card scale.neon-cc-slider > trough > slider,
.neon-qs-popup-card scale.neon-cc-slider > trough > slider:hover,
.neon-qs-popup-card scale.neon-cc-slider > trough > slider:active {{
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.24);
}}

.neon-qs-empty-icon {{
    color: {set_muted};
    opacity: 0.55;
}}

button.neon-qs-more-settings-btn {{
    background-image: none;
    background-color: {set_well_bg};
    border: 1px solid {set_card_border};
    border-radius: 999px;
    min-height: 36px;
    padding: 0 14px;
    color: {set_fg};
    font-size: 12.5px;
    font-weight: 600;
    box-shadow: none;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-more-settings-btn:hover {{
    background-image: none;
    background-color: {set_well_hover_bg};
}}

button.neon-qs-more-settings-btn:active {{
    transform: scale(0.97);
}}

/* ===================== INLINE M3 EXPRESSIVE DROPDOWN DRAWER ===================== */

.neon-qs-dd-drawer {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 20px;
    padding: 9px 9px 8px 9px;
    margin-top: 2px;
    box-shadow: {set_card_shadow};
    color: {set_fg};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_fx}ms cubic-bezier(0.20, 0.90, 0.25, 1.00),
                opacity {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-dd-drawer.dd-entering {{
    opacity: 0;
    transform: translateY(-4px) scale(0.99);
    transition: none;
}}

.neon-qs-dd-drawer.dd-morph {{
    opacity: 0.92;
    transform: translateY(0px) scale(0.992);
    transition: none;
}}

.neon-qs-popup-card .neon-qs-dd-drawer {{
    background-color: transparent;
    border: none;
    border-radius: 0;
    padding: 0;
    margin: 0;
    box-shadow: none;
}}

.neon-qs-dd-header {{
    padding: 1px 2px 6px 2px;
}}

.neon-qs-dd-head-badge .neon-qs-circle-fill {{
    color: {qs_active_item_bg};
}}

.neon-qs-dd-head-badge .neon-qs-circle-border {{
    color: alpha({accent}, 0.32);
}}

.neon-qs-dd-head-badge .neon-qs-circle-glyph {{
    color: {fg_primary};
}}

.neon-qs-dd-title {{
    font-size: 12.5px;
    font-weight: 700;
    color: {fg_primary};
}}

.neon-qs-dd-status {{
    font-size: 10px;
    font-weight: 500;
    color: {fg_muted};
    opacity: 0.86;
}}

button.neon-qs-dd-icon-btn,
button.neon-qs-dd-icon-btn:hover,
button.neon-qs-dd-icon-btn:active,
button.neon-qs-dd-icon-btn:focus {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    border-radius: 14px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    margin: 0;
    color: {fg_primary};
    transition: transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {qs_pill_bg};
}}

button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-border {{
    color: {qs_glass_border};
}}

button.neon-qs-dd-icon-btn:hover .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {qs_pill_hover};
}}

button.neon-qs-dd-icon-btn:hover .neon-qs-dd-icon-btn-bg .neon-qs-circle-border {{
    color: {qs_glass_border_strong};
}}

button.neon-qs-dd-icon-btn:active {{
    transform: scale(0.90);
}}

@keyframes neon-qs-spin-360 {{
    from {{ transform: rotate(0deg); }}
    to {{ transform: rotate(360deg); }}
}}

.neon-qs-spin-icon {{
    transform: rotate(0deg);
}}

.neon-qs-spin-icon.spinning {{
    animation: neon-qs-spin-360 480ms cubic-bezier(0.22, 1.0, 0.36, 1.0) 1;
}}

.neon-qs-dd-list-wrap {{
    background-color: {set_well_bg};
    border: 1px solid {set_card_border};
    border-radius: 14px;
    padding: 4px;
    box-shadow: none;
}}

.neon-qs-dd-scroller {{
    background-color: transparent;
}}

.neon-qs-dd-scroller scrollbar {{
    background-color: transparent;
    border: none;
}}

.neon-qs-dd-scroller scrollbar slider {{
    background-color: {qs_pill_hover};
    border-radius: 999px;
    min-width: 4px;
    min-height: 24px;
    margin: 2px;
}}

switch.neon-qs-dd-switch {{
    background-image: none;
    background-color: {qs_pill_bg};
    border: 1px solid {qs_glass_border};
    box-shadow: none;
    border-radius: 999px;
    min-width: 36px;
    min-height: 20px;
    padding: 0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

switch.neon-qs-dd-switch:checked {{
    background-image: none;
    background-color: {accent_mid};
    border-color: transparent;
}}

switch.neon-qs-dd-switch slider {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.20);
    border-radius: 999px;
    min-width: 14px;
    min-height: 14px;
    padding: 0;
    margin: 2px;
    transition: transform {d_fast_sp}ms {m3_fast_sp};
}}

/* Smooth Monotonic Dropdown Row (zero-overshoot waterfall + shape morph on active/connected) */
button.neon-qs-dd-item {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 12px;
    padding: 6px 8px;
    color: {fg_primary};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_def_fx}ms cubic-bezier(0.20, 0.90, 0.25, 1.00),
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-dd-item.dd-row-enter {{
    opacity: 0;
    transform: translateY(-3px) scale(0.99);
    transition: none;
}}

button.neon-qs-dd-item.dd-stagger-0 {{ transition-delay: 0ms; }}
button.neon-qs-dd-item.dd-stagger-1 {{ transition-delay: 18ms; }}
button.neon-qs-dd-item.dd-stagger-2 {{ transition-delay: 36ms; }}
button.neon-qs-dd-item.dd-stagger-3 {{ transition-delay: 54ms; }}
button.neon-qs-dd-item.dd-stagger-4 {{ transition-delay: 72ms; }}
button.neon-qs-dd-item.dd-stagger-5 {{ transition-delay: 90ms; }}

button.neon-qs-dd-item:hover {{
    background-color: {qs_pill_hover};
    transition-delay: 0ms;
}}

button.neon-qs-dd-item:active {{
    background-color: {qs_pill_bg};
    transform: translateY(0px) scale(0.965);
    transition: transform {d_fast_fx}ms {m3_fast_fx}, background-color {d_fast_fx}ms {m3_fast_fx};
    transition-delay: 0ms;
}}

button.neon-qs-dd-item.connected {{
    background-color: {accent_mid};
    border-color: transparent;
    border-radius: 16px;
    color: #FFFFFF;
}}

button.neon-qs-dd-item.connected:hover {{
    background-color: {accent_hover};
}}

.neon-qs-dd-icon-circle .neon-qs-circle-fill {{
    color: {set_well_bg};
}}

.neon-qs-dd-icon-circle .neon-qs-circle-border {{
    color: transparent;
}}

.neon-qs-dd-icon-circle .neon-qs-circle-glyph {{
    color: {set_fg};
}}

.neon-qs-dd-icon-circle.connected .neon-qs-circle-fill {{
    color: rgba(255, 255, 255, 0.22);
}}

.neon-qs-dd-icon-circle.connected .neon-qs-circle-glyph {{
    color: #FFFFFF;
}}

.neon-qs-dd-name {{
    font-size: 12.5px;
    font-weight: 600;
    color: {set_fg};
}}

button.neon-qs-dd-item.connected .neon-qs-dd-name {{
    color: #FFFFFF;
}}

.neon-qs-dd-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: {set_muted};
    opacity: 0.90;
}}

.neon-qs-dd-sub.connected {{
    color: rgba(255, 255, 255, 0.88);
    font-weight: 500;
    opacity: 1.0;
}}

.neon-qs-dd-check {{
    color: {accent};
}}

button.neon-qs-dd-item.connected .neon-qs-dd-check {{
    color: #FFFFFF;
}}

.neon-qs-pw-bar {{
    padding: 2px 0 4px 0;
}}

.neon-qs-pw-entry {{
    background-image: none;
    background-color: {qs_pill_bg};
    color: {fg_primary};
    border: 1px solid {qs_glass_border};
    border-radius: 12px;
    padding: 4px 10px;
    min-height: 30px;
    font-size: 12px;
    box-shadow: none;
    transition: border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-pw-entry:focus-within {{
    border-color: {accent};
}}

button.neon-qs-pw-connect-btn {{
    background-image: none;
    background-color: {accent_mid};
    color: {qs_active_fg};
    border: 1px solid transparent;
    border-radius: 12px;
    padding: 0 12px;
    min-height: 30px;
    font-size: 11.5px;
    font-weight: 600;
    box-shadow: none;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-qs-pw-connect-btn:hover {{
    background-image: none;
    background-color: {accent_hover};
}}

button.neon-qs-pw-connect-btn:active {{
    transform: scale(0.95);
}}

/* Unified Recessed Sliders Card (Display, Sound Output & Mic Input Sliders) */
.neon-qs-inner-card {{
    background-color: {qs_glass_card_bg};
    background-image: none;
    border: 1px solid {qs_glass_border};
    border-radius: 16px;
    padding: 9px 12px 10px 12px;
    box-shadow: {qs_card_shadow};
}}

/* Inline Output / Input Audio Device Selector Pill & M3 Expressive Dropdown List */
button.neon-qs-device-btn {{
    background-image: none;
    background-color: {qs_pill_bg};
    border: 1px solid {qs_glass_border};
    box-shadow: none;
    border-radius: 11px;
    padding: 1px 9px;
    min-height: 21px;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-device-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border_strong};
}}

button.neon-qs-device-btn:active {{
    transform: scale(0.95);
}}

button.neon-qs-device-btn.dropdown-open {{
    background-color: {qs_active_item_bg};
    border-color: alpha({accent}, 0.45);
    border-radius: 8px;
}}

.neon-qs-device-btn-lbl {{
    font-size: 10px;
    font-weight: 600;
    color: {fg_primary};
    opacity: 0.90;
}}

.neon-qs-device-list {{
    background-color: {qs_inner_bg};
    border: 1px solid {qs_glass_border};
    border-radius: 14px;
    padding: 4px;
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_fx}ms cubic-bezier(0.20, 0.90, 0.25, 1.00),
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-qs-device-list.dd-entering {{
    opacity: 0;
    transform: translateY(-4px) scale(0.99);
    transition: none;
}}

button.neon-qs-device-item {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 10px;
    padding: 6px 9px;
    color: {fg_primary};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_def_fx}ms cubic-bezier(0.20, 0.90, 0.25, 1.00),
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-device-item.dd-row-enter {{
    opacity: 0;
    transform: translateY(-3px) scale(0.99);
    transition: none;
}}

button.neon-qs-device-item.dd-stagger-0 {{ transition-delay: 0ms; }}
button.neon-qs-device-item.dd-stagger-1 {{ transition-delay: 18ms; }}
button.neon-qs-device-item.dd-stagger-2 {{ transition-delay: 36ms; }}
button.neon-qs-device-item.dd-stagger-3 {{ transition-delay: 54ms; }}
button.neon-qs-device-item.dd-stagger-4 {{ transition-delay: 72ms; }}
button.neon-qs-device-item.dd-stagger-5 {{ transition-delay: 90ms; }}

button.neon-qs-device-item:hover {{
    background-color: {qs_pill_hover};
    transition-delay: 0ms;
}}

button.neon-qs-device-item:active {{
    transform: translateY(0px) scale(0.965);
    transition: transform {d_fast_fx}ms {m3_fast_fx};
    transition-delay: 0ms;
}}

button.neon-qs-device-item.active {{
    background-color: {qs_active_item_bg};
    border-color: alpha({accent}, 0.26);
    border-radius: 14px;
}}

.neon-qs-device-icon-circle .neon-qs-circle-fill {{
    color: {qs_pill_bg};
}}

.neon-qs-device-icon-circle .neon-qs-circle-border {{
    color: transparent;
}}

.neon-qs-device-icon-circle .neon-qs-circle-glyph {{
    color: {fg_primary};
}}

button.neon-qs-device-item.active .neon-qs-device-icon-circle .neon-qs-circle-fill {{
    color: {accent_mid};
}}

button.neon-qs-device-item.active .neon-qs-device-icon-circle .neon-qs-circle-glyph {{
    color: {qs_active_fg};
}}

.neon-qs-device-item-lbl {{
    font-size: 11px;
    font-weight: 600;
    color: {fg_primary};
}}

/* Solid Settings-style Labeled Circular Quick-Toggle Grid (names stay visible, no hover tooltip) */
.neon-qs-circles-grid {{
    padding: 2px 0;
}}

.neon-qs-tile-cell {{
    padding: 0;
}}

.neon-qs-tile-name {{
    font-size: 10px;
    font-weight: 600;
    color: {set_muted};
    opacity: 1;
}}

button.neon-qs-focus-pill,
button.neon-qs-focus-pill:focus,
button.neon-qs-focus-pill:focus-visible {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 24px;
    min-height: 48px;
    padding: 5px 10px 5px 7px;
    box-shadow: none;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-focus-pill:hover {{
    background-color: {set_well_hover_bg};
}}

button.neon-qs-focus-pill:active {{
    transform: scale(0.96);
}}

button.neon-qs-focus-pill.active {{
    background-color: #5E5CE6;
    border-color: transparent;
    box-shadow: 0 2px 8px rgba(94, 92, 230, 0.30);
    color: #FFFFFF;
}}

button.neon-qs-focus-pill.active .neon-qs-pill-title {{
    color: #FFFFFF;
}}

button.neon-qs-focus-pill.active .neon-qs-pill-sub {{
    color: rgba(255, 255, 255, 0.88);
}}

.neon-qs-focus-badge .neon-qs-circle-fill {{
    color: rgba(128, 128, 140, 0.16);
}}

.neon-qs-focus-badge .neon-qs-circle-border {{
    color: transparent;
}}

.neon-qs-focus-badge .neon-qs-circle-glyph {{
    color: {set_fg};
}}

button.neon-qs-focus-pill.active .neon-qs-focus-badge .neon-qs-circle-fill {{
    color: rgba(255, 255, 255, 0.24);
}}

button.neon-qs-focus-pill.active .neon-qs-focus-badge .neon-qs-circle-glyph {{
    color: #FFFFFF;
}}

button.neon-qs-circle-btn,
button.neon-qs-circle-btn:focus,
button.neon-qs-circle-btn:focus-visible {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    box-shadow: none;
    outline: none;
    border-radius: 999px;
    min-width: 48px;
    min-height: 48px;
    padding: 0;
    margin: 0;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-circle-btn:hover {{
    background-color: {set_well_hover_bg};
    background-image: none;
}}

button.neon-qs-circle-btn:active {{
    transform: scale(0.92);
}}

button.neon-qs-circle-btn.active {{
    background-color: {accent_mid};
    background-image: none;
    border-color: transparent;
    box-shadow: {qs_active_shadow};
    color: {qs_active_fg};
}}

button.neon-qs-circle-btn.active:hover {{
    background-color: {accent_hover};
    background-image: none;
}}

button.neon-qs-circle-btn.active.qs-accent-indigo {{
    background-color: {accent_mid};
    color: {qs_active_fg};
}}

button.neon-qs-circle-btn.active.qs-accent-amber {{
    background-color: #FF9F0A;
    color: #FFFFFF;
    box-shadow: 0 2px 6px rgba(255, 159, 10, 0.28);
}}

button.neon-qs-circle-btn.active.qs-accent-green {{
    background-color: #30D158;
    color: #FFFFFF;
    box-shadow: 0 2px 6px rgba(48, 209, 88, 0.28);
}}

button.neon-qs-circle-btn.active.qs-accent-red {{
    background-color: {set_accent_red};
    color: #FFFFFF;
    box-shadow: 0 2px 6px rgba(255, 59, 48, 0.26);
}}

/* Solid Settings-style Power Mode Segmented Control */
.neon-qs-seg-track {{
    background-color: {set_well_bg};
    border: 1px solid {set_card_border};
    border-radius: 999px;
    padding: 3px;
    box-shadow: none;
}}

button.neon-qs-seg-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 4px 2px;
    min-height: 24px;
    color: {set_muted};
    font-size: 10px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-qs-seg-btn:hover {{
    color: {set_fg};
    background-color: rgba(128, 128, 140, 0.12);
}}

button.neon-qs-seg-btn:active {{
    transform: scale(0.96);
}}

button.neon-qs-seg-btn.active {{
    background-color: {accent_mid};
    background-image: none;
    border: 1px solid transparent;
    box-shadow: {qs_active_shadow};
    color: {qs_active_fg};
    font-weight: 700;
    border-radius: 999px;
}}

/* Compact Bottom Panel Switcher (Quick Settings <-> Notifications) */
.neon-panel-switch-track {{
    background-color: {set_well_bg};
    border: 1px solid {set_card_border};
    border-radius: 999px;
    padding: 3px;
    box-shadow: none;
}}

button.neon-panel-switch-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 4px 8px;
    min-height: 24px;
    color: {set_muted};
    font-size: 10.5px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-panel-switch-btn:hover {{
    color: {set_fg};
    background-color: rgba(128, 128, 140, 0.12);
}}

button.neon-panel-switch-btn:active {{
    transform: scale(0.96);
}}

button.neon-panel-switch-btn.active {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    box-shadow: {set_card_shadow};
    color: {set_fg};
    font-weight: 700;
    border-radius: 999px;
}}

/* Transparent button overlays rendered above Cairo M3 Expressive sliding pill indicators */
button.neon-qs-seg-btn-flat,
button.neon-qs-seg-btn-flat:hover,
button.neon-qs-seg-btn-flat:active,
button.neon-qs-seg-btn-flat:focus,
button.neon-qs-seg-btn-flat:focus-visible {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    outline: none;
    border-radius: 999px;
    padding: 4px 2px;
    min-height: 24px;
    color: {set_muted};
    font-size: 10px;
    font-weight: 600;
    transition: color 140ms ease;
}}

button.neon-qs-seg-btn-flat:hover {{
    color: {set_fg};
}}

button.neon-qs-seg-btn-flat.active,
button.neon-qs-seg-btn-flat.active:hover {{
    color: {qs_active_fg};
    font-weight: 700;
}}

button.neon-panel-switch-btn-flat,
button.neon-panel-switch-btn-flat:hover,
button.neon-panel-switch-btn-flat:active,
button.neon-panel-switch-btn-flat:focus,
button.neon-panel-switch-btn-flat:focus-visible {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    outline: none;
    border-radius: 999px;
    padding: 4px 8px;
    min-height: 24px;
    color: {set_muted};
    font-size: 10.5px;
    font-weight: 600;
    transition: color 140ms ease;
}}

button.neon-panel-switch-btn-flat:hover {{
    color: {set_fg};
}}

button.neon-panel-switch-btn-flat.active,
button.neon-panel-switch-btn-flat.active:hover {{
    color: {set_fg};
    font-weight: 700;
}}

.neon-qs-swipe-clip {{
    background-color: transparent;
}}

/* ===================== FULLSCREEN POWER MENU (COHESIVE LIQUID GLASS DIALOG) ===================== */

.neon-power-menu-backdrop {{
    background-color: {pm_scrim_bg};
}}

.neon-power-menu-card {{
    background-color: {pm_card_bg};
    background-image: none;
    border: 1px solid {pm_card_border};
    border-radius: 26px;
    box-shadow: {pm_card_shadow};
    padding: 22px 26px 20px 26px;
    color: {fg_primary};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp},
                opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-power-menu-card.pm-closed {{
    opacity: 0;
    transform: translateY(14px) scale(0.95);
    transition: none;
}}

.neon-power-menu-card.pm-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-power-menu-card.pm-closing {{
    opacity: 0;
    transform: translateY(10px) scale(0.96);
    transition: transform {d_slow_fx}ms {m3_slow_fx},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-power-menu-card button {{
    outline: none;
}}

.neon-power-menu-card button:focus-visible {{
    outline: 2px solid alpha({accent}, 0.70);
    outline-offset: 2px;
}}

.neon-pm-header {{
    padding: 0 2px;
}}

.neon-pm-title {{
    font-size: 16px;
    font-weight: 700;
    letter-spacing: -0.2px;
    color: {fg_primary};
}}

.neon-pm-subtitle {{
    font-size: 12px;
    font-weight: 500;
    color: {fg_muted};
}}

button.neon-pm-close-btn {{
    background-image: none;
    background-color: {pm_well_bg};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    margin: 0;
    color: {fg_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-pm-close-btn:hover {{
    background-color: {pm_cancel_hover_bg};
    color: {fg_primary};
}}

button.neon-pm-close-btn:active {{
    transform: scale(0.92);
}}

button.neon-pm-action-btn {{
    background-image: none;
    background-color: {pm_tile_bg};
    border: 1px solid {pm_tile_border};
    box-shadow: none;
    border-radius: 18px;
    padding: 14px 10px 12px 10px;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp},
                opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-power-menu-card.pm-closed button.neon-pm-action-btn {{
    opacity: 0;
    transform: translateY(14px) scale(0.92);
    transition: none;
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp},
                opacity {d_def_fx}ms {m3_fast_fx},
                background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn.pm-btn-0 {{ transition-delay: 0ms; }}
.neon-power-menu-card.pm-open button.neon-pm-action-btn.pm-btn-1 {{ transition-delay: {d_pm_1}ms; }}
.neon-power-menu-card.pm-open button.neon-pm-action-btn.pm-btn-2 {{ transition-delay: {d_pm_2}ms; }}
.neon-power-menu-card.pm-open button.neon-pm-action-btn.pm-btn-3 {{ transition-delay: {d_pm_3}ms; }}
.neon-power-menu-card.pm-open button.neon-pm-action-btn.pm-btn-4 {{ transition-delay: {d_pm_4}ms; }}

.neon-power-menu-card.pm-open button.neon-pm-action-btn:hover {{
    background-color: {pm_tile_hover_bg};
    border-color: {pm_card_border};
    transform: translateY(-2px) scale(1.0);
    transition: transform {d_fast_sp}ms {m3_fast_sp},
                background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
    transition-delay: 0ms;
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover {{
    background-color: {pm_danger_hover_bg};
    border-color: alpha(#DC2626, 0.28);
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn:active {{
    transform: translateY(0px) scale(0.96);
    transition-delay: 0ms;
}}

.neon-pm-icon-well {{
    background-image: none;
    background-color: {pm_well_bg};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-pm-action-btn.danger .neon-pm-icon-well {{
    background-color: {pm_danger_well_bg};
    color: {pm_danger_fg};
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn:hover .neon-pm-icon-well {{
    background-color: {accent_mid};
    color: {qs_active_fg};
}}

.neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover .neon-pm-icon-well {{
    background-color: #DC2626;
    color: #FFFFFF;
}}

.neon-pm-action-lbl {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg_primary};
}}

.neon-pm-hint {{
    font-size: 11.5px;
    font-weight: 500;
    color: {fg_muted};
}}

/* Confirmation Page (Integrated inside the same Liquid Glass Card) */
.neon-pm-confirm-page {{
    padding: 10px 16px 6px 16px;
}}

.neon-pm-confirm-badge {{
    background-image: none;
    background-color: {qs_active_item_bg};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    color: {accent_mid};
}}

.neon-pm-confirm-badge.danger {{
    background-color: {pm_danger_well_bg};
    color: {pm_danger_fg};
}}

.neon-pm-confirm-title {{
    font-size: 18px;
    font-weight: 700;
    letter-spacing: -0.25px;
    color: {fg_primary};
}}

.neon-pm-confirm-sub {{
    font-size: 12.5px;
    font-weight: 450;
    color: {fg_muted};
}}

.neon-pm-confirm-actions {{
    margin-top: 8px;
}}

button.neon-pm-cancel-btn {{
    background-image: none;
    background-color: {pm_cancel_bg};
    border: 1px solid {pm_tile_border};
    box-shadow: none;
    border-radius: 999px;
    padding: 0 20px;
    font-size: 13px;
    font-weight: 600;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-pm-cancel-btn:hover {{
    background-color: {pm_cancel_hover_bg};
}}

button.neon-pm-cancel-btn:active {{
    transform: scale(0.96);
}}

button.neon-pm-confirm-btn {{
    background-image: none;
    background-color: {accent_mid};
    border: none;
    box-shadow: {qs_active_shadow};
    border-radius: 999px;
    padding: 0 20px;
    font-size: 13px;
    font-weight: 600;
    color: {qs_active_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-pm-confirm-btn:hover {{
    background-color: {accent_hover};
}}

button.neon-pm-confirm-btn.danger {{
    background-color: #DC2626;
    color: #FFFFFF;
    box-shadow: 0 2px 8px rgba(220, 38, 38, 0.28);
}}

button.neon-pm-confirm-btn.danger:hover {{
    background-color: #B91C1C;
}}

button.neon-pm-confirm-btn:active {{
    transform: scale(0.96);
}}

/* ===================== REFINED SCREENSHOT & SCREEN RECORD UI ===================== */

.neon-shot-bar-surface {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 18px;
}}

.neon-gnome-shot-bar {{
    background-color: {qs_panel_bg};
    background-image: {qs_panel_grad};
    border: 1px solid {qs_glass_border_strong};
    border-radius: 26px;
    padding: 12px 16px 11px 16px;
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.20);
    color: {fg_primary};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp}, opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-gnome-shot-bar.shot-closed {{
    opacity: 0;
    transform: translateY(32px) scale(0.92);
    transition: none;
}}

.neon-gnome-shot-bar.shot-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-gnome-shot-bar.shot-closing {{
    opacity: 0;
    transform: translateY(24px) scale(0.94);
    transition: transform {d_slow_fx}ms {m3_slow_fx}, opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-shot-mode-track {{
    background-color: {qs_inner_bg};
    border: 1px solid {qs_glass_border};
    border-radius: 999px;
    padding: 3px;
}}

button.neon-shot-mode-btn {{
    background-image: none;
    background-color: transparent;
    color: {fg_muted};
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 5px 12px;
    min-height: 26px;
    font-size: 12px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color 180ms {m3_fast_fx};
}}

button.neon-shot-mode-btn > box,
button.neon-shot-kind-btn > box {{
    transform: scale(1.0);
    transition: transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-shot-mode-btn:hover {{
    background-color: {qs_pill_hover};
    color: {fg_primary};
}}

button.neon-shot-mode-btn:active > box {{
    transform: scale(0.94);
}}

button.neon-shot-mode-btn.tab-pop > box,
button.neon-shot-kind-btn.tab-pop > box {{
    transform: scale(0.92);
    transition: none;
}}

/* Active tab pill background is rendered behind the button by the 60–120fps M3 Expressive Cairo spring */
button.neon-shot-mode-btn.active,
button.neon-shot-mode-btn.active:hover {{
    background-color: transparent;
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
    box-shadow: none;
}}

button.neon-shot-toggle-btn {{
    background-color: {qs_pill_bg};
    border: 1px solid {qs_glass_border};
    color: {fg_primary};
}}

button.neon-shot-toggle-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border_strong};
}}

button.neon-shot-toggle-btn.active,
button.neon-shot-toggle-btn.active:hover {{
    background-image: none;
    background-color: #EF4444;
    border-color: transparent;
    color: #FFFFFF;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.14);
}}

.neon-shot-sep {{
    background-color: {qs_glass_border};
    min-width: 1px;
    min-height: 18px;
    margin: 0 1px;
}}

/* True 1:1 30×30 Circular Close Button */
button.neon-shot-close-btn {{
    background-image: none;
    background-color: {qs_pill_bg};
    color: {fg_primary};
    border: 1px solid {qs_glass_border};
    box-shadow: none;
    border-radius: 999px;
    min-width: 30px;
    min-height: 30px;
    padding: 0;
    margin: 0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-shot-close-btn:hover {{
    background-color: rgba(239, 68, 68, 0.88);
    border-color: rgba(254, 202, 202, 0.42);
    color: #FFFFFF;
}}

button.neon-shot-close-btn:active {{
    transform: scale(0.92);
}}

.neon-shot-kind-track {{
    background-color: {qs_inner_bg};
    border: 1px solid {qs_glass_border};
    border-radius: 999px;
    padding: 3px;
}}

button.neon-shot-kind-btn {{
    background-image: none;
    background-color: transparent;
    color: {fg_muted};
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 6px 13px;
    min-height: 28px;
    font-size: 12px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-shot-kind-btn:hover {{
    color: {fg_primary};
}}

button.neon-shot-kind-btn:active > box {{
    transform: scale(0.94);
}}

button.neon-shot-kind-btn.active,
button.neon-shot-kind-btn.active:hover {{
    background-color: transparent;
    border-color: transparent;
    color: {fg_primary};
    box-shadow: none;
}}

button.neon-shot-kind-btn.active.record,
button.neon-shot-kind-btn.active.record:hover {{
    background-color: transparent;
    border-color: transparent;
    color: #FCA5A5;
}}

/* True 1:1 Concentric Circular Shutter / Record Button (52×52 outer ring + 42×42 inner disc) */
button.neon-shot-shutter {{
    background-image: none;
    background-color: transparent;
    border: 2px solid {shot_shutter_ring};
    border-radius: 999px;
    min-width: 52px;
    min-height: 52px;
    padding: 0;
    margin: 0;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.16);
    transition: border-color 220ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-shot-shutter.shutter-morph {{
    transform: scale(0.84);
    transition: none;
}}

button.neon-shot-shutter:hover {{
    border-color: {shot_shutter_ring_hover};
    transform: scale(1.04);
}}

button.neon-shot-shutter:active {{
    transform: scale(0.92);
}}

.neon-shot-shutter-disc {{
    background-image: linear-gradient(180deg, #FFFFFF 0%, #EDF2F8 100%);
    background-color: #FFFFFF;
    color: #0F172A;
    border: none;
    border-radius: 999px;
    min-width: 42px;
    min-height: 42px;
    padding: 0;
    margin: 0;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.90);
    transition: background-color 220ms {m3_fast_fx},
                color 220ms {m3_fast_fx};
}}

.neon-shot-hint {{
    opacity: 1;
    transform: translateY(0px);
    transition: opacity 220ms {m3_fast_fx},
                transform 240ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

.neon-shot-hint.hint-swap {{
    opacity: 0.22;
    transform: translateY(3px);
    transition: none;
}}

button.neon-shot-shutter.record {{
    border-color: rgba(254, 202, 202, 0.78);
    box-shadow: 0 2px 10px rgba(239, 68, 68, 0.28);
}}

button.neon-shot-shutter.record:hover {{
    border-color: #FECACA;
}}

button.neon-shot-shutter.record .neon-shot-shutter-disc {{
    background-image: linear-gradient(135deg, #f87171 0%, #ef4444 55%, #dc2626 100%);
    background-color: #EF4444;
    color: #FFFFFF;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.28);
}}

button.neon-shot-stop-btn {{
    background-image: linear-gradient(135deg, #f87171 0%, #dc2626 100%);
    background-color: #DC2626;
    color: #FFFFFF;
    border: 1px solid rgba(254, 202, 202, 0.36);
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.16);
    border-radius: 999px;
    padding: 6px 14px;
    min-height: 30px;
    font-size: 12px;
    font-weight: 700;
}}

button.neon-shot-stop-btn:hover {{
    background-color: #EF4444;
}}

/* ===================== MACOS RIGHT-CLICK CONTEXT MENU ===================== */

.neon-ctx-backdrop-scrim {{
    background-color: rgba(0, 0, 0, 0.005);
    background-image: none;
    border: none;
    box-shadow: none;
}}

.neon-ctx-wrapper {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 22px;
}}

.neon-ctx-menu {{
    background-color: {ctx_bg};
    border: 1px solid {ctx_border};
    border-radius: 10px;
    padding: 5px;
    box-shadow: {ctx_shadow};
    color: {fg_primary};
}}

button.neon-ctx-item {{
    background-image: none;
    background-color: transparent;
    color: {fg_primary};
    border: none;
    box-shadow: none;
    border-radius: 5px;
    padding: 2px 10px;
    min-height: 22px;
    font-size: 13px;
    font-weight: 450;
    transition: background-color 70ms ease-out,
                color 70ms ease-out;
}}

button.neon-ctx-item:active {{
    opacity: 0.92;
}}

button.neon-ctx-item:hover,
button.neon-ctx-item.focused {{
    background-color: {accent};
    color: #FFFFFF;
}}

button.neon-ctx-item.submenu-open {{
    background-color: {ctx_sub_open_bg};
}}

button.neon-ctx-item.submenu-open:hover,
button.neon-ctx-item.submenu-open.focused {{
    background-color: {accent};
    color: #FFFFFF;
}}

button.neon-ctx-item:hover .neon-ctx-shortcut,
button.neon-ctx-item.focused .neon-ctx-shortcut,
button.neon-ctx-item:hover .neon-ctx-chevron,
button.neon-ctx-item.focused .neon-ctx-chevron,
button.neon-ctx-item:hover .neon-ctx-check,
button.neon-ctx-item.focused .neon-ctx-check {{
    color: #FFFFFF;
}}

button.neon-ctx-item.disabled {{
    opacity: 0.40;
}}

button.neon-ctx-item.destructive {{
    color: {fg_primary};
}}

button.neon-ctx-item.destructive:hover,
button.neon-ctx-item.destructive.focused {{
    background-color: #EF4444;
    color: #FFFFFF;
}}

.neon-ctx-icon {{
    opacity: 0.96;
}}

.neon-ctx-check {{
    color: {fg_primary};
    opacity: 0.95;
}}

.neon-ctx-chevron {{
    color: {fg_primary};
    margin-left: 10px;
}}

.neon-ctx-shortcut {{
    color: {fg_muted};
    font-size: 12px;
    font-weight: 450;
    margin-left: 18px;
}}

.neon-ctx-header {{
    color: {fg_muted};
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.15px;
    padding: 3px 10px 2px 10px;
}}

.neon-ctx-sep {{
    background-color: {ctx_sep};
    min-height: 1px;
    margin: 4px 10px;
}}

.neon-ctx-tag-block {{
    padding: 2px 0 1px 0;
}}

.neon-ctx-tag-dots {{
    padding: 4px 10px 3px 10px;
}}

button.neon-ctx-tag-dot {{
    background-image: none;
    min-width: 13px;
    min-height: 13px;
    padding: 0;
    margin: 0;
    border-radius: 9999px;
    border: 1px solid rgba(0, 0, 0, 0.16);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.35);
    transition: transform 90ms ease-out, box-shadow 90ms ease-out;
}}

button.neon-ctx-tag-dot:hover {{
    transform: scale(1.18);
    box-shadow: 0 0 0 2px rgba(255, 255, 255, 0.72), 0 1px 3px rgba(0, 0, 0, 0.24);
}}

button.neon-ctx-tag-dot.active {{
    box-shadow: 0 0 0 2px {accent}, inset 0 0 0 1.5px rgba(255, 255, 255, 0.88);
}}

.neon-desktop-tag-dot {{
    border-radius: 9999px;
    min-width: 7px;
    min-height: 7px;
    border: 1px solid rgba(0, 0, 0, 0.25);
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.35);
}}

.tag-red    {{ background-color: #FF453A; }}
.tag-orange {{ background-color: #FF9F0A; }}
.tag-yellow {{ background-color: #FFD60A; }}
.tag-green  {{ background-color: #30D158; }}
.tag-blue   {{ background-color: #0A84FF; }}
.tag-purple {{ background-color: #BF5AF2; }}
.tag-gray   {{ background-color: #8E8E93; }}

/* ===================== MACOS MODAL DIALOGS (RENAME / NEW FOLDER / INFO) ===================== */

.neon-dialog-card {{
    background-color: {ctx_dialog_bg};
    border: 1px solid {ctx_border};
    border-radius: 16px;
    padding: 18px 20px;
    margin: 12px;
    box-shadow: {ctx_dialog_shadow};
    color: {fg_primary};
}}

.neon-dialog-title {{
    font-size: 15px;
    font-weight: 700;
    color: {fg_primary};
}}

.neon-dialog-sub {{
    font-size: 12px;
    color: {fg_muted};
}}

.neon-dialog-key {{
    font-size: 12px;
    font-weight: 600;
    color: {fg_muted};
}}

.neon-dialog-val {{
    font-size: 12.5px;
    color: {fg_primary};
}}

.neon-dialog-error {{
    font-size: 12px;
    font-weight: 600;
    color: #F87171;
}}

entry.neon-dialog-entry {{
    background-color: {ctx_input_bg};
    color: {fg_primary};
    border: 1px solid {ctx_border};
    border-radius: 9px;
    padding: 7px 11px;
    font-size: 13px;
    min-height: 32px;
}}

entry.neon-dialog-entry:focus-within {{
    border-color: {accent};
    box-shadow: 0 0 0 2px alpha({accent}, 0.28);
}}

button.neon-dialog-btn {{
    background-image: none;
    background-color: {ctx_input_bg};
    color: {fg_primary};
    border: 1px solid {ctx_border};
    border-radius: 9px;
    padding: 6px 15px;
    min-height: 30px;
    font-size: 13px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx}, transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-dialog-btn:hover {{
    background-color: {ctx_sub_open_bg};
    transform: scale(1.03);
}}

button.neon-dialog-btn:active {{
    transform: scale(0.94);
}}

button.neon-dialog-btn.primary {{
    background-color: {accent};
    color: #FFFFFF;
    border-color: transparent;
}}

button.neon-dialog-btn.destructive {{
    background-color: #EF4444;
    color: #FFFFFF;
    border-color: transparent;
}}

/* ===================== INTERACTIVE DESKTOP ICONS LAYER (M3 EXPRESSIVE) ===================== */

.neon-desktop-icons-layer {{
    background-color: transparent;
    padding: 46px 22px 92px 22px;
}}

button.neon-desktop-icon-tile {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 12px;
    padding: 8px 6px;
    min-width: 88px;
    min-height: 92px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-desktop-icon-tile:hover {{
    background-color: rgba(255, 255, 255, 0.14);
    border-color: rgba(255, 255, 255, 0.24);
    transform: translateY(-2px) scale(1.04);
}}

button.neon-desktop-icon-tile:active {{
    transform: translateY(0px) scale(0.93);
}}

button.neon-desktop-icon-tile.selected {{
    background-color: alpha({accent}, 0.30);
    border-color: alpha({accent}, 0.72);
}}

.neon-desktop-icon-label {{
    color: #FFFFFF;
    font-size: 12px;
    font-weight: 600;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.82), 0 0 2px rgba(0, 0, 0, 0.65);
}}

/* ===================== POLICYKIT AUTHENTICATION DIALOG (LIQUID GLASS + M3 EXPRESSIVE) ===================== */

.neon-polkit-backdrop {{
    background-color: rgba(6, 10, 20, 0.54);
    transition: background-color {d_def_fx}ms {m3_fast_fx};
}}

.neon-polkit-backdrop.pk-closing {{
    background-color: rgba(6, 10, 20, 0.0);
    transition: background-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-polkit-card {{
    background-color: {ctx_dialog_bg};
    border: 1px solid {ctx_border};
    border-radius: 24px;
    padding: 26px 26px 22px 26px;
    margin: 18px;
    box-shadow: 0 24px 64px rgba(0, 0, 0, 0.56), inset 0 1px 0 rgba(255, 255, 255, 0.20);
    color: {fg_primary};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp}, opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-polkit-card.pk-closed {{
    opacity: 0;
    transform: translateY(18px) scale(0.90);
    transition: none;
}}

.neon-polkit-card.pk-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: transform {d_def_sp}ms {m3_def_sp}, opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-polkit-card.pk-closing {{
    opacity: 0;
    transform: translateY(10px) scale(0.94);
    transition: transform {d_slow_fx}ms {m3_slow_fx}, opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-polkit-emblem {{
    background-color: alpha({accent}, 0.20);
    border: 1px solid alpha({accent}, 0.48);
    border-radius: 28px;
    color: {accent};
    box-shadow: 0 6px 20px alpha({accent}, 0.24);
    margin-bottom: 4px;
}}

.neon-polkit-title {{
    font-size: 17px;
    font-weight: 700;
    color: {fg_primary};
}}

.neon-polkit-message {{
    font-size: 13px;
    color: {fg_muted};
}}

.neon-polkit-user-pill {{
    background-color: {ctx_input_bg};
    border: 1px solid {ctx_border};
    border-radius: 999px;
    padding: 5px 14px;
    color: {fg_primary};
}}

.neon-polkit-user-label {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg_primary};
}}

.neon-polkit-dropdown > button {{
    background-image: none;
    background-color: {ctx_input_bg};
    color: {fg_primary};
    border: 1px solid {ctx_border};
    border-radius: 12px;
    padding: 7px 12px;
}}

entry.neon-polkit-entry {{
    background-color: {ctx_input_bg};
    color: {fg_primary};
    border: 1px solid {ctx_border};
    border-radius: 12px;
    padding: 6px 12px;
    min-height: 38px;
    font-size: 14px;
    transition: border-color {d_fast_fx}ms {m3_fast_fx};
}}

entry.neon-polkit-entry:focus-within {{
    border-color: {accent};
    box-shadow: 0 0 0 2px alpha({accent}, 0.32);
}}

.neon-polkit-status {{
    padding: 2px 4px;
}}

.neon-polkit-status-label {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg_muted};
}}

.neon-polkit-error {{
    background-color: rgba(239, 68, 68, 0.16);
    border: 1px solid rgba(248, 113, 113, 0.45);
    border-radius: 11px;
    padding: 8px 12px;
    color: #FCA5A5;
}}

.neon-polkit-error-label {{
    font-size: 12.5px;
    font-weight: 600;
    color: #FCA5A5;
}}

.neon-polkit-expander {{
    font-size: 12px;
    color: {fg_muted};
}}

.neon-polkit-details-box {{
    background-color: {ctx_input_bg};
    border: 1px solid {ctx_border};
    border-radius: 10px;
    padding: 8px 10px;
    margin-top: 6px;
}}

.neon-polkit-detail-key {{
    font-size: 11.5px;
    font-weight: 700;
    color: {fg_muted};
}}

.neon-polkit-detail-val {{
    font-size: 11.5px;
    color: {fg_primary};
}}

button.neon-polkit-btn {{
    background-image: none;
    background-color: {ctx_input_bg};
    color: {fg_primary};
    border: 1px solid {ctx_border};
    border-radius: 12px;
    padding: 9px 16px;
    min-height: 36px;
    font-size: 13.5px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-polkit-btn:hover {{
    background-color: {ctx_sub_open_bg};
    transform: scale(1.02);
}}

button.neon-polkit-btn:active {{
    transform: scale(0.95);
}}

button.neon-polkit-btn.primary {{
    background-color: {accent};
    color: #FFFFFF;
    border-color: transparent;
    box-shadow: 0 6px 18px alpha({accent}, 0.34);
}}

button.neon-polkit-btn.primary:hover {{
    background-color: alpha({accent}, 0.88);
}}

button.neon-polkit-btn.primary:disabled {{
    opacity: 0.45;
    box-shadow: none;
}}

/* ===================== DEDICATED NOTIFICATION CENTER (SOLID SETTINGS UI, NO BLUR / GLASS) ===================== */

.neon-nc-panel-card {{
    background-color: {qs_frosted_panel_bg};
    background-image: none;
    border: 1px solid {set_panel_border};
    border-radius: 24px;
    padding: 12px;
    box-shadow: {qs_frosted_rim};
    color: {set_fg};
    text-shadow: none;
}}

.neon-nc-panel-card button,
.neon-nc-panel-card button:hover,
.neon-nc-panel-card button:active,
.neon-nc-panel-card button:focus,
.neon-nc-panel-card button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.neon-nc-header {{
    padding: 0 2px;
}}

.neon-nc-weekday {{
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.8px;
    color: {set_muted};
}}

.neon-nc-date-title {{
    font-size: 16px;
    font-weight: 700;
    letter-spacing: -0.2px;
    color: {set_fg};
}}

button.neon-nc-dnd-btn {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    box-shadow: none;
    border-radius: 999px;
    padding: 0 8px;
    min-width: 82px;
    min-height: 28px;
    color: {set_fg};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-nc-dnd-btn:hover {{
    background-image: none;
    background-color: {set_well_hover_bg};
    border-color: {set_card_border};
}}

button.neon-nc-dnd-btn:active {{
    transform: scale(0.96);
}}

button.neon-nc-dnd-btn.active {{
    background-color: {accent_mid};
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
    box-shadow: {qs_active_shadow};
}}

button.neon-nc-dnd-btn.active:hover {{
    background-color: {accent_hover};
    background-image: none;
}}

.neon-nc-dnd-lbl {{
    font-size: 11px;
    font-weight: 600;
}}

.neon-nc-section-head {{
    padding: 0 2px;
    min-height: 28px;
}}

.neon-nc-section-title {{
    font-size: 13px;
    font-weight: 700;
    color: {set_fg};
}}

.neon-nc-count-pill {{
    background-color: {accent_mid};
    background-image: none;
    border: none;
    border-radius: 999px;
    min-width: 18px;
    min-height: 18px;
    padding: 0 6px;
    font-size: 11px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: #FFFFFF;
}}

button.neon-nc-clear-btn {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    box-shadow: none;
    border-radius: 999px;
    padding: 0 10px;
    min-height: 26px;
    color: {set_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-nc-clear-btn:hover {{
    background-image: none;
    background-color: {set_well_hover_bg};
    color: {set_fg};
}}

button.neon-nc-clear-btn:active {{
    transform: scale(0.96);
}}

.neon-nc-clear-lbl {{
    font-size: 11px;
    font-weight: 600;
}}

/* Solid Settings-style Mini Calendar (Fixed 7×6 Grid) */
.neon-nc-calendar-card {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 18px;
    padding: 9px 8px 8px 8px;
    box-shadow: {set_card_shadow};
}}

.neon-nc-cal-header {{
    padding: 0 2px;
}}

button.neon-nc-cal-nav-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    margin: 0;
    color: {fg_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-nc-cal-nav-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border};
    color: {fg_primary};
}}

button.neon-nc-cal-nav-btn:active {{
    transform: scale(0.92);
}}

button.neon-nc-cal-month-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 2px 12px;
    min-height: 26px;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-nc-cal-month-btn:hover {{
    background-color: {qs_pill_hover};
    border-color: {qs_glass_border};
}}

.neon-nc-cal-month-lbl {{
    font-size: 13px;
    font-weight: 700;
    letter-spacing: -0.1px;
    color: {fg_primary};
    font-feature-settings: "tnum";
}}

.neon-nc-cal-weekdays {{
    padding: 0 2px;
}}

.neon-nc-cal-day-name {{
    color: {fg_muted};
    font-size: 11px;
    font-weight: 600;
}}

.neon-nc-cal-grid {{
    padding: 0 2px;
}}

/* True 1:1 30×30 circular calendar day button with constant 1px border (zero click jitter) */
button.neon-nc-cal-day {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    min-width: 30px;
    min-height: 30px;
    padding: 0;
    margin: 0;
    color: {fg_primary};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-nc-cal-day:hover {{
    background-color: {qs_pill_hover};
}}

button.neon-nc-cal-day:active {{
    transform: scale(0.92);
}}

button.neon-nc-cal-day.other-month {{
    color: {fg_muted};
    opacity: 0.42;
}}

button.neon-nc-cal-day.today {{
    background-color: {qs_active_item_bg};
    border-color: alpha({accent}, 0.65);
    color: {fg_primary};
}}

button.neon-nc-cal-day.today .neon-nc-cal-day-lbl {{
    font-weight: 700;
}}

button.neon-nc-cal-day.selected,
button.neon-nc-cal-day.selected:hover {{
    background-color: {accent_mid};
    background-image: none;
    border-color: transparent;
    color: {qs_active_fg};
    opacity: 1;
    box-shadow: {qs_active_shadow};
}}

button.neon-nc-cal-day.selected .neon-nc-cal-day-lbl {{
    font-weight: 700;
}}

.neon-nc-cal-day-lbl {{
    font-size: 12px;
    font-weight: 500;
    font-feature-settings: "tnum";
}}

.neon-nc-list {{
    padding-right: 4px;
}}

.neon-nc-scroller {{
    background-color: transparent;
}}

.neon-nc-scroller scrollbar {{
    background-color: transparent;
    border: none;
}}

.neon-nc-scroller scrollbar slider {{
    background-color: {qs_pill_hover};
    border-radius: 999px;
    min-width: 4px;
    min-height: 28px;
    margin: 2px;
}}

.neon-nc-scroller scrollbar slider:hover {{
    background-color: {fg_muted};
}}

.neon-nc-item {{
    background-color: {set_card_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 16px;
    padding: 10px 11px;
    box-shadow: {set_card_shadow};
    opacity: 1;
    transform: translateX(0px) scale(1.0);
    transition: border-color {d_fast_fx}ms {m3_fast_fx},
                background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_slow_fx}ms {m3_slow_fx},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-nc-item:hover {{
    background-color: {set_well_bg};
    border-color: {set_card_border};
}}

.neon-nc-item.critical {{
    background-image: none;
    background-color: {notif_crit_bg};
    border-color: {notif_crit_border};
}}

.neon-nc-item.nc-item-exit {{
    opacity: 0;
    transform: translateX(28px) scale(0.95);
}}

.neon-nc-item.nc-item-exit-left {{
    opacity: 0;
    transform: translateX(-28px) scale(0.95);
}}

.neon-nc-empty {{
    padding: 18px 10px;
}}

.neon-nc-empty-badge {{
    background-color: {set_well_bg};
    background-image: none;
    border: 1px solid {set_card_border};
    border-radius: 999px;
    box-shadow: none;
    color: {set_muted};
    margin-bottom: 4px;
}}

.neon-nc-empty-title {{
    font-size: 13px;
    font-weight: 600;
    color: {set_fg};
}}

.neon-nc-empty-sub {{
    font-size: 12px;
    color: {set_muted};
}}

/* ===================== DYNAMIC ISLAND (AUTHENTIC APPLE iOS OLED + M3 EXPRESSIVE) ===================== */

.neon-island-canvas {{
    background-color: transparent;
    padding: 0;
    margin: 0;
}}

.neon-island-shell {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 18px;
    padding: 0;
    margin: 0;
    color: #FFFFFF;
}}

.neon-island-shell.expanded {{
    border-radius: 36px;
}}

.neon-island-shell.notch-flush {{
    border-radius: 0 0 18px 18px;
}}

.neon-island-shell.notch-flush.expanded {{
    border-radius: 0 0 28px 28px;
}}

.neon-island-clip,
.neon-island-clip > viewport,
.neon-island-stack {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
}}

button.neon-island-pill-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    padding: 0 12px;
    min-height: 0;
    color: #FFFFFF;
}}

.neon-ios-pill-title {{
    font-size: 15px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-ios-charge-pct {{
    font-size: 15px;
    font-weight: 600;
    color: #30D158;
    font-feature-settings: "tnum";
}}

.neon-panel-keylock-pill {{
    background-color: rgba(255, 255, 255, 0.14);
    border: 1px solid rgba(255, 255, 255, 0.20);
    border-radius: 999px;
    padding: 1px 8px;
    margin-right: 6px;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: rgba(255, 255, 255, 0.94);
    font-feature-settings: "tnum";
}}

.neon-top-panel.bar-on-light:not(.drawer-open):not(.ui-android) .neon-panel-keylock-pill {{
    background-color: rgba(15, 23, 42, 0.08);
    border-color: rgba(15, 23, 42, 0.16);
    color: #0B1220;
}}

.neon-ios-silent-lbl {{
    font-size: 15px;
    font-weight: 500;
    color: #FF453A;
}}

.neon-ios-silent-lbl.muted-off {{
    color: #AEAEB2;
}}

.neon-ios-keylock-state {{
    font-size: 13px;
    font-weight: 700;
    color: #30D158;
    font-feature-settings: "tnum";
}}

.neon-ios-keylock-state.off {{
    color: #AEAEB2;
}}

.neon-island-idle-dot {{
    background-color: #8E8E93;
    border-radius: 9999px;
    min-width: 6px;
    min-height: 6px;
}}

.neon-island-idle-dot.unread {{
    background-color: {accent};
    box-shadow: none;
}}

.neon-island-idle-clock {{
    font-size: 13px;
    font-weight: 600;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-unread-badge {{
    background-color: rgba(255, 255, 255, 0.14);
    border: none;
    box-shadow: none;
    border-radius: 9999px;
    min-width: 17px;
    min-height: 17px;
    padding: 0 5px;
    font-size: 11px;
    font-weight: 600;
    color: rgba(255, 255, 255, 0.90);
    font-feature-settings: "tnum";
}}

.neon-island-rec-dot {{
    background-color: #FF3B30;
    border-radius: 4px;
    min-width: 8px;
    min-height: 8px;
    box-shadow: 0 0 8px rgba(255, 59, 48, 0.85);
}}

.neon-island-rec-time {{
    font-size: 13px;
    font-weight: 600;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-rec-tag {{
    background-color: rgba(255, 59, 48, 0.24);
    border: 1px solid rgba(255, 69, 58, 0.55);
    border-radius: 10px;
    padding: 0 6px;
    font-size: 10px;
    font-weight: 700;
    color: #FF6961;
}}

.neon-island-mini-art {{
    border-radius: 6px;
    background-color: #1C1C1E;
    border: none;
}}

.neon-island-media-pill-title {{
    font-size: 13px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-island-page {{
    padding: 14px 16px;
}}

/* Authentic Apple iOS Expanded Now Playing Card */
.neon-island-media-card {{
    padding: 20px 22px 16px 22px;
}}

.neon-island-clip-card {{
    padding: 14px 14px 12px 16px;
}}

.neon-island-title-lbl {{
    font-size: 14px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-island-media-title {{
    font-size: 16px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-island-media-artist {{
    font-size: 14px;
    font-weight: 400;
    color: #AEAEB2;
}}

.neon-island-media-time {{
    font-size: 12px;
    font-weight: 500;
    color: #AEAEB2;
    font-feature-settings: "tnum";
}}

.neon-island-sub-lbl {{
    font-size: 12px;
    color: #AEAEB2;
}}

.neon-island-time-tag {{
    font-size: 11px;
    color: #8E8E93;
}}

.neon-island-hero-time {{
    font-size: 21px;
    font-weight: 700;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-status-chip {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 4px 10px;
    font-size: 12px;
    font-weight: 600;
    color: #FFFFFF;
}}

button.neon-ios-frameless-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    padding: 0;
    margin: 0;
    color: #FFFFFF;
    transition: opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-ios-frameless-btn:hover {{
    background-color: transparent;
    opacity: 0.86;
}}

button.neon-ios-transport-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 14px;
    padding: 0;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-ios-transport-btn:hover {{
    background-color: rgba(255, 255, 255, 0.10);
    transform: scale(1.06);
}}

button.neon-ios-transport-btn:active {{
    background-color: rgba(255, 255, 255, 0.16);
    transform: scale(0.88);
}}

/* Authentic Apple iOS Notification / Call Pill */
.neon-ios-notif-page {{
    padding: 15px 16px;
}}

.neon-ios-notif-avatar {{
    border-radius: 22px;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
}}

.neon-ios-notif-eyebrow {{
    font-size: 12px;
    font-weight: 400;
    color: #AEAEB2;
}}

.neon-ios-notif-title {{
    font-size: 15px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-ios-notif-body {{
    font-size: 12px;
    font-weight: 400;
    color: #AEAEB2;
}}

button.neon-ios-circle-red {{
    background-image: none;
    background-color: #FF3B30;
    border: none;
    box-shadow: none;
    border-radius: 19px;
    min-width: 38px;
    min-height: 38px;
    padding: 0;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-ios-circle-red:hover {{
    background-color: #FF453A;
    transform: scale(1.06);
}}

button.neon-ios-circle-red:active {{
    transform: scale(0.92);
}}

button.neon-ios-circle-green {{
    background-image: none;
    background-color: #34C759;
    border: none;
    box-shadow: none;
    border-radius: 19px;
    min-width: 38px;
    min-height: 38px;
    padding: 0;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-ios-circle-green:hover {{
    background-color: #30D158;
    transform: scale(1.06);
}}

button.neon-ios-circle-green:active {{
    transform: scale(0.92);
}}

button.neon-island-close-btn {{
    background-image: none;
    background-color: #1C1C1E;
    border: none;
    box-shadow: none;
    border-radius: 12px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    color: #AEAEB2;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-island-close-btn:hover {{
    background-color: #2C2C2E;
    color: #FFFFFF;
    transform: scale(1.06);
}}

button.neon-island-icon-pill {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    box-shadow: none;
    border-radius: 15px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    color: #E5E5EA;
    transition: background-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-island-icon-pill:hover {{
    background-color: #2C2C2E;
    color: #FFFFFF;
}}

button.neon-island-icon-pill.active {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.16);
    color: #FFFFFF;
}}

button.neon-island-notif-body-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 12px;
    padding: 4px 6px;
    margin: 0 -6px;
    color: #FFFFFF;
}}

button.neon-island-notif-body-btn:hover {{
    background-color: #1C1C1E;
}}

.neon-island-rec-emblem {{
    background-color: rgba(255, 59, 48, 0.20);
    border: 1px solid rgba(255, 69, 58, 0.45);
    border-radius: 18px;
}}

button.neon-island-stop-btn {{
    background-image: none;
    background-color: #FF3B30;
    border: none;
    box-shadow: none;
    border-radius: 16px;
    padding: 6px 15px;
    color: #FFFFFF;
    font-size: 13px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-island-stop-btn:hover {{
    background-color: #FF453A;
    transform: scale(1.04);
}}

.neon-island-art {{
    background-color: #1C1C1E;
    border: none;
    border-radius: 14px;
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.45);
}}

.neon-island-art-fallback {{
    color: #FFFFFF;
}}

button.neon-island-action-pill {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    box-shadow: none;
    border-radius: 14px;
    padding: 5px 11px;
    min-height: 30px;
    color: #FFFFFF;
    font-size: 12px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-island-action-pill:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.16);
}}

button.neon-island-action-pill.active {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.22);
    color: #FFFFFF;
}}

.neon-island-mini-strip,
button.neon-island-mini-strip-btn {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    border-radius: 12px;
    padding: 6px 10px;
    color: #FFFFFF;
}}

button.neon-island-mini-strip-btn:hover {{
    background-color: #2C2C2E;
}}

/* ---- Scrollable Clipboard Inside Dynamic Island ---- */
.neon-island-clip-emblem {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 10px;
    color: #FFFFFF;
}}

.neon-island-count-chip {{
    background-color: #2C2C2E;
    border-radius: 9px;
    padding: 1px 7px;
    font-size: 11px;
    font-weight: 600;
    color: #E5E5EA;
    font-feature-settings: "tnum";
}}

.neon-island-kbd-chip {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 7px;
    padding: 2px 6px;
    font-size: 10px;
    font-weight: 600;
    color: #8E8E93;
}}

button.neon-island-clear-btn {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    box-shadow: none;
    border-radius: 10px;
    padding: 2px 9px;
    min-height: 24px;
    font-size: 11px;
    font-weight: 600;
    color: #AEAEB2;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-island-clear-btn:hover {{
    background-color: rgba(255, 59, 48, 0.24);
    border-color: rgba(255, 69, 58, 0.45);
    color: #FF6961;
}}

.neon-island-clip-scroller,
.neon-island-clip-scroller > viewport {{
    background-color: transparent;
    background-image: none;
    border: none;
}}

.neon-island-clip-scroller scrollbar {{
    background-color: transparent;
    border: none;
    padding: 2px;
}}

.neon-island-clip-scroller scrollbar slider {{
    background-color: #3A3A3C;
    border-radius: 5px;
    min-width: 5px;
    min-height: 28px;
}}

.neon-island-clip-scroller scrollbar slider:hover {{
    background-color: #636366;
}}

.neon-island-clip-list {{
    padding-right: 4px;
    padding-bottom: 4px;
}}

.neon-island-clip-row {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    border-radius: 14px;
    padding: 7px 8px 7px 10px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-island-clip-row:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.12);
}}

.neon-island-clip-row.selected {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.22);
}}

.neon-island-clip-row.pinned {{
    border-color: alpha({accent}, 0.42);
}}

.neon-island-clip-row.copied {{
    background-color: rgba(48, 209, 88, 0.18);
    border-color: rgba(48, 209, 88, 0.65);
}}

button.neon-island-clip-body-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    padding: 0;
    color: #FFFFFF;
}}

.neon-island-clip-preview {{
    font-size: 13px;
    font-weight: 500;
    color: #FFFFFF;
}}

.neon-island-clip-meta {{
    font-size: 11px;
    font-weight: 500;
    color: #AEAEB2;
}}

.neon-island-clip-pin-tag {{
    background-color: alpha({accent}, 0.22);
    border-radius: 6px;
    padding: 0 5px;
    font-size: 10px;
    font-weight: 700;
    color: {accent};
}}

.neon-island-clip-copied-tag {{
    background-color: rgba(48, 209, 88, 0.24);
    border-radius: 6px;
    padding: 0 6px;
    font-size: 10px;
    font-weight: 700;
    color: #30D158;
}}

button.neon-island-clip-pin-btn,
button.neon-island-clip-del-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 10px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    color: #8E8E93;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-island-clip-pin-btn:hover {{
    background-color: #2C2C2E;
    color: #FFFFFF;
    transform: scale(1.06);
}}

button.neon-island-clip-pin-btn.pinned {{
    background-color: alpha({accent}, 0.22);
    color: {accent};
}}

button.neon-island-clip-del-btn:hover {{
    background-color: rgba(255, 59, 48, 0.24);
    color: #FF6961;
    transform: scale(1.06);
}}

.neon-island-clip-empty {{
    padding: 34px 16px;
}}

.neon-island-empty-icon {{
    color: #636366;
    margin-bottom: 4px;
}}

/* ---- Pure OLED Black Floating Bottom Switcher Pill & 12-Module Suite ---- */

.neon-notch-dock-pill {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 0;
}}

.neon-notch-dock-sep {{
    background-color: rgba(255, 255, 255, 0.28);
    min-width: 1px;
    min-height: 16px;
    margin: 0 4px;
}}

button.neon-notch-dock-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 34px;
    min-height: 30px;
    padding: 0;
    color: #E2E8F0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-notch-dock-btn:hover {{
    background-color: rgba(255, 255, 255, 0.16);
    color: #FFFFFF;
}}

button.neon-notch-dock-btn:active {{
    transform: scale(0.90);
}}

button.neon-notch-dock-btn.active {{
    background-color: rgba(255, 255, 255, 0.22);
    color: #FFFFFF;
}}

.neon-island-page-pad {{
    padding: 16px 20px 16px 20px;
}}

.neon-island-vsep {{
    background-color: rgba(255, 255, 255, 0.10);
    min-width: 1px;
    margin: 4px 0;
}}

.neon-island-hero-clock {{
    font-size: 28px;
    font-weight: 700;
    letter-spacing: -0.5px;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-eyebrow {{
    font-size: 11px;
    font-weight: 600;
    color: #AEAEB2;
}}

.neon-island-muted-xs {{
    font-size: 11px;
    font-weight: 500;
    color: #AEAEB2;
}}

.neon-island-hud-name {{
    font-size: 12px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-island-hud-pct {{
    font-size: 12px;
    font-weight: 600;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-timer-pill {{
    font-size: 14px;
    font-weight: 700;
    color: #FF9F0A;
    font-feature-settings: "tnum";
}}

.neon-island-timer-hero {{
    font-size: 32px;
    font-weight: 700;
    color: #FF9F0A;
    letter-spacing: -0.5px;
    font-feature-settings: "tnum";
}}

.neon-island-timer-hero.break {{
    color: #30D158;
}}

button.neon-island-mode-chip {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    border-radius: 12px;
    padding: 3px 11px;
    min-height: 24px;
    font-size: 12px;
    font-weight: 600;
    color: #AEAEB2;
}}

button.neon-island-mode-chip.focus-active {{
    background-color: rgba(255, 159, 10, 0.22);
    border-color: rgba(255, 159, 10, 0.55);
    color: #FF9F0A;
}}

button.neon-island-mode-chip.break-active {{
    background-color: rgba(48, 209, 88, 0.20);
    border-color: rgba(48, 209, 88, 0.55);
    color: #30D158;
}}

button.neon-island-timer-start {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.12);
    box-shadow: none;
    border-radius: 14px;
    padding: 5px 15px;
    min-height: 30px;
    font-size: 13px;
    font-weight: 600;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-island-timer-start:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.22);
}}

entry.neon-island-search,
searchbar.neon-island-search,
searchentry.neon-island-search {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 10px;
    padding: 3px 9px;
    min-height: 26px;
    font-size: 12px;
    color: #FFFFFF;
    box-shadow: none;
}}

entry.neon-island-search:focus,
searchentry.neon-island-search:focus {{
    border-color: alpha({accent}, 0.72);
    background-color: #2C2C2E;
}}

button.neon-island-filter-pill {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 9px;
    padding: 2px 9px;
    min-height: 24px;
    font-size: 11px;
    font-weight: 600;
    color: #8E8E93;
}}

button.neon-island-filter-pill:hover {{
    background-color: #1C1C1E;
    color: #FFFFFF;
}}

button.neon-island-filter-pill.active {{
    background-color: #2C2C2E;
    color: #FFFFFF;
}}

.neon-island-hscroller,
.neon-island-hscroller > viewport {{
    background-color: transparent;
    border: none;
}}

.neon-island-clip-cards,
.neon-island-shelf-strip {{
    padding-bottom: 8px;
}}

.neon-island-hscroller scrollbar {{
    background-color: transparent;
    border: none;
    box-shadow: none;
    margin-top: 2px;
}}

.neon-island-hscroller scrollbar trough {{
    background-color: transparent;
    border: none;
    min-height: 4px;
}}

.neon-island-hscroller scrollbar slider {{
    background-color: rgba(255, 255, 255, 0.24);
    border: none;
    border-radius: 4px;
    min-height: 4px;
    min-width: 28px;
}}

.neon-island-hscroller scrollbar slider:hover {{
    background-color: rgba(255, 255, 255, 0.42);
}}

.neon-notch-clip-card {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    border-radius: 14px;
    padding: 10px 10px 7px 10px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-notch-clip-card:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.14);
}}

.neon-notch-clip-card.pinned {{
    border-color: alpha({accent}, 0.52);
}}

.neon-notch-clip-card.copied {{
    background-color: rgba(48, 209, 88, 0.18);
    border-color: rgba(48, 209, 88, 0.65);
}}

.neon-notch-clip-code {{
    font-family: "JetBrains Mono", "Fira Code", monospace;
    font-size: 11px;
    color: #64D2FF;
}}

.neon-notch-type-tag {{
    background-color: #2C2C2E;
    border-radius: 6px;
    padding: 1px 5px;
    font-size: 10px;
    font-weight: 600;
    color: #AEAEB2;
}}

button.neon-notch-file-tile {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    border-radius: 13px;
    padding: 6px;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-notch-file-tile:hover {{
    background-color: #2C2C2E;
}}

button.neon-notch-file-tile.selected {{
    background-color: alpha({accent}, 0.22);
    border-color: alpha({accent}, 0.72);
}}

.neon-notch-file-thumb {{
    border-radius: 8px;
    border: 1px solid rgba(255, 255, 255, 0.12);
}}

.neon-notch-file-icon {{
    color: #64D2FF;
}}

.neon-notch-file-name {{
    font-size: 11px;
    font-weight: 600;
    color: #FFFFFF;
}}

button.neon-island-mini-btn {{
    background-image: none;
    background-color: #2C2C2E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    box-shadow: none;
    border-radius: 8px;
    padding: 2px 8px;
    min-height: 22px;
    font-size: 11px;
    font-weight: 600;
    color: #FFFFFF;
}}

button.neon-island-mini-btn:hover {{
    background-color: #3A3A3C;
}}

button.neon-notch-note-item {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 10px;
    padding: 6px 8px;
    color: #FFFFFF;
}}

button.neon-notch-note-item:hover {{
    background-color: #1C1C1E;
}}

button.neon-notch-note-item.active {{
    background-color: rgba(255, 214, 10, 0.16);
    border-color: rgba(255, 214, 10, 0.42);
}}

scrolledwindow.neon-notch-note-scroll {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 13px;
    padding: 6px 8px;
}}

textview.neon-island-note-editor,
textview.neon-island-note-editor > text {{
    background-color: transparent;
    color: #FFFFFF;
    font-size: 13px;
    caret-color: #FFD60A;
}}

button.neon-notch-cal-day {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    border-radius: 12px;
    padding: 5px 4px;
    color: #FFFFFF;
}}

button.neon-notch-cal-day:hover {{
    background-color: #2C2C2E;
}}

button.neon-notch-cal-day.today {{
    background-color: rgba(255, 59, 48, 0.24);
    border-color: rgba(255, 69, 58, 0.65);
}}

button.neon-notch-cal-day.selected {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.35);
}}

.neon-notch-cal-num {{
    font-size: 14px;
    font-weight: 700;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-notch-cal-dot {{
    background-color: #FF453A;
    border-radius: 3px;
    min-width: 5px;
    min-height: 5px;
}}

.neon-notch-cal-event {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    border-radius: 11px;
    padding: 6px 10px;
}}

.neon-notch-cal-bar {{
    background-color: #FF453A;
    border-radius: 2px;
    min-width: 3px;
    min-height: 22px;
}}

button.neon-notch-tool-tile {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.06);
    box-shadow: none;
    border-radius: 14px;
    padding: 12px 8px;
    color: #FFFFFF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-notch-tool-tile:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.16);
}}

.neon-island-calc-input-box {{
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 14px;
    padding: 8px 14px;
}}

.neon-island-calc-input-box:focus-within {{
    border-color: alpha({accent}, 0.58);
}}

entry.neon-island-calc-entry {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    padding: 0;
    min-height: 28px;
    font-family: "JetBrains Mono", "Fira Code", monospace;
    font-size: 16px;
    font-weight: 500;
    color: #FFFFFF;
    caret-color: {accent};
}}

entry.neon-island-calc-entry text placeholder {{
    color: rgba(255, 255, 255, 0.22);
}}

button.neon-island-calc-ans-box {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.08);
    box-shadow: none;
    border-radius: 14px;
    padding: 8px 14px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-island-calc-ans-box:hover {{
    background-color: #2C2C2E;
    border-color: rgba(255, 255, 255, 0.16);
}}

.neon-island-calc-eq {{
    font-family: "JetBrains Mono", "Fira Code", monospace;
    font-size: 20px;
    font-weight: 700;
    color: #8E8E93;
}}

.neon-island-calc-hero {{
    font-family: "JetBrains Mono", "Fira Code", monospace;
    font-size: 24px;
    font-weight: 700;
    color: #30D158;
    font-feature-settings: "tnum";
}}

.neon-island-calc-hero.empty {{
    color: #48484A;
}}

.neon-island-stat-val {{
    font-size: 20px;
    font-weight: 700;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

.neon-island-stat-track {{
    background-color: #3A3A3C;
    border-radius: 4px;
    min-height: 6px;
}}

.neon-island-stat-fill {{
    background-color: #0A84FF;
    border-radius: 4px;
    min-height: 6px;
}}

.neon-notch-bt-dot {{
    background-color: #30D158;
    border-radius: 4px;
    min-width: 7px;
    min-height: 7px;
}}

.neon-island-awake-hero {{
    font-size: 36px;
    font-weight: 700;
    letter-spacing: -1px;
    color: #FFFFFF;
    font-feature-settings: "tnum";
}}

button.neon-island-awake-btn {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.12);
    box-shadow: none;
    border-radius: 16px;
    padding: 8px 20px;
    font-size: 13px;
    font-weight: 600;
    color: #FFFFFF;
}}

button.neon-island-awake-btn.active {{
    background-color: #FF9F0A;
    border-color: transparent;
    color: #000000;
}}

scale.neon-island-slider {{
    padding: 8px 0;
    margin: 0;
}}

scale.neon-island-slider > trough {{
    background-image: none;
    background-color: #3A3A3C;
    border: none;
    box-shadow: none;
    outline: none;
    border-radius: 999px;
    min-height: 6px;
}}

scale.neon-island-slider > trough > highlight {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    box-shadow: none;
    margin: 0;
    border-radius: 999px;
}}

scale.neon-island-slider > trough > slider,
scale.neon-island-slider > trough > slider:hover,
scale.neon-island-slider > trough > slider:active {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    outline: none;
    border-radius: 999px;
    min-width: 16px;
    min-height: 16px;
    margin: -5px 0;
    padding: 0;
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.52);
}}

.neon-island-store-pad {{
    padding: 14px 20px 14px 20px;
}}

.neon-notch-docked-pill {{
    background-color: rgba(16, 185, 129, 0.12);
    border: 1px solid rgba(52, 211, 153, 0.34);
    border-radius: 999px;
    padding: 2px 10px;
    min-height: 22px;
}}

.neon-notch-docked-dot {{
    background-color: #34D399;
    border-radius: 999px;
    min-width: 7px;
    min-height: 7px;
    box-shadow: 0 0 6px rgba(52, 211, 153, 0.72);
}}

.neon-notch-docked-lbl {{
    font-size: 11px;
    font-weight: 600;
    color: #6EE7B7;
    font-feature-settings: "tnum";
}}

.neon-notch-style-lbl {{
    font-size: 11.5px;
    font-weight: 600;
    color: #CBD5E1;
}}

.neon-notch-store-divider {{
    background-color: rgba(255, 255, 255, 0.08);
    min-height: 1px;
    margin: 2px 0;
}}

flowbox.neon-notch-store-grid,
flowbox.neon-notch-store-grid > flowboxchild {{
    padding: 0;
    margin: 0;
    background: transparent;
    border: none;
    outline: none;
}}

.neon-notch-style-seg {{
    background-color: rgba(0, 0, 0, 0.58);
    border: 1px solid rgba(255, 255, 255, 0.20);
    border-radius: 999px;
    padding: 2px;
}}

.neon-notch-style-seg button.neon-island-filter-pill {{
    border-radius: 999px;
    padding: 2px 11px;
    min-height: 24px;
    color: #CBD5E1;
    border: 1px solid transparent;
    font-weight: 500;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-notch-style-seg button.neon-island-filter-pill:hover {{
    background-color: rgba(255, 255, 255, 0.10);
    color: #FFFFFF;
}}

.neon-notch-style-seg button.neon-island-filter-pill.active {{
    background-color: rgba(255, 255, 255, 0.20);
    border-color: rgba(255, 255, 255, 0.40);
    color: #FFFFFF;
    font-weight: 700;
    box-shadow: inset 0 1px 1px rgba(255, 255, 255, 0.18);
}}

.neon-notch-store-card {{
    background-color: rgba(255, 255, 255, 0.05);
    border: 1px solid rgba(255, 255, 255, 0.10);
    border-radius: 16px;
    padding: 8px 10px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-notch-store-card:hover {{
    background-color: rgba(255, 255, 255, 0.09);
    border-color: rgba(255, 255, 255, 0.20);
}}

.neon-notch-store-title {{
    font-size: 12.5px;
    font-weight: 600;
    color: #FFFFFF;
}}

.neon-notch-store-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: #CBD5E1;
}}

/* Apple iOS-style vivid colored module badges */
.neon-notch-mod-badge {{
    border-radius: 8px;
    color: #FFFFFF;
}}
.neon-notch-mod-badge.badge-blue {{ background-color: #0A84FF; }}
.neon-notch-mod-badge.badge-pink {{ background-color: #FF2D55; }}
.neon-notch-mod-badge.badge-amber {{ background-color: #FF9F0A; }}
.neon-notch-mod-badge.badge-violet {{ background-color: #5E5CE6; }}
.neon-notch-mod-badge.badge-sky {{ background-color: #64D2FF; }}
.neon-notch-mod-badge.badge-yellow {{ background-color: #FFD60A; }}
.neon-notch-mod-badge.badge-coral {{ background-color: #FF3B30; }}
.neon-notch-mod-badge.badge-taupe {{ background-color: #8E8E93; }}
.neon-notch-mod-badge.badge-teal {{ background-color: #30B0C7; }}
.neon-notch-mod-badge.badge-green {{ background-color: #30D158; }}
.neon-notch-mod-badge.badge-orange {{ background-color: #FF9500; }}
.neon-notch-mod-badge.badge-cyan {{ background-color: #32ADE6; }}

.neon-notch-store-eq-chip {{
    background-color: rgba(255, 255, 255, 0.08);
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 10.5px;
    font-weight: 600;
    color: #CBD5E1;
}}

.neon-notch-store-eq-chip.active {{
    background-color: rgba(48, 209, 88, 0.16);
    border-color: rgba(52, 211, 153, 0.50);
    color: #6EE7B7;
}}

/* =========================================================================
 * MODULE 13: PARAMETRIC EQ (PipeWire 6-Band Real-Time DSP)
 * ========================================================================= */
.neon-eq-page {{
    padding: 14px 18px 14px 18px;
}}

button.neon-eq-power-btn {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.14);
    box-shadow: none;
    border-radius: 999px;
    padding: 2px 10px;
    min-height: 24px;
    min-width: 0;
    font-size: 10.5px;
    font-weight: 700;
    color: #AEAEB2;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-eq-power-btn:hover {{
    background-color: #2C2C2E;
    color: #FFFFFF;
}}

button.neon-eq-power-btn.active {{
    background-color: rgba(48, 209, 88, 0.18);
    border-color: rgba(52, 211, 153, 0.62);
    color: #5CE67E;
}}

.neon-eq-presets-seg {{
    background-color: rgba(255, 255, 255, 0.04);
    border: 1px solid rgba(255, 255, 255, 0.10);
    border-radius: 999px;
    padding: 2px;
}}

button.neon-eq-preset-pill {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 2px 8px;
    min-height: 22px;
    min-width: 0;
    font-size: 10.5px;
    font-weight: 600;
    color: #9CA3AF;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-eq-preset-pill:hover {{
    background-color: rgba(255, 255, 255, 0.08);
    color: #FFFFFF;
}}

button.neon-eq-preset-pill.active {{
    background-color: rgba(255, 255, 255, 0.18);
    border-color: rgba(255, 255, 255, 0.28);
    color: #FFFFFF;
}}

.neon-eq-param-box {{
    background-color: #161618;
    border: 1px solid rgba(255, 255, 255, 0.09);
    border-radius: 10px;
    padding: 2px 5px;
}}

.neon-eq-param-tag {{
    font-size: 9.5px;
    font-weight: 700;
    color: #8E8E93;
}}

.neon-eq-param-val {{
    font-size: 10.5px;
    font-weight: 600;
    color: #F5F5F7;
    font-feature-settings: "tnum";
}}

.neon-eq-param-val.muted {{
    color: #636366;
}}

button.neon-eq-step-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 6px;
    padding: 0 4px;
    min-width: 16px;
    min-height: 20px;
    font-size: 11px;
    font-weight: 700;
    color: #9CA3AF;
}}

button.neon-eq-step-btn:hover {{
    background-color: rgba(255, 255, 255, 0.12);
    color: #FFFFFF;
}}

button.neon-eq-band-chip {{
    background-image: none;
    background-color: #161618;
    border: 1px solid rgba(255, 255, 255, 0.10);
    box-shadow: none;
    border-radius: 9px;
    padding: 2px 6px;
    min-width: 26px;
    min-height: 24px;
    font-size: 10.5px;
    font-weight: 700;
    color: #D1D5DB;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-eq-band-chip:hover {{
    background-color: #26262A;
    color: #FFFFFF;
}}

button.neon-eq-band-chip.active {{
    background-color: #2C2C30;
    border-color: rgba(255, 255, 255, 0.44);
    color: #FFFFFF;
}}

button.neon-eq-band-chip.band-off {{
    opacity: 0.48;
}}

button.neon-eq-mini-pill {{
    background-image: none;
    background-color: #1C1C1E;
    border: 1px solid rgba(255, 255, 255, 0.10);
    box-shadow: none;
    border-radius: 9px;
    padding: 2px 8px;
    min-width: 0;
    min-height: 24px;
    font-size: 10.5px;
    font-weight: 600;
    color: #E5E5EA;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-eq-mini-pill:hover {{
    background-color: #2C2C2E;
    color: #FFFFFF;
}}

button.neon-eq-mini-pill.active {{
    background-color: alpha({accent}, 0.24);
    border-color: alpha({accent}, 0.65);
    color: #FFFFFF;
}}

/* =========================================================================
 * APPLE LIQUID GLASS THEME OVERRIDES (.neon-island-canvas.liquid-glass)
 * Cohesive macOS Tahoe translucent glass hierarchy across every module
 * ========================================================================= */
.neon-island-canvas.liquid-glass label {{
    text-shadow: 0 1px 3px rgba(0, 0, 0, 0.36);
}}

.neon-island-canvas.liquid-glass .neon-island-hero-clock,
.neon-island-canvas.liquid-glass .neon-island-hero-time,
.neon-island-canvas.liquid-glass .neon-island-timer-hero {{
    text-shadow: 0 2px 10px rgba(0, 0, 0, 0.42);
}}

.neon-island-canvas.liquid-glass .neon-notch-store-sub,
.neon-island-canvas.liquid-glass .neon-island-eyebrow,
.neon-island-canvas.liquid-glass .neon-island-muted-xs,
.neon-island-canvas.liquid-glass .neon-island-sub-lbl,
.neon-island-canvas.liquid-glass .neon-island-clip-meta,
.neon-island-canvas.liquid-glass .neon-island-media-artist,
.neon-island-canvas.liquid-glass .neon-island-media-time,
.neon-island-canvas.liquid-glass .neon-island-time-tag,
.neon-island-canvas.liquid-glass .neon-ios-notif-eyebrow,
.neon-island-canvas.liquid-glass .neon-ios-notif-body,
.neon-island-canvas.liquid-glass .neon-island-empty-icon,
.neon-island-canvas.liquid-glass .neon-ios-silent-lbl.muted-off,
.neon-island-canvas.liquid-glass .neon-ios-keylock-state.off {{
    color: rgba(242, 246, 255, 0.84);
}}

.neon-island-canvas.liquid-glass entry.neon-island-calc-entry {{
    color: #FFFFFF;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.40);
}}

.neon-island-canvas.liquid-glass entry.neon-island-calc-entry text placeholder {{
    color: rgba(242, 246, 255, 0.64);
}}

.neon-island-canvas.liquid-glass .neon-island-calc-eq {{
    color: rgba(242, 246, 255, 0.78);
}}

.neon-island-canvas.liquid-glass .neon-island-calc-hero,
.neon-island-canvas.liquid-glass .neon-island-calc-hero.empty {{
    color: #FFFFFF;
    text-shadow: 0 2px 6px rgba(0, 0, 0, 0.42);
}}

/* Floating Bottom Dock Switcher Pill */
.neon-island-canvas.liquid-glass button.neon-notch-dock-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    outline: none;
    box-shadow: none;
    color: rgba(240, 244, 255, 0.86);
}}

.neon-island-canvas.liquid-glass button.neon-notch-dock-btn:hover {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.22) 0%, rgba(255, 255, 255, 0.09) 100%);
    background-color: rgba(255, 255, 255, 0.14);
    border-color: rgba(255, 255, 255, 0.24);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-notch-dock-btn.active {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.32) 0%, rgba(255, 255, 255, 0.15) 100%);
    background-color: rgba(255, 255, 255, 0.22);
    border: 1px solid rgba(255, 255, 255, 0.44);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.50);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass .neon-notch-dock-sep {{
    background-color: rgba(255, 255, 255, 0.26);
}}

.neon-island-canvas.liquid-glass .neon-island-vsep {{
    background-color: rgba(255, 255, 255, 0.20);
}}

/* Unified Secondary Glass Card / Tile / Input Well Token (consistent across Tools, Calc, Store, Clipboard, Notes, Files, Calendar, Battery, Notifs) */
.neon-island-canvas.liquid-glass .neon-island-clip-row,
.neon-island-canvas.liquid-glass .neon-notch-clip-card,
.neon-island-canvas.liquid-glass button.neon-notch-file-tile,
.neon-island-canvas.liquid-glass .neon-notch-cal-event,
.neon-island-canvas.liquid-glass button.neon-notch-tool-tile,
.neon-island-canvas.liquid-glass .neon-notch-store-card,
.neon-island-canvas.liquid-glass .neon-island-calc-input-box,
.neon-island-canvas.liquid-glass button.neon-island-calc-ans-box,
.neon-island-canvas.liquid-glass entry.neon-island-search,
.neon-island-canvas.liquid-glass searchentry.neon-island-search,
.neon-island-canvas.liquid-glass scrolledwindow.neon-notch-note-scroll,
.neon-island-canvas.liquid-glass .neon-island-mini-strip,
.neon-island-canvas.liquid-glass .neon-ios-notif-avatar,
.neon-island-canvas.liquid-glass .neon-island-art,
.neon-island-canvas.liquid-glass .neon-island-mini-art,
.neon-island-canvas.liquid-glass .neon-island-clip-emblem {{
    background-image: linear-gradient(160deg, rgba(255, 255, 255, 0.16) 0%, rgba(255, 255, 255, 0.06) 100%);
    background-color: rgba(18, 24, 38, 0.18);
    border: 1px solid rgba(255, 255, 255, 0.24);
    outline: none;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.28);
}}

.neon-island-canvas.liquid-glass .neon-island-clip-row:hover,
.neon-island-canvas.liquid-glass .neon-notch-clip-card:hover,
.neon-island-canvas.liquid-glass button.neon-notch-file-tile:hover,
.neon-island-canvas.liquid-glass button.neon-notch-note-item:hover,
.neon-island-canvas.liquid-glass button.neon-notch-tool-tile:hover,
.neon-island-canvas.liquid-glass .neon-notch-store-card:hover,
.neon-island-canvas.liquid-glass button.neon-island-calc-ans-box:hover,
.neon-island-canvas.liquid-glass entry.neon-island-search:focus,
.neon-island-canvas.liquid-glass searchentry.neon-island-search:focus,
.neon-island-canvas.liquid-glass .neon-island-calc-input-box:focus-within,
.neon-island-canvas.liquid-glass button.neon-island-notif-body-btn:hover {{
    background-image: linear-gradient(160deg, rgba(255, 255, 255, 0.24) 0%, rgba(255, 255, 255, 0.10) 100%);
    background-color: rgba(18, 24, 38, 0.22);
    border-color: rgba(255, 255, 255, 0.42);
}}

.neon-island-canvas.liquid-glass textview.neon-island-note-editor,
.neon-island-canvas.liquid-glass textview.neon-island-note-editor > text {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
}}

.neon-island-canvas.liquid-glass button.neon-notch-note-item {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
}}

.neon-island-canvas.liquid-glass button.neon-notch-note-item.active,
.neon-island-canvas.liquid-glass button.neon-notch-file-tile.selected,
.neon-island-canvas.liquid-glass .neon-island-clip-row.selected {{
    background-image: none;
    background-color: alpha({accent}, 0.28);
    border-color: alpha({accent}, 0.78);
}}

/* Apple Segmented Control Tray + Transparent Inactive Filter / Style Buttons */
.neon-island-canvas.liquid-glass .neon-notch-style-seg {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.10) 0%, rgba(255, 255, 255, 0.04) 100%);
    background-color: rgba(18, 24, 38, 0.18);
    border: 1px solid rgba(255, 255, 255, 0.22);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.22);
}}

.neon-island-canvas.liquid-glass button.neon-island-filter-pill {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    outline: none;
    color: rgba(240, 244, 255, 0.76);
}}

.neon-island-canvas.liquid-glass button.neon-island-filter-pill:hover {{
    background-image: none;
    background-color: rgba(255, 255, 255, 0.12);
    border-color: rgba(255, 255, 255, 0.18);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-island-filter-pill.active {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.30) 0%, rgba(255, 255, 255, 0.15) 100%);
    background-color: rgba(255, 255, 255, 0.22);
    border: 1px solid rgba(255, 255, 255, 0.46);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.50);
    color: #FFFFFF;
}}

/* Unified Interactive Glass Pills & Buttons across All Modules */
.neon-island-canvas.liquid-glass button.neon-island-mode-chip,
.neon-island-canvas.liquid-glass button.neon-island-timer-start,
.neon-island-canvas.liquid-glass button.neon-island-mini-btn,
.neon-island-canvas.liquid-glass button.neon-island-mini-strip-btn,
.neon-island-canvas.liquid-glass button.neon-island-action-pill,
.neon-island-canvas.liquid-glass button.neon-island-icon-pill,
.neon-island-canvas.liquid-glass button.neon-island-awake-btn,
.neon-island-canvas.liquid-glass button.neon-island-close-btn,
.neon-island-canvas.liquid-glass button.neon-island-clear-btn,
.neon-island-canvas.liquid-glass button.neon-notch-cal-day,
.neon-island-canvas.liquid-glass button.neon-ios-transport-btn {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.16) 0%, rgba(255, 255, 255, 0.06) 100%);
    background-color: rgba(18, 24, 38, 0.16);
    border: 1px solid rgba(255, 255, 255, 0.24);
    outline: none;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.26);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-island-mode-chip:hover,
.neon-island-canvas.liquid-glass button.neon-island-timer-start:hover,
.neon-island-canvas.liquid-glass button.neon-island-mini-btn:hover,
.neon-island-canvas.liquid-glass button.neon-island-mini-strip-btn:hover,
.neon-island-canvas.liquid-glass button.neon-island-action-pill:hover,
.neon-island-canvas.liquid-glass button.neon-island-icon-pill:hover,
.neon-island-canvas.liquid-glass button.neon-island-awake-btn:hover,
.neon-island-canvas.liquid-glass button.neon-island-close-btn:hover,
.neon-island-canvas.liquid-glass button.neon-island-clear-btn:hover,
.neon-island-canvas.liquid-glass button.neon-notch-cal-day:hover,
.neon-island-canvas.liquid-glass button.neon-ios-transport-btn:hover {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.26) 0%, rgba(255, 255, 255, 0.12) 100%);
    background-color: rgba(18, 24, 38, 0.20);
    border-color: rgba(255, 255, 255, 0.42);
}}

.neon-island-canvas.liquid-glass button.neon-island-action-pill.active,
.neon-island-canvas.liquid-glass button.neon-island-icon-pill.active,
.neon-island-canvas.liquid-glass button.neon-island-mini-strip-btn.active,
.neon-island-canvas.liquid-glass button.neon-notch-cal-day.today,
.neon-island-canvas.liquid-glass button.neon-notch-cal-day.selected {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.30) 0%, rgba(255, 255, 255, 0.15) 100%);
    background-color: rgba(255, 255, 255, 0.22);
    border-color: rgba(255, 255, 255, 0.56);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.52);
}}

.neon-island-canvas.liquid-glass button.neon-island-mode-chip.focus-active {{
    background-image: none;
    background-color: rgba(255, 159, 10, 0.26);
    border-color: rgba(255, 159, 10, 0.62);
    color: #FFB340;
}}

.neon-island-canvas.liquid-glass button.neon-island-mode-chip.break-active {{
    background-image: none;
    background-color: rgba(48, 209, 88, 0.24);
    border-color: rgba(48, 209, 88, 0.60);
    color: #5CE67E;
}}

.neon-island-canvas.liquid-glass button.neon-island-awake-btn.active {{
    background-image: none;
    background-color: rgba(255, 159, 10, 0.88);
    border-color: rgba(255, 224, 166, 0.72);
    color: #0B0E14;
}}

.neon-island-canvas.liquid-glass button.neon-island-clip-pin-btn,
.neon-island-canvas.liquid-glass button.neon-island-clip-del-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    color: rgba(240, 244, 255, 0.76);
}}

.neon-island-canvas.liquid-glass button.neon-island-clip-pin-btn:hover {{
    background-color: rgba(255, 255, 255, 0.18);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-island-clip-pin-btn.pinned {{
    background-color: alpha({accent}, 0.28);
    border-color: alpha({accent}, 0.56);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-island-clip-del-btn:hover {{
    background-color: rgba(255, 59, 48, 0.30);
    color: #FF8A80;
}}

.neon-island-canvas.liquid-glass .neon-island-timer-pill,
.neon-island-canvas.liquid-glass .neon-island-count-chip,
.neon-island-canvas.liquid-glass .neon-island-kbd-chip,
.neon-island-canvas.liquid-glass .neon-island-status-chip,
.neon-island-canvas.liquid-glass .neon-notch-type-tag,
.neon-island-canvas.liquid-glass .neon-notch-clip-code,
.neon-island-canvas.liquid-glass .neon-island-stat-track {{
    background-image: none;
    background-color: rgba(255, 255, 255, 0.16);
    border: 1px solid rgba(255, 255, 255, 0.24);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass .neon-island-clip-scroller scrollbar slider {{
    background-color: rgba(255, 255, 255, 0.28);
}}

.neon-island-canvas.liquid-glass .neon-island-clip-scroller scrollbar slider:hover {{
    background-color: rgba(255, 255, 255, 0.48);
}}

.neon-island-canvas.liquid-glass scale.neon-island-slider > trough {{
    background-image: none;
    background-color: rgba(255, 255, 255, 0.22);
    border: 1px solid rgba(255, 255, 255, 0.24);
}}

.neon-island-canvas.liquid-glass .neon-eq-presets-seg,
.neon-island-canvas.liquid-glass .neon-eq-param-box {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.12) 0%, rgba(255, 255, 255, 0.05) 100%);
    background-color: rgba(18, 24, 38, 0.18);
    border: 1px solid rgba(255, 255, 255, 0.24);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.24);
}}

.neon-island-canvas.liquid-glass button.neon-eq-band-chip,
.neon-island-canvas.liquid-glass button.neon-eq-mini-pill,
.neon-island-canvas.liquid-glass button.neon-eq-power-btn {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.16) 0%, rgba(255, 255, 255, 0.06) 100%);
    background-color: rgba(18, 24, 38, 0.16);
    border: 1px solid rgba(255, 255, 255, 0.24);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.24);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-eq-band-chip.active,
.neon-island-canvas.liquid-glass button.neon-eq-mini-pill.active,
.neon-island-canvas.liquid-glass button.neon-eq-preset-pill.active {{
    background-image: linear-gradient(180deg, rgba(255, 255, 255, 0.30) 0%, rgba(255, 255, 255, 0.15) 100%);
    background-color: rgba(255, 255, 255, 0.22);
    border-color: rgba(255, 255, 255, 0.48);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass button.neon-eq-power-btn.active {{
    background-image: none;
    background-color: rgba(48, 209, 88, 0.24);
    border-color: rgba(92, 230, 126, 0.65);
    color: #5CE67E;
}}

.neon-island-canvas.liquid-glass .neon-notch-store-eq-chip {{
    background-color: rgba(255, 255, 255, 0.14);
    border-color: rgba(255, 255, 255, 0.24);
    color: #FFFFFF;
}}

.neon-island-canvas.liquid-glass .neon-notch-store-eq-chip.active {{
    background-color: rgba(48, 209, 88, 0.24);
    border-color: rgba(92, 230, 126, 0.62);
    color: #6EE7B7;
}}

/* =========================================================================
 * DOCK HOVER LIVE WINDOW PREVIEW POPUP (Unified Single-Box Frosted Glass)
 * ========================================================================= */
window.neon-dock-preview-window {{
    background-color: transparent;
}}

.neon-dock-preview-card {{
    background-color: {tahoe_glass_bg};
    border: 1px solid {border_subtle};
    border-radius: 14px;
    padding: 8px;
    color: {fg_primary};
}}

.neon-dock-preview-card.multi {{
    padding: 6px;
}}

.neon-dock-preview-item {{
    background-color: transparent;
    border: none;
    border-radius: 9px;
    padding: 0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-dock-preview-card.multi .neon-dock-preview-item {{
    padding: 4px;
}}

.neon-dock-preview-card.multi .neon-dock-preview-item:hover {{
    background-color: {tahoe_card_bg};
}}

.neon-dock-preview-header {{
    padding: 0 2px;
}}

.neon-dock-preview-sep {{
    background-color: {border_subtle};
    min-width: 1px;
    margin: 4px 0;
}}

.neon-dock-preview-title {{
    font-size: 12px;
    font-weight: 600;
    color: {fg_primary};
}}

.neon-dock-preview-badge {{
    background-color: {tahoe_card_bg};
    border: none;
    border-radius: 999px;
    padding: 1px 6px;
    font-size: 10px;
    font-weight: 600;
    color: {fg_muted};
}}

button.neon-dock-preview-close {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 20px;
    min-height: 20px;
    padding: 0;
    color: {fg_muted};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-dock-preview-close:hover {{
    background-color: rgba(239, 68, 68, 0.86);
    color: #FFFFFF;
}}

.neon-dock-preview-thumb-frame {{
    background-color: transparent;
    border: none;
    border-radius: 8px;
}}

.neon-dock-preview-placeholder-lbl {{
    font-size: 11px;
    font-weight: 500;
    color: {fg_muted};
}}
"#
    ) + &build_spotlight_css(is_light, accent, d_fast_fx, d_fast_sp, m3_fast_fx, m3_def_sp)
        + &build_quick_look_css(&QuickLookCssTokens {
            is_light,
            high_contrast,
            scrim_bg: _scrim_bg,
            card_sub_shadow: qs_card_shadow,
            circle_shadow: qs_circle_shadow,
            accent,
            active_fg: qs_active_fg,
            active_shadow: &qs_active_shadow,
            d_fast_fx,
            d_def_fx,
            d_slow_fx,
            d_fast_sp,
            d_def_sp,
            m3_fast_fx,
            m3_slow_fx,
            m3_fast_sp,
            m3_def_sp,
        })
        + &if neon_config::normalize_ui_style(&appearance.ui_style) == "android" {
            android_style::build_android_css(
                appearance,
                &android_style::AndroidMotionTokens {
                    m3_fast_sp,
                    m3_def_sp,
                    m3_fast_fx,
                    m3_def_fx,
                    m3_slow_fx,
                    d_fast_sp,
                    d_def_sp,
                    d_fast_fx,
                    d_def_fx,
                    d_slow_fx,
                    d_dock_sp,
                    d_dock_fx,
                },
            )
        } else {
            String::new()
        };
    neon_system::portals::scale_css_font_sizes(&css, font_mult)
}

fn hex_to_rgba(hex: &str, alpha: f64) -> String {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        )
    {
        return format!("rgba({r}, {g}, {b}, {alpha:.3})");
    }
    format!("rgba(10, 132, 255, {alpha:.3})")
}

fn build_spotlight_css(
    light: bool,
    accent: &str,
    d_fast_fx: u32,
    _d_fast_sp: u32,
    _m3_fast_fx: &str,
    _m3_def_sp: &str,
) -> String {
    let d_card_fx = d_fast_fx.min(115);
    let ease_out = "cubic-bezier(0.23, 1, 0.32, 1)";
    let accent_tint_row = hex_to_rgba(accent, if light { 0.13 } else { 0.24 });
    let accent_tint_chip = hex_to_rgba(accent, if light { 0.12 } else { 0.22 });
    let accent_tint_border = hex_to_rgba(accent, if light { 0.20 } else { 0.34 });

    let (
        backdrop_bg,
        card_bg,
        card_border,
        card_shadow,
        fg,
        muted,
        subtle,
        sep,
        chip_hover,
        row_hover,
        glyph_bg,
        glyph_fg,
        calc_bg,
        scroll_thumb,
    ) = if light {
        (
            "rgba(12, 15, 22, 0.08)",
            "rgba(255, 255, 255, 0.88)",
            "rgba(15, 23, 42, 0.09)",
            "0 24px 64px rgba(15, 23, 42, 0.18), 0 4px 16px rgba(15, 23, 42, 0.07), inset 0 1px 0 rgba(255, 255, 255, 0.94)",
            "#18181B",
            "rgba(24, 24, 27, 0.56)",
            "rgba(24, 24, 27, 0.38)",
            "rgba(15, 23, 42, 0.075)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(15, 23, 42, 0.045)",
            "rgba(15, 23, 42, 0.055)",
            "rgba(24, 24, 27, 0.78)",
            "rgba(15, 23, 42, 0.032)",
            "rgba(15, 23, 42, 0.18)",
        )
    } else {
        (
            "rgba(4, 6, 12, 0.22)",
            "rgba(26, 28, 34, 0.88)",
            "rgba(255, 255, 255, 0.12)",
            "0 28px 72px rgba(0, 0, 0, 0.52), 0 6px 20px rgba(0, 0, 0, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.14)",
            "#F4F4F5",
            "rgba(244, 244, 245, 0.58)",
            "rgba(244, 244, 245, 0.38)",
            "rgba(255, 255, 255, 0.08)",
            "rgba(255, 255, 255, 0.07)",
            "rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.085)",
            "rgba(244, 244, 245, 0.86)",
            "rgba(255, 255, 255, 0.04)",
            "rgba(255, 255, 255, 0.20)",
        )
    };

    format!(
        r#"
/* ===================== NEON SPOTLIGHT (Minimal Liquid Glass) ===================== */

window.neon-spotlight-window {{
    background-color: transparent;
    background-image: none;
}}

.neon-spotlight-backdrop {{
    background-color: {backdrop_bg};
}}

.neon-spotlight-card {{
    background-color: {card_bg};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 18px;
    box-shadow: {card_shadow};
    transition: opacity {d_card_fx}ms {ease_out},
                transform {d_card_fx}ms {ease_out};
}}

.neon-spotlight-card.sl-closed {{
    opacity: 0;
    transform: translateY(-4px) scale(0.985);
}}

.neon-spotlight-card.sl-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-spotlight-card.sl-closing {{
    opacity: 0;
    transform: translateY(-3px) scale(0.99);
}}

.neon-spotlight-header {{
    padding: 13px 18px;
}}

entry.neon-spotlight-entry {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    color: {fg};
    font-size: 17.5px;
    font-weight: 450;
    caret-color: {accent};
    min-height: 28px;
    padding: 0;
}}

entry.neon-spotlight-entry > text > placeholder {{
    color: {subtle};
    font-weight: 400;
}}

button.neon-spotlight-clear-btn {{
    background-image: none;
    background-color: transparent;
    color: {muted};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    transition: background-color 90ms {ease_out}, color 90ms {ease_out};
}}

button.neon-spotlight-clear-btn:hover {{
    background-color: {chip_hover};
    color: {fg};
}}

.neon-spotlight-filters {{
    padding: 7px 14px 6px 14px;
}}

button.neon-spotlight-chip {{
    background-image: none;
    background-color: transparent;
    color: {muted};
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 3px 10px;
    min-height: 22px;
    font-size: 11.5px;
    font-weight: 500;
    transition: background-color 90ms {ease_out}, color 90ms {ease_out};
}}

button.neon-spotlight-chip:hover:not(.active) {{
    background-color: {chip_hover};
    color: {fg};
}}

button.neon-spotlight-chip.active {{
    background-color: {accent_tint_chip};
    border-color: {accent_tint_border};
    color: {accent};
    font-weight: 600;
}}

separator.neon-spotlight-sep {{
    background-color: {sep};
    min-height: 1px;
    margin: 0 14px;
}}

.neon-spotlight-results {{
    padding: 2px 10px 8px 10px;
}}

.neon-spotlight-section {{
    font-size: 10.5px;
    font-weight: 600;
    letter-spacing: 0.2px;
    color: {subtle};
    padding: 9px 10px 3px 10px;
}}

.neon-spotlight-section.first {{
    padding-top: 3px;
}}

button.neon-spotlight-row {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 10px;
    padding: 6px 10px;
    margin: 1px 0;
    min-height: 36px;
    transition: background-color 80ms {ease_out};
}}

button.neon-spotlight-row:hover:not(.selected) {{
    background-color: {row_hover};
}}

button.neon-spotlight-row.selected {{
    background-color: {accent_tint_row};
    border-color: {accent_tint_border};
}}

.neon-spotlight-row-title {{
    font-size: 13.5px;
    font-weight: 500;
    color: {fg};
}}

button.neon-spotlight-row.selected .neon-spotlight-row-title {{
    font-weight: 600;
}}

.neon-spotlight-row-meta {{
    font-size: 11.5px;
    font-weight: 450;
    color: {muted};
}}

.neon-spotlight-row-enter {{
    font-size: 12px;
    font-weight: 700;
    color: transparent;
    padding-left: 2px;
}}

button.neon-spotlight-row.selected .neon-spotlight-row-enter {{
    color: {accent};
}}

.neon-spotlight-glyph-box {{
    background-color: {glyph_bg};
    color: {glyph_fg};
    border-radius: 7px;
}}

.neon-spotlight-glyph-box image {{
    color: {glyph_fg};
}}

button.neon-spotlight-calc-row {{
    background-color: {calc_bg};
    border-color: {sep};
    padding: 10px 12px;
    margin: 4px 0 2px 0;
}}

button.neon-spotlight-calc-row.selected {{
    background-color: {accent_tint_row};
    border-color: {accent_tint_border};
}}

.neon-spotlight-calc-expr {{
    font-size: 13.5px;
    font-weight: 500;
    color: {fg};
}}

.neon-spotlight-calc-value {{
    font-size: 21px;
    font-weight: 700;
    color: {fg};
}}

.neon-spotlight-empty {{
    padding: 18px 0;
}}

.neon-spotlight-empty-icon {{
    color: {subtle};
}}

.neon-spotlight-empty-title {{
    font-size: 13px;
    font-weight: 500;
    color: {muted};
}}

.neon-spotlight-footer {{
    padding: 7px 16px 8px 16px;
}}

.neon-spotlight-hints {{
    font-size: 11px;
    font-weight: 450;
    color: {subtle};
}}

.neon-spotlight-toast {{
    background-color: {accent_tint_chip};
    color: {accent};
    border-radius: 999px;
    padding: 1px 9px;
    font-size: 11px;
    font-weight: 600;
}}

.neon-spotlight-scroll scrollbar > range > trough > slider {{
    background-color: {scroll_thumb};
    border-radius: 999px;
    min-width: 4px;
}}
"#
    )
}

struct QuickLookCssTokens<'a> {
    is_light: bool,
    high_contrast: bool,
    scrim_bg: &'a str,
    card_sub_shadow: &'a str,
    circle_shadow: &'a str,
    accent: &'a str,
    active_fg: &'a str,
    active_shadow: &'a str,
    d_fast_fx: u32,
    d_def_fx: u32,
    d_slow_fx: u32,
    d_fast_sp: u32,
    d_def_sp: u32,
    m3_fast_fx: &'a str,
    m3_slow_fx: &'a str,
    m3_fast_sp: &'a str,
    m3_def_sp: &'a str,
}

fn build_quick_look_css(t: &QuickLookCssTokens<'_>) -> String {
    let QuickLookCssTokens {
        is_light,
        high_contrast,
        scrim_bg,
        card_sub_shadow,
        circle_shadow,
        accent,
        active_fg,
        active_shadow,
        d_fast_fx,
        d_def_fx,
        d_slow_fx,
        d_fast_sp,
        d_def_sp,
        m3_fast_fx,
        m3_slow_fx,
        m3_fast_sp,
        m3_def_sp,
    } = *t;

    let card_grad = "none";
    let pill_shadow = "none";
    let (
        card_bg,
        card_border,
        card_shadow,
        fg,
        muted,
        sep,
        pill_bg,
        sub_card_bg,
        circle_bg,
        circle_hover,
        glass_border,
        glass_border_strong,
        slider_trough,
        scroll_thumb,
    ) = if is_light {
        (
            if high_contrast { "#FFFFFF" } else { "rgba(255, 255, 255, 0.90)" },
            if high_contrast { "#0F172A" } else { "rgba(15, 23, 42, 0.12)" },
            "0 24px 64px rgba(15, 23, 42, 0.22), 0 4px 16px rgba(15, 23, 42, 0.08), inset 0 1px 0 rgba(255, 255, 255, 0.96)",
            "#111827",
            if high_contrast { "#1F2937" } else { "#4B5563" },
            "rgba(15, 23, 42, 0.09)",
            "rgba(15, 23, 42, 0.055)",
            if high_contrast { "#F1F5F9" } else { "rgba(244, 246, 250, 0.90)" },
            "rgba(15, 23, 42, 0.065)",
            "rgba(15, 23, 42, 0.125)",
            "rgba(15, 23, 42, 0.10)",
            "rgba(15, 23, 42, 0.18)",
            "rgba(15, 23, 42, 0.16)",
            "rgba(15, 23, 42, 0.24)",
        )
    } else {
        (
            if high_contrast { "#0B1120" } else { "rgba(26, 28, 36, 0.90)" },
            if high_contrast { "#F8FAFC" } else { "rgba(255, 255, 255, 0.16)" },
            "0 26px 72px rgba(0, 0, 0, 0.54), 0 6px 18px rgba(0, 0, 0, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.14)",
            "#F8FAFC",
            if high_contrast { "#E2E8F0" } else { "#CBD5E1" },
            "rgba(255, 255, 255, 0.10)",
            "rgba(255, 255, 255, 0.085)",
            if high_contrast { "#111827" } else { "rgba(255, 255, 255, 0.075)" },
            "rgba(255, 255, 255, 0.10)",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.15)",
            "rgba(255, 255, 255, 0.26)",
            "rgba(255, 255, 255, 0.18)",
            "rgba(255, 255, 255, 0.26)",
        )
    };

    format!(
        r#"
/* ===================== NEON QUICK LOOK (System Liquid Glass) ===================== */

window.neon-quicklook-window {{
    background-color: transparent;
    background-image: none;
}}

.neon-quicklook-backdrop {{
    background-color: {scrim_bg};
    opacity: 1;
    transition: opacity {d_def_fx}ms {m3_fast_fx};
}}

.neon-quicklook-backdrop.ql-closed {{
    opacity: 0;
    transition: none;
}}

.neon-quicklook-backdrop.ql-open {{
    opacity: 1;
}}

.neon-quicklook-backdrop.ql-closing {{
    opacity: 0;
    transition: opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-quicklook-card {{
    background-color: {card_bg};
    background-image: {card_grad};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 24px;
    box-shadow: {card_shadow};
    opacity: 1;
    transform: translateY(0px) scale(1.0);
    transition: opacity {d_def_fx}ms {m3_fast_fx},
                transform {d_def_sp}ms {m3_def_sp};
}}

.neon-quicklook-card button,
.neon-quicklook-card button:hover,
.neon-quicklook-card button:active,
.neon-quicklook-card button:focus,
.neon-quicklook-card button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.neon-quicklook-card.ql-closed {{
    opacity: 0;
    transform: translateY(14px) scale(0.94);
    transition: none;
}}

.neon-quicklook-card.ql-open {{
    opacity: 1;
    transform: translateY(0px) scale(1.0);
}}

.neon-quicklook-card.ql-closing {{
    opacity: 0;
    transform: translateY(10px) scale(0.95);
    transition: transform {d_slow_fx}ms {m3_slow_fx},
                opacity {d_fast_fx}ms {m3_fast_fx};
}}

.neon-quicklook-header {{
    padding: 7px 12px;
}}

.neon-quicklook-badge {{
    background-color: {pill_bg};
    color: {muted};
    border: 1px solid {glass_border};
    border-radius: 999px;
    padding: 2px 8px;
    font-size: 9.5px;
    font-weight: 700;
    letter-spacing: 0.45px;
}}

.neon-quicklook-title {{
    font-size: 13px;
    font-weight: 600;
    color: {fg};
}}

.neon-quicklook-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: {muted};
}}

.neon-quicklook-counter {{
    background-color: {pill_bg};
    color: {fg};
    border: 1px solid {glass_border};
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 10.5px;
    font-weight: 600;
    font-feature-settings: "tnum";
}}

/* True 1:1 26×26 System Circular Buttons (Prev / Next / Expand / Close / PDF / Transport) */
button.neon-quicklook-icon-btn,
button.neon-quicklook-close-btn {{
    background-image: none;
    background-color: {circle_bg};
    color: {fg};
    border: 1px solid {glass_border};
    box-shadow: {circle_shadow};
    border-radius: 999px;
    min-width: 26px;
    min-height: 26px;
    padding: 0;
    margin: 0;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-quicklook-icon-btn:hover,
button.neon-quicklook-close-btn:hover {{
    background-color: {circle_hover};
    border-color: {glass_border_strong};
}}

button.neon-quicklook-icon-btn:active,
button.neon-quicklook-close-btn:active {{
    transform: scale(0.92);
}}

button.neon-quicklook-icon-btn:disabled {{
    opacity: 0.38;
}}

button.neon-quicklook-primary-btn {{
    background-image: none;
    background-color: {accent};
    color: {active_fg};
    border: none;
    border-radius: 999px;
    padding: 0 12px;
    min-height: 26px;
    font-size: 11.5px;
    font-weight: 650;
    box-shadow: {active_shadow};
    transition: opacity {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-quicklook-primary-btn:hover {{
    opacity: 0.90;
}}

button.neon-quicklook-primary-btn:active {{
    transform: scale(0.95);
}}

separator.neon-quicklook-sep {{
    background-color: {sep};
    min-height: 1px;
}}

.neon-quicklook-stage,
.neon-quicklook-audio-stage {{
    background-color: transparent;
}}

.neon-quicklook-picture,
.neon-quicklook-video {{
    margin: 10px 14px;
    border-radius: 14px;
}}

.neon-quicklook-pdf-bar {{
    background-color: {pill_bg};
    border: 1px solid {glass_border};
    border-radius: 999px;
    box-shadow: {pill_shadow};
    padding: 3px 6px;
}}

.neon-quicklook-album-art {{
    background-color: {sub_card_bg};
    border: 1px solid {glass_border};
    border-radius: 16px;
    box-shadow: {card_sub_shadow};
}}

.neon-quicklook-album-fallback {{
    color: {muted};
}}

.neon-quicklook-album-pic {{
    border-radius: 16px;
}}

.neon-quicklook-track-title {{
    font-size: 17px;
    font-weight: 700;
    color: {fg};
}}

.neon-quicklook-track-artist {{
    font-size: 13px;
    font-weight: 500;
    color: {muted};
}}

.neon-quicklook-track-album,
.neon-quicklook-track-tech {{
    font-size: 11.5px;
    color: {muted};
}}

.neon-quicklook-transport {{
    background-color: {sub_card_bg};
    border: 1px solid {glass_border};
    border-radius: 16px;
    box-shadow: {card_sub_shadow};
    margin: 0 12px 10px 12px;
    padding: 7px 12px;
}}

button.neon-quicklook-transport-play {{
    background-image: none;
    background-color: {accent};
    color: {active_fg};
    border: none;
    border-radius: 999px;
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    margin: 0;
    box-shadow: {active_shadow};
    transition: opacity {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-quicklook-transport-play:hover {{
    opacity: 0.92;
}}

button.neon-quicklook-transport-play:active {{
    transform: scale(0.92);
}}

scale.neon-quicklook-scrub > trough {{
    min-height: 5px;
    border-radius: 999px;
    background-color: {slider_trough};
}}

scale.neon-quicklook-scrub > trough > highlight {{
    border-radius: 999px;
    background-color: {accent};
}}

scale.neon-quicklook-scrub > trough > slider {{
    min-width: 13px;
    min-height: 13px;
    border-radius: 999px;
    background-color: #FFFFFF;
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.35);
}}

.neon-quicklook-time {{
    font-family: "JetBrains Mono", "Fira Code", "Ubuntu Mono", monospace;
    font-size: 11px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: {muted};
}}

.neon-quicklook-scroll {{
    background-color: transparent;
}}

textview.neon-quicklook-textview,
textview.neon-quicklook-textview text {{
    background-color: transparent;
    color: {fg};
    font-family: "JetBrains Mono", "Fira Code", "Ubuntu Mono", monospace;
    font-size: 12px;
}}

textview.neon-quicklook-textview text selection {{
    background-color: {accent};
    color: #FFFFFF;
}}

.neon-quicklook-meta-card {{
    background-color: {sub_card_bg};
    border: 1px solid {glass_border};
    border-radius: 16px;
    box-shadow: {card_sub_shadow};
    padding: 10px 14px;
}}

.neon-quicklook-meta-key {{
    font-size: 11.5px;
    font-weight: 600;
    color: {muted};
}}

.neon-quicklook-meta-val {{
    font-size: 12px;
    font-weight: 500;
    color: {fg};
}}

.neon-quicklook-list-row {{
    padding: 5px 10px;
    border-radius: 10px;
}}

.neon-quicklook-list-row image {{
    color: {muted};
}}

.neon-quicklook-list-row:hover {{
    background-color: {circle_bg};
}}

.neon-quicklook-list-name {{
    font-size: 12.5px;
    color: {fg};
}}

.neon-quicklook-list-meta {{
    font-size: 11.5px;
    color: {muted};
}}

.neon-quicklook-strip {{
    padding: 6px 12px 9px 12px;
}}

button.neon-quicklook-strip-chip {{
    background-image: none;
    background-color: {pill_bg};
    color: {muted};
    border: 1px solid {glass_border};
    box-shadow: {pill_shadow};
    border-radius: 999px;
    padding: 3px 11px;
    min-height: 24px;
    font-size: 11.5px;
    font-weight: 500;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-quicklook-strip-chip:hover:not(.active) {{
    background-color: {circle_hover};
    border-color: {glass_border_strong};
    color: {fg};
}}

button.neon-quicklook-strip-chip.active {{
    background-color: {accent};
    color: {active_fg};
    border-color: transparent;
}}

.neon-quicklook-empty {{
    font-size: 13px;
    color: {muted};
}}

.neon-quicklook-scroll scrollbar > range > trough > slider,
.neon-quicklook-strip-scroll scrollbar > range > trough > slider {{
    background-color: {scroll_thumb};
    border-radius: 999px;
    min-width: 5px;
}}
"#
    )
}

fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        )
    {
        return (r, g, b);
    }
    (56, 189, 248)
}

fn mix_rgb((r, g, b): (u8, u8, u8), (tr, tg, tb): (u8, u8, u8), t: f32) -> String {
    let blend = |a: u8, b: u8| -> u8 {
        (f32::from(a) * (1.0 - t) + f32::from(b) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    format!("#{:02x}{:02x}{:02x}", blend(r, tr), blend(g, tg), blend(b, tb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_shell_css_keeps_macos_intact_and_adds_distinct_android_styles() {
        let effects = EffectsInfo::default();

        let mut mac_dark = AppearanceInfo::default();
        mac_dark.ui_style = "macos".to_string();
        mac_dark.theme = "neon_dark".to_string();

        let mut mac_light = mac_dark.clone();
        mac_light.theme = "neon_light".to_string();

        let mut and_dark = mac_dark.clone();
        and_dark.ui_style = "android".to_string();

        let mut and_light = mac_light.clone();
        and_light.ui_style = "android".to_string();

        let mut and_alias = mac_dark.clone();
        and_alias.ui_style = "material_you".to_string();

        let css_mac_dark = build_shell_css(&mac_dark, &effects);
        let css_mac_light = build_shell_css(&mac_light, &effects);
        let css_and_dark = build_shell_css(&and_dark, &effects);
        let css_and_light = build_shell_css(&and_light, &effects);
        let css_and_alias = build_shell_css(&and_alias, &effects);

        // macOS mode must remain untouched with zero Android M3 overrides
        assert!(!css_mac_dark.contains("ANDROID 16 / MATERIAL 3 EXPRESSIVE"));
        assert!(!css_mac_light.contains("ANDROID 16 / MATERIAL 3 EXPRESSIVE"));
        assert!(css_mac_dark.contains(".neon-top-panel"));
        assert!(css_mac_dark.contains(".neon-qs-panel-card"));

        // Android mode emits the full Material 3 Expressive design system for Light & Dark
        assert!(css_and_dark.contains("ANDROID 16 / MATERIAL 3 EXPRESSIVE"));
        assert!(css_and_light.contains("ANDROID 16 / MATERIAL 3 EXPRESSIVE"));
        assert_eq!(css_and_dark, css_and_alias);

        // Dark and Light Android styles must be genuinely distinct
        assert_ne!(css_and_dark, css_and_light);
        assert_ne!(css_mac_dark, css_and_dark);
        assert_ne!(css_mac_light, css_and_light);

        // Balanced braces check across all generated stylesheets
        for (label, css) in [
            ("macos dark", &css_mac_dark),
            ("macos light", &css_mac_light),
            ("android dark", &css_and_dark),
            ("android light", &css_and_light),
        ] {
            let opens = css.matches('{').count();
            let closes = css.matches('}').count();
            assert_eq!(opens, closes, "unbalanced braces in {label} CSS");
            assert!(!css.contains("!important"), "GTK4 rejects !important in {label} CSS");
            // Never animate border-radius with an overshooting cubic-bezier (causes negative
            // intermediate radii and sharp 0px square snaps in GTK4).
            for line in css.lines() {
                if line.contains("border-radius") && line.contains("ms") {
                    assert!(
                        !line.contains("cubic-bezier(0.42, 1.67, 0.21, 0.90)"),
                        "overshooting border-radius transition in {label}: {line}"
                    );
                }
            }
        }

        assert!(css_mac_dark.contains(".neon-qs-panel-card button:focus-visible"));
        assert!(css_mac_dark.contains("@keyframes neon-qs-spin-360"));
        assert!(css_and_dark.contains("min-width: 0;"));
    }

    #[test]
    fn css_transform_transitions_keep_matched_2d_function_lists() {
        // In GTK 4.22 GskCairoRenderer, interpolating CSS `transform` between two non-`none`
        // function lists with different signatures (e.g. `scale(0.92)` -> `translateY(-7px) scale(1.08)`)
        // decomposes into a 3D `matrix3d(...)` node, which Cairo cannot draw and replaces with a
        // solid hot-pink `#FF69B4` fallback rectangle! Verify every interactive element's states
        // share identical 2D transform function lists across both macOS and Android stylesheets.
        let mut effects = EffectsInfo::default();
        effects.enabled = true;
        effects.dock_animation = true;
        effects.overview_animation = true;

        for ui_style in ["macos", "android"] {
            let mut appearance = AppearanceInfo::default();
            appearance.ui_style = ui_style.to_string();
            let css = build_shell_css(&appearance, &effects);

            let mut signatures: std::collections::BTreeMap<String, Vec<(String, String)>> =
                std::collections::BTreeMap::new();

            for chunk in css.split('}') {
                let Some((raw_sel, body)) = chunk.split_once('{') else {
                    continue;
                };
                if raw_sel.contains("@keyframes") {
                    continue;
                }
                let Some(tf_val) = body.lines().find_map(|l| {
                    let t = l.trim();
                    t.strip_prefix("transform:")
                        .map(|v| v.trim().trim_end_matches(';').trim().to_string())
                }) else {
                    continue;
                };
                if tf_val == "none" {
                    continue;
                }
                // Extract ordered transform function names (e.g. "translateY+scale")
                let sig: Vec<&str> = tf_val
                    .split(')')
                    .filter_map(|part| part.split('(').next().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .collect();
                let sig_key = sig.join("+");

                for sel in raw_sel.split(',') {
                    // Identify the target widget's primary `.neon-*` class from the rightmost compound selector.
                    let rightmost = sel.split_whitespace().last().unwrap_or("");
                    let target = rightmost
                        .split(':')
                        .next()
                        .unwrap_or("")
                        .split('.')
                        .find(|cls| cls.starts_with("neon-"))
                        .unwrap_or("");
                    if !target.is_empty() {
                        signatures
                            .entry(target.to_string())
                            .or_default()
                            .push((sig_key.clone(), sel.trim().to_string()));
                    }
                }
            }

            for (target, entries) in &signatures {
                let first = &entries[0].0;
                for (sig, sel) in entries {
                    assert_eq!(
                        sig, first,
                        "[{ui_style}] Mismatched CSS transform function list on .{target}: \
                         `{first}` ({}) vs `{sig}` ({sel}) — triggers GTK4 GskCairoRenderer #FF69B4 hot-pink fallback!",
                        entries[0].1
                    );
                }
            }
        }
    }

    #[test]
    fn floating_overlays_share_dock_and_panel_liquid_glass_material() {
        let mut glass_app = AppearanceInfo::default();
        glass_app.ui_style = "macos".to_string();
        glass_app.theme = "neon_dark".to_string();
        glass_app.panel_transparency = 0.0;
        glass_app.dock_transparency = 0.0;
        glass_app.blur_strength = 0.76;

        let mut solid_app = glass_app.clone();
        solid_app.panel_transparency = 0.9;
        solid_app.dock_transparency = 0.9;

        let css_glass = build_shell_css(&glass_app, &EffectsInfo::default());
        let css_solid = build_shell_css(&solid_app, &EffectsInfo::default());

        let extract = |css: &str, sel: &str| -> String {
            let start = css.find(sel).unwrap_or_else(|| panic!("missing {sel}"));
            let end = css[start..].find('}').unwrap() + start + 1;
            css[start..end].to_string()
        };

        let ad = extract(&css_glass, ".neon-appdrawer-card {\n");
        let qs = extract(&css_glass, ".neon-qs-panel-card {\n");
        let nc = extract(&css_glass, ".neon-nc-panel-card {\n");

        assert!(
            ad.contains("background-color: rgba(16, 18, 26, 0.28);"),
            "appdrawer must keep Liquid Glass dark overlay fill matching Dock/Top Bar: {ad}"
        );
        assert!(
            ad.contains("border: 1px solid rgba(255, 255, 255, 0.30);"),
            "appdrawer must keep Dock/Top Bar luminous glass border: {ad}"
        );
        assert!(
            ad.contains("border-radius: 24px;"),
            "appdrawer must align 24px corner radius with neon-renderer GPU blur: {ad}"
        );
        assert!(
            ad.contains("inset 0 1px 0 rgba(255, 255, 255, 0.32)"),
            "appdrawer must keep Dock/Top Bar specular rim highlight: {ad}"
        );

        // Quick Settings & Notification Center both use deep frosted translucency in macOS mode
        // with inset rim highlights only (zero outer box-shadow spilling into rounded corners).
        for (name, block) in [("qs", &qs), ("nc", &nc)] {
            assert!(
                block.contains("background-color: rgba(34, 34, 37, 0.70);"),
                "{name} must use frosted dark background: {block}"
            );
            assert!(
                block.contains("background-image: none;"),
                "{name} must disable background gradient/glass image: {block}"
            );
            assert!(
                block.contains("text-shadow: none;"),
                "{name} must disable glass text shadow: {block}"
            );
            assert!(
                block.contains("box-shadow: inset 0 1px 0"),
                "{name} must use inset rim highlight without outer shadow corner wedges: {block}"
            );
        }

        // Light mode QS & NC both use subtle frosted white
        let mut light_app = glass_app.clone();
        light_app.theme = "neon_light".to_string();
        let css_light = build_shell_css(&light_app, &EffectsInfo::default());
        for (name, sel) in [
            ("qs", ".neon-qs-panel-card {\n"),
            ("nc", ".neon-nc-panel-card {\n"),
        ] {
            let block = extract(&css_light, sel);
            assert!(
                block.contains("background-color: rgba(245, 245, 247, 0.70);"),
                "{name} light mode must use frosted background: {block}"
            );
            assert!(block.contains("background-image: none;"));
        }

        // Adjusting panel/dock transparency must visibly update overlay opacity too
        let ad_solid = extract(&css_solid, ".neon-appdrawer-card {\n");
        assert_ne!(ad, ad_solid, "overlay opacity must follow panel/dock transparency");

        // Quick Look uses high-legibility frosted white (Light) / dark (Dark) with crisp circle contrast
        let mut light_ql_app = glass_app.clone();
        light_ql_app.theme = "neon_light".to_string();
        let css_ql_light = build_shell_css(&light_ql_app, &EffectsInfo::default());
        let ql_light_card = extract(&css_ql_light, ".neon-quicklook-card {\n");
        assert!(ql_light_card.contains("rgba(255, 255, 255, 0.90)"));
        assert!(ql_light_card.contains("color: #111827;"));
        assert!(ql_light_card.contains("border-radius: 24px;"));
        let ql_dark_card = extract(&css_glass, ".neon-quicklook-card {\n");
        assert!(ql_dark_card.contains("rgba(26, 28, 36, 0.90)"));
        assert!(ql_dark_card.contains("color: #F8FAFC;"));
        let ql_light_circles = extract(&css_ql_light, "button.neon-quicklook-icon-btn,\nbutton.neon-quicklook-close-btn {\n");
        assert!(ql_light_circles.contains("rgba(15, 23, 42, 0.065)"));
        assert!(ql_light_circles.contains("border-radius: 999px;"));
    }

    #[test]
    fn context_menu_shadow_is_subtle_and_unread_badge_has_no_neon_border() {
        let mut dark_app = AppearanceInfo::default();
        dark_app.theme = "neon_dark".into();
        let mut light_app = AppearanceInfo::default();
        light_app.theme = "neon_light".into();

        let extract = |css: &str, sel: &str| -> String {
            let start = css.find(sel).unwrap_or_else(|| panic!("missing {sel}"));
            let end = css[start..].find('}').unwrap() + start + 1;
            css[start..end].to_string()
        };

        let css_dark = build_shell_css(&dark_app, &EffectsInfo::default());
        let css_light = build_shell_css(&light_app, &EffectsInfo::default());

        let ctx_dark = extract(&css_dark, ".neon-ctx-menu {\n");
        assert!(ctx_dark.contains("0 2px 8px rgba(0, 0, 0, 0.16)"));
        assert!(!ctx_dark.contains("rgba(0, 0, 0, 0.48)"));

        let ctx_light = extract(&css_light, ".neon-ctx-menu {\n");
        assert!(ctx_light.contains("0 2px 6px rgba(0, 0, 0, 0.07)"));
        assert!(!ctx_light.contains("rgba(0, 0, 0, 0.20)"));

        let badge = extract(&css_dark, ".neon-island-unread-badge {\n");
        assert!(badge.contains("border: none;"));
        assert!(badge.contains("box-shadow: none;"));

        let dot_unread = extract(&css_dark, ".neon-island-idle-dot.unread {\n");
        assert!(dot_unread.contains("box-shadow: none;"));
    }

    #[test]
    fn adaptive_bar_contrast_rules_cover_both_polarities() {
        let css = build_shell_css(&AppearanceInfo::default(), &EffectsInfo::default());
        assert!(css.contains(".neon-taskbar-combined.bar-on-dark:not(.ui-android)"));
        assert!(css.contains(".neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android)"));
        assert!(css.contains(".neon-top-panel.bar-on-dark:not(.ui-android) button.neon-ws-dot.active"));
        assert!(css.contains(".neon-taskbar-combined.bar-on-light:not(.drawer-open):not(.ui-android) .neon-taskbar-clock-time"));
    }

    #[test]
    fn build_shell_css_applies_font_family_size_and_scale() {
        let mut app = AppearanceInfo::default();
        app.font_family = Some("Ubuntu Sans".into());
        app.font_size = Some(14);
        app.font_scale = Some(1.25);

        let default_css = build_shell_css(&AppearanceInfo::default(), &EffectsInfo::default());
        let scaled_css = build_shell_css(&app, &EffectsInfo::default());

        assert!(default_css.contains(r#"font-family: "Inter","#));
        assert!(scaled_css.contains(r#"font-family: "Ubuntu Sans","#));
        assert!(default_css.contains("font-size: 13px;"));
        assert!(!scaled_css.contains("font-size: 13px;"));
    }
}
