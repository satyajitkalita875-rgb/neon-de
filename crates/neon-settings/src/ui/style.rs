//! Authentic macOS System Settings + Android Material 3 Expressive GTK4 CSS theme for `neon-settings`.
//! Features vibrant macOS traffic lights, colorful 20x20 rounded sidebar icon badges,
//! calm neutral graphite action buttons, compact grouped cards, dynamic Material 3 Expressive
//! tonal palettes when Android style is active, and zero-redundancy CSS caching.

use std::cell::RefCell;

use gtk4::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, gdk, prelude::*};
use neon_config::ThemeMode;

/// Normalizes a UI style string into `"android"` or `"macos"`.
pub fn normalize_ui_style_local(raw: &str) -> &'static str {
    neon_config::normalize_ui_style(raw)
}

/// Returns `true` when the given `ui_style` selects Android Material 3 Expressive mode.
pub fn is_android_ui_style(raw: &str) -> bool {
    normalize_ui_style_local(raw) == "android"
}

/// Dynamic Material 3 Expressive tonal palette derived from the active accent color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3TonalPalette {
    pub surface: String,
    pub surface_container: String,
    pub surface_container_high: String,
    pub surface_container_highest: String,
    pub card_bg: String,
    pub primary: String,
    pub on_primary: String,
    pub primary_container: String,
    pub on_primary_container: String,
    pub secondary_container: String,
    pub on_secondary_container: String,
    pub on_surface: String,
    pub on_surface_variant: String,
    pub outline: String,
    pub outline_variant: String,
    pub error_container: String,
    pub on_error_container: String,
}

impl M3TonalPalette {
    /// Generates an authentic Material 3 Expressive tonal palette seeded from `accent_hex`
    /// in either Light or Dark mode.
    pub fn from_accent(accent_hex: &str, light: bool) -> Self {
        let (r, g, b) = parse_hex_rgb(accent_hex).unwrap_or((10.0 / 255.0, 132.0 / 255.0, 1.0));
        let (h, s, _l) = rgb_to_hsl(r, g, b);
        let accent_sat = s.clamp(0.45, 0.92);
        let neutral_sat = (accent_sat * 0.22).clamp(0.10, 0.22);

        if light {
            Self {
                surface: hsl_to_hex(h, (neutral_sat * 1.15).min(0.28), 0.955),
                surface_container: hsl_to_hex(h, (neutral_sat * 1.25).min(0.30), 0.915),
                surface_container_high: hsl_to_hex(h, (neutral_sat * 1.20).min(0.28), 0.885),
                surface_container_highest: hsl_to_hex(h, (neutral_sat * 1.15).min(0.26), 0.855),
                card_bg: hsl_to_hex(h, (neutral_sat * 0.90).min(0.22), 0.992),
                primary: hsl_to_hex(h, accent_sat.clamp(0.62, 0.86), 0.39),
                on_primary: "#FFFFFF".to_string(),
                primary_container: hsl_to_hex(h, (accent_sat * 0.88).clamp(0.55, 0.84), 0.87),
                on_primary_container: hsl_to_hex(h, (accent_sat * 0.80).clamp(0.45, 0.78), 0.16),
                secondary_container: hsl_to_hex(h, (accent_sat * 0.38).clamp(0.22, 0.36), 0.875),
                on_secondary_container: hsl_to_hex(h, (accent_sat * 0.42).clamp(0.24, 0.40), 0.18),
                on_surface: hsl_to_hex(h, (neutral_sat * 0.85).min(0.18), 0.12),
                on_surface_variant: hsl_to_hex(h, (neutral_sat * 0.70).min(0.16), 0.34),
                outline: hsl_to_hex(h, (neutral_sat * 0.75).min(0.18), 0.46),
                outline_variant: hsl_to_hex(h, (neutral_sat * 0.95).min(0.22), 0.82),
                error_container: "#FFDAD6".to_string(),
                on_error_container: "#410002".to_string(),
            }
        } else {
            Self {
                surface: hsl_to_hex(h, neutral_sat, 0.088),
                surface_container: hsl_to_hex(h, (neutral_sat * 1.12).min(0.24), 0.130),
                surface_container_high: hsl_to_hex(h, (neutral_sat * 1.08).min(0.22), 0.175),
                surface_container_highest: hsl_to_hex(h, neutral_sat, 0.230),
                card_bg: hsl_to_hex(h, (neutral_sat * 1.08).min(0.22), 0.172),
                primary: hsl_to_hex(h, accent_sat.clamp(0.68, 0.90), 0.74),
                on_primary: hsl_to_hex(h, (accent_sat * 0.82).clamp(0.50, 0.78), 0.15),
                primary_container: hsl_to_hex(h, (accent_sat * 0.68).clamp(0.42, 0.68), 0.28),
                on_primary_container: hsl_to_hex(h, (accent_sat * 0.90).clamp(0.60, 0.92), 0.92),
                secondary_container: hsl_to_hex(h, (accent_sat * 0.34).clamp(0.20, 0.34), 0.24),
                on_secondary_container: hsl_to_hex(h, (accent_sat * 0.36).clamp(0.20, 0.38), 0.90),
                on_surface: hsl_to_hex(h, (neutral_sat * 0.80).min(0.16), 0.925),
                on_surface_variant: hsl_to_hex(h, (neutral_sat * 0.65).min(0.14), 0.73),
                outline: hsl_to_hex(h, (neutral_sat * 0.70).min(0.16), 0.54),
                outline_variant: hsl_to_hex(h, (neutral_sat * 0.90).min(0.20), 0.27),
                error_container: "#7A1F1B".to_string(),
                on_error_container: "#FFDAD6".to_string(),
            }
        }
    }
}

