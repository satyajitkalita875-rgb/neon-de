//! Android 16 / Material 3 Expressive ("Material You") Dynamic Tonal Palette Generator
//! and CSS Theme Engine for `neon-shell`.
//!
//! Included via `#[path = "android_style.rs"] mod android_style;` from `style.rs`.
//! Generates an authentic, vibrant Material You tonal color system seeded from
//! `appearance.accent_color` using perceptual OKLCH color math (both Light and Dark modes,
//! plus High Contrast accessibility) with zero macOS specular glass sheen.

use neon_ipc::AppearanceInfo;

/// Motion curve & scaled duration tokens passed from `style.rs`.
pub struct AndroidMotionTokens<'a> {
    pub m3_fast_sp: &'a str,
    pub m3_def_sp: &'a str,
    pub m3_fast_fx: &'a str,
    pub m3_def_fx: &'a str,
    pub m3_slow_fx: &'a str,
    pub d_fast_sp: u32,
    pub d_def_sp: u32,
    pub d_fast_fx: u32,
    pub d_def_fx: u32,
    pub d_slow_fx: u32,
    pub d_dock_sp: u32,
    pub d_dock_fx: u32,
}

/// Complete Material 3 Expressive tonal color scheme derived from a single accent seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3TonalPalette {
    pub surface: String,
    pub surface_container_lowest: String,
    pub surface_container_low: String,
    pub surface_container: String,
    pub surface_container_high: String,
    pub surface_container_highest: String,
    pub primary: String,
    pub on_primary: String,
    pub primary_container: String,
    pub on_primary_container: String,
    pub secondary_container: String,
    pub on_secondary_container: String,
    pub tertiary_container: String,
    pub on_tertiary_container: String,
    pub error: String,
    pub on_error: String,
    pub error_container: String,
    pub on_error_container: String,
    pub on_surface: String,
    pub on_surface_variant: String,
    pub outline: String,
    pub outline_variant: String,
}

impl M3TonalPalette {
    /// Generates an authentic Material 3 Expressive tonal palette from `accent_hex`.
    ///
    /// Uses OKLCH perceptual lightness & hue-preserving chroma gamut mapping so every
    /// accent seed (from cool blues to vivid purples, greens, oranges, pinks, or yellows)
    /// yields balanced tonal elevation steps and WCAG AA/AAA text contrast in both
    /// Light and Dark modes.
    pub fn from_seed(accent_hex: &str, is_light: bool, high_contrast: bool) -> Self {
        let seed_rgb = parse_hex_rgb_fallback(accent_hex);
        let (_seed_l, seed_c, raw_h) = srgb_to_oklch(seed_rgb);

        // Achromatic seeds fall back to Google Pixel Expressive Blue hue (255 deg) with subtle chroma.
        let is_achromatic = seed_c < 0.018;
        let hue = if is_achromatic { 255.0 } else { raw_h };
        let tertiary_hue = (hue + 60.0) % 360.0;
        let error_hue = 25.0; // Material crimson-red hue

        // Expressive chroma scaling: richer than early pastel M3 while staying harmonious.
        let primary_c = if is_achromatic {
            0.055
        } else {
            (seed_c * 1.05).clamp(0.10, 0.19)
        };
        let secondary_c = if is_achromatic { 0.020 } else { 0.048 };
        let tertiary_c = if is_achromatic { 0.040 } else { 0.088 };
        let neutral_c = if is_achromatic { 0.005 } else { 0.012 };
        let neutral_var_c = if is_achromatic { 0.008 } else { 0.022 };

        if is_light {
            let surface = oklch_to_hex(0.985, neutral_c * 0.65, hue);
            let surface_container_lowest = "#FFFFFF".to_string();
            let surface_container_low = oklch_to_hex(0.974, neutral_c * 0.80, hue);
            let surface_container = oklch_to_hex(0.962, neutral_c * 0.95, hue);
            let surface_container_high = oklch_to_hex(0.912, neutral_c * 1.25, hue);
            let surface_container_highest = oklch_to_hex(0.858, neutral_c * 1.35, hue);

            let primary = oklch_to_hex(
                if high_contrast { 0.42 } else { 0.49 },
                primary_c,
                hue,
            );
            let on_primary = "#FFFFFF".to_string();

            let primary_container = oklch_to_hex(
                if high_contrast { 0.83 } else { 0.88 },
                (primary_c * 0.58).clamp(0.050, 0.100),
                hue,
            );
            let on_primary_container = oklch_to_hex(0.21, (primary_c * 0.45).min(0.08), hue);

            let secondary_container = oklch_to_hex(
                if high_contrast { 0.84 } else { 0.885 },
                secondary_c,
                hue,
            );
            let on_secondary_container = oklch_to_hex(0.22, secondary_c * 0.85, hue);

            let tertiary_container = oklch_to_hex(0.89, tertiary_c * 0.72, tertiary_hue);
            let on_tertiary_container = oklch_to_hex(0.22, tertiary_c * 0.70, tertiary_hue);

            let error = oklch_to_hex(if high_contrast { 0.44 } else { 0.51 }, 0.18, error_hue);
            let on_error = "#FFFFFF".to_string();
            let error_container = oklch_to_hex(0.90, 0.078, error_hue);
            let on_error_container = oklch_to_hex(0.26, 0.11, error_hue);

            let on_surface = if high_contrast {
                "#080B10".to_string()
            } else {
                oklch_to_hex(0.20, neutral_c, hue)
            };
            let on_surface_variant = if high_contrast {
                oklch_to_hex(0.28, neutral_var_c, hue)
            } else {
                oklch_to_hex(0.40, neutral_var_c, hue)
            };
            let outline = oklch_to_hex(if high_contrast { 0.36 } else { 0.54 }, neutral_var_c, hue);
            let outline_variant = oklch_to_hex(
                if high_contrast { 0.46 } else { 0.78 },
                neutral_var_c,
                hue,
            );

            Self {
                surface,
                surface_container_lowest,
                surface_container_low,
                surface_container,
                surface_container_high,
                surface_container_highest,
                primary,
                on_primary,
                primary_container,
                on_primary_container,
                secondary_container,
                on_secondary_container,
                tertiary_container,
                on_tertiary_container,
                error,
                on_error,
                error_container,
                on_error_container,
                on_surface,
                on_surface_variant,
                outline,
                outline_variant,
            }
        } else {
            // Material 3 Expressive Dark Mode tonal elevation ladder
            let surface = oklch_to_hex(0.175, neutral_c, hue);
            let surface_container_lowest = oklch_to_hex(0.140, neutral_c * 0.85, hue);
            let surface_container_low = oklch_to_hex(0.205, neutral_c, hue);
            let surface_container = oklch_to_hex(0.228, neutral_c * 1.05, hue);
            let surface_container_high = oklch_to_hex(0.268, neutral_c * 1.15, hue);
            let surface_container_highest = oklch_to_hex(0.315, neutral_c * 1.25, hue);

            let primary = oklch_to_hex(
                if high_contrast { 0.86 } else { 0.81 },
                (primary_c * 0.82).clamp(0.085, 0.145),
                hue,
            );
            let on_primary = oklch_to_hex(0.23, (primary_c * 0.48).min(0.075), hue);

            let primary_container = oklch_to_hex(
                if high_contrast { 0.42 } else { 0.37 },
                (primary_c * 0.78).clamp(0.085, 0.135),
                hue,
            );
            let on_primary_container = oklch_to_hex(0.93, (primary_c * 0.32).min(0.055), hue);

            let secondary_container = oklch_to_hex(
                if high_contrast { 0.40 } else { 0.355 },
                secondary_c,
                hue,
            );
            let on_secondary_container = oklch_to_hex(0.93, secondary_c * 0.65, hue);

            let tertiary_container = oklch_to_hex(0.365, tertiary_c * 0.85, tertiary_hue);
            let on_tertiary_container = oklch_to_hex(0.93, tertiary_c * 0.45, tertiary_hue);

            let error = oklch_to_hex(if high_contrast { 0.82 } else { 0.76 }, 0.14, error_hue);
            let on_error = oklch_to_hex(0.23, 0.08, error_hue);
            let error_container = oklch_to_hex(0.36, 0.125, error_hue);
            let on_error_container = oklch_to_hex(0.93, 0.045, error_hue);

            let on_surface = if high_contrast {
                "#FFFFFF".to_string()
            } else {
                oklch_to_hex(0.925, neutral_c * 0.8, hue)
            };
            let on_surface_variant = if high_contrast {
                oklch_to_hex(0.86, neutral_var_c, hue)
            } else {
                oklch_to_hex(0.785, neutral_var_c, hue)
            };
            let outline = oklch_to_hex(if high_contrast { 0.78 } else { 0.62 }, neutral_var_c, hue);
            let outline_variant = oklch_to_hex(
                if high_contrast { 0.64 } else { 0.35 },
                neutral_var_c,
                hue,
            );

            Self {
                surface,
                surface_container_lowest,
                surface_container_low,
                surface_container,
                surface_container_high,
                surface_container_highest,
                primary,
                on_primary,
                primary_container,
                on_primary_container,
                secondary_container,
                on_secondary_container,
                tertiary_container,
                on_tertiary_container,
                error,
                on_error,
                error_container,
                on_error_container,
                on_surface,
                on_surface_variant,
                outline,
                outline_variant,
            }
        }
    }
}

