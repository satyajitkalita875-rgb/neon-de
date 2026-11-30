//! Authentic macOS System Settings GTK4 CSS theme for `neon-settings`.
//! Features vibrant macOS traffic lights, colorful 20x20 rounded sidebar icon badges,
//! calm neutral graphite action buttons, compact grouped cards, and zero-redundancy CSS caching.

use std::cell::RefCell;

use gtk4::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, gdk, prelude::*};
use neon_config::ThemeMode;

/// Holds the active GTK4 CSS provider for live Light/Dark/Accent updates without redundant reloads.
pub struct SettingsTheme {
    provider: CssProvider,
    last_state: RefCell<Option<(ThemeMode, String)>>,
}

impl SettingsTheme {
    pub fn install(theme: ThemeMode, accent: &str) -> Self {
        let provider = CssProvider::new();
        let instance = Self {
            provider,
            last_state: RefCell::new(None),
        };
        instance.update(theme, accent);
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &instance.provider,
                STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        instance
    }

    pub fn update(&self, theme: ThemeMode, accent: &str) {
        let key = (theme, accent.to_string());
        if self.last_state.borrow().as_ref() == Some(&key) {
            return;
        }
        *self.last_state.borrow_mut() = Some(key);

        let light = theme == ThemeMode::NeonLight;
        let is_hidpi = gdk::Display::default()
            .and_then(|d| d.monitors().item(0))
            .and_then(|obj| obj.downcast::<gdk::Monitor>().ok())
            .is_some_and(|m| m.scale_factor() >= 2);
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(!light);
            // Smooth, pixel-aligned anti-aliased typography on 1x (metric hinting on) and HiDPI (>=2x).
            settings.set_gtk_xft_antialias(1);
            settings.set_gtk_xft_hinting(1);
            settings.set_gtk_xft_hintstyle(Some("hintslight"));
            settings.set_gtk_xft_rgba(Some("rgb"));
            settings.set_gtk_hint_font_metrics(!is_hidpi);
            if let Some(pspec) = settings.find_property("gtk-font-rendering")
                && let Some(enum_cls) = gtk4::glib::EnumClass::with_type(pspec.value_type())
                && let Some(val) = enum_cls.to_value_by_nick("manual")
            {
                settings.set_property_from_value("gtk-font-rendering", &val);
            }
        }
        let css = build_css(light, accent);
        self.provider.load_from_string(&css);
    }
}