pub fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let s = hex.trim().strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0))
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-6 {
        return (210.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_hex(h: f64, s: f64, l: f64) -> String {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r1, g1, b1) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    let r = ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Holds the active GTK4 CSS provider for live Light/Dark/Accent/UI Style/Font updates without redundant reloads.
pub struct SettingsTheme {
    provider: CssProvider,
    last_state: RefCell<Option<(ThemeMode, String, bool, String, u8, i32)>>,
}

impl SettingsTheme {
    #[allow(dead_code)]
    pub fn install(theme: ThemeMode, accent: &str, ui_style: &str) -> Self {
        Self::install_with_font(theme, accent, ui_style, "Inter", 11, 1.0)
    }

    pub fn install_with_font(
        theme: ThemeMode,
        accent: &str,
        ui_style: &str,
        font_family: &str,
        font_size: u8,
        font_scale: f64,
    ) -> Self {
        let provider = CssProvider::new();
        let instance = Self {
            provider,
            last_state: RefCell::new(None),
        };
        instance.update_with_font(theme, accent, ui_style, font_family, font_size, font_scale);
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &instance.provider,
                STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        instance
    }

    #[allow(dead_code)]
    pub fn update(&self, theme: ThemeMode, accent: &str, ui_style: &str) {
        self.update_with_font(theme, accent, ui_style, "Inter", 11, 1.0);
    }

    pub fn update_with_font(
        &self,
        theme: ThemeMode,
        accent: &str,
        ui_style: &str,
        font_family: &str,
        font_size: u8,
        font_scale: f64,
    ) {
        let is_android = is_android_ui_style(ui_style);
        let fam = neon_system::portals::sanitize_font_family_name(font_family);
        let sz = font_size.clamp(8, 24);
        let sc = if font_scale.is_finite() {
            font_scale.clamp(0.75, 2.0)
        } else {
            1.0
        };
        let key = (
            theme,
            accent.to_string(),
            is_android,
            fam.clone(),
            sz,
            (sc * 100.0).round() as i32,
        );
        if self.last_state.borrow().as_ref() == Some(&key) {
            return;
        }
        *self.last_state.borrow_mut() = Some(key);

        let light = theme == ThemeMode::NeonLight;
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(!light);
            settings.set_gtk_font_name(Some(&format!("{fam} {sz}")));
            // Smooth, zero-fringe macOS/GNOME grayscale typography with fractional subpixel positioning.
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
        }
        let css = build_css_with_font(light, accent, ui_style, &fam, sz, sc);
        self.provider.load_from_string(&css);
    }
}

#[allow(dead_code)]
pub fn build_css(light: bool, accent_hex: &str, ui_style: &str) -> String {
    build_css_with_font(light, accent_hex, ui_style, "Inter", 11, 1.0)
}

pub fn build_css_with_font(
    light: bool,
    accent_hex: &str,
    ui_style: &str,
    font_family: &str,
    font_size: u8,
    font_scale: f64,
) -> String {
    let font_fam = neon_system::portals::sanitize_font_family_name(font_family);
    let font_mult = neon_system::portals::effective_font_multiplier(font_size, font_scale);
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
        ok_fg,
        ok_bg,
        ok_dot,
        warn_fg,
        warn_bg,
        warn_dot,
        danger_fg,
        danger_bg,
        danger_border,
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
            "#167936",
            "alpha(#28CD41, 0.14)",
            "#248A3D",
            "#9C5500",
            "alpha(#FF9F0A, 0.15)",
            "#C76B00",
            "#C4221B",
            "alpha(#FF3B30, 0.10)",
            "alpha(#FF3B30, 0.24)",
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
            "#4ADE80",
            "alpha(#30D158, 0.16)",
            "#30D158",
            "#FBBF24",
            "alpha(#FF9F0A, 0.16)",
            "#FF9F0A",
            "#FF7B73",
            "alpha(#FF453A, 0.15)",
            "alpha(#FF453A, 0.30)",
        )
    };

    let chevron_disabled_opacity = if light { "0.48" } else { "0.36" };

    let mut base = format!(
        r#"
window.neon-settings-window {{
    background-color: {win_bg};
    color: {fg};
    font-family: "{font_fam}", "Inter", "SF Pro Text", "Adwaita Sans", "Ubuntu Sans", "Noto Sans", "Roboto", sans-serif;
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

/* Transparent wrapper for 4× supersampled Cairo macOS traffic lights */
button.mac-dot {{
    background-image: none;
    background-color: transparent;
    border-radius: 9999px;
    min-width: 14px;
    min-height: 14px;
    padding: 0;
    margin: 0;
    border: none;
    box-shadow: none;
    outline: none;
}}

button.mac-dot:hover,
button.mac-dot:active {{
    background-image: none;
    background-color: transparent;
    border: none;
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
    padding-bottom: 4px;
}}

.settings-nav-row {{
    border-radius: 7px;
    padding: 4px 8px;
    margin: 1px 0;
    color: {fg};
    font-size: 13px;
    font-weight: 500;
    min-height: 24px;
    transform: translateX(0px) scale(1.0);
    transition: background-color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                color 150ms cubic-bezier(0.31, 0.94, 0.34, 1.00),
                border-radius 220ms cubic-bezier(0.34, 0.80, 0.34, 1.00),
                transform 350ms cubic-bezier(0.42, 1.67, 0.21, 0.90);
}}

.settings-nav-row:hover {{
    background-color: {row_hover};
    transform: translateX(2px) scale(1.0);
}}

.settings-nav-row:active {{
    transform: translateX(0px) scale(0.97);
}}

.settings-nav-row:selected {{
    background-color: {accent};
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

.settings-sidebar-sep-row {{
    background-color: transparent;
    padding: 0;
    margin: 0;
    min-height: 0;
}}

.settings-sidebar-sep {{
    background-color: {sidebar_border};
    min-height: 1px;
    margin: 4px 6px;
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
    background-color: {accent};
    color: #FFFFFF;
    font-weight: 600;
}}

button.settings-about-footer-btn.active label {{
    color: #FFFFFF;
}}

/* ===================== TOP USER PROFILE CARD (Apple Account / iCloud) ===================== */

button.settings-profile-card {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 9px;
    padding: 7px 8px;
    margin: 2px 0 4px 0;
    color: {fg};
    transition: background-color 120ms ease-out;
}}

button.settings-profile-card:hover {{
    background-color: {row_hover};
}}

button.settings-profile-card.active {{
    background-color: {accent};
    color: #FFFFFF;
}}

.settings-profile-name {{
    font-size: 13.5px;
    font-weight: 700;
    color: {fg};
}}

.settings-profile-sub {{
    font-size: 11px;
    font-weight: 400;
    color: {muted};
}}

button.settings-profile-card.active .settings-profile-name,
button.settings-profile-card.active .settings-profile-sub {{
    color: #FFFFFF;
}}

.settings-profile-hero-name {{
    font-size: 19px;
    font-weight: 700;
    color: {fg};
    margin-top: 4px;
}}

.settings-profile-hero-sub {{
    font-size: 12.5px;
    color: {muted};
}}

entry.settings-text-entry {{
    background-color: {search_bg};
    color: {fg};
    border: 1px solid {btn_border};
    border-radius: 7px;
    padding: 3px 9px;
    min-height: 24px;
    font-size: 12.5px;
}}

entry.settings-text-entry:focus-within {{
    border-color: {accent};
    box-shadow: 0 0 0 2px alpha({accent}, 0.22);
}}

button.settings-primary-btn {{
    background-image: none;
    background-color: {accent};
    color: #FFFFFF;
    border: 1px solid alpha({accent}, 0.85);
    border-radius: 6px;
    padding: 3px 12px;
    min-height: 22px;
    font-size: 11.5px;
    font-weight: 600;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.16);
    transition: opacity 120ms ease-out;
}}

button.settings-primary-btn:hover:not(:disabled) {{
    opacity: 0.90;
}}

button.settings-primary-btn:active:not(:disabled) {{
    opacity: 0.78;
}}

button.settings-primary-btn:disabled {{
    background-color: {seg_track};
    border-color: {card_border};
    color: {muted};
    opacity: 1.0;
    box-shadow: none;
}}

button.settings-primary-btn:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
}}

.settings-lock-preview {{
    border-radius: 8px;
    border: 1px solid {card_border};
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
    opacity: {chevron_disabled_opacity};
}}

button.nav-chevron-btn:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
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
    background-color: {ok_bg};
    color: {ok_fg};
}}