/// Builds the complete Android 16 / Material 3 Expressive CSS stylesheet appended after
/// macOS base rules when `appearance.ui_style == "android"`.
pub fn build_android_css(appearance: &AppearanceInfo, motion: &AndroidMotionTokens<'_>) -> String {
    let is_light = appearance.theme == "neon_light" || appearance.theme == "light";
    let high_contrast = appearance.high_contrast;
    let p = M3TonalPalette::from_seed(&appearance.accent_color, is_light, high_contrast);

    // Authentic Material You tonal containers: solid or very softly frosted, ZERO macOS glass rims.
    let shade_alpha = if high_contrast { 1.0 } else { 0.97 };
    let bar_alpha = if high_contrast { 1.0 } else { 0.94 };
    let dock_alpha = if high_contrast { 1.0 } else { 0.96 };

    let shade_bg = if is_light {
        hex_to_rgba(&p.surface_container, shade_alpha)
    } else {
        hex_to_rgba(&p.surface_container_low, shade_alpha)
    };
    let status_bar_bg = hex_to_rgba(&p.surface, bar_alpha);
    let dock_capsule_bg = hex_to_rgba(&p.surface_container, dock_alpha);

    let primary_container_hover = mix_hex(&p.primary_container, &p.on_primary_container, 0.08);
    let secondary_container_hover = mix_hex(&p.secondary_container, &p.on_secondary_container, 0.08);
    let tertiary_container_hover = mix_hex(&p.tertiary_container, &p.on_tertiary_container, 0.08);
    let error_container_hover = mix_hex(&p.error_container, &p.on_error_container, 0.08);
    let primary_hover = mix_hex(&p.primary, &p.on_primary, 0.08);
    let error_hover = mix_hex(&p.error, &p.on_error, 0.08);

    // Clean M3 tonal elevation shadows (no specular glass inset borders!)
    let (card_shadow, dock_shadow, toast_shadow, pm_scrim, sl_backdrop) = if is_light {
        (
            "0 10px 30px rgba(15, 23, 42, 0.14), 0 2px 8px rgba(15, 23, 42, 0.08)",
            "0 8px 24px rgba(15, 23, 42, 0.14), 0 2px 6px rgba(15, 23, 42, 0.07)",
            "0 8px 22px rgba(15, 23, 42, 0.13), 0 2px 6px rgba(15, 23, 42, 0.07)",
            if high_contrast {
                "rgba(15, 23, 42, 0.56)"
            } else {
                "rgba(15, 23, 42, 0.30)"
            },
            "rgba(15, 23, 42, 0.18)",
        )
    } else {
        (
            "0 14px 36px rgba(0, 0, 0, 0.44), 0 3px 10px rgba(0, 0, 0, 0.24)",
            "0 10px 28px rgba(0, 0, 0, 0.42), 0 2px 8px rgba(0, 0, 0, 0.22)",
            "0 10px 26px rgba(0, 0, 0, 0.38), 0 2px 6px rgba(0, 0, 0, 0.20)",
            if high_contrast {
                "rgba(0, 0, 0, 0.78)"
            } else {
                "rgba(0, 0, 0, 0.54)"
            },
            "rgba(0, 0, 0, 0.34)",
        )
    };

    let tile_border = if high_contrast {
        p.outline.clone()
    } else if is_light {
        hex_to_rgba(&p.outline_variant, 0.72)
    } else {
        "transparent".to_string()
    };
    let card_border = if high_contrast {
        p.outline.as_str()
    } else {
        p.outline_variant.as_str()
    };
    let drawer_btn_border = if high_contrast {
        p.outline.clone()
    } else if is_light {
        hex_to_rgba(&p.primary, 0.24)
    } else {
        "transparent".to_string()
    };
    let dock_dot_running = if is_light {
        hex_to_rgba(&p.on_surface, 0.58)
    } else {
        p.on_surface_variant.clone()
    };
    let dock_item_focused_bg = if is_light {
        hex_to_rgba(&p.primary, 0.14)
    } else {
        p.secondary_container.clone()
    };
    // Dedicated dark-theme Material You palette for the deep Live Updates capsule so
    // white icons, waveforms, and accent chips keep >10:1 contrast in Light & Dark modes.
    let island_p = if is_light {
        M3TonalPalette::from_seed(&appearance.accent_color, false, high_contrast)
    } else {
        p.clone()
    };
    let island_primary = &island_p.primary;
    let island_primary_container = &island_p.primary_container;
    let island_on_primary_container = &island_p.on_primary_container;
    let island_surface_high = &island_p.surface_container_high;

    let m3_fast_sp = motion.m3_fast_sp;
    let m3_def_sp = motion.m3_def_sp;
    let m3_fast_fx = motion.m3_fast_fx;
    let m3_def_fx = motion.m3_def_fx;
    let m3_slow_fx = motion.m3_slow_fx;
    let d_fast_sp = motion.d_fast_sp;
    let d_def_sp = motion.d_def_sp;
    let d_fast_fx = motion.d_fast_fx;
    let d_def_fx = motion.d_def_fx;
    let d_slow_fx = motion.d_slow_fx;
    let _d_dock_sp = motion.d_dock_sp;
    let d_dock_fx = motion.d_dock_fx;

    let surface = &p.surface;
    let surface_container_lowest = &p.surface_container_lowest;
    let surface_container_low = &p.surface_container_low;
    let surface_container = &p.surface_container;
    let surface_container_high = &p.surface_container_high;
    let surface_container_highest = &p.surface_container_highest;
    let primary = &p.primary;
    let on_primary = &p.on_primary;
    let primary_container = &p.primary_container;
    let on_primary_container = &p.on_primary_container;
    let secondary_container = &p.secondary_container;
    let on_secondary_container = &p.on_secondary_container;
    let tertiary_container = &p.tertiary_container;
    let on_tertiary_container = &p.on_tertiary_container;
    let error = &p.error;
    let on_error = &p.on_error;
    let error_container = &p.error_container;
    let on_error_container = &p.on_error_container;
    let on_surface = &p.on_surface;
    let on_surface_variant = &p.on_surface_variant;
    let outline = &p.outline;
    let outline_variant = &p.outline_variant;

    format!(
        r#"
/* =========================================================================
 * ANDROID 16 / MATERIAL 3 EXPRESSIVE ("MATERIAL YOU") VISUAL DESIGN SYSTEM
 * Dynamic OKLCH tonal surfaces, shape morphing (28px pills <-> 16px squircles),
 * thick M3 Expressive pill sliders with handle gap, bold typography, zero glass sheen.
 * ========================================================================= */

/* ===================== 1. ANDROID QUICK SETTINGS SHADE ===================== */

.neon-qs-panel-card.ui-android,
.ui-android .neon-qs-panel-card,
.neon-qs-card.ui-android,
.ui-android .neon-qs-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    padding: 14px;
    box-shadow: none;
    color: {on_surface};
    text-shadow: none;
}}

.neon-qs-panel-card.ui-android button,
.neon-qs-panel-card.ui-android button:hover,
.neon-qs-panel-card.ui-android button:active,
.neon-qs-panel-card.ui-android button:focus,
.neon-qs-panel-card.ui-android button:focus-visible,
.ui-android .neon-qs-panel-card button,
.ui-android .neon-qs-panel-card button:hover,
.ui-android .neon-qs-panel-card button:active,
.ui-android .neon-qs-panel-card button:focus,
.ui-android .neon-qs-panel-card button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.neon-android-qs-page {{
    background-color: transparent;
    background-image: none;
    padding: 2px;
    color: {on_surface};
}}

.neon-qs-panel-card.ui-android scrolledwindow,
.ui-android .neon-qs-panel-card scrolledwindow {{
    background-color: transparent;
}}

.neon-qs-panel-card.ui-android scrolledwindow > scrollbar,
.ui-android .neon-qs-panel-card scrolledwindow > scrollbar {{
    background-color: transparent;
    border: none;
}}

.neon-qs-panel-card.ui-android scrolledwindow > scrollbar slider,
.ui-android .neon-qs-panel-card scrolledwindow > scrollbar slider {{
    background-color: {outline_variant};
    border-radius: 999px;
    min-width: 4px;
    min-height: 24px;
    margin: 2px;
}}

.neon-android-qs-header {{
    padding: 2px 4px 6px 4px;
}}

.neon-android-qs-clock {{
    font-size: 22px;
    font-weight: 800;
    letter-spacing: -0.45px;
    color: {on_surface};
    font-feature-settings: "tnum";
}}

.neon-android-qs-date {{
    font-size: 12px;
    font-weight: 600;
    color: {on_surface_variant};
}}

.neon-android-qs-battery-pill {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 999px;
    padding: 5px 12px;
    min-height: 30px;
    color: {on_surface};
    font-size: 12px;
    font-weight: 700;
    font-feature-settings: "tnum";
    box-shadow: none;
}}

button.neon-android-qs-circle-action {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 17px;
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    margin: 0;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-circle-action:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border-radius: 14px;
}}

button.neon-android-qs-circle-action:active {{
    transform: scale(0.92);
    border-radius: 12px;
}}

/* Expressive Thick Pill Brightness & Volume Sliders (26px-28px track + vertical handle with gap) */
.neon-android-qs-slider-card {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 24px;
    padding: 8px 14px;
    box-shadow: none;
    color: {on_surface};
}}

.neon-android-qs-slider-wrap {{
    background-color: transparent;
    background-image: none;
    padding: 2px 0;
}}

.neon-android-qs-slider-icon {{
    color: {on_surface_variant};
}}

.neon-android-qs-slider-pct {{
    font-size: 12px;
    font-weight: 700;
    color: {on_surface_variant};
    font-feature-settings: "tnum";
    min-width: 34px;
}}

scale.neon-android-slider,
.ui-android scale.neon-cc-slider {{
    padding: 5px 0;
    min-height: 36px;
}}

scale.neon-android-slider > trough,
.ui-android scale.neon-cc-slider > trough {{
    background-color: {surface_container_highest};
    background-image: none;
    border: none;
    border-radius: 999px;
    min-width: 0;
    min-height: 26px;
    margin: 0;
    padding: 0;
    box-shadow: none;
}}

scale.neon-android-slider > trough > highlight,
.ui-android scale.neon-cc-slider > trough > highlight {{
    background-color: {primary};
    background-image: none;
    border: none;
    border-radius: 999px;
    min-width: 0;
    min-height: 26px;
    margin: 0;
    padding: 0;
    box-shadow: none;
}}

scale.neon-android-slider > trough > slider,
.ui-android scale.neon-cc-slider > trough > slider {{
    background-color: {primary};
    background-image: none;
    border: 3px solid {surface_container};
    border-radius: 999px;
    min-width: 6px;
    min-height: 34px;
    margin: -4px 0;
    padding: 0;
    box-shadow: none;
    transition: transform {d_fast_sp}ms {m3_fast_sp},
                background-color {d_fast_fx}ms {m3_fast_fx};
}}

.neon-android-qs-slider-card scale.neon-android-slider > trough > slider,
.neon-android-qs-audio-card scale.neon-android-slider > trough > slider,
.ui-android .neon-qs-inner-card scale.neon-cc-slider > trough > slider {{
    border-color: {surface_container_high};
}}

scale.neon-android-slider:hover > trough > slider,
.ui-android scale.neon-cc-slider:hover > trough > slider {{
    background-color: {primary_hover};
    transform: scaleY(1.06);
}}

scale.neon-android-slider:active > trough > slider,
.ui-android scale.neon-cc-slider:active > trough > slider {{
    min-width: 5px;
    transform: scaleY(1.10);
}}

/* 2-Column Material 3 Expressive Tile Grid (28px Pill <-> 16px Expressive Squircle Morph) */
.neon-android-qs-grid {{
    padding: 0;
}}

