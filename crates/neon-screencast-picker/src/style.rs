//! Quick Settings & Notification Center-matched CSS for `neon-screencast-picker`.
//!
//! Shares the exact frosted surface palette, crisp 24px radius, inset rim highlight (no outer
//! muddy box-shadow wedges), neutral Settings-style cards/wells, accent color, font family, and
//! Android M3 Expressive support with `neon-shell`'s Quick Settings & Notification Center.

use gtk4::{CssProvider, STYLE_PROVIDER_PRIORITY_APPLICATION, gdk::Display};

pub fn apply_picker_css(
    light_theme: bool,
    accent_hex: &str,
    blur_active: bool,
    high_contrast: bool,
    is_android: bool,
    font_family: &str,
) {
    let accent = if accent_hex.starts_with('#') && accent_hex.len() == 7 {
        accent_hex
    } else {
        "#0A84FF"
    };
    let safe_font: String = font_family
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect();
    let font_fam = if safe_font.trim().is_empty() {
        "Inter"
    } else {
        safe_font.trim()
    };

    let accent_soft = hex_to_rgba(accent, if light_theme { 0.12 } else { 0.18 });
    let accent_hover = hex_to_rgba(accent, if light_theme { 0.88 } else { 0.90 });
    let danger_soft = if light_theme {
        "rgba(255, 59, 48, 0.10)"
    } else {
        "rgba(255, 69, 58, 0.18)"
    };

    let (
        backdrop_scrim,
        shell_bg,
        shell_border,
        shell_shadow,
        card_bg,
        card_hover,
        card_border,
        card_shadow,
        well_bg,
        well_hover,
        fg,
        muted,
        sep,
        accent_red,
        shell_radius,
        card_radius,
        share_fg,
    ) = if is_android {
        if light_theme {
            (
                "rgba(15, 23, 42, 0.22)",
                "#ECECF2",
                "rgba(0, 0, 0, 0.08)",
                "none",
                "#FFFFFF",
                "#F4F4F9",
                "rgba(0, 0, 0, 0.08)",
                "0 1px 2px rgba(0, 0, 0, 0.04)",
                "#E0E2EC",
                "#D5D8E4",
                "#1B1B1F",
                "#5B5E68",
                "rgba(0, 0, 0, 0.08)",
                "#BA1A1A",
                "28px",
                "20px",
                "#FFFFFF",
            )
        } else {
            (
                "rgba(2, 6, 16, 0.34)",
                "#1B1B1F",
                "rgba(255, 255, 255, 0.08)",
                "none",
                "#26262C",
                "#2E2E36",
                "rgba(255, 255, 255, 0.08)",
                "0 1px 2px rgba(0, 0, 0, 0.18)",
                "#313138",
                "#3B3B44",
                "#F5F5F7",
                "#A6A8B0",
                "rgba(255, 255, 255, 0.09)",
                "#FF453A",
                "28px",
                "20px",
                "#FFFFFF",
            )
        }
    } else if light_theme {
        (
            if high_contrast {
                "rgba(15, 23, 42, 0.28)"
            } else {
                "rgba(15, 23, 42, 0.14)"
            },
            if high_contrast || !blur_active {
                "#F5F5F7"
            } else {
                "rgba(245, 245, 247, 0.70)"
            },
            if high_contrast {
                "#1D1D1F"
            } else {
                "rgba(0, 0, 0, 0.10)"
            },
            "inset 0 1px 0 rgba(255, 255, 255, 0.72)",
            "#FFFFFF",
            "#F7F7FA",
            if high_contrast {
                "#1D1D1F"
            } else {
                "rgba(0, 0, 0, 0.08)"
            },
            "0 1px 2px rgba(0, 0, 0, 0.04)",
            "#E6E6EC",
            "#DCDCE4",
            "#1D1D1F",
            "#6E6E73",
            "rgba(0, 0, 0, 0.08)",
            "#FF3B30",
            "24px",
            "18px",
            "#FFFFFF",
        )
    } else {
        (
            if high_contrast {
                "rgba(0, 0, 0, 0.48)"
            } else {
                "rgba(0, 0, 0, 0.24)"
            },
            if high_contrast || !blur_active {
                "#222225"
            } else {
                "rgba(34, 34, 37, 0.70)"
            },
            if high_contrast {
                "#F5F5F7"
            } else {
                "rgba(255, 255, 255, 0.09)"
            },
            "inset 0 1px 0 rgba(255, 255, 255, 0.18)",
            "#2B2B2F",
            "#323238",
            if high_contrast {
                "#E5E7EB"
            } else {
                "rgba(255, 255, 255, 0.08)"
            },
            "0 1px 3px rgba(0, 0, 0, 0.18)",
            "#323238",
            "#3C3C44",
            "#F5F5F7",
            "#98989F",
            "rgba(255, 255, 255, 0.10)",
            "#FF453A",
            "24px",
            "18px",
            "#FFFFFF",
        )
    };

    let css = format!(
        r#"
* {{
    font-family: "{font_fam}", "Inter", "SF Pro Text", "Adwaita Sans", sans-serif;
}}

window.picker-backdrop-window {{
    background-color: transparent;
    background-image: none;
}}

.picker-backdrop-scrim {{
    background-color: {backdrop_scrim};
}}

window.picker-window {{
    background-color: transparent;
    background-image: none;
    color: {fg};
}}

/* Unified frosted card matching Quick Settings (.neon-qs-panel-card) & Notification Center (.neon-nc-panel-card) */
.picker-shell {{
    background-color: {shell_bg};
    background-image: none;
    border: 1px solid {shell_border};
    border-radius: {shell_radius};
    box-shadow: {shell_shadow};
    padding: 16px;
    color: {fg};
    text-shadow: none;
}}

.picker-shell button,
.picker-shell button:focus,
.picker-shell button:focus-visible {{
    outline: none;
    outline-width: 0;
    outline-style: none;
}}

.picker-header {{
    background-color: transparent;
    padding: 0 2px 12px 2px;
    border: none;
}}

.picker-title {{
    font-size: 16px;
    font-weight: 700;
    letter-spacing: -0.2px;
    color: {fg};
}}

.picker-subtitle {{
    font-size: 11.5px;
    color: {muted};
}}

/* Matches Quick Settings header power circle button */
button.picker-close-btn {{
    background-image: none;
    background-color: {well_bg};
    border: 1px solid {card_border};
    border-radius: 999px;
    min-width: 28px;
    min-height: 28px;
    padding: 0;
    box-shadow: none;
    color: {fg};
    transition: background-color 140ms ease, color 140ms ease, border-color 140ms ease, transform 140ms ease;
}}

button.picker-close-btn:hover {{
    background-image: none;
    background-color: {accent_red};
    border-color: transparent;
    color: #FFFFFF;
}}

button.picker-close-btn:active {{
    transform: scale(0.92);
}}

/* Matches Quick Settings bottom switcher pill (.neon-panel-switch-track) with Cairo spring indicator */
.picker-tabs-track {{
    background-color: {well_bg};
    background-image: none;
    border: 1px solid {card_border};
    border-radius: 999px;
    padding: 3px;
    box-shadow: none;
}}

button.picker-tab-btn {{
    background-image: none;
    background-color: transparent;
    border: 1px solid transparent;
    border-radius: 999px;
    padding: 5px 12px;
    min-height: 26px;
    color: {muted};
    font-weight: 600;
    font-size: 12px;
    box-shadow: none;
    transition: color 140ms ease, transform 140ms ease;
}}

button.picker-tab-btn:hover {{
    color: {fg};
}}

button.picker-tab-btn:active {{
    transform: scale(0.96);
}}

button.picker-tab-btn.active,
button.picker-tab-btn.active:hover {{
    background-image: none;
    background-color: transparent;
    border-color: transparent;
    color: {fg};
    font-weight: 700;
    box-shadow: none;
}}

/* Matches Notification Center count pill (.neon-nc-count-pill) */
.picker-tab-count {{
    background-color: {well_hover};
    border-radius: 999px;
    min-width: 18px;
    min-height: 16px;
    padding: 0 6px;
    font-size: 10.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: {muted};
}}

button.picker-tab-btn.active .picker-tab-count {{
    background-color: {accent};
    color: {share_fg};
}}

entry.picker-search {{
    background-image: none;
    background-color: {well_bg};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 999px;
    padding: 4px 12px;
    min-height: 32px;
    font-size: 12.5px;
    box-shadow: none;
}}

entry.picker-search:focus-within {{
    border-color: {accent};
    box-shadow: 0 0 0 2px {accent_soft};
}}

button.picker-card {{
    background-image: none;
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: {card_radius};
    padding: 8px;
    box-shadow: {card_shadow};
    transition: border-color 140ms ease, background-color 140ms ease, transform 140ms cubic-bezier(0.22, 1.0, 0.36, 1.0);
}}

button.picker-card:hover {{
    background-image: none;
    background-color: {card_hover};
    border-color: alpha({fg}, 0.16);
}}

button.picker-card.selected {{
    background-image: none;
    background-color: {accent_soft};
    border: 2px solid {accent};
    padding: 7px;
    box-shadow: none;
}}

button.picker-card.selected-danger {{
    background-image: none;
    background-color: {danger_soft};
    border: 2px solid {accent_red};
    padding: 7px;
    box-shadow: none;
}}

button.picker-card:active {{
    transform: scale(0.985);
}}

.picker-thumb-frame {{
    background-color: {well_bg};
    border-radius: 11px;
    border: 1px solid {card_border};
}}

.picker-thumb-pic {{
    border-radius: 10px;
}}

.picker-thumb-placeholder {{
    color: {muted};
    opacity: 0.55;
}}

.picker-badge {{
    background-color: rgba(24, 24, 28, 0.78);
    color: #F5F5F7;
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 999px;
    padding: 2px 8px;
    font-size: 10px;
    font-weight: 700;
    margin: 6px;
}}

.picker-badge-accent {{
    background-color: {accent};
    border-color: transparent;
    color: {share_fg};
}}

.picker-badge-danger {{
    background-color: {accent_red};
    border-color: transparent;
    color: #FFFFFF;
}}

.picker-except-note {{
    font-size: 11.5px;
    color: {muted};
    padding: 2px 4px 4px 4px;
}}

.picker-card-title {{
    font-size: 12.5px;
    font-weight: 600;
    color: {fg};
}}

.picker-card-sub {{
    font-size: 11px;
    color: {muted};
}}

.picker-empty-title {{
    font-size: 13.5px;
    font-weight: 600;
    color: {fg};
}}

.picker-empty-sub {{
    font-size: 11.5px;
    color: {muted};
}}

.picker-footer {{
    background-color: transparent;
    border-top: 1px solid {sep};
    padding: 12px 2px 0 2px;
    margin-top: 8px;
}}

.picker-selection-note {{
    font-size: 11.5px;
    font-weight: 500;
    color: {muted};
}}

button.picker-cancel-btn {{
    background-image: none;
    background-color: {well_bg};
    color: {fg};
    border: 1px solid {card_border};
    border-radius: 999px;
    padding: 6px 18px;
    min-height: 30px;
    font-size: 12.5px;
    font-weight: 600;
    box-shadow: none;
    transition: background-color 140ms ease, transform 140ms ease;
}}

button.picker-cancel-btn:hover {{
    background-image: none;
    background-color: {well_hover};
}}

button.picker-cancel-btn:active {{
    transform: scale(0.96);
}}

button.picker-share-btn {{
    background-image: none;
    background-color: {accent};
    color: {share_fg};
    border: 1px solid transparent;
    border-radius: 999px;
    padding: 6px 22px;
    min-height: 30px;
    font-size: 12.5px;
    font-weight: 700;
    box-shadow: none;
    transition: background-color 140ms ease, transform 140ms ease;
}}

button.picker-share-btn:hover {{
    background-image: none;
    background-color: {accent_hover};
}}

button.picker-share-btn:active {{
    transform: scale(0.96);
}}

button.picker-share-btn:disabled {{
    opacity: 0.42;
    box-shadow: none;
}}

scrollbar slider {{
    background-color: {well_hover};
    border-radius: 999px;
    min-width: 4px;
}}
"#
    );

    if let Some(display) = Display::default() {
        let provider = CssProvider::new();
        provider.load_from_string(&css);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn hex_to_rgba(hex: &str, alpha: f32) -> String {
    let stripped = hex.trim_start_matches('#');
    if stripped.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&stripped[0..2], 16),
            u8::from_str_radix(&stripped[2..4], 16),
            u8::from_str_radix(&stripped[4..6], 16),
        )
    {
        return format!("rgba({r}, {g}, {b}, {alpha:.2})");
    }
    format!("rgba(10, 132, 255, {alpha:.2})")
}