.settings-badge.partial {{
    background-color: {warn_bg};
    color: {warn_fg};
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

button.settings-action-btn:hover:not(:disabled),
button.settings-secondary-btn:hover:not(:disabled) {{
    background-color: {btn_hover};
}}

button.settings-action-btn:active:not(:disabled),
button.settings-secondary-btn:active:not(:disabled) {{
    background-color: {btn_active};
}}

button.settings-action-btn:disabled,
button.settings-secondary-btn:disabled {{
    opacity: 0.45;
    box-shadow: none;
}}

button.settings-action-btn:focus-visible,
button.settings-secondary-btn:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
}}

button.settings-destructive-btn {{
    background-image: none;
    background-color: {danger_bg};
    color: {danger_fg};
    border: 1px solid {danger_border};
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

button.settings-destructive-btn:hover:not(:disabled) {{
    background-color: #D93025;
    color: #FFFFFF;
    border-color: #D93025;
}}

button.settings-destructive-btn:active:not(:disabled) {{
    background-color: #B7251B;
}}

button.settings-destructive-btn:disabled {{
    opacity: 0.42;
}}

button.settings-destructive-btn:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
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

switch:hover:not(:disabled) {{
    border-color: alpha({accent}, 0.45);
}}

switch:checked {{
    background-image: none;
    background-color: {accent};
    border-color: {accent};
    box-shadow: none;
}}

switch:disabled {{
    opacity: 0.45;
}}

switch:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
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

dropdown > button:hover:not(:disabled) {{
    background-color: {btn_hover};
}}

dropdown > button:active:not(:disabled) {{
    background-color: {btn_active};
}}

dropdown > button:disabled {{
    opacity: 0.45;
    box-shadow: none;
}}

dropdown > button:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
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
    border-radius: 9999px;
    min-width: 18px;
    min-height: 18px;
    padding: 0;
    border: 2px solid transparent;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.16);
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
    color: {ok_fg};
}}