button.neon-android-qs-tile,
.neon-android-qs-split-tile {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 28px;
    color: {on_surface};
    transition: background-color {d_def_fx}ms {m3_def_fx},
                color {d_def_fx}ms {m3_def_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

/* GTK4 min-height is content-box: 40px + 16px vertical padding + 2px border == 58px,
   matching .neon-android-qs-split-tile (56px + 0px padding + 2px border == 58px). */
.neon-android-qs-split-tile {{
    min-height: 56px;
}}

button.neon-android-qs-tile {{
    min-height: 40px;
    padding: 8px 14px;
}}

button.neon-android-qs-tile:hover,
.neon-android-qs-split-tile:hover {{
    background-color: {surface_container_highest};
}}

button.neon-android-qs-tile:active,
.neon-android-qs-split-tile:active {{
    transform: scale(0.965);
    border-radius: 18px;
}}

button.neon-android-qs-tile.active,
.neon-android-qs-split-tile.active {{
    background-color: {primary_container};
    background-image: none;
    border-color: transparent;
    border-radius: 16px;
    color: {on_primary_container};
    box-shadow: none;
}}

button.neon-android-qs-tile.active:hover,
.neon-android-qs-split-tile.active:hover {{
    background-color: {primary_container_hover};
}}

button.neon-android-qs-tile.secondary-active,
.neon-android-qs-split-tile.secondary-active {{
    background-color: {secondary_container};
    border-radius: 16px;
    color: {on_secondary_container};
}}

button.neon-android-qs-tile.tertiary-active,
.neon-android-qs-split-tile.tertiary-active {{
    background-color: {tertiary_container};
    border-radius: 16px;
    color: {on_tertiary_container};
}}

button.neon-android-qs-tile.dropdown-open,
.neon-android-qs-split-tile.dropdown-open {{
    border-radius: 20px;
    border-color: alpha({primary}, 0.55);
}}

button.neon-android-qs-tile-main {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 28px 0 0 28px;
    padding: 8px 6px 8px 14px;
    color: inherit;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-android-qs-split-tile.active button.neon-android-qs-tile-main {{
    border-radius: 16px 0 0 16px;
    color: {on_primary_container};
}}

.neon-android-qs-split-tile.dropdown-open button.neon-android-qs-tile-main {{
    border-radius: 20px 0 0 20px;
}}

button.neon-android-qs-tile-main:hover {{
    background-color: alpha({on_surface}, 0.06);
}}

.neon-android-qs-split-tile.active button.neon-android-qs-tile-main:hover {{
    background-color: alpha({on_primary_container}, 0.08);
}}

.neon-android-qs-split-tile .neon-qs-split-sep {{
    background-color: {outline_variant};
    min-width: 1px;
    margin: 12px 0;
}}

.neon-android-qs-split-tile.active .neon-qs-split-sep {{
    background-color: alpha({on_primary_container}, 0.24);
}}

button.neon-android-qs-tile-arrow {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 0 28px 28px 0;
    min-width: 34px;
    padding: 0 10px;
    color: inherit;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-android-qs-split-tile.active button.neon-android-qs-tile-arrow {{
    border-radius: 0 16px 16px 0;
    color: {on_primary_container};
}}

.neon-android-qs-split-tile.dropdown-open button.neon-android-qs-tile-arrow {{
    border-radius: 0 20px 20px 0;
    background-color: alpha({on_surface}, 0.08);
}}

.neon-android-qs-split-tile.active.dropdown-open button.neon-android-qs-tile-arrow {{
    background-color: alpha({on_primary_container}, 0.12);
}}

button.neon-android-qs-tile-arrow:hover {{
    background-color: alpha({on_surface}, 0.08);
}}

button.neon-android-qs-tile-arrow:active {{
    transform: scale(0.92);
}}

.neon-android-qs-tile-icon {{
    color: {on_surface};
}}

.neon-android-qs-tile-title {{
    font-size: 12.5px;
    font-weight: 700;
    letter-spacing: -0.1px;
    color: {on_surface};
}}

.neon-android-qs-tile-sub {{
    font-size: 10.5px;
    font-weight: 500;
    color: {on_surface_variant};
}}

.neon-android-qs-tile-chevron {{
    color: {on_surface_variant};
    transform: rotate(0deg);
    transition: transform {d_fast_fx}ms {m3_fast_fx};
}}

.neon-android-qs-tile-chevron.expanded {{
    transform: rotate(180deg);
}}

button.neon-android-qs-tile.active .neon-android-qs-tile-icon,
button.neon-android-qs-tile.active .neon-android-qs-tile-title,
button.neon-android-qs-tile.active .neon-android-qs-tile-chevron,
.neon-android-qs-split-tile.active .neon-android-qs-tile-icon,
.neon-android-qs-split-tile.active .neon-android-qs-tile-title,
.neon-android-qs-split-tile.active .neon-android-qs-tile-chevron {{
    color: {on_primary_container};
}}

button.neon-android-qs-tile.active .neon-android-qs-tile-sub,
.neon-android-qs-split-tile.active .neon-android-qs-tile-sub {{
    color: {on_primary_container};
    opacity: 0.84;
}}

/* Expressive Media / Audio Output & Input Tonal Card */
.neon-android-qs-audio-card {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 24px;
    padding: 12px 14px;
    box-shadow: none;
    color: {on_surface};
}}

.neon-android-qs-audio-head {{
    padding: 0 2px;
}}

.neon-android-qs-divider {{
    background-color: alpha({outline_variant}, 0.45);
    min-height: 1px;
    margin: 7px 2px;
}}

button.neon-android-qs-chip {{
    background-color: {surface_container_highest};
    background-image: none;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 13px;
    padding: 3px 11px;
    min-height: 26px;
    font-size: 11px;
    font-weight: 600;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-chip:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

button.neon-android-qs-chip:active {{
    transform: scale(0.95);
}}

button.neon-android-qs-chip.dropdown-open {{
    background-color: {primary_container};
    color: {on_primary_container};
    border-color: transparent;
    border-radius: 11px;
}}

button.neon-android-qs-mute-btn {{
    background-color: {surface_container_highest};
    background-image: none;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 16px;
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-mute-btn:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

button.neon-android-qs-mute-btn:active {{
    transform: scale(0.92);
}}

button.neon-android-qs-mute-btn.muted {{
    background-color: {error_container};
    color: {on_error_container};
    border-radius: 12px;
}}

button.neon-android-qs-mute-btn.muted:hover {{
    background-color: {error_container_hover};
}}

/* Bottom M3 Expressive Power Mode Segmented Pill & Sticky Footer Action Bar */
.neon-android-qs-seg-track {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 999px;
    padding: 4px;
    box-shadow: none;
}}

button.neon-android-qs-seg-btn {{
    background-color: transparent;
    background-image: none;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 999px;
    padding: 5px 8px;
    min-height: 28px;
    font-size: 11.5px;
    font-weight: 600;
    color: {on_surface_variant};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-seg-btn:hover {{
    background-color: {surface_container_highest};
    color: {on_surface};
}}

button.neon-android-qs-seg-btn:active {{
    transform: scale(0.96);
}}

button.neon-android-qs-seg-btn.active {{
    background-color: {primary_container};
    background-image: none;
    border-color: transparent;
    box-shadow: none;
    color: {on_primary_container};
    font-weight: 700;
    border-radius: 999px;
}}

.neon-android-qs-footer {{
    padding: 4px 2px 0 2px;
}}

button.neon-android-qs-footer-pill {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 19px;
    min-height: 38px;
    padding: 0 16px;
    font-size: 12.5px;
    font-weight: 600;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-footer-pill:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border-radius: 15px;
}}

button.neon-android-qs-footer-pill:active {{
    transform: scale(0.95);
    border-radius: 13px;
}}

button.neon-android-qs-footer-power {{
    background-color: {error_container};
    background-image: none;
    border: 1px solid transparent;
    box-shadow: none;
    border-radius: 19px;
    min-width: 46px;
    min-height: 38px;
    padding: 0 14px;
    color: {on_error_container};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

button.neon-android-qs-footer-power:hover {{
    background-color: {error_container_hover};
    border-radius: 15px;
}}

button.neon-android-qs-footer-power:active {{
    transform: scale(0.93);
    border-radius: 13px;
}}

/* Inline M3 Dropdown Drawers & Audio Device Lists inside Android QS */
.ui-android .neon-qs-dd-drawer {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 22px;
    padding: 10px;
    box-shadow: none;
    color: {on_surface};
}}

.ui-android .neon-qs-dd-title {{
    font-size: 13px;
    font-weight: 700;
    color: {on_surface};
}}

.ui-android .neon-qs-dd-status {{
    font-size: 10.5px;
    color: {on_surface_variant};
}}

.ui-android .neon-qs-dd-list-wrap,
.ui-android .neon-qs-device-list {{
    background-color: {surface_container_low};
    border: 1px solid {tile_border};
    border-radius: 18px;
    padding: 5px;
    box-shadow: none;
}}

.ui-android switch.neon-qs-dd-switch {{
    background-color: {surface_container_highest};
    background-image: none;
    border: 2px solid {outline};
    border-radius: 999px;
    min-width: 42px;
    min-height: 24px;
    box-shadow: none;
}}

.ui-android switch.neon-qs-dd-switch:checked {{
    background-color: {primary};
    border-color: {primary};
}}

.ui-android switch.neon-qs-dd-switch slider {{
    background-color: {outline};
    box-shadow: none;
    min-width: 14px;
    min-height: 14px;
    margin: 3px;
}}

.ui-android switch.neon-qs-dd-switch:checked slider {{
    background-color: {on_primary};
    min-width: 16px;
    min-height: 16px;
    margin: 2px;
}}

.ui-android button.neon-qs-dd-item,
.ui-android button.neon-qs-device-item {{
    background-color: transparent;
    background-image: none;
    border: 1px solid transparent;
    border-radius: 14px;
    padding: 7px 10px;
    color: {on_surface};
}}

.ui-android button.neon-qs-dd-item:hover,
.ui-android button.neon-qs-device-item:hover {{
    background-color: {surface_container_highest};
}}

.ui-android button.neon-qs-dd-item.connected,
.ui-android button.neon-qs-device-item.active {{
    background-color: {secondary_container};
    border-color: transparent;
    border-radius: 20px;
    color: {on_secondary_container};
}}

.ui-android .neon-qs-dd-name,
.ui-android .neon-qs-device-item-lbl {{
    color: {on_surface};
    font-weight: 600;
}}

.ui-android .neon-qs-dd-sub {{
    color: {on_surface_variant};
}}

.ui-android button.neon-qs-dd-item.connected .neon-qs-dd-name,
.ui-android button.neon-qs-device-item.active .neon-qs-device-item-lbl {{
    color: {on_secondary_container};
}}

.ui-android .neon-qs-dd-sub.connected,
.ui-android .neon-qs-dd-check {{
    color: {primary};
}}

.ui-android .neon-qs-pw-entry {{
    background-color: {surface_container_highest};
    color: {on_surface};
    border: 1px solid {outline_variant};
    border-radius: 16px;
    padding: 5px 12px;
}}

.ui-android .neon-qs-pw-entry:focus-within {{
    border-color: {primary};
}}

.ui-android button.neon-qs-pw-connect-btn {{
    background-color: {primary};
    color: {on_primary};
    border: none;
    border-radius: 999px;
    padding: 0 14px;
    font-weight: 700;
}}

.ui-android button.neon-qs-pw-connect-btn:hover {{
    background-color: {primary_hover};
}}

.ui-android .neon-qs-title {{
    color: {on_surface};
}}

.ui-android .neon-qs-muted {{
    color: {on_surface_variant};
}}

/* All 4x Supersampled QsCircleBadge CSS Color Probes in Android Material You Mode */
.ui-android .neon-qs-tile-icon-circle .neon-qs-circle-fill {{
    color: {surface_container_highest};
}}

.ui-android .neon-qs-tile-icon-circle .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android .neon-qs-tile-icon-circle .neon-qs-circle-glyph {{
    color: {on_surface};
}}

.ui-android .active .neon-qs-tile-icon-circle .neon-qs-circle-fill,
.ui-android .neon-qs-split-pill.active .neon-qs-tile-icon-circle .neon-qs-circle-fill {{
    color: {primary};
}}

.ui-android .active .neon-qs-tile-icon-circle .neon-qs-circle-glyph,
.ui-android .neon-qs-split-pill.active .neon-qs-tile-icon-circle .neon-qs-circle-glyph {{
    color: {on_primary};
}}

.ui-android .neon-qs-dd-head-badge .neon-qs-circle-fill {{
    color: {primary_container};
}}

.ui-android .neon-qs-dd-head-badge .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android .neon-qs-dd-head-badge .neon-qs-circle-glyph {{
    color: {on_primary_container};
}}

.ui-android button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {surface_container_highest};
}}

.ui-android button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android button.neon-qs-dd-icon-btn .neon-qs-dd-icon-btn-bg .neon-qs-circle-glyph {{
    color: {on_surface};
}}

.ui-android button.neon-qs-dd-icon-btn:hover .neon-qs-dd-icon-btn-bg .neon-qs-circle-fill {{
    color: {secondary_container};
}}

.ui-android button.neon-qs-dd-icon-btn:hover .neon-qs-dd-icon-btn-bg .neon-qs-circle-glyph {{
    color: {on_secondary_container};
}}

.ui-android .neon-qs-dd-icon-circle .neon-qs-circle-fill {{
    color: {surface_container_highest};
}}

.ui-android .neon-qs-dd-icon-circle .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android .neon-qs-dd-icon-circle .neon-qs-circle-glyph {{
    color: {on_surface};
}}

.ui-android .neon-qs-dd-icon-circle.connected .neon-qs-circle-fill {{
    color: {primary};
}}

.ui-android .neon-qs-dd-icon-circle.connected .neon-qs-circle-glyph {{
    color: {on_primary};
}}

.ui-android .neon-qs-device-icon-circle .neon-qs-circle-fill {{
    color: {surface_container_highest};
}}

.ui-android .neon-qs-device-icon-circle .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android .neon-qs-device-icon-circle .neon-qs-circle-glyph {{
    color: {on_surface};
}}

.ui-android button.neon-qs-device-item.active .neon-qs-device-icon-circle .neon-qs-circle-fill {{
    color: {primary};
}}

.ui-android button.neon-qs-device-item.active .neon-qs-device-icon-circle .neon-qs-circle-glyph {{
    color: {on_primary};
}}

.ui-android button.neon-qs-circle-btn .neon-qs-circle-badge .neon-qs-circle-fill {{
    color: {surface_container_high};
}}

.ui-android button.neon-qs-circle-btn .neon-qs-circle-badge .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android button.neon-qs-circle-btn .neon-qs-circle-badge .neon-qs-circle-glyph {{
    color: {on_surface};
}}

.ui-android button.neon-qs-circle-btn:hover .neon-qs-circle-badge .neon-qs-circle-fill {{
    color: {surface_container_highest};
}}

.ui-android button.neon-qs-circle-btn.active .neon-qs-circle-badge .neon-qs-circle-fill {{
    color: {primary_container};
}}

.ui-android button.neon-qs-circle-btn.active .neon-qs-circle-badge .neon-qs-circle-border {{
    color: transparent;
}}

.ui-android button.neon-qs-circle-btn.active .neon-qs-circle-badge .neon-qs-circle-glyph {{
    color: {on_primary_container};
}}

.ui-android button.neon-qs-circle-btn.active:hover .neon-qs-circle-badge .neon-qs-circle-fill {{
    color: {primary_container_hover};
}}

/* ===================== 2. ANDROID PIXEL TABLET DOCK / TASKBAR ===================== */

.neon-dock-container.ui-android,
.ui-android .neon-dock-container,
.neon-dock-bar.ui-android,
.ui-android .neon-dock-bar {{
    background-color: {dock_capsule_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    padding: 6px 14px;
    box-shadow: {dock_shadow};
    color: {on_surface};
}}

.neon-dock-container.ui-android.in-taskbar,
.ui-android .neon-dock-container.in-taskbar,
.ui-android .neon-dock-container.in-taskbar.drawer-open {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 0;
    padding: 0 6px;
}}

.neon-taskbar-combined.ui-android,
.ui-android .neon-taskbar-combined {{
    background-color: {dock_capsule_bg};
    background-image: none;
    border-top: 1px solid {card_border};
    box-shadow: 0 -2px 12px rgba(0, 0, 0, 0.16);
    color: {on_surface};
}}

button.neon-android-dock-drawer-btn {{
    background-color: {primary_container};
    background-image: none;
    border: 1px solid {drawer_btn_border};
    box-shadow: none;
    border-radius: 16px;
    min-width: 44px;
    min-height: 44px;
    padding: 0;
    margin: 0 4px 0 2px;
    color: {on_primary_container};
    transition: background-color {d_dock_fx}ms {m3_fast_fx},
                color {d_dock_fx}ms {m3_fast_fx},
                border-color {d_dock_fx}ms {m3_fast_fx},
                border-radius {d_dock_fx}ms {m3_fast_fx},
                transform {d_dock_fx}ms {m3_fast_fx};
}}

button.neon-android-dock-drawer-btn:hover {{
    background-color: {primary};
    border-color: transparent;
    color: {on_primary};
    border-radius: 22px;
    transform: scale(1.05);
}}

button.neon-android-dock-drawer-btn:active {{
    border-radius: 12px;
    transform: scale(0.93);
}}

.neon-android-dock-sep,
.ui-android .neon-dock-separator {{
    background-color: {outline_variant};
    min-width: 1px;
    min-height: 24px;
    margin: 0 6px;
}}

.ui-android button.neon-dock-item {{
    border-radius: 16px;
    background-color: transparent;
    background-image: none;
    transition: background-color {d_dock_fx}ms {m3_fast_fx},
                border-radius {d_dock_fx}ms {m3_fast_fx},
                transform {d_dock_fx}ms {m3_fast_fx};
}}

.ui-android button.neon-dock-item:hover {{
    background-color: {surface_container_highest};
    border-radius: 16px;
}}

.ui-android button.neon-dock-item:hover .neon-dock-icon-slot {{
    transform: translateY(-2px) scale(1.06);
}}

.ui-android button.neon-dock-item:active .neon-dock-icon-slot {{
    transform: translateY(0px) scale(0.93);
}}

.ui-android button.neon-dock-item.focused {{
    background-color: {dock_item_focused_bg};
    border-radius: 16px;
}}

.ui-android .neon-dock-dot {{
    min-width: 6px;
    min-height: 4px;
    border-radius: 999px;
    margin-bottom: 2px;
}}

.ui-android .neon-dock-dot.running {{
    background-color: {dock_dot_running};
    min-width: 9px;
    min-height: 4px;
}}

.ui-android .neon-dock-dot.focused {{
    background-color: {primary};
    min-width: 20px;
    min-height: 4px;
}}

.neon-dock-preview-card.ui-android,
.ui-android .neon-dock-preview-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 22px;
    padding: 10px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.ui-android .neon-dock-preview-card.multi .neon-dock-preview-item:hover {{
    background-color: {surface_container_high};
    border-radius: 14px;
}}

.ui-android .neon-dock-preview-title {{
    color: {on_surface};
}}

.ui-android .neon-dock-preview-badge {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.ui-android .neon-dock-preview-sep {{
    background-color: {outline_variant};
}}

/* ===================== 3. ANDROID TOP STATUS BAR ===================== */

.neon-top-panel.ui-android,
.ui-android .neon-top-panel,
.neon-panel-bar.ui-android,
.ui-android .neon-panel-bar {{
    background-color: {status_bar_bg};
    background-image: none;
    border-bottom: 1px solid {outline_variant};
    box-shadow: none;
    padding: 0 14px;
    min-height: 32px;
    color: {on_surface};
    font-size: 13px;
}}

.neon-top-panel.ui-android.drawer-open,
.ui-android .neon-top-panel.drawer-open {{
    background-color: transparent;
    border-bottom-color: transparent;
}}

.neon-android-status-left {{
    padding: 0;
}}

button.neon-android-status-clock {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    padding: 3px 10px;
    min-height: 24px;
    color: {on_surface};
    font-size: 13px;
    font-weight: 700;
    letter-spacing: 0.1px;
    font-feature-settings: "tnum";
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-android-status-clock:hover {{
    background-color: {surface_container_high};
}}

button.neon-android-status-clock.active {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

button.neon-android-status-clock:active {{
    transform: scale(0.95);
}}

.neon-android-status-notifs {{
    padding: 0 4px;
}}

.neon-android-status-notif-dot {{
    background-color: {primary};
    border-radius: 999px;
    min-width: 6px;
    min-height: 6px;
}}

.neon-android-status-notif-pill {{
    background-color: {primary_container};
    color: {on_primary_container};
    border-radius: 999px;
    padding: 1px 7px;
    min-height: 18px;
    font-size: 10.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
}}

.neon-android-status-cluster {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 999px;
    padding: 2px 5px;
    min-height: 24px;
    box-shadow: none;
}}

button.neon-android-status-pill-btn {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    padding: 2px 8px;
    min-height: 22px;
    color: {on_surface};
    font-size: 12px;
    font-weight: 600;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_sp}ms {m3_fast_sp};
}}

button.neon-android-status-pill-btn:hover {{
    background-color: {surface_container_highest};
}}

button.neon-android-status-pill-btn.active {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.neon-android-status-pill-btn:active {{
    transform: scale(0.94);
}}

.neon-android-status-battery {{
    font-size: 11.5px;
    font-weight: 700;
    color: {on_surface};
    font-feature-settings: "tnum";
}}

.ui-android button.neon-tray-btn,
.ui-android button.neon-clock-btn,
.ui-android button.neon-ws-taskview-btn {{
    border-radius: 999px;
    color: {on_surface};
}}

.ui-android button.neon-tray-btn:hover,
.ui-android button.neon-clock-btn:hover,
.ui-android button.neon-ws-taskview-btn:hover {{
    background-color: {surface_container_high};
    border-color: transparent;
}}

.ui-android button.neon-tray-btn.active,
.ui-android button.neon-cc-toggle-btn.active,
.ui-android button.neon-ws-taskview-btn.active {{
    background-color: {primary_container};
    color: {on_primary_container};
    border-color: transparent;
    box-shadow: none;
}}

.ui-android button.neon-ws-dot {{
    background-color: {outline_variant};
}}

.ui-android button.neon-ws-dot.occupied {{
    background-color: {on_surface_variant};
}}

.ui-android button.neon-ws-dot.active {{
    background-color: {primary};
    min-width: 22px;
}}

.ui-android .neon-notif-dot {{
    background-color: {primary};
}}

/* ===================== 4. ANDROID NOTIFICATION SHADE & HEADS-UP TOASTS ===================== */

.neon-nc-panel-card.ui-android,
.ui-android .neon-nc-panel-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    padding: 16px;
    box-shadow: none;
    color: {on_surface};
    text-shadow: none;
}}

.ui-android .neon-nc-weekday {{
    color: {primary};
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.9px;
}}

.ui-android .neon-nc-date-title {{
    color: {on_surface};
    font-size: 20px;
    font-weight: 800;
    letter-spacing: -0.35px;
}}

.ui-android .neon-nc-section-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 700;
    letter-spacing: -0.1px;
}}

.ui-android .neon-nc-count-pill {{
    background-color: {primary_container};
    color: {on_primary_container};
    min-width: 20px;
    min-height: 20px;
    padding: 0 7px;
}}

.ui-android button.neon-nc-dnd-btn {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 16px;
    min-height: 32px;
    padding: 0 12px;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.ui-android button.neon-nc-dnd-btn:hover {{
    background-color: {surface_container_highest};
}}

.ui-android button.neon-nc-dnd-btn.active {{
    background-color: {primary_container};
    color: {on_primary_container};
    border-color: transparent;
    border-radius: 13px;
    box-shadow: none;
}}

.ui-android button.neon-nc-clear-btn {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 14px;
    padding: 0 12px;
    min-height: 28px;
    color: {on_surface_variant};
}}

.ui-android button.neon-nc-clear-btn:hover {{
    background-color: {secondary_container};
    border-color: transparent;
    color: {on_secondary_container};
}}

.ui-android .neon-nc-calendar-card {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 22px;
    padding: 8px 10px 8px 10px;
    box-shadow: none;
}}

.ui-android .neon-nc-cal-month-lbl,
.ui-android button.neon-nc-cal-day {{
    color: {on_surface};
}}

.ui-android .neon-nc-cal-day-name,
.ui-android button.neon-nc-cal-nav-btn {{
    color: {on_surface_variant};
}}

.ui-android button.neon-nc-cal-day {{
    border-radius: 10px;
}}

.ui-android button.neon-nc-cal-day.other-month {{
    color: {on_surface_variant};
    opacity: 0.34;
}}

.ui-android button.neon-nc-cal-day:hover,
.ui-android button.neon-nc-cal-nav-btn:hover,
.ui-android button.neon-nc-cal-month-btn:hover {{
    background-color: {surface_container_highest};
    border-color: transparent;
}}

.ui-android button.neon-nc-cal-day.today {{
    background-color: {secondary_container};
    border-color: alpha({primary}, 0.72);
    border-radius: 10px;
    color: {on_secondary_container};
}}

.ui-android button.neon-nc-cal-day.selected,
.ui-android button.neon-nc-cal-day.selected:hover {{
    background-color: {primary};
    color: {on_primary};
    border-color: transparent;
    border-radius: 10px;
    box-shadow: none;
}}

.ui-android .neon-nc-item {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 20px;
    padding: 12px 14px;
    box-shadow: none;
    color: {on_surface};
}}

.ui-android .neon-nc-item:hover {{
    background-color: {surface_container_highest};
    border-color: alpha({outline_variant}, 0.55);
}}

.ui-android .neon-nc-item.critical {{
    background-color: {error_container};
    border-color: {error};
    color: {on_error_container};
}}

.ui-android .neon-nc-empty-badge {{
    background-color: {primary_container};
    border: none;
    border-radius: 16px;
    box-shadow: none;
    color: {on_primary_container};
}}

.ui-android .neon-nc-empty-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 700;
}}