fn build_css(light: bool, accent_hex: &str) -> String {
    let accent = if accent_hex.starts_with('#') && accent_hex.len() == 7 {
        accent_hex
    } else {
        "#0A84FF"
    };

    let (
        win_bg,
        sidebar_bg,
        card_bg,
        card_border,
        row_sep,
        sidebar_border,
        fg,
        muted,
        row_hover,
        search_bg,
        btn_bg,
        btn_hover,
        btn_active,
        btn_border,
        btn_top_hl,
        seg_track,
        seg_active,
        trough_bg,
        switch_off,
        card_shadow,
    ) = if light {
        (
            "#F5F5F7",
            "#EAEAEF",
            "#FFFFFF",
            "rgba(0, 0, 0, 0.08)",
            "rgba(0, 0, 0, 0.06)",
            "rgba(0, 0, 0, 0.10)",
            "#1D1D1F",
            "#6E6E73",
            "rgba(0, 0, 0, 0.05)",
            "rgba(0, 0, 0, 0.06)",
            "#FFFFFF",
            "#F0F0F3",
            "#E5E5EA",
            "rgba(0, 0, 0, 0.14)",
            "rgba(255, 255, 255, 0.90)",
            "rgba(0, 0, 0, 0.06)",
            "#FFFFFF",
            "rgba(0, 0, 0, 0.14)",
            "rgba(0, 0, 0, 0.16)",
            "0 1px 2px rgba(0, 0, 0, 0.04)",
        )
    } else {
        (
            "#222225",
            "#2B2B30",
            "#2B2B2F",
            "rgba(255, 255, 255, 0.075)",
            "rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.09)",
            "#F5F5F7",
            "#98989F",
            "rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.08)",
            "#44444A",
            "#505057",
            "#3A3A40",
            "rgba(255, 255, 255, 0.11)",
            "rgba(255, 255, 255, 0.16)",
            "rgba(255, 255, 255, 0.07)",
            "#48484F",
            "rgba(255, 255, 255, 0.16)",
            "rgba(255, 255, 255, 0.18)",
            "0 1px 3px rgba(0, 0, 0, 0.18)",
        )
    };

    format!(
        r#"
window.neon-settings-window {{
    background-color: {win_bg};
    color: {fg};
    font-family: "Inter", "SF Pro Text", "Adwaita Sans", "Noto Sans", "Ubuntu Sans", "Roboto", sans-serif;
    font-size: 13px;
}}

/* ===================== SIDEBAR (macOS System Settings) ===================== */

.settings-sidebar {{
    background-color: {sidebar_bg};
    border-right: 1px solid {sidebar_border};
    padding: 0 10px 10px 10px;
}}

.settings-sidebar-top {{
    padding: 12px 6px 10px 6px;
}}

.settings-sidebar-top-spacer {{
    min-height: 12px;
}}

.settings-right-controls {{
    margin-left: 10px;
    padding: 0 2px;
}}

/* Crisp macOS traffic lights */
button.mac-dot {{
    background-image: none;
    border-radius: 6px;
    min-width: 12px;
    min-height: 12px;
    padding: 0;
    margin: 0;
    border: 1px solid rgba(0, 0, 0, 0.22);
    box-shadow: none;
}}

button.mac-dot-close {{ background-color: #FF5F57; }}
button.mac-dot-close:hover {{ background-color: #FF453A; }}
button.mac-dot-min {{ background-color: #FEBC2E; }}
button.mac-dot-min:hover {{ background-color: #FFB000; }}
button.mac-dot-max {{ background-color: #28C840; }}
button.mac-dot-max:hover {{ background-color: #20B838; }}

window.neon-settings-window:backdrop button.mac-dot {{
    background-color: alpha({muted}, 0.35);
    border-color: transparent;
    box-shadow: none;
}}

/* Compact macOS Sidebar Search */
entry.settings-search,
searchbar,
searchentry.settings-search {{
    background-color: {search_bg};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 7px;
    padding: 2px 8px;
    min-height: 28px;
    margin: 2px 2px 10px 2px;
    font-size: 12.5px;
    box-shadow: none;
}}

searchentry.settings-search:focus-within {{
    border-color: alpha({accent}, 0.85);
    box-shadow: 0 0 0 2px alpha({accent}, 0.24);
}}

.settings-nav-list {{
    background-color: transparent;
}}

.settings-nav-row {{
    border-radius: 7px;
    padding: 5px 8px;
    margin: 1px 0;
    color: {fg};
    font-size: 13px;
    font-weight: 500;
    min-height: 26px;
    transition: background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                border-radius 220ms cubic-bezier(0.34, 0.80, 0.34, 1.00),
                transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

.settings-nav-row:hover {{
    background-color: {row_hover};
    transform: translateX(2px);
}}

.settings-nav-row:active {{
    transform: scale(0.97);
}}

.settings-nav-row:selected {{
    background-color: #0A68D8;
    border-radius: 9px;
    color: #FFFFFF;
    font-weight: 600;
}}

.settings-nav-row:selected label {{
    color: #FFFFFF;
}}

/* Colorful macOS 20x20 rounded-square sidebar icon badges */
.nav-badge {{
    border-radius: 5px;
    min-width: 20px;
    min-height: 20px;
    color: #FFFFFF;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.24), 0 1px 2px rgba(0, 0, 0, 0.18);
}}

.nav-badge image {{
    color: #FFFFFF;
    -gtk-icon-size: 12px;
}}

.nav-badge-blue   {{ background-color: #0A84FF; }}
.nav-badge-indigo {{ background-color: #5E5CE6; }}
.nav-badge-violet {{ background-color: #AF52DE; }}
.nav-badge-sky    {{ background-color: #32ADE6; }}
.nav-badge-teal   {{ background-color: #30B0C7; }}
.nav-badge-pink   {{ background-color: #FF2D55; }}
.nav-badge-green  {{ background-color: #30D158; }}
.nav-badge-orange {{ background-color: #FF9F0A; }}
.nav-badge-red    {{ background-color: #FF453A; }}
.nav-badge-gray   {{ background-color: #636366; }}
.nav-badge-slate  {{ background-color: #555760; }}

.settings-sidebar-sep {{
    background-color: {sidebar_border};
    min-height: 1px;
    margin: 6px 6px;
}}

button.settings-about-footer-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 6px;
    padding: 5px 8px;
    margin-top: 2px;
    color: {fg};
    font-size: 13px;
    font-weight: 500;
}}

button.settings-about-footer-btn:hover {{
    background-color: {row_hover};
}}

button.settings-about-footer-btn.active {{
    background-color: #0A68D8;
    color: #FFFFFF;
    font-weight: 600;
}}

button.settings-about-footer-btn.active label {{
    color: #FFFFFF;
}}

/* ===================== CONTENT HEADER (< > Title) ===================== */

.settings-content-header {{
    background-color: {win_bg};
    padding: 8px 14px 6px 10px;
    min-height: 32px;
}}

button.nav-chevron-btn {{
    background-image: none;
    background-color: transparent;
    color: {fg};
    border: none;
    box-shadow: none;
    border-radius: 6px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
}}

button.nav-chevron-btn:hover:not(:disabled) {{
    background-color: {row_hover};
}}

button.nav-chevron-btn:disabled {{
    opacity: 0.30;
}}

.settings-header-title {{
    font-size: 13.5px;
    font-weight: 700;
    color: {fg};
    margin-left: 5px;
}}

/* ===================== CONTENT CLAMP, SECTIONS & BOXED CARDS ===================== */

.settings-content-clamp {{
    padding: 4px 16px 18px 16px;
}}

.settings-section-title {{
    font-size: 12px;
    font-weight: 600;
    color: {fg};
    margin-top: 10px;
    margin-bottom: 5px;
    margin-left: 3px;
}}

.settings-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 9px;
    padding: 0;
    margin-bottom: 8px;
    box-shadow: {card_shadow};
}}

.settings-row {{
    padding: 6px 12px;
    min-height: 22px;
}}

.settings-row-sep {{
    background-color: {row_sep};
    min-height: 1px;
    margin: 0 12px;
}}

.settings-row-title {{
    font-size: 12.5px;
    font-weight: 500;
    color: {fg};
}}

.settings-row-desc {{
    font-size: 11px;
    color: {muted};
}}

/* ===================== STATUS BADGES & PROGRESS ===================== */

.settings-badge {{
    background-color: {seg_track};
    color: {muted};
    border-radius: 999px;
    padding: 1px 7px;
    font-size: 10.5px;
    font-weight: 600;
}}

.settings-badge.ok {{
    background-color: alpha(#30D158, 0.16);
    color: #30D158;
}}

.settings-badge.partial {{
    background-color: alpha(#FF9F0A, 0.16);
    color: #FF9F0A;
}}

.settings-badge.unavailable {{
    background-color: alpha(#98989F, 0.16);
    color: {muted};
}}

progressbar > trough {{
    background-color: {trough_bg};
    border: none;
    border-radius: 999px;
    min-height: 6px;
}}

progressbar > trough > progress {{
    background-color: {accent};
    border: none;
    border-radius: 999px;
    min-height: 6px;
}}

progressbar > text {{
    font-size: 11px;
    color: {muted};
    margin-bottom: 2px;
}}

/* ===================== COMPACT macOS SYSTEM SETTINGS BUTTONS ===================== */

button.settings-action-btn,
button.settings-secondary-btn {{
    background-image: none;
    background-color: {btn_bg};
    color: {fg};
    border: 1px solid {btn_border};
    border-top-color: {btn_top_hl};
    border-radius: 6px;
    padding: 2px 9px;
    min-height: 20px;
    font-size: 11.5px;
    font-weight: 500;
    box-shadow: 0 1px 1px rgba(0, 0, 0, 0.12);
    transition: background-color 120ms ease-out,
                border-color 120ms ease-out;
}}

button.settings-action-btn:hover,
button.settings-secondary-btn:hover {{
    background-color: {btn_hover};
}}

button.settings-action-btn:active,
button.settings-secondary-btn:active {{
    background-color: {btn_active};
}}

button.settings-destructive-btn {{
    background-image: none;
    background-color: alpha(#FF453A, 0.12);
    color: #FF6961;
    border: 1px solid alpha(#FF453A, 0.24);
    border-radius: 6px;
    padding: 2px 9px;
    min-height: 20px;
    font-size: 11.5px;
    font-weight: 500;
    box-shadow: none;
    transition: background-color 120ms ease-out,
                color 120ms ease-out,
                border-color 120ms ease-out;
}}

button.settings-destructive-btn:hover {{
    background-color: #D93025;
    color: #FFFFFF;
    border-color: #D93025;
}}

button.settings-destructive-btn:active {{
    background-color: #B7251B;
}}

/* ===================== COMPACT macOS SWITCHES, DROPDOWNS, SEGMENTED & SLIDERS ===================== */

switch {{
    background-image: none;
    background-color: {switch_off};
    border: 1px solid {card_border};
    border-radius: 999px;
    min-width: 32px;
    min-height: 18px;
    padding: 2px;
    box-shadow: inset 0 1px 2px rgba(0, 0, 0, 0.14);
    transition: background-color 140ms ease-out,
                border-color 140ms ease-out;
}}

switch:hover {{
    border-color: alpha({accent}, 0.45);
}}

switch:checked {{
    background-image: none;
    background-color: {accent};
    border-color: {accent};
    box-shadow: none;
}}

switch > image {{
    color: transparent;
    opacity: 0;
    min-width: 0;
    min-height: 0;
}}

switch > slider {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    outline: none;
    margin: 0;
    border-radius: 999px;
    min-width: 14px;
    min-height: 14px;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.28);
}}

dropdown > button {{
    background-image: none;
    background-color: {btn_bg};
    color: {fg};
    border: 1px solid {btn_border};
    border-top-color: {btn_top_hl};
    border-radius: 6px;
    padding: 2px 8px;
    min-height: 20px;
    font-size: 11.5px;
    font-weight: 500;
    box-shadow: 0 1px 1px rgba(0, 0, 0, 0.10);
    transition: background-color 120ms ease-out;
}}

dropdown > button:hover {{
    background-color: {btn_hover};
}}

dropdown > button:active {{
    background-color: {btn_active};
}}

.settings-seg-track {{
    background-color: {seg_track};
    border: 1px solid {card_border};
    border-radius: 7px;
    padding: 2px;
}}

button.settings-seg-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 5px;
    padding: 2px 9px;
    min-height: 18px;
    font-size: 11.5px;
    font-weight: 500;
    color: {muted};
    transition: background-color 120ms ease-out,
                color 120ms ease-out;
}}

button.settings-seg-btn:hover {{
    color: {fg};
}}

button.settings-seg-btn.active {{
    background-color: {seg_active};
    color: {fg};
    font-weight: 600;
    border-radius: 5px;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.18);
}}

scale,
scale.settings-scale {{
    padding: 5px 0;
    margin: 0;
}}

scale > trough,
scale.settings-scale > trough {{
    background-image: none;
    background-color: {trough_bg};
    border: none;
    border-radius: 999px;
    min-height: 4px;
    box-shadow: none;
}}

scale > trough > highlight,
scale.settings-scale > trough > highlight {{
    background-image: none;
    background-color: {accent};
    border: none;
    margin: 0;
    border-radius: 999px;
    box-shadow: none;
}}

scale > trough > slider,
scale.settings-scale > trough > slider {{
    background-image: none;
    background-color: #FFFFFF;
    border: none;
    outline: none;
    border-radius: 999px;
    min-width: 13px;
    min-height: 13px;
    margin: -4.5px 0;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.32);
    transition: transform 140ms ease-out;
}}

scale:hover > trough > slider,
scale.settings-scale:hover > trough > slider {{
    transform: scale(1.08);
}}

scale:active > trough > slider,
scale.settings-scale:active > trough > slider {{
    transform: scale(1.12);
}}

scale > value,
scale.settings-scale > value {{
    font-size: 11px;
    color: {muted};
}}

/* ===================== APPEARANCE PREVIEWS, ACCENTS & WALLPAPERS ===================== */

button.style-preview-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    padding: 3px;
    border-radius: 9px;
    transition: transform 140ms ease-out;
}}

button.style-preview-btn:hover {{
    transform: translateY(-1px);
}}

.style-preview-frame {{
    border-radius: 8px;
    min-width: 96px;
    min-height: 60px;
    border: 2px solid transparent;
    padding: 6px;
    transition: border-color 140ms ease-out;
}}

button.style-preview-btn.active .style-preview-frame {{
    border-color: {accent};
}}

.style-preview-light-bg {{
    background-image: linear-gradient(135deg, #60A5FA 0%, #3B82F6 50%, #2563EB 100%);
}}

.style-preview-dark-bg {{
    background-image: linear-gradient(135deg, #1E1B4B 0%, #1E3A8A 55%, #0F172A 100%);
}}

.style-preview-auto-bg {{
    background-image: linear-gradient(135deg, #60A5FA 0%, #3B82F6 49%, #1E293B 51%, #0F172A 100%);
}}

.style-mini-win-light {{
    background-color: #FFFFFF;
    border-radius: 4px;
    min-width: 52px;
    min-height: 32px;
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.22);
}}

.style-mini-win-dark {{
    background-color: #242428;
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 4px;
    min-width: 52px;
    min-height: 32px;
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.34);
}}

button.accent-circle {{
    background-image: none;
    border-radius: 9px;
    min-width: 17px;
    min-height: 17px;
    padding: 0;
    border: 2px solid transparent;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.20);
    transition: transform 140ms ease-out,
                border-color 140ms ease-out;
}}

button.accent-circle:hover {{
    transform: scale(1.12);
}}

button.accent-circle.active {{
    border: 2px solid {fg};
    transform: scale(1.06);
}}

button.accent-blue    {{ background-color: #0A84FF; }}
button.accent-cyan    {{ background-color: #38BDF8; }}
button.accent-violet  {{ background-color: #AF52DE; }}
button.accent-emerald {{ background-color: #30D158; }}
button.accent-amber   {{ background-color: #FF9F0A; }}
button.accent-rose    {{ background-color: #FF375F; }}
button.accent-pink    {{ background-color: #EC4899; }}

button.wp-thumb-btn {{
    background-image: none;
    background-color: {seg_track};
    border: 2px solid transparent;
    box-shadow: none;
    border-radius: 8px;
    padding: 2px;
    transition: border-color 140ms ease-out;
}}

button.wp-thumb-btn:hover {{
    border-color: {btn_border};
}}

button.wp-thumb-btn.active {{
    border-color: {accent};
}}

.wp-thumb-pic {{
    border-radius: 5px;
}}

.wp-placeholder {{
    background-color: {seg_track};
    border-radius: 5px;
}}

/* ===================== SEARCH HITS, KEYCAPS, MONITOR CANVAS & TOAST ===================== */

button.search-hit-btn {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 7px;
    padding: 6px 10px;
    color: {fg};
}}

button.search-hit-btn:hover {{
    background-color: {row_hover};
}}

.settings-status-bar {{
    padding: 4px 12px;
    border-top: 1px solid {card_border};
    background-color: {sidebar_bg};
    font-size: 11px;
    color: {muted};
}}

.settings-status-bar.status-ok {{
    color: #30D158;
}}

.settings-status-bar.status-error {{
    color: #FF6961;
}}

popover > contents,
popover.menu > contents {{
    background-color: {card_bg};
    color: {fg};
    border: 1px solid {btn_border};
    border-radius: 10px;
    padding: 5px;
    box-shadow: 0 10px 26px rgba(0, 0, 0, 0.22), 0 2px 6px rgba(0, 0, 0, 0.10), inset 0 1px 0 {btn_top_hl};
}}

popover.menu modelbutton,
popover listview > row {{
    border-radius: 5px;
    min-height: 22px;
    padding: 2px 10px;
    font-size: 13px;
    font-weight: 450;
    color: {fg};
    background-color: transparent;
}}

popover.menu modelbutton:hover,
popover listview > row:hover,
popover listview > row:selected {{
    background-color: {accent};
    color: #FFFFFF;
}}

popover.menu separator {{
    min-height: 1px;
    margin: 4px 10px;
    background-color: {row_sep};
}}

.monitor-canvas {{
    background-color: {seg_track};
    border: 1px solid {card_border};
    border-radius: 7px;
}}

.kbd-pill {{
    background-color: {btn_bg};
    border: 1px solid {btn_border};
    border-radius: 4px;
    padding: 1px 6px;
    font-family: monospace;
    font-size: 11px;
    font-weight: 600;
    color: {fg};
}}

.neon-brand-emblem {{
    background-image: linear-gradient(135deg, #0A84FF 0%, #5E5CE6 100%);
    color: #FFFFFF;
    border-radius: 9px;
    font-size: 17px;
    font-weight: 800;
}}
"#
    )
}