.settings-status-bar.status-error {{
    color: {danger_fg};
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

/* ===================== DESKTOP UI STYLE SWITCHER CARDS ===================== */

.ui-style-grid {{
    padding: 12px;
}}

button.ui-style-card {{
    background-image: none;
    background-color: {seg_track};
    border: 2px solid {card_border};
    border-radius: 12px;
    padding: 9px;
    box-shadow: none;
    transition: background-color 160ms ease-out,
                border-color 160ms ease-out,
                transform 150ms ease-out;
}}

button.ui-style-card:hover {{
    border-color: alpha({accent}, 0.55);
    transform: translateY(-1px);
}}

button.ui-style-card.active {{
    background-color: alpha({accent}, 0.11);
    border: 2px solid {accent};
}}

.ui-style-preview-box {{
    border-radius: 8px;
    border: 1px solid {card_border};
}}

.ui-style-check-badge {{
    background-color: {accent};
    color: #FFFFFF;
    border-radius: 999px;
    padding: 2px 8px;
    font-size: 10px;
    font-weight: 700;
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.28);
}}

.ui-style-card-title {{
    font-size: 13px;
    font-weight: 700;
    color: {fg};
}}

.ui-style-card-subtitle {{
    font-size: 11px;
    color: {muted};
}}

/* ===================== MACOS BLUETOOTH SETTINGS ===================== */

.bt-header-box {{
    margin-top: 2px;
    margin-bottom: 8px;
}}

.bt-header-row {{
    padding: 3px 2px;
}}

.bt-header-title {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg};
}}

.bt-header-sub {{
    font-size: 10.5px;
    color: {muted};
}}

.bt-switch-label {{
    font-size: 12px;
    font-weight: 400;
    color: {fg};
}}

.bt-section-row {{
    margin-top: 10px;
    margin-bottom: 5px;
    margin-left: 3px;
}}

.bt-section-row .settings-section-title {{
    margin-top: 0;
    margin-bottom: 0;
    margin-left: 0;
}}

.bt-device-card {{
    padding: 12px 14px;
}}

.bt-device-tile {{
    padding: 6px 8px;
    border-radius: 10px;
}}

.bt-device-name {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg};
}}

.bt-device-status {{
    font-size: 11px;
    color: {muted};
}}

.bt-battery-text {{
    font-size: 10.5px;
    font-weight: 500;
    color: {muted};
    font-feature-settings: "tnum";
}}

button.bt-tile-btn {{
    background-image: none;
    background-color: {btn_bg};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 6px;
    padding: 2px 12px;
    min-height: 22px;
    min-width: 82px;
    font-size: 11.5px;
    font-weight: 500;
    box-shadow: 0 1px 1px rgba(0, 0, 0, 0.06);
    transition: background-color 110ms ease-out,
                border-color 110ms ease-out;
}}

button.bt-tile-btn:hover {{
    background-color: {row_hover};
    border-color: alpha({accent}, 0.45);
}}

button.bt-tile-btn:active {{
    background-color: {seg_track};
}}

.bt-empty-box {{
    padding: 16px 14px;
}}

.bt-empty-title {{
    font-size: 13px;
    font-weight: 600;
    color: {fg};
}}

.bt-empty-sub {{
    font-size: 11.5px;
    color: {muted};
}}

/* ---- Control Center / Quick Settings Customization ---- */
.cc-item-badge {{
    min-width: 28px;
    min-height: 28px;
    border-radius: 7px;
    color: #FFFFFF;
}}

button.cc-toggle-circle {{
    background-image: none;
    min-width: 22px;
    min-height: 22px;
    padding: 0;
    border-radius: 999px;
    border: none;
    color: #FFFFFF;
    box-shadow: none;
    transition: opacity 120ms ease, transform 120ms ease;
}}

button.cc-toggle-circle.cc-remove {{
    background-image: none;
    background-color: #FF453A;
}}

button.cc-toggle-circle.cc-add {{
    background-image: none;
    background-color: #30D158;
}}

button.cc-toggle-circle:hover {{
    background-image: none;
    opacity: 0.88;
}}

button.cc-toggle-circle:active {{
    background-image: none;
    transform: scale(0.92);
}}

.cc-empty-hint {{
    padding: 12px 14px;
    font-size: 12px;
    color: {muted};
}}

.cc-preset-bar {{
    margin-bottom: 6px;
}}

/* ===================== MACOS PRIVACY & SECURITY SETTINGS ===================== */

button.privacy-nav-row {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    border-radius: 7px;
    padding: 6px 11px;
    min-height: 22px;
    margin: 1px 2px;
    transition: background-color 110ms ease-out;
}}

button.privacy-nav-row:hover {{
    background-color: {row_hover};
}}

button.privacy-nav-row:active {{
    background-color: {btn_active};
}}

button.privacy-nav-row:focus {{
    outline: none;
    box-shadow: none;
}}

button.privacy-nav-row:focus-visible {{
    outline: none;
    box-shadow: inset 0 0 0 2px alpha({accent}, 0.55);
}}

.privacy-nav-icon {{
    color: {muted};
    opacity: 0.90;
    -gtk-icon-style: symbolic;
}}

.privacy-app-icon {{
    border-radius: 5px;
}}

.privacy-app-fallback {{
    color: {muted};
    opacity: 0.85;
    -gtk-icon-style: symbolic;
}}

.privacy-row-meta {{
    font-size: 11.5px;
    color: {muted};
}}

.privacy-chevron {{
    color: {muted};
    opacity: 0.72;
}}

.privacy-status-dot {{
    background-color: {muted};
    opacity: 0.45;
    min-width: 7px;
    min-height: 7px;
    border-radius: 999px;
}}

.privacy-status-dot.ok {{
    background-color: {ok_dot};
    opacity: 1.0;
}}

.privacy-status-dot.warn {{
    background-color: {warn_dot};
    opacity: 1.0;
}}