.ui-android .neon-nc-empty-sub {{
    color: {on_surface_variant};
}}

.neon-toast-card.ui-android,
.ui-android .neon-toast-card {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 22px;
    padding: 14px 16px;
    color: {on_surface};
    box-shadow: {toast_shadow};
}}

.neon-toast-card.ui-android.critical,
.ui-android .neon-toast-card.critical {{
    background-color: {error_container};
    border-color: {error};
    color: {on_error_container};
}}

.ui-android .neon-toast-progress {{
    color: {primary};
}}

.ui-android .neon-toast-progress.critical {{
    color: {error};
}}

.ui-android .neon-notif-icon-badge {{
    background-color: {primary_container};
    border: none;
    border-radius: 999px;
    color: {on_primary_container};
    box-shadow: none;
}}

.ui-android .neon-notif-icon-badge.custom-app-icon {{
    background-color: {surface_container_highest};
    border-radius: 12px;
}}

.ui-android .neon-notif-icon-badge.critical {{
    background-color: {error};
    border: none;
    color: {on_error};
}}

.ui-android .neon-notif-app,
.ui-android .neon-notif-time,
.ui-android .neon-notif-body {{
    color: {on_surface_variant};
}}

.ui-android .neon-notif-title {{
    color: {on_surface};
    font-size: 13.5px;
    font-weight: 700;
}}

.ui-android .critical .neon-notif-title,
.ui-android .critical .neon-notif-app,
.ui-android .critical .neon-notif-body {{
    color: {on_error_container};
}}

.ui-android .neon-notif-urgent-tag {{
    background-color: {error};
    border: none;
    color: {on_error};
}}

/* Refined ghost-to-tonal Material You dismiss control (zero red hover!) */
.ui-android button.neon-notif-dismiss-btn {{
    background-color: transparent;
    border: 1px solid transparent;
    border-radius: 8px;
    color: {on_surface_variant};
    opacity: 0.56;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                opacity {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.ui-android .neon-nc-item:hover button.neon-notif-dismiss-btn,
.ui-android .neon-toast-card:hover button.neon-notif-dismiss-btn {{
    background-color: {surface_container_highest};
    opacity: 0.88;
}}

.ui-android button.neon-notif-dismiss-btn:hover {{
    background-color: {secondary_container};
    border-color: transparent;
    border-radius: 10px;
    color: {on_secondary_container};
    opacity: 1.0;
}}

.ui-android .neon-nc-item.critical button.neon-notif-dismiss-btn:hover,
.ui-android .neon-toast-card.critical button.neon-notif-dismiss-btn:hover {{
    background-color: alpha({on_error_container}, 0.16);
    color: {on_error_container};
}}

.ui-android button.neon-notif-action-btn {{
    background-color: {secondary_container};
    background-image: none;
    border: none;
    box-shadow: none;
    border-radius: 999px;
    color: {on_secondary_container};
}}

.ui-android button.neon-notif-action-btn:hover {{
    background-color: {secondary_container_hover};
    border-color: transparent;
    color: {on_secondary_container};
}}

.ui-android button.neon-notif-action-btn.primary {{
    background-color: {primary};
    color: {on_primary};
    box-shadow: none;
}}

.ui-android button.neon-notif-action-btn.primary:hover {{
    background-color: {primary_hover};
    color: {on_primary};
}}

/* ===================== 5. ANDROID MATERIAL YOU POWER MENU ===================== */

.ui-android .neon-power-menu-backdrop {{
    background-color: {pm_scrim};
}}

.neon-power-menu-card.ui-android,
.ui-android .neon-power-menu-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    box-shadow: {card_shadow};
    padding: 24px 26px 22px 26px;
    color: {on_surface};
}}

.ui-android .neon-pm-title {{
    font-size: 18px;
    font-weight: 800;
    color: {on_surface};
}}

.ui-android .neon-pm-subtitle,
.ui-android .neon-pm-hint,
.ui-android .neon-pm-confirm-sub {{
    color: {on_surface_variant};
}}

.ui-android button.neon-pm-close-btn {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
}}

.ui-android button.neon-pm-close-btn:hover {{
    background-color: {surface_container_highest};
    color: {on_surface};
}}

/* Lock / Sleep / Sign Out = neutral surface_container_high squircles so Restart & Power off pop */
.ui-android button.neon-pm-action-btn {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    box-shadow: none;
    border-radius: 24px;
    padding: 16px 12px 14px 12px;
    color: {on_surface};
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx},
                opacity {d_def_fx}ms {m3_fast_fx};
}}

.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn:hover,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn:hover {{
    background-color: {surface_container_highest};
    border-color: {outline_variant};
    border-radius: 16px;
    transform: translateY(-2px) scale(1.0);
}}

/* Restart = primary_container expressive squircle */
.ui-android button.neon-pm-action-btn.restart,
.ui-android button.neon-pm-action-btn.primary-action {{
    background-color: {primary_container};
    border-color: transparent;
    color: {on_primary_container};
}}

.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn.restart:hover,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn.restart:hover,
.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn.primary-action:hover,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn.primary-action:hover {{
    background-color: {primary_container_hover};
    border-color: transparent;
    border-radius: 16px;
}}

/* Power Off = error_container expressive squircle */
.ui-android button.neon-pm-action-btn.danger {{
    background-color: {error_container};
    border-color: transparent;
    color: {on_error_container};
}}

.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover {{
    background-color: {error_container_hover};
    border-color: transparent;
    border-radius: 16px;
}}

.ui-android .neon-pm-icon-well {{
    background-color: {surface_container_highest};
    color: {on_surface};
}}

.ui-android button.neon-pm-action-btn.restart .neon-pm-icon-well,
.ui-android button.neon-pm-action-btn.primary-action .neon-pm-icon-well {{
    background-color: alpha({on_primary_container}, 0.14);
    color: {on_primary_container};
}}

.ui-android button.neon-pm-action-btn.danger .neon-pm-icon-well {{
    background-color: alpha({on_error_container}, 0.14);
    color: {on_error_container};
}}

.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn:hover .neon-pm-icon-well,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn:hover .neon-pm-icon-well {{
    background-color: {primary};
    color: {on_primary};
}}