.privacy-status-dot.off {{
    background-color: {muted};
    opacity: 0.45;
}}

.privacy-status-text {{
    font-size: 11.5px;
    font-weight: 500;
    color: {muted};
}}

.privacy-status-text.ok {{
    color: {ok_fg};
}}

.privacy-status-text.warn {{
    color: {warn_fg};
}}

.privacy-footer-caption {{
    font-size: 11px;
    color: {muted};
    margin: 0 12px 8px 12px;
}}

.privacy-overview-footer {{
    margin: 4px 2px 0 2px;
}}

.privacy-overview-caption {{
    font-size: 11px;
    color: {muted};
    margin-left: 10px;
}}

.privacy-rule-mono {{
    font-family: monospace;
    font-size: 11px;
    color: {fg};
}}

.privacy-error-box {{
    background-color: {danger_bg};
    border: 1px solid {danger_border};
    border-radius: 7px;
    padding: 7px 10px;
    color: {danger_fg};
    font-size: 11.5px;
}}

.privacy-pw-bar > trough {{
    min-height: 5px;
    border-radius: 999px;
}}

.privacy-pw-bar.weak > trough > progress {{
    background-color: #D93025;
}}

.privacy-pw-bar.fair > trough > progress {{
    background-color: {warn_dot};
}}

.privacy-pw-bar.good > trough > progress {{
    background-color: {accent};
}}

.privacy-pw-bar.strong > trough > progress {{
    background-color: {ok_dot};
}}

.privacy-dialog-header {{
    padding-bottom: 4px;
}}

.privacy-dialog-title {{
    font-size: 14px;
    font-weight: 700;
    color: {fg};
}}

.privacy-dialog-sub {{
    font-size: 11.5px;
    color: {muted};
}}

button.privacy-dialog-close {{
    background-image: none;
    background-color: {row_hover};
    color: {muted};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    transition: background-color 110ms ease-out, color 110ms ease-out;
}}

button.privacy-dialog-close:hover {{
    background-color: {btn_active};
    color: {fg};
}}

button.privacy-dialog-close:focus-visible {{
    outline: none;
    box-shadow: 0 0 0 2px alpha({accent}, 0.55);
}}

.privacy-form-label {{
    font-size: 12.5px;
    font-weight: 500;
    color: {fg};
    min-width: 116px;
}}

.privacy-active-dot {{
    background-color: {ok_dot};
    min-width: 7px;
    min-height: 7px;
    border-radius: 999px;
}}
"#
    );

    if is_android_ui_style(ui_style) {
        let m3 = M3TonalPalette::from_accent(accent, light);
        base.push_str(&build_android_m3_css(&m3, light, &font_fam));
    }

    neon_system::portals::scale_css_font_sizes(&base, font_mult)
}