.ui-android.neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover .neon-pm-icon-well,
.ui-android .neon-power-menu-card.pm-open button.neon-pm-action-btn.danger:hover .neon-pm-icon-well {{
    background-color: {error};
    color: {on_error};
}}

.ui-android .neon-pm-action-lbl {{
    font-size: 13px;
    font-weight: 700;
    color: {on_surface};
}}

.ui-android button.neon-pm-action-btn.restart .neon-pm-action-lbl,
.ui-android button.neon-pm-action-btn.primary-action .neon-pm-action-lbl {{
    color: {on_primary_container};
}}

.ui-android button.neon-pm-action-btn.danger .neon-pm-action-lbl {{
    color: {on_error_container};
}}

.ui-android .neon-pm-confirm-title {{
    color: {on_surface};
    font-weight: 800;
}}

.ui-android .neon-pm-confirm-badge {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

.ui-android .neon-pm-confirm-badge.danger {{
    background-color: {error_container};
    color: {on_error_container};
}}

.ui-android button.neon-pm-cancel-btn {{
    background-color: {surface_container_high};
    border: none;
    border-radius: 999px;
    color: {on_surface};
}}

.ui-android button.neon-pm-cancel-btn:hover {{
    background-color: {surface_container_highest};
}}

.ui-android button.neon-pm-confirm-btn {{
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    border-radius: 999px;
    font-weight: 700;
}}

.ui-android button.neon-pm-confirm-btn:hover {{
    background-color: {primary_hover};
}}

.ui-android button.neon-pm-confirm-btn.danger {{
    background-color: {error};
    color: {on_error};
    box-shadow: none;
}}

.ui-android button.neon-pm-confirm-btn.danger:hover {{
    background-color: {error_hover};
}}

/* ===================== 6. ANDROID PIXEL SEARCH / SPOTLIGHT ===================== */

.ui-android .neon-spotlight-backdrop {{
    background-color: {sl_backdrop};
}}

.neon-spotlight-card.ui-android,
.ui-android .neon-spotlight-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.ui-android .neon-spotlight-header {{
    background-color: {surface_container_highest};
    border-radius: 28px;
    margin: 12px 14px 10px 14px;
    padding: 10px 18px;
}}

.ui-android entry.neon-spotlight-entry {{
    color: {on_surface};
    caret-color: {primary};
    font-weight: 500;
}}

.ui-android entry.neon-spotlight-entry > text > placeholder {{
    color: {on_surface_variant};
}}

.ui-android button.neon-spotlight-clear-btn {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
}}

.ui-android button.neon-spotlight-clear-btn:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.ui-android .neon-spotlight-badge {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
    border: 1px solid {outline_variant};
    border-radius: 999px;
}}

.ui-android button.neon-spotlight-chip {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
    border: 1px solid {outline_variant};
    border-radius: 999px;
    padding: 4px 13px;
    min-height: 26px;
}}

.ui-android button.neon-spotlight-chip:hover:not(.active) {{
    background-color: {surface_container_highest};
    color: {on_surface};
}}

.ui-android button.neon-spotlight-chip.active {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border-color: transparent;
}}

.ui-android separator.neon-spotlight-sep,
.ui-android separator.neon-spotlight-vsep {{
    background-color: {outline_variant};
}}

.ui-android .neon-spotlight-section {{
    color: {on_surface_variant};
    font-weight: 700;
}}

.ui-android button.neon-spotlight-row {{
    border-radius: 14px;
    padding: 7px 12px;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx},
                transform {d_fast_fx}ms {m3_fast_fx};
}}

.ui-android button.neon-spotlight-row:hover:not(.selected) {{
    background-color: {surface_container_high};
    border-radius: 16px;
}}

.ui-android button.neon-spotlight-row.selected {{
    background-color: {primary_container};
    border-radius: 22px;
}}

.ui-android .neon-spotlight-row-title {{
    color: {on_surface};
}}

.ui-android .neon-spotlight-row-sub {{
    color: {on_surface_variant};
}}

.ui-android button.neon-spotlight-row.selected .neon-spotlight-row-title {{
    color: {on_primary_container};
}}

.ui-android button.neon-spotlight-row.selected .neon-spotlight-row-sub,
.ui-android button.neon-spotlight-row.selected .neon-spotlight-row-enter {{
    color: {on_primary_container};
    opacity: 0.86;
}}

.ui-android .neon-spotlight-badge-box {{
    border-radius: 12px;
    box-shadow: none;
}}

.ui-android .neon-spotlight-preview-title,
.ui-android .neon-spotlight-meta-val,
.ui-android .neon-spotlight-folder-item,
.ui-android .neon-spotlight-calc-value,
.ui-android .neon-spotlight-empty-title {{
    color: {on_surface};
}}

.ui-android .neon-spotlight-preview-sub,
.ui-android .neon-spotlight-preview-desc,
.ui-android .neon-spotlight-meta-key,
.ui-android .neon-spotlight-calc-expr,
.ui-android .neon-spotlight-hints,
.ui-android .neon-spotlight-empty-sub {{
    color: {on_surface_variant};
}}

.ui-android .neon-spotlight-meta-card,
.ui-android .neon-spotlight-calc-hero,
.ui-android .neon-spotlight-code-preview {{
    background-color: {surface_container_high};
    border: 1px solid {tile_border};
    border-radius: 20px;
}}

.ui-android button.neon-spotlight-primary-btn {{
    background-color: {primary};
    color: {on_primary};
    border-radius: 999px;
    box-shadow: none;
}}

.ui-android button.neon-spotlight-secondary-btn {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: none;
    border-radius: 999px;
}}

.ui-android button.neon-spotlight-secondary-btn:hover {{
    background-color: {secondary_container_hover};
}}

.ui-android .neon-spotlight-toast {{
    background-color: {tertiary_container};
    color: {on_tertiary_container};
}}

.ui-android .neon-quicklook-backdrop {{
    background-color: {sl_backdrop};
}}

.neon-quicklook-card.ui-android,
.ui-android .neon-quicklook-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.ui-android .neon-quicklook-badge {{
    background-color: {primary};
    color: {on_primary};
    border-radius: 999px;
}}

.ui-android .neon-quicklook-title,
.ui-android .neon-quicklook-track-title,
.ui-android .neon-quicklook-meta-val,
.ui-android .neon-quicklook-list-name,
.ui-android textview.neon-quicklook-textview text {{
    color: {on_surface};
}}

.ui-android .neon-quicklook-sub,
.ui-android .neon-quicklook-track-artist,
.ui-android .neon-quicklook-track-album,
.ui-android .neon-quicklook-track-tech,
.ui-android .neon-quicklook-meta-key,
.ui-android .neon-quicklook-list-meta,
.ui-android .neon-quicklook-time,
.ui-android .neon-quicklook-hints {{
    color: {on_surface_variant};
}}

.ui-android .neon-quicklook-meta-card,
.ui-android .neon-quicklook-transport,
.ui-android .neon-quicklook-album-art {{
    background-color: {surface_container_high};
    border-color: {tile_border};
    border-radius: 20px;
    box-shadow: none;
}}

.ui-android .neon-quicklook-pdf-bar,
.ui-android .neon-quicklook-badge,
.ui-android .neon-quicklook-counter {{
    background-color: {surface_container_highest};
    border-color: transparent;
    color: {on_surface_variant};
    border-radius: 999px;
    box-shadow: none;
}}

.ui-android button.neon-quicklook-primary-btn,
.ui-android button.neon-quicklook-transport-play,
.ui-android button.neon-quicklook-strip-chip.active {{
    background-color: {primary};
    color: {on_primary};
    border-radius: 999px;
    box-shadow: none;
}}

.ui-android button.neon-quicklook-icon-btn,
.ui-android button.neon-quicklook-close-btn {{
    background-color: {surface_container_highest};
    color: {on_surface};
    border: none;
    border-radius: 999px;
    box-shadow: none;
}}

.ui-android button.neon-quicklook-icon-btn:hover,
.ui-android button.neon-quicklook-close-btn:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.ui-android button.neon-quicklook-strip-chip {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: none;
    border-radius: 999px;
    box-shadow: none;
}}

.ui-android separator.neon-quicklook-sep {{
    background-color: {outline_variant};
}}

/* ===================== 7. ANDROID CONTEXT MENUS, WORKSPACES & LIVE UPDATES ISLAND ===================== */

.neon-ctx-menu.ui-android,
.ui-android .neon-ctx-menu {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 20px;
    padding: 6px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.ui-android button.neon-ctx-item {{
    border-radius: 14px;
    padding: 5px 12px;
    min-height: 28px;
    color: {on_surface};
    font-weight: 500;
    transition: background-color {d_fast_fx}ms {m3_fast_fx},
                color {d_fast_fx}ms {m3_fast_fx},
                border-radius {d_fast_fx}ms {m3_fast_fx};
}}

.ui-android button.neon-ctx-item:hover,
.ui-android button.neon-ctx-item.focused,
.ui-android button.neon-ctx-item.submenu-open:hover,
.ui-android button.neon-ctx-item.submenu-open.focused {{
    background-color: {secondary_container};
    color: {on_secondary_container};
    border-radius: 18px;
}}

.ui-android button.neon-ctx-item.submenu-open {{
    background-color: {surface_container_highest};
    border-radius: 14px;
}}

.ui-android button.neon-ctx-item:hover .neon-ctx-shortcut,
.ui-android button.neon-ctx-item.focused .neon-ctx-shortcut,
.ui-android button.neon-ctx-item:hover .neon-ctx-chevron,
.ui-android button.neon-ctx-item.focused .neon-ctx-chevron,
.ui-android button.neon-ctx-item:hover .neon-ctx-check,
.ui-android button.neon-ctx-item.focused .neon-ctx-check {{
    color: {on_secondary_container};
}}

.ui-android button.neon-ctx-item.destructive:hover,
.ui-android button.neon-ctx-item.destructive.focused {{
    background-color: {error_container};
    color: {on_error_container};
    border-radius: 999px;
}}

.ui-android .neon-ctx-header,
.ui-android .neon-ctx-shortcut {{
    color: {on_surface_variant};
}}

.ui-android .neon-ctx-sep {{
    background-color: {outline_variant};
}}

/* Android Workspaces / Overview */
.ui-android .neon-ws-desk-tray {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.ui-android .neon-ws-desk-ring {{
    border-radius: 16px;
    border-color: {outline_variant};
}}

.ui-android .neon-ws-desk-ring.active {{
    border-color: {primary};
}}

.ui-android .neon-ws-desk-label {{
    color: {on_surface_variant};
}}

.ui-android .neon-ws-desk-label.active {{
    color: {on_surface};
    font-weight: 700;
}}

.ui-android .neon-ws-desk-indicator.active {{
    background-color: {primary};
}}

.ui-android .neon-ws-expose-frame {{
    border-radius: 20px;
    border-color: {outline_variant};
}}

.ui-android .neon-ws-expose-card.focused .neon-ws-expose-frame {{
    border-color: {primary};
}}

.ui-android .neon-ws-expose-title-pill {{
    background-color: {surface_container_high};
    border: 1px solid {outline_variant};
    border-radius: 999px;
    color: {on_surface};
    box-shadow: none;
}}

.ui-android .neon-ws-expose-title-text {{
    color: {on_surface};
}}

.ui-android button.neon-ws-desk-add-btn {{
    background-color: {primary_container};
    color: {on_primary_container};
    border: none;
    border-radius: 18px;
}}

.ui-android button.neon-ws-desk-add-btn:hover {{
    background-color: {primary};
    color: {on_primary};
}}

/* Android 16 "Live Updates" Status Pill (Dynamic Island)
 * Transparent shell so Cairo `bg_canvas` is the single backdrop source (zero double-box
 * or clipped CSS shadow halo), with crisp high-contrast light-on-dark typography across
 * both Light and Dark themes. */
.neon-island-canvas.ui-android .neon-island-shell,
.neon-island-shell.ui-android,
.neon-island-canvas.ui-android .neon-island-shell.expanded,
.neon-island-shell.ui-android.expanded {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    color: #F1F4FA;
}}

.neon-island-canvas.ui-android button.neon-island-pill-btn,
.neon-island-canvas.ui-android .neon-ios-pill-title,
.neon-island-canvas.ui-android .neon-island-idle-clock,
.neon-island-canvas.ui-android .neon-island-media-pill-title,
.neon-island-canvas.ui-android .neon-island-rec-time,
.neon-island-canvas.ui-android .neon-island-hero-clock,
.neon-island-canvas.ui-android .neon-island-media-title,
.neon-island-canvas.ui-android .neon-island-hud-name,
.neon-island-canvas.ui-android .neon-island-hud-pct,
.neon-island-canvas.ui-android .neon-island-timer-pill,
.neon-island-canvas.ui-android .neon-island-timer-hero {{
    color: #F1F4FA;
}}

.neon-island-canvas.ui-android .neon-island-sub-lbl,
.neon-island-canvas.ui-android .neon-island-muted-xs,
.neon-island-canvas.ui-android .neon-island-media-artist,
.neon-island-canvas.ui-android .neon-island-media-time,
.neon-island-canvas.ui-android .neon-island-eyebrow {{
    color: #B8C4D8;
}}

.neon-island-canvas.ui-android .neon-island-idle-dot {{
    background-color: #B8C4D8;
}}

.neon-island-canvas.ui-android .neon-island-idle-dot.unread {{
    background-color: {island_primary};
    box-shadow: none;
}}

.neon-island-canvas.ui-android .neon-island-unread-badge {{
    background-color: {island_primary_container};
    border: none;
    color: {island_on_primary_container};
    border-radius: 999px;
}}

.neon-island-canvas.ui-android .neon-island-action-pill,
.neon-island-canvas.ui-android .neon-island-filter-pill,
.neon-island-canvas.ui-android .neon-island-mode-chip {{
    background-color: {island_surface_high};
    border: none;
    border-radius: 999px;
    color: #F1F4FA;
}}

.neon-island-canvas.ui-android .neon-island-filter-pill.active,
.neon-island-canvas.ui-android .neon-island-mode-chip.focus-active,
.neon-island-canvas.ui-android .neon-island-timer-start {{
    background-color: {island_primary_container};
    color: {island_on_primary_container};
}}

/* Secondary Dialogs & Screenshot Bar in Android Mode */
.neon-dialog-card,
.neon-gnome-shot-bar {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    box-shadow: {card_shadow};
    color: {on_surface};
}}

.neon-dialog-title {{
    color: {on_surface};
    font-weight: 800;
}}

.neon-dialog-sub,
.neon-dialog-key {{
    color: {on_surface_variant};
}}

.neon-dialog-val {{
    color: {on_surface};
}}

entry.neon-dialog-entry {{
    background-color: {surface_container_highest};
    color: {on_surface};
    border: 1px solid {outline_variant};
    border-radius: 16px;
}}

entry.neon-dialog-entry:focus-within {{
    border-color: {primary};
    box-shadow: none;
}}

button.neon-dialog-btn {{
    background-color: {surface_container_high};
    color: {on_surface};
    border: none;
    border-radius: 999px;
}}

button.neon-dialog-btn:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

button.neon-dialog-btn.primary {{
    background-color: {primary};
    color: {on_primary};
}}

button.neon-dialog-btn.destructive {{
    background-color: {error};
    color: {on_error};
}}

/* Suppress macOS subtle secondary transitions cleanly for reduced motion */
.ui-android .neon-android-qs-tile.tertiary-active:hover {{
    background-color: {tertiary_container_hover};
    transition: background-color {d_slow_fx}ms {m3_slow_fx};
}}

/* ===================== FLOATING APP DRAWER (GOOGLE / MATERIAL 3 EXPRESSIVE) ===================== */

.neon-appdrawer-card.ui-android,
.ui-android .neon-appdrawer-card {{
    background-color: {shade_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 28px;
    padding: 16px 18px 14px 18px;
    box-shadow: none;
    color: {on_surface};
    text-shadow: none;
}}

.ui-android .neon-appdrawer-search-box {{
    background-color: {surface_container_highest};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 20px;
    padding: 0 12px 0 16px;
    min-height: 40px;
    box-shadow: none;
}}

.ui-android .neon-appdrawer-search-box:focus-within {{
    background-color: {surface_container_highest};
    border-color: {primary};
}}

.ui-android .neon-appdrawer-search-icon {{
    color: {on_surface_variant};
    opacity: 1.0;
}}

.ui-android entry.neon-appdrawer-search-entry {{
    color: {on_surface};
    caret-color: {primary};
    font-size: 14px;
    font-weight: 500;
}}

.ui-android entry.neon-appdrawer-search-entry text placeholder {{
    color: {on_surface_variant};
    opacity: 0.90;
}}

.ui-android button.neon-appdrawer-clear-btn {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
    border-radius: 11px;
}}

.ui-android button.neon-appdrawer-clear-btn:hover {{
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.ui-android .neon-appdrawer-count-pill {{
    background-color: {surface_container_high};
    border: 1px solid {tile_border};
    border-radius: 16px;
    padding: 6px 12px;
    color: {on_surface_variant};
    font-size: 11px;
    font-weight: 700;
}}

.ui-android button.neon-appdrawer-cat-btn {{
    background-color: {surface_container_high};
    background-image: none;
    border: 1px solid {tile_border};
    border-radius: 16px;
    min-height: 28px;
    padding: 4px 14px;
    font-size: 12px;
    font-weight: 600;
    color: {on_surface_variant};
    box-shadow: none;
}}

.ui-android button.neon-appdrawer-cat-btn:hover {{
    background-color: {surface_container_highest};
    border-color: {outline_variant};
    color: {on_surface};
}}

.ui-android button.neon-appdrawer-cat-btn.active {{
    background-color: {primary_container};
    background-image: none;
    border-color: transparent;
    border-radius: 10px;
    color: {on_primary_container};
    box-shadow: none;
}}

.ui-android button.neon-appdrawer-cat-btn.active:hover {{
    background-color: {primary_container_hover};
    color: {on_primary_container};
}}

.ui-android .neon-appdrawer-divider {{
    background-color: {outline_variant};
    opacity: 0.65;
    margin: 8px 2px 4px 2px;
}}

.ui-android .neon-appdrawer-scroller scrollbar slider {{
    background-color: {outline_variant};
}}

.ui-android button.neon-appdrawer-tile {{
    background-color: transparent;
    border: 1px solid transparent;
    border-radius: 20px;
    color: {on_surface};
}}

.ui-android button.neon-appdrawer-tile:hover {{
    background-color: {surface_container_high};
    border-color: {tile_border};
    transform: translateY(-2px) scale(1.0);
}}

.ui-android button.neon-appdrawer-tile:active {{
    background-color: {secondary_container};
    border-color: transparent;
    border-radius: 14px;
    transform: translateY(0px) scale(0.95);
}}

.ui-android .neon-appdrawer-tile-lbl {{
    color: {on_surface};
    font-size: 11.5px;
    font-weight: 600;
}}

.ui-android .neon-appdrawer-empty-lbl {{
    color: {on_surface_variant};
}}

.ui-android button.neon-appdrawer-reset-btn {{
    background-color: {primary_container};
    border-color: transparent;
    border-radius: 16px;
    color: {on_primary_container};
}}

.ui-android button.neon-appdrawer-reset-btn:hover {{
    background-color: {primary_container_hover};
}}

/* Unused tonal anchor kept crisp for high-contrast lowest container embeds */
.ui-android .neon-android-surface-lowest {{
    background-color: {surface_container_lowest};
    color: {on_surface};
}}

.ui-android .neon-android-surface {{
    background-color: {surface};
    color: {on_surface};
    transition: background-color {d_def_sp}ms {m3_def_sp};
}}
"#
    )
}

// =========================================================================
// Perceptual OKLCH <-> sRGB Dynamic Tonal Color Math (zero external deps)
// =========================================================================

fn parse_hex_rgb_fallback(hex: &str) -> (u8, u8, u8) {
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
    // Google Pixel expressive default blue
    (66, 133, 244)
}

fn hex_to_rgba(hex: &str, alpha: f32) -> String {
    let (r, g, b) = parse_hex_rgb_fallback(hex);
    if alpha >= 0.999 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r}, {g}, {b}, {alpha:.2})")
    }
}