fn build_android_m3_css(m3: &M3TonalPalette, light: bool, font_fam: &str) -> String {
    let surf = &m3.surface;
    let surf_c = &m3.surface_container;
    let surf_ch = &m3.surface_container_high;
    let surf_chh = &m3.surface_container_highest;
    let card_bg = &m3.card_bg;
    let pri = &m3.primary;
    let on_pri = &m3.on_primary;
    let pri_c = &m3.primary_container;
    let on_pri_c = &m3.on_primary_container;
    let sec_c = &m3.secondary_container;
    let on_sec_c = &m3.on_secondary_container;
    let on_surf = &m3.on_surface;
    let on_surf_v = &m3.on_surface_variant;
    let outline = &m3.outline;
    let outline_v = &m3.outline_variant;
    let err_c = &m3.error_container;
    let on_err_c = &m3.on_error_container;
    let nav_chevron_disabled_opacity = if light { "0.60" } else { "0.45" };

    format!(
        r#"
/* ===================== ANDROID MATERIAL 3 EXPRESSIVE (.ui-android) ===================== */

window.neon-settings-window.ui-android {{
    background-color: {surf};
    color: {on_surf};
    font-family: "{font_fam}", "Google Sans", "Roboto", "Inter", "Adwaita Sans", sans-serif;
    font-size: 13px;
}}

window.neon-settings-window.ui-android .settings-sidebar {{
    background-color: {surf_c};
    border-right: 1px solid {outline_v};
    padding: 2px 12px 8px 12px;
}}

window.neon-settings-window.ui-android entry.settings-search,
window.neon-settings-window.ui-android searchentry.settings-search {{
    background-color: {surf_chh};
    color: {on_surf};
    border: 1.5px solid transparent;
    border-radius: 999px;
    padding: 2px 12px;
    min-height: 30px;
    margin: 2px 2px 6px 2px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android searchentry.settings-search:focus-within {{
    border-color: {pri};
    box-shadow: 0 0 0 2px alpha({pri}, 0.24);
}}

window.neon-settings-window.ui-android .settings-nav-list {{
    padding-bottom: 4px;
}}

window.neon-settings-window.ui-android .settings-nav-row {{
    border-radius: 999px;
    padding: 3px 10px;
    margin: 1px 0;
    color: {on_surf};
    font-size: 13px;
    font-weight: 500;
    min-height: 24px;
}}

window.neon-settings-window.ui-android .settings-nav-row:hover {{
    background-color: alpha({on_surf}, 0.08);
    transform: none;
}}

window.neon-settings-window.ui-android .settings-nav-row:selected {{
    background-color: {pri_c};
    border-radius: 999px;
    color: {on_pri_c};
    font-weight: 700;
}}

window.neon-settings-window.ui-android .settings-nav-row:selected label {{
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android .nav-badge {{
    border-radius: 999px;
    min-width: 21px;
    min-height: 21px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android .settings-sidebar-sep-row {{
    background-color: transparent;
    padding: 0;
    margin: 0;
    min-height: 0;
}}

window.neon-settings-window.ui-android .settings-sidebar-sep {{
    background-color: {outline_v};
    margin: 4px 10px;
}}

window.neon-settings-window.ui-android button.settings-about-footer-btn {{
    border-radius: 999px;
    padding: 4px 10px;
    color: {on_surf};
    font-weight: 500;
}}

window.neon-settings-window.ui-android button.settings-about-footer-btn:hover {{
    background-color: alpha({on_surf}, 0.08);
}}

window.neon-settings-window.ui-android button.settings-about-footer-btn.active {{
    background-color: {pri_c};
    color: {on_pri_c};
    font-weight: 700;
}}

window.neon-settings-window.ui-android button.settings-about-footer-btn.active label {{
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android button.settings-profile-card {{
    border-radius: 16px;
    padding: 8px 10px;
}}

window.neon-settings-window.ui-android button.settings-profile-card:hover {{
    background-color: alpha({on_surf}, 0.08);
}}

window.neon-settings-window.ui-android button.settings-profile-card.active {{
    background-color: {pri_c};
}}

window.neon-settings-window.ui-android button.settings-profile-card.active .settings-profile-name,
window.neon-settings-window.ui-android button.settings-profile-card.active .settings-profile-sub {{
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android button.settings-primary-btn {{
    border-radius: 999px;
    background-color: {pri};
    color: {on_pri};
    border: none;
    padding: 5px 16px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android entry.settings-text-entry {{
    border-radius: 10px;
    background-color: {surf_chh};
    border-color: {outline_v};
}}

window.neon-settings-window.ui-android .settings-content-header {{
    background-color: {surf};
    padding: 10px 16px 8px 12px;
    min-height: 36px;
}}

window.neon-settings-window.ui-android button.nav-chevron-btn {{
    color: {on_surf};
    border-radius: 999px;
    min-width: 28px;
    min-height: 28px;
}}

window.neon-settings-window.ui-android button.nav-chevron-btn:hover:not(:disabled) {{
    background-color: alpha({on_surf}, 0.08);
}}

window.neon-settings-window.ui-android button.nav-chevron-btn:disabled {{
    color: {on_surf_v};
    opacity: {nav_chevron_disabled_opacity};
}}

window.neon-settings-window.ui-android .settings-header-title {{
    font-size: 16px;
    font-weight: 700;
    color: {on_surf};
    margin-left: 6px;
}}

window.neon-settings-window.ui-android .settings-content-clamp {{
    padding: 4px 18px 22px 18px;
}}

window.neon-settings-window.ui-android .settings-section-title {{
    font-size: 12.5px;
    font-weight: 700;
    color: {pri};
    margin-top: 14px;
    margin-bottom: 7px;
    margin-left: 6px;
}}

window.neon-settings-window.ui-android .settings-card {{
    background-color: {card_bg};
    border: 1px solid {outline_v};
    border-radius: 24px;
    padding: 4px 0;
    margin-bottom: 12px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android .settings-row {{
    padding: 9px 16px;
    min-height: 28px;
}}

window.neon-settings-window.ui-android .settings-row-sep {{
    background-color: {outline_v};
    margin: 0 18px;
}}

window.neon-settings-window.ui-android .settings-row-title {{
    font-size: 13px;
    font-weight: 600;
    color: {on_surf};
}}

window.neon-settings-window.ui-android .settings-row-desc {{
    font-size: 11.5px;
    color: {on_surf_v};
}}

window.neon-settings-window.ui-android .settings-badge {{
    background-color: {sec_c};
    color: {on_sec_c};
    border-radius: 999px;
    padding: 2px 9px;
    font-weight: 700;
}}

window.neon-settings-window.ui-android button.settings-action-btn {{
    background-image: none;
    background-color: {pri};
    color: {on_pri};
    border: none;
    border-radius: 999px;
    padding: 5px 14px;
    min-height: 26px;
    font-size: 12px;
    font-weight: 700;
    box-shadow: none;
}}

window.neon-settings-window.ui-android button.settings-action-btn:hover {{
    background-color: alpha({pri}, 0.88);
}}

window.neon-settings-window.ui-android button.settings-secondary-btn {{
    background-image: none;
    background-color: {sec_c};
    color: {on_sec_c};
    border: none;
    border-radius: 999px;
    padding: 5px 14px;
    min-height: 26px;
    font-size: 12px;
    font-weight: 600;
    box-shadow: none;
}}

window.neon-settings-window.ui-android button.settings-secondary-btn:hover {{
    background-color: {pri_c};
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android button.settings-destructive-btn {{
    background-image: none;
    background-color: {err_c};
    color: {on_err_c};
    border: none;
    border-radius: 999px;
    padding: 5px 14px;
    min-height: 26px;
    font-size: 12px;
    font-weight: 700;
    box-shadow: none;
}}

window.neon-settings-window.ui-android button.settings-destructive-btn:hover {{
    background-color: #D93025;
    color: #FFFFFF;
}}

window.neon-settings-window.ui-android switch {{
    background-image: none;
    background-color: {surf_chh};
    border: 2px solid {outline};
    border-radius: 999px;
    min-width: 44px;
    min-height: 26px;
    padding: 2px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android switch:hover {{
    border-color: {pri};
}}

window.neon-settings-window.ui-android switch:checked {{
    background-color: {pri};
    border-color: {pri};
}}

window.neon-settings-window.ui-android switch > slider {{
    background-color: {outline};
    min-width: 14px;
    min-height: 14px;
    margin: 2px;
    border-radius: 999px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android switch:checked > slider {{
    background-color: {on_pri};
    min-width: 18px;
    min-height: 18px;
    margin: 0;
    box-shadow: none;
}}

window.neon-settings-window.ui-android dropdown > button {{
    background-image: none;
    background-color: {sec_c};
    color: {on_sec_c};
    border: none;
    border-radius: 999px;
    padding: 4px 13px;
    min-height: 26px;
    font-size: 12px;
    font-weight: 600;
    box-shadow: none;
}}

window.neon-settings-window.ui-android dropdown > button:hover {{
    background-color: {pri_c};
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android .settings-seg-track {{
    background-color: {surf_chh};
    border: none;
    border-radius: 999px;
    padding: 3px;
}}

window.neon-settings-window.ui-android button.settings-seg-btn {{
    border-radius: 999px;
    padding: 4px 12px;
    min-height: 22px;
    color: {on_surf_v};
    font-weight: 600;
}}

window.neon-settings-window.ui-android button.settings-seg-btn.active {{
    background-color: {pri_c};
    color: {on_pri_c};
    border-radius: 999px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android scale > trough,
window.neon-settings-window.ui-android scale.settings-scale > trough {{
    background-color: {surf_chh};
    border-radius: 999px;
    min-height: 10px;
}}

window.neon-settings-window.ui-android scale > trough > highlight,
window.neon-settings-window.ui-android scale.settings-scale > trough > highlight {{
    background-color: {pri};
    border-radius: 999px;
}}

window.neon-settings-window.ui-android scale > trough > slider,
window.neon-settings-window.ui-android scale.settings-scale > trough > slider {{
    background-color: {pri};
    border: 2px solid {card_bg};
    border-radius: 999px;
    min-width: 6px;
    min-height: 20px;
    margin: -5px 0;
    box-shadow: none;
}}

window.neon-settings-window.ui-android scale > value,
window.neon-settings-window.ui-android scale.settings-scale > value {{
    color: {on_surf_v};
    font-weight: 600;
}}

window.neon-settings-window.ui-android progressbar > trough {{
    background-color: {surf_chh};
    min-height: 8px;
}}

window.neon-settings-window.ui-android progressbar > trough > progress {{
    background-color: {pri};
    min-height: 8px;
}}

window.neon-settings-window.ui-android button.ui-style-card {{
    background-color: {surf_c};
    border: 2px solid {outline_v};
    border-radius: 20px;
    padding: 10px;
}}

window.neon-settings-window.ui-android button.ui-style-card:hover {{
    border-color: {pri};
}}

window.neon-settings-window.ui-android button.ui-style-card.active {{
    background-color: {pri_c};
    border: 2px solid {pri};
}}

window.neon-settings-window.ui-android button.ui-style-card.active .ui-style-card-title {{
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android button.ui-style-card.active .ui-style-card-subtitle {{
    color: alpha({on_pri_c}, 0.84);
}}

window.neon-settings-window.ui-android .ui-style-preview-box {{
    border-radius: 14px;
    border: 1px solid {outline_v};
}}

window.neon-settings-window.ui-android .ui-style-check-badge {{
    background-color: {pri};
    color: {on_pri};
}}

window.neon-settings-window.ui-android button.style-preview-btn.active .style-preview-frame {{
    border-color: {pri};
}}

window.neon-settings-window.ui-android button.wp-thumb-btn {{
    background-color: {surf_chh};
    border-radius: 14px;
}}

window.neon-settings-window.ui-android button.wp-thumb-btn.active {{
    border-color: {pri};
}}

window.neon-settings-window.ui-android button.bt-tile-btn {{
    background-color: {surf_chh};
    color: {on_surf};
    border: 1px solid {outline_v};
    border-radius: 999px;
    box-shadow: none;
}}

window.neon-settings-window.ui-android button.bt-tile-btn:hover {{
    background-color: {pri_c};
    color: {on_pri_c};
    border-color: transparent;
}}

window.neon-settings-window.ui-android .cc-item-badge {{
    border-radius: 999px;
}}

window.neon-settings-window.ui-android button.cc-toggle-circle {{
    background-image: none;
    min-width: 26px;
    min-height: 26px;
}}

window.neon-settings-window.ui-android button.cc-toggle-circle.cc-remove {{
    background-image: none;
    background-color: {err_c};
    color: {on_err_c};
}}

window.neon-settings-window.ui-android button.cc-toggle-circle.cc-add {{
    background-image: none;
    background-color: {pri_c};
    color: {on_pri_c};
}}

window.neon-settings-window.ui-android .settings-status-bar {{
    background-color: {surf_c};
    border-top: 1px solid {outline_v};
    color: {on_surf_v};
}}

window.neon-settings-window.ui-android button.search-hit-btn {{
    border-radius: 16px;
    color: {on_surf};
}}

window.neon-settings-window.ui-android button.search-hit-btn:hover {{
    background-color: alpha({on_surf}, 0.08);
}}

window.neon-settings-window.ui-android button.settings-action-btn:disabled,
window.neon-settings-window.ui-android button.settings-secondary-btn:disabled,
window.neon-settings-window.ui-android button.settings-destructive-btn:disabled,
window.neon-settings-window.ui-android button.settings-primary-btn:disabled {{
    background-color: {surf_chh};
    border-color: {outline_v};
    color: {on_surf_v};
    opacity: 0.72;
    box-shadow: none;
}}

window.neon-settings-window.ui-android button.privacy-nav-row {{
    border-radius: 16px;
    padding: 9px 14px;
}}

window.neon-settings-window.ui-android button.privacy-nav-row:hover {{
    background-color: alpha({on_surf}, 0.07);
}}

window.neon-settings-window.ui-android .privacy-nav-icon,
window.neon-settings-window.ui-android .privacy-app-fallback,
window.neon-settings-window.ui-android .privacy-footer-caption,
window.neon-settings-window.ui-android .privacy-overview-caption,
window.neon-settings-window.ui-android .privacy-row-meta {{
    color: {on_surf_v};
}}

window.neon-settings-window.ui-android .privacy-form-label,
window.neon-settings-window.ui-android .privacy-dialog-title {{
    color: {on_surf};
}}

window.neon-settings-window.ui-android button.privacy-dialog-close {{
    background-color: {surf_chh};
    color: {on_surf_v};
}}

popover > contents,
popover.menu > contents {{
    background-color: {surf_ch};
    color: {on_surf};
    border: 1px solid {outline_v};
    border-radius: 18px;
    padding: 6px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.24);
}}

popover.menu modelbutton,
popover listview > row {{
    border-radius: 999px;
    padding: 4px 12px;
    color: {on_surf};
}}

popover.menu modelbutton:hover,
popover listview > row:hover,
popover listview > row:selected {{
    background-color: {pri_c};
    color: {on_pri_c};
}}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_detect_ui_style() {
        assert_eq!(normalize_ui_style_local("macos"), "macos");
        assert_eq!(normalize_ui_style_local("MACOS"), "macos");
        assert_eq!(normalize_ui_style_local(""), "macos");
        assert_eq!(normalize_ui_style_local("android"), "android");
        assert_eq!(normalize_ui_style_local("Android"), "android");
        assert_eq!(normalize_ui_style_local("material"), "android");
        assert_eq!(normalize_ui_style_local("material_you"), "android");

        assert!(!is_android_ui_style("macos"));
        assert!(is_android_ui_style("android"));
    }

    #[test]
    fn macos_css_preserves_macos_styling_without_android_overrides() {
        let dark_css = build_css(false, "#0A84FF", "macos");
        assert!(dark_css.contains("window.neon-settings-window"));
        assert!(dark_css.contains("border-radius: 9px;"));
        assert!(dark_css.contains("button.ui-style-card"));
        assert!(!dark_css.contains("window.neon-settings-window.ui-android"));

        let light_css = build_css(true, "#AF52DE", "macos");
        assert!(light_css.contains("#F5F5F7"));
        assert!(light_css.contains("#AF52DE"));
        assert!(!light_css.contains("window.neon-settings-window.ui-android"));
    }

    #[test]
    fn android_css_includes_m3_expressive_rules_and_accent_derived_palette() {
        let blue_dark = build_css(false, "#0A84FF", "android");
        let rose_dark = build_css(false, "#FF375F", "android");
        let blue_light = build_css(true, "#0A84FF", "android");

        assert!(blue_dark.contains("window.neon-settings-window.ui-android"));
        assert!(blue_dark.contains("border-radius: 24px;"));
        assert!(blue_dark.contains("border-radius: 999px;"));
        assert!(blue_light.contains("window.neon-settings-window.ui-android"));
        assert!(blue_light.contains("border-radius: 24px;"));
        assert!(blue_light.contains(".settings-sidebar-sep-row"));
        assert!(blue_light.contains("button.nav-chevron-btn:disabled"));
        assert!(blue_light.contains("opacity: 0.60;"));
        assert!(blue_dark.contains("opacity: 0.45;"));

        let p_blue_dark = M3TonalPalette::from_accent("#0A84FF", false);
        let p_rose_dark = M3TonalPalette::from_accent("#FF375F", false);
        let p_blue_light = M3TonalPalette::from_accent("#0A84FF", true);

        assert_ne!(p_blue_dark.primary_container, p_rose_dark.primary_container);
        assert_ne!(p_blue_dark.surface_container, p_blue_light.surface_container);
        assert!(blue_dark.contains(&p_blue_dark.surface_container));
        assert!(blue_dark.contains(&p_blue_dark.primary_container));
        assert!(rose_dark.contains(&p_rose_dark.primary_container));
        assert!(blue_light.contains(&p_blue_light.surface_container));
        assert!(blue_light.contains(&p_blue_light.primary_container));
    }

    #[test]
    fn build_css_with_font_applies_family_and_scales_font_sizes() {
        let base = build_css_with_font(true, "#0A84FF", "macos", "Inter", 11, 1.0);
        let scaled_mac = build_css_with_font(true, "#0A84FF", "macos", "Ubuntu", 14, 1.2);
        let scaled_android = build_css_with_font(false, "#0A84FF", "android", "Roboto", 14, 1.2);

        assert!(base.contains(r#"font-family: "Inter","#));
        assert!(base.contains("font-size: 13px;"));

        assert!(scaled_mac.contains(r#"font-family: "Ubuntu","#));
        assert!(!scaled_mac.contains("font-size: 13px;"));
        assert!(scaled_mac.contains("font-size: 20px;"));

        assert!(scaled_android.contains(r#"font-family: "Roboto", "Google Sans""#));
        assert!(!scaled_android.contains("font-size: 13px;"));
    }
}