fn mix_hex(base_hex: &str, target_hex: &str, t: f32) -> String {
    let (r1, g1, b1) = parse_hex_rgb_fallback(base_hex);
    let (r2, g2, b2) = parse_hex_rgb_fallback(target_hex);
    let blend = |a: u8, b: u8| -> u8 {
        (f32::from(a) * (1.0 - t) + f32::from(b) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    format!(
        "#{:02x}{:02x}{:02x}",
        blend(r1, r2),
        blend(g1, g2),
        blend(b1, b2)
    )
}

fn srgb_channel_to_linear(c: u8) -> f64 {
    let x = f64::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_channel(x: f64) -> u8 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts sRGB `(u8, u8, u8)` to OKLCH `(L in 0..1, C >= 0, H in 0..360)`.
fn srgb_to_oklch((r, g, b): (u8, u8, u8)) -> (f64, f64, f64) {
    let lr = srgb_channel_to_linear(r);
    let lg = srgb_channel_to_linear(g);
    let lb = srgb_channel_to_linear(b);

    let l = 0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb;
    let m = 0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb;
    let s = 0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    let ok_l = 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_;
    let ok_a = 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_;
    let ok_b = 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_;

    let c = (ok_a * ok_a + ok_b * ok_b).sqrt();
    let mut h = ok_b.atan2(ok_a).to_degrees();
    if h < 0.0 {
        h += 360.0;
    }
    (ok_l, c, h)
}

fn oklch_to_linear_rgb(l: f64, c: f64, h_deg: f64) -> (f64, f64, f64) {
    let h_rad = h_deg.to_radians();
    let a = c * h_rad.cos();
    let b = c * h_rad.sin();

    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let r = 4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3;
    let g = -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3;
    (r, g, bl)
}

fn in_srgb_gamut((r, g, b): (f64, f64, f64)) -> bool {
    const EPS: f64 = 1e-4;
    (-EPS..=1.0 + EPS).contains(&r)
        && (-EPS..=1.0 + EPS).contains(&g)
        && (-EPS..=1.0 + EPS).contains(&b)
}

/// Converts OKLCH to `#RRGGBB` using hue- and lightness-preserving chroma gamut mapping.
fn oklch_to_hex(l: f64, target_c: f64, h_deg: f64) -> String {
    let l = l.clamp(0.0, 1.0);
    let target_c = target_c.max(0.0);

    let rgb = oklch_to_linear_rgb(l, target_c, h_deg);
    let final_rgb = if in_srgb_gamut(rgb) {
        rgb
    } else {
        // Binary search maximum in-gamut chroma at exact (l, h_deg) so hue & contrast never drift.
        let mut lo = 0.0;
        let mut hi = target_c;
        for _ in 0..16 {
            let mid = 0.5 * (lo + hi);
            if in_srgb_gamut(oklch_to_linear_rgb(l, mid, h_deg)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        oklch_to_linear_rgb(l, lo, h_deg)
    };

    let r = linear_to_srgb_channel(final_rgb.0);
    let g = linear_to_srgb_channel(final_rgb.1);
    let b = linear_to_srgb_channel(final_rgb.2);
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(hex: &str) -> f64 {
        let (r, g, b) = parse_hex_rgb_fallback(hex);
        0.2126 * srgb_channel_to_linear(r)
            + 0.7152 * srgb_channel_to_linear(g)
            + 0.0722 * srgb_channel_to_linear(b)
    }

    fn wcag_contrast(fg_hex: &str, bg_hex: &str) -> f64 {
        let l1 = relative_luminance(fg_hex);
        let l2 = relative_luminance(bg_hex);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn is_valid_hex(s: &str) -> bool {
        s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[test]
    fn palette_roles_have_valid_hex_and_wcag_contrast_across_seeds() {
        let seeds = [
            "#38BDF8", // Neon cyan-blue
            "#A855F7", // Vivid purple
            "#22C55E", // Emerald green
            "#F97316", // Expressive orange
            "#EC4899", // Hot pink
            "#EAB308", // Warm yellow
            "#808080", // Achromatic gray fallback
        ];

        for seed in seeds {
            for is_light in [false, true] {
                for high_contrast in [false, true] {
                    let p = M3TonalPalette::from_seed(seed, is_light, high_contrast);
                    for hex in [
                        &p.surface,
                        &p.surface_container_lowest,
                        &p.surface_container_low,
                        &p.surface_container,
                        &p.surface_container_high,
                        &p.surface_container_highest,
                        &p.primary,
                        &p.on_primary,
                        &p.primary_container,
                        &p.on_primary_container,
                        &p.secondary_container,
                        &p.on_secondary_container,
                        &p.tertiary_container,
                        &p.on_tertiary_container,
                        &p.error,
                        &p.on_error,
                        &p.error_container,
                        &p.on_error_container,
                        &p.on_surface,
                        &p.on_surface_variant,
                        &p.outline,
                        &p.outline_variant,
                    ] {
                        assert!(is_valid_hex(hex), "invalid hex {hex} for seed {seed}");
                    }

                    // Verify WCAG AA (>= 4.5:1) contrast for all core text/container pairings
                    let pairs = [
                        ("on_surface / surface_container", &p.on_surface, &p.surface_container),
                        ("on_surface / surface_container_high", &p.on_surface, &p.surface_container_high),
                        ("on_surface_variant / surface_container", &p.on_surface_variant, &p.surface_container),
                        ("on_primary / primary", &p.on_primary, &p.primary),
                        ("on_primary_container / primary_container", &p.on_primary_container, &p.primary_container),
                        ("on_secondary_container / secondary_container", &p.on_secondary_container, &p.secondary_container),
                        ("on_tertiary_container / tertiary_container", &p.on_tertiary_container, &p.tertiary_container),
                        ("on_error / error", &p.on_error, &p.error),
                        ("on_error_container / error_container", &p.on_error_container, &p.error_container),
                    ];
                    for (name, fg, bg) in pairs {
                        let ratio = wcag_contrast(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "low contrast ({ratio:.2}:1) for {name} ({fg} on {bg}) seed={seed} light={is_light} hc={high_contrast}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn palette_adapts_dynamically_to_accent_and_theme() {
        let dark_blue = M3TonalPalette::from_seed("#38BDF8", false, false);
        let dark_pink = M3TonalPalette::from_seed("#EC4899", false, false);
        let light_blue = M3TonalPalette::from_seed("#38BDF8", true, false);

        assert_ne!(dark_blue.primary_container, dark_pink.primary_container);
        assert_ne!(dark_blue.surface_container, dark_pink.surface_container);
        assert_ne!(dark_blue.surface_container, light_blue.surface_container);
        // Dark surface must be dark, light surface must be light
        assert!(relative_luminance(&dark_blue.surface_container) < 0.10);
        assert!(relative_luminance(&light_blue.surface_container) > 0.75);

        // Light Mode tonal elevation steps must visibly separate shade vs inactive tiles vs tracks
        let lum_shade = relative_luminance(&light_blue.surface_container);
        let lum_tile = relative_luminance(&light_blue.surface_container_high);
        let lum_track = relative_luminance(&light_blue.surface_container_highest);
        assert!(
            lum_shade - lum_tile >= 0.08,
            "Light Mode shade ({lum_shade:.3}) and tile ({lum_tile:.3}) should have clear tonal separation"
        );
        assert!(
            lum_tile - lum_track >= 0.08,
            "Light Mode tile ({lum_tile:.3}) and track ({lum_track:.3}) should have clear tonal separation"
        );
    }

    #[test]
    fn android_live_updates_island_uses_transparent_shell_and_light_on_dark_contrast() {
        let mut light_app = AppearanceInfo::default();
        light_app.ui_style = "android".to_string();
        light_app.theme = "neon_light".to_string();
        light_app.accent_color = "#0A84FF".to_string();

        let motion = AndroidMotionTokens {
            m3_fast_sp: "cubic-bezier(0.42, 1.67, 0.21, 0.90)",
            m3_def_sp: "cubic-bezier(0.38, 1.21, 0.22, 1.00)",
            m3_fast_fx: "cubic-bezier(0.31, 0.94, 0.34, 1.00)",
            m3_def_fx: "cubic-bezier(0.34, 0.80, 0.34, 1.00)",
            m3_slow_fx: "cubic-bezier(0.34, 0.88, 0.34, 1.00)",
            d_fast_sp: 350,
            d_def_sp: 460,
            d_fast_fx: 150,
            d_def_fx: 200,
            d_slow_fx: 240,
            d_dock_sp: 350,
            d_dock_fx: 160,
        };

        let css = build_android_css(&light_app, &motion);
        let island_start = css
            .find(".neon-island-canvas.ui-android .neon-island-shell")
            .expect("island rule missing");
        let island_block = &css[island_start..island_start + 500];
        assert!(
            island_block.contains("background-color: transparent;"),
            "Android Live Updates shell must be transparent so Cairo bg_canvas is the single backdrop"
        );
        assert!(
            island_block.contains("box-shadow: none;"),
            "Android Live Updates shell must not paint a clipped CSS box-shadow"
        );
        assert!(
            island_block.contains("color: #F1F4FA;"),
            "Android Live Updates shell must keep crisp light-on-dark typography in Light Mode"
        );
    }

    #[test]
    fn android_css_is_gtk4_clean_and_contains_required_expressive_rules() {
        let mut appearance = AppearanceInfo::default();
        appearance.ui_style = "android".to_string();
        appearance.accent_color = "#A855F7".to_string();

        let motion = AndroidMotionTokens {
            m3_fast_sp: "cubic-bezier(0.42, 1.67, 0.21, 0.90)",
            m3_def_sp: "cubic-bezier(0.38, 1.21, 0.22, 1.00)",
            m3_fast_fx: "cubic-bezier(0.31, 0.94, 0.34, 1.00)",
            m3_def_fx: "cubic-bezier(0.34, 0.80, 0.34, 1.00)",
            m3_slow_fx: "cubic-bezier(0.34, 0.88, 0.34, 1.00)",
            d_fast_sp: 350,
            d_def_sp: 460,
            d_fast_fx: 150,
            d_def_fx: 200,
            d_slow_fx: 240,
            d_dock_sp: 350,
            d_dock_fx: 160,
        };

        let css = build_android_css(&appearance, &motion);

        // Forbidden non-GTK4 CSS properties must never appear
        assert!(!css.contains("!important"), "GTK4 rejects !important");
        assert!(!css.contains("backdrop-filter"), "GTK4 rejects backdrop-filter");
        assert!(!css.contains("cursor:"), "GTK4 rejects cursor:");
        assert!(!css.contains("inset 0 1px 0"), "Android mode must have zero macOS specular rim sheen");

        // Core Android M3 Expressive selectors & shape morphing rules
        for needle in [
            ".neon-qs-panel-card.ui-android",
            "scale.neon-android-slider > trough",
            "scale.neon-android-slider > trough > slider",
            "button.neon-android-qs-tile",
            "border-radius: 28px;",
            "border-radius: 16px;",
            ".neon-android-qs-tile-chevron.expanded",
            "button.neon-android-qs-chip.dropdown-open",
            "button.neon-android-qs-mute-btn.muted",
            ".neon-android-qs-divider",
            ".neon-qs-circle-fill",
            ".neon-qs-circle-border",
            ".neon-qs-circle-glyph",
            ".neon-dock-container.ui-android",
            "button.neon-android-dock-drawer-btn",
            ".neon-top-panel.ui-android",
            ".neon-android-status-cluster",
            ".neon-nc-panel-card.ui-android",
            ".neon-toast-card.ui-android",
            ".neon-power-menu-card.ui-android",
            ".neon-spotlight-card.ui-android",
            ".neon-quicklook-card.ui-android",
            ".neon-ctx-menu.ui-android",
            ".neon-island-canvas.ui-android .neon-island-shell",
        ] {
            assert!(css.contains(needle), "missing required Android CSS selector/rule: {needle}");
        }
    }
}
